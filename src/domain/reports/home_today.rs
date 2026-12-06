//! Response types of the Home screen's "today" cards: `/reports/home/activity` and
//! `/reports/home/movers`. Both read only the shop's current day.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeActivityKind {
    /// A bill that has not been voided; the amount is positive.
    Sale,
    /// A credit note that has not been voided; the amount is negative.
    Refund,
    RepairReceived,
    RepairDelivered,
    PrintReceived,
    PrintDelivered,
}

/// One thing that happened today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeActivityEvent {
    /// Stable: the kind and the record's key.
    pub id: String,
    pub kind: HomeActivityKind,
    pub at: DateTime<Utc>,
    /// The invoice, credit note or ticket number, with the device or job type for a ticket.
    pub title: String,
    /// The customer, when the record has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    /// Signed cents for a sale or refund; absent for a job.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount_cents: Option<i64>,
}

/// `GET /reports/home/activity` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeActivityResponse {
    pub server_time: DateTime<Utc>,
    /// Newest first, at most `eventsLimit`.
    pub events: Vec<HomeActivityEvent>,
    pub events_limit: u64,
    /// Repair jobs taken in today.
    pub repairs_today: u64,
    /// Credit notes issued today and not voided.
    pub refunds_today: u64,
}

/// One product (or service) that sold today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeMover {
    pub product_key: String,
    pub name: String,
    /// The product's category; absent when the product no longer exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Units sold today, net of units returned.
    pub units_sold: i64,
    /// Revenue of those units after line discounts.
    pub revenue_cents: i64,
    /// Units on hand; absent for a service item or a product that no longer exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stock_quantity: Option<i64>,
    /// The product's low-stock alert level, when it has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_level: Option<i64>,
}

/// `GET /reports/home/movers` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeMoversResponse {
    pub server_time: DateTime<Utc>,
    /// Best sellers first (units, then revenue), at most `limit`.
    pub movers: Vec<HomeMover>,
    pub limit: u64,
}
