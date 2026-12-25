//! The heartbeat of signed-in browser tabs, and the operator console's snapshot of who is online.

mod internal_presence;
mod presence_routes;

pub use internal_presence::internal_router;
pub use presence_routes::HeartbeatRequest;
pub use presence_routes::router;
