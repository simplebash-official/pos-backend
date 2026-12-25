//! Who has the POS open right now, for the operator console's "Online now". A browser tab proves
//! it with a heartbeat (`PUT /api/presence`) stored in `web_presence`; a desktop proves it with
//! the sync it already runs, which stamps `sync_device_state.last_seen`. Someone is online when
//! they were heard from within `service::ONLINE_WINDOW`. Multi-tenant cloud only.

pub mod model;
mod repository;
pub mod routes;
pub mod service;
