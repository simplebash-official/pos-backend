//! A price of 0, and a bill whose total is 0: it is given away, so no money is taken.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::common;
use crate::helpers::admin_token;
use crate::helpers::base_sale_payload;
use crate::helpers::get_product;
use crate::helpers::seed_product;
use crate::helpers::send_authed;

fn charge(unit_price_cents: i64) -> Value {
    json!({
        "name": "Gift wrap", "unitPriceCents": unit_price_cents, "unitCostCents": 0,
        "quantity": 1, "discountCents": 0, "sourceType": "charge",
    })
}

async fn sell(app: &common::TestApp, payload: Value) -> (StatusCode, Value) {
    let token = admin_token(&app.config);
    send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await
}

#[tokio::test]
async fn a_free_sale_takes_stock_and_records_no_payment() {
    let app = common::spawn_app().await;
    crate::common::open_shift(&app.router, &app.config).await;
    let (product_id, product_key, price) = seed_product(&app).await;

    let mut payload = base_sale_payload();
    payload["items"] = json!([
        {
            "productKey": product_key, "sellingPriceCents": price, "quantity": 1,
            "discountCents": price, "sourceType": "retail",
        },
        charge(0),
    ]);
    let (status, body) = sell(&app, payload).await;

    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let data = &body["data"];
    assert_eq!(data["invoice"]["totalCents"], 0);
    assert_eq!(data["invoice"]["status"], "paid");
    assert_eq!(data["payments"], json!([]));
    assert_eq!(get_product(&app, &product_id).await["stockQuantity"], 9);

    let invoice_key = data["invoice"]["key"].as_str().expect("an invoice key");
    let token = admin_token(&app.config);
    let (status, voided) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/void"),
        Some(json!({ "reason": "Given by mistake" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {voided}");
    assert_eq!(get_product(&app, &product_id).await["stockQuantity"], 10);
}

#[tokio::test]
async fn a_free_sale_refuses_anything_that_takes_money() {
    let app = common::spawn_app().await;
    crate::common::open_shift(&app.router, &app.config).await;
    let cases = [
        ("card", json!({ "paymentMethod": "card" })),
        ("online", json!({ "paymentMethod": "online" })),
        (
            "split",
            json!({ "paymentMethod": "split", "splitPayments": [{ "method": "cash", "amountCents": 0 }] }),
        ),
        ("credit", json!({ "advances": [], "isCredit": true })),
        ("cash handed over", json!({ "amountReceivedCents": 500 })),
        ("card digits", json!({ "cardLast4": "1234" })),
    ];
    for (label, change) in cases {
        let mut payload = base_sale_payload();
        payload["items"] = json!([charge(0)]);
        for (field, value) in change.as_object().expect("the change is an object") {
            payload["payment"][field] = value.clone();
        }
        let (status, body) = sell(&app, payload).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
        assert!(
            body["message"]
                .as_str()
                .expect("an error message")
                .contains("free"),
            "{label} must be refused for being free: {body}"
        );
    }
}

#[tokio::test]
async fn a_price_below_zero_or_a_discount_over_the_line_is_refused() {
    let app = common::spawn_app().await;
    crate::common::open_shift(&app.router, &app.config).await;
    let mut over_discounted = charge(1000);
    over_discounted["discountCents"] = json!(1001);
    let cases = [
        ("a negative charge", charge(-1)),
        ("a discount over the line", over_discounted),
        (
            "a negative price on a line with no product",
            json!({ "name": "Loose item", "unitPriceCents": -500, "quantity": 1,
                    "discountCents": 0, "sourceType": "retail" }),
        ),
        (
            "a negative price on a print line with no job",
            json!({ "name": "Loose print", "unitPriceCents": -500, "quantity": 1,
                    "discountCents": 0, "sourceType": "print" }),
        ),
    ];
    for (label, item) in cases {
        let mut payload = base_sale_payload();
        payload["items"] = json!([item]);
        let (status, body) = sell(&app, payload).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{label}: {body}");
    }
}
