//! HTTP layer of the combined Jobs list. Reads need only a valid token, like the repair and print
//! job lists; writes stay on each kind's own routes and permissions.

mod jobs_routes;

pub use jobs_routes::router;
