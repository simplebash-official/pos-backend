//! Billing statistics aggregation.

use super::billing_shared::invoices;

use crate::clients::db::Db;
use crate::clients::mongo::i64_from_facet_branch;

use crate::core::error::AppResult;

use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{DateTime as BsonDateTime, doc};
use sqlx::Row;

/// Today's sales sum and count, for the Sales & Invoices History screen's KPI cards.
///
/// A voided bill is not a sale, so today's figures leave it out, the same as
/// the dashboard's `reports::repository::sales::sales_by_shop_day`.
pub(crate) async fn aggregate_stats(
    db: &Db,
    today_start: DateTime<Utc>,
    today_end: DateTime<Utc>,
) -> AppResult<StatsAggregateResult> {
    match db {
        Db::Mongo(db) => {
            let pipeline = vec![doc! {
                "$facet": {
                    "today": [
                        {
                            "$match": {
                                "status": { "$ne": "voided" },
                                "created_at": {
                                    "$gte": BsonDateTime::from_chrono(today_start),
                                    "$lt": BsonDateTime::from_chrono(today_end),
                                }
                            }
                        },
                        { "$group": { "_id": null, "sum": { "$sum": "$total_cents" }, "count": { "$sum": 1 } } }
                    ],
                }
            }];

            let mut cursor = invoices(db).aggregate(pipeline).await?;
            let Some(result) = cursor.try_next().await? else {
                return Ok(StatsAggregateResult {
                    today_sales_cents: 0,
                    today_invoice_count: 0,
                });
            };

            let today_sales_cents = i64_from_facet_branch(&result, "today", "sum")?;
            let today_invoice_count = i64_from_facet_branch(&result, "today", "count")? as u64;

            Ok(StatsAggregateResult {
                today_sales_cents,
                today_invoice_count,
            })
        }
        Db::Sqlite(pool) => {
            let start_iso = today_start.to_rfc3339();
            let end_iso = today_end.to_rfc3339();

            let row = sqlx::query(
                r#"
                SELECT
                    COALESCE(SUM(CASE WHEN status != 'voided' AND created_at >= ? AND created_at < ? THEN total_cents ELSE 0 END), 0) as today_sales_cents,
                    COUNT(CASE WHEN status != 'voided' AND created_at >= ? AND created_at < ? THEN 1 ELSE NULL END) as today_invoice_count
                FROM invoices
                WHERE deleted_at IS NULL
                "#,
            )
            .bind(&start_iso)
            .bind(&end_iso)
            .bind(&start_iso)
            .bind(&end_iso)
            .fetch_one(pool)
            .await?;

            let today_sales_cents: i64 = row.get("today_sales_cents");
            let today_invoice_count: i64 = row.get("today_invoice_count");

            Ok(StatsAggregateResult {
                today_sales_cents,
                today_invoice_count: today_invoice_count as u64,
            })
        }
    }
}

/// Today's totals for `service::get_billing_stats`.
#[derive(Debug)]
pub(crate) struct StatsAggregateResult {
    /// Sum of `total_cents` for invoices created in `[today_start, today_end)`
    /// that were not voided.
    pub today_sales_cents: i64,
    /// Count of those same invoices.
    pub today_invoice_count: u64,
}
