//! The till names the total it showed the customer; a bill the server works out differently (a
//! job re-priced meanwhile) is refused instead of being saved at another amount.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

/// Sells one Rs. 10 charge, with what the till says the total is.
async fn sell(ctx: &SqliteTestContext, expected_total_cents: Option<i64>) -> (StatusCode, Value) {
    let mut sale = json!({
        "staff": { "cashierName": "Default Admin" },
        "items": [{
            "name": "Delivery fee", "unitPriceCents": 1000, "unitCostCents": 0,
            "quantity": 1, "discountCents": 0, "sourceType": "charge"
        }],
        "payment": { "paymentMethod": "card", "advances": [], "isCredit": false },
        "shopProfileSnapshot": { "tradingName": "TechFix Repairs" }
    });
    if let Some(cents) = expected_total_cents {
        sale["expectedTotalCents"] = json!(cents);
    }
    let token = admin_token(&ctx.config);
    send_authed(
        &ctx.router,
        "POST",
        "/api/billing/sales",
        Some(sale),
        &token,
    )
    .await
}

#[tokio::test]
async fn a_total_that_differs_from_the_one_shown_is_refused_and_nothing_is_saved() {
    let ctx = setup_sqlite_app().await;
    for shown in [900, 1100] {
        let (status, body) = sell(&ctx, Some(shown)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{shown}: {body}");
        assert_eq!(body["code"], "SALE_TOTAL_CHANGED", "{body}");
        assert_eq!(body["details"]["expectedTotalCents"], shown, "{body}");
        assert_eq!(body["details"]["totalCents"], 1000, "{body}");
    }

    let token = admin_token(&ctx.config);
    let (status, invoices) =
        send_authed(&ctx.router, "GET", "/api/billing/invoices", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{invoices}");
    assert_eq!(invoices["data"]["invoices"], json!([]), "{invoices}");
}

#[tokio::test]
async fn the_same_total_or_an_older_till_that_names_none_still_sells() {
    let ctx = setup_sqlite_app().await;
    for shown in [Some(1000), None] {
        let (status, body) = sell(&ctx, shown).await;
        assert_eq!(status, StatusCode::OK, "{shown:?}: {body}");
        assert_eq!(body["data"]["invoice"]["totalCents"], 1000, "{body}");
    }
}
