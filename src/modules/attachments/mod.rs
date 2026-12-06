//! Receipt photos attached to a cash movement, income or warranty claim. The image is stored with the row
//! as base64 text so it travels through sync like any other record.

pub mod migration;
pub mod model;
mod repository;
pub mod routes;
pub mod service;
