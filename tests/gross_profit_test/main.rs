//! What a shop earned over what it sold: the one cost rule behind every profit figure, and the
//! guards that keep the figures honest (a bill with a return cannot be voided, and the staff
//! commission report takes its filter as a value, never as SQL). Runs through the real router on
//! SQLite, and the rule also on a throwaway MongoDB database.

#[path = "../common/mod.rs"]
mod common;

mod delivery;
mod guards;
mod rule;
mod shop;
