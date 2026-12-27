use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::modules::billing::service as billing_service;
use crate::modules::billing::service::{
    credit_notes as billing_credit_notes_service, payments as billing_payments_service,
};
use crate::modules::customers::service as customers_service;
use crate::modules::employees::service as employees_service;
use crate::modules::inventory::service::{
    category as inventory_category, product as inventory_product,
    product_serial as inventory_product_serial, stock as inventory_stock,
};
use crate::modules::print_jobs::service as print_jobs_service;
use crate::modules::purchases::service::{
    credit as purchases_credit_service, purchase as purchases_service,
    receipt as purchases_receipt_service, settlement as purchases_settlement_service,
};
use crate::modules::quotations::service as quotations_service;
use crate::modules::repairs::service as repairs_service;
use crate::modules::supplier_products::service::link as supplier_products_service;
use crate::modules::suppliers::service as suppliers_service;
use crate::modules::sync::resources::snake_to_camel;
use mongodb::bson::Document;
use serde_json::Value;

/// Turns raw documents into the same DTOs the REST read endpoints return, the form in which every
/// record travels between a device and the cloud.
///
/// A row that arrives by pull must be indistinguishable from the same row in a snapshot — same
/// camelCase field names, same resolved display fields, no BSON `$oid`/`$date` wrappers.
/// Serializing the raw `Document` instead would write structurally different rows for the same
/// entity depending only on which path happened to deliver it.
pub(crate) async fn hydrate(
    db: &Db,
    resource: &str,
    documents: Vec<Document>,
) -> AppResult<Vec<Value>> {
    let values = match resource {
        "products" => to_values(inventory_product::hydrate_sync_documents(db, documents).await?)?,
        "categories" => {
            to_values(inventory_category::hydrate_sync_documents(db, documents).await?)?
        }
        "suppliers" => to_values(suppliers_service::hydrate_sync_documents(documents)?)?,
        "supplierProducts" | "supplier_products" => to_values(
            supplier_products_service::hydrate_sync_documents(documents)?,
        )?,
        "purchases" => to_values(purchases_service::hydrate_sync_documents(db, documents).await?)?,
        "purchaseReceipts" | "purchase_receipts" => to_values(
            purchases_receipt_service::hydrate_sync_documents(documents)?,
        )?,
        "receiptSettlements" | "receipt_settlements" => to_values(
            purchases_settlement_service::hydrate_sync_documents(documents)?,
        )?,
        "supplierCredits" | "supplier_credits" => {
            to_values(purchases_credit_service::hydrate_sync_documents(documents)?)?
        }
        "receiptCharges" | "receipt_charges" => to_values(
            purchases_receipt_service::hydrate_charge_documents(documents)?,
        )?,
        // The money ledgers and shop rules travel as stored, in camelCase: a device writes every
        // column back, and the REST DTOs leave some out (`normalized_name`, an attachment's
        // image) or add figures worked out on read.
        "expenses"
        | "expensePayments"
        | "expense_payments"
        | "shopProfiles"
        | "shop_profiles"
        | "drawerState"
        | "drawer_state"
        | "registerSessions"
        | "register_sessions"
        | "cashMovements"
        | "cash_movements"
        | "notifications"
        | "notificationReads"
        | "notification_reads"
        | "payees"
        | "cashCategories"
        | "cash_categories"
        | "recurringExpenses"
        | "recurring_expenses"
        | "incomes"
        | "accountOpenings"
        | "account_openings"
        | "balanceOpenings"
        | "balance_openings"
        | "advanceRecoveries"
        | "advance_recoveries"
        | "attachments"
        | "cashSettings"
        | "cash_settings"
        | "bundles"
        | "advances"
        | "advanceSettlements"
        | "advance_settlements" => documents
            .into_iter()
            .map(stored_fields_to_json)
            .collect::<AppResult<_>>()?,
        "stockMovements" | "stock_movements" => {
            to_values(inventory_stock::hydrate_sync_documents(documents)?)?
        }
        "stockBatches" | "stock_batches" => to_values(
            crate::modules::inventory::service::stock_batch::hydrate_sync_documents(documents)?,
        )?,
        "customers" => to_values(customers_service::hydrate_sync_documents(documents)?)?,
        // Unlike every other arm here, `employees::hydrate_sync_documents` is
        // async and takes `db` — it enriches each row with a live-resolved
        // `login` summary, the same cross-module lookup a REST read performs
        // (see `modules::employees::service::hydrate_sync_documents`).
        "employees" => to_values(employees_service::hydrate_sync_documents(db, documents).await?)?,
        "repairs" => to_values(repairs_service::hydrate_sync_documents(documents)?)?,
        "printJobs" | "print_jobs" => {
            to_values(print_jobs_service::hydrate_sync_documents(documents)?)?
        }
        "invoices" => to_values(billing_service::hydrate_sync_documents(documents)?)?,
        "payments" => to_values(billing_payments_service::hydrate_sync_documents(documents)?)?,
        "creditNotes" => to_values(billing_credit_notes_service::hydrate_sync_documents(
            documents,
        )?)?,
        "quotations" => to_values(quotations_service::hydrate_sync_documents(documents)?)?,
        "productSerials" => {
            to_values(inventory_product_serial::hydrate_sync_documents(documents)?)?
        }
        // Sync transport only: the record carries the password hash (see
        // `users::sync_payload`), so nothing but the sync paths may reach this arm.
        "users" => to_values(crate::modules::users::sync_payload::hydrate_sync_documents(
            documents,
        )?)?,
        "warranties" => to_values(crate::modules::warranties::service::hydrate_sync_documents(
            documents,
        )?)?,
        "warrantyEvents" | "warranty_events" => to_values(
            crate::modules::warranties::service::hydrate_sync_events(documents)?,
        )?,
        "warrantyClaims" | "warranty_claims" => to_values(
            crate::modules::warranties::service::hydrate_sync_claims(documents)?,
        )?,
        "repairServices" | "repair_service_templates" => to_values(
            crate::modules::repairs::service::hydrate_sync_services(documents)?,
        )?,
        "printServices" | "print_service_templates" => {
            to_values(print_jobs_service::hydrate_sync_services(documents)?)?
        }
        "printFrameSizes" | "print_frame_sizes" => {
            to_values(print_jobs_service::hydrate_sync_frame_sizes(documents)?)?
        }
        _ => {
            return Err(AppError::internal(format!(
                "no sync hydrator for resource '{resource}'"
            )));
        }
    };
    Ok(values)
}

/// A stored document as the camelCase JSON a device applies: `_id` becomes `id`, dates become
/// RFC 3339 text, and the tenant marker (`tenant_id`) never leaves the cloud.
fn stored_fields_to_json(document: Document) -> AppResult<Value> {
    fn convert(value: mongodb::bson::Bson) -> AppResult<Value> {
        use mongodb::bson::Bson;
        Ok(match value {
            Bson::ObjectId(id) => Value::String(id.to_hex()),
            Bson::DateTime(date) => Value::String(date.to_chrono().to_rfc3339()),
            Bson::Document(inner) => Value::Object(
                inner
                    .into_iter()
                    .map(|(k, v)| Ok((snake_to_camel(&k), convert(v)?)))
                    .collect::<AppResult<_>>()?,
            ),
            Bson::Array(items) => {
                Value::Array(items.into_iter().map(convert).collect::<AppResult<_>>()?)
            }
            Bson::String(text) => Value::String(text),
            Bson::Boolean(flag) => Value::Bool(flag),
            Bson::Int32(n) => Value::from(n),
            Bson::Int64(n) => Value::from(n),
            Bson::Double(n) => Value::from(n),
            Bson::Null => Value::Null,
            // The ledger rows hold only the types above; anything else would be a field this
            // conversion has not been taught, and sending it as empty would erase it.
            other => {
                return Err(AppError::internal(format!(
                    "cannot send a stored {:?} value to a device",
                    other.element_type()
                )));
            }
        })
    }
    Ok(Value::Object(
        document
            .into_iter()
            .filter(|(key, _)| key != crate::core::tenancy::TENANT_FIELD)
            .map(|(key, value)| {
                let name = if key == "_id" {
                    "id".to_string()
                } else {
                    snake_to_camel(&key)
                };
                Ok((name, convert(value)?))
            })
            .collect::<AppResult<_>>()?,
    ))
}

fn to_values<T: serde::Serialize>(items: Vec<T>) -> AppResult<Vec<Value>> {
    items
        .into_iter()
        .map(|item| serde_json::to_value(item).map_err(Into::into))
        .collect()
}

/// Tells cloud sync that `keys` of `table` were removed outright, so devices
/// remove them too (a hard delete leaves the change stream nothing to read).
/// Call it right after the Mongo delete; a no-op everywhere but the cloud.
pub(crate) async fn record_hard_deletes(db: &Db, table: &str, keys: &[String]) -> AppResult<()> {
    super::super::cloud_store::record_hard_deletes(db, table, keys).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synced resource without an arm in `hydrate` can never leave a device or enter the cloud's
    /// change feed, so every one of them must be known to it.
    #[tokio::test]
    async fn every_synced_resource_has_a_hydrator() {
        use crate::clients::sqlite;
        use crate::core::logging::SqlLogging;
        use crate::modules::sync::resources::SYNC_RESOURCES;

        let pool = sqlite::connect("sqlite::memory:", SqlLogging::Off)
            .await
            .expect("an in-memory database opens");
        let db = Db::Sqlite(pool);
        for resource in SYNC_RESOURCES.iter().map(|spec| spec.name) {
            let hydrated = hydrate(&db, resource, Vec::new()).await;
            assert!(hydrated.is_ok(), "{resource}: {hydrated:?}");
        }
    }
}
