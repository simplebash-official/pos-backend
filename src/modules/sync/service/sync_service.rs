use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::sync::{
    ResourceChanges, ResourceSyncStatus, SyncChangesQuery, SyncChangesResponse, SyncStatusResponse,
};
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
use crate::modules::sync::cursor::{DecodedCursor, decode_cursor, encode_cursor};
use crate::modules::sync::repository;
use chrono::Utc;
use mongodb::bson::Document;
use serde_json::Value;
use std::collections::HashMap;

const DEFAULT_LIMIT: u64 = 500;

const MAX_LIMIT: u64 = 500;

/// Collections whose REST routes are Admin-only (`AdminUser` on every
/// suppliers / supplier-products / purchases route — pricing and cost data).
/// The delta feed must not hand them to anyone the REST API would refuse.
const ADMIN_ONLY_COLLECTIONS: &[&str] = &["suppliers", "supplier_products", "purchases"];

/// Maps a caller-supplied resource name to its collection, accepting the
/// snake_case spelling of the two multi-word names as an alias.
fn collection_for(resource: &str) -> Option<&'static str> {
    SYNCABLE
        .iter()
        .find(|(name, collection)| {
            *name == resource
                || (resource == "supplier_products" && *collection == "supplier_products")
                || (resource == "stock_movements" && *collection == "stock_movements")
                || (resource == "stock_batches" && *collection == "stock_batches")
                || (resource == "print_jobs" && *collection == "print_jobs")
        })
        .map(|(_, collection)| *collection)
}

fn parse_cursors_map(query: &SyncChangesQuery) -> AppResult<HashMap<String, String>> {
    let mut map = HashMap::new();

    if let Some(ref cursors_raw) = query.cursors {
        let trimmed = cursors_raw.trim();
        if trimmed.starts_with('{') {
            if let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(trimmed) {
                map.extend(parsed);
            }
        } else {
            for pair in trimmed.split(',') {
                if let Some((k, v)) = pair.split_once('=') {
                    map.insert(k.trim().to_string(), v.trim().to_string());
                }
            }
        }
    }

    if let Some(ref since) = query.since
        && let Some(ref resources) = query.resources
    {
        for r in resources.split(',') {
            let name = r.trim();
            if !name.is_empty() && !map.contains_key(name) {
                map.insert(name.to_string(), since.clone());
            }
        }
    }

    Ok(map)
}

/// `caller_is_admin == false` silently drops the Admin-only resources
/// (`ADMIN_ONLY_COLLECTIONS`) from the response, the same way an unknown
/// resource name is skipped.
pub async fn get_changes(
    db: &Db,
    query: SyncChangesQuery,
    caller_is_admin: bool,
) -> AppResult<SyncChangesResponse> {
    let server_time = Utc::now();
    let requested_limit = query.limit.unwrap_or(DEFAULT_LIMIT);
    // `limit = 0` means "tell me the cursor, send me nothing".
    let cursor_only = requested_limit == 0;
    let limit = if cursor_only {
        0
    } else {
        requested_limit.clamp(1, MAX_LIMIT)
    };
    let cursors_map = parse_cursors_map(&query)?;

    let requested_resources: Vec<String> = match query.resources {
        Some(ref res_str) => res_str
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => SYNCABLE.iter().map(|(name, _)| name.to_string()).collect(),
    };

    let mut changes = HashMap::new();

    for resource in requested_resources {
        let Some(collection_name) = collection_for(&resource) else {
            continue;
        };
        if !caller_is_admin && ADMIN_ONLY_COLLECTIONS.contains(&collection_name) {
            continue;
        }

        let cursor_str_opt = cursors_map
            .get(&resource)
            .or_else(|| cursors_map.get(collection_name));
        let decoded_cursor: Option<DecodedCursor> = match cursor_str_opt {
            Some(s) if !s.is_empty() => Some(decode_cursor(s)?),
            _ => None,
        };
        let is_full = decoded_cursor.is_none();

        if cursor_only {
            let marker = repository::fetch_latest_change_marker(db, collection_name).await?;
            let next_cursor = marker.map(|(ts, key)| encode_cursor(ts.to_chrono(), &key));
            changes.insert(
                resource,
                serde_json::to_value(ResourceChanges::<Value> {
                    full: is_full,
                    items: Vec::new(),
                    deleted: Vec::new(),
                    next_cursor,
                    has_more: false,
                    unchanged: false,
                })?,
            );
            continue;
        }

        let raw_docs = repository::fetch_collection_changes(
            db,
            collection_name,
            decoded_cursor.as_ref(),
            (limit + 1) as i64,
        )
        .await?;

        let has_more = raw_docs.len() as u64 > limit;
        let docs = if has_more {
            &raw_docs[..limit as usize]
        } else {
            &raw_docs[..]
        };

        let mut live_docs: Vec<Document> = Vec::new();
        let mut deleted = Vec::new();

        let mut last_updated = decoded_cursor.as_ref().map(|c| c.timestamp);
        let mut last_key = decoded_cursor.as_ref().and_then(|c| c.key.clone());

        for doc in docs {
            let key = crate::modules::sync::apply_mongo::required_str(doc, "key")?.to_string();
            let is_deleted = doc
                .get("deleted_at")
                .is_some_and(|v| !matches!(v, mongodb::bson::Bson::Null));

            if let Ok(updated_dt) = doc.get_datetime("updated_at") {
                last_updated = Some(updated_dt.to_chrono());
                last_key = Some(key.clone());
            }

            if is_deleted {
                deleted.push(key);
            } else {
                live_docs.push(doc.clone());
            }
        }

        // Nothing moved: no rows came back and the cursor has nowhere to
        // advance to. Say so explicitly rather than echoing the caller's own
        // cursor back and leaving them to guess.
        let unchanged = !is_full && docs.is_empty();

        let items = hydrate(db, &resource, live_docs).await?;

        let next_cursor = match (last_updated, last_key) {
            (Some(ts), Some(k)) => Some(encode_cursor(ts, &k)),
            _ => cursor_str_opt.cloned(),
        };

        changes.insert(
            resource,
            serde_json::to_value(ResourceChanges {
                full: is_full,
                items,
                deleted,
                next_cursor,
                has_more,
                unchanged,
            })?,
        );
    }

    Ok(SyncChangesResponse {
        server_time,
        changes,
    })
}

/// Returns the sync status.
pub async fn get_sync_status(db: &Db) -> AppResult<SyncStatusResponse> {
    let mut resources = HashMap::new();

    for (resource_name, collection_name) in SYNCABLE {
        if let Some((updated_at, key)) =
            repository::fetch_latest_change_marker(db, collection_name).await?
        {
            let timestamp = updated_at.to_chrono();
            resources.insert(
                resource_name.to_string(),
                ResourceSyncStatus {
                    last_updated_at: timestamp,
                    cursor: encode_cursor(timestamp, &key),
                },
            );
        }
    }

    Ok(SyncStatusResponse {
        server_time: Utc::now(),
        resources,
        setup_completed: false,
        sample_data_loaded: false,
    })
}

/// Turns a page of raw documents into the same DTOs the REST read endpoints
/// return.
///
/// This is the whole point of the module. The client mirrors both feeds into
/// one local table, so a row arriving by delta must be indistinguishable
/// from the same row arriving in a snapshot — same camelCase field names,
/// same resolved display fields, no BSON `$oid`/`$date` wrappers. Serializing
/// the raw `Document` instead would write structurally different rows for the
/// same entity depending only on which feed happened to deliver it.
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
        // `users::sync_payload`). `users` is not in `SYNCABLE`, so the legacy
        // `/sync/changes` feed can never reach this arm.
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
    fn camel(snake: &str) -> String {
        let mut out = String::with_capacity(snake.len());
        let mut upper = false;
        for c in snake.chars() {
            if c == '_' {
                upper = true;
            } else if upper {
                out.extend(c.to_uppercase());
                upper = false;
            } else {
                out.push(c);
            }
        }
        out
    }
    fn convert(value: mongodb::bson::Bson) -> AppResult<Value> {
        use mongodb::bson::Bson;
        Ok(match value {
            Bson::ObjectId(id) => Value::String(id.to_hex()),
            Bson::DateTime(date) => Value::String(date.to_chrono().to_rfc3339()),
            Bson::Document(inner) => Value::Object(
                inner
                    .into_iter()
                    .map(|(k, v)| Ok((camel(&k), convert(v)?)))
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
                    camel(&key)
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

/// The resources a client may sync, paired with the collection each reads
/// from. `subcategories` is deliberately absent: a subcategory is not an
/// independent entity to the client, it is a field on the category it
/// belongs to, and `hydrate` folds it in there (see
/// `inventory::service::category::hydrate_sync_documents`).
pub(super) const SYNCABLE: &[(&str, &str)] = &[
    ("products", "products"),
    ("categories", "categories"),
    ("suppliers", "suppliers"),
    ("supplierProducts", "supplier_products"),
    ("purchases", "purchases"),
    ("stockMovements", "stock_movements"),
    ("stockBatches", "stock_batches"),
    ("customers", "customers"),
    ("employees", "employees"),
    ("repairs", "repairs"),
    ("printJobs", "print_jobs"),
    ("invoices", "invoices"),
    ("payments", "payments"),
    ("creditNotes", "credit_notes"),
    ("productSerials", "product_serials"),
];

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
        let synced = SYNC_RESOURCES.iter().map(|spec| spec.name);
        let legacy_feed = SYNCABLE.iter().map(|(name, _table)| *name);
        for resource in synced.chain(legacy_feed) {
            let hydrated = hydrate(&db, resource, Vec::new()).await;
            assert!(hydrated.is_ok(), "{resource}: {hydrated:?}");
        }
    }
}
