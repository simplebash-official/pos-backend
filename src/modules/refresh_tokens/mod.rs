//! Refresh tokens for the mobile app: the long-lived half of a mobile sign-in.
//!
//! `auth` issues the short access token and hands the refresh token out; this module owns what
//! happens to the refresh token afterwards (rotation with reuse detection, logout, revocation and
//! the daily purge). It has no routes of its own: the three mobile routes live in `auth`, and
//! `users` calls in to end every sign-in of an account whose credentials or role changed.
//! `model` and `repository` are private to the module tree, `service` is the only way in.

pub(crate) mod model;
mod repository;
pub(crate) mod service;
