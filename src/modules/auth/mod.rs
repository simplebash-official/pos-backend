//! Login, "who am I", and login-session history — token issuance only.
//! `auth` owns the `login_sessions` collection (its own audit log, see
//! `model.rs`/`repository.rs`) but never touches the `users` collection
//! directly: account data is reached exclusively through
//! `users::service::verify_credentials`/`get_user` (`pub` on that module's
//! `service`), the same "reach another module through its `service`, never
//! its `repository`" rule `supplier_products`/`purchases` already follow for
//! `suppliers`/`inventory`. `repository` is private; other modules go through
//! `service` (`presence` resolves the signed-in person with `service::me`).

pub(crate) mod model;
mod repository;
pub mod routes;
pub(crate) mod service;
