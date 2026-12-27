//! Bills sold on credit that still have something to pay: the one read behind every "what
//! customers owe" figure (billing stats, outstanding, aging, reminders, dashboard).

use std::collections::HashMap;

use chrono::NaiveDate;
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc, oid::ObjectId};
use sqlx::Row;

use crate::clients::db::Db;
use crate::clients::sqlite::parse_iso_datetime;
use crate::core::calculations::invoice_paid_and_balance;
use crate::core::error::{AppError, AppResult};
use crate::modules::billing::model::OpenCreditBill;

fn due_day(invoice_number: &str, stored: Option<&str>) -> AppResult<Option<NaiveDate>> {
    stored
        .map(|text| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|err| {
                AppError::internal(format!(
                    "{invoice_number} is stored with the due date `{text}`: {err}"
                ))
            })
        })
        .transpose()
}

/// Every open credit bill with a balance, newest first.
pub(crate) async fn list_open_credit_bills(db: &Db) -> AppResult<Vec<OpenCreditBill>> {
    let mut bills = match db {
        Db::Mongo(db) => {
            let rows: Vec<Document> = db
                .collection::<Document>("invoices")
                .find(doc! { "status": { "$in": ["pending", "partially_paid"] } })
                .projection(doc! {
                    "key": 1, "invoice_number": 1, "customer_key": 1, "customer_name_snapshot": 1,
                    "customer_phone_snapshot": 1, "total_cents": 1, "refunded_cents": 1,
                    "due_date": 1, "created_at": 1,
                })
                .sort(doc! { "created_at": -1 })
                .await?
                .try_collect()
                .await?;
            let keys: Vec<&str> = rows
                .iter()
                .map(|row| row.get_str("key"))
                .collect::<Result<_, _>>()
                .map_err(stored_wrong)?;
            let mut paid: HashMap<String, i64> = HashMap::new();
            let mut payments = db
                .collection::<Document>("payments")
                .find(doc! { "invoice_key": { "$in": keys }, "deleted_at": null })
                .projection(doc! { "invoice_key": 1, "amount_cents": 1 })
                .await?;
            while let Some(payment) = payments.try_next().await? {
                let key = payment.get_str("invoice_key").map_err(stored_wrong)?;
                *paid.entry(key.to_string()).or_insert(0) +=
                    payment.get_i64("amount_cents").map_err(stored_wrong)?;
            }
            rows.iter()
                .map(|row| from_mongo(row, &paid))
                .collect::<AppResult<Vec<_>>>()?
        }
        Db::Sqlite(pool) => sqlx::query(
            "SELECT i.id, i.key, i.invoice_number, i.customer_key, i.customer_name_snapshot, \
             i.customer_phone_snapshot, i.total_cents, i.refunded_cents, i.due_date, i.created_at, \
             COALESCE((SELECT SUM(p.amount_cents) FROM payments p \
                       WHERE p.invoice_key = i.key AND p.deleted_at IS NULL), 0) AS paid_cents \
             FROM invoices i \
             WHERE i.status IN ('pending', 'partially_paid') AND i.deleted_at IS NULL \
             ORDER BY i.created_at DESC",
        )
        .fetch_all(pool)
        .await?
        .iter()
        .map(from_sqlite)
        .collect::<AppResult<Vec<_>>>()?,
    };
    bills.retain(|bill| bill.balance_due_cents > 0);
    Ok(bills)
}

fn stored_wrong(err: impl std::fmt::Display) -> AppError {
    AppError::internal(format!(
        "a stored credit bill or payment is incomplete: {err}"
    ))
}

fn from_mongo(row: &Document, paid: &HashMap<String, i64>) -> AppResult<OpenCreditBill> {
    let text = |field: &str| row.get_str(field).map(str::to_string).map_err(stored_wrong);
    let optional = |field: &str| row.get_str(field).ok().map(str::to_string);
    let key = text("key")?;
    let invoice_number = text("invoice_number")?;
    let total_cents = row.get_i64("total_cents").map_err(stored_wrong)?;
    let refunded_cents = row.get_i64("refunded_cents").map_err(stored_wrong)?;
    // A bill nobody has paid anything on has no payment rows.
    let paid_cents = paid.get(&key).copied().unwrap_or(0);
    let (_, balance_due_cents) =
        invoice_paid_and_balance(true, total_cents, paid_cents, refunded_cents);
    Ok(OpenCreditBill {
        id: row
            .get_object_id("_id")
            .map(ObjectId::to_hex)
            .map_err(stored_wrong)?,
        due_date: due_day(&invoice_number, row.get_str("due_date").ok())?,
        key,
        invoice_number,
        customer_key: optional("customer_key"),
        customer_name: optional("customer_name_snapshot"),
        customer_phone: optional("customer_phone_snapshot"),
        total_cents,
        paid_cents,
        balance_due_cents,
        created_at: row
            .get_datetime("created_at")
            .map(|at| at.to_chrono())
            .map_err(stored_wrong)?,
    })
}

fn from_sqlite(row: &sqlx::sqlite::SqliteRow) -> AppResult<OpenCreditBill> {
    let invoice_number: String = row.get("invoice_number");
    let total_cents: i64 = row.get("total_cents");
    let paid_cents: i64 = row.get("paid_cents");
    let (_, balance_due_cents) =
        invoice_paid_and_balance(true, total_cents, paid_cents, row.get("refunded_cents"));
    Ok(OpenCreditBill {
        id: row.get("id"),
        key: row.get("key"),
        due_date: due_day(&invoice_number, row.get("due_date"))?,
        invoice_number,
        customer_key: row.get("customer_key"),
        customer_name: row.get("customer_name_snapshot"),
        customer_phone: row.get("customer_phone_snapshot"),
        total_cents,
        paid_cents,
        balance_due_cents,
        created_at: parse_iso_datetime(row.get("created_at"))?,
    })
}
