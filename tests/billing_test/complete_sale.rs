//! Complete sale tests.

use axum::http::StatusCode;

use chrono::Utc;

use serde_json::json;

use simplebash_pos_backend::domain::users::Role;

use simplebash_pos_backend::modules::sync::cursor::encode_cursor;

use crate::common;
use crate::helpers::{
    admin_token, base_sale_payload, get_product, seed_customer, seed_product, send_anon,
    send_authed, staff_token,
};

#[tokio::test]
async fn unauthenticated_and_unprivileged_requests_are_rejected() {
    let app = common::spawn_app().await;

    let (status, _) = send_anon(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(base_sale_payload()),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let unprivileged = common::mint_token(&app.config, Some(Role::Staff), &[]);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(base_sale_payload()),
        &unprivileged,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "Body: {body}");
}

#[tokio::test]
async fn complete_sale_retail_cash_decrements_stock_and_marks_paid() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (product_id, product_key, price) = seed_product(&app).await;

    let mut payload = base_sale_payload();
    payload["items"] = json!([{
        "productKey": product_key,
        "sellingPriceCents": price,
        "quantity": 2,
        "discountCents": 0,
        "sourceType": "retail",
    }]);
    payload["payment"]["amountReceivedCents"] = json!(price * 2);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let data = &body["data"];
    assert_eq!(data["invoice"]["status"], "paid");
    assert!(
        data["invoice"]["invoiceNumber"]
            .as_str()
            .expect("the value is a string")
            .starts_with("INV-"),
    );
    assert_eq!(
        data["payments"]
            .as_array()
            .expect("the value is an array")
            .len(),
        1
    );
    assert_eq!(data["payments"][0]["amountCents"], price * 2);
    assert_eq!(data["warnings"], json!([]));

    // subtotalCents/totalCents/changeDueCents were never sent — the server
    // must compute them from the resolved items and the (omitted)
    // pricingAdjustments/amountReceived.
    assert_eq!(data["invoice"]["subtotalCents"], price * 2);
    assert_eq!(data["invoice"]["discountType"], "fixed");
    assert_eq!(data["invoice"]["discountValue"], 0.0);
    assert_eq!(data["invoice"]["discountCents"], 0);
    assert_eq!(data["invoice"]["totalCents"], price * 2);
    assert_eq!(data["invoice"]["changeDueCents"], 0);

    // name/sku/unitPriceCents/totalCents were never sent — the server must
    // have resolved them from the product record via `productKey`.
    let item = &data["invoice"]["items"][0];
    assert_eq!(item["name"], "Test Widget");
    assert_eq!(
        item["sku"].as_str().expect("the value is a string"),
        get_product(&app, &product_id).await["sku"]
    );
    assert_eq!(item["unitPriceCents"], price);
    assert_eq!(item["totalCents"], price * 2);
    // The product's cost is snapshotted onto the line at sale time (seed_product
    // creates it with costPriceCents 1000) so retail profit reporting is exact.
    assert_eq!(item["unitCostCents"], 1000);

    let product = get_product(&app, &product_id).await;
    assert_eq!(product["stockQuantity"], 8, "stock should decrement by 2");
}

/// Proves the sync registration (`SYNCABLE` in `modules::sync::service`)
/// reads live data through the real `complete_sale` endpoint, not just a
/// hand-seeded Mongo row like `sync_test.rs`'s DTO-parity test does.
#[tokio::test]
async fn complete_sale_invoice_is_immediately_visible_via_sync_changes() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_product_id, product_key, price) = seed_product(&app).await;

    // Anchor to a cursor from just before the sale so the delta feed is
    // scoped to exactly the invoice this test creates.
    let watermark = encode_cursor(Utc::now() - chrono::Duration::seconds(5), "");

    let mut payload = base_sale_payload();
    payload["items"] = json!([{
        "productKey": product_key,
        "sellingPriceCents": price,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);
    payload["payment"]["amountReceivedCents"] = json!(price);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let invoice_key = body["data"]["invoice"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let (status, sync_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/sync/changes?resources=invoices&since={watermark}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {sync_body}");

    let items = sync_body["data"]["changes"]["invoices"]["items"]
        .as_array()
        .expect("invoices items must be an array");
    let item = items
        .iter()
        .find(|item| item["key"] == json!(invoice_key))
        .expect("the invoice created via complete_sale must appear in the sync delta feed");
    assert_eq!(item["status"], "paid");
    assert_eq!(item["totalCents"], price);
}

#[tokio::test]
async fn complete_sale_retail_item_ignores_client_supplied_name_and_price() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_product_id, product_key, price) = seed_product(&app).await;

    // A client sending a stale/wrong name and unitPriceCents alongside a
    // valid productKey must have both overridden by the DB product record,
    // not trusted from the payload.
    let mut payload = base_sale_payload();
    payload["items"] = json!([{
        "productKey": product_key,
        "sellingPriceCents": price,
        "name": "Totally Wrong Name",
        "unitPriceCents": 1,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let item = &body["data"]["invoice"]["items"][0];
    assert_eq!(item["name"], "Test Widget");
    assert_eq!(item["unitPriceCents"], price);
    assert_eq!(item["totalCents"], price);
}

#[tokio::test]
async fn complete_sale_ad_hoc_retail_item_requires_name_and_unit_price() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = base_sale_payload();
    payload["items"] = json!([{
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "an item with no productKey must include name/unitPriceCents: {body}"
    );

    let mut payload = base_sale_payload();
    payload["items"] = json!([{
        "name": "Custom Charge",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["invoice"]["items"][0]["name"], "Custom Charge");
}

#[tokio::test]
async fn complete_sale_credit_sale_increases_customer_balance_and_stays_pending() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["items"] = json!([{
        "name": "Ad-hoc repair charge",
        "unitPriceCents": 500000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["invoice"]["status"], "pending");
    assert_eq!(
        body["data"]["payments"],
        json!([]),
        "credit sale records no payment upfront"
    );

    let (status, customer_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/customers/{customer_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(customer_body["data"]["outstandingBalanceCents"], 500000);
    assert_eq!(customer_body["data"]["totalPurchasesCents"], 500000);
}

#[tokio::test]
async fn complete_sale_credit_sale_with_deposit_is_partially_paid() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["payment"]["amountReceivedCents"] = json!(50000);
    payload["payment"]["dueDate"] = json!("2099-01-01");
    payload["items"] = json!([{
        "name": "Ad-hoc repair charge",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["invoice"]["status"], "partially_paid");
    assert_eq!(body["data"]["invoice"]["amountReceivedCents"], 50000);
    let payments = body["data"]["payments"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(payments.len(), 1, "the deposit is recorded as one payment");
    assert_eq!(payments[0]["amountCents"], 50000);
    assert_eq!(payments[0]["paymentMethod"], "cash");

    let invoice_key = body["data"]["invoice"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();
    let (_, invoice_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/billing/invoices/{invoice_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(invoice_body["data"]["status"], "partially_paid");

    let (_, customer_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/customers/{customer_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(
        customer_body["data"]["outstandingBalanceCents"], 100000,
        "only the un-deposited remainder is owed"
    );
    assert_eq!(customer_body["data"]["totalPurchasesCents"], 150000);
}

#[tokio::test]
async fn complete_sale_rejects_deposit_at_or_above_total() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["payment"]["amountReceivedCents"] = json!(150000);
    payload["payment"]["dueDate"] = json!("2099-01-01");
    payload["items"] = json!([{
        "name": "Ad-hoc repair charge",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
}

#[tokio::test]
async fn complete_sale_credit_deposit_by_card_records_card_payment_and_invoice_last4() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["payment"]["amountReceivedCents"] = json!(50000);
    payload["payment"]["depositMethod"] = json!("card");
    payload["payment"]["cardLast4"] = json!("4321");
    payload["payment"]["dueDate"] = json!("2099-01-01");
    payload["items"] = json!([{
        "name": "Ad-hoc repair charge",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let payments = body["data"]["payments"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(payments.len(), 1);
    assert_eq!(payments[0]["paymentMethod"], "card");
    assert_eq!(body["data"]["invoice"]["cardLast4"], "4321");
}

#[tokio::test]
async fn void_credit_invoice_with_deposit_reverses_only_the_remainder() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let admin = admin_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["payment"]["amountReceivedCents"] = json!(50000);
    payload["payment"]["dueDate"] = json!("2099-01-01");
    payload["items"] = json!([{
        "name": "Ad-hoc repair charge",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (_, sale_body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    let invoice_key = sale_body["data"]["invoice"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let (status, void_body) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/void"),
        Some(json!({ "reason": "Customer changed their mind" })),
        &admin,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::OK,
        "a deposited credit invoice can still be voided: {void_body}"
    );

    let (_, customer_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/customers/{customer_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(customer_body["data"]["outstandingBalanceCents"], 0);
    assert_eq!(customer_body["data"]["totalPurchasesCents"], 0);
}

#[tokio::test]
async fn record_payment_after_deposit_pays_off_to_paid() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let mut payload = base_sale_payload();
    payload["customer"] = json!({ "customerKey": customer_key });
    payload["payment"]["isCredit"] = json!(true);
    payload["payment"]["amountReceivedCents"] = json!(50000);
    payload["payment"]["dueDate"] = json!("2099-01-01");
    payload["items"] = json!([{
        "name": "Credit Purchase",
        "unitPriceCents": 150000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (_, sale_body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    let invoice_key = sale_body["data"]["invoice"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let (status, _) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/payments"),
        Some(json!({ "amountCents": 100000, "paymentMethod": "cash" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (_, invoice_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/billing/invoices/{invoice_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(invoice_body["data"]["status"], "paid");

    let (_, customer_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/customers/{customer_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(customer_body["data"]["outstandingBalanceCents"], 0);
}

#[tokio::test]
async fn sales_and_invoice_payments_return_session_closing_during_shared_blind_count() {
    let app = common::spawn_app_isolated().await;
    let admin = crate::helpers::admin_token(&app.config);
    let staff = staff_token(&app.config);
    let (_customer_id, customer_key) = seed_customer(&app).await;

    let (status, profile_res) = send_authed(
        &app.router,
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({ "allowSharedUserSessions": true })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{profile_res}");

    let (status, open_res) = send_authed(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "term_bill_1", "openingFloatCents": 10_000 })),
        &staff,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{open_res}");
    let session_key = open_res["data"]["key"]
        .as_str()
        .expect("session key")
        .to_string();

    let mut credit_sale = base_sale_payload();
    credit_sale["customer"] = json!({ "customerKey": customer_key });
    credit_sale["payment"]["isCredit"] = json!(true);
    credit_sale["payment"]["amountReceivedCents"] = json!(0);
    credit_sale["payment"]["dueDate"] = json!("2099-01-01");
    credit_sale["items"] = json!([{
        "name": "Deferred Service",
        "unitPriceCents": 50_000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);

    let (status, sale_res) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(credit_sale),
        &staff,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sale_res}");
    let invoice_key = sale_res["data"]["invoice"]["key"]
        .as_str()
        .expect("invoice key")
        .to_string();

    // Enter Closing state via blind count
    let (status, bc_res) = send_authed(
        &app.router,
        "POST",
        &format!("/api/sessions/{session_key}/blind-count"),
        Some(json!({ "countedCashCents": 10_000 })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{bc_res}");

    let mut blocked_sale = base_sale_payload();
    blocked_sale["items"] = json!([{
        "name": "Blocked Cash Item",
        "unitPriceCents": 2_000,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "retail",
    }]);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(blocked_sale),
        &staff,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "SESSION_CLOSING");

    let (status, body) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/payments"),
        Some(json!({ "amountCents": 25_000, "paymentMethod": "cash" })),
        &staff,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "SESSION_CLOSING");

    let _ = app.mongo().drop().await;
}

#[tokio::test]
async fn complete_sale_charge_line_moves_no_stock_and_records_its_cost() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (product_id, product_key, price) = seed_product(&app).await;

    let mut payload = base_sale_payload();
    payload["items"] = json!([
        {
            "productKey": product_key,
            "sellingPriceCents": price,
            "quantity": 1,
            "discountCents": 0,
            "sourceType": "retail",
        },
        {
            "name": "  Delivery fee ",
            "unitPriceCents": 1500,
            "unitCostCents": 900,
            "costPayment": { "paidFrom": "already_paid" },
            "quantity": 2,
            "discountCents": 0,
            "sourceType": "charge",
        },
    ]);
    payload["payment"]["amountReceivedCents"] = json!(price + 3000);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let data = &body["data"];
    assert_eq!(data["warnings"], json!([]));
    assert_eq!(data["invoice"]["status"], "paid");
    assert_eq!(data["invoice"]["subtotalCents"], price + 3000);
    assert_eq!(data["invoice"]["totalCents"], price + 3000);

    let charge = &data["invoice"]["items"][1];
    assert_eq!(charge["sourceType"], "charge");
    assert_eq!(charge["name"], "Delivery fee", "the name is stored trimmed");
    assert_eq!(charge["totalCents"], 3000);
    assert!(charge["productKey"].is_null(), "a charge has no product");
    assert_eq!(charge["unitCostCents"], 900);
    assert_eq!(charge["batchAllocations"], json!([]));
    assert_eq!(charge["serialNumbers"], json!([]));

    let product = get_product(&app, &product_id).await;
    assert_eq!(
        product["stockQuantity"], 9,
        "only the retail line took stock; the charge took none"
    );
}

#[tokio::test]
async fn complete_sale_refuses_a_malformed_charge_line() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_, product_key, price) = seed_product(&app).await;

    let valid = json!({
        "name": "Setup fee",
        "unitPriceCents": 2500,
        "unitCostCents": 0,
        "quantity": 1,
        "discountCents": 0,
        "sourceType": "charge",
    });
    let paid = json!({ "paidFrom": "already_paid" });
    let cases = [
        ("no name", json!({ "name": null })),
        ("blank name", json!({ "name": "   " })),
        ("no price", json!({ "unitPriceCents": null })),
        ("a negative price", json!({ "unitPriceCents": -1 })),
        ("zero quantity", json!({ "quantity": 0 })),
        ("a product", json!({ "productKey": product_key })),
        ("a price tier", json!({ "sellingPriceCents": price })),
        ("a ticket", json!({ "sourceTicketKey": "rep_x" })),
        ("an employee", json!({ "assignedEmployeeName": "Nimal" })),
        ("serial numbers", json!({ "serialNumbers": ["SN-1"] })),
        ("no cost", json!({ "unitCostCents": null })),
        ("a negative cost", json!({ "unitCostCents": -1 })),
        ("a cost and no payment", json!({ "unitCostCents": 100 })),
        ("a payment and no cost", json!({ "costPayment": paid })),
        (
            "a name over 100 letters",
            json!({ "name": "a".repeat(101) }),
        ),
        (
            "a cost on a stock line",
            json!({ "sourceType": "retail", "productKey": product_key, "sellingPriceCents": price }),
        ),
    ];
    for (label, change) in cases {
        let mut item = valid.clone();
        for (field, value) in change.as_object().expect("the change is an object") {
            item[field] = value.clone();
        }
        let mut payload = base_sale_payload();
        payload["items"] = json!([item]);
        payload["payment"]["amountReceivedCents"] = json!(2500);
        let (status, body) = send_authed(
            &app.router,
            "POST",
            "/api/billing/sales",
            Some(payload),
            &token,
        )
        .await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "a charge with {label} must be refused: {body}"
        );
    }
}

/// The drawer movement is written in the invoice's transaction, which MongoDB only allows on a
/// replica set, so this runs against the real engine too.
#[tokio::test]
async fn complete_sale_saves_a_charge_cost_with_its_invoice() {
    let app = common::spawn_app_isolated().await;
    let token = admin_token(&app.config);
    let mut payload = base_sale_payload();
    payload["items"] = json!([
        {
            "name": "Mouse pad", "unitPriceCents": 500, "unitCostCents": 300,
            "costPayment": { "paidFrom": "drawer", "terminalId": "till-1" },
            "quantity": 1, "discountCents": 0, "sourceType": "charge",
        },
        {
            "name": "Courier", "unitPriceCents": 400, "unitCostCents": 200,
            "costPayment": { "paidFrom": "bank" },
            "quantity": 1, "discountCents": 0, "sourceType": "charge",
        },
    ]);
    payload["payment"]["amountReceivedCents"] = json!(900);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(payload),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    for (uri, list, amount) in [
        ("/api/sessions/movements", "movements", 300),
        ("/api/expenses?source=ledger", "expenses", 200),
    ] {
        let (status, body) = send_authed(&app.router, "GET", uri, None, &token).await;
        assert_eq!(status, StatusCode::OK, "Body: {body}");
        let rows = body["data"][list].as_array().expect("the value is a list");
        assert_eq!(rows.len(), 1, "{body}");
        assert_eq!(rows[0]["amountCents"], amount);
    }

    let _ = app.mongo().drop().await;
}
