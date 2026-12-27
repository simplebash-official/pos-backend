//! One customer's history (`/customers/{id}/ledger`): bills, payments, returns, items bought and
//! what they owe after each. Read-only; it stores nothing of its own.

mod repository;
pub mod routes;
pub(crate) mod service;
