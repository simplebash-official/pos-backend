//! Response types of the Home screen's attention cards: `/reports/home/warranty` and
//! `/reports/home/urgent`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::home_jobs::HomeJobKind;
use crate::domain::warranties::ClaimStatus;

/// A warranty claim waiting on the shop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeClaim {
    pub key: String,
    pub claim_number: String,
    pub item_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub customer_name: Option<String>,
    pub status: ClaimStatus,
    pub age_days: i64,
}

/// A claim sent to a supplier and not yet back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeSupplierClaim {
    pub key: String,
    pub claim_number: String,
    pub item_name: String,
    pub supplier_name: String,
    /// `YYYY-MM-DD`.
    pub sent_on: String,
    /// `YYYY-MM-DD`; absent when the supplier gave no date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_back_on: Option<String>,
    pub overdue: bool,
}

/// `GET /reports/home/warranty` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeWarrantyResponse {
    pub server_time: DateTime<Utc>,
    /// Claims taken in, inspected or decided, oldest first, at most `rowsLimit`.
    pub open_claims: Vec<HomeClaim>,
    pub open_total: u64,
    /// Claims at a supplier, oldest first, at most `rowsLimit`.
    pub at_supplier: Vec<HomeSupplierClaim>,
    pub at_supplier_total: u64,
    pub rows_limit: u64,
}

/// What needs the owner's attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeUrgentKind {
    /// A stocked product at or below its alert level.
    LowStock,
    /// A repair or print job past its promised day.
    JobOverdue,
    /// A credit sale past its due date.
    BalanceOverdue,
    /// A claim at a supplier past the day it was expected back.
    SupplierReturnOverdue,
}

/// One thing needing attention. `id` is stable across reads (`low:<productKey>`,
/// `job:<jobKey>`, `bal:<invoiceKey>`, `rma:<claimKey>`), so the app can remember a snooze.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentItem {
    pub id: String,
    pub kind: HomeUrgentKind,
    /// The product, ticket and device, customer, or claimed item.
    pub title: String,
    /// The key of the record the row opens: product, job, invoice or claim.
    pub target_key: String,
    /// Present for `job_overdue`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_kind: Option<HomeJobKind>,
    /// Present for `low_stock`: units on hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stock_quantity: Option<i64>,
    /// Present for `low_stock`: the alert level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_level: Option<i64>,
    /// Present for `balance_overdue`: what is still owed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount_cents: Option<i64>,
    /// Whole days past the due or expected day; present for every overdue kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_overdue: Option<i64>,
    /// The customer or supplier the row is about, when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub party_name: Option<String>,
}

/// How many things of each kind need attention, before the per-kind row limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentTotals {
    pub low_stock: u64,
    pub jobs_overdue: u64,
    pub balances_overdue: u64,
    pub supplier_returns_overdue: u64,
}

/// `GET /reports/home/urgent` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentResponse {
    pub server_time: DateTime<Utc>,
    /// Most urgent first: overdue jobs, overdue balances, supplier returns, then low stock.
    pub items: Vec<HomeUrgentItem>,
    pub totals: HomeUrgentTotals,
    /// At most this many rows of each kind are listed.
    pub rows_per_kind: u64,
}
