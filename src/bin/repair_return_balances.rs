//! Corrects what customers owe on the configured MongoDB database where a return was never taken
//! off (`billing::migration`). Idempotent. Desktops correct themselves when they start.
//!
//!   cargo run --bin repair_return_balances -- --dry-run   # read only: lists every correction
//!   cargo run --bin repair_return_balances                # apply
//!
//! Run right after deploying the backend that takes returns off what a customer owes.

use simplebash_pos_backend::clients;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::modules::billing::migration::repair_return_balances_mongo;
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
        "{} return balance repair on database '{}'",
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

    let report = repair_return_balances_mongo(&db, mode)
        .await
        .expect("return balance repair failed");
    println!("  bills with a return, worked out again: {}", report.bills);
    println!("  customers corrected: {}", report.corrections.len());
    for c in &report.corrections {
        println!(
            "    {} ({}): owes {} -> {}, bought {} -> {} (cents)",
            c.name,
            c.customer_key,
            c.old_owed_cents,
            c.new_owed_cents,
            c.old_purchases_cents,
            c.new_purchases_cents
        );
    }
    if dry_run {
        println!("\nNothing was changed. Run without --dry-run to apply.");
    }
}
