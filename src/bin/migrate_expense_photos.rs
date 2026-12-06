//! Runs the one-time MongoDB deletion of the receipt photos saved on an expense (that kind of
//! photo no longer exists), on the configured database, for every shop in it. Idempotent.
//!
//!   cargo run --bin migrate_expense_photos -- --dry-run   # read only: counts
//!   cargo run --bin migrate_expense_photos                # apply
//!
//! Run when deploying the backend that stops accepting the `expense` photo kind: a photo that
//! still holds it cannot be read.

use simplebash_pos_backend::clients;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::modules::attachments::migration::migrate_mongo;
use simplebash_pos_backend::modules::inventory::service::stock_batch_migration::Mode;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt::init();

    let dry_run = std::env::args().any(|arg| arg == "--dry-run");
    let mode = if dry_run { Mode::DryRun } else { Mode::Apply };
    let config = Config::from_env().expect("invalid configuration");
    let (mongo_uri, mongo_name) = config
        .mongo_settings()
        .expect("this tool needs DATABASE_TYPE=mongodb");
    println!(
        "{} expense photo removal on database '{}'",
        if dry_run {
            "DRY RUN (nothing is written):"
        } else {
            "APPLYING"
        },
        mongo_name
    );
    let db = clients::mongo::connect(mongo_uri, mongo_name)
        .await
        .expect("failed to connect to MongoDB");

    let report = migrate_mongo(&db, mode)
        .await
        .expect("expense photo removal failed");
    println!("  photos saved on an expense: {}", report.photos);
    if dry_run {
        println!("\nNothing was changed. Run without --dry-run to apply.");
    }
}
