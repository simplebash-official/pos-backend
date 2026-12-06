//! Income received in cash that did not go into the drawer, on the embedded SQLite engine: the
//! income counts everywhere income counts, and no account balance moves.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::modules::cash_categories;

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

/// A fresh shop with the system categories every income is filed under.
async fn shop() -> SqliteTestContext {
    let ctx = setup_sqlite_app().await;
    let url = format!("sqlite://{}", ctx.db_path.display());
    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the test database opens");
    cash_categories::service::ensure_system_categories(&Db::Sqlite(pool))
        .await
        .expect("the categories are seeded");
    ctx
}

fn today() -> String {
    shop_day(chrono::Utc::now()).format("%Y-%m-%d").to_string()
}

async fn get(ctx: &SqliteTestContext, token: &str, uri: &str) -> Value {
    let (status, body) = send_authed(&ctx.router, "GET", uri, None, token).await;
    assert_eq!(status, StatusCode::OK, "{uri} failed: {body}");
    body["data"].clone()
}

#[tokio::test]
async fn cash_income_is_received_without_moving_any_account() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let scrap = category_key(CashMovementType::AddCash, "Scrap and waste sale");

    for kind in ["bank", "card", "online"] {
        let (status, body) = send_authed(
            &ctx.router,
            "PUT",
            &format!("/api/accounts/{kind}/opening"),
            Some(json!({ "openingBalanceCents": 1_000_000, "asOfDate": today() })),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let accounts_before = get(&ctx, &token, "/api/accounts").await;

    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/incomes",
        Some(json!({
            "itemDescription": "Test income", "incomeDate": today(), "categoryKey": scrap, "amountCents": 450_000,
            "receivedInto": "cash"
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["receivedInto"], "cash");
    assert_eq!(body["data"]["source"], "ledger");
    let key = body["data"]["key"]
        .as_str()
        .expect("the key is a string")
        .to_string();
    let stored = get(&ctx, &token, &format!("/api/incomes/{key}")).await;
    assert_eq!(stored["receivedInto"], "cash");
    assert_eq!(stored["itemDescription"], "Test income");
    let listed = get(&ctx, &token, "/api/incomes?source=ledger").await;
    assert_eq!(listed["incomes"][0]["receivedInto"], "cash");

    // What it was received for must be said.
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/incomes",
        Some(json!({
            "incomeDate": today(), "categoryKey": scrap, "amountCents": 100,
            "receivedInto": "cash"
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Drawer cash is still a cash movement, never an entry here.
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/incomes",
        Some(json!({
            "itemDescription": "Test income", "incomeDate": today(), "categoryKey": scrap, "amountCents": 100,
            "receivedInto": "drawer"
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Every account is exactly where it was.
    assert_eq!(get(&ctx, &token, "/api/accounts").await, accounts_before);

    let period = format!("from={0}&to={0}", today());
    let profit = get(
        &ctx,
        &token,
        &format!("/api/finance-reports/profit-loss?{period}"),
    )
    .await;
    assert_eq!(profit["otherIncomeCents"], 450_000);
    let flow = get(
        &ctx,
        &token,
        &format!("/api/finance-reports/cash-flow?{period}"),
    )
    .await;
    assert_eq!(flow["cashOutsideDrawerReceivedCents"], 450_000);
    assert_eq!(flow["cashOutsideDrawerCents"], 0);
    for account in flow["accounts"]
        .as_array()
        .expect("the accounts are an array")
    {
        assert_eq!(account["inCents"], 0, "{account}");
    }
    let earlier = get(
        &ctx,
        &token,
        "/api/finance-reports/cash-flow?from=2026-01-01&to=2026-01-02",
    )
    .await;
    assert_eq!(earlier["cashOutsideDrawerReceivedCents"], 0);
}
