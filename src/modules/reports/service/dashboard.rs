use super::dates;
use super::gross_profit;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::reports::{ReportDateRangeQuery, ReportsDashboardResponse};
use crate::modules::reports::repository;

/// Computes unified executive KPI metrics across sales, revenue streams, commissions,
/// profit calculations, and credit receivables.
pub(crate) async fn get_dashboard_overview(
    db: &Db,
    query: ReportDateRangeQuery,
) -> AppResult<ReportsDashboardResponse> {
    let (start, end) = dates::parse_date_range_tz(
        query.preset.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
    )?;

    let sales = repository::sales::aggregate_sales_summary(db, start, end).await?;
    // Only the commission total is needed here — no employee display name/role resolution, so
    // the raw unresolved bucket map from `repository::commissions` is used as-is (see that
    // module's comment for why name/role resolution lives in `service::commissions` instead).
    let commissions =
        repository::commissions::aggregate_employee_commissions(db, start, end, None).await?;
    let total_commissions_cents: i64 = commissions
        .values()
        .map(|employee| employee.earned_commission_cents)
        .sum();
    let sold = gross_profit::totals(&gross_profit::events_between(db, start, end).await?);
    let receivables = repository::receivables::aggregate_outstanding_stats(db).await?;

    let estimated_gross_profit_cents = sold.gross_profit_cents();
    let net_shop_profit_cents = estimated_gross_profit_cents - total_commissions_cents;

    Ok(ReportsDashboardResponse {
        total_revenue_cents: sales.total_sales_cents,
        retail_revenue_cents: sales.retail_revenue_cents,
        repair_revenue_cents: sales.repair_revenue_cents,
        print_revenue_cents: sales.print_revenue_cents,
        charge_revenue_cents: sales.charge_revenue_cents,
        total_invoices_count: sales.total_invoices,
        total_discounts_cents: sales.discount_cents,
        estimated_cogs_cents: sold.cost_cents,
        estimated_gross_profit_cents,
        total_commissions_cents,
        net_shop_profit_cents,
        outstanding_credit_cents: receivables.total_outstanding_cents,
        period_start: start,
        period_end: end,
    })
}
