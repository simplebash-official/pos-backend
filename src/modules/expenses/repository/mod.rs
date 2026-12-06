//! Dual-engine (Mongo / SQLite) access for the `expenses` and `expense_payments` collections.
//! Rows are inserted, edited in place under a version check, and deleted softly; every read leaves
//! a deleted row out.

mod expense_changes;
mod expenses_repository;

pub(crate) use expense_changes::save_expense;
pub(crate) use expense_changes::save_payment;
pub(crate) use expenses_repository::find_expense_by_key;
pub(crate) use expenses_repository::find_payment_by_key;
pub(crate) use expenses_repository::insert_expense;
pub(crate) use expenses_repository::insert_payment;
pub(crate) use expenses_repository::list_all_payments;
pub(crate) use expenses_repository::list_expenses;
pub(crate) use expenses_repository::list_payments_for;
