//! Sales by category, sales patterns and top customers.

use super::super::super::service::dates::REPORT_TZ_MONGO;
use super::super::sales::{get_i64_flexible, required_text};
use super::analytics_shared::{date_match, invoices};

use crate::clients::db::Db;
use crate::clients::sqlite::map_sqlite_row_to_document;
use crate::core::error::AppResult;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc};
use std::collections::HashMap;

/// Where a product sits in the shop's category tree.
#[derive(Debug, Clone)]
pub(crate) struct ProductCategory {
    pub category_key: String,
    pub category_name: String,
    pub subcategory_key: Option<String>,
    pub subcategory_name: Option<String>,
}

/// Every product's category and subcategory, by product key, removed products included (their
/// past sales keep their place).
pub(crate) async fn fetch_product_categories(
    db: &Db,
) -> AppResult<HashMap<String, ProductCategory>> {
    let (products, categories, subcategories) = match db {
        Db::Mongo(db) => {
            let mut products = Vec::new();
            let mut cursor = db
                .collection::<Document>("products")
                .find(doc! {})
                .projection(doc! { "key": 1, "category_key": 1, "subcategory_key": 1 })
                .await?;
            while let Some(row) = cursor.try_next().await? {
                products.push((
                    required_text(&row, "key")?.to_string(),
                    required_text(&row, "category_key")?.to_string(),
                    row.get_str("subcategory_key").ok().map(String::from),
                ));
            }
            let mut names = [HashMap::new(), HashMap::new()];
            for (index, collection) in ["categories", "subcategories"].into_iter().enumerate() {
                let mut cursor = db
                    .collection::<Document>(collection)
                    .find(doc! {})
                    .projection(doc! { "key": 1, "name": 1 })
                    .await?;
                while let Some(row) = cursor.try_next().await? {
                    names[index].insert(
                        required_text(&row, "key")?.to_string(),
                        required_text(&row, "name")?.to_string(),
                    );
                }
            }
            let [categories, subcategories] = names;
            (products, categories, subcategories)
        }
        Db::Sqlite(pool) => {
            let products: Vec<(String, String, Option<String>)> =
                sqlx::query_as("SELECT key, category_key, subcategory_key FROM products")
                    .fetch_all(pool)
                    .await?;
            let categories: Vec<(String, String)> =
                sqlx::query_as("SELECT key, name FROM categories")
                    .fetch_all(pool)
                    .await?;
            let subcategories: Vec<(String, String)> =
                sqlx::query_as("SELECT key, name FROM subcategories")
                    .fetch_all(pool)
                    .await?;
            (
                products,
                categories.into_iter().collect(),
                subcategories.into_iter().collect(),
            )
        }
    };
    Ok(products
        .into_iter()
        .filter_map(|(key, category_key, subcategory_key)| {
            let category_name = categories.get(&category_key)?.clone();
            let subcategory_name = subcategory_key
                .as_ref()
                .and_then(|key| subcategories.get(key).cloned());
            Some((
                key,
                ProductCategory {
                    category_key,
                    category_name,
                    subcategory_key,
                    subcategory_name,
                },
            ))
        })
        .collect())
}

// ---------------------------------------------------------------------------
// sales patterns (weekday x hour)
// ---------------------------------------------------------------------------

/// `(weekday 1..7, hour 0..23, invoice count, revenue)` cells present in the
/// data — the service layer zero-fills the full 7×24 grid.
pub(crate) async fn aggregate_sales_patterns(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<(u8, u8, u64, i64)>> {
    match db {
        Db::Mongo(db) => {
            let pipeline = vec![
                doc! { "$match": date_match(start, end) },
                doc! {
                    "$group": {
                        "_id": {
                            "weekday": { "$isoDayOfWeek": { "date": "$created_at", "timezone": REPORT_TZ_MONGO } },
                            "hour": { "$hour": { "date": "$created_at", "timezone": REPORT_TZ_MONGO } },
                        },
                        "count": { "$sum": 1 },
                        "revenue": { "$sum": "$total_cents" },
                    }
                },
            ];
            let mut cursor = invoices(db).aggregate(pipeline).await?;
            let mut out = Vec::new();
            while let Some(row) = cursor.try_next().await? {
                let Ok(id) = row.get_document("_id") else {
                    continue;
                };
                let weekday = get_i64_flexible(id, "weekday")?.clamp(1, 7) as u8;
                let hour = get_i64_flexible(id, "hour")?.clamp(0, 23) as u8;
                out.push((
                    weekday,
                    hour,
                    get_i64_flexible(&row, "count")? as u64,
                    get_i64_flexible(&row, "revenue")?,
                ));
            }
            Ok(out)
        }
        Db::Sqlite(pool) => {
            use chrono::{Datelike, FixedOffset, Timelike};
            let start_iso = start.to_rfc3339();
            let end_iso = end.to_rfc3339();
            let rows = sqlx::query(
                "SELECT created_at, total_cents FROM invoices WHERE status != 'voided' AND created_at >= ? AND created_at < ?"
            )
            .bind(&start_iso)
            .bind(&end_iso)
            .fetch_all(pool)
            .await?;

            let tz = FixedOffset::east_opt(5 * 3600 + 30 * 60).expect("+05:30 is a valid offset");
            let mut map: std::collections::HashMap<(u8, u8), (u64, i64)> =
                std::collections::HashMap::new();

            for row in &rows {
                let doc = map_sqlite_row_to_document(row);
                let created_at = if let Ok(bdt) = doc.get_datetime("created_at") {
                    bdt.to_chrono()
                } else {
                    continue;
                };
                let local = created_at.with_timezone(&tz);
                let weekday = local.weekday().number_from_monday() as u8;
                let hour = local.hour() as u8;
                let rev = get_i64_flexible(&doc, "total_cents")?;
                let entry = map.entry((weekday, hour)).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += rev;
            }

            let out = map
                .into_iter()
                .map(|((w, h), (cnt, rev))| (w, h, cnt, rev))
                .collect();
            Ok(out)
        }
    }
}

/// Per-customer sales over `[start, end)`. Walk-in invoices (no `customer_key`)
/// are returned as one row with `customer_key = None`.
pub(crate) async fn aggregate_top_customers(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<TopCustomerAggRow>> {
    match db {
        Db::Mongo(db) => {
            let cust = doc! { "$ifNull": ["$customer_key", null] };

            let pipeline = vec![
                doc! { "$match": date_match(start, end) },
                doc! {
                    "$group": {
                        "_id": {
                            "key": cust,
                            "name": { "$ifNull": ["$customer_name_snapshot", "Walk-in"] },
                            "phone": "$customer_phone_snapshot",
                        },
                        "count": { "$sum": 1 },
                        "revenue": { "$sum": "$total_cents" },
                        "discount": { "$sum": "$discount_cents" },
                        "last": { "$max": "$created_at" },
                    }
                },
            ];

            let mut cursor = invoices(db).aggregate(pipeline).await?;
            let mut rows: std::collections::HashMap<Option<String>, TopCustomerAggRow> =
                std::collections::HashMap::new();

            while let Some(row) = cursor.try_next().await? {
                let Ok(id) = row.get_document("_id") else {
                    continue;
                };
                let key = id.get_str("key").ok().map(String::from);
                let entry = rows.entry(key.clone()).or_default();
                if entry.customer_name.is_empty() {
                    entry.customer_key = key;
                    entry.customer_name = id.get_str("name").unwrap_or("Walk-in").to_string();
                    entry.customer_phone = id.get_str("phone").ok().map(String::from);
                }
                entry.invoice_count += get_i64_flexible(&row, "count")? as u64;
                entry.revenue_cents += get_i64_flexible(&row, "revenue")?;
                entry.discount_cents += get_i64_flexible(&row, "discount")?;
                if let Ok(dt) = row.get_datetime("last") {
                    entry.last_purchase_at = entry.last_purchase_at.max(Some(dt.to_chrono()));
                }
            }

            Ok(rows.into_values().collect())
        }
        Db::Sqlite(pool) => {
            let start_iso = start.to_rfc3339();
            let end_iso = end.to_rfc3339();
            let rows = sqlx::query(
                "SELECT customer_key, customer_name_snapshot, customer_phone_snapshot, total_cents, discount_cents, created_at FROM invoices WHERE status != 'voided' AND created_at >= ? AND created_at < ?"
            )
            .bind(&start_iso)
            .bind(&end_iso)
            .fetch_all(pool)
            .await?;

            let mut map: std::collections::HashMap<Option<String>, TopCustomerAggRow> =
                std::collections::HashMap::new();
            for row in &rows {
                let doc = map_sqlite_row_to_document(row);
                let key = doc
                    .get_str("customer_key")
                    .ok()
                    .map(String::from)
                    .filter(|s| !s.is_empty());
                let entry = map.entry(key.clone()).or_default();
                if entry.customer_name.is_empty() {
                    entry.customer_key = key;
                    entry.customer_name = doc
                        .get_str("customer_name_snapshot")
                        .unwrap_or("Walk-in")
                        .to_string();
                    entry.customer_phone = doc
                        .get_str("customer_phone_snapshot")
                        .ok()
                        .map(String::from);
                }
                entry.invoice_count += 1;
                entry.revenue_cents += get_i64_flexible(&doc, "total_cents")?;
                entry.discount_cents += get_i64_flexible(&doc, "discount_cents")?;
                if let Ok(bdt) = doc.get_datetime("created_at") {
                    let ts = bdt.to_chrono();
                    entry.last_purchase_at = entry.last_purchase_at.max(Some(ts));
                }
            }
            Ok(map.into_values().collect())
        }
    }
}

// ---------------------------------------------------------------------------
// top customers
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Default)]
pub(crate) struct TopCustomerAggRow {
    pub customer_key: Option<String>,
    pub customer_name: String,
    pub customer_phone: Option<String>,
    pub invoice_count: u64,
    pub revenue_cents: i64,
    pub discount_cents: i64,
    pub last_purchase_at: Option<DateTime<Utc>>,
}
