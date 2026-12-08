//! Reads for `service::gross_profit`. Both engines return the same rows and the sums are done
//! once, in Rust, so the desktop and the cloud cannot disagree.

use crate::clients::db::Db;
use crate::clients::sqlite::to_bson_datetime;
use crate::clients::tenant_db::TenantDatabase;
use crate::core::error::AppResult;
use crate::domain::billing::{CreditNoteItem, CreditNoteResolution, InvoiceItem};
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqlitePool};

/// A bill that was not voided.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct BillRow {
    pub cashier_id: String,
    pub cashier_name_snapshot: String,
    pub customer_key: Option<String>,
    pub customer_name_snapshot: Option<String>,
    pub customer_phone_snapshot: Option<String>,
    pub total_cents: i64,
    pub items: Vec<InvoiceItem>,
    pub created_at: BsonDateTime,
}

/// A credit note that was not voided.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ReturnRow {
    pub cashier_id: String,
    pub cashier_name_snapshot: String,
    pub customer_key: Option<String>,
    pub customer_name_snapshot: Option<String>,
    pub net_refund_cents: i64,
    pub returned_items: Vec<CreditNoteItem>,
    pub exchange_items: Vec<InvoiceItem>,
    pub resolution: Option<CreditNoteResolution>,
    pub created_at: BsonDateTime,
}

/// A delivered repair or print job no bill charges for: free work, a warranty rework, or a job
/// whose bill was voided.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct UnbilledJobRow {
    pub key: String,
    pub customer_key: String,
    pub customer_name: String,
    pub customer_phone: String,
    pub cost_cents: i64,
    /// Always set on newly delivered jobs; legacy delivered jobs may lack it, in which case
    /// callers fall back to `updated_at`.
    pub delivered_at: Option<BsonDateTime>,
    pub updated_at: BsonDateTime,
}

fn between(start: DateTime<Utc>, end: DateTime<Utc>) -> Document {
    doc! {
        "$gte": BsonDateTime::from_chrono(start),
        "$lt": BsonDateTime::from_chrono(end),
    }
}

/// The documents of `collection` matching `filter`, reading only `fields`.
async fn find_rows<T: DeserializeOwned>(
    db: &TenantDatabase,
    collection: &str,
    filter: Document,
    fields: &[&str],
) -> AppResult<Vec<T>> {
    let projection: Document = fields
        .iter()
        .map(|field| (field.to_string(), 1.into()))
        .collect();
    let documents: Vec<Document> = db
        .collection::<Document>(collection)
        .find(filter)
        .projection(projection)
        .await?
        .try_collect()
        .await?;
    documents
        .into_iter()
        .map(|document| Ok(mongodb::bson::deserialize_from_document(document)?))
        .collect()
}

fn stored_json<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> AppResult<T> {
    Ok(serde_json::from_str(&row.try_get::<String, _>(column)?)?)
}

fn stored_time(row: &SqliteRow, column: &str) -> AppResult<BsonDateTime> {
    to_bson_datetime(&row.try_get::<String, _>(column)?)
}

/// Bills made in `[start, end)`.
pub(crate) async fn list_bills(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<BillRow>> {
    match db {
        Db::Mongo(db) => {
            // The shop snapshot, which can hold a logo, is deliberately not read.
            find_rows(
                db,
                "invoices",
                doc! { "status": { "$ne": "voided" }, "created_at": between(start, end) },
                &[
                    "cashier_id",
                    "cashier_name_snapshot",
                    "customer_key",
                    "customer_name_snapshot",
                    "customer_phone_snapshot",
                    "total_cents",
                    "items",
                    "created_at",
                ],
            )
            .await
        }
        Db::Sqlite(pool) => sqlite_bills(pool, start, end).await,
    }
}

async fn sqlite_bills(
    pool: &SqlitePool,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<BillRow>> {
    let rows = sqlx::query(
        "SELECT cashier_id, cashier_name_snapshot, customer_key, customer_name_snapshot, \
                customer_phone_snapshot, total_cents, items, created_at \
         FROM invoices WHERE status != 'voided' AND created_at >= ? AND created_at < ?",
    )
    .bind(start.to_rfc3339())
    .bind(end.to_rfc3339())
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(BillRow {
                cashier_id: row.try_get("cashier_id")?,
                cashier_name_snapshot: row.try_get("cashier_name_snapshot")?,
                customer_key: row.try_get("customer_key")?,
                customer_name_snapshot: row.try_get("customer_name_snapshot")?,
                customer_phone_snapshot: row.try_get("customer_phone_snapshot")?,
                total_cents: row.try_get("total_cents")?,
                items: stored_json(row, "items")?,
                created_at: stored_time(row, "created_at")?,
            })
        })
        .collect()
}

/// Returns that can count in `[start, end)`: made in it, or made earlier and inspected later,
/// which is when their goods may have gone back into stock.
pub(crate) async fn list_returns(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<ReturnRow>> {
    match db {
        Db::Mongo(db) => {
            find_rows(
                db,
                "credit_notes",
                doc! {
                    "status": { "$ne": "voided" },
                    "created_at": { "$lt": BsonDateTime::from_chrono(end) },
                    "$or": [
                        { "created_at": { "$gte": BsonDateTime::from_chrono(start) } },
                        { "resolution": { "$ne": null } },
                    ],
                },
                &[
                    "cashier_id",
                    "cashier_name_snapshot",
                    "customer_key",
                    "customer_name_snapshot",
                    "net_refund_cents",
                    "returned_items",
                    "exchange_items",
                    "resolution",
                    "created_at",
                ],
            )
            .await
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT cashier_id, cashier_name_snapshot, customer_key, customer_name_snapshot, \
                        net_refund_cents, returned_items, exchange_items, resolution, created_at \
                 FROM credit_notes \
                 WHERE status != 'voided' AND created_at < ? \
                   AND (created_at >= ? OR resolution IS NOT NULL)",
            )
            .bind(end.to_rfc3339())
            .bind(start.to_rfc3339())
            .fetch_all(pool)
            .await?;
            rows.iter()
                .map(|row| {
                    let resolution: Option<String> = row.try_get("resolution")?;
                    Ok(ReturnRow {
                        cashier_id: row.try_get("cashier_id")?,
                        cashier_name_snapshot: row.try_get("cashier_name_snapshot")?,
                        customer_key: row.try_get("customer_key")?,
                        customer_name_snapshot: row.try_get("customer_name_snapshot")?,
                        net_refund_cents: row.try_get("net_refund_cents")?,
                        returned_items: stored_json(row, "returned_items")?,
                        exchange_items: stored_json(row, "exchange_items")?,
                        resolution: resolution
                            .map(|text| serde_json::from_str(&text))
                            .transpose()?,
                        created_at: stored_time(row, "created_at")?,
                    })
                })
                .collect()
        }
    }
}

/// Delivered, unbilled repair and print jobs handed back in `[start, end)`, falling back to
/// `updated_at` for legacy delivered jobs that have no `delivered_at`.
pub(crate) async fn list_unbilled_jobs(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<(UnbilledJobKind, UnbilledJobRow)>> {
    let mut jobs = Vec::new();
    for (kind, table) in [
        (UnbilledJobKind::Repair, "repairs"),
        (UnbilledJobKind::Print, "print_jobs"),
    ] {
        let rows: Vec<UnbilledJobRow> = match db {
            Db::Mongo(db) => {
                find_rows(
                    db,
                    table,
                    doc! {
                        "status": "delivered",
                        "deleted_at": null,
                        "billed_invoice_key": null,
                        "$or": [
                            { "delivered_at": between(start, end) },
                            { "delivered_at": null, "updated_at": between(start, end) },
                        ],
                    },
                    &[
                        "key",
                        "customer_key",
                        "customer_name",
                        "customer_phone",
                        "cost_cents",
                        "delivered_at",
                        "updated_at",
                    ],
                )
                .await?
            }
            Db::Sqlite(pool) => {
                let rows = sqlx::query(&format!(
                    "SELECT key, customer_key, customer_name, customer_phone, cost_cents, \
                            delivered_at, updated_at \
                     FROM {table} \
                     WHERE status = 'delivered' AND deleted_at IS NULL \
                       AND billed_invoice_key IS NULL \
                       AND ((delivered_at >= ? AND delivered_at < ?) \
                            OR (delivered_at IS NULL AND updated_at >= ? AND updated_at < ?))"
                ))
                .bind(start.to_rfc3339())
                .bind(end.to_rfc3339())
                .bind(start.to_rfc3339())
                .bind(end.to_rfc3339())
                .fetch_all(pool)
                .await?;
                rows.iter()
                    .map(|row| {
                        let delivered_at: Option<String> = row.try_get("delivered_at")?;
                        Ok(UnbilledJobRow {
                            key: row.try_get("key")?,
                            customer_key: row.try_get("customer_key")?,
                            customer_name: row.try_get("customer_name")?,
                            customer_phone: row.try_get("customer_phone")?,
                            cost_cents: row.try_get("cost_cents")?,
                            delivered_at: delivered_at
                                .map(|text| to_bson_datetime(&text))
                                .transpose()?,
                            updated_at: stored_time(row, "updated_at")?,
                        })
                    })
                    .collect::<AppResult<_>>()?
            }
        };
        jobs.extend(rows.into_iter().map(|row| (kind, row)));
    }
    Ok(jobs)
}

/// Which of the two kinds of job a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnbilledJobKind {
    Repair,
    Print,
}
