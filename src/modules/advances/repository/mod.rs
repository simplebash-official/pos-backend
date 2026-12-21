//! Dual-engine (Mongo / SQLite) access for the `advances` and `advance_settlements` ledgers.
//! Both are append-only: rows are inserted and read, never edited or deleted.

mod advances_repository;
mod settlements_repository;

pub(crate) use advances_repository::find_advance_by_key;
pub(crate) use advances_repository::insert_advance;
pub(crate) use advances_repository::list_advances;
pub(crate) use advances_repository::list_advances_for_customer;
pub(crate) use advances_repository::list_advances_for_job;
pub(crate) use advances_repository::list_advances_for_session;
pub(crate) use settlements_repository::find_settlement_by_key;
pub(crate) use settlements_repository::insert_settlement;
pub(crate) use settlements_repository::list_settlements;
pub(crate) use settlements_repository::list_settlements_for_advances;
pub(crate) use settlements_repository::list_settlements_for_session;
