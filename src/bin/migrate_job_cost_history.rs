//! Runs the one-time MongoDB move behind profit figures on the configured database, for every
//! shop in it: delivered repair and print jobs get their hand-back time (their last change), and
//! billed job lines saved without a cost get the job's. It also lists voided invoices that still
//! have a return, which it never changes. Idempotent.
//!
//!   cargo run --bin migrate_job_cost_history -- --dry-run   # read only: counts
//!   cargo run --bin migrate_job_cost_history                # apply
//!
//! Run before deploying the backend that reports profit by these fields, and again right after,
//! for jobs handed back in between.

use simplebash_pos_backend::clients;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::modules::billing::migration::migrate_job_cost_history_mongo;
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
        "{} job cost history migration on database '{}'",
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

    let report = migrate_job_cost_history_mongo(&db, mode)
        .await
        .expect("job cost history migration failed");
    println!("  delivered jobs dated: {}", report.delivery_dates);
    println!("  billed job lines costed: {}", report.line_costs);
    println!(
        "  voided invoices that still have a return (not changed): {}",
        report.voided_with_return.len()
    );
    for number in &report.voided_with_return {
        println!("    {number}");
    }
    if dry_run {
        println!("\nNothing was changed. Run without --dry-run to apply.");
    }
}
