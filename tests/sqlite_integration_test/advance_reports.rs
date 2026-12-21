//! The finance reports and account balances with advances in them, on SQLite: money in and out
//! by method, kept advances as income, and what the shop still holds.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::utils::shop_day;

use crate::helpers::{admin_token, send_authed, setup_sqlite_app};

fn line(account: &Value, code: &str, side: &str) -> i64 {
    account["lines"]
        .as_array()
        .expect("lines")
        .iter()
        .find(|l| l["code"] == code)
        .map_or(0, |l| l[side].as_i64().expect("cents"))
}

fn account<'a>(body: &'a Value, kind: &str) -> &'a Value {
    body["data"]["accounts"]
        .as_array()
        .expect("accounts")
        .iter()
        .find(|a| a["kind"] == kind)
        .expect("the account")
}

#[tokio::test]
async fn advances_reach_cash_flow_profit_loss_payables_and_accounts() {
    let ctx = setup_sqlite_app().await;
    let admin = admin_token(&ctx.config);
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/customers",
        Some(json!({ "name": "Payer", "primaryPhone": "0771111111" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payer = body["data"]["key"].as_str().expect("a key").to_string();
    let (status, shift) = send_authed(
        &ctx.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "term-1", "openingFloatCents": 0 })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shift}");

    let mut taken = Vec::new();
    for payload in [
        json!({ "customerKey": payer, "amountCents": 10_000, "paymentMethod": "online", "reference": "T1" }),
        json!({ "customerKey": payer, "amountCents": 20_000, "paymentMethod": "cash" }),
    ] {
        let (status, body) =
            send_authed(&ctx.router, "POST", "/api/advances", Some(payload), &admin).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        taken.push(body["data"]["key"].as_str().expect("a key").to_string());
    }
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        &format!("/api/advances/{}/refund", taken[0]),
        Some(json!({ "amountCents": 2_000, "reason": "Part back", "reference": "R1" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        &format!("/api/advances/{}/forfeit", taken[1]),
        Some(json!({ "amountCents": 3_000, "reason": "Not collected" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let today = shop_day(chrono::Utc::now()).format("%Y-%m-%d").to_string();

    // Cash flow: received and paid back by method; keeping money moves nothing.
    let (status, flow) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/finance-reports/cash-flow?from={today}&to={today}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{flow}");
    assert_eq!(
        line(account(&flow, "drawer"), "advances_received", "inCents"),
        20_000
    );
    assert_eq!(
        line(account(&flow, "drawer"), "advance_refunds", "outCents"),
        0
    );
    assert_eq!(
        line(account(&flow, "online"), "advances_received", "inCents"),
        10_000
    );
    assert_eq!(
        line(account(&flow, "online"), "advance_refunds", "outCents"),
        2_000
    );
    assert_eq!(
        line(account(&flow, "card"), "advances_received", "inCents"),
        0
    );

    // Profit and loss: only what was kept is income; nothing received counts as a sale.
    let (status, pl) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/finance-reports/profit-loss?from={today}&to={today}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pl}");
    assert_eq!(pl["data"]["forfeitedAdvancesCents"], 3_000);
    assert_eq!(pl["data"]["salesCents"], 0);
    assert_eq!(pl["data"]["netProfitCents"], 3_000);

    // Payables: what is still held, apart from what the shop owes in bills.
    let (status, payables) = send_authed(
        &ctx.router,
        "GET",
        "/api/finance-reports/payables",
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{payables}");
    assert_eq!(payables["data"]["advancesHeldCents"], 8_000 + 17_000);
    assert_eq!(payables["data"]["totalCents"], 0);

    // Accounts: the online account holds what came in less what went back.
    let (status, body) = send_authed(
        &ctx.router,
        "PUT",
        "/api/accounts/online/opening",
        Some(json!({ "openingBalanceCents": 500, "asOfDate": today })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["balanceCents"], 500 + 10_000 - 2_000);
    assert_eq!(body["data"]["activity"]["advancesCents"], 10_000);
    assert_eq!(body["data"]["activity"]["advanceRefundsCents"], 2_000);
}
