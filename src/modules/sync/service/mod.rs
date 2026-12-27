//! The form in which records travel between a device and the cloud.

mod sync_service;

pub(crate) use sync_service::hydrate;
pub(crate) use sync_service::record_hard_deletes;
