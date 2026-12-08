//! Sales summed per shop-local day, for the dashboard's goal and week comparison.

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{DateTime as BsonDateTime, doc};
use sqlx::Row;

use super::repository_sales::{get_i64_flexible, invoices};
use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_day;

/// Sums `total_cents` of the bills created in `[start, end)` that were not voided, keyed by the
/// shop-local day each bill was made on. Days without bills are absent.
pub(crate) async fn sales_by_shop_day(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<BTreeMap<NaiveDate, i64>> {
    let mut totals = BTreeMap::new();
    match db {
        Db::Mongo(db) => {
            let filter = doc! {
                "status": { "$ne": "voided" },
                "created_at": {
                    "$gte": BsonDateTime::from_chrono(start),
                    "$lt": BsonDateTime::from_chrono(end),
                },
            };
            let mut cursor = invoices(db)
                .find(filter)
                .projection(doc! { "created_at": 1, "total_cents": 1 })
                .await?;
            while let Some(invoice) = cursor.try_next().await? {
                let created_at = invoice.get_datetime("created_at").map_err(|err| {
                    AppError::internal(format!("An invoice has no valid `created_at`: {err}"))
                })?;
                let total = get_i64_flexible(&invoice, "total_cents")?;
                *totals.entry(shop_day(created_at.to_chrono())).or_insert(0) += total;
            }
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT created_at, total_cents FROM invoices \
                 WHERE status != 'voided' AND deleted_at IS NULL \
                 AND created_at >= ?1 AND created_at < ?2",
            )
            .bind(start.to_rfc3339())
            .bind(end.to_rfc3339())
            .fetch_all(pool)
            .await?;
            for row in &rows {
                let created_at: String = row.get("created_at");
                let created_at = DateTime::parse_from_rfc3339(&created_at).map_err(|err| {
                    AppError::internal(format!("An invoice has an invalid `created_at`: {err}"))
                })?;
                let total: i64 = row.get("total_cents");
                *totals
                    .entry(shop_day(created_at.with_timezone(&Utc)))
                    .or_insert(0) += total;
            }
        }
    }
    Ok(totals)
}
