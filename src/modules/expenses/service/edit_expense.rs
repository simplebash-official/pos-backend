//! Changing and deleting a ledger expense. An edit rewrites what the expense says (never what has
//! been paid: that is changed on the payments); a delete hides the expense and its payments from
//! every read and keeps who removed it and why. Both refuse to run on a copy that is no longer the
//! stored one.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::logging::domain::tracked;
use crate::core::utils::{clean_text, parse_day};
use crate::domain::expenses::{
    ExpenseDetail, RemoveExpenseRequest, RemovedExpense, UpdateExpenseRequest,
};
use crate::domain::sessions::CashMovementType;
use crate::modules::expenses::model::{ExpenseDocument, ExpensePaymentDocument};
use crate::modules::expenses::repository;
use crate::modules::purchases::service::settlement;
use crate::modules::{cash_categories, payees, recurring_expenses};
use mongodb::bson::DateTime as BsonDateTime;

use super::expenses_service::{
    NAME_MAX, REFERENCE_MAX, TEXT_MAX, checked_due_date, detail_of, item_description_for,
    version_conflict,
};

/// The reason someone gives for deleting, trimmed. Always required.
pub(super) fn checked_reason(reason: &str) -> AppResult<String> {
    clean_text("The reason", Some(reason), TEXT_MAX)?
        .ok_or_else(|| AppError::validation("Please say why this is being deleted."))
}

async fn find_live(db: &Db, key: &str) -> AppResult<ExpenseDocument> {
    repository::find_expense_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Expense not found.", codes::EXPENSE_NOT_FOUND)
        })
}

fn require_version(expense: &ExpenseDocument, expected_version: i64) -> AppResult<()> {
    if expense.version == expected_version {
        return Ok(());
    }
    Err(version_conflict(
        "expense",
        expected_version,
        expense.version,
        expense.updated_by_device.as_deref(),
    ))
}

/// Changes what an expense says. The amount cannot go below what is paid, and an expense that paid
/// supplier invoices keeps its amount, category and supplier.
pub async fn update_expense(
    db: &Db,
    key: &str,
    expected_version: i64,
    body: UpdateExpenseRequest,
) -> AppResult<ExpenseDetail> {
    tracked("expenses.updated", async move {
        let expense = find_live(db, key).await?;
        require_version(&expense, expected_version)?;
        if body.amount_cents <= 0 {
            return Err(AppError::validation("Please enter an amount greater than zero."));
        }
        let expense_date = parse_day("expense date", &body.expense_date)?;

        let payments = repository::list_payments_for(db, key).await?;
        let paid: i64 = payments.iter().map(|p| p.amount_cents).sum();
        if body.amount_cents < paid {
            return Err(AppError::conflict(
                codes::EXPENSE_BELOW_PAID,
                "The amount cannot be less than what is already paid. Change or delete a payment first.",
            ));
        }
        let payment_keys: Vec<String> = payments.iter().map(|p| p.key.clone()).collect();
        let settled = settlement::settled_payment_keys(db, &payment_keys).await?;
        if !settled.is_empty()
            && (body.amount_cents != expense.amount_cents
                || body.category_key != expense.category_key
                || body.payee_key != expense.payee_key
                || body.payee_name.is_some())
        {
            return Err(AppError::conflict(
                codes::EXPENSE_PAYMENT_SETTLES_RECEIPTS,
                "This paid supplier invoices, so its amount, category and supplier cannot change.",
            ));
        }

        let category = cash_categories::service::category_for_expense(db, &body.category_key).await?;
        let item_description = item_description_for(&category, body.item_description.as_deref())?;
        let due_date = checked_due_date(body.due_date.as_deref(), body.amount_cents > paid)?;
        let reference_no = clean_text("The reference", body.reference_no.as_deref(), REFERENCE_MAX)?;
        let note = clean_text("The note", body.note.as_deref(), TEXT_MAX)?;
        let typed_payee = clean_text("The name", body.payee_name.as_deref(), NAME_MAX)?;
        // Last, because a typed name is saved to the payee list.
        let paid_to = payees::service::paid_to(
            db,
            category.movement_type,
            body.payee_key.as_deref(),
            typed_payee,
        )
        .await?;
        let month = expense_date.format("%Y-%m").to_string();
        let moved = category.key != expense.category_key
            || paid_to.key != expense.payee_key
            || month != expense.expense_date[..7];
        if category.movement_type == CashMovementType::RentAndBills
            && moved
            && !body.confirm_duplicate
        {
            recurring_expenses::service::refuse_paid_month(
                db,
                recurring_expenses::service::MonthPayment {
                    category_key: &category.key,
                    category_name: &category.name,
                    payee_key: paid_to.key.as_deref(),
                    month: &month,
                    own_number: Some(&expense.expense_number),
                },
            )
            .await?;
        }

        let now = BsonDateTime::now();
        let changed = ExpenseDocument {
            expense_date: body.expense_date.trim().to_string(),
            category_key: category.key,
            item_description,
            payee_key: paid_to.key,
            payee_name: paid_to.name,
            amount_cents: body.amount_cents,
            due_date,
            reference_no,
            note,
            version: expense.version + 1,
            updated_at: now,
            ..expense
        };
        if !repository::save_expense(db, &changed, expected_version).await? {
            return Err(version_conflict("expense", expected_version, expected_version + 1, None));
        }
        detail_of(db, &changed).await
    })
    .await
}

/// Deletes an expense and every payment made against it, together. Refused while a payment paid
/// supplier invoices.
pub async fn delete_expense(
    db: &Db,
    key: &str,
    expected_version: i64,
    deleted_by_name: String,
    body: RemoveExpenseRequest,
) -> AppResult<RemovedExpense> {
    tracked("expenses.deleted", async move {
        let expense = find_live(db, key).await?;
        require_version(&expense, expected_version)?;
        let reason = checked_reason(&body.reason)?;
        let payments = repository::list_payments_for(db, key).await?;
        let payment_keys: Vec<String> = payments.iter().map(|p| p.key.clone()).collect();
        if !settlement::settled_payment_keys(db, &payment_keys)
            .await?
            .is_empty()
        {
            return Err(AppError::conflict(
                codes::EXPENSE_PAYMENT_SETTLES_RECEIPTS,
                "This paid supplier invoices, so it cannot be deleted.",
            ));
        }

        let now = BsonDateTime::now();
        let mut tx = db.begin().await?;
        for payment in payments {
            let payment_version = payment.version;
            let deleted = ExpensePaymentDocument {
                version: payment.version + 1,
                updated_at: now,
                deleted_at: Some(now),
                deleted_by_name_snapshot: Some(deleted_by_name.clone()),
                delete_reason: Some(reason.clone()),
                ..payment
            };
            if !repository::save_payment(&mut tx, &deleted, payment_version).await? {
                return Err(version_conflict(
                    "payment",
                    payment_version,
                    payment_version + 1,
                    None,
                ));
            }
        }
        let removed = RemovedExpense {
            key: expense.key.clone(),
            number: expense.expense_number.clone(),
        };
        let deleted = ExpenseDocument {
            version: expense.version + 1,
            updated_at: now,
            deleted_at: Some(now),
            deleted_by_name_snapshot: Some(deleted_by_name),
            delete_reason: Some(reason),
            ..expense
        };
        if !repository::save_expense(&mut tx, &deleted, expected_version).await? {
            return Err(version_conflict(
                "expense",
                expected_version,
                expected_version + 1,
                None,
            ));
        }
        tx.commit().await?;
        Ok(removed)
    })
    .await
}
