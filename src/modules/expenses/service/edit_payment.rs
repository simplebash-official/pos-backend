//! Changing and deleting one payment made against an expense. What is paid, the balance and the
//! status are worked out from the payments on every read, so nothing else needs correcting. A
//! payment that paid supplier invoices keeps its amount and cannot be deleted, because those
//! invoices count it as paid.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::logging::domain::tracked;
use crate::core::utils::{clean_text, parse_day};
use crate::domain::expenses::{ExpenseDetail, RemoveExpenseRequest, UpdateExpensePaymentRequest};
use crate::modules::expenses::model::{ExpenseDocument, ExpensePaymentDocument};
use crate::modules::expenses::repository;
use crate::modules::purchases::service::settlement;
use mongodb::bson::DateTime as BsonDateTime;

use super::edit_expense::checked_reason;
use super::expenses_service::{REFERENCE_MAX, TEXT_MAX, detail_of, version_conflict};

/// The expense and the payment named by a request, both still live and belonging together, with
/// the other payments of the expense.
struct Located {
    expense: ExpenseDocument,
    payment: ExpensePaymentDocument,
    other_paid_cents: i64,
}

async fn locate(
    db: &Db,
    expense_key: &str,
    payment_key: &str,
    expected_version: i64,
) -> AppResult<Located> {
    let expense = repository::find_expense_by_key(db, expense_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Expense not found.", codes::EXPENSE_NOT_FOUND)
        })?;
    let payment = repository::find_payment_by_key(db, payment_key)
        .await?
        .filter(|p| p.expense_key == expense_key)
        .ok_or_else(|| {
            AppError::not_found_with_code("Payment not found.", codes::EXPENSE_PAYMENT_NOT_FOUND)
        })?;
    if payment.version != expected_version {
        return Err(version_conflict(
            "payment",
            expected_version,
            payment.version,
            payment.updated_by_device.as_deref(),
        ));
    }
    let other_paid_cents = repository::list_payments_for(db, expense_key)
        .await?
        .iter()
        .filter(|p| p.key != payment_key)
        .map(|p| p.amount_cents)
        .sum();
    Ok(Located {
        expense,
        payment,
        other_paid_cents,
    })
}

async fn require_not_settled(db: &Db, payment_key: &str, message: &str) -> AppResult<()> {
    let keys = [payment_key.to_string()];
    if settlement::settled_payment_keys(db, &keys)
        .await?
        .is_empty()
    {
        return Ok(());
    }
    Err(AppError::conflict(
        codes::EXPENSE_PAYMENT_SETTLES_RECEIPTS,
        message,
    ))
}

/// Changes a payment: its amount (never more than the bill still owed without it), account, day,
/// reference or note.
pub async fn update_payment(
    db: &Db,
    expense_key: &str,
    payment_key: &str,
    expected_version: i64,
    body: UpdateExpensePaymentRequest,
) -> AppResult<ExpenseDetail> {
    tracked("expenses.payment_updated", async move {
        let located = locate(db, expense_key, payment_key, expected_version).await?;
        if !body.paid_from.pays_ledger() {
            return Err(AppError::validation(
                "Pick cash, the bank, a card or online. Cash from the drawer is recorded as a cash movement.",
            ));
        }
        if body.amount_cents <= 0 {
            return Err(AppError::validation("Please enter an amount greater than zero."));
        }
        parse_day("payment date", &body.paid_on)?;
        if body.amount_cents != located.payment.amount_cents {
            require_not_settled(
                db,
                payment_key,
                "This payment paid supplier invoices, so its amount cannot change.",
            )
            .await?;
        }
        if body.amount_cents > located.expense.amount_cents - located.other_paid_cents {
            return Err(AppError::conflict(
                codes::EXPENSE_OVERPAID,
                "This is more than is still owed on the bill.",
            ));
        }
        let changed = ExpensePaymentDocument {
            amount_cents: body.amount_cents,
            paid_from: body.paid_from,
            paid_on: body.paid_on.trim().to_string(),
            reference_no: clean_text("The reference", body.reference_no.as_deref(), REFERENCE_MAX)?,
            note: clean_text("The note", body.note.as_deref(), TEXT_MAX)?,
            version: located.payment.version + 1,
            updated_at: BsonDateTime::now(),
            ..located.payment
        };
        if !repository::save_payment(db, &changed, expected_version).await? {
            return Err(version_conflict("payment", expected_version, expected_version + 1, None));
        }
        detail_of(db, &located.expense).await
    })
    .await
}

/// Deletes one payment; the bill goes back to what the remaining payments say.
pub async fn delete_payment(
    db: &Db,
    expense_key: &str,
    payment_key: &str,
    expected_version: i64,
    deleted_by_name: String,
    body: RemoveExpenseRequest,
) -> AppResult<ExpenseDetail> {
    tracked("expenses.payment_deleted", async move {
        let located = locate(db, expense_key, payment_key, expected_version).await?;
        let reason = checked_reason(&body.reason)?;
        require_not_settled(
            db,
            payment_key,
            "This payment paid supplier invoices, so it cannot be deleted.",
        )
        .await?;
        let now = BsonDateTime::now();
        let deleted = ExpensePaymentDocument {
            version: located.payment.version + 1,
            updated_at: now,
            deleted_at: Some(now),
            deleted_by_name_snapshot: Some(deleted_by_name),
            delete_reason: Some(reason),
            ..located.payment
        };
        if !repository::save_payment(db, &deleted, expected_version).await? {
            return Err(version_conflict(
                "payment",
                expected_version,
                expected_version + 1,
                None,
            ));
        }
        detail_of(db, &located.expense).await
    })
    .await
}
