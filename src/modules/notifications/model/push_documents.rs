use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// Stored mobile push device registration (`notification_devices`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushDeviceDocument {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    pub key: String,
    pub user_key: String,
    pub device_id: String,
    pub token: String,
    pub platform: String,
    pub created_at: BsonDateTime,
    pub updated_at: BsonDateTime,
}

/// Stored per-user notification settings (`notification_settings`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationSettingsDocument {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    pub key: String,
    pub user_key: String,
    pub push_enabled: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub time_sensitive_enabled: bool,
    pub badge_sync_enabled: bool,
    pub geofence_enabled: bool,
    pub enabled_settings: Vec<String>,
    pub updated_at: BsonDateTime,
}

/// Stored interactive action audit record (`notification_actions`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationActionDocument {
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    pub key: String,
    pub notification_key: String,
    pub user_key: String,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_text: Option<String>,
    pub created_at: BsonDateTime,
}
