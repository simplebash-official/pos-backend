//! Business rules of the notification engine: raising a notification (deduplicated, inside the
//! producer's transaction), who may see and address what, the per-user read state and retention.

mod audience;
mod notifications_service;
mod push_service;

pub use notifications_service::NOTIFICATION_RETENTION_DAYS;
pub use notifications_service::create_from_app;
pub use notifications_service::create_from_service;
pub use notifications_service::list;
pub use notifications_service::mark_all_read;
pub use notifications_service::mark_read;
pub(crate) use notifications_service::publish;
pub use notifications_service::purge_expired;
pub use notifications_service::summary;
pub use push_service::get_settings;
pub use push_service::perform_action;
pub use push_service::register_device;
pub use push_service::unregister_device;
pub use push_service::update_settings;
