//! "Other unpaid bills" on a printed invoice or receipt: only when the shop asks for it, only for a
//! customer who owes on another bill, and always with today's amounts. Runs on SQLite.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const A4: &str = "a4-invoice?design=current";
const RECEIPT: &str = "thermal-receipt?design=current&paperWidthMm=80";

async fn call(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Vec<u8>) {
    let token = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body reads");
    (status, bytes.to_vec())
}

async fn send(app: &common::TestApp, method: &str, uri: &str, body: Value) -> Value {
    let (status, bytes) = call(app, method, uri, Some(body)).await;
    let reply: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    assert_eq!(status, StatusCode::OK, "{uri}: {reply}");
    reply["data"].clone()
}

async fn print_unpaid_bills(app: &common::TestApp, on: bool) {
    let body = json!({ "printOutstandingBills": on });
    let saved = send(app, "PUT", "/api/settings/shop-profile", body).await;
    assert_eq!(saved["printOutstandingBills"], on);
}

/// Sells two screens of `unit_cents` on credit and answers the invoice's key and number.
async fn sell_on_credit(app: &common::TestApp, customer: &str, unit_cents: i64) -> (String, Value) {
    let sale = send(
        app,
        "POST",
        "/api/billing/sales",
        json!({
            "staff": { "cashierName": "Alice" },
            "customer": { "customerKey": customer },
            "items": [{
                "name": "Screen", "unitPriceCents": unit_cents, "quantity": 2,
                "discountCents": 0, "sourceType": "retail",
            }],
            "payment": {
                "paymentMethod": "cash", "advances": [], "isCredit": true,
                "dueDate": "2099-01-01", "amountReceivedCents": 0,
            },
            "shopProfileSnapshot": { "tradingName": "TechFix" },
        }),
    )
    .await;
    let invoice = &sale["invoice"];
    let key = invoice["key"].as_str().expect("the sale has a key");
    (key.to_string(), invoice["invoiceNumber"].clone())
}

/// The value of `field` in the data a print was drawn from, which the stand-in document-server
/// writes into the PDF.
async fn printed(app: &common::TestApp, invoice: &str, document: &str, field: &str) -> Value {
    let uri = format!("/api/billing/invoices/{invoice}/documents/{document}");
    let (status, bytes) = call(app, "GET", &uri, None).await;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert_eq!(status, StatusCode::OK, "{text}");
    let Some((_, rest)) = text.split_once(&format!("\"{field}\":")) else {
        return Value::Null;
    };
    serde_json::Deserializer::from_str(rest)
        .into_iter()
        .next()
        .expect("the field has a value")
        .expect("the value is JSON")
}

fn numbers(outstanding: &Value) -> Vec<Value> {
    outstanding["bills"]
        .as_array()
        .expect("the block lists bills")
        .iter()
        .map(|bill| bill["invoiceNumber"].clone())
        .collect()
}

#[tokio::test]
async fn a_bill_lists_the_customers_other_unpaid_bills_once_the_shop_asks() {
    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let customer = common::register_customer(&app, "Nimal Perera", "0771234567").await;
    let other_customer = common::register_customer(&app, "Kasun Silva", "0777654321").await;
    let (first, first_number) = sell_on_credit(&app, &customer, 5_000).await;
    let (second, second_number) = sell_on_credit(&app, &customer, 1_000).await;
    let (third, third_number) = sell_on_credit(&app, &customer, 500).await;
    let (alone, _) = sell_on_credit(&app, &other_customer, 700).await;

    assert_eq!(printed(&app, &third, A4, "outstanding").await, Value::Null);

    print_unpaid_bills(&app, true).await;
    for document in [A4, RECEIPT] {
        let block = printed(&app, &third, document, "outstanding").await;
        assert_eq!(
            numbers(&block),
            [first_number.clone(), second_number.clone()]
        );
        assert_eq!(block["otherBalanceDueCents"], 12_000);
        assert_eq!(
            block["thisBalanceDueCents"],
            printed(&app, &third, document, "balanceDueCents").await
        );
        assert_eq!(block["totalOutstandingCents"], 13_000);
        assert_eq!(
            printed(&app, &alone, document, "outstanding").await,
            Value::Null,
            "nothing else is owed"
        );
    }

    // An old bill printed again counts the newer ones.
    let block = printed(&app, &first, A4, "outstanding").await;
    assert_eq!(
        numbers(&block),
        [second_number.clone(), third_number.clone()]
    );
    assert_eq!(block["totalOutstandingCents"], 13_000);

    // A payment and a return on another bill show on the next print.
    send(
        &app,
        "POST",
        &format!("/api/billing/invoices/{first}/payments"),
        json!({ "amountCents": 2_000, "paymentMethod": "cash" }),
    )
    .await;
    send(
        &app,
        "POST",
        "/api/billing/credit-notes",
        json!({
            "invoiceKey": first, "paymentMethod": "cash",
            "returnedItems": [{ "name": "Screen", "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
        }),
    )
    .await;
    let block = printed(&app, &third, A4, "outstanding").await;
    let bill = &block["bills"][0];
    let cents = |field: &str| bill[field].as_i64().expect("an amount in cents");
    assert!(cents("returnedCents") > 0, "{bill}");
    assert_eq!(
        cents("totalCents") - cents("paidCents") - cents("returnedCents"),
        cents("balanceDueCents"),
        "{bill}"
    );

    // A voided bill is owed by nobody: it leaves the others' lists and prints none itself.
    send(
        &app,
        "POST",
        &format!("/api/billing/invoices/{second}/void"),
        json!({ "reason": "Entered twice" }),
    )
    .await;
    let block = printed(&app, &third, A4, "outstanding").await;
    assert_eq!(numbers(&block), std::slice::from_ref(&first_number));
    assert_eq!(printed(&app, &second, A4, "outstanding").await, Value::Null);

    // The bill still prints when the customer's record is gone.
    let Db::Sqlite(pool) = &app.db_handle else {
        panic!("this test runs on SQLite");
    };
    sqlx::query("DELETE FROM customers WHERE key = ?")
        .bind(&customer)
        .execute(pool)
        .await
        .expect("the customer is removed");
    let block = printed(&app, &third, RECEIPT, "outstanding").await;
    assert_eq!(numbers(&block), [first_number]);

    print_unpaid_bills(&app, false).await;
    assert_eq!(printed(&app, &third, A4, "outstanding").await, Value::Null);
}

#[tokio::test]
async fn a_walk_ins_bill_prints_no_unpaid_bills() {
    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let customer = common::register_customer(&app, "Nimal Perera", "0771234567").await;
    sell_on_credit(&app, &customer, 5_000).await;
    print_unpaid_bills(&app, true).await;
    let sale = send(
        &app,
        "POST",
        "/api/billing/sales",
        json!({
            "staff": { "cashierName": "Alice" },
            "items": [{
                "name": "Cable", "unitPriceCents": 1_000, "quantity": 1,
                "discountCents": 0, "sourceType": "retail",
            }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "TechFix" },
        }),
    )
    .await;
    let invoice = sale["invoice"]["key"].as_str().expect("the sale has a key");
    assert_eq!(printed(&app, invoice, A4, "outstanding").await, Value::Null);
}
