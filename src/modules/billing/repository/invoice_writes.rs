//! Invoice inserts and status updates.

use super::billing_shared::invoices;
use super::invoice_from_sqlite_row;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex, now_utc_iso};
use crate::clients::uow::Backend;
use crate::clients::uow::Unit;
use crate::core::error::AppResult;
use crate::modules::billing::model::InvoiceDocument;

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Document, doc};

pub(crate) async fn insert_invoice(
    unit: impl Into<Unit<'_>>,
    mut document: InvoiceDocument,
) -> AppResult<InvoiceDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = invoices(db).insert_one_in(&document, session).await?;
            document.id = Some(
                result
                    .inserted_id
                    .as_object_id()
                    .expect("inserted_id is always an ObjectId for an auto-generated _id"),
            );
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document
                .id
                .map(|oid| oid.to_hex())
                .unwrap_or_else(generate_id_hex);
            let items_json = serde_json::to_string(&document.items)?;
            let split_payments_json = document
                .split_payments
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?;
            let shop_profile_json = serde_json::to_string(&document.shop_profile_snapshot)?;
            let created_at_iso = bson_to_iso(&document.created_at);
            let updated_at_iso = bson_to_iso(&document.updated_at);
            let voided_at_iso = document.voided_at.as_ref().map(bson_to_iso);
            let closed_at_iso = document.closed_at.as_ref().map(bson_to_iso);
            let status_str = serde_json::to_value(document.status)?
                .as_str()
                .expect("a status serializes as a string")
                .to_string();

            sqlx::query(
                r#"
                INSERT INTO invoices (
                    key, id, invoice_number, customer_key, customer_name_snapshot,
                    customer_phone_snapshot, customer_address_snapshot, cashier_id,
                    cashier_name_snapshot, items, subtotal_cents, discount_type,
                    discount_value, discount_cents, total_cents, advance_cents, payment_method,
                    split_payments, is_credit, amount_received_cents, change_due_cents,
                    due_date, card_last4, card_ref, online_ref, online_note, status,
                    notes, shop_profile_snapshot, warranty_terms_snapshot, document_selection,
                    voided_at, voided_by, voided_reason, closed_at, closed_by,
                    refunded_cents, credit_note_count, session_key, version, created_at, updated_at, updated_by_device
                ) VALUES (
                    ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?,
                    ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?
                )
                "#,
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.invoice_number)
            .bind(&document.customer_key)
            .bind(&document.customer_name_snapshot)
            .bind(&document.customer_phone_snapshot)
            .bind(&document.customer_address_snapshot)
            .bind(&document.cashier_id)
            .bind(&document.cashier_name_snapshot)
            .bind(&items_json)
            .bind(document.subtotal_cents)
            .bind(&document.discount_type)
            .bind(document.discount_value)
            .bind(document.discount_cents)
            .bind(document.total_cents)
            .bind(document.advance_cents)
            .bind(&document.payment_method)
            .bind(&split_payments_json)
            .bind(if document.is_credit { 1 } else { 0 })
            .bind(document.amount_received_cents)
            .bind(document.change_due_cents)
            .bind(&document.due_date)
            .bind(&document.card_last4)
            .bind(&document.card_ref)
            .bind(&document.online_ref)
            .bind(&document.online_note)
            .bind(&status_str)
            .bind(&document.notes)
            .bind(&shop_profile_json)
            .bind(&document.warranty_terms_snapshot)
            .bind(&document.document_selection)
            .bind(&voided_at_iso)
            .bind(&document.voided_by)
            .bind(&document.voided_reason)
            .bind(&closed_at_iso)
            .bind(&document.closed_by)
            .bind(document.refunded_cents)
            .bind(document.credit_note_count)
            .bind(&document.session_key)
            .bind(document.version)
            .bind(&created_at_iso)
            .bind(&updated_at_iso)
            .bind(&document.updated_by_device)
            .execute(&mut *conn)
            .await?;

            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

/// The one narrow mutator invoices ever get after creation — flips
/// `status` (and, for a void/close, the `voided_*`/`closed_*` fields) via
/// `$set`. No general "update an invoice" repository function exists (D3).
/// Matches only the version the caller read; `None` means someone else wrote the invoice since.
pub(crate) async fn update_invoice_status(
    unit: impl Into<Unit<'_>>,
    id: ObjectId,
    expected_version: i64,
    set_doc: Document,
) -> AppResult<Option<InvoiceDocument>> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => Ok(crate::in_session!(
            invoices(db)
                .find_one_and_update(
                    doc! { "_id": id, "version": expected_version },
                    doc! { "$set": set_doc, "$inc": { "version": 1 } },
                )
                .return_document(mongodb::options::ReturnDocument::After),
            session
        )?),
        Backend::Sqlite(mut conn) => {
            let id_hex = id.to_hex();
            let mut assignments = vec![
                "version = version + 1".to_string(),
                "updated_at = ?".to_string(),
            ];
            let now_iso = now_utc_iso();
            let mut bindings: Vec<String> = vec![now_iso];

            if let Ok(status) = set_doc.get_str("status") {
                assignments.push("status = ?".to_string());
                bindings.push(status.to_string());
            }
            if let Ok(voided_at) = set_doc.get_datetime("voided_at") {
                assignments.push("voided_at = ?".to_string());
                bindings.push(bson_to_iso(voided_at));
            }
            if let Ok(voided_by) = set_doc.get_str("voided_by") {
                assignments.push("voided_by = ?".to_string());
                bindings.push(voided_by.to_string());
            }
            if let Ok(voided_reason) = set_doc.get_str("voided_reason") {
                assignments.push("voided_reason = ?".to_string());
                bindings.push(voided_reason.to_string());
            }
            if let Ok(closed_at) = set_doc.get_datetime("closed_at") {
                assignments.push("closed_at = ?".to_string());
                bindings.push(bson_to_iso(closed_at));
            }
            if let Ok(closed_by) = set_doc.get_str("closed_by") {
                assignments.push("closed_by = ?".to_string());
                bindings.push(closed_by.to_string());
            }

            let sql = format!(
                "UPDATE invoices SET {} WHERE id = ? AND version = ? RETURNING *",
                assignments.join(", ")
            );
            let mut query = sqlx::query(&sql);
            for b in bindings {
                query = query.bind(b);
            }
            query
                .bind(&id_hex)
                .bind(expected_version)
                .fetch_optional(&mut *conn)
                .await?
                .as_ref()
                .map(invoice_from_sqlite_row)
                .transpose()
        }
    }
}
