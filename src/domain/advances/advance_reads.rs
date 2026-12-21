//! What the advance read endpoints send: the filtered list, one advance with its history, and
//! the held-money summary.

use super::domain_advances::{Advance, AdvanceSettlement, AdvanceStatus};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Query of `GET /api/advances`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AdvanceListQuery {
    /// Only this customer's advances.
    pub customer_key: Option<String>,
    /// Only the advances taken for this job.
    pub job_key: Option<String>,
    /// Only advances in this state (`held`, `partly_used`, `used`, `refunded`, `forfeited`,
    /// `reversed`, `over_applied`).
    pub status: Option<AdvanceStatus>,
    /// Only advances received on or after this day (`YYYY-MM-DD`, shop time).
    pub from: Option<String>,
    /// Only advances received on or before this day (`YYYY-MM-DD`, shop time).
    pub to: Option<String>,
    /// Keeps advances whose number, customer name, job ticket or reference contains this text.
    pub q: Option<String>,
    /// Page number, starting at 1.
    pub page: Option<u64>,
    /// Advances per page.
    pub limit: Option<u64>,
}

/// Response of `GET /api/advances`: one page, newest first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceListResponse {
    /// The advances on this page.
    pub advances: Vec<Advance>,
    /// How many advances match.
    pub total: u64,
    /// This page's number.
    pub page: u64,
    /// The page size used.
    pub limit: u64,
    /// How many pages there are.
    pub total_pages: u64,
}

/// One advance with everything that happened to it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceDetail {
    /// The advance with its amounts.
    pub advance: Advance,
    /// Its refunds, forfeits and reversal, oldest first.
    pub settlements: Vec<AdvanceSettlement>,
    /// The bills it was applied to, oldest first.
    pub applications: Vec<AdvanceApplication>,
}

/// One bill an advance was applied to.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceApplication {
    /// The invoice's key.
    pub invoice_key: String,
    /// What was taken from the advance, in cents.
    pub amount_cents: i64,
    /// When the bill was paid.
    pub recorded_at: DateTime<Utc>,
}

/// Money held for one customer.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeldAdvanceCustomer {
    /// The customer's key.
    pub customer_key: String,
    /// The customer's name.
    pub customer_name: String,
    /// What is still held for them, in cents.
    pub held_cents: i64,
    /// How many of their advances still hold something.
    pub advance_count: u64,
    /// When the oldest held advance was received.
    pub oldest_received_at: DateTime<Utc>,
}

/// Held money of a certain age.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceAgeingBucket {
    /// Days the money has been held, from (inclusive).
    pub from_days: i64,
    /// Days the money has been held, to (inclusive); absent for the open-ended last bucket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_days: Option<i64>,
    /// Held in this bucket, in cents.
    pub held_cents: i64,
    /// How many advances.
    pub advance_count: u64,
}

/// Response of `GET /api/advances/held-summary`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HeldAdvanceSummary {
    /// Everything the shop holds for customers, in cents.
    pub total_held_cents: i64,
    /// How many advances still hold something.
    pub advance_count: u64,
    /// Held money by customer, the most first.
    pub customers: Vec<HeldAdvanceCustomer>,
    /// Held money by how long it has been held: 0-7, 8-30, 31-90 and 91 or more days.
    pub ageing: Vec<AdvanceAgeingBucket>,
    /// Advances that were applied for more than they held; each needs a person's attention.
    pub over_applied: Vec<Advance>,
}
