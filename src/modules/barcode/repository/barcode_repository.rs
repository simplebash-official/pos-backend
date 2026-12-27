use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::modules::sequences::bump_counter;
use mongodb::bson::Document;

/// The Mongo collection of the counters: one document per namespace (e.g. "product").
const BARCODE_COUNTERS: &str = "barcode_counters";

/// Atomically increments and returns the next sequence number for
/// `namespace`, creating the counter starting at 1 if it doesn't exist yet.
pub(crate) async fn next_sequence(db: &Db, namespace: &str) -> AppResult<i64> {
    match db {
        Db::Mongo(db) => {
            bump_counter(db, BARCODE_COUNTERS, namespace, "seq", 1, Document::new()).await
        }
        Db::Sqlite(pool) => {
            let row: (i64,) = sqlx::query_as(
                r#"
                INSERT INTO barcode_counters (prefix, seq)
                VALUES ($1, 1)
                ON CONFLICT(prefix) DO UPDATE SET
                    seq = barcode_counters.seq + 1
                RETURNING seq
                "#,
            )
            .bind(namespace)
            .fetch_one(pool)
            .await?;
            Ok(row.0)
        }
    }
}

/// Atomically reserves a contiguous block of `block_size` sequence numbers
/// for `namespace`, drawn from the exact same counter row `next_sequence`
/// increments one at a time — a block a linked device pre-fetches and a
/// barcode generated directly (unlinked, or online with no block held) can
/// therefore never land on the same number.
pub(crate) async fn reserve_block(
    db: &Db,
    namespace: &str,
    block_size: i64,
) -> AppResult<(i64, i64)> {
    match db {
        Db::Mongo(db) => {
            let seq = bump_counter(
                db,
                BARCODE_COUNTERS,
                namespace,
                "seq",
                block_size,
                Document::new(),
            )
            .await?;
            Ok((seq - block_size + 1, seq))
        }
        Db::Sqlite(pool) => {
            let row: (i64,) = sqlx::query_as(
                r#"
                INSERT INTO barcode_counters (prefix, seq)
                VALUES (?, ?)
                ON CONFLICT(prefix) DO UPDATE SET
                    seq = barcode_counters.seq + ?
                RETURNING seq
                "#,
            )
            .bind(namespace)
            .bind(block_size)
            .bind(block_size)
            .fetch_one(pool)
            .await?;
            Ok((row.0 - block_size + 1, row.0))
        }
    }
}
