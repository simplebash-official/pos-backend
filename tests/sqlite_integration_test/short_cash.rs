//! A cash sale is saved as paid in full, so the cash handed over must cover what is left to pay.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

/// Sells one Rs. 10 charge with the given payment.
async fn sell(ctx: &SqliteTestContext, payment: Value) -> (StatusCode, Value) {
    let token = admin_token(&ctx.config);
    send_authed(
        &ctx.router,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Default Admin" },
            "items": [{
                "name": "Delivery fee", "unitPriceCents": 1000, "unitCostCents": 0,
                "quantity": 1, "discountCents": 0, "sourceType": "charge"
            }],
            "payment": payment,
            "shopProfileSnapshot": { "tradingName": "TechFix Repairs" }
        })),
        &token,
    )
    .await
}

fn cash(received_cents: i64) -> Value {
    json!({
        "paymentMethod": "cash", "advances": [], "isCredit": false,
        "amountReceivedCents": received_cents,
    })
}

#[tokio::test]
async fn cash_that_does_not_cover_the_bill_is_refused_and_nothing_is_saved() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    for received in [0, 999] {
        let (status, body) = sell(&ctx, cash(received)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{received}: {body}");
        assert!(
            body["message"]
                .as_str()
                .expect("an error message")
                .contains("less than"),
            "{received}: {body}"
        );
    }

    let token = admin_token(&ctx.config);
    let (status, invoices) =
        send_authed(&ctx.router, "GET", "/api/billing/invoices", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{invoices}");
    assert_eq!(invoices["data"]["invoices"], json!([]), "{invoices}");
}

#[tokio::test]
async fn enough_cash_is_accepted_and_gives_the_change() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    for (received, change) in [(1000, 0), (1500, 500)] {
        let (status, body) = sell(&ctx, cash(received)).await;
        assert_eq!(status, StatusCode::OK, "{received}: {body}");
        assert_eq!(body["data"]["invoice"]["changeDueCents"], change, "{body}");
    }
}

#[tokio::test]
async fn a_caller_that_names_no_cash_amount_still_sells() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let payment = json!({ "paymentMethod": "cash", "advances": [], "isCredit": false });
    let (status, body) = sell(&ctx, payment).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}
