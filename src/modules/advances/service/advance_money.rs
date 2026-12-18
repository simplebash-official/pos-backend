//! What advances moved through each account over a period, for the finance reports and the
//! account balances.
//!
//! An advance is money in on the day it is received and money out when it is paid back or
//! reversed; keeping it is no money movement (it only becomes income). Applying an advance to a
//! bill moves no money either, because the money was counted when it came in.

use chrono::{DateTime, NaiveDate, Utc};

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_midnight;
use crate::domain::advances::{AdvanceMethod, SettlementKind};
use crate::modules::advances::repository;

/// Money taken and paid back for advances by one payment method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AdvanceFlow {
    /// How the money moved.
    pub method: AdvanceMethod,
    /// Advances received.
    pub received_cents: i64,
    /// Advances refunded or reversed.
    pub paid_back_cents: i64,
}

/// The shop-day `YYYY-MM-DD` as the instant it begins.
pub(crate) fn day_start(day: &str) -> AppResult<DateTime<Utc>> {
    NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map(shop_midnight)
        .map_err(|_| AppError::internal(format!("`{day}` is not a day")))
}

fn within(at: DateTime<Utc>, start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> bool {
    at >= start && end.is_none_or(|end| at < end)
}

/// Advances received and paid back from `start` up to, not including, `end` (no end = to now),
/// one entry per method that moved.
// shortcut: reads every advance and settlement and filters in memory, like the held summary.
pub(crate) async fn flows_between(
    db: &Db,
    start: DateTime<Utc>,
    end: Option<DateTime<Utc>>,
) -> AppResult<Vec<AdvanceFlow>> {
    let mut flows: Vec<AdvanceFlow> = Vec::new();
    let mut add = |method: AdvanceMethod, received: i64, paid_back: i64| {
        if let Some(flow) = flows.iter_mut().find(|f| f.method == method) {
            flow.received_cents += received;
            flow.paid_back_cents += paid_back;
        } else {
            flows.push(AdvanceFlow {
                method,
                received_cents: received,
                paid_back_cents: paid_back,
            });
        }
    };
    for advance in repository::list_advances(db).await? {
        if within(advance.received_at.to_chrono(), start, end) {
            add(advance.payment_method, advance.amount_cents, 0);
        }
    }
    for settlement in repository::list_settlements(db).await? {
        if settlement.kind == SettlementKind::Forfeited
            || !within(settlement.recorded_at.to_chrono(), start, end)
        {
            continue;
        }
        let method = settlement.payment_method.ok_or_else(|| {
            AppError::internal(format!(
                "Settlement {} paid money back but has no payment method",
                settlement.key
            ))
        })?;
        add(method, 0, settlement.amount_cents);
    }
    Ok(flows)
}

/// What the shop kept (forfeited advances) from `start` up to, not including, `end`.
pub(crate) async fn forfeited_between(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<i64> {
    Ok(repository::list_settlements(db)
        .await?
        .iter()
        .filter(|s| {
            s.kind == SettlementKind::Forfeited
                && within(s.recorded_at.to_chrono(), start, Some(end))
        })
        .map(|s| s.amount_cents)
        .sum())
}
