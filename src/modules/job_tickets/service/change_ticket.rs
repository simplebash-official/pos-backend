use super::change_rules::{StatusMove, WorkLock};
use super::read_tickets::{CHANGED_MEANWHILE, find};
use crate::clients::db::Db;
use crate::clients::uow::retry_conflicts;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::billing::{Handover, Invoice};
use crate::domain::inventory::StockMovementType;
use crate::domain::job_one_line::JobOneLine;
use crate::modules::employees::service::Assignment;
use crate::modules::inventory::service::job_parts::{self, PartsReturn, PlannedPart};
use crate::modules::job_tickets::{JobTicket, TicketFields, repository};
use crate::modules::warranties::service::PreparedWarranty;
use crate::modules::{billing, employees, warranties};
use mongodb::bson::{Bson, DateTime as BsonDateTime, Document};

/// Stamps a job with the invoice that bills it and, for `Handover::Now`, hands it back. Narrow on
/// purpose: it never touches items or assignment, since a sale completing shouldn't silently
/// rewrite details a technician entered. A job that is already billed is a 409
/// (`TICKET_ALREADY_BILLED`), so of two sales racing for one job only one wins.
pub(crate) async fn mark_billed<T: JobTicket>(
    db: &Db,
    key: &str,
    invoice_key: &str,
    invoice_number: &str,
    handover: Handover,
) -> AppResult<T::Api> {
    let handed_back = match handover {
        Handover::Now => Some(BsonDateTime::now()),
        Handover::Later => None,
    };
    let billed: Option<T> =
        repository::stamp_billed(db, key, invoice_key, invoice_number, handed_back).await?;
    if let Some(job) = billed {
        return Ok(job.into_api());
    }
    let existing: T = find(db, key).await?;
    let job = existing.fields();
    Err(AppError::conflict(
        codes::TICKET_ALREADY_BILLED,
        format!(
            "{} {} was already billed on {}",
            T::NAME,
            job.ticket_number,
            job.billed_invoice_number
                .expect("a job that refused to be billed again carries its billing mark"),
        ),
    ))
}

/// Takes back what a voided invoice did to a job, while the job still names that invoice. The
/// billing mark goes and a handed-back job is ready for pickup again, so it can be billed again;
/// any other status is kept. A job deleted since is left alone. Its parts return with the
/// invoice's stock movements.
pub(crate) async fn undo_billing<T: JobTicket>(
    db: &Db,
    key: &str,
    invoice_key: &str,
) -> AppResult<()> {
    repository::undo_billing::<T>(db, key, invoice_key).await
}

/// The invoice that billed a job and the position of the job's line on it.
pub(crate) async fn billed_line(
    db: &Db,
    invoice_key: &str,
    job_key: &str,
) -> AppResult<(Invoice, usize)> {
    let invoice = billing::service::get_invoice(db, invoice_key).await?;
    let line_index = invoice
        .items
        .iter()
        .position(|line| line.source_ticket_key.as_deref() == Some(job_key))
        .ok_or_else(|| {
            AppError::internal(format!(
                "invoice {} does not bill job {job_key}, which names it as its invoice",
                invoice.invoice_number
            ))
        })?;
    Ok((invoice, line_index))
}

/// Checks a change to "print as one line": the outer `None` leaves it as it is, the inner one
/// switches it off.
pub(crate) fn one_line_change<T: JobTicket>(
    job: &TicketFields<'_>,
    sent: Option<Option<JobOneLine>>,
) -> AppResult<Option<Option<JobOneLine>>> {
    let Some(change) = sent else {
        return Ok(None);
    };
    if let Some(lock) = WorkLock::of(job) {
        return Err(lock.refusal::<T>("how it prints"));
    }
    if change.is_some() && job.is_rework {
        return Err(AppError::conflict(
            T::IS_REWORK,
            "A free warranty rework is never billed, so it has no line to name.",
        ));
    }
    Ok(Some(change.map(JobOneLine::validated).transpose()?))
}

/// Adds a checked `one_line_change` to the write.
pub(crate) fn add_one_line(
    set_doc: &mut Document,
    change: Option<&Option<JobOneLine>>,
) -> AppResult<()> {
    let value = match change {
        None => return Ok(()),
        Some(None) => Bson::Null,
        Some(Some(one_line)) => mongodb::bson::serialize_to_bson(one_line)?,
    };
    set_doc.insert("one_line", value);
    Ok(())
}

/// Adds the technician and split a change sends to the write, once checked. Resending what the job
/// already stores about an employee deleted since changes nothing, so such a job can still be
/// saved.
pub(crate) async fn add_assignment(
    db: &Db,
    set_doc: &mut Document,
    stored: Assignment<'_>,
    sent: Option<Assignment<'_>>,
) -> AppResult<()> {
    let Some(sent) = sent else {
        return Ok(());
    };
    if employees::service::repeats_deleted_assignment(db, stored, sent).await? {
        return Ok(());
    }
    // A split sent with no employee still has to be checked against who the job is already
    // assigned to.
    if let Some(key) = sent.employee_key.or(stored.employee_key) {
        let assignee =
            employees::service::resolve_assignment(db, key, sent.split_type, sent.split_value)
                .await?;
        if let Some(employee_key) = sent.employee_key {
            set_doc.insert("assigned_employee_id", employee_key);
            set_doc.insert("assigned_employee_name", assignee.name);
            if assignee.is_owner {
                // Moving a job to the owner drops any commission it carried.
                set_doc.insert("split_type", Bson::Null);
                set_doc.insert("split_value", Bson::Null);
            }
        }
    }
    if let Some(split_type) = sent.split_type {
        set_doc.insert("split_type", split_type);
    }
    if let Some(split_value) = sent.split_value {
        set_doc.insert("split_value", split_value);
    }
    Ok(())
}

/// What goes out with a job when it is handed back, prepared before anything is saved.
#[derive(Debug, Default)]
pub(crate) struct HandBack {
    /// The stock parts of a rework, which is never billed.
    pub rework_parts: Vec<PlannedPart>,
    /// The warranties of a job billed with the hand-over later, starting today.
    pub warranties: Vec<PreparedWarranty>,
}

/// Saves a checked change to `job` together with the hand-back time and what `hand_back` holds, so
/// of two people handing back one job only one gives its parts and warranties out. The parts a
/// rework took return when it is reopened.
pub(crate) async fn save_change<T: JobTicket>(
    db: &Db,
    job: &T,
    mut set_doc: Document,
    status_move: StatusMove,
    hand_back: HandBack,
    device_id: Option<String>,
) -> AppResult<T::Api> {
    let saved = job.fields();
    let id = saved.id.expect("a saved job has an id");
    match status_move {
        StatusMove::HandedBack => {
            set_doc.insert("delivered_at", BsonDateTime::now());
        }
        StatusMove::Reopened => {
            set_doc.insert("delivered_at", Bson::Null);
        }
        StatusMove::Stays => {}
    }
    if let Some(device) = device_id {
        set_doc.insert("updated_by_device", device);
    }
    set_doc.insert("updated_at", BsonDateTime::now());

    retry_conflicts(|| async {
        let mut tx = db.begin().await?;
        let updated: T = repository::update(&mut tx, id, saved.version, set_doc.clone())
            .await?
            .ok_or_else(|| AppError::conflict(codes::VERSION_CONFLICT, CHANGED_MEANWHILE))?;
        match status_move {
            StatusMove::HandedBack => {
                warranties::service::save_prepared(&mut tx, &hand_back.warranties).await?;
                job_parts::take_job_parts(
                    &mut tx,
                    &hand_back.rework_parts,
                    StockMovementType::WarrantyReworkPartConsumption,
                    saved.key,
                    &format!("Part used on {} {}", T::NOUN, saved.ticket_number),
                )
                .await?;
            }
            StatusMove::Reopened if saved.is_rework => {
                job_parts::return_job_parts(
                    &mut tx,
                    PartsReturn {
                        reference: saved.key,
                        taken_as: &[StockMovementType::WarrantyReworkPartConsumption],
                        returned_as: StockMovementType::WarrantyReworkPartConsumption,
                        note: &format!("{} {} reopened", T::NAME, saved.ticket_number),
                    },
                )
                .await?;
            }
            StatusMove::Reopened | StatusMove::Stays => {}
        }
        tx.commit().await?;
        Ok(updated.into_api())
    })
    .await
}
