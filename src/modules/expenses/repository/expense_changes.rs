use super::expenses_repository::{expenses, payments};
use crate::clients::sqlite::bson_to_iso;
use crate::clients::uow::{Backend, Unit};
use crate::core::error::AppResult;
use crate::modules::expenses::model::{ExpenseDocument, ExpensePaymentDocument};
use mongodb::bson::doc;

/// Writes an edited or deleted expense over the stored one, but only while the stored copy is still
/// at `expected_version` and not deleted. `false` means nothing was written: someone else changed
/// the expense first.
pub(crate) async fn save_expense(
    unit: impl Into<Unit<'_>>,
    document: &ExpenseDocument,
    expected_version: i64,
) -> AppResult<bool> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = expenses(db)
                .replace_one_in(
                    doc! {
                        "key": &document.key,
                        "version": expected_version,
                        "deleted_at": { "$exists": false },
                    },
                    document,
                    session,
                )
                .await?;
            Ok(result.matched_count == 1)
        }
        Backend::Sqlite(mut conn) => {
            let result = sqlx::query(
                "UPDATE expenses SET expense_date = ?, category_key = ?, item_description = ?,
                    payee_key = ?, payee_name = ?, amount_cents = ?, due_date = ?, reference_no = ?,
                    note = ?, version = ?, updated_at = ?, deleted_at = ?,
                    deleted_by_name_snapshot = ?, delete_reason = ?
                 WHERE key = ? AND version = ? AND deleted_at IS NULL",
            )
            .bind(&document.expense_date)
            .bind(&document.category_key)
            .bind(&document.item_description)
            .bind(&document.payee_key)
            .bind(&document.payee_name)
            .bind(document.amount_cents)
            .bind(&document.due_date)
            .bind(&document.reference_no)
            .bind(&document.note)
            .bind(document.version)
            .bind(bson_to_iso(&document.updated_at))
            .bind(document.deleted_at.as_ref().map(bson_to_iso))
            .bind(&document.deleted_by_name_snapshot)
            .bind(&document.delete_reason)
            .bind(&document.key)
            .bind(expected_version)
            .execute(&mut *conn)
            .await?;
            Ok(result.rows_affected() == 1)
        }
    }
}

/// Writes an edited or deleted payment over the stored one, under the same version rule as
/// [`save_expense`].
pub(crate) async fn save_payment(
    unit: impl Into<Unit<'_>>,
    document: &ExpensePaymentDocument,
    expected_version: i64,
) -> AppResult<bool> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = payments(db)
                .replace_one_in(
                    doc! {
                        "key": &document.key,
                        "version": expected_version,
                        "deleted_at": { "$exists": false },
                    },
                    document,
                    session,
                )
                .await?;
            Ok(result.matched_count == 1)
        }
        Backend::Sqlite(mut conn) => {
            let result = sqlx::query(
                "UPDATE expense_payments SET amount_cents = ?, paid_from = ?, paid_on = ?,
                    reference_no = ?, note = ?, version = ?, updated_at = ?, deleted_at = ?,
                    deleted_by_name_snapshot = ?, delete_reason = ?
                 WHERE key = ? AND version = ? AND deleted_at IS NULL",
            )
            .bind(document.amount_cents)
            .bind(document.paid_from.as_str())
            .bind(&document.paid_on)
            .bind(&document.reference_no)
            .bind(&document.note)
            .bind(document.version)
            .bind(bson_to_iso(&document.updated_at))
            .bind(document.deleted_at.as_ref().map(bson_to_iso))
            .bind(&document.deleted_by_name_snapshot)
            .bind(&document.delete_reason)
            .bind(&document.key)
            .bind(expected_version)
            .execute(&mut *conn)
            .await?;
            Ok(result.rows_affected() == 1)
        }
    }
}
