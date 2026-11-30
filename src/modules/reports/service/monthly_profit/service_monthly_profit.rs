use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{shop_day, shop_midnight};
use crate::domain::reports::{
    Granularity, MonthlyProfitDayEntry, MonthlyProfitQuery, MonthlyProfitReportResponse,
};
use crate::modules::reports::repository;
use crate::modules::reports::service::gross_profit::{self, EventKind, ProfitTotals};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use std::collections::BTreeMap;

/// What one shop day adds up to.
#[derive(Debug, Default)]
struct Day {
    sold: ProfitTotals,
    commissions_cents: i64,
    invoices: u64,
}

/// Generates monthly profit and financial intelligence metrics: gross profit by the shared rule
/// (`service::gross_profit`), less commissions, for the month and for each shop day that saw a
/// sale, a return, an unbilled job or a commission.
pub(crate) async fn get_monthly_profit_report(
    db: &Db,
    query: MonthlyProfitQuery,
) -> AppResult<MonthlyProfitReportResponse> {
    let today = shop_day(Utc::now());
    let current_year = today.year();
    let current_month = today.month();

    let (year, month, year_month_str) =
        if let Some(m_str) = query.month.filter(|s| !s.trim().is_empty()) {
            let parts: Vec<&str> = m_str.trim().split('-').collect();
            if parts.len() != 2 {
                return Err(AppError::validation(
                    "Invalid month format. Expected YYYY-MM (e.g. 2026-08).",
                ));
            }
            let y: i32 = parts[0]
                .parse()
                .map_err(|_| AppError::validation("Invalid year in month string"))?;
            let m: u32 = parts[1]
                .parse()
                .map_err(|_| AppError::validation("Invalid month in month string"))?;
            if !(1..=12).contains(&m) {
                return Err(AppError::validation("Month must be between 01 and 12"));
            }
            (y, m, format!("{y:04}-{m:02}"))
        } else {
            let y = query.year.unwrap_or(current_year);
            let m = current_month;
            (y, m, format!("{y:04}-{m:02}"))
        };

    let start = shop_midnight(
        NaiveDate::from_ymd_opt(year, month, 1)
            .ok_or_else(|| AppError::validation("Invalid start of month"))?,
    );

    let next_month_date = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1).expect("valid Jan 1")
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1).expect("valid next month")
    };
    let end = shop_midnight(next_month_date);

    let sales = repository::sales::aggregate_sales_summary(db, start, end).await?;
    // Only the commission amounts are needed here — no employee display name/role resolution.
    let commissions =
        repository::analytics::aggregate_commission_series(db, start, end, Granularity::Day)
            .await?;
    let events = gross_profit::events_between(db, start, end).await?;

    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    for event in &events {
        let day = days.entry(shop_day(event.at)).or_default();
        day.sold.add(event);
        day.invoices += u64::from(event.kind == EventKind::Bill);
    }
    for (bucket_ms, cents) in commissions {
        let bucket = DateTime::from_timestamp_millis(bucket_ms)
            .ok_or_else(|| AppError::internal("a commission bucket is not a valid time"))?;
        days.entry(shop_day(bucket)).or_default().commissions_cents += cents;
    }

    let sold = gross_profit::totals(&events);
    let commission_payouts_cents: i64 = days.values().map(|day| day.commissions_cents).sum();
    let gross_profit_cents = sold.gross_profit_cents();

    let daily_breakdown = days
        .into_iter()
        .map(|(date, day)| MonthlyProfitDayEntry {
            date: date.format("%Y-%m-%d").to_string(),
            revenue_cents: day.sold.sales_cents,
            refunds_cents: day.sold.refunds_cents,
            cogs_cents: day.sold.cost_cents,
            gross_profit_cents: day.sold.gross_profit_cents(),
            commissions_cents: day.commissions_cents,
            net_profit_cents: day.sold.gross_profit_cents() - day.commissions_cents,
            invoice_count: day.invoices,
        })
        .collect();

    Ok(MonthlyProfitReportResponse {
        year_month: year_month_str,
        total_revenue_cents: sales.total_sales_cents,
        retail_revenue_cents: sales.retail_revenue_cents,
        repair_revenue_cents: sales.repair_revenue_cents,
        print_revenue_cents: sales.print_revenue_cents,
        charge_revenue_cents: sales.charge_revenue_cents,
        total_discounts_cents: sales.discount_cents,
        cogs_cents: sold.cost_cents,
        gross_profit_cents,
        commission_payouts_cents,
        net_profit_cents: gross_profit_cents - commission_payouts_cents,
        total_refunds_cents: sold.refunds_cents,
        total_invoices_count: sales.total_invoices,
        daily_breakdown,
    })
}
