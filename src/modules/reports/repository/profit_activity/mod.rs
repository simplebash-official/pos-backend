//! The stored rows profit is worked out from: bills, returns and jobs handed back without a bill.

mod repository_profit_activity;

pub(crate) use repository_profit_activity::BillRow;
pub(crate) use repository_profit_activity::ReturnRow;
pub(crate) use repository_profit_activity::UnbilledJobKind;
pub(crate) use repository_profit_activity::UnbilledJobRow;
pub(crate) use repository_profit_activity::list_bills;
pub(crate) use repository_profit_activity::list_returns;
pub(crate) use repository_profit_activity::list_unbilled_jobs;
