use crate::domain::users::Role;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

/// Every shop with someone online. A shop that is not listed is offline.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PresenceSnapshot {
    /// When this was read, by this server's clock (the one every heartbeat is stamped with).
    pub generated_at: DateTime<Utc>,
    /// How long after its last contact a browser or desktop still counts as online.
    pub online_window_secs: i64,
    /// Ordered by shop name.
    pub shops: Vec<OnlineShop>,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
/// A shop with at least one web user or desktop online.
pub struct OnlineShop {
    pub tenant_id: String,
    pub shop_code: String,
    pub name: String,
    /// Ordered by name.
    pub web_users: Vec<OnlineWebUser>,
    /// Ordered by device id.
    pub desktops: Vec<OnlineDesktop>,
}

/// A person signed in to the web POS, all of their open tabs taken together.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnlineWebUser {
    pub user_key: String,
    pub name: String,
    pub username: String,
    pub role: Role,
    /// True when any of their tabs is visible; false when the POS is only open in the background.
    pub on_screen: bool,
    pub last_seen_at: DateTime<Utc>,
}

/// A linked desktop app that synced recently. Which cashier uses it is known only to the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OnlineDesktop {
    pub device_id: String,
    pub last_seen_at: DateTime<Utc>,
}
