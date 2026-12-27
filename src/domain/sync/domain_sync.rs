use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What a device asks before it joins a cloud shop, and what it probes to see the cloud is there.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SyncStatusResponse {
    /// Current server timestamp in UTC.
    pub server_time: DateTime<Utc>,
    /// Cloud (multi-tenant) only: the shop has finished its own first-time setup
    /// (the demo-data vs clean-data choice). Always false on a single-shop install.
    pub setup_completed: bool,
    /// Cloud only: that setup loaded the demo data.
    pub sample_data_loaded: bool,
}
