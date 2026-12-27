//! Mongo and SQLite access for invoice records, specifically invoice mutation helpers
//! for credit notes, voiding, and closing.

use crate::clients::sqlite::now_utc_iso;
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::error::AppResult;
use crate::domain::billing::{InvoiceItem, InvoiceStatus};
use crate::modules::billing::model::InvoiceDocument;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, doc};

fn invoices(db: &TenantDatabase) -> ScopedCollection<InvoiceDocument> {
    db.collection("invoices")
}

/// Atomically updates an invoice's items (with updated `returned_quantity`)
/// and status, and increments its `refunded_cents`/`credit_note_count` totals
/// and version. Used both when a credit note is created (positive
/// `refunded_cents_delta`/`credit_note_count_delta`) and when one is voided
/// (negative deltas reversing the same fields).
///
/// `expected_version` guards this as an optimistic-locking write: the filter
/// requires the document's current `version` to match, so a concurrent write
/// that already bumped it (e.g. a second credit note against the same
/// invoice) causes this to match zero documents and return `Ok(None)`
/// instead of silently overwriting the other write's `items`/totals.
pub(crate) async fn update_invoice_credit_note_progress(
    unit: impl Into<Unit<'_>>,
    id: ObjectId,
    items: Vec<InvoiceItem>,
    status: InvoiceStatus,
    refunded_cents_delta: i64,
    credit_note_count_delta: i64,
    expected_version: i64,
) -> AppResult<Option<InvoiceDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let bson_items = items
                .iter()
                .map(|item| {
                    bson::serialize_to_document(item).map_err(crate::core::error::AppError::from)
                })
                .collect::<Result<Vec<_>, _>>()?;
            let now = BsonDateTime::now();
            Ok(crate::in_session!(
                invoices(db)
                    .find_one_and_update(
                        doc! { "_id": id, "version": expected_version },
                        doc! {
                            "$set": {
                                "items": bson_items,
                                "status": status.as_str(),
                                "updated_at": now,
                            },
                            "$inc": {
                                "refunded_cents": refunded_cents_delta,
                                "credit_note_count": credit_note_count_delta,
                                "version": 1,
                            }
                        },
                    )
                    .return_document(mongodb::options::ReturnDocument::After),
                session
            )?)
        }
        Backend::Sqlite(mut conn) => {
            let row = sqlx::query(
                r#"
                UPDATE invoices SET
                    items = ?,
                    status = ?,
                    refunded_cents = refunded_cents + ?,
                    credit_note_count = credit_note_count + ?,
                    version = version + 1,
                    updated_at = ?
                WHERE id = ? AND version = ? AND deleted_at IS NULL
                RETURNING *
                "#,
            )
            .bind(serde_json::to_string(&items)?)
            .bind(status.as_str())
            .bind(refunded_cents_delta)
            .bind(credit_note_count_delta)
            .bind(now_utc_iso())
            .bind(id.to_hex())
            .bind(expected_version)
            .fetch_optional(&mut *conn)
            .await?;
            row.as_ref().map(super::invoice_from_sqlite_row).transpose()
        }
    }
}
