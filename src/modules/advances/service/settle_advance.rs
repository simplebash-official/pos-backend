//! Paying an advance back, keeping it, or taking back an entry made by mistake.
//!
//! Each is one append-only settlement row. A refund or a reversal of cash also takes the money
//! out of the open shift's counters and the drawer in the same transaction. Only an Admin or a
//! Manager reaches the refund and forfeit routes, and they approve themselves, so a payout bigger
//! than the drawer holds is allowed and needs no PIN.

use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::advances::{
    AdvanceBalance, AdvanceMethod, AdvanceSettlement, ForfeitAdvanceRequest, RefundAdvanceRequest,
    ReverseAdvanceRequest, SettlementKind,
};
use crate::modules::advances::model::{AdvanceDocument, AdvanceSettlementDocument};
use crate::modules::advances::repository;
use crate::modules::advances::service::advance_for_bill::advance_for_bill;
use crate::modules::{cash_settings, sessions};
use mongodb::bson::DateTime as BsonDateTime;

const MAX_REASON_LEN: usize = 200;
const MAX_REFERENCE_LEN: usize = 60;

/// Who is making the settlement.
pub(crate) struct Settler {
    /// The signed-in user's id.
    pub user_id: String,
    /// The signed-in user's name, kept on the row.
    pub name: String,
    /// Whether the user holds `advances:refund`; decides who may reverse an advance late.
    pub may_refund: bool,
}

/// Pays `body.amount_cents` of the advance back the way it was received.
pub(crate) async fn refund_advance(
    db: &Db,
    advance_key: &str,
    body: RefundAdvanceRequest,
    settler: Settler,
) -> AppResult<AdvanceSettlement> {
    crate::core::logging::domain::tracked("advances.refunded", async move {
        let reason = clean_reason(&body.reason)?;
        let (advance, balance) = advance_for_bill(db, advance_key).await?;
        check_amount(body.amount_cents, &balance)?;
        let reference = clean_reference(body.reference.as_deref(), advance.payment_method)?;
        pay_out(
            db,
            &advance,
            SettlementKind::Refunded,
            body.amount_cents,
            reference,
            reason,
            &settler,
        )
        .await
    })
    .await
}

/// Keeps `body.amount_cents` of the advance as income. No money moves.
pub(crate) async fn forfeit_advance(
    db: &Db,
    advance_key: &str,
    body: ForfeitAdvanceRequest,
    settler: Settler,
) -> AppResult<AdvanceSettlement> {
    crate::core::logging::domain::tracked("advances.forfeited", async move {
        let reason = clean_reason(&body.reason)?;
        let (advance, balance) = advance_for_bill(db, advance_key).await?;
        check_amount(body.amount_cents, &balance)?;
        let now = BsonDateTime::now();
        let document = AdvanceSettlementDocument {
            id: None,
            key: generate_id(prefixes::ADVANCE_SETTLEMENT),
            advance_key: advance.key,
            kind: SettlementKind::Forfeited,
            amount_cents: body.amount_cents,
            payment_method: None,
            reference: None,
            reason,
            session_key: None,
            recorded_by_user_id: settler.user_id,
            recorded_by_name_snapshot: settler.name,
            approved_by_user_id: None,
            approved_by_name_snapshot: None,
            recorded_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            updated_by_device: None,
        };
        Ok(repository::insert_settlement(db, document)
            .await?
            .into_settlement())
    })
    .await
}

/// Takes back an advance entered by mistake: the whole amount goes back the way it came in.
///
/// Allowed only while nothing was applied or settled. The person who took it may do it within
/// the shop's undo window; after that, or for someone else's advance, it needs `advances:refund`.
pub(crate) async fn reverse_advance(
    db: &Db,
    advance_key: &str,
    body: ReverseAdvanceRequest,
    settler: Settler,
) -> AppResult<AdvanceSettlement> {
    crate::core::logging::domain::tracked("advances.reversed", async move {
        let reason = clean_reason(&body.reason)?;
        let (advance, balance) = advance_for_bill(db, advance_key).await?;
        let key = reversal_key(&advance.key);
        if repository::find_settlement_by_key(db, &key)
            .await?
            .is_some()
        {
            return Err(AppError::conflict(
                codes::ADVANCE_ALREADY_REVERSED,
                "This advance was already reversed",
            ));
        }
        if balance.applied_cents != 0
            || balance.refunded_cents != 0
            || balance.forfeited_cents != 0
            || balance.remaining_cents != advance.amount_cents
        {
            return Err(AppError::conflict(
                codes::ADVANCE_NOT_REVERSIBLE,
                "Only an advance that nothing has used, paid back or kept can be reversed",
            ));
        }
        if !settler.may_refund {
            let forbidden = || {
                AppError::forbidden_with_code(
                    "Only the person who took this advance can reverse it, and only just after \
                     taking it. Ask a manager.",
                    codes::PERMISSION_DENIED,
                )
            };
            if advance.received_by_user_id != settler.user_id {
                return Err(forbidden());
            }
            let window = cash_settings::service::undo_window_seconds(db).await?;
            let elapsed_ms =
                BsonDateTime::now().timestamp_millis() - advance.received_at.timestamp_millis();
            if elapsed_ms > window * 1000 {
                return Err(forbidden());
            }
        }
        let reference = clean_reference(body.reference.as_deref(), advance.payment_method)?;
        let amount = advance.amount_cents;
        pay_out(
            db,
            &advance,
            SettlementKind::Reversed,
            amount,
            reference,
            reason,
            &settler,
        )
        .await
    })
    .await
}

/// The key of an advance's reversal: derived, so two devices reversing it write one row.
fn reversal_key(advance_key: &str) -> String {
    format!("{advance_key}_rev")
}

/// Writes a settlement that pays money back, and for cash takes it out of the shift and the
/// drawer in the same transaction.
async fn pay_out(
    db: &Db,
    advance: &AdvanceDocument,
    kind: SettlementKind,
    amount_cents: i64,
    reference: Option<String>,
    reason: String,
    settler: &Settler,
) -> AppResult<AdvanceSettlement> {
    let method = advance.payment_method;
    let session = sessions::service::resolve_writable_session(db, None, &settler.user_id).await?;
    if session.is_none() && method == AdvanceMethod::Cash {
        return Err(AppError::conflict(
            codes::NO_ACTIVE_SESSION,
            "Open a register shift before paying cash back",
        ));
    }
    let drawer_key = match (&session, method) {
        (Some(shift), AdvanceMethod::Cash) => {
            Some(sessions::service::active_drawer_key(db, Some(shift), &settler.user_id).await?)
        }
        _ => None,
    };
    let key = if kind == SettlementKind::Reversed {
        reversal_key(&advance.key)
    } else {
        generate_id(prefixes::ADVANCE_SETTLEMENT)
    };
    let now = BsonDateTime::now();
    let document = AdvanceSettlementDocument {
        id: None,
        key,
        advance_key: advance.key.clone(),
        kind,
        amount_cents,
        payment_method: Some(method),
        reference,
        reason,
        session_key: session.as_ref().map(|s| s.key.clone()),
        recorded_by_user_id: settler.user_id.clone(),
        recorded_by_name_snapshot: settler.name.clone(),
        approved_by_user_id: None,
        approved_by_name_snapshot: None,
        recorded_at: now,
        version: 1,
        created_at: now,
        updated_at: now,
        updated_by_device: None,
    };

    let mut tx = db.begin().await?;
    let inserted = repository::insert_settlement(&mut tx, document).await?;
    if let (Some(shift), Some(drawer_key)) = (&session, &drawer_key) {
        sessions::repository::sessions::increment_session_advances(
            &mut tx,
            &shift.key,
            0,
            amount_cents,
        )
        .await?;
        sessions::repository::drawer::update_drawer_balance(&mut tx, drawer_key, -amount_cents)
            .await?;
    }
    tx.commit().await?;
    Ok(inserted.into_settlement())
}

/// The amount must be positive and no more than the advance still holds.
fn check_amount(amount_cents: i64, balance: &AdvanceBalance) -> AppResult<()> {
    if amount_cents <= 0 {
        return Err(AppError::validation("The amount must be more than zero"));
    }
    if amount_cents > balance.remaining_cents {
        return Err(AppError::conflict(
            codes::ADVANCE_EXCEEDS_REMAINING,
            format!(
                "The advance only holds {} cents now",
                balance.remaining_cents.max(0)
            ),
        ));
    }
    Ok(())
}

fn clean_reason(reason: &str) -> AppResult<String> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AppError::validation("Say why"));
    }
    if reason.chars().count() > MAX_REASON_LEN {
        return Err(AppError::validation(format!(
            "The reason can be at most {MAX_REASON_LEN} characters"
        )));
    }
    Ok(reason.to_owned())
}

/// A card or online payment back needs its slip or transfer reference; cash has none.
fn clean_reference(reference: Option<&str>, method: AdvanceMethod) -> AppResult<Option<String>> {
    let reference = reference.map(str::trim);
    match (method, reference) {
        (AdvanceMethod::Cash, None) => Ok(None),
        (AdvanceMethod::Cash, Some(_)) => {
            Err(AppError::validation("A cash payment back has no reference"))
        }
        (_, None) | (_, Some("")) => Err(AppError::validation(
            "Enter the slip or transfer reference of the payment back",
        )),
        (_, Some(text)) if text.chars().count() > MAX_REFERENCE_LEN => Err(AppError::validation(
            format!("The reference can be at most {MAX_REFERENCE_LEN} characters"),
        )),
        (_, Some(text)) => Ok(Some(text.to_owned())),
    }
}
