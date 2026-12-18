//! Customer advances: money a customer pays before a bill exists (a deposit when a repair or
//! print job is left, part-payments while it is done). An advance is a liability, not a sale: it
//! reaches the drawer when received and revenue only when a bill takes it. This module owns the
//! two append-only ledgers (`advances` and `advance_settlements`); applying an advance to a bill
//! is a `payments` row owned by billing.

pub mod model;
mod repository;
pub mod routes;
pub(crate) mod service;
