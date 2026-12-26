//! The columns the ledger needs, and no others: a bill also holds the whole shop profile.

use crate::clients::db::Db;
use crate::clients::sqlite::to_bson_datetime;
use crate::clients::tenant_db::TenantDatabase;
use crate::core::error::{AppError, AppResult};
use crate::domain::billing::{CreditNoteStatus, InvoiceItem, InvoiceStatus};
use futures_util::TryStreamExt;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqlitePool};

/// A sold or returned line, by name only.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::customer_ledger) struct NamedItem {
    pub name: String,
}

/// One bill of the customer.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::customer_ledger) struct BillRecord {
    pub key: String,
    pub invoice_number: String,
    pub created_at: BsonDateTime,
    pub due_date: Option<String>,
    pub status: InvoiceStatus,
    pub is_credit: bool,
    pub total_cents: i64,
    pub items: Vec<NamedItem>,
}

/// One payment on a bill; negative when money was handed back.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::customer_ledger) struct PaymentRow {
    pub key: String,
    pub invoice_key: String,
    pub amount_cents: i64,
    pub payment_method: String,
    pub recorded_by_name_snapshot: String,
    pub recorded_at: BsonDateTime,
}

/// One return on a bill.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::customer_ledger) struct ReturnRecord {
    pub key: String,
    pub credit_note_number: String,
    pub invoice_key: String,
    pub refund_cash_cents: i64,
    pub balance_reduction_cents: i64,
    pub refund_payment_keys: Vec<String>,
    pub status: CreditNoteStatus,
    pub created_at: BsonDateTime,
    pub returned_items: Vec<NamedItem>,
    pub exchange_items: Vec<NamedItem>,
}

/// Every bill of one customer with its payments and returns, in no particular order.
#[derive(Debug, Default)]
pub(in crate::modules::customer_ledger) struct CustomerRecords {
    pub bills: Vec<BillRecord>,
    pub payments: Vec<PaymentRow>,
    pub returns: Vec<ReturnRecord>,
}

/// The lines given to the customer in one go: a bill's own, or those of an exchange on it.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::customer_ledger) struct SoldLines {
    pub invoice_key: String,
    pub invoice_number: String,
    pub created_at: BsonDateTime,
    pub items: Vec<InvoiceItem>,
}

async fn find<T: DeserializeOwned + Send + Sync>(
    db: &TenantDatabase,
    collection: &str,
    filter: Document,
    projection: Document,
) -> AppResult<Vec<T>> {
    db.collection::<Document>(collection)
        .find(filter)
        .projection(projection)
        .await?
        .map_err(AppError::from)
        .and_then(|document| async move {
            mongodb::bson::deserialize_from_document::<T>(document)
                .map_err(|e| AppError::internal(format!("stored {collection} row: {e}")))
        })
        .try_collect()
        .await
}

async fn rows(pool: &SqlitePool, sql: &str, customer_key: &str) -> AppResult<Vec<SqliteRow>> {
    Ok(sqlx::query(sql).bind(customer_key).fetch_all(pool).await?)
}

fn decode<T: DeserializeOwned>(column: &str, value: serde_json::Result<T>) -> AppResult<T> {
    value.map_err(|e| AppError::internal(format!("stored `{column}` is invalid: {e}")))
}

fn json<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> AppResult<T> {
    decode(column, serde_json::from_str(row.try_get(column)?))
}

fn name<T: DeserializeOwned>(row: &SqliteRow, column: &str) -> AppResult<T> {
    let text: String = row.try_get(column)?;
    decode(column, serde_json::from_value(text.into()))
}

fn time(row: &SqliteRow, column: &str) -> AppResult<BsonDateTime> {
    to_bson_datetime(row.try_get(column)?)
}

fn bill(row: &SqliteRow) -> AppResult<BillRecord> {
    Ok(BillRecord {
        key: row.try_get("key")?,
        invoice_number: row.try_get("invoice_number")?,
        created_at: time(row, "created_at")?,
        due_date: row.try_get("due_date")?,
        status: name(row, "status")?,
        is_credit: row.try_get("is_credit")?,
        total_cents: row.try_get("total_cents")?,
        items: json(row, "items")?,
    })
}

fn payment(row: &SqliteRow) -> AppResult<PaymentRow> {
    Ok(PaymentRow {
        key: row.try_get("key")?,
        invoice_key: row.try_get("invoice_key")?,
        amount_cents: row.try_get("amount_cents")?,
        payment_method: row.try_get("payment_method")?,
        recorded_by_name_snapshot: row.try_get("recorded_by_name_snapshot")?,
        recorded_at: time(row, "recorded_at")?,
    })
}

fn credit_note(row: &SqliteRow) -> AppResult<ReturnRecord> {
    Ok(ReturnRecord {
        key: row.try_get("key")?,
        credit_note_number: row.try_get("credit_note_number")?,
        invoice_key: row.try_get("invoice_key")?,
        refund_cash_cents: row.try_get("refund_cash_cents")?,
        balance_reduction_cents: row.try_get("balance_reduction_cents")?,
        refund_payment_keys: json(row, "refund_payment_keys")?,
        status: name(row, "status")?,
        created_at: time(row, "created_at")?,
        returned_items: json(row, "returned_items")?,
        exchange_items: json(row, "exchange_items")?,
    })
}

fn sold_lines(row: &SqliteRow) -> AppResult<SoldLines> {
    Ok(SoldLines {
        invoice_key: row.try_get("invoice_key")?,
        invoice_number: row.try_get("invoice_number")?,
        created_at: time(row, "created_at")?,
        items: json(row, "items")?,
    })
}

/// Every bill of the customer, with the payments and returns on them.
pub(in crate::modules::customer_ledger) async fn load_records(
    db: &Db,
    customer_key: &str,
) -> AppResult<CustomerRecords> {
    match db {
        Db::Mongo(db) => {
            let bills: Vec<BillRecord> = find(
                db,
                "invoices",
                doc! { "customer_key": customer_key },
                doc! { "key": 1, "invoice_number": 1, "created_at": 1, "due_date": 1, "status": 1,
                "is_credit": 1, "total_cents": 1, "items.name": 1 },
            )
            .await?;
            let keys: Vec<&str> = bills.iter().map(|bill| bill.key.as_str()).collect();
            let of_these_bills = doc! { "invoice_key": { "$in": keys } };
            let payments = find(
                db,
                "payments",
                of_these_bills.clone(),
                doc! { "key": 1, "invoice_key": 1, "amount_cents": 1, "payment_method": 1,
                "recorded_by_name_snapshot": 1, "recorded_at": 1 },
            )
            .await?;
            let returns = find(
                db,
                "credit_notes",
                of_these_bills,
                doc! { "key": 1, "credit_note_number": 1, "invoice_key": 1,
                "refund_cash_cents": 1, "balance_reduction_cents": 1,
                "refund_payment_keys": 1, "status": 1, "created_at": 1,
                "returned_items.name": 1, "exchange_items.name": 1 },
            )
            .await?;
            Ok(CustomerRecords {
                bills,
                payments,
                returns,
            })
        }
        Db::Sqlite(pool) => Ok(CustomerRecords {
            bills: rows(
                pool,
                "SELECT key, invoice_number, created_at, due_date, status, is_credit, total_cents, \
                 items FROM invoices WHERE customer_key = ? AND deleted_at IS NULL",
                customer_key,
            )
            .await?
            .iter()
            .map(bill)
            .collect::<AppResult<_>>()?,
            payments: rows(
                pool,
                "SELECT p.key, p.invoice_key, p.amount_cents, p.payment_method, \
                 p.recorded_by_name_snapshot, p.recorded_at \
                 FROM invoices i JOIN payments p ON p.invoice_key = i.key \
                 WHERE i.customer_key = ? AND i.deleted_at IS NULL AND p.deleted_at IS NULL",
                customer_key,
            )
            .await?
            .iter()
            .map(payment)
            .collect::<AppResult<_>>()?,
            returns: rows(
                pool,
                "SELECT c.key, c.credit_note_number, c.invoice_key, c.refund_cash_cents, \
                 c.balance_reduction_cents, c.refund_payment_keys, c.status, c.created_at, \
                 c.returned_items, c.exchange_items \
                 FROM invoices i JOIN credit_notes c ON c.invoice_key = i.key \
                 WHERE i.customer_key = ? AND i.deleted_at IS NULL AND c.deleted_at IS NULL",
                customer_key,
            )
            .await?
            .iter()
            .map(credit_note)
            .collect::<AppResult<_>>()?,
        }),
    }
}

/// What was given to the customer on every bill and exchange that was not voided.
pub(in crate::modules::customer_ledger) async fn load_sold_lines(
    db: &Db,
    customer_key: &str,
) -> AppResult<Vec<SoldLines>> {
    match db {
        Db::Mongo(db) => {
            let mut sold: Vec<SoldLines> = find(
                db,
                "invoices",
                doc! { "customer_key": customer_key, "status": { "$ne": "voided" } },
                doc! { "invoice_key": "$key", "invoice_number": 1, "created_at": 1, "items": 1 },
            )
            .await?;
            let keys: Vec<&str> = sold.iter().map(|bill| bill.invoice_key.as_str()).collect();
            let exchanged: Vec<SoldLines> = find(
                db,
                "credit_notes",
                doc! { "invoice_key": { "$in": keys }, "status": { "$ne": "voided" },
                "exchange_items": { "$ne": [] } },
                doc! { "invoice_key": 1, "invoice_number": 1, "created_at": 1,
                "items": "$exchange_items" },
            )
            .await?;
            sold.extend(exchanged);
            Ok(sold)
        }
        Db::Sqlite(pool) => rows(
            pool,
            "WITH bills AS (SELECT key, invoice_number, created_at, items FROM invoices \
                 WHERE customer_key = ? AND deleted_at IS NULL AND status != 'voided') \
             SELECT key AS invoice_key, invoice_number, created_at, items FROM bills \
             UNION ALL \
             SELECT b.key, b.invoice_number, c.created_at, c.exchange_items \
             FROM bills b JOIN credit_notes c ON c.invoice_key = b.key \
             WHERE c.deleted_at IS NULL AND c.status != 'voided' AND c.exchange_items != '[]'",
            customer_key,
        )
        .await?
        .iter()
        .map(sold_lines)
        .collect(),
    }
}
