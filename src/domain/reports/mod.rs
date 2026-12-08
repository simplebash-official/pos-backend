//! Pure business types for the reports and analytics feature — no I/O, no
//! Mongo/Axum types beyond serde/utoipa derives. Handlers wrap these in
//! `core::response::ApiResponse<T>` before returning.

mod analytics;
mod daily_and_profit;
mod dashboard;
mod dashboard_day;
mod engine_feed;
mod home;
mod home_attention;
mod home_jobs;
mod home_today;
mod receivables;
mod refunds_discounts;

pub use analytics::AnalyticsKpiDeltas;
pub use analytics::AnalyticsKpis;
pub use analytics::AnalyticsPaymentMethodsResponse;
pub use analytics::AnalyticsRangeQuery;
pub use analytics::AnalyticsSummaryResponse;
pub use analytics::CashierPerformanceEntry;
pub use analytics::CashierPerformanceResponse;
pub use analytics::CategorySalesRow;
pub use analytics::Granularity;
pub use analytics::PatternBucket;
pub use analytics::PatternCell;
pub use analytics::PaymentMethodBreakdown;
pub use analytics::ReportDateRangeQuery;
pub use analytics::SalesByCategoryQuery;
pub use analytics::SalesByCategoryResponse;
pub use analytics::SalesPatternsResponse;
pub use analytics::TimeSeriesPoint;
pub use analytics::TimeSeriesResponse;
pub use analytics::TopCustomerEntry;
pub use analytics::TopCustomersQuery;
pub use analytics::TopCustomersResponse;
pub use analytics::TopProductEntry;
pub use analytics::TopProductsQuery;
pub use analytics::TopProductsResponse;
pub use daily_and_profit::CategoryValuationEntry;
pub use daily_and_profit::DailySalesQuery;
pub use daily_and_profit::DailySalesReportResponse;
pub use daily_and_profit::DailySalesReportSummary;
pub use daily_and_profit::EmployeeCommissionsQuery;
pub use daily_and_profit::EmployeeCommissionsReportResponse;
pub use daily_and_profit::EmployeePerformanceEntry;
pub use daily_and_profit::InventoryValuationResponse;
pub use daily_and_profit::MonthlyProfitDayEntry;
pub use daily_and_profit::MonthlyProfitQuery;
pub use daily_and_profit::MonthlyProfitReportResponse;
pub use dashboard::DashboardPulse;
pub use dashboard::PulseActivity;
pub use dashboard::PulseFastMover;
pub use dashboard::PulseLowStock;
pub use dashboard::PulseQuotation;
pub use dashboard::PulseQuotationItem;
pub use dashboard::PulseReadyRepair;
pub use dashboard::PulseStage;
pub use dashboard::PulseTechnician;
pub use dashboard::ReminderEntry;
pub use dashboard::ReminderKind;
pub use dashboard::RemindersQuery;
pub use dashboard::RemindersResponse;
pub use dashboard::ReportsDashboardResponse;
pub use dashboard_day::DashboardDayResponse;
pub use dashboard_day::DaySales;
pub use engine_feed::CustomersFeedData;
pub use engine_feed::EngineFeedQuery;
pub use engine_feed::EngineFeedResponse;
pub use engine_feed::EngineInvalidateResponse;
pub use engine_feed::EngineMetadata;
pub use engine_feed::OverviewFeedData;
pub use engine_feed::ProfitFeedData;
pub use engine_feed::SalesFeedData;
pub use engine_feed::StaffFeedData;
pub use home::{
    HomeDrawers, HomeGranularity, HomeOpenShift, HomeOverviewQuery, HomeOverviewResponse,
    HomeSeriesPoint,
};
pub use home_attention::{
    HomeClaim, HomeSupplierClaim, HomeUrgentItem, HomeUrgentKind, HomeUrgentQuery,
    HomeUrgentResponse, HomeUrgentScope, HomeUrgentTotals, HomeWarrantyResponse,
};
pub use home_jobs::{
    HomeJobKind, HomeOpenJob, HomePipelineResponse, HomeStageBoard, HomeStageCount, HomeTechnician,
    HomeTechniciansResponse,
};
pub use home_today::{
    HomeActivityEvent, HomeActivityKind, HomeActivityResponse, HomeMover, HomeMoversResponse,
};
pub use receivables::AgingBucket;
pub use receivables::AgingDebtor;
pub use receivables::OutstandingInvoiceEntry;
pub use receivables::OutstandingReceivablesQuery;
pub use receivables::OutstandingReceivablesResponse;
pub use receivables::ReceivablesAgingQuery;
pub use receivables::ReceivablesAgingResponse;
pub use refunds_discounts::DiscountAnalyticsResponse;
pub use refunds_discounts::DiscountCashierRow;
pub use refunds_discounts::DiscountProductRow;
pub use refunds_discounts::DiscountTypeRow;
pub use refunds_discounts::RefundAnalyticsResponse;
pub use refunds_discounts::RefundMethodRow;
pub use refunds_discounts::RefundProductRow;
pub use refunds_discounts::RefundReasonRow;
