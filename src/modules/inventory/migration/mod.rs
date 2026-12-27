//! The one-time move of serial numbers saved as `returned_resalable`, a status that no till, picker
//! or claim accepted although the unit was back in its batch. Run on SQLite at startup
//! (`migrate_sqlite`), on MongoDB by `src/bin/migrate_serial_status.rs`, and on old backups by
//! `modules::backup`.

mod serial_status_migration;

pub use serial_status_migration::LEGACY_STATUS;
pub use serial_status_migration::Report;
pub use serial_status_migration::StockGap;
pub use serial_status_migration::migrate_mongo;
pub use serial_status_migration::migrate_sqlite;
