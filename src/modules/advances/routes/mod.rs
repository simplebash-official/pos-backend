//! HTTP layer only: extractors, permission checks and OpenAPI docs. Each handler makes one
//! `service::*` call.

mod advances_routes;

pub use advances_routes::router;
