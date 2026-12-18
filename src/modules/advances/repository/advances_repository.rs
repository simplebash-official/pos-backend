//! Storage of `advances`: one row per receipt of money.

use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex, to_bson_datetime};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::clients::uow::{Backend, Unit};
use crate::core::error::{AppError, AppResult};
use crate::domain::advances::{AdvanceJobKind, AdvanceMethod};
use crate::modules::advances::model::AdvanceDocument;
use futures_util::TryStreamExt;
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use sqlx::Row;

fn advances(db: &TenantDatabase) -> ScopedCollection<AdvanceDocument> {
    db.collection("advances")
}

fn from_row(row: &sqlx::sqlite::SqliteRow) -> AppResult<AdvanceDocument> {
    let method: String = row.get("payment_method");
    let job_kind = row
        .get::<Option<String>, _>("job_kind")
        .map(|kind| {
            AdvanceJobKind::parse(&kind)
                .ok_or_else(|| AppError::internal(format!("Unknown advance job kind '{kind}'")))
        })
        .transpose()?;
    Ok(AdvanceDocument {
        id: ObjectId::parse_str(row.get::<String, _>("id")).ok(),
        key: row.get("key"),
        advance_number: row.get("advance_number"),
        customer_key: row.get("customer_key"),
        customer_name_snapshot: row.get("customer_name_snapshot"),
        job_kind,
        job_key: row.get("job_key"),
        job_ticket_number: row.get("job_ticket_number"),
        amount_cents: row.get("amount_cents"),
        payment_method: AdvanceMethod::parse(&method).ok_or_else(|| {
            AppError::internal(format!("Unknown advance payment method '{method}'"))
        })?,
        card_last4: row.get("card_last4"),
        reference: row.get("reference"),
        note: row.get("note"),
        session_key: row.get("session_key"),
        received_by_user_id: row.get("received_by_user_id"),
        received_by_name_snapshot: row.get("received_by_name_snapshot"),
        received_at: to_bson_datetime(&row.get::<String, _>("received_at"))?,
        version: row.get("version"),
        created_at: to_bson_datetime(&row.get::<String, _>("created_at"))?,
        updated_at: to_bson_datetime(&row.get::<String, _>("updated_at"))?,
        updated_by_device: row.get("updated_by_device"),
    })
}

/// Inserts an advance and backfills its `id`. Joins the caller's unit of work so the money,
/// the session counters and the drawer move together.
pub(crate) async fn insert_advance(
    unit: impl Into<Unit<'_>>,
    mut document: AdvanceDocument,
) -> AppResult<AdvanceDocument> {
    let mut unit = unit.into();
    match unit.backend().await? {
        Backend::Mongo(db, session) => {
            let result = advances(db).insert_one_in(&document, session).await?;
            document.id = result.inserted_id.as_object_id();
            Ok(document)
        }
        Backend::Sqlite(mut conn) => {
            let id = document.id.map_or_else(generate_id_hex, |oid| oid.to_hex());
            sqlx::query(
                "INSERT INTO advances (
                    key, id, advance_number, customer_key, customer_name_snapshot, job_kind,
                    job_key, job_ticket_number, amount_cents, payment_method, card_last4,
                    reference, note, session_key, received_by_user_id,
                    received_by_name_snapshot, received_at, version, created_at, updated_at,
                    updated_by_device
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&document.key)
            .bind(&id)
            .bind(&document.advance_number)
            .bind(&document.customer_key)
            .bind(&document.customer_name_snapshot)
            .bind(document.job_kind.map(AdvanceJobKind::as_str))
            .bind(&document.job_key)
            .bind(&document.job_ticket_number)
            .bind(document.amount_cents)
            .bind(document.payment_method.as_str())
            .bind(&document.card_last4)
            .bind(&document.reference)
            .bind(&document.note)
            .bind(&document.session_key)
            .bind(&document.received_by_user_id)
            .bind(&document.received_by_name_snapshot)
            .bind(bson_to_iso(&document.received_at))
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

/// One advance by its key.
pub(crate) async fn find_advance_by_key(db: &Db, key: &str) -> AppResult<Option<AdvanceDocument>> {
    match db {
        Db::Mongo(db) => Ok(advances(db).find_one(doc! { "key": key }).await?),
        Db::Sqlite(pool) => sqlx::query("SELECT * FROM advances WHERE key = ?")
            .bind(key)
            .fetch_optional(pool)
            .await?
            .as_ref()
            .map(from_row)
            .transpose(),
    }
}

/// Every advance a customer paid, oldest first.
pub(crate) async fn list_advances_for_customer(
    db: &Db,
    customer_key: &str,
) -> AppResult<Vec<AdvanceDocument>> {
    match db {
        Db::Mongo(db) => Ok(advances(db)
            .find(doc! { "customer_key": customer_key })
            .sort(doc! { "received_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM advances WHERE customer_key = ? ORDER BY received_at ASC, key ASC",
            )
            .bind(customer_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// Every advance taken for one job, oldest first.
pub(crate) async fn list_advances_for_job(
    db: &Db,
    job_key: &str,
) -> AppResult<Vec<AdvanceDocument>> {
    match db {
        Db::Mongo(db) => Ok(advances(db)
            .find(doc! { "job_key": job_key })
            .sort(doc! { "received_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM advances WHERE job_key = ? ORDER BY received_at ASC, key ASC",
            )
            .bind(job_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// Every advance taken in one register shift.
pub(crate) async fn list_advances_for_session(
    db: &Db,
    session_key: &str,
) -> AppResult<Vec<AdvanceDocument>> {
    match db {
        Db::Mongo(db) => Ok(advances(db)
            .find(doc! { "session_key": session_key })
            .sort(doc! { "received_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query(
                "SELECT * FROM advances WHERE session_key = ? ORDER BY received_at ASC, key ASC",
            )
            .bind(session_key)
            .fetch_all(pool)
            .await?;
            rows.iter().map(from_row).collect()
        }
    }
}

/// Every advance of the shop, oldest first.
pub(crate) async fn list_advances(db: &Db) -> AppResult<Vec<AdvanceDocument>> {
    match db {
        Db::Mongo(db) => Ok(advances(db)
            .find(doc! {})
            .sort(doc! { "received_at": 1, "key": 1 })
            .await?
            .try_collect()
            .await?),
        Db::Sqlite(pool) => {
            let rows = sqlx::query("SELECT * FROM advances ORDER BY received_at ASC, key ASC")
                .fetch_all(pool)
                .await?;
            rows.iter().map(from_row).collect()
        }
    }
}
