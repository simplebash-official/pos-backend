//! Which of a shift's payments paid off a bill that already existed.

use super::billing_shared::invoices;
use super::billing_shared::payments;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use mongodb::bson::doc;
use sqlx::Row;

/// A positive, non-advance payment taken after its bill was made.
#[derive(Debug)]
pub(crate) struct LaterPayment {
    pub session_key: String,
    pub amount_cents: i64,
    pub notes: Option<String>,
}

/// The payments of these sessions recorded after their invoice was created. A payment taken at
/// checkout carries the invoice's own timestamp, so it is not one of them.
pub(crate) async fn later_payments(
    db: &Db,
    session_keys: &[String],
) -> AppResult<Vec<LaterPayment>> {
    if session_keys.is_empty() {
        return Ok(Vec::new());
    }
    match db {
        Db::Mongo(db) => {
            use futures_util::TryStreamExt;

            let filter = doc! {
                "session_key": { "$in": session_keys },
                "amount_cents": { "$gt": 0 },
                "advance_key": null,
                "deleted_at": null,
            };
            let taken: Vec<_> = payments(db).find(filter).await?.try_collect().await?;
            let invoice_keys: Vec<&str> = taken
                .iter()
                .filter_map(|p| p.invoice_key.as_deref())
                .collect();
            let billed: Vec<_> = invoices(db)
                .find(doc! { "key": { "$in": invoice_keys } })
                .await?
                .try_collect()
                .await?;
            let billed_at: std::collections::HashMap<_, _> = billed
                .into_iter()
                .map(|invoice| (invoice.key, invoice.created_at))
                .collect();
            Ok(taken
                .into_iter()
                .filter(|p| {
                    p.invoice_key
                        .as_ref()
                        .and_then(|key| billed_at.get(key))
                        .is_some_and(|created_at| p.recorded_at > *created_at)
                })
                .filter_map(|p| {
                    p.session_key.map(|session_key| LaterPayment {
                        session_key,
                        amount_cents: p.amount_cents,
                        notes: p.notes,
                    })
                })
                .collect())
        }
        Db::Sqlite(pool) => {
            let marks = vec!["?"; session_keys.len()].join(", ");
            let sql = format!(
                "SELECT p.session_key, p.amount_cents, p.notes FROM payments p \
                 JOIN invoices i ON i.key = p.invoice_key \
                 WHERE p.session_key IN ({marks}) AND p.amount_cents > 0 \
                 AND p.advance_key IS NULL AND p.deleted_at IS NULL \
                 AND julianday(p.recorded_at) > julianday(i.created_at)"
            );
            let mut query = sqlx::query(&sql);
            for session_key in session_keys {
                query = query.bind(session_key);
            }
            let rows = query.fetch_all(pool).await?;
            rows.iter()
                .map(|row| {
                    Ok(LaterPayment {
                        session_key: row.try_get("session_key")?,
                        amount_cents: row.try_get("amount_cents")?,
                        notes: row.try_get("notes")?,
                    })
                })
                .collect()
        }
    }
}
