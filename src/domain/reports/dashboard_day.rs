//! Response type of `GET /reports/dashboard-day`: today's sales against the week before and the
//! shop's daily goal, for the dashboard's hero and sales card.

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Sales of one shop-local day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DaySales {
    pub date: NaiveDate,
    /// Total of the day's bills that were not voided.
    pub sales_cents: i64,
}

/// `GET /reports/dashboard-day` response. Every field is always sent; the goal fields are null
/// exactly when the shop has no daily goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DashboardDayResponse {
    /// The shop-local day the figures are for.
    pub today: NaiveDate,
    pub today_sales_cents: i64,
    /// The last seven shop days, oldest first and ending with today; a day without bills is 0.
    pub last7_days: Vec<DaySales>,
    pub same_weekday_last_week_sales_cents: i64,
    /// Today's sales less the same weekday last week's (negative when today is behind).
    pub change_vs_last_week_cents: i64,
    /// The owner's daily goal.
    pub goal_cents: Option<i64>,
    /// The mean of the last four same weekdays, rounded up to the next Rs 100; null when those
    /// four days sold nothing.
    pub suggested_goal_cents: Option<i64>,
    /// Today's sales as basis points of the goal (10000 is the goal reached; may exceed it).
    pub progress_basis_points: Option<i64>,
    /// What is still to sell to reach the goal; 0 once it is reached.
    pub remaining_cents: Option<i64>,
}
