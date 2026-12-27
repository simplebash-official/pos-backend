//! The bill lines of a period, for the reports that rank what was sold.

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{DateTime as BsonDateTime, doc};
use serde::{Deserialize, Serialize};

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::billing::InvoiceItem;

#[derive(Debug, Serialize, Deserialize)]
struct BillLines {
    items: Vec<InvoiceItem>,
}

/// Every line of the bills made in `[start, end)` that were not voided, oldest bill first.
pub(crate) async fn sold_lines(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<InvoiceItem>> {
    let mut lines = Vec::new();
    match db {
        Db::Mongo(db) => {
            let mut bills = db
                .collection::<BillLines>("invoices")
                .find(doc! {
                    "status": { "$ne": "voided" },
                    "created_at": {
                        "$gte": BsonDateTime::from_chrono(start),
                        "$lt": BsonDateTime::from_chrono(end),
                    },
                })
                .projection(doc! { "items": 1 })
                .sort(doc! { "created_at": 1 })
                .await?;
            while let Some(bill) = bills.try_next().await? {
                lines.extend(bill.items);
            }
        }
        Db::Sqlite(pool) => {
            let bills: Vec<String> = sqlx::query_scalar(
                "SELECT items FROM invoices WHERE deleted_at IS NULL AND status != 'voided' \
                 AND created_at >= ? AND created_at < ? ORDER BY created_at",
            )
            .bind(start.to_rfc3339())
            .bind(end.to_rfc3339())
            .fetch_all(pool)
            .await?;
            for bill in bills {
                let items: Vec<InvoiceItem> = serde_json::from_str(&bill).map_err(|err| {
                    AppError::internal(format!("a bill is stored with unreadable lines: {err}"))
                })?;
                lines.extend(items);
            }
        }
    }
    Ok(lines)
}
