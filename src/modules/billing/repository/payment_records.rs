//! Payment storage and per-invoice payment queries.

use super::billing_shared::invoices;
use super::billing_shared::payment_from_sqlite_row;
use super::billing_shared::payments;
use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex};
use crate::clients::uow::Backend;
use crate::clients::uow::Unit;
use crate::core::error::AppResult;
use crate::core::utils::shop_midnight;
use crate::modules::billing::model::PaymentDocument;
use futures_util::TryStreamExt;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, doc};
use sqlx::Row;

/// Looks up a single payment by its unique model key (`pay_...`) — used by
/// `service::credit_notes::void_credit_note` to read back the original
/// amount/method of a refund leg it's about to reverse.
pub(crate) async fn find_payment_by_key(db: &Db, key: &str) -> AppResult<Option<PaymentDocument>> {
    match db {
        Db::Mongo(db) => Ok(payments(db).find_one(doc! { "key": key }).await?),
        Db::Sqlite(pool) => {
            let row_opt =
                sqlx::query("SELECT * FROM payments WHERE key = ? AND deleted_at IS NULL")
                    .bind(key)
                    .fetch_optional(pool)
                    .await?;

            row_opt.map(|row| payment_from_sqlite_row(&row)).transpose()
        }
    }
}

pub(crate) async fn insert_payment(
    unit: impl Into<Unit<'_>>,
    mut document: PaymentDocument,
) -> AppResult<PaymentDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = payments(db).insert_one_in(&document, session).await?;
            document.id = Some(
                result
                    .inserted_id
                    .as_object_id()
                    .expect("inserted_id is always an ObjectId for an auto-generated _id"),
            );
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document
                .id
                .map(|oid| oid.to_hex())
                .unwrap_or_else(generate_id_hex);
            let recorded_at_iso = bson_to_iso(&document.recorded_at);
            let created_at_iso = bson_to_iso(&document.created_at);
            let updated_at_iso = bson_to_iso(&document.updated_at);

            sqlx::query(
                r#"
                INSERT INTO payments (
                    key, id, invoice_key, session_key, amount_cents, payment_method, notes,
                    recorded_by_user_id, recorded_by_name_snapshot, recorded_at,
                    version, created_at, updated_at, advance_key
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                "#,
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.invoice_key)
            .bind(&document.session_key)
            .bind(document.amount_cents)
            .bind(&document.payment_method)
            .bind(&document.notes)
            .bind(&document.recorded_by_user_id)
            .bind(&document.recorded_by_name_snapshot)
            .bind(&recorded_at_iso)
            .bind(document.version)
            .bind(&created_at_iso)
            .bind(&updated_at_iso)
            .bind(&document.advance_key)
            .execute(&mut *conn)
            .await?;

            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

pub(crate) async fn list_payments_for_invoice(
    db: &Db,
    invoice_key: &str,
) -> AppResult<Vec<PaymentDocument>> {
    match db {
        Db::Mongo(db) => {
            let mut cursor = payments(db)
                .find(doc! { "invoice_key": invoice_key })
                .sort(doc! { "recorded_at": 1 })
                .await?;

            let mut items = Vec::new();
            while let Some(document) = cursor.try_next().await? {
                items.push(document);
            }
            Ok(items)
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM payments WHERE invoice_key = ? AND deleted_at IS NULL ORDER BY recorded_at ASC",
            )
            .bind(invoice_key)
            .fetch_all(pool)
            .await?;

            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                items.push(payment_from_sqlite_row(&row)?);
            }
            Ok(items)
        }
    }
}

/// The UTC instant the shop day `since` (`YYYY-MM-DD`) begins; `recorded_at` is a UTC instant, so
/// comparing it with the bare day would drop the first 5h30 of every shop day.
fn shop_day_start(since: &str) -> AppResult<chrono::DateTime<chrono::Utc>> {
    chrono::NaiveDate::parse_from_str(since, "%Y-%m-%d")
        .map(shop_midnight)
        .map_err(|_| crate::core::error::AppError::validation("Invalid date."))
}

/// What customers paid, by method, from the start of shop day `since` (`YYYY-MM-DD`) on, as
/// `(method, received, refunded)`. A refund is a negative payment row; deleted payments are left out.
/// What a void hands back is a refund on the day of the void. A bill voided before voids wrote that
/// row has only the sale's money, which nobody kept, so it is left out.
///
/// shortcut: the Mongo side sums in memory over the payments of the range; a shop's payments fit,
/// upgrade to a `$group` pipeline when a shop passes hundreds of thousands.
pub(crate) async fn payment_totals_by_method(
    db: &Db,
    since: &str,
) -> AppResult<Vec<(String, i64, i64)>> {
    let from = shop_day_start(since)?;
    let mut totals: std::collections::BTreeMap<String, (i64, i64)> =
        std::collections::BTreeMap::new();
    let mut add = |method: String, amount: i64| {
        // An advance's money counted when it was received, not when a bill used it.
        if method == "advance" {
            return;
        }
        let entry = totals.entry(method).or_default();
        if amount >= 0 {
            entry.0 += amount;
        } else {
            entry.1 += -amount;
        }
    };
    match db {
        Db::Mongo(db) => {
            let voided: Vec<String> = invoices(db)
                .find(doc! { "$or": [{ "status": "voided" }, { "voided_at": { "$ne": null } }] })
                .await?
                .map_ok(|invoice| invoice.key)
                .try_collect()
                .await?;
            // A bill with a return cannot be voided, so money back on a voided bill is the void's.
            let handed_back: std::collections::HashSet<Option<String>> = payments(db)
                .find(doc! {
                    "invoice_key": { "$in": &voided },
                    "amount_cents": { "$lt": 0 },
                    "deleted_at": null,
                })
                .await?
                .map_ok(|payment| payment.invoice_key)
                .try_collect()
                .await?;
            let left_out: std::collections::HashSet<Option<String>> = voided
                .into_iter()
                .map(Some)
                .filter(|key| !handed_back.contains(key))
                .collect();
            let mut cursor = payments(db)
                .find(doc! { "deleted_at": null, "recorded_at": { "$gte": BsonDateTime::from_chrono(from) } })
                .await?;
            while let Some(p) = cursor.try_next().await? {
                if !left_out.contains(&p.invoice_key) {
                    add(p.payment_method, p.amount_cents);
                }
            }
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                // A bill with a return cannot be voided, so money back on a voided bill is the void's.
                "SELECT p.payment_method, p.amount_cents FROM payments p
                 WHERE p.deleted_at IS NULL AND p.recorded_at >= ?
                   AND NOT EXISTS (
                        SELECT 1 FROM invoices i
                        WHERE i.key = p.invoice_key AND (i.status = 'voided' OR i.voided_at IS NOT NULL)
                          AND NOT EXISTS (
                               SELECT 1 FROM payments b WHERE b.invoice_key = i.key
                                 AND b.amount_cents < 0 AND b.deleted_at IS NULL))",
            )
            .bind(from.to_rfc3339())
            .fetch_all(pool)
            .await?;
            for row in rows {
                add(row.get("payment_method"), row.get("amount_cents"));
            }
        }
    }
    Ok(totals
        .into_iter()
        .map(|(method, (received, refunded))| (method, received, refunded))
        .collect())
}

/// What bills took of each advance: the sum of its payment rows on invoices that are not
/// voided. An advance no bill used has no entry.
pub(crate) async fn applied_by_advance(
    db: &Db,
    advance_keys: &[String],
) -> AppResult<std::collections::HashMap<String, i64>> {
    let mut applied = std::collections::HashMap::new();
    if advance_keys.is_empty() {
        return Ok(applied);
    }
    match db {
        Db::Mongo(db) => {
            let mut cursor = payments(db)
                .find(doc! { "advance_key": { "$in": advance_keys }, "deleted_at": null })
                .await?;
            let mut rows = Vec::new();
            while let Some(payment) = cursor.try_next().await? {
                rows.push(payment);
            }
            let invoice_keys: Vec<&str> = rows
                .iter()
                .filter_map(|p| p.invoice_key.as_deref())
                .collect();
            let mut voided = std::collections::HashSet::new();
            let mut cursor = invoices(db)
                .find(doc! {
                    "key": { "$in": invoice_keys },
                    "$or": [{ "status": "voided" }, { "voided_at": { "$ne": null } }],
                })
                .await?;
            while let Some(invoice) = cursor.try_next().await? {
                voided.insert(invoice.key);
            }
            for payment in rows.into_iter().filter(|p| {
                p.invoice_key
                    .as_ref()
                    .is_none_or(|key| !voided.contains(key))
            }) {
                let key = payment
                    .advance_key
                    .expect("the query matched on advance_key");
                *applied.entry(key).or_insert(0) += payment.amount_cents;
            }
        }
        Db::Sqlite(pool) => {
            let placeholders = vec!["?"; advance_keys.len()].join(", ");
            let sql = format!(
                "SELECT advance_key, SUM(amount_cents) AS applied FROM payments \
                 WHERE advance_key IN ({placeholders}) AND deleted_at IS NULL \
                   AND invoice_key NOT IN \
                       (SELECT key FROM invoices WHERE status = 'voided' OR voided_at IS NOT NULL) \
                 GROUP BY advance_key"
            );
            let mut query = sqlx::query(&sql);
            for key in advance_keys {
                query = query.bind(key);
            }
            for row in query.fetch_all(pool).await? {
                applied.insert(row.get("advance_key"), row.get("applied"));
            }
        }
    }
    Ok(applied)
}

/// The payment rows through which bills took money from one advance, oldest first. Rows on
/// voided invoices are left out, like in [`applied_by_advance`].
pub(crate) async fn payments_applying_advance(
    db: &Db,
    advance_key: &str,
) -> AppResult<Vec<PaymentDocument>> {
    match db {
        Db::Mongo(db) => {
            let rows: Vec<PaymentDocument> = payments(db)
                .find(doc! { "advance_key": advance_key, "deleted_at": null })
                .sort(doc! { "recorded_at": 1, "key": 1 })
                .await?
                .try_collect()
                .await?;
            let invoice_keys: Vec<&str> = rows
                .iter()
                .filter_map(|p| p.invoice_key.as_deref())
                .collect();
            let mut voided = std::collections::HashSet::new();
            let mut cursor = invoices(db)
                .find(doc! {
                    "key": { "$in": invoice_keys },
                    "$or": [{ "status": "voided" }, { "voided_at": { "$ne": null } }],
                })
                .await?;
            while let Some(invoice) = cursor.try_next().await? {
                voided.insert(invoice.key);
            }
            Ok(rows
                .into_iter()
                .filter(|p| {
                    p.invoice_key
                        .as_ref()
                        .is_none_or(|key| !voided.contains(key))
                })
                .collect())
        }
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM payments WHERE advance_key = ? AND deleted_at IS NULL \
                   AND invoice_key NOT IN \
                       (SELECT key FROM invoices WHERE status = 'voided' OR voided_at IS NOT NULL) \
                 ORDER BY recorded_at ASC, key ASC",
            )
            .bind(advance_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(payment_from_sqlite_row).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shop_day_starts_at_the_previous_utc_evening() {
        // 00:00 Sri Lanka (+05:30) on 2 December is 18:30 UTC on 1 December.
        let start = shop_day_start("2026-12-02").expect("a valid day");
        assert_eq!(start.to_rfc3339(), "2026-12-01T18:30:00+00:00");
        // A payment at 00:10 shop time (18:40 UTC the day before) falls inside the day.
        let payment = "2026-12-01T18:40:00+00:00";
        assert!(payment >= start.to_rfc3339().as_str());
        assert!(shop_day_start("nope").is_err());
    }
}
