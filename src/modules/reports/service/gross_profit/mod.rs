//! The one rule for what a shop earned over what it sold, behind every profit figure.
//!
//! `gross profit = bills − refunds − cost`, over shop-time windows. Cost is counted with the
//! sale: what each bill line cost, plus exchange goods, less goods returned to the shelf (when
//! they went back), plus delivered jobs that no bill charges for. Voided bills and voided
//! returns count nowhere. Stock written off or given as a warranty replacement carries no sale or
//! job and is not counted.

mod service_gross_profit;
#[cfg(test)]
mod tests;

pub(crate) use service_gross_profit::Customer;
pub(crate) use service_gross_profit::EventKind;
pub(crate) use service_gross_profit::ProfitEvent;
pub(crate) use service_gross_profit::ProfitTotals;
pub(crate) use service_gross_profit::Stream;
pub(crate) use service_gross_profit::events_between;
pub(crate) use service_gross_profit::totals;
