//! What a one-time charge cost and how it was paid, on the embedded SQLite engine: the drawer or
//! the expense ledger gets the money, and profit counts the cost once.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::modules::cash_categories;

use crate::common;
use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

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

async fn get(ctx: &SqliteTestContext, token: &str, uri: &str) -> Value {
    let (status, body) = send_authed(&ctx.router, "GET", uri, None, token).await;
    assert_eq!(status, StatusCode::OK, "{uri} failed: {body}");
    body["data"].clone()
}

/// A charge sold at 500 that cost 300, taken as `method`.
async fn sell(
    ctx: &SqliteTestContext,
    token: &str,
    method: &str,
    payment: Value,
) -> (StatusCode, Value) {
    let body = json!({
        "staff": { "cashierName": "Default Admin" },
        "items": [{
            "name": "Mouse pad", "sourceType": "charge", "unitPriceCents": 500,
            "unitCostCents": 300, "costPayment": payment, "quantity": 1, "discountCents": 0
        }],
        "payment": { "paymentMethod": method, "advances": [], "isCredit": false, "amountReceivedCents": 500 },
        "shopProfileSnapshot": { "tradingName": "TechFix Repairs" }
    });
    send_authed(&ctx.router, "POST", "/api/billing/sales", Some(body), token).await
}

fn today() -> String {
    shop_day(chrono::Utc::now()).format("%Y-%m-%d").to_string()
}

async fn movements(ctx: &SqliteTestContext, token: &str) -> Vec<Value> {
    get(ctx, token, "/api/sessions/movements").await["movements"]
        .as_array()
        .expect("the movements are a list")
        .clone()
}

async fn expenses(ctx: &SqliteTestContext, token: &str) -> Vec<Value> {
    get(ctx, token, "/api/expenses").await["expenses"]
        .as_array()
        .expect("the expenses are a list")
        .clone()
}

#[tokio::test]
async fn a_drawer_cost_is_one_movement_and_profit_counts_it_once() {
    let ctx = shop().await;
    common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let drawer = json!({ "paidFrom": "drawer", "terminalId": "till-1" });

    let (status, sale) = sell(&ctx, &token, "cash", drawer).await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    assert_eq!(sale["data"]["invoice"]["items"][0]["unitCostCents"], 300);

    let rows = movements(&ctx, &token).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["amountCents"], 300);
    assert_eq!(rows[0]["movementType"], "petty_expense");
    assert_eq!(rows[0]["note"], "Mouse pad");
    assert_eq!(
        rows[0]["referenceNo"],
        sale["data"]["invoice"]["invoiceNumber"]
    );

    let day = today();
    let statement = get(
        &ctx,
        &token,
        &format!("/api/finance-reports/profit-loss?from={day}&to={day}"),
    )
    .await;
    assert_eq!(statement["costOfGoodsCents"], 300);
    assert_eq!(
        statement["expensesCents"], 0,
        "the cost is not subtracted twice"
    );
    assert_eq!(statement["netProfitCents"], 200);

    let summary = get(&ctx, &token, "/api/reports/analytics/summary?preset=today").await;
    let current = &summary["current"];
    assert_eq!(current["serviceMaterialCostCents"], 300);
    assert_eq!(current["grossProfitCents"], 200);
}

#[tokio::test]
async fn a_ledger_cost_is_an_expense_and_an_already_paid_one_writes_nothing() {
    let ctx = shop().await;
    common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);

    for paid_from in ["cash", "bank", "card", "online", "unpaid"] {
        let (status, body) = sell(&ctx, &token, "cash", json!({ "paidFrom": paid_from })).await;
        assert_eq!(status, StatusCode::OK, "{paid_from}: {body}");
    }
    let rows = expenses(&ctx, &token).await;
    let mut paid: Vec<&str> = rows
        .iter()
        .map(|row| row["paidFrom"].as_str().expect("a way of paying"))
        .collect();
    paid.sort_unstable();
    assert_eq!(paid, ["bank", "card", "cash", "online", "unpaid"]);
    assert!(rows.iter().all(|row| row["amountCents"] == 300));
    assert!(rows.iter().all(|row| row["itemDescription"] == "Mouse pad"));
    assert!(
        rows.iter().all(|row| row["referenceNo"].is_string()),
        "{rows:?}"
    );

    let (status, body) = sell(&ctx, &token, "cash", json!({ "paidFrom": "already_paid" })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(expenses(&ctx, &token).await.len(), 5);
    assert!(movements(&ctx, &token).await.is_empty());
}

#[tokio::test]
async fn staff_cannot_overdraw_the_drawer_or_enter_an_expense_and_nothing_is_sold() {
    let ctx = shop().await;
    let staff = common::mint_token(
        &ctx.config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    );

    // Taken by card, so the drawer is empty when the cost asks for 300.
    let drawer = json!({ "paidFrom": "drawer", "terminalId": "till-1" });
    let (status, body) = sell(&ctx, &staff, "card", drawer).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "DRAWER_CASH_EXCEEDED");

    let (status, body) = sell(&ctx, &staff, "cash", json!({ "paidFrom": "bank" })).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    let token = admin_token(&ctx.config);
    let invoices = get(&ctx, &token, "/api/billing/invoices").await;
    assert_eq!(
        invoices["total"], 0,
        "a refused payment sells nothing: {invoices}"
    );
}

#[tokio::test]
async fn a_charge_cannot_be_given_in_exchange() {
    let ctx = shop().await;
    common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let (status, sale) = sell(&ctx, &token, "cash", json!({ "paidFrom": "already_paid" })).await;
    assert_eq!(status, StatusCode::OK, "{sale}");

    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": sale["data"]["invoice"]["key"],
            "returnedItems": [{ "name": "Mouse pad", "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
            "exchangeItems": [{ "name": "Other pad", "sourceType": "charge", "unitPriceCents": 500,
                                "quantity": 1, "discountCents": 0 }],
            "paymentMethod": "cash"
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "A one-time charge cannot be given in exchange. Bill it on a new sale."
    );
}
