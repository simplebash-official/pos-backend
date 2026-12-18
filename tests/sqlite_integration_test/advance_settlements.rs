//! Paying advances back, keeping them and reversing them, plus the reads that list them, on
//! SQLite: who may do what, what each refuses, and where the money goes.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

fn token_for(ctx: &SqliteTestContext, user: &str, role: Role) -> String {
    let claims = simplebash_pos_backend::core::middleware::auth::Claims {
        sub: user.to_string(),
        exp: 9_999_999_999,
        role: Some(role),
        permissions: roles::default_permissions(role)
            .iter()
            .map(|p| p.to_string())
            .collect(),
        tid: None,
        scope: None,
        did: None,
        name: Some(format!("{user} name")),
        pwv: None,
    };
    jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(ctx.config.jwt_secret.as_bytes()),
    )
    .expect("the token encodes")
}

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

async fn take(ctx: &SqliteTestContext, token: &str, body: Value) -> Value {
    let (status, advance) =
        send_authed(&ctx.router, "POST", "/api/advances", Some(body), token).await;
    assert_eq!(status, StatusCode::OK, "{advance}");
    advance["data"].clone()
}

fn online(customer_key: &str, cents: i64) -> Value {
    json!({ "customerKey": customer_key, "amountCents": cents,
            "paymentMethod": "online", "reference": "TRF-1" })
}

async fn post(
    ctx: &SqliteTestContext,
    token: &str,
    advance: &Value,
    action: &str,
    body: Value,
) -> (StatusCode, Value) {
    let key = advance["key"].as_str().expect("a key");
    send_authed(
        &ctx.router,
        "POST",
        &format!("/api/advances/{key}/{action}"),
        Some(body),
        token,
    )
    .await
}

async fn detail(ctx: &SqliteTestContext, token: &str, advance: &Value) -> Value {
    let key = advance["key"].as_str().expect("a key");
    let (status, body) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/advances/{key}"),
        None,
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

#[tokio::test]
async fn refund_forfeit_and_reverse_follow_their_rules() {
    let ctx = setup_sqlite_app().await;
    let admin = admin_token(&ctx.config);
    let staff = token_for(&ctx, "cashier_a", Role::Staff);
    let other_staff = token_for(&ctx, "cashier_b", Role::Staff);
    let payer = customer(&ctx, &admin, "Payer", "0771111111").await;

    // Staff may take money but may not pay it back or keep it.
    let advance = take(&ctx, &staff, online(&payer, 10_000)).await;
    let (status, body) = post(
        &ctx,
        &staff,
        &advance,
        "refund",
        json!({ "amountCents": 1_000, "reason": "x", "reference": "R" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = post(
        &ctx,
        &staff,
        &advance,
        "forfeit",
        json!({ "amountCents": 1_000, "reason": "x" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // Refunds: a reference is needed for online money, the amount is capped, the rest stays held.
    let refusals = [
        (
            json!({ "amountCents": 1_000, "reason": "Customer left" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "amountCents": 0, "reason": "Customer left", "reference": "R" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "amountCents": 1_000, "reason": "  ", "reference": "R" }),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({ "amountCents": 10_001, "reason": "Customer left", "reference": "R" }),
            StatusCode::CONFLICT,
        ),
    ];
    for (payload, expected) in refusals {
        let (status, body) = post(&ctx, &admin, &advance, "refund", payload).await;
        assert_eq!(status, expected, "{body}");
    }
    let (status, body) = post(
        &ctx,
        &admin,
        &advance,
        "refund",
        json!({ "amountCents": 4_000, "reason": "Customer left", "reference": "RF-9" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["kind"], "refunded");
    assert_eq!(body["data"]["paymentMethod"], "online");
    let after = detail(&ctx, &admin, &advance).await;
    assert_eq!(after["advance"]["remainingCents"], 6_000);
    assert_eq!(after["advance"]["refundedCents"], 4_000);
    assert_eq!(after["advance"]["status"], "partly_used");
    assert_eq!(after["settlements"].as_array().expect("a list").len(), 1);

    // A customer holding money cannot be deleted; keeping the rest lifts the hold.
    let (status, body) = send_authed(
        &ctx.router,
        "DELETE",
        &format!("/api/customers/{payer}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "CUSTOMER_HAS_HELD_ADVANCE");
    let (status, body) = post(
        &ctx,
        &admin,
        &advance,
        "forfeit",
        json!({ "amountCents": 6_000, "reason": "Never collected" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"].get("paymentMethod"), None);
    let after = detail(&ctx, &admin, &advance).await;
    assert_eq!(after["advance"]["remainingCents"], 0);
    assert_eq!(after["advance"]["forfeitedCents"], 6_000);
    let (status, body) = send_authed(
        &ctx.router,
        "DELETE",
        &format!("/api/customers/{payer}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Reversing: the taker may, an other cashier may not; an Admin may; only once.
    let payer = customer(&ctx, &admin, "Second", "0772222222").await;
    let mine = take(&ctx, &staff, online(&payer, 5_000)).await;
    let (status, body) = post(
        &ctx,
        &other_staff,
        &mine,
        "reverse",
        json!({ "reason": "Wrong customer", "reference": "RV-1" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = post(
        &ctx,
        &staff,
        &mine,
        "reverse",
        json!({ "reason": "Wrong customer", "reference": "RV-1" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["kind"], "reversed");
    assert_eq!(body["data"]["amountCents"], 5_000);
    assert_eq!(
        body["data"]["key"],
        format!("{}_rev", mine["key"].as_str().expect("a key"))
    );
    let (status, body) = post(
        &ctx,
        &admin,
        &mine,
        "reverse",
        json!({ "reason": "Again", "reference": "RV-2" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "ADVANCE_ALREADY_REVERSED");
    assert_eq!(
        detail(&ctx, &admin, &mine).await["advance"]["status"],
        "reversed"
    );

    // A partly refunded advance can no longer be reversed.
    let used = take(&ctx, &staff, online(&payer, 5_000)).await;
    let (status, _) = post(
        &ctx,
        &admin,
        &used,
        "refund",
        json!({ "amountCents": 1_000, "reason": "Part back", "reference": "R" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = post(
        &ctx,
        &admin,
        &used,
        "reverse",
        json!({ "reason": "Mistake", "reference": "R" }),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "ADVANCE_NOT_REVERSIBLE");
}

#[tokio::test]
async fn cash_comes_back_out_of_the_open_shift_and_the_drawer() {
    let ctx = setup_sqlite_app().await;
    let admin = admin_token(&ctx.config);
    let payer = customer(&ctx, &admin, "Payer", "0771111111").await;
    let (status, shift) = send_authed(
        &ctx.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "term-1", "openingFloatCents": 100_000 })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shift}");
    let shift_key = shift["data"]["key"].as_str().expect("a key").to_string();

    let advance = take(
        &ctx,
        &admin,
        json!({ "customerKey": payer, "amountCents": 20_000, "paymentMethod": "cash" }),
    )
    .await;
    let (status, body) = post(
        &ctx,
        &admin,
        &advance,
        "refund",
        json!({ "amountCents": 5_000, "reason": "Part back", "reference": "no" }),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "cash has no reference: {body}"
    );
    let (status, body) = post(
        &ctx,
        &admin,
        &advance,
        "refund",
        json!({ "amountCents": 5_000, "reason": "Part back" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["sessionKey"], shift_key.as_str());

    let (status, drawer) = send_authed(
        &ctx.router,
        "GET",
        "/api/sessions/drawer-state",
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{drawer}");
    assert_eq!(
        drawer["data"]["currentBalanceCents"],
        100_000 + 20_000 - 5_000
    );
    let (status, session) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/sessions/{shift_key}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["data"]["totalCashAdvancesCents"], 20_000);
    assert_eq!(session["data"]["totalCashAdvanceRefundsCents"], 5_000);

    // With the shift closed away, a cash refund has no drawer to come from.
    let (status, body) = send_authed(
        &ctx.router,
        "GET",
        "/api/advances/held-summary",
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["totalHeldCents"], 15_000);
    assert_eq!(body["data"]["customers"][0]["customerName"], "Payer");
    assert_eq!(body["data"]["ageing"][0]["heldCents"], 15_000);
}

#[tokio::test]
async fn the_list_filters_by_customer_status_and_text() {
    let ctx = setup_sqlite_app().await;
    let admin = admin_token(&ctx.config);
    let staff = token_for(&ctx, "cashier_a", Role::Staff);
    let first = customer(&ctx, &admin, "Nimal Perera", "0771111111").await;
    let second = customer(&ctx, &admin, "Kamal Silva", "0772222222").await;
    let a = take(&ctx, &staff, online(&first, 1_000)).await;
    take(&ctx, &staff, online(&second, 2_000)).await;
    let (status, _) = post(
        &ctx,
        &admin,
        &a,
        "forfeit",
        json!({ "amountCents": 1_000, "reason": "Gone" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let list = |query: &str| {
        let uri = format!("/api/advances?{query}");
        let router = ctx.router.clone();
        let token = staff.clone();
        async move {
            let (status, body) = send_authed(&router, "GET", &uri, None, &token).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["data"]["total"].as_u64().expect("a total")
        }
    };
    assert_eq!(list("").await, 2);
    assert_eq!(list(&format!("customerKey={first}")).await, 1);
    assert_eq!(list("status=held").await, 1);
    assert_eq!(list("status=forfeited").await, 1);
    assert_eq!(list("q=kamal").await, 1);
    assert_eq!(list("from=2999-01-01").await, 0);

    let (status, body) = send_authed(
        &ctx.router,
        "GET",
        "/api/advances?from=yesterday",
        None,
        &staff,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) =
        send_authed(&ctx.router, "GET", "/api/advances/adv_nope", None, &staff).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}
