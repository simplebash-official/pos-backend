//! Builds the JSON payload handed to document-server's Typst templates (the
//! "A4 Invoice" / "Thermal Receipt" / "Credit Note" templates, addressed by
//! the slugs `a4-invoice` / `thermal-receipt` / `credit-note` — see
//! `clients::document_server`) from a persisted `Invoice`. Rust port of the
//! frontend's `buildPrintPayload.ts` — same field contract, called by
//! `modules::documents::service::get_or_render` via `modules::billing::routes`'s
//! document-fetch handlers; this module only builds the data, `documents::service`
//! renders it. `warranty_print` adds the warranty notes under invoice lines and builds the
//! "Warranty Card" payload.

mod advance_receipt_print;
#[cfg(test)]
mod job_receipt_drift_tests;
mod job_receipt_print;
mod outstanding_print;
mod payments_print;
#[cfg(test)]
mod schema_drift_tests;
mod service_print_payload;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod warranty_drift_tests;
mod warranty_print;

pub(crate) use advance_receipt_print::build_advance_receipt_data;
pub(crate) use job_receipt_print::build_job_receipt_data;
pub(crate) use outstanding_print::add_outstanding_bills;
pub(crate) use payments_print::add_payments;
pub(crate) use service_print_payload::build_a4_invoice_data;
pub(crate) use service_print_payload::build_credit_note_data;
pub(crate) use service_print_payload::build_quotation_data;
pub(crate) use service_print_payload::build_thermal_receipt_data;
pub(crate) use service_print_payload::build_z_report_data;
pub(crate) use warranty_print::add_line_warranties;
pub(crate) use warranty_print::build_warranty_card_data;
