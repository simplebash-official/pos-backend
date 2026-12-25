//! Heartbeats of browser tabs, and who is online across every shop.

mod presence_service;
#[cfg(test)]
mod tests;

pub use presence_service::ONLINE_WINDOW;
pub(super) use presence_service::forget_tab;
pub(super) use presence_service::record_tab;
pub use presence_service::snapshot;
