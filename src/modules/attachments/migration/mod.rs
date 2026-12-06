//! The one-time removal of receipt photos saved on an expense (that kind of photo no longer
//! exists): `migrate_sqlite` at startup, `migrate_mongo` from the `migrate_expense_photos` tool
//! in `src/bin`, and `modules::backup` for old backups.

mod expense_photos_migration;

pub use expense_photos_migration::REMOVED_KIND;
pub use expense_photos_migration::Report;
pub use expense_photos_migration::migrate_mongo;
pub use expense_photos_migration::migrate_sqlite;
