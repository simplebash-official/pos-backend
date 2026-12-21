//! Taking an advance: validating it, then writing the row, the shift's cash counter and the
//! drawer together.

use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::advances::{
    Advance, AdvanceJob, AdvanceJobKind, AdvanceMethod, ReceiveAdvanceRequest, balance_of,
};
use crate::domain::sequences::ReserveSequenceRequest;
use crate::modules::advances::model::AdvanceDocument;
use crate::modules::advances::repository;
use crate::modules::sessions::model::RegisterSessionDocument;
use crate::modules::{customers, print_jobs, repairs, sequences, sessions};
use mongodb::bson::DateTime as BsonDateTime;

const MAX_NOTE_LEN: usize = 200;
const MAX_REFERENCE_LEN: usize = 60;

/// Who is taking the money.
pub(crate) struct Receiver {
    /// The signed-in user's id.
    pub user_id: String,
    /// The signed-in user's name, kept on the row.
    pub name: String,
    /// The desktop device writing the row, when there is one.
    pub device_id: Option<String>,
}

/// The method-specific fields after checking, so the insert never re-reads the raw request.
struct Details {
    card_last4: Option<String>,
    reference: Option<String>,
    note: Option<String>,
}

/// Takes `body.amount_cents` from the customer and records it as an advance.
///
/// Cash and card need an open shift (the cash is counted into it and the drawer); an online
/// payment records the shift only when one is open. Nothing is written when any check fails.
pub(crate) async fn receive_advance(
    db: &Db,
    body: ReceiveAdvanceRequest,
    receiver: Receiver,
) -> AppResult<Advance> {
    crate::core::logging::domain::tracked("advances.received", async move {
        if body.amount_cents <= 0 {
            return Err(AppError::validation("The amount must be more than zero"));
        }
        let details = check_details(&body)?;
        let customer = customers::service::get_customer_by_key(db, &body.customer_key).await?;
        let job = match &body.job {
            Some(reference) => Some(open_job(db, reference.kind, &reference.key).await?),
            None => None,
        };

        let session = sessions::service::resolve_writable_session(
            db,
            body.session_key.as_deref(),
            &receiver.user_id,
        )
        .await?;
        if session.is_none() && body.payment_method != AdvanceMethod::Online {
            return Err(AppError::conflict(
                codes::NO_ACTIVE_SESSION,
                "Open a register shift before taking cash or a card payment",
            ));
        }
        let drawer_key = match (&session, body.payment_method) {
            (Some(shift), AdvanceMethod::Cash) => Some(
                sessions::service::active_drawer_key(db, Some(shift), &receiver.user_id).await?,
            ),
            _ => None,
        };

        let number = next_number(db, receiver.device_id).await?;
        let now = BsonDateTime::now();
        let document = AdvanceDocument {
            id: None,
            key: generate_id(prefixes::ADVANCE),
            advance_number: number,
            customer_key: customer.key,
            customer_name_snapshot: customer.name,
            job_kind: job.as_ref().map(|j| j.kind),
            job_key: job.as_ref().map(|j| j.key.clone()),
            job_ticket_number: job.map(|j| j.ticket_number),
            amount_cents: body.amount_cents,
            payment_method: body.payment_method,
            card_last4: details.card_last4,
            reference: details.reference,
            note: details.note,
            session_key: session
                .as_ref()
                .map(|s: &RegisterSessionDocument| s.key.clone()),
            received_by_user_id: receiver.user_id,
            received_by_name_snapshot: receiver.name,
            received_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            updated_by_device: None,
        };

        let mut tx = db.begin().await?;
        let inserted = repository::insert_advance(&mut tx, document).await?;
        if let (Some(shift), Some(drawer_key)) = (&session, &drawer_key) {
            sessions::repository::sessions::increment_session_advances(
                &mut tx,
                &shift.key,
                inserted.amount_cents,
                0,
            )
            .await?;
            sessions::repository::drawer::update_drawer_balance(
                &mut tx,
                drawer_key,
                inserted.amount_cents,
            )
            .await?;
        }
        tx.commit().await?;

        let balance = balance_of(inserted.amount_cents, 0, &[]);
        inserted.into_advance(balance).map_err(AppError::internal)
    })
    .await
}

/// Checks the fields that depend on the payment method and trims the free text.
fn check_details(body: &ReceiveAdvanceRequest) -> AppResult<Details> {
    let reference = clean_text(body.reference.as_deref(), "reference", MAX_REFERENCE_LEN)?;
    let note = clean_text(body.note.as_deref(), "note", MAX_NOTE_LEN)?;
    let card_last4 = body.card_last4.as_deref().map(str::trim);
    match body.payment_method {
        AdvanceMethod::Cash => {
            if card_last4.is_some() || reference.is_some() {
                return Err(AppError::validation(
                    "A cash advance has no card digits or reference",
                ));
            }
        }
        AdvanceMethod::Card => {
            let digits = card_last4
                .ok_or_else(|| AppError::validation("Enter the last four digits of the card"))?;
            if digits.len() != 4 || !digits.chars().all(|c| c.is_ascii_digit()) {
                return Err(AppError::validation(
                    "The card digits must be exactly four numbers",
                ));
            }
        }
        AdvanceMethod::Online => {
            if card_last4.is_some() {
                return Err(AppError::validation("An online advance has no card digits"));
            }
            if reference.is_none() {
                return Err(AppError::validation(
                    "Enter the transfer reference of the online payment",
                ));
            }
        }
    }
    Ok(Details {
        card_last4: card_last4.map(str::to_owned),
        reference,
        note,
    })
}

/// Trims `value`; blank text is an error rather than a silent `None`, so the client sends the
/// field only when it has something to say.
fn clean_text(value: Option<&str>, field: &str, max_len: usize) -> AppResult<Option<String>> {
    let Some(text) = value else {
        return Ok(None);
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(AppError::validation(format!(
            "The {field} is blank; leave it out instead"
        )));
    }
    if text.chars().count() > max_len {
        return Err(AppError::validation(format!(
            "The {field} can be at most {max_len} characters"
        )));
    }
    Ok(Some(text.to_owned()))
}

/// The job an advance is for, once it is known to exist and to be still open.
async fn open_job(db: &Db, kind: AdvanceJobKind, key: &str) -> AppResult<AdvanceJob> {
    let (ticket_number, status, billed) = match kind {
        AdvanceJobKind::Repair => {
            let repair = repairs::service::get_repair(db, key).await?;
            (
                repair.ticket_number,
                repair.status,
                repair.billed_invoice_key,
            )
        }
        AdvanceJobKind::PrintJob => {
            let job = print_jobs::service::get_print_job(db, key).await?;
            (job.ticket_number, job.status, job.billed_invoice_key)
        }
    };
    if billed.is_some() || status == "delivered" || status == "cancelled" {
        return Err(AppError::conflict(
            codes::ADVANCE_JOB_CLOSED,
            format!("{ticket_number} is already billed, handed back or cancelled"),
        ));
    }
    Ok(AdvanceJob {
        kind,
        key: key.to_owned(),
        ticket_number,
    })
}

/// The next advance number (`ADV-000001`).
async fn next_number(db: &Db, device_id: Option<String>) -> AppResult<String> {
    let reservation = sequences::service::reserve_sequence(
        db,
        "advance".to_string(),
        ReserveSequenceRequest {
            block_size: Some(1),
            device_id,
        },
    )
    .await?;
    Ok(format!(
        "{}{:0width$}",
        reservation.prefix,
        reservation.start,
        width = reservation.padding
    ))
}
