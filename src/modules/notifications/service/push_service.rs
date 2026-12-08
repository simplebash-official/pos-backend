use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::middleware::auth::CurrentUser;
use crate::domain::notifications::{
    AlertSettingKey, NotificationActionKind, NotificationActionRequest, NotificationActionResponse,
    NotificationSettingsDto, PushDevice, RegisterPushDeviceRequest,
    UpdateNotificationSettingsRequest, push_device_key_for,
};
use crate::modules::notifications::model::{
    NotificationActionDocument, NotificationSettingsDocument, PushDeviceDocument,
};
use crate::modules::notifications::repository;
use crate::modules::notifications::service::notifications_service;
use chrono::{DateTime, Utc};
use mongodb::bson::DateTime as BsonDateTime;

/// Registers or refreshes a mobile push token for the authenticated user and device.
pub async fn register_device(
    db: &Db,
    caller: &CurrentUser,
    body: RegisterPushDeviceRequest,
) -> AppResult<PushDevice> {
    body.validate().map_err(AppError::validation)?;
    let now = BsonDateTime::now();
    let key = push_device_key_for(&caller.user_id, &body.device_id);
    let doc = PushDeviceDocument {
        id: None,
        key: key.clone(),
        user_key: caller.user_id.clone(),
        device_id: body.device_id.clone(),
        token: body.token,
        platform: body.platform.as_str().to_owned(),
        created_at: now,
        updated_at: now,
    };
    repository::upsert_device(db, &doc).await?;
    Ok(PushDevice {
        key,
        device_id: body.device_id,
        platform: body.platform,
        updated_at: bson_to_utc(now),
    })
}

/// Unregisters a mobile push token for the authenticated user and device.
pub async fn unregister_device(db: &Db, caller: &CurrentUser, device_id: &str) -> AppResult<bool> {
    if device_id.trim().is_empty() {
        return Err(AppError::validation("deviceId must not be empty"));
    }
    repository::delete_device(db, &caller.user_id, device_id).await
}

/// Returns the caller's persisted notification settings, provisioning an initial record on first
/// access so settings are always backed by storage.
pub async fn get_settings(db: &Db, caller: &CurrentUser) -> AppResult<NotificationSettingsDto> {
    if let Some(existing) = repository::find_settings(db, &caller.user_id).await? {
        return settings_to_dto(&existing);
    }
    let now = BsonDateTime::now();
    let initial = NotificationSettingsDocument {
        id: None,
        key: format!("nst_{}", caller.user_id),
        user_key: caller.user_id.clone(),
        push_enabled: true,
        quiet_hours_enabled: false,
        quiet_hours_start: "22:00".to_owned(),
        quiet_hours_end: "07:00".to_owned(),
        time_sensitive_enabled: true,
        badge_sync_enabled: true,
        geofence_enabled: false,
        enabled_settings: AlertSettingKey::all_default_enabled()
            .into_iter()
            .map(|k| k.as_str().to_owned())
            .collect(),
        updated_at: now,
    };
    repository::upsert_settings(db, &initial).await?;
    settings_to_dto(&initial)
}

/// Replaces the caller's notification settings with an explicit validated payload.
pub async fn update_settings(
    db: &Db,
    caller: &CurrentUser,
    body: UpdateNotificationSettingsRequest,
) -> AppResult<NotificationSettingsDto> {
    body.validate().map_err(AppError::validation)?;
    let now = BsonDateTime::now();
    let doc = NotificationSettingsDocument {
        id: None,
        key: format!("nst_{}", caller.user_id),
        user_key: caller.user_id.clone(),
        push_enabled: body.push_enabled,
        quiet_hours_enabled: body.quiet_hours_enabled,
        quiet_hours_start: body.quiet_hours_start,
        quiet_hours_end: body.quiet_hours_end,
        time_sensitive_enabled: body.time_sensitive_enabled,
        badge_sync_enabled: body.badge_sync_enabled,
        geofence_enabled: body.geofence_enabled,
        enabled_settings: body
            .enabled_settings
            .into_iter()
            .map(|k| k.as_str().to_owned())
            .collect(),
        updated_at: now,
    };
    repository::upsert_settings(db, &doc).await?;
    settings_to_dto(&doc)
}

/// Records an interactive notification action (`approve`, `reject`, `snooze`, `mark_read`, `reply`)
/// and marks the notification read for the caller when appropriate.
pub async fn perform_action(
    db: &Db,
    caller: &CurrentUser,
    notification_key: &str,
    body: NotificationActionRequest,
) -> AppResult<NotificationActionResponse> {
    if notification_key.trim().is_empty() {
        return Err(AppError::validation("notification key must not be empty"));
    }
    body.validate().map_err(AppError::validation)?;
    let now = BsonDateTime::now();
    let action_doc = NotificationActionDocument {
        id: None,
        key: generate_id("nac"),
        notification_key: notification_key.to_owned(),
        user_key: caller.user_id.clone(),
        action: body.action.as_str().to_owned(),
        reply_text: body.reply_text,
        created_at: now,
    };
    repository::insert_action(db, &action_doc).await?;

    let should_mark_read = matches!(
        body.action,
        NotificationActionKind::Approve
            | NotificationActionKind::Reject
            | NotificationActionKind::MarkRead
            | NotificationActionKind::Reply
    );
    let marked_read = if should_mark_read {
        let res =
            notifications_service::mark_read(db, caller, vec![notification_key.to_owned()]).await?;
        res.marked > 0
    } else {
        false
    };

    Ok(NotificationActionResponse {
        key: notification_key.to_owned(),
        action: body.action,
        marked_read,
        recorded_at: bson_to_utc(now),
    })
}

fn settings_to_dto(doc: &NotificationSettingsDocument) -> AppResult<NotificationSettingsDto> {
    let mut enabled_settings = Vec::with_capacity(doc.enabled_settings.len());
    for raw in &doc.enabled_settings {
        let parsed = AlertSettingKey::parse(raw)
            .map_err(|e| AppError::internal(format!("Stored settings corrupted: {e}")))?;
        enabled_settings.push(parsed);
    }
    Ok(NotificationSettingsDto {
        push_enabled: doc.push_enabled,
        quiet_hours_enabled: doc.quiet_hours_enabled,
        quiet_hours_start: doc.quiet_hours_start.clone(),
        quiet_hours_end: doc.quiet_hours_end.clone(),
        time_sensitive_enabled: doc.time_sensitive_enabled,
        badge_sync_enabled: doc.badge_sync_enabled,
        geofence_enabled: doc.geofence_enabled,
        enabled_settings,
        updated_at: bson_to_utc(doc.updated_at),
    })
}

fn bson_to_utc(dt: BsonDateTime) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_millis(dt.timestamp_millis()).unwrap_or_else(Utc::now)
}
