//! Dual-engine persistence for mobile refresh tokens: insert, lookup by hash, the single-winner
//! rotation write, revocation and the purge. Nothing here decides whether a token may be used;
//! that is `service`'s job.

use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, generate_id_hex, to_bson_datetime};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::core::error::{AppError, AppResult};
use crate::core::tenancy::{Tenant, with_tenant};
use crate::modules::refresh_tokens::model::RefreshTokenDocument;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Bson, doc};
use sqlx::Row;

/// Every column of the table, in the order `token_from_sqlite_row` reads them by name.
const COLUMNS: &str = "key, id, user_id, family_key, token_hash, install_id, device_name, \
    platform, role_at_issue, password_fingerprint_at_issue, created_at, expires_at, \
    family_expires_at, rotated_at, revoked_at, revoked_reason";

fn refresh_tokens(db: &TenantDatabase) -> ScopedCollection<RefreshTokenDocument> {
    db.collection("refresh_tokens")
}

fn token_from_sqlite_row(r: &sqlx::sqlite::SqliteRow) -> AppResult<RefreshTokenDocument> {
    let id: String = r.get("id");
    let role: String = r.get("role_at_issue");
    let created_at: String = r.get("created_at");
    let expires_at: String = r.get("expires_at");
    let family_expires_at: String = r.get("family_expires_at");
    let rotated_at: Option<String> = r.get("rotated_at");
    let revoked_at: Option<String> = r.get("revoked_at");

    Ok(RefreshTokenDocument {
        id: ObjectId::parse_str(&id).ok(),
        key: r.get("key"),
        user_id: r.get("user_id"),
        family_key: r.get("family_key"),
        token_hash: r.get("token_hash"),
        install_id: r.get("install_id"),
        device_name: r.get("device_name"),
        platform: r.get("platform"),
        role_at_issue: role.parse().map_err(|()| {
            AppError::internal(format!("stored refresh token has an unknown role '{role}'"))
        })?,
        password_fingerprint_at_issue: r.get("password_fingerprint_at_issue"),
        created_at: to_bson_datetime(&created_at)?,
        expires_at: to_bson_datetime(&expires_at)?,
        family_expires_at: to_bson_datetime(&family_expires_at)?,
        rotated_at: rotated_at.as_deref().map(to_bson_datetime).transpose()?,
        revoked_at: revoked_at.as_deref().map(to_bson_datetime).transpose()?,
        revoked_reason: r.get("revoked_reason"),
        tenant_id: None,
    })
}

/// Inserts a new refresh token.
pub(crate) async fn insert(db: &Db, document: &RefreshTokenDocument) -> AppResult<()> {
    match db {
        Db::Mongo(mongo_db) => {
            refresh_tokens(mongo_db).insert_one(document).await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            let id = document
                .id
                .map(|oid| oid.to_hex())
                .unwrap_or_else(generate_id_hex);
            sqlx::query(&format!(
                "INSERT INTO refresh_tokens ({COLUMNS}) \
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)"
            ))
            .bind(&document.key)
            .bind(&id)
            .bind(&document.user_id)
            .bind(&document.family_key)
            .bind(&document.token_hash)
            .bind(&document.install_id)
            .bind(&document.device_name)
            .bind(&document.platform)
            .bind(document.role_at_issue.as_str())
            .bind(&document.password_fingerprint_at_issue)
            .bind(bson_to_iso(&document.created_at))
            .bind(bson_to_iso(&document.expires_at))
            .bind(bson_to_iso(&document.family_expires_at))
            .bind(document.rotated_at.as_ref().map(bson_to_iso))
            .bind(document.revoked_at.as_ref().map(bson_to_iso))
            .bind(&document.revoked_reason)
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

/// Finds a refresh token by the SHA-256 hash of its raw value.
pub(crate) async fn find_by_hash(
    db: &Db,
    token_hash: &str,
) -> AppResult<Option<RefreshTokenDocument>> {
    match db {
        Db::Mongo(mongo_db) => Ok(refresh_tokens(mongo_db)
            .find_one(doc! { "token_hash": token_hash })
            .await?),
        Db::Sqlite(pool) => {
            let row = sqlx::query(&format!(
                "SELECT {COLUMNS} FROM refresh_tokens WHERE token_hash = $1"
            ))
            .bind(token_hash)
            .fetch_optional(pool)
            .await?;
            row.as_ref().map(token_from_sqlite_row).transpose()
        }
    }
}

/// Marks the token as exchanged, unless it already was or its family was revoked. Returns whether
/// this call made the change, so of two requests presenting the same token exactly one wins.
pub(crate) async fn mark_rotated(db: &Db, key: &str, now: BsonDateTime) -> AppResult<bool> {
    match db {
        Db::Mongo(mongo_db) => {
            let result = refresh_tokens(mongo_db)
                .update_one(
                    doc! { "key": key, "rotated_at": Bson::Null, "revoked_at": Bson::Null },
                    doc! { "$set": { "rotated_at": now } },
                )
                .await?;
            Ok(result.modified_count == 1)
        }
        Db::Sqlite(pool) => {
            let result = sqlx::query(
                "UPDATE refresh_tokens SET rotated_at = $1 \
                 WHERE key = $2 AND rotated_at IS NULL AND revoked_at IS NULL",
            )
            .bind(bson_to_iso(&now))
            .bind(key)
            .execute(pool)
            .await?;
            Ok(result.rows_affected() == 1)
        }
    }
}

/// Revokes every token of one sign-in that is not already revoked.
pub(crate) async fn revoke_family(
    db: &Db,
    family_key: &str,
    reason: &str,
    now: BsonDateTime,
) -> AppResult<()> {
    match db {
        Db::Mongo(mongo_db) => {
            refresh_tokens(mongo_db)
                .update_many(
                    doc! { "family_key": family_key, "revoked_at": Bson::Null },
                    doc! { "$set": { "revoked_at": now, "revoked_reason": reason } },
                )
                .await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            sqlx::query(
                "UPDATE refresh_tokens SET revoked_at = $1, revoked_reason = $2 \
                 WHERE family_key = $3 AND revoked_at IS NULL",
            )
            .bind(bson_to_iso(&now))
            .bind(reason)
            .bind(family_key)
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

/// Revokes every sign-in of one account that is not already revoked.
pub(crate) async fn revoke_for_user(
    db: &Db,
    user_id: &str,
    reason: &str,
    now: BsonDateTime,
) -> AppResult<()> {
    match db {
        Db::Mongo(mongo_db) => {
            refresh_tokens(mongo_db)
                .update_many(
                    doc! { "user_id": user_id, "revoked_at": Bson::Null },
                    doc! { "$set": { "revoked_at": now, "revoked_reason": reason } },
                )
                .await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            sqlx::query(
                "UPDATE refresh_tokens SET revoked_at = $1, revoked_reason = $2 \
                 WHERE user_id = $3 AND revoked_at IS NULL",
            )
            .bind(bson_to_iso(&now))
            .bind(reason)
            .bind(user_id)
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

/// Deletes every token whose sign-in ended, or that was revoked, before `cutoff`, in every shop.
/// Returns how many were removed.
pub(crate) async fn purge_ended_before(db: &Db, cutoff: BsonDateTime) -> AppResult<u64> {
    match db {
        // The retention rule is the same for every shop, so the purge runs unscoped.
        Db::Mongo(mongo_db) => {
            with_tenant(Tenant::Global, async {
                let removed = refresh_tokens(mongo_db)
                    .delete_many(doc! { "$or": [
                        { "family_expires_at": { "$lt": cutoff } },
                        { "revoked_at": { "$lt": cutoff } },
                    ] })
                    .await?;
                Ok(removed.deleted_count)
            })
            .await
        }
        Db::Sqlite(pool) => {
            let cutoff = bson_to_iso(&cutoff);
            let removed = sqlx::query(
                "DELETE FROM refresh_tokens \
                 WHERE julianday(family_expires_at) < julianday($1) \
                    OR (revoked_at IS NOT NULL AND julianday(revoked_at) < julianday($1))",
            )
            .bind(&cutoff)
            .execute(pool)
            .await?;
            Ok(removed.rows_affected())
        }
    }
}
