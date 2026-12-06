//! Deletes the receipt photos saved on an expense, from a live SQLite database or from a
//! MongoDB database holding any number of shops. Only photos of that one kind are touched.

use crate::core::error::AppResult;
use crate::modules::inventory::service::stock_batch_migration::Mode;
use mongodb::Database;
use mongodb::bson::{Document, doc};
use sqlx::{Executor, SqlitePool};

/// The kind of photo owner that no longer exists.
pub const REMOVED_KIND: &str = "expense";

/// What a run found (and, unless it was a dry run, did).
#[derive(Debug, Default)]
pub struct Report {
    /// Photos that were saved on an expense.
    pub photos: u64,
}

/// Deletes an old SQLite database's expense photos, once. Does nothing when there are none. The
/// sync triggers are dropped first (`install_triggers` puts them back) so the deletion is not
/// uploaded: the cloud is cleaned with `migrate_expense_photos`.
pub async fn migrate_sqlite(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    let stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE owner_kind = ?")
        .bind(REMOVED_KIND)
        .fetch_one(pool)
        .await?;
    if stale == 0 {
        return Ok(());
    }
    tracing::info!("Deleting {stale} receipt photos saved on expenses");
    let triggers: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'sync\\_%' ESCAPE '\\'",
    )
    .fetch_all(pool)
    .await?;
    for trigger in triggers {
        pool.execute(format!("DROP TRIGGER IF EXISTS \"{trigger}\"").as_str())
            .await?;
    }
    sqlx::query("DELETE FROM attachments WHERE owner_kind = ?")
        .bind(REMOVED_KIND)
        .execute(pool)
        .await?;
    Ok(())
}

/// Deletes every shop's expense photos on a MongoDB database. Idempotent. A dry run only counts.
pub async fn migrate_mongo(db: &Database, mode: Mode) -> AppResult<Report> {
    let attachments = db.collection::<Document>("attachments");
    let removed = doc! { "owner_kind": REMOVED_KIND };
    if mode != Mode::Apply {
        let found = attachments.count_documents(removed).await?;
        return Ok(Report { photos: found });
    }
    let deleted = attachments.delete_many(removed).await?;
    Ok(Report {
        photos: deleted.deleted_count,
    })
}
