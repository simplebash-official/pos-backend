//! Document-number sequences reserved by devices that create documents offline.

mod bump_counter;
mod counter_id;
pub(crate) mod model;
mod repository;
pub mod routes;
mod series;
pub mod service;

pub(crate) use bump_counter::bump_counter;
use counter_id::counter_id;
pub(crate) use series::series;
