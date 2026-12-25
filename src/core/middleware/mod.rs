//! Axum extractors that gate routes behind authentication/authorization.
//! See `auth::CurrentUser` (any authenticated user, and its
//! `require_permission` for gating by a specific permission) and
//! `auth::AdminUser` (must additionally carry `role: Role::Admin`).

pub mod auth;
pub mod finish_writes;
pub mod idempotency;
pub mod platform_jwt;
pub mod sync_headers;
pub mod tenant;
pub mod timing;
