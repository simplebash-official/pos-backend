//! Pure domain types for mobile push devices, notification preferences, interactive actions,
//! and canonical FCM/APNs push dispatch payloads across all mechanisms, formats, and purposes.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

/// Mobile push transport platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushPlatform {
    Android,
    Ios,
}

impl PushPlatform {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "android" => Ok(Self::Android),
            "ios" => Ok(Self::Ios),
            _ => Err(format!("Unsupported push platform: {raw}")),
        }
    }
}

/// How a notification is technically delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushMechanism {
    Remote,
    Local,
    Silent,
}

/// Visual and interactive format of a push notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushFormat {
    Standard,
    RichMedia,
    Interactive,
    LiveOngoing,
    TimeSensitive,
    BadgeOnly,
}

/// Business purpose / channel category of a push notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushPurpose {
    Transactional,
    Behavioral,
    Communication,
    Promotional,
    LocationBased,
    System,
}

/// Delivery urgency level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PushUrgency {
    Low,
    Standard,
    High,
    TimeSensitive,
    Critical,
}

/// Switchable notification preference keys across all 6 business purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AlertSettingKey {
    LargeSales,
    Refunds,
    DailySummary,
    LowStock,
    OverdueRepairs,
    OverdueBalances,
    SupplierPayments,
    CashVariance,
    ShiftChanges,
    TeamMessages,
    PromotionalOffers,
    GeofenceAlerts,
    SystemAlerts,
}

impl AlertSettingKey {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LargeSales => "large_sales",
            Self::Refunds => "refunds",
            Self::DailySummary => "daily_summary",
            Self::LowStock => "low_stock",
            Self::OverdueRepairs => "overdue_repairs",
            Self::OverdueBalances => "overdue_balances",
            Self::SupplierPayments => "supplier_payments",
            Self::CashVariance => "cash_variance",
            Self::ShiftChanges => "shift_changes",
            Self::TeamMessages => "team_messages",
            Self::PromotionalOffers => "promotional_offers",
            Self::GeofenceAlerts => "geofence_alerts",
            Self::SystemAlerts => "system_alerts",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "large_sales" => Ok(Self::LargeSales),
            "refunds" => Ok(Self::Refunds),
            "daily_summary" => Ok(Self::DailySummary),
            "low_stock" => Ok(Self::LowStock),
            "overdue_repairs" => Ok(Self::OverdueRepairs),
            "overdue_balances" => Ok(Self::OverdueBalances),
            "supplier_payments" => Ok(Self::SupplierPayments),
            "cash_variance" => Ok(Self::CashVariance),
            "shift_changes" => Ok(Self::ShiftChanges),
            "team_messages" => Ok(Self::TeamMessages),
            "promotional_offers" => Ok(Self::PromotionalOffers),
            "geofence_alerts" => Ok(Self::GeofenceAlerts),
            "system_alerts" => Ok(Self::SystemAlerts),
            _ => Err(format!("Unknown alert setting key: {raw}")),
        }
    }

    /// Initial explicit set for a newly provisioned user settings record.
    #[must_use]
    pub fn all_default_enabled() -> Vec<Self> {
        vec![
            Self::LargeSales,
            Self::Refunds,
            Self::DailySummary,
            Self::LowStock,
            Self::OverdueRepairs,
            Self::OverdueBalances,
            Self::SupplierPayments,
            Self::CashVariance,
            Self::ShiftChanges,
            Self::TeamMessages,
            Self::SystemAlerts,
        ]
    }
}

/// Request body for `POST /api/notifications/devices`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterPushDeviceRequest {
    pub device_id: String,
    pub token: String,
    pub platform: PushPlatform,
}

impl RegisterPushDeviceRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.device_id.trim().is_empty() {
            return Err("deviceId must not be empty".to_owned());
        }
        if self.token.trim().is_empty() {
            return Err("token must not be empty".to_owned());
        }
        Ok(())
    }
}

/// Registered mobile device token response.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PushDevice {
    pub key: String,
    pub device_id: String,
    pub platform: PushPlatform,
    pub updated_at: DateTime<Utc>,
}

/// Deterministic key for a `(user_key, device_id)` push registration.
#[must_use]
pub fn push_device_key_for(user_key: &str, device_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(user_key.as_bytes());
    hasher.update(b":");
    hasher.update(device_id.as_bytes());
    let hex: String = hasher.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("npd_{hex}")
}

/// Per-user notification & push settings.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSettingsDto {
    pub push_enabled: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub time_sensitive_enabled: bool,
    pub badge_sync_enabled: bool,
    pub geofence_enabled: bool,
    pub enabled_settings: Vec<AlertSettingKey>,
    pub updated_at: DateTime<Utc>,
}

/// Request body for `PUT /api/notifications/settings`. All fields are explicit.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateNotificationSettingsRequest {
    pub push_enabled: bool,
    pub quiet_hours_enabled: bool,
    pub quiet_hours_start: String,
    pub quiet_hours_end: String,
    pub time_sensitive_enabled: bool,
    pub badge_sync_enabled: bool,
    pub geofence_enabled: bool,
    pub enabled_settings: Vec<AlertSettingKey>,
}

impl UpdateNotificationSettingsRequest {
    pub fn validate(&self) -> Result<(), String> {
        validate_hh_mm(&self.quiet_hours_start, "quietHoursStart")?;
        validate_hh_mm(&self.quiet_hours_end, "quietHoursEnd")?;
        Ok(())
    }
}

fn validate_hh_mm(raw: &str, field: &str) -> Result<(), String> {
    let Some((h, m)) = raw.split_once(':') else {
        return Err(format!("{field} must be HH:MM"));
    };
    if h.len() != 2 || m.len() != 2 {
        return Err(format!("{field} must be HH:MM"));
    }
    let hour: u8 = h.parse().map_err(|_| format!("{field} has invalid hour"))?;
    let minute: u8 = m
        .parse()
        .map_err(|_| format!("{field} has invalid minute"))?;
    if hour > 23 || minute > 59 {
        return Err(format!("{field} out of 24-hour range"));
    }
    Ok(())
}

/// Interactive notification action kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NotificationActionKind {
    Approve,
    Reject,
    Snooze,
    MarkRead,
    Reply,
}

impl NotificationActionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::Reject => "reject",
            Self::Snooze => "snooze",
            Self::MarkRead => "mark_read",
            Self::Reply => "reply",
        }
    }
}

/// Request body for `POST /api/notifications/{key}/action`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotificationActionRequest {
    pub action: NotificationActionKind,
    pub reply_text: Option<String>,
}

impl NotificationActionRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.action == NotificationActionKind::Reply {
            let empty = self
                .reply_text
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty);
            if empty {
                return Err("replyText is required when action is reply".to_owned());
            }
        }
        Ok(())
    }
}

/// Response body for `POST /api/notifications/{key}/action`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NotificationActionResponse {
    pub key: String,
    pub action: NotificationActionKind,
    pub marked_read: bool,
    pub recorded_at: DateTime<Utc>,
}

/// Canonical push payload contract shared with `accountant-mobile`'s `PushPayloadDecoder`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PushDispatchPayload {
    pub id: String,
    pub shop_id: Option<String>,
    pub mechanism: PushMechanism,
    pub format: PushFormat,
    pub purpose: PushPurpose,
    pub urgency: PushUrgency,
    pub title: Option<String>,
    pub body: Option<String>,
    pub route: Option<String>,
    pub badge_count: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_device_rejects_empty_fields() {
        let empty_device = RegisterPushDeviceRequest {
            device_id: "   ".to_owned(),
            token: "tok".to_owned(),
            platform: PushPlatform::Android,
        };
        assert!(empty_device.validate().is_err());

        let empty_token = RegisterPushDeviceRequest {
            device_id: "dev_1".to_owned(),
            token: "".to_owned(),
            platform: PushPlatform::Ios,
        };
        assert!(empty_token.validate().is_err());
    }

    #[test]
    fn update_settings_validates_quiet_hours_hh_mm() {
        let valid = UpdateNotificationSettingsRequest {
            push_enabled: true,
            quiet_hours_enabled: true,
            quiet_hours_start: "22:00".to_owned(),
            quiet_hours_end: "07:30".to_owned(),
            time_sensitive_enabled: true,
            badge_sync_enabled: true,
            geofence_enabled: false,
            enabled_settings: vec![AlertSettingKey::LargeSales],
        };
        assert!(valid.validate().is_ok());

        let bad_hour = UpdateNotificationSettingsRequest {
            quiet_hours_start: "25:00".to_owned(),
            ..valid.clone()
        };
        assert!(bad_hour.validate().is_err());

        let bad_fmt = UpdateNotificationSettingsRequest {
            quiet_hours_end: "7:30".to_owned(),
            ..valid
        };
        assert!(bad_fmt.validate().is_err());
    }

    #[test]
    fn reply_action_requires_non_empty_text() {
        let missing = NotificationActionRequest {
            action: NotificationActionKind::Reply,
            reply_text: Some("   ".to_owned()),
        };
        assert!(missing.validate().is_err());

        let ok = NotificationActionRequest {
            action: NotificationActionKind::Reply,
            reply_text: Some("Approved by manager".to_owned()),
        };
        assert!(ok.validate().is_ok());
    }
}
