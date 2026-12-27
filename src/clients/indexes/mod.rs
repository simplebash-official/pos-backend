//! Index bootstrap, run once at startup.
//!
//! Two of these are correctness-critical, not just performance:
//!
//!   * `(updated_at, key)` is what `modules::sync::cloud_capture` reads by when it
//!     catches up on writes it missed. Without it that is a scan of every synced collection.
//!   * The unique `(key, user_id)` on `idempotency_keys` is what makes the
//!     duplicate-insert branch in `core::middleware::idempotency` reachable
//!     at all. Without it `insert_one` always succeeds, both racing requests
//!     execute, and the replay guard silently does nothing.
//!
//! Creating an index that already exists with the same spec is a no-op, so
//! this is safe to run on every boot.
//!
//! The set of indexes is built as plain data (`index_specs`) so it can be unit
//! tested. With `multi_tenant` every index leads with `tenant_id` (unique ones
//! become unique *per tenant*) and gets a `t_`-prefixed name so it cannot clash
//! with a same-named single-tenant index. The idempotency TTL index is the one
//! exception: a TTL index must be single-field.

mod clients_indexes;
mod index_specs;
#[cfg(test)]
mod tests;

pub use clients_indexes::IndexSpec;
pub use clients_indexes::ensure_indexes;
pub use index_specs::index_specs;
