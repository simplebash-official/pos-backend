//! Paying a bill with customer advances on SQLite: the advance is taken off what is left to pay,
//! each refusal writes nothing, a void gives the advance back and a return pays it back by the
//! way it was received.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

async fn customer(ctx: &SqliteTestContext, token: &str, name: &str, phone: &str) -> String {
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/customers",
        Some(json!({ "name": name, "primaryPhone": phone })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["key"].as_str().expect("a key").to_string()
}

/// An online advance needs no open shift.
async fn advance(ctx: &SqliteTestContext, token: &str, customer_key: &str, cents: i64) -> String {
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/advances",
        Some(json!({
            "customerKey": customer_key, "amountCents": cents,
            "paymentMethod": "online", "reference": "TRF-1",
        })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["key"].as_str().expect("a key").to_string()
}

async fn product(ctx: &SqliteTestContext, token: &str) -> String {
    let (status, category) = send_authed(
        &ctx.router,
        "POST",
        "/api/inventory/categories",
        Some(json!({ "name": "Parts", "icon": "devices", "color": "blue" })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{category}");
    let category_key = category["data"]["key"].as_str().expect("a key");
    let (status, sub) = send_authed(
        &ctx.router,
        "POST",
        &format!("/api/inventory/categories/{category_key}/subcategories"),
        Some(json!({ "name": "Screens" })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{sub}");
    let sub_key = sub["data"]["subcategories"][0]["key"]
        .as_str()
        .expect("a key");
    let (status, product) = send_authed(
        &ctx.router,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": "Screen", "categoryKey": category_key, "subcategoryKey": sub_key,
            "warranty": { "coverage": { "kind": "none" } },
            "openingStock": { "quantity": 20, "unitCostCents": 3000, "sellingPriceCents": 10_000 },
            "minStockThreshold": 0
        })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{product}");
    product["data"]["key"].as_str().expect("a key").to_string()
}

/// One screen at 10,000 for `customer_key`, paid as `payment`.
async fn sell(
    ctx: &SqliteTestContext,
    token: &str,
    product_key: &str,
    customer_key: Option<&str>,
    payment: Value,
) -> (StatusCode, Value) {
    let mut body = json!({
        "staff": { "cashierName": "Default Admin" },
        "items": [{
            "productKey": product_key, "sellingPriceCents": 10_000, "quantity": 1,
            "discountCents": 0, "sourceType": "retail"
        }],
        "payment": payment,
        "shopProfileSnapshot": { "tradingName": "TechFix Repairs" }
    });
    if let Some(key) = customer_key {
        body["customer"] = json!({ "customerKey": key });
    }
    send_authed(&ctx.router, "POST", "/api/billing/sales", Some(body), token).await
}

fn applied(advance_key: &str, cents: i64) -> Value {
    json!({ "advanceKey": advance_key, "amountCents": cents })
}

#[tokio::test]
async fn advances_pay_part_or_all_of_a_bill_and_every_refusal_writes_nothing() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let product_key = product(&ctx, &token).await;
    let payer = customer(&ctx, &token, "Payer", "0771111111").await;
    let other = customer(&ctx, &token, "Other", "0772222222").await;
    let adv = advance(&ctx, &token, &payer, 4_000).await;
    let adv_other = advance(&ctx, &token, &other, 4_000).await;

    // Refusals first: nothing may be written, so the advance stays whole for the sale after.
    let cash = |advances: Value| {
        json!({ "paymentMethod": "cash", "advances": advances, "isCredit": false,
                "amountReceivedCents": 10_000 })
    };
    let refusals = [
        (
            None,
            cash(json!([applied(&adv, 1_000)])),
            "ADVANCE_NEEDS_CUSTOMER",
        ),
        (
            Some(&payer),
            cash(json!([applied(&adv_other, 1_000)])),
            "ADVANCE_OTHER_CUSTOMER",
        ),
        (
            Some(&payer),
            cash(json!([applied(&adv, 4_001)])),
            "ADVANCE_EXCEEDS_REMAINING",
        ),
        (
            Some(&payer),
            cash(json!([applied(&adv, 1_000), applied(&adv, 1_000)])),
            "ADVANCE_LISTED_TWICE",
        ),
    ];
    for (customer_key, payment, code) in refusals {
        let (status, body) = sell(
            &ctx,
            &token,
            &product_key,
            customer_key.map(String::as_str),
            payment,
        )
        .await;
        assert!(status.is_client_error(), "{code}: {body}");
        assert_eq!(body["code"], code, "{body}");
    }
    // The method "advance" is only for a bill the advances pay in full.
    let (status, body) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        json!({ "paymentMethod": "advance", "advances": [applied(&adv, 4_000)], "isCredit": false }),
    )
    .await;
    assert!(status.is_client_error(), "{body}");

    // Part paid by the advance: 4,000 off, the cash covers the other 6,000 and change is on 6,000.
    let (status, sale) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        cash(json!([applied(&adv, 4_000)])),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    let invoice = &sale["data"]["invoice"];
    assert_eq!(invoice["totalCents"], 10_000);
    assert_eq!(invoice["advanceCents"], 4_000);
    assert_eq!(invoice["changeDueCents"], 4_000);
    let invoice_key = invoice["key"].as_str().expect("a key").to_string();

    // The advance is used up: a second bill cannot take any more of it.
    let (status, body) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        cash(json!([applied(&adv, 1)])),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "ADVANCE_EXCEEDS_REMAINING");

    // Voiding gives the advance back, and pays no cash out for it.
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/void"),
        Some(json!({ "reason": "Customer changed their mind" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Two advances pay a bill in full: the method is "advance" and no money is taken.
    let second = advance(&ctx, &token, &payer, 6_000).await;
    let (status, sale) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        json!({
            "paymentMethod": "advance", "isCredit": false,
            "advances": [applied(&adv, 4_000), applied(&second, 6_000)],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    assert_eq!(sale["data"]["invoice"]["advanceCents"], 10_000);
    assert_eq!(sale["data"]["invoice"]["status"], "paid");

    // A credit sale: the advance goes first and only the rest stays on the account.
    let third = advance(&ctx, &token, &payer, 3_000).await;
    let (status, sale) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        json!({ "paymentMethod": "cash", "isCredit": true, "advances": [applied(&third, 3_000)] }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    assert_eq!(sale["data"]["invoice"]["advanceCents"], 3_000);
    let (status, owed) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/customers/{payer}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{owed}");
    assert_eq!(owed["data"]["outstandingBalanceCents"], 7_000, "{owed}");
}

#[tokio::test]
async fn a_return_pays_the_advance_part_back_the_way_the_advance_came_in() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let product_key = product(&ctx, &token).await;
    let payer = customer(&ctx, &token, "Payer", "0771111111").await;
    let adv = advance(&ctx, &token, &payer, 4_000).await;
    let (status, sale) = sell(
        &ctx,
        &token,
        &product_key,
        Some(&payer),
        json!({ "paymentMethod": "cash", "advances": [applied(&adv, 4_000)],
                "isCredit": false, "amountReceivedCents": 6_000 }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale}");
    let invoice_key = sale["data"]["invoice"]["key"].as_str().expect("a key");

    let (status, note) = send_authed(
        &ctx.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{ "productKey": product_key, "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{note}");
    let mut legs: Vec<(String, i64)> = note["data"]["refundBreakdown"]
        .as_array()
        .expect("the breakdown is a list")
        .iter()
        .map(|leg| {
            (
                leg["method"].as_str().expect("a method").to_string(),
                leg["amountCents"].as_i64().expect("cents"),
            )
        })
        .collect();
    legs.sort();
    assert_eq!(
        legs,
        vec![("cash".to_string(), 6_000), ("online".to_string(), 4_000)]
    );
}
