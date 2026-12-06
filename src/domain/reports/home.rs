//! Response and query types of the mobile Home screen's `/reports/home/*` endpoints.
//!
//! Every response carries `serverTime` so the app can show when its figures were taken without
//! trusting the phone's clock. Money is integer cents; times are RFC3339 UTC.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::analytics::{AnalyticsKpiDeltas, AnalyticsKpis, PaymentMethodBreakdown};

/// Query of `GET /reports/home/overview`.
#[derive(Debug, Clone, Deserialize, ToSchema, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct HomeOverviewQuery {
    /// `today`, `this_week`, `this_month` or `custom`.
    pub preset: String,
    /// First shop day (`YYYY-MM-DD`), required with `custom`, refused otherwise.
    pub from: Option<String>,
    /// Last shop day (`YYYY-MM-DD`, inclusive), required with `custom`, refused otherwise.
    pub to: Option<String>,
    /// Also return the equal-length window right before the period. Omitted means `false`.
    pub compare_previous: Option<bool>,
}

/// Width of one point of the Home chart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeGranularity {
    /// One point per hour: a period of one day or less.
    Hour,
    /// One point per day.
    Day,
}

/// Money earned inside one chart bucket. Buckets are dense: a quiet hour or day is a zero point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeSeriesPoint {
    /// First instant of the bucket.
    pub bucket_start: DateTime<Utc>,
    /// Sales less refunds recognised in the bucket.
    pub net_sales_cents: i64,
    /// Net sales less cost, by the shop-wide profit rule.
    pub gross_profit_cents: i64,
}

/// One open register shift.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeOpenShift {
    pub key: String,
    pub session_number: String,
    pub terminal_id: String,
    pub cashier_name: String,
    pub opened_at: DateTime<Utc>,
    /// Cash the drawer should hold now.
    pub expected_cash_cents: i64,
}

/// Cash the shop's drawers hold right now. Not tied to the period.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeDrawers {
    /// The running drawer balance of every user (or the shared shop drawer).
    pub total_cents: i64,
    pub open_shifts: Vec<HomeOpenShift>,
}

/// `GET /reports/home/overview` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeOverviewResponse {
    pub server_time: DateTime<Utc>,
    pub period_start: DateTime<Utc>,
    /// Exclusive.
    pub period_end: DateTime<Utc>,
    pub granularity: HomeGranularity,
    pub current: AnalyticsKpis,
    pub series: Vec<HomeSeriesPoint>,
    /// The window before the period, present only with `comparePrevious`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous: Option<AnalyticsKpis>,
    /// Same bucket count as `series`, bucket for bucket.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_series: Option<Vec<HomeSeriesPoint>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deltas: Option<AnalyticsKpiDeltas>,
    pub payment_mix: PaymentMethodBreakdown,
    pub drawers: HomeDrawers,
}
