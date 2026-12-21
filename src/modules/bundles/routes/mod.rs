//! HTTP layer only: extractors, permission checks and OpenAPI docs. Each handler makes one
//! `service::*` call.

mod bundles_routes;

pub use bundles_routes::router;
