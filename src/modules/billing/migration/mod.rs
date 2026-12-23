//! The one-time move that marks every repair job and print job already billed by an invoice with
//! that invoice: SQLite at startup (`migrate_sqlite`), MongoDB with `cargo run --bin
//! migrate_ticket_billing`, old backups through the same pure rule (`plan`). Also the one-time copy
//! of a customer onto credit notes saved without one (`migrate_credit_note_customers_*`), and the
//! job cost history move (`migrate_job_cost_history_*`, `cargo run --bin
//! migrate_job_cost_history`): hand-back times for delivered jobs and costs for billed job lines.
//! And the return balance repair (`repair_return_balances_*`, `cargo run --bin
//! repair_return_balances`): what customers owe where a return was never taken off.

mod credit_note_customers_migration;
mod job_cost_history;
mod job_cost_history_migration;
mod return_balance_repair;
mod ticket_billing;
mod ticket_billing_migration;

pub use credit_note_customers_migration::CreditNoteCustomerReport;
pub use credit_note_customers_migration::migrate_credit_note_customers_mongo;
pub use credit_note_customers_migration::migrate_credit_note_customers_sqlite;
pub use job_cost_history::CostedLine;
pub use job_cost_history::missing_line_costs;
pub use job_cost_history_migration::JobCostHistoryReport;
pub use job_cost_history_migration::migrate_job_cost_history_mongo;
pub use job_cost_history_migration::migrate_job_cost_history_sqlite;
pub use return_balance_repair::CustomerCorrection;
pub use return_balance_repair::ReturnBalanceReport;
pub use return_balance_repair::repair_return_balances_mongo;
pub use return_balance_repair::repair_return_balances_sqlite;
pub use ticket_billing::BilledTicket;
pub use ticket_billing::InvoiceFacts;
pub use ticket_billing::InvoiceLine;
pub use ticket_billing::Stamp;
pub use ticket_billing::TicketKind;
pub use ticket_billing::plan;
pub use ticket_billing_migration::Report;
pub use ticket_billing_migration::migrate_mongo;
pub use ticket_billing_migration::migrate_sqlite;
