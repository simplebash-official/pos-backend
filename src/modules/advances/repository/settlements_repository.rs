//! Storage of `advance_settlements`: one row per refund, forfeit or reversal.

use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex, to_bson_datetime};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::error::{AppError, AppResult};
use crate::domain::advances::{AdvanceMethod, SettlementKind};
use crate::modules::advances::model::AdvanceSettlementDocument;
use futures_util::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use sqlx::Row;

fn settlements(db: &TenantDatabase) -> ScopedCollection<AdvanceSettlementDocument> {
    db.collection("advance_settlements")
}

fn from_row(row: &sqlx::sqlite::SqliteRow) -> AppResult<AdvanceSettlementDocument> {
    let kind: String = row.get("kind");
    let payment_method = row
        .get::<Option<String>, _>("payment_method")
        .map(|method| {
            AdvanceMethod::parse(&method).ok_or_else(|| {
                AppError::internal(format!("Unknown settlement payment method '{method}'"))
            })
        })
        .transpose()?;
    Ok(AdvanceSettlementDocument {
        id: ObjectId::parse_str(row.get::<String, _>("id")).ok(),
        key: row.get("key"),
        advance_key: row.get("advance_key"),
        kind: SettlementKind::parse(&kind).ok_or_else(|| {
            AppError::internal(format!("Unknown advance settlement kind '{kind}'"))
        })?,
        amount_cents: row.get("amount_cents"),
        payment_method,
        reference: row.get("reference"),
        reason: row.get("reason"),
        session_key: row.get("session_key"),
        recorded_by_user_id: row.get("recorded_by_user_id"),
        recorded_by_name_snapshot: row.get("recorded_by_name_snapshot"),
        approved_by_user_id: row.get("approved_by_user_id"),
        approved_by_name_snapshot: row.get("approved_by_name_snapshot"),
        recorded_at: to_bson_datetime(&row.get::<String, _>("recorded_at"))?,
        version: row.get("version"),
        created_at: to_bson_datetime(&row.get::<String, _>("created_at"))?,
        updated_at: to_bson_datetime(&row.get::<String, _>("updated_at"))?,
        updated_by_device: row.get("updated_by_device"),
    })
}

/// Inserts a settlement and backfills its `id`. Joins the caller's unit of work so the money
/// and the session counters move with it.
pub(crate) async fn insert_settlement(
    unit: impl Into<Unit<'_>>,
    mut document: AdvanceSettlementDocument,
) -> AppResult<AdvanceSettlementDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = settlements(db).insert_one_in(&document, session).await?;
            document.id = result.inserted_id.as_object_id();
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document.id.map_or_else(generate_id_hex, |oid| oid.to_hex());
            sqlx::query(
                "INSERT INTO advance_settlements (
                    key, id, advance_key, kind, amount_cents, payment_method, reference, reason,
                    session_key, recorded_by_user_id, recorded_by_name_snapshot,
                    approved_by_user_id, approved_by_name_snapshot, recorded_at, version,
                    created_at, updated_at, updated_by_device
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.advance_key)
            .bind(document.kind.as_str())
            .bind(document.amount_cents)
            .bind(document.payment_method.map(AdvanceMethod::as_str))
            .bind(&document.reference)
            .bind(&document.reason)
            .bind(&document.session_key)
            .bind(&document.recorded_by_user_id)
            .bind(&document.recorded_by_name_snapshot)
            .bind(&document.approved_by_user_id)
            .bind(&document.approved_by_name_snapshot)
            .bind(bson_to_iso(&document.recorded_at))
            .bind(document.version)
            .bind(bson_to_iso(&document.created_at))
            .bind(bson_to_iso(&document.updated_at))
            .bind(&document.updated_by_device)
            .execute(&mut *conn)
            .await?;
            document.id = ObjectId::parse_str(&id).ok();
            Ok(document)
        }
    }
}

/// One settlement by its key (a reversal's key is derived from its advance's).
pub(crate) async fn find_settlement_by_key(
    db: &Db,
    key: &str,
) -> AppResult<Option<AdvanceSettlementDocument>> {
    match db {
        Db::Mongo(db) => Ok(settlements(db).find_one(doc! { "key": key }).await?),
        Db::Sqlite(pool) => sqlx::query("SELECT * FROM advance_settlements WHERE key = ?")
            .bind(key)
            .fetch_optional(pool)
            .await?
            .as_ref()
            .map(from_row)
            .transpose(),
    }
}

/// Every settlement of the given advances, oldest first.
pub(crate) async fn list_settlements_for_advances(
    db: &Db,
    advance_keys: &[String],
) -> AppResult<Vec<AdvanceSettlementDocument>> {
    if advance_keys.is_empty() {
        return Ok(Vec::new());
    }
    match db {
        Db::Mongo(db) => Ok(settlements(db)
            .find(doc! { "advance_key": { "$in": advance_keys } })
            .sort(doc! { "recorded_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let placeholders = vec!["?"; advance_keys.len()].join(", ");
            let sql = format!(
                "SELECT * FROM advance_settlements WHERE advance_key IN ({placeholders}) \
                 ORDER BY recorded_at ASC, key ASC"
            );
            let mut query = sqlx::query(&sql);
            for key in advance_keys {
                query = query.bind(key);
            }
            let rows = query.fetch_all(pool).await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// Every settlement recorded in one register shift.
pub(crate) async fn list_settlements_for_session(
    db: &Db,
    session_key: &str,
) -> AppResult<Vec<AdvanceSettlementDocument>> {
    match db {
        Db::Mongo(db) => Ok(settlements(db)
            .find(doc! { "session_key": session_key })
            .sort(doc! { "recorded_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM advance_settlements WHERE session_key = ? \
                 ORDER BY recorded_at ASC, key ASC",
            )
            .bind(session_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// Every settlement of the shop, oldest first.
pub(crate) async fn list_settlements(db: &Db) -> AppResult<Vec<AdvanceSettlementDocument>> {
    match db {
        Db::Mongo(db) => Ok(settlements(db)
            .find(doc! {})
            .sort(doc! { "recorded_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows =
                sqlx::query("SELECT * FROM advance_settlements ORDER BY recorded_at ASC, key ASC")
                    .fetch_all(pool)
                    .await?;
            rows.iter().map(from_row).collect()
        }
    }
}
