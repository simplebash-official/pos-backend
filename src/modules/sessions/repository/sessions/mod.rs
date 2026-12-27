//! Register session database operations for SQLite and MongoDB.

mod repository_sessions;

pub use repository_sessions::add_to_session;
pub use repository_sessions::count_active_sessions;
pub use repository_sessions::find_active_session_for_cashier;
pub use repository_sessions::find_active_session_for_shop;
pub use repository_sessions::find_session_by_id_or_key;
pub use repository_sessions::find_session_by_key;
pub use repository_sessions::insert_session;
pub use repository_sessions::list_active_sessions;
pub use repository_sessions::list_sessions;
pub(crate) use repository_sessions::safe_drops_between;

pub(crate) use repository_sessions::session_from_sqlite_row;
pub use repository_sessions::update_session;
