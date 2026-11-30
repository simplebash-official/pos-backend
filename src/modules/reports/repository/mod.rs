//! Mongo-only query/persistence layer for the reports module. Performs aggregation
//! pipelines across collections (`invoices`, `products`, `repairs`, `print_jobs`, `credit_notes`).

pub(crate) mod analytics;
pub(crate) mod commissions;
pub(crate) mod employee_earnings;
pub(crate) mod inventory_valuation;
pub(crate) mod profit_activity;
pub(crate) mod receivables;
pub(crate) mod reminders;
pub(crate) mod sales;
