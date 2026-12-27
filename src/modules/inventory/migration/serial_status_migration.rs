//! Applies the serial status rewrite to a live SQLite database or to a MongoDB database holding any
//! number of shops. A plain rewrite: versions and times stay as they were.

use crate::core::error::{AppError, AppResult};
use crate::core::tenancy::TENANT_FIELD;
use crate::domain::inventory::SerialStatus;
use crate::modules::inventory::service::stock_batch_migration::Mode;
use futures_util::TryStreamExt;
use mongodb::Database;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Document, doc};
use sqlx::{Executor, SqlitePool};
use std::collections::{BTreeMap, HashSet};

/// The status a unit returned in sellable condition once had.
pub const LEGACY_STATUS: &str = "returned_resalable";

/// What a run found (and, unless it was a dry run, did).
#[derive(Debug, Default)]
pub struct Report {
    /// Units whose return still stands: back in stock.
    pub in_stock: u64,
    /// Units whose return was voided, so the customer has them: sold again on their bill.
    pub sold: u64,
    /// Batches where the units and the serial numbers in stock differ once the rewrite is done.
    /// Never changed here: a person has to count.
    pub gaps: Vec<StockGap>,
}

/// One stock batch of a serialized product whose units and serial numbers disagree. Units without a
/// serial can be taken out and added back with their numbers; serials without a unit need support
/// to write them off.
#[derive(Debug)]
pub struct StockGap {
    pub shop: String,
    pub product_key: String,
    pub batch_key: String,
    pub units: i64,
    pub serials: i64,
}

/// Rewrites an old SQLite database's `returned_resalable` serials, once, in one transaction. Does
/// nothing when there are none. The sync triggers are dropped first (`install_triggers` puts them
/// back) so none of this is uploaded: the cloud migrates itself with the same rule.
pub async fn migrate_sqlite(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM product_serials WHERE status = ?")
        .bind(LEGACY_STATUS)
        .fetch_one(pool)
        .await?;
    if stale == 0 {
        return Ok(());
    }
    tracing::info!("Moving {stale} serial numbers out of {LEGACY_STATUS}");
    let mut tx = pool.begin().await?;
    let triggers: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
    )
    .fetch_all(&mut *tx)
    .await?;
    for trigger in triggers {
        tx.execute(format!("DROP TRIGGER IF EXISTS \"{trigger}\"").as_str())
            .await?;
    }
    sqlx::query(
        "UPDATE product_serials SET status = ? WHERE status = ? AND credit_note_key IN \
         (SELECT key FROM credit_notes WHERE status = 'voided')",
    )
    .bind(SerialStatus::Sold.as_str())
    .bind(LEGACY_STATUS)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE product_serials SET status = ?, invoice_key = NULL, sold_at = NULL \
         WHERE status = ?",
    )
    .bind(SerialStatus::InStock.as_str())
    .bind(LEGACY_STATUS)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

/// Rewrites every shop's `returned_resalable` serials on a MongoDB database. Idempotent. A dry run
/// only counts; both runs list the batches whose units and serials disagree.
pub async fn migrate_mongo(db: &Database, mode: Mode) -> AppResult<Report> {
    let serials = db.collection::<Document>("product_serials");
    let voided: HashSet<(String, String)> = db
        .collection::<Document>("credit_notes")
        .find(doc! { "status": "voided" })
        .await?
        .try_collect::<Vec<Document>>()
        .await?
        .iter()
        .map(|note| Ok((text(note, TENANT_FIELD)?, text(note, "key")?)))
        .collect::<AppResult<_>>()?;

    let mut sold: Vec<ObjectId> = Vec::new();
    let mut in_stock: Vec<ObjectId> = Vec::new();
    let mut tracked: BTreeMap<(String, String), i64> = BTreeMap::new();
    let mut cursor = serials
        .find(doc! { "status": { "$in": [LEGACY_STATUS, SerialStatus::InStock.as_str()] } })
        .await?;
    while let Some(serial) = cursor.try_next().await? {
        let shop = text(&serial, TENANT_FIELD)?;
        if text(&serial, "status")? == LEGACY_STATUS {
            let id = serial
                .get_object_id("_id")
                .map_err(|e| AppError::internal(format!("a serial has no id: {e}")))?;
            let note = text(&serial, "credit_note_key")?;
            if voided.contains(&(shop.clone(), note)) {
                sold.push(id);
                continue;
            }
            in_stock.push(id);
        }
        *tracked
            .entry((shop, text(&serial, "batch_key")?))
            .or_insert(0) += 1;
    }

    if mode == Mode::Apply {
        serials
            .update_many(
                doc! { "_id": { "$in": &sold }, "status": LEGACY_STATUS },
                doc! { "$set": { "status": SerialStatus::Sold.as_str() } },
            )
            .await?;
        serials
            .update_many(
                doc! { "_id": { "$in": &in_stock }, "status": LEGACY_STATUS },
                doc! {
                    "$set": { "status": SerialStatus::InStock.as_str() },
                    "$unset": { "invoice_key": "", "sold_at": "" },
                },
            )
            .await?;
    }
    Ok(Report {
        in_stock: in_stock.len() as u64,
        sold: sold.len() as u64,
        gaps: stock_gaps(db, &tracked).await?,
    })
}

/// The batches of serialized products whose remaining units differ from `tracked`, the serial
/// numbers in stock per shop and batch.
async fn stock_gaps(
    db: &Database,
    tracked: &BTreeMap<(String, String), i64>,
) -> AppResult<Vec<StockGap>> {
    let mut serialized: HashSet<(String, String)> = HashSet::new();
    let mut products = db
        .collection::<Document>("products")
        .find(doc! { "is_serialized": true })
        .await?;
    while let Some(product) = products.try_next().await? {
        serialized.insert((text(&product, TENANT_FIELD)?, text(&product, "key")?));
    }
    let mut gaps = Vec::new();
    let mut batches = db
        .collection::<Document>("stock_batches")
        .find(doc! {})
        .await?;
    while let Some(batch) = batches.try_next().await? {
        let shop = text(&batch, TENANT_FIELD)?;
        let product_key = text(&batch, "product_key")?;
        if !serialized.contains(&(shop.clone(), product_key.clone())) {
            continue;
        }
        let batch_key = text(&batch, "key")?;
        let units = batch
            .get("remaining_quantity")
            .and_then(|value| value.as_i64().or(value.as_i32().map(i64::from)))
            .ok_or_else(|| {
                AppError::internal(format!("stock batch {batch_key} has no remaining quantity"))
            })?;
        let id = (shop, batch_key);
        let serials = tracked.get(&id).copied().unwrap_or(0);
        if serials != units {
            let (shop, batch_key) = id;
            gaps.push(StockGap {
                shop,
                product_key,
                batch_key,
                units,
                serials,
            });
        }
    }
    Ok(gaps)
}

/// A text field every stored record of this kind has.
fn text(record: &Document, field: &str) -> AppResult<String> {
    record
        .get_str(field)
        .map(str::to_string)
        .map_err(|e| AppError::internal(format!("a stored record has no {field}: {e}")))
}
