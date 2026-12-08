//! `GET /reports/dashboard-day`: today's sales, the week behind it and the shop's daily goal.
//!
//! Sales are the bills made on a shop-local day that were not voided. The goal is the owner's
//! own (shop profile); the suggestion is computed from the last four same weekdays.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate, Utc};

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{shop_day, shop_midnight};
use crate::domain::reports::{DashboardDayResponse, DaySales};
use crate::modules::reports::repository;
use crate::modules::settings;

/// The suggestion is rounded up to a whole Rs 100.
const SUGGESTION_STEP_CENTS: i64 = 10_000;

/// Basis points of a reached goal.
const FULL_BASIS_POINTS: i64 = 10_000;

/// How far back the suggestion looks: four weeks.
const HISTORY_DAYS: u64 = 28;

/// Days shown in the sales card's trend line, today included.
const TREND_DAYS: u64 = 7;

pub(crate) async fn get_dashboard_day(db: &Db) -> AppResult<DashboardDayResponse> {
    let today = shop_day(Utc::now());
    let first = days_before(today, HISTORY_DAYS);
    let after_today = today
        .checked_add_days(Days::new(1))
        .ok_or_else(|| AppError::internal("Today has no next day"))?;
    let (sales, profile) = tokio::try_join!(
        repository::sales::sales_by_shop_day(db, shop_midnight(first), shop_midnight(after_today)),
        settings::service::get_shop_profile(db),
    )?;
    build_dashboard_day(today, &sales, profile.daily_sales_goal_cents)
}

/// Assembles the reply from the per-day sales (days without bills absent) and the stored goal.
pub(crate) fn build_dashboard_day(
    today: NaiveDate,
    sales: &BTreeMap<NaiveDate, i64>,
    goal_cents: Option<i64>,
) -> AppResult<DashboardDayResponse> {
    let sales_on = |day: NaiveDate| -> i64 {
        // A day without bills sold nothing: the sum over no bills.
        sales.get(&day).copied().unwrap_or(0)
    };
    let today_sales_cents = sales_on(today);
    let last7_days = (0..TREND_DAYS)
        .rev()
        .map(|back| {
            let date = days_before(today, back);
            DaySales {
                date,
                sales_cents: sales_on(date),
            }
        })
        .collect();
    let same_weekdays = [7, 14, 21, 28].map(|back| sales_on(days_before(today, back)));
    let same_weekday_last_week_sales_cents = same_weekdays[0];

    let progress = match goal_cents {
        Some(goal) if goal <= 0 => {
            return Err(AppError::internal(format!(
                "The stored daily sales goal {goal} is not positive"
            )));
        }
        Some(goal) => Some(goal_progress(today_sales_cents, goal)),
        None => None,
    };

    Ok(DashboardDayResponse {
        today,
        today_sales_cents,
        last7_days,
        same_weekday_last_week_sales_cents,
        change_vs_last_week_cents: today_sales_cents - same_weekday_last_week_sales_cents,
        goal_cents,
        suggested_goal_cents: suggest_goal(same_weekdays),
        progress_basis_points: progress.map(|p| p.basis_points),
        remaining_cents: progress.map(|p| p.remaining_cents),
    })
}

/// The mean of the last four same-weekday totals, rounded up to the next Rs 100; `None` when
/// those days sold nothing, since a goal of zero means nothing.
#[must_use]
pub(crate) fn suggest_goal(same_weekday_totals: [i64; 4]) -> Option<i64> {
    let sum: i64 = same_weekday_totals.iter().sum();
    if sum <= 0 {
        return None;
    }
    let steps = (sum + 4 * SUGGESTION_STEP_CENTS - 1) / (4 * SUGGESTION_STEP_CENTS);
    Some(steps * SUGGESTION_STEP_CENTS)
}

/// How far today's sales are towards a positive goal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GoalProgress {
    /// Sales as basis points of the goal, rounded down; above 10000 once passed.
    pub basis_points: i64,
    /// Still to sell; never below zero.
    pub remaining_cents: i64,
}

#[must_use]
pub(crate) fn goal_progress(sales_cents: i64, goal_cents: i64) -> GoalProgress {
    GoalProgress {
        basis_points: sales_cents * FULL_BASIS_POINTS / goal_cents,
        remaining_cents: (goal_cents - sales_cents).max(0),
    }
}

fn days_before(day: NaiveDate, days: u64) -> NaiveDate {
    day.checked_sub_days(Days::new(days))
        .expect("a shop day is far from the calendar's start")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> NaiveDate {
        NaiveDate::parse_from_str(text, "%Y-%m-%d").expect("test dates are valid")
    }

    #[test]
    fn the_suggestion_is_the_four_week_mean_rounded_up_to_rs_100() {
        assert_eq!(suggest_goal([0, 0, 0, 0]), None);
        // Mean 1,000,000 is already a whole Rs 100.
        assert_eq!(
            suggest_goal([1_000_000, 1_000_000, 1_000_000, 1_000_000]),
            Some(1_000_000)
        );
        // Mean 250,000.25 rounds up to 260,000.
        assert_eq!(suggest_goal([1_000_001, 0, 0, 0]), Some(260_000));
        // One cent of history is still a goal of Rs 100.
        assert_eq!(suggest_goal([1, 0, 0, 0]), Some(10_000));
    }

    #[test]
    fn progress_handles_no_sales_the_goal_and_beyond() {
        assert_eq!(
            goal_progress(0, 500_000),
            GoalProgress {
                basis_points: 0,
                remaining_cents: 500_000
            }
        );
        assert_eq!(
            goal_progress(400_000, 500_000),
            GoalProgress {
                basis_points: 8_000,
                remaining_cents: 100_000
            }
        );
        assert_eq!(
            goal_progress(500_000, 500_000),
            GoalProgress {
                basis_points: 10_000,
                remaining_cents: 0
            }
        );
        assert_eq!(
            goal_progress(750_000, 500_000),
            GoalProgress {
                basis_points: 15_000,
                remaining_cents: 0
            }
        );
    }

    #[test]
    fn the_reply_fills_quiet_days_and_compares_the_same_weekday() {
        let today = day("2026-12-08");
        let sales = BTreeMap::from([
            (day("2026-11-10"), 400_000), // four weeks back
            (day("2026-12-01"), 300_000), // same weekday last week
            (day("2026-12-05"), 90_000),
            (day("2026-12-08"), 350_000),
        ]);

        let reply = build_dashboard_day(today, &sales, None).expect("no goal is valid");

        assert_eq!(reply.today, today);
        assert_eq!(reply.today_sales_cents, 350_000);
        let days: Vec<(String, i64)> = reply
            .last7_days
            .iter()
            .map(|d| (d.date.to_string(), d.sales_cents))
            .collect();
        assert_eq!(
            days,
            vec![
                ("2026-12-02".to_string(), 0),
                ("2026-12-03".to_string(), 0),
                ("2026-12-04".to_string(), 0),
                ("2026-12-05".to_string(), 90_000),
                ("2026-12-06".to_string(), 0),
                ("2026-12-07".to_string(), 0),
                ("2026-12-08".to_string(), 350_000),
            ]
        );
        assert_eq!(reply.same_weekday_last_week_sales_cents, 300_000);
        assert_eq!(reply.change_vs_last_week_cents, 50_000);
        // (300,000 + 0 + 0 + 400,000) / 4 = 175,000, rounded up to 180,000.
        assert_eq!(reply.suggested_goal_cents, Some(180_000));
        assert_eq!(reply.goal_cents, None);
        assert_eq!(reply.progress_basis_points, None);
        assert_eq!(reply.remaining_cents, None);
    }

    #[test]
    fn a_goal_fills_progress_and_a_broken_stored_goal_is_an_error() {
        let today = day("2026-12-08");
        let sales = BTreeMap::from([(today, 120_000)]);

        let reply = build_dashboard_day(today, &sales, Some(200_000)).expect("goal is positive");
        assert_eq!(reply.goal_cents, Some(200_000));
        assert_eq!(reply.progress_basis_points, Some(6_000));
        assert_eq!(reply.remaining_cents, Some(80_000));
        assert_eq!(reply.change_vs_last_week_cents, 120_000);

        assert!(build_dashboard_day(today, &sales, Some(0)).is_err());
    }
}
