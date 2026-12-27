//! Standalone payment recording — the server-side twin of the frontend's
//! already-designed-but-unwired `paymentsStore.ts` (`recordPayment`/
//! `deriveInvoiceStatus`). This is how a credit invoice gets paid off over
//! time, in one or more installments, independent of `sale::complete_sale`.

mod service_payments;

pub(crate) use service_payments::applied_by_advance;
pub(crate) use service_payments::check_money_method;
pub(crate) use service_payments::hydrate_sync_documents;
pub(crate) use service_payments::invoice_changed;
pub use service_payments::list_payments;
pub(crate) use service_payments::payments_applying_advance;
pub use service_payments::record_payment;
pub(crate) use service_payments::reversal_of;
pub(crate) use service_payments::save_payment;
pub(crate) use service_payments::till_to_reverse;
pub(crate) use service_payments::totals_by_method_since;
