use crate::clients::db::Db;
use crate::clients::sqlite::{bson_to_iso, to_bson_datetime};
use crate::clients::tenant_db::{ScopedCollection, TenantDatabase};
use crate::core::error::{AppError, AppResult};
use crate::modules::notifications::model::{
    NotificationActionDocument, NotificationSettingsDocument, PushDeviceDocument,
};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::doc;
use mongodb::options::UpdateOptions;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

const DEVICES: &str = "notification_devices";
const SETTINGS: &str = "notification_settings";
const ACTIONS: &str = "notification_actions";

fn devices(db: &TenantDatabase) -> ScopedCollection<PushDeviceDocument> {
    db.collection(DEVICES)
}

fn settings(db: &TenantDatabase) -> ScopedCollection<NotificationSettingsDocument> {
    db.collection(SETTINGS)
}

fn actions(db: &TenantDatabase) -> ScopedCollection<NotificationActionDocument> {
    db.collection(ACTIONS)
}

/// Inserts or updates a user's push token for `(user_key, device_id)`.
pub(crate) async fn upsert_device(db: &Db, doc_in: &PushDeviceDocument) -> AppResult<()> {
    match db {
        Db::Mongo(db) => {
            let options = UpdateOptions::builder().upsert(true).build();
            devices(db)
                .update_one(
                    doc! { "user_key": &doc_in.user_key, "device_id": &doc_in.device_id },
                    doc! {
                        "$set": {
                            "key": &doc_in.key,
                            "token": &doc_in.token,
                            "platform": &doc_in.platform,
                            "updated_at": doc_in.updated_at,
                        },
                        "$setOnInsert": {
                            "created_at": doc_in.created_at,
                        }
                    },
                )
                .with_options(options)
                .await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            sqlx::query(
                "INSERT INTO notification_devices
                     (key, user_key, device_id, token, platform, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(user_key, device_id) DO UPDATE SET
                     token = excluded.token,
                     platform = excluded.platform,
                     updated_at = excluded.updated_at",
            )
            .bind(&doc_in.key)
            .bind(&doc_in.user_key)
            .bind(&doc_in.device_id)
            .bind(&doc_in.token)
            .bind(&doc_in.platform)
            .bind(bson_to_iso(&doc_in.created_at))
            .bind(bson_to_iso(&doc_in.updated_at))
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

/// Removes a registered push device for `(user_key, device_id)`. Returns true if removed.
pub(crate) async fn delete_device(db: &Db, user_key: &str, device_id: &str) -> AppResult<bool> {
    match db {
        Db::Mongo(db) => {
            let res = devices(db)
                .delete_one(doc! { "user_key": user_key, "device_id": device_id })
                .await?;
            Ok(res.deleted_count > 0)
        }
        Db::Sqlite(pool) => {
            let res = sqlx::query(
                "DELETE FROM notification_devices WHERE user_key = ? AND device_id = ?",
            )
            .bind(user_key)
            .bind(device_id)
            .execute(pool)
            .await?;
            Ok(res.rows_affected() > 0)
        }
    }
}

/// Fetches the user's notification settings, if previously saved.
pub(crate) async fn find_settings(
    db: &Db,
    user_key: &str,
) -> AppResult<Option<NotificationSettingsDocument>> {
    match db {
        Db::Mongo(db) => Ok(settings(db).find_one(doc! { "user_key": user_key }).await?),
        Db::Sqlite(pool) => {
            let row = sqlx::query("SELECT * FROM notification_settings WHERE user_key = ?")
                .bind(user_key)
                .fetch_optional(pool)
                .await?;
            row.as_ref().map(settings_from_row).transpose()
        }
    }
}

/// Inserts or replaces the user's notification settings.
pub(crate) async fn upsert_settings(
    db: &Db,
    doc_in: &NotificationSettingsDocument,
) -> AppResult<()> {
    match db {
        Db::Mongo(db) => {
            let options = UpdateOptions::builder().upsert(true).build();
            settings(db)
                .update_one(
                    doc! { "user_key": &doc_in.user_key },
                    doc! {
                        "$set": {
                            "key": &doc_in.key,
                            "push_enabled": doc_in.push_enabled,
                            "quiet_hours_enabled": doc_in.quiet_hours_enabled,
                            "quiet_hours_start": &doc_in.quiet_hours_start,
                            "quiet_hours_end": &doc_in.quiet_hours_end,
                            "time_sensitive_enabled": doc_in.time_sensitive_enabled,
                            "badge_sync_enabled": doc_in.badge_sync_enabled,
                            "geofence_enabled": doc_in.geofence_enabled,
                            "enabled_settings": &doc_in.enabled_settings,
                            "updated_at": doc_in.updated_at,
                        }
                    },
                )
                .with_options(options)
                .await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            let encoded = serde_json::to_string(&doc_in.enabled_settings)
                .map_err(|e| AppError::internal(format!("Failed to encode settings: {e}")))?;
            sqlx::query(
                "INSERT INTO notification_settings
                     (key, user_key, push_enabled, quiet_hours_enabled, quiet_hours_start,
                      quiet_hours_end, time_sensitive_enabled, badge_sync_enabled,
                      geofence_enabled, enabled_settings, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(user_key) DO UPDATE SET
                     push_enabled = excluded.push_enabled,
                     quiet_hours_enabled = excluded.quiet_hours_enabled,
                     quiet_hours_start = excluded.quiet_hours_start,
                     quiet_hours_end = excluded.quiet_hours_end,
                     time_sensitive_enabled = excluded.time_sensitive_enabled,
                     badge_sync_enabled = excluded.badge_sync_enabled,
                     geofence_enabled = excluded.geofence_enabled,
                     enabled_settings = excluded.enabled_settings,
                     updated_at = excluded.updated_at",
            )
            .bind(&doc_in.key)
            .bind(&doc_in.user_key)
            .bind(i64::from(doc_in.push_enabled))
            .bind(i64::from(doc_in.quiet_hours_enabled))
            .bind(&doc_in.quiet_hours_start)
            .bind(&doc_in.quiet_hours_end)
            .bind(i64::from(doc_in.time_sensitive_enabled))
            .bind(i64::from(doc_in.badge_sync_enabled))
            .bind(i64::from(doc_in.geofence_enabled))
            .bind(encoded)
            .bind(bson_to_iso(&doc_in.updated_at))
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

/// Records an interactive notification action.
pub(crate) async fn insert_action(db: &Db, doc_in: &NotificationActionDocument) -> AppResult<()> {
    match db {
        Db::Mongo(db) => {
            actions(db).insert_one(doc_in).await?;
            Ok(())
        }
        Db::Sqlite(pool) => {
            sqlx::query(
                "INSERT INTO notification_actions
                     (key, notification_key, user_key, action, reply_text, created_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
            )
            .bind(&doc_in.key)
            .bind(&doc_in.notification_key)
            .bind(&doc_in.user_key)
            .bind(&doc_in.action)
            .bind(&doc_in.reply_text)
            .bind(bson_to_iso(&doc_in.created_at))
            .execute(pool)
            .await?;
            Ok(())
        }
    }
}

fn settings_from_row(row: &SqliteRow) -> AppResult<NotificationSettingsDocument> {
    let raw_settings: String = row.try_get("enabled_settings")?;
    let enabled_settings: Vec<String> = serde_json::from_str(&raw_settings)
        .map_err(|e| AppError::internal(format!("Invalid enabled_settings JSON: {e}")))?;
    let updated_raw: String = row.try_get("updated_at")?;
    let updated_at: BsonDateTime = to_bson_datetime(&updated_raw)?;
    Ok(NotificationSettingsDocument {
        id: None,
        key: row.try_get("key")?,
        user_key: row.try_get("user_key")?,
        push_enabled: row.try_get::<i64, _>("push_enabled")? != 0,
        quiet_hours_enabled: row.try_get::<i64, _>("quiet_hours_enabled")? != 0,
        quiet_hours_start: row.try_get("quiet_hours_start")?,
        quiet_hours_end: row.try_get("quiet_hours_end")?,
        time_sensitive_enabled: row.try_get::<i64, _>("time_sensitive_enabled")? != 0,
        badge_sync_enabled: row.try_get::<i64, _>("badge_sync_enabled")? != 0,
        geofence_enabled: row.try_get::<i64, _>("geofence_enabled")? != 0,
        enabled_settings,
        updated_at,
    })
}
