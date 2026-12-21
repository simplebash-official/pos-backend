//! Taking a customer advance: the money reaches the shift's cash counter, the drawer and the
//! Z-report; card and online money does not touch the drawer; every refusal writes nothing.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;

use crate::common;
use crate::common::TestApp;
use crate::helpers::{mint_token_for, send_authed, send_authed_with_device};

fn unique(prefix: &str) -> String {
    format!(
        "{prefix}_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    )
}

async fn open_shift(app: &TestApp, token: &str, machine: &str, float_cents: i64) -> String {
    let (status, body) = send_authed_with_device(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": machine, "openingFloatCents": float_cents })),
        token,
        Some(machine),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    body["data"]["key"]
        .as_str()
        .expect("the shift has a key")
        .to_string()
}

async fn drawer_balance(app: &TestApp, token: &str) -> i64 {
    let (status, body) = send_authed(
        &app.router,
        "GET",
        "/api/sessions/drawer-state",
        None,
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    body["data"]["currentBalanceCents"]
        .as_i64()
        .expect("the balance is a number")
}

async fn take(app: &TestApp, token: &str, body: Value) -> (StatusCode, Value) {
    send_authed(&app.router, "POST", "/api/advances", Some(body), token).await
}

fn staff_token(app: &TestApp, user: &str) -> String {
    mint_token_for(
        &app.config,
        user,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    )
}

async fn scenario(app: &TestApp) {
    let customer = common::register_customer(app, "Advance Payer", "0771234567").await;
    let user = unique("cashier");
    let token = staff_token(app, &user);
    let machine = unique("mac");

    // No shift yet: cash and card are refused, online is taken with no shift attached.
    let (status, body) = take(
        app,
        &token,
        json!({ "customerKey": customer, "amountCents": 50_000, "paymentMethod": "cash" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "Body: {body}");
    assert_eq!(body["code"], "NO_ACTIVE_SESSION");
    let (status, body) = take(
        app,
        &token,
        json!({
            "customerKey": customer, "amountCents": 10_000, "paymentMethod": "online",
            "reference": "TRF-0001",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert!(body["data"].get("sessionKey").is_none());
    assert_eq!(body["data"]["advanceNumber"], "ADV-000001");

    let shift = open_shift(app, &token, &machine, 10_0000).await;
    assert_eq!(drawer_balance(app, &token).await, 10_0000);

    // Cash: held in full, counted into the shift and the drawer.
    let (status, body) = take(
        app,
        &token,
        json!({
            "customerKey": customer, "amountCents": 250_000, "paymentMethod": "cash",
            "note": "Deposit for the screen",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let advance = &body["data"];
    assert_eq!(advance["advanceNumber"], "ADV-000002");
    assert_eq!(advance["status"], "held");
    assert_eq!(advance["remainingCents"], 250_000);
    assert_eq!(advance["appliedCents"], 0);
    assert_eq!(advance["sessionKey"], shift.as_str());
    assert_eq!(advance["customerNameSnapshot"], "Advance Payer");
    assert_eq!(advance["receivedByNameSnapshot"], "Test Cashier");
    assert_eq!(drawer_balance(app, &token).await, 350_000);

    // Card: needs its four digits and never touches the drawer.
    let (status, body) = take(
        app,
        &token,
        json!({
            "customerKey": customer, "amountCents": 75_000, "paymentMethod": "card",
            "cardLast4": "4242", "reference": "SLIP-9",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["cardLast4"], "4242");
    assert_eq!(drawer_balance(app, &token).await, 350_000);

    // The shift counts only the cash advance, and expected cash includes it.
    let (status, session) = send_authed(
        &app.router,
        "GET",
        &format!("/api/sessions/{shift}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {session}");
    assert_eq!(session["data"]["totalCashAdvancesCents"], 250_000);
    assert_eq!(session["data"]["totalCashAdvanceRefundsCents"], 0);
    assert_eq!(session["data"]["expectedCashCents"], 350_000);
    assert_eq!(session["data"]["totalCashSalesCents"], 0);

    // The Z-report shows advances apart from sales and reconciles to expected cash.
    let (status, report) = send_authed(
        &app.router,
        "GET",
        &format!("/api/sessions/{shift}/z-report"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {report}");
    let data = &report["data"];
    assert_eq!(data["grossSalesCents"], 0);
    assert_eq!(data["cashReconciliation"]["cashAdvancesCents"], 250_000);
    assert_eq!(data["cashReconciliation"]["cashAdvanceRefundsCents"], 0);
    assert_eq!(data["cashReconciliation"]["expectedCashCents"], 350_000);
    let methods: Vec<(&str, i64, i64)> = data["advances"]
        .as_array()
        .expect("advances is a list")
        .iter()
        .map(|m| {
            (
                m["method"].as_str().expect("method"),
                m["count"].as_i64().expect("count"),
                m["receivedCents"].as_i64().expect("received"),
            )
        })
        .collect();
    assert_eq!(methods, vec![("cash", 1, 250_000), ("card", 1, 75_000)]);

    refusals(app, &token, &customer).await;

    // Nothing the refusals tried reached the drawer or the shift.
    assert_eq!(drawer_balance(app, &token).await, 350_000);
}

async fn refusals(app: &TestApp, token: &str, customer: &str) {
    let invalid = |body: Value| {
        let customer = customer.to_string();
        async move {
            let mut body = body;
            body["customerKey"] = json!(customer);
            body
        }
    };
    for (what, body) in [
        (
            "zero amount",
            json!({ "amountCents": 0, "paymentMethod": "cash" }),
        ),
        (
            "negative amount",
            json!({ "amountCents": -5, "paymentMethod": "cash" }),
        ),
        (
            "cash with a reference",
            json!({ "amountCents": 100, "paymentMethod": "cash", "reference": "x" }),
        ),
        (
            "card without digits",
            json!({ "amountCents": 100, "paymentMethod": "card" }),
        ),
        (
            "card with three digits",
            json!({ "amountCents": 100, "paymentMethod": "card", "cardLast4": "424" }),
        ),
        (
            "online without a reference",
            json!({ "amountCents": 100, "paymentMethod": "online" }),
        ),
        (
            "online with card digits",
            json!({
                "amountCents": 100, "paymentMethod": "online", "reference": "r",
                "cardLast4": "4242",
            }),
        ),
        (
            "blank note",
            json!({ "amountCents": 100, "paymentMethod": "cash", "note": "   " }),
        ),
    ] {
        let (status, answer) = take(app, token, invalid(body).await).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{what}: {answer}");
        assert_eq!(answer["code"], "VALIDATION_ERROR", "{what}");
    }

    let (status, answer) = take(
        app,
        token,
        json!({ "customerKey": "cus_nobody", "amountCents": 100, "paymentMethod": "cash" }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(answer["code"], "CUSTOMER_NOT_FOUND");

    let (status, answer) = take(
        app,
        token,
        json!({
            "customerKey": customer, "amountCents": 100, "paymentMethod": "cash",
            "job": { "kind": "repair", "key": "rep_nothing" },
        }),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(answer["code"], "REPAIR_NOT_FOUND");

    // A token without the permission cannot take one.
    let nobody = common::mint_token(&app.config, Some(Role::Staff), &[]);
    let (status, answer) = take(
        app,
        &nobody,
        json!({ "customerKey": customer, "amountCents": 100, "paymentMethod": "cash" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(answer["code"], "PERMISSION_DENIED");
}

#[tokio::test]
async fn taking_advances_reaches_shift_drawer_and_z_report_sqlite() {
    scenario(&common::spawn_app_sqlite().await).await;
}
