//! Reads one customer's bills, and the payments and returns made on them.

mod customer_records;

pub(super) use customer_records::BillRecord;
pub(super) use customer_records::CustomerRecords;
pub(super) use customer_records::NamedItem;
pub(super) use customer_records::PaymentRow;
pub(super) use customer_records::ReturnRecord;
pub(super) use customer_records::SoldLines;
pub(super) use customer_records::load_records;
pub(super) use customer_records::load_sold_lines;
