//! What customers owe after returns, on SQLite.

use crate::common::ReturnBalances;
use crate::helpers::{admin_token, setup_sqlite_app};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::core::logging::SqlLogging;
use sqlx::SqlitePool;

#[tokio::test]
async fn sqlite_returns_lower_what_a_customer_owes_on_every_screen() {
    let ctx = setup_sqlite_app().await;
    let token = admin_token(&ctx.config);
    ReturnBalances::new(&ctx.router, &token).await.run().await;
}

/// What the last correction must leave alone: `(version, updated_at)` of every customer and bill.
async fn stamps(pool: &SqlitePool) -> Vec<(i64, String)> {
    sqlx::query_as(
        "SELECT version, updated_at FROM customers UNION ALL \
         SELECT version, updated_at FROM invoices",
    )
    .fetch_all(pool)
    .await
    .expect("the stamps are read")
}

#[tokio::test]
async fn sqlite_startup_corrects_what_customers_owe_after_old_returns() {
    let ctx = setup_sqlite_app().await;
    let token = admin_token(&ctx.config);
    let shop = ReturnBalances::new(&ctx.router, &token).await;
    let bill = shop.credit_bill(12).await;
    shop.give_back(&bill, 2, 0).await;
    shop.pay(&bill, 10_000).await;
    shop.assert_owed("settled", &bill, 0, 12_000, "paid").await;

    // Make the database look like one written before returns lowered what is owed.
    let url = format!("sqlite://{}", ctx.db_path.display());
    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the database opens");
    for old in [
        "UPDATE customers SET outstanding_balance_cents = 2000",
        "UPDATE invoices SET status = 'partially_paid'",
        "UPDATE sync_state SET capture_enabled = 1 WHERE id = 1",
        "DELETE FROM sync_outbox",
    ] {
        sqlx::query(old)
            .execute(&pool)
            .await
            .expect("the old figures are written");
    }
    let before = stamps(&pool).await;

    // Two restarts: the second finds nothing to correct.
    for _ in 0..2 {
        clients::sqlite::init_db(&pool)
            .await
            .expect("the database starts again");
        shop.assert_owed("corrected", &bill, 0, 12_000, "paid")
            .await;
        assert_eq!(stamps(&pool).await, before, "a correction is not an edit");
        let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sync_outbox")
            .fetch_one(&pool)
            .await
            .expect("the outbox counts");
        assert_eq!(queued, 0, "nothing is uploaded");
    }
}
