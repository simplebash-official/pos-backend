//! `GET /reports/home/overview`: the period-driven cards of the Home screen in one answer.
//!
//! KPIs, deltas and the payment mix come from the shop-wide analytics so Home can never disagree
//! with the Reports screens. The chart is built here from the same profit events the KPI profit
//! is folded from, bucketed by hour (a period of one day or less) or by day.

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::reports::{
    AnalyticsRangeQuery, HomeDrawers, HomeGranularity, HomeOpenShift, HomeOverviewQuery,
    HomeOverviewResponse, HomeSeriesPoint,
};
use crate::modules::reports::service::analytics::{
    get_analytics_payment_methods, get_analytics_summary,
};
use crate::modules::reports::service::gross_profit::{self, ProfitEvent};
use crate::modules::sessions::service as sessions;
use chrono::{DateTime, Duration, Utc};

/// Most days a custom period may span; keeps the chart and the event fold bounded.
const MAX_CUSTOM_DAYS: i64 = 366;

/// Presets Home offers; the rest of the reports presets have no pill on the screen.
const PRESETS: [&str; 4] = ["today", "this_week", "this_month", "custom"];

pub(crate) async fn get_home_overview(
    db: &Db,
    query: HomeOverviewQuery,
) -> AppResult<HomeOverviewResponse> {
    let compare = query.compare_previous.unwrap_or(false);
    let range = validated_range(&query)?;
    let summary = get_analytics_summary(
        db,
        AnalyticsRangeQuery {
            compare_previous: Some(compare),
            ..range.clone()
        },
    )
    .await?;
    let (start, end) = (summary.period_start, summary.period_end);
    if end - start > Duration::days(MAX_CUSTOM_DAYS) {
        return Err(AppError::validation(format!(
            "A period can span at most {MAX_CUSTOM_DAYS} days"
        )));
    }
    let granularity = granularity_of(end - start);
    let previous_start = start - (end - start);

    let (payment_methods, events, previous_events, shifts) = tokio::try_join!(
        get_analytics_payment_methods(db, range),
        gross_profit::events_between(db, start, end),
        async {
            if compare {
                gross_profit::events_between(db, previous_start, start)
                    .await
                    .map(Some)
            } else {
                Ok(None)
            }
        },
        sessions::get_active_sessions_summary(db),
    )?;

    let step = step_of(granularity);
    let open_shifts = shifts
        .active_sessions
        .into_iter()
        .map(|session| {
            let expected_cash_cents = session
                .expected_cash_cents
                .ok_or_else(|| AppError::internal("An open shift has no expected cash figure"))?;
            Ok(HomeOpenShift {
                key: session.key,
                session_number: session.session_number,
                terminal_id: session.terminal_id,
                cashier_name: session.cashier_name_snapshot,
                opened_at: session.opened_at,
                expected_cash_cents,
            })
        })
        .collect::<AppResult<Vec<_>>>()?;
    Ok(HomeOverviewResponse {
        server_time: Utc::now(),
        period_start: start,
        period_end: end,
        granularity,
        current: summary.current,
        series: bucket_series(&events, start, end, step),
        previous: summary.previous,
        previous_series: previous_events
            .map(|events| bucket_series(&events, previous_start, start, step)),
        deltas: summary.deltas,
        payment_mix: payment_methods.breakdown,
        drawers: HomeDrawers {
            total_cents: shifts.drawer_balance_total_cents,
            open_shifts,
        },
    })
}

/// The analytics query for the period, after checking the Home-specific rules.
fn validated_range(query: &HomeOverviewQuery) -> AppResult<AnalyticsRangeQuery> {
    if !PRESETS.contains(&query.preset.as_str()) {
        return Err(AppError::validation(format!(
            "preset must be one of {}",
            PRESETS.join(", ")
        )));
    }
    let custom = query.preset == "custom";
    match (custom, &query.from, &query.to) {
        (true, Some(_), Some(_)) | (false, None, None) => {}
        (true, _, _) => {
            return Err(AppError::validation(
                "A custom period needs both from and to",
            ));
        }
        (false, _, _) => {
            return Err(AppError::validation(
                "from and to are only allowed with custom",
            ));
        }
    }
    Ok(AnalyticsRangeQuery {
        preset: Some(query.preset.clone()),
        from: query.from.clone(),
        to: query.to.clone(),
        granularity: None,
        compare_previous: None,
    })
}

/// A period of one day or less is charted by the hour, anything longer by the day.
fn granularity_of(span: Duration) -> HomeGranularity {
    if span <= Duration::days(1) {
        HomeGranularity::Hour
    } else {
        HomeGranularity::Day
    }
}

fn step_of(granularity: HomeGranularity) -> Duration {
    match granularity {
        HomeGranularity::Hour => Duration::hours(1),
        HomeGranularity::Day => Duration::days(1),
    }
}

/// Adds the events up into dense buckets of `step` starting at `start`; events outside
/// `[start, end)` are ignored. The last bucket is shorter when the span is not a whole number of
/// steps.
fn bucket_series(
    events: &[ProfitEvent],
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    step: Duration,
) -> Vec<HomeSeriesPoint> {
    let step_seconds = step.num_seconds();
    let count = ((end - start).num_seconds() + step_seconds - 1) / step_seconds;
    let mut points: Vec<HomeSeriesPoint> = (0..count)
        .map(|index| HomeSeriesPoint {
            bucket_start: start + Duration::seconds(index * step_seconds),
            net_sales_cents: 0,
            gross_profit_cents: 0,
        })
        .collect();
    for event in events {
        if event.at < start || event.at >= end {
            continue;
        }
        let index = usize::try_from((event.at - start).num_seconds() / step_seconds)
            .expect("an event inside the period is not before its start");
        let point = &mut points[index];
        let net_sales = event.sales_cents - event.refunds_cents;
        point.net_sales_cents += net_sales;
        point.gross_profit_cents += net_sales - event.cost_cents();
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::reports::service::gross_profit::{Customer, EventKind};
    use chrono::TimeZone;

    fn event(at: DateTime<Utc>, sales: i64, refunds: i64) -> ProfitEvent {
        ProfitEvent {
            at,
            kind: EventKind::Bill,
            cashier: None,
            customer: Customer::default(),
            sales_cents: sales,
            refunds_cents: refunds,
            lines: Vec::new(),
        }
    }

    fn query(preset: &str, from: Option<&str>, to: Option<&str>) -> HomeOverviewQuery {
        HomeOverviewQuery {
            preset: preset.to_owned(),
            from: from.map(str::to_owned),
            to: to.map(str::to_owned),
            compare_previous: None,
        }
    }

    /// The shop day of 2026-05-01 starts at 18:30 UTC the day before.
    fn shop_day_start() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 4, 30, 18, 30, 0).unwrap()
    }

    #[test]
    fn one_day_is_hourly_and_longer_is_daily() {
        assert_eq!(granularity_of(Duration::days(1)), HomeGranularity::Hour);
        assert_eq!(granularity_of(Duration::days(2)), HomeGranularity::Day);
    }

    #[test]
    fn buckets_are_dense_and_events_land_in_their_hour() {
        let start = shop_day_start();
        let end = start + Duration::days(1);
        let events = [
            event(start, 1000, 0),
            event(start + Duration::minutes(59), 500, 100),
            event(start + Duration::hours(5), 200, 0),
            event(end, 9999, 0),
        ];
        let points = bucket_series(&events, start, end, Duration::hours(1));
        assert_eq!(points.len(), 24);
        assert_eq!(points[0].net_sales_cents, 1400);
        assert_eq!(points[1].net_sales_cents, 0);
        assert_eq!(points[5].net_sales_cents, 200);
        assert_eq!(points.iter().map(|p| p.net_sales_cents).sum::<i64>(), 1600);
    }

    #[test]
    fn a_refund_event_is_negative_in_its_bucket() {
        let start = shop_day_start();
        let points = bucket_series(
            &[event(start, 0, 700)],
            start,
            start + Duration::days(1),
            Duration::hours(1),
        );
        assert_eq!(points[0].net_sales_cents, -700);
        assert_eq!(points[0].gross_profit_cents, -700);
    }

    #[test]
    fn a_span_that_is_not_whole_steps_gets_a_short_last_bucket() {
        let start = shop_day_start();
        let points = bucket_series(&[], start, start + Duration::hours(25), Duration::days(1));
        assert_eq!(points.len(), 2);
    }

    #[test]
    fn preset_rules() {
        assert!(validated_range(&query("today", None, None)).is_ok());
        assert!(validated_range(&query("custom", Some("2026-05-01"), Some("2026-05-03"))).is_ok());
        assert!(validated_range(&query("yesterday", None, None)).is_err());
        assert!(validated_range(&query("custom", Some("2026-05-01"), None)).is_err());
        assert!(validated_range(&query("custom", None, None)).is_err());
        assert!(validated_range(&query("today", Some("2026-05-01"), None)).is_err());
    }
}
