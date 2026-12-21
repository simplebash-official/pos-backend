//! Stored shapes of the advance ledgers, kept apart from the API types in `domain::advances`.

mod advance_document;
mod advance_settlement_document;

pub use advance_document::AdvanceDocument;
pub use advance_settlement_document::AdvanceSettlementDocument;
