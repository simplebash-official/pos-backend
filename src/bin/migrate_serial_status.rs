//! Runs the one-time MongoDB move of serial numbers saved as `returned_resalable` (back in their
//! batch, but refused by every till) on the configured database, for every shop in it: back to
//! `in_stock`, or to `sold` when the return was voided. Idempotent. Also lists the batches whose
//! units and serial numbers disagree, which a person has to count and correct.
//!
//!   cargo run --bin migrate_serial_status -- --dry-run   # read only: counts and lists
//!   cargo run --bin migrate_serial_status                # apply
//!
//! Run just before deploying the backend that no longer knows the status (the running one
//! understands both others), and once more after it for returns made in between.

use simplebash_pos_backend::clients;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::modules::inventory::migration::{LEGACY_STATUS, migrate_mongo};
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
        "{} serial number status migration on database '{}'",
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
        .expect("serial number status migration failed");
    println!(
        "  {LEGACY_STATUS} serial numbers back in stock: {}",
        report.in_stock
    );
    println!(
        "  {LEGACY_STATUS} serial numbers sold again (return voided): {}",
        report.sold
    );
    println!(
        "  batches whose units and serial numbers disagree: {}",
        report.gaps.len()
    );
    for gap in &report.gaps {
        println!(
            "    shop {} product {} batch {}: {} units, {} serial numbers",
            gap.shop, gap.product_key, gap.batch_key, gap.units, gap.serials
        );
    }
    if dry_run {
        println!("\nNothing was changed. Run without --dry-run to apply.");
    }
}
