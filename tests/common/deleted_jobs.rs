//! A billed job that another computer deleted: this server never does that itself, sync can.

use super::TestApp;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use simplebash_pos_backend::clients::db::Db;

/// Marks a row of `repairs` or `print_jobs` as deleted, straight in the store.
#[allow(dead_code)]
pub async fn mark_job_deleted(app: &TestApp, table: &str, key: &str) {
    let changed = match &app.db_handle {
        Db::Mongo(db) => {
            db.collection::<Document>(table)
                .update_one(
                    doc! { "key": key },
                    doc! { "$set": { "deleted_at": BsonDateTime::now() } },
                )
                .await
                .expect("the job is updated")
                .modified_count
        }
        Db::Sqlite(pool) => {
            sqlx::query(&format!("UPDATE {table} SET deleted_at = ? WHERE key = ?"))
                .bind(chrono::Utc::now().to_rfc3339())
                .bind(key)
                .execute(pool)
                .await
                .expect("the job is updated")
                .rows_affected()
        }
    };
    assert_eq!(changed, 1, "{table} {key}");
}
