//! Applies the job cost history move to a live SQLite database or to a MongoDB database holding
//! any number of shops.

use super::job_cost_history::{CostedLine, missing_line_costs};
use super::ticket_billing::TicketKind;
use super::ticket_billing_migration::{in_shop, text};
use crate::core::error::{AppError, AppResult};
use crate::core::tenancy::TENANT_FIELD;
use crate::modules::inventory::service::stock_batch_migration::Mode;
use futures_util::TryStreamExt;
use mongodb::Database;
use mongodb::bson::{Bson, Document, doc};
use sqlx::{Executor, Row, SqlitePool};
use std::collections::{BTreeMap, HashMap};

/// What a run found (and, unless it was a dry run, did).
#[derive(Debug, Default)]
pub struct JobCostHistoryReport {
    /// Delivered repair and print jobs that had no hand-back time.
    pub delivery_dates: u64,
    /// Billed job lines that had no cost.
    pub line_costs: u64,
    /// Numbers of voided invoices that still have a return which was not voided. They are only
    /// listed, never changed: their money and stock were taken off twice.
    pub voided_with_return: Vec<String>,
}

const JOB_TABLES: [(TicketKind, &str); 2] = [
    (TicketKind::Repair, "repairs"),
    (TicketKind::PrintJob, "print_jobs"),
];

/// Matches invoice lines that billed a job and carry no cost.
const SQLITE_STALE_LINES: &str = "SELECT DISTINCT invoices.key, invoices.items \
     FROM invoices, json_each(invoices.items) AS line \
     WHERE json_extract(line.value, '$.sourceType') IN ('repair', 'print') \
       AND json_extract(line.value, '$.sourceTicketKey') IS NOT NULL \
       AND json_extract(line.value, '$.unitCostCents') IS NULL";

fn protocol(err: impl std::fmt::Display) -> sqlx::Error {
    sqlx::Error::Protocol(err.to_string())
}

/// Gives an old SQLite database's delivered jobs their hand-back time (the last change, the only
/// time recorded) and its billed job lines their cost, once. Does nothing when nothing lacks
/// either. The sync triggers are dropped first (`install_triggers` puts them back) so none of
/// this is uploaded: the cloud migrates itself with the same rule.
pub async fn migrate_job_cost_history_sqlite(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let mut undated: i64 = 0;
    for (_, table) in JOB_TABLES {
        undated += sqlx::query_scalar::<_, i64>(&format!(
            "SELECT COUNT(*) FROM {table} WHERE status = 'delivered' AND delivered_at IS NULL"
        ))
        .fetch_one(pool)
        .await?;
    }

    let stale = sqlx::query(SQLITE_STALE_LINES).fetch_all(pool).await?;
    let mut job_costs = HashMap::new();
    if !stale.is_empty() {
        for (kind, table) in JOB_TABLES {
            let rows: Vec<(String, i64)> =
                sqlx::query_as(&format!("SELECT key, cost_cents FROM {table}"))
                    .fetch_all(pool)
                    .await?;
            job_costs.extend(rows.into_iter().map(|(key, cost)| ((kind, key), cost)));
        }
    }
    let mut rewrites = Vec::new();
    for row in stale {
        let items: String = row.get("items");
        let lines: Vec<CostedLine> = serde_json::from_str(&items).map_err(protocol)?;
        let costs = missing_line_costs(&lines, &job_costs);
        if costs.is_empty() {
            continue;
        }
        let mut stored: Vec<serde_json::Value> = serde_json::from_str(&items).map_err(protocol)?;
        for (index, cost) in costs {
            stored[index]["unitCostCents"] = cost.into();
        }
        let rewritten = serde_json::to_string(&stored).map_err(protocol)?;
        rewrites.push((row.get::<String, _>("key"), rewritten));
    }

    if undated == 0 && rewrites.is_empty() {
        return Ok(());
    }
    tracing::info!(
        "Dating {undated} delivered jobs and costing the job lines of {} invoices",
        rewrites.len()
    );
    let triggers: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
    )
    .fetch_all(pool)
    .await?;
    for trigger in triggers {
        pool.execute(format!("DROP TRIGGER IF EXISTS \"{trigger}\"").as_str())
            .await?;
    }
    let mut tx = pool.begin().await?;
    for (_, table) in JOB_TABLES {
        sqlx::query(&format!(
            "UPDATE {table} SET delivered_at = updated_at \
             WHERE status = 'delivered' AND delivered_at IS NULL"
        ))
        .execute(&mut *tx)
        .await?;
    }
    for (key, items) in rewrites {
        sqlx::query("UPDATE invoices SET items = ? WHERE key = ?")
            .bind(items)
            .bind(key)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

fn shop_of(document: &Document) -> Option<String> {
    document.get_str(TENANT_FIELD).ok().map(str::to_string)
}

/// The same move for every shop on a MongoDB database (soft-deleted rows included). Idempotent.
/// A dry run only counts.
pub async fn migrate_job_cost_history_mongo(
    db: &Database,
    mode: Mode,
) -> AppResult<JobCostHistoryReport> {
    let mut report = JobCostHistoryReport::default();
    // `null` matches a missing field too.
    let undated = doc! { "status": "delivered", "delivered_at": Bson::Null };
    for (_, name) in JOB_TABLES {
        let jobs = db.collection::<Document>(name);
        if mode == Mode::Apply {
            let dated = jobs
                .update_many(
                    undated.clone(),
                    vec![doc! { "$set": { "delivered_at": "$updated_at" } }],
                )
                .await?;
            report.delivery_dates += dated.modified_count;
        } else {
            report.delivery_dates += jobs.count_documents(undated.clone()).await?;
        }
    }

    let invoices = db.collection::<Document>("invoices");
    let mut cursor = invoices
        .find(doc! { "items": { "$elemMatch": {
            "sourceType": { "$in": ["repair", "print"] },
            "sourceTicketKey": { "$ne": Bson::Null },
            "unitCostCents": Bson::Null,
        } } })
        .await?;
    while let Some(invoice) = cursor.try_next().await? {
        let shop = shop_of(&invoice);
        let lines: Vec<CostedLine> = mongodb::bson::deserialize_from_bson(
            invoice
                .get("items")
                .cloned()
                .ok_or_else(|| AppError::internal("invoices.items: missing"))?,
        )
        .map_err(|e| AppError::internal(format!("invoices.items: {e}")))?;
        let mut job_costs = HashMap::new();
        for line in &lines {
            let Some(ticket) = line.ticket.ticket() else {
                continue;
            };
            let name = match ticket.kind {
                TicketKind::Repair => "repairs",
                TicketKind::PrintJob => "print_jobs",
            };
            let job = db
                .collection::<Document>(name)
                .find_one(in_shop(&shop, doc! { "key": &ticket.key }))
                .await?;
            if let Some(job) = job {
                let cost = job
                    .get_i64("cost_cents")
                    .map_err(|e| AppError::internal(format!("{name}.cost_cents: {e}")))?;
                job_costs.insert((ticket.kind, ticket.key), cost);
            }
        }
        let costs = missing_line_costs(&lines, &job_costs);
        report.line_costs += costs.len() as u64;
        if mode != Mode::Apply || costs.is_empty() {
            continue;
        }
        let set: Document = costs
            .into_iter()
            .map(|(index, cost)| (format!("items.{index}.unitCostCents"), Bson::Int64(cost)))
            .collect();
        let key = text(&invoice, "invoices", "key")?;
        invoices
            .update_one(in_shop(&shop, doc! { "key": key }), doc! { "$set": set })
            .await?;
    }

    let mut returned: BTreeMap<Option<String>, Vec<String>> = BTreeMap::new();
    let mut cursor = db
        .collection::<Document>("credit_notes")
        .find(doc! {
            "status": { "$ne": "voided" },
            "deleted_at": Bson::Null,
            "invoice_key": { "$ne": Bson::Null },
        })
        .await?;
    while let Some(note) = cursor.try_next().await? {
        let key = text(&note, "credit_notes", "invoice_key")?.to_string();
        returned.entry(shop_of(&note)).or_default().push(key);
    }
    for (shop, keys) in returned {
        let mut cursor = invoices
            .find(in_shop(
                &shop,
                doc! { "key": { "$in": keys }, "status": "voided" },
            ))
            .await?;
        while let Some(invoice) = cursor.try_next().await? {
            report
                .voided_with_return
                .push(text(&invoice, "invoices", "invoice_number")?.to_string());
        }
    }
    Ok(report)
}
