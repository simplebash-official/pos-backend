//! Response types of the Home screen's attention cards: `/reports/home/warranty` and
//! `/reports/home/urgent`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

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

/// Which urgent items `GET /reports/home/urgent` returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeUrgentScope {
    /// Overdue jobs, overdue balances, overdue supplier returns, and low stock.
    Urgent,
    /// All POS Web Urgent Action Center items.
    All,
}

/// Query of `GET /reports/home/urgent`.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentQuery {
    /// `urgent` or `all` (required).
    pub scope: HomeUrgentScope,
}

/// What needs the owner's attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeUrgentKind {
    /// A stocked product at or below its alert level.
    LowStock,
    /// A repair or print job still being worked on past its promised day.
    JobOverdue,
    /// A credit sale past its due date.
    BalanceOverdue,
    /// A claim at a supplier past the day it was expected back.
    SupplierReturnOverdue,
    /// A finished repair or print job waiting at the shop for customer pickup; `jobKind` says
    /// which. The name keeps "repair" because the phone app refuses a kind it does not know.
    UncollectedRepair,
    /// An open warranty claim waiting longer than a week.
    ClaimSlow,
    /// A repair or print job still being worked on, promised within the due-soon window.
    JobDueSoon,
    /// A credit sale due within the due-soon window.
    BalanceDueSoon,
    /// An active quotation awaiting stock replenishment or ready to fill.
    QuotationStock,
    /// Warranties expiring this week (one summary row when count > 0).
    WarrantiesEnding,
}

/// One thing needing attention. `id` is stable across reads (`low:<productKey>`,
/// `job:<jobKey>`, `bal:<invoiceKey>`, `rma:<claimKey>`, `ready:<jobKey>`,
/// `claim:<claimKey>`, `job_due:<jobKey>`, `bal_due:<invoiceKey>`, `quot:<quotationKey>`,
/// `wty_ending:<untilDay>`), so the app can remember a snooze.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentItem {
    pub id: String,
    pub kind: HomeUrgentKind,
    /// The product, ticket and device, invoice, quotation, or claimed item.
    pub title: String,
    /// The key of the record the row opens: product, job, invoice, claim, quotation, or end date.
    pub target_key: String,
    /// Present for `job_overdue`, `job_due_soon`, and `uncollected_repair`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_kind: Option<HomeJobKind>,
    /// Present for `low_stock`: units on hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stock_quantity: Option<i64>,
    /// Present for `low_stock`: the alert level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alert_level: Option<i64>,
    /// Present for `balance_overdue`, `balance_due_soon`, `uncollected_repair`, and
    /// `quotation_stock`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub amount_cents: Option<i64>,
    /// Whole days past the due or expected day; present for every overdue kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_overdue: Option<i64>,
    /// Whole days until the due or promised day (`0` = today); present for due-soon kinds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_until_due: Option<i64>,
    /// Whole days waiting; present for `uncollected_repair` and `claim_slow`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_waiting: Option<i64>,
    /// Present for `quotation_stock`: `true` when all quoted items now have sufficient stock.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ready_to_fill: Option<bool>,
    /// Present for `warranties_ending`: how many warranties expire this week.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ending_soon_count: Option<u64>,
    /// Present for `warranties_ending`: last end date (`YYYY-MM-DD`) included in the week.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ending_soon_until: Option<String>,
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
    /// Finished repairs and print jobs waiting for pickup.
    pub uncollected_repairs: u64,
    pub claims_slow: u64,
    pub jobs_due_soon: u64,
    pub balances_due_soon: u64,
    pub quotations_stock: u64,
    pub warranties_ending: u64,
}

/// `GET /reports/home/urgent` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeUrgentResponse {
    pub server_time: DateTime<Utc>,
    /// Most urgent first: overdue items, slow claims, uncollected jobs, low stock, quotations,
    /// due-soon items, then expiring warranties.
    pub items: Vec<HomeUrgentItem>,
    pub totals: HomeUrgentTotals,
    /// At most this many rows of each kind are listed.
    pub rows_per_kind: u64,
}
