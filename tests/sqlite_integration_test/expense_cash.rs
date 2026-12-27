//! Expenses paid in cash that did not come from the drawer, on the embedded SQLite engine: the cost
//! counts everywhere a cost counts, and no account balance moves.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::modules::cash_categories;

use crate::common;
use crate::helpers::{SqliteTestContext, admin_token, create, send_authed, setup_sqlite_app};

/// A fresh shop with the system categories every cost is filed under.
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

async fn post(ctx: &SqliteTestContext, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    send_authed(&ctx.router, "POST", uri, Some(body), token).await
}

#[tokio::test]
async fn cash_expenses_are_paid_without_moving_any_account() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let electricity = category_key(CashMovementType::RentAndBills, "Electricity");
    let power = common::save_vendor(&ctx.router, &token, "CEB").await;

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

    // Entered and paid in full in one go, and read back from storage.
    let (status, body) = post(
        &ctx,
        &token,
        "/api/expenses",
        json!({
            "expenseDate": today(), "itemDescription": "Test cost", "categoryKey": electricity,
            "payeeKey": power, "confirmDuplicate": true,
            "amountCents": 450_000, "paidFrom": "cash"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["expense"]["status"], "paid");
    assert_eq!(body["data"]["expense"]["source"], "ledger");
    let key = body["data"]["expense"]["key"]
        .as_str()
        .expect("the key is a string")
        .to_string();
    let stored = get(&ctx, &token, &format!("/api/expenses/{key}")).await;
    assert_eq!(stored["expense"]["paidFrom"], "cash");
    assert_eq!(stored["payments"][0]["paidFrom"], "cash");

    // A bill still to pay, settled in cash in two parts.
    let (status, body) = post(
        &ctx,
        &token,
        "/api/expenses",
        json!({
            "expenseDate": today(), "itemDescription": "Test cost", "categoryKey": electricity,
            "payeeKey": power, "confirmDuplicate": true,
            "amountCents": 100_000, "paidFrom": "unpaid"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let bill = body["data"]["expense"]["key"]
        .as_str()
        .expect("the key is a string")
        .to_string();
    let payments = format!("/api/expenses/{bill}/payments");
    let pay = |amount: i64, from: &str| json!({ "amountCents": amount, "paidFrom": from, "paidOn": today(), "confirmDuplicate": true });
    let (status, body) = post(&ctx, &token, &payments, pay(40_000, "cash")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["expense"]["status"], "part_paid");
    let (status, body) = post(&ctx, &token, &payments, pay(60_001, "cash")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    for refused in ["drawer", "unpaid"] {
        let (status, body) = post(&ctx, &token, &payments, pay(100, refused)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}: {body}");
    }
    let (status, body) = post(&ctx, &token, &payments, pay(60_000, "cash")).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["data"]["expense"]["status"], "paid");
    assert_eq!(body["data"]["expense"]["paidFrom"], "cash");

    // A new entry still cannot claim drawer cash.
    let (status, body) = post(
        &ctx,
        &token,
        "/api/expenses",
        json!({
            "expenseDate": today(), "itemDescription": "Test cost", "categoryKey": electricity,
            "payeeKey": power, "confirmDuplicate": true,
            "amountCents": 100, "paidFrom": "drawer"
        }),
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
    assert_eq!(profit["expensesCents"], 550_000);
    let breakdown = get(
        &ctx,
        &token,
        &format!("/api/finance-reports/expenses?{period}"),
    )
    .await;
    assert_eq!(breakdown["totalCents"], 550_000);
    let flow = get(
        &ctx,
        &token,
        &format!("/api/finance-reports/cash-flow?{period}"),
    )
    .await;
    assert_eq!(flow["cashOutsideDrawerCents"], 550_000);
    for account in flow["accounts"]
        .as_array()
        .expect("the accounts are an array")
    {
        assert_eq!(account["outCents"], 0, "{account}");
    }
    let earlier = get(
        &ctx,
        &token,
        "/api/finance-reports/cash-flow?from=2026-01-01&to=2026-01-02",
    )
    .await;
    assert_eq!(earlier["cashOutsideDrawerCents"], 0);
}

#[tokio::test]
async fn cash_counts_as_paid_for_a_supplier_and_can_be_a_regular_bill() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);

    let category = create(
        &ctx,
        &token,
        "/api/inventory/categories",
        json!({ "name": "Ink", "icon": "devices", "color": "blue" }),
    )
    .await;
    let supplier = create(
        &ctx,
        &token,
        "/api/suppliers",
        json!({
            "name": "Town Ink", "contactPerson": "Nimal", "primaryPhone": "0771234567",
            "address": "Colombo", "suppliedCategories": [category]
        }),
    )
    .await;
    let supplier = supplier.as_str().expect("the key is a string");
    let (status, body) = send_authed(
        &ctx.router,
        "PUT",
        &format!("/api/balances/supplier/{supplier}/opening"),
        Some(json!({ "openingBalanceCents": 100_000, "asOfDate": today() })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post(
        &ctx,
        &token,
        "/api/expenses",
        json!({
            "expenseDate": today(), "itemDescription": "Test cost",
            "categoryKey": category_key(CashMovementType::SupplierPayment, "Settle credit balance"),
            "payeeKey": supplier, "amountCents": 20_000, "paidFrom": "cash"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let balances = get(&ctx, &token, "/api/balances/suppliers").await;
    assert_eq!(balances["suppliers"][0]["paidCents"], 20_000, "{balances}");
    assert_eq!(
        balances["suppliers"][0]["balanceCents"], 80_000,
        "{balances}"
    );

    let key = create(
        &ctx,
        &token,
        "/api/recurring-expenses",
        json!({
            "categoryKey": category_key(CashMovementType::RentAndBills, "Electricity"),
            "amountCents": 5_000, "dueDay": 5, "remindDaysBefore": 3, "paidFrom": "cash",
            "itemDescription": "Test bill"
        }),
    )
    .await;
    let bills = get(&ctx, &token, "/api/recurring-expenses").await;
    assert!(
        bills.to_string().contains("\"paidFrom\":\"cash\""),
        "{key}: {bills}"
    );
}
