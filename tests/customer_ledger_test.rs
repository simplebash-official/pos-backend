//! One customer's history (`/api/customers/{id}/ledger`) on SQLite and on a throwaway Atlas
//! database: the balance, the bills, what happened with the balance after each, the payments and
//! the items kept. `ReturnBalances` checks the same balance over every kind of return.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

struct Shop<'a> {
    app: &'a common::TestApp,
    token: String,
}

impl Shop<'_> {
    async fn call(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json");
        if !self.token.is_empty() {
            request = request.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let response = self
            .app
            .router
            .clone()
            .oneshot(
                request
                    .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                    .expect("the request is well formed"),
            )
            .await
            .expect("the app answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the answer is read");
        // A refused query is answered in plain text.
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn ok(&self, method: &str, uri: &str, body: Option<Value>) -> Value {
        let (status, reply) = self.call(method, uri, body).await;
        assert_eq!(status, StatusCode::OK, "{method} {uri}: {reply}");
        reply["data"].clone()
    }

    async fn sell(&self, customer: Value, items: Value, due_date: Option<&str>) -> String {
        let sold = self
            .ok(
                "POST",
                "/api/billing/sales",
                Some(json!({
                    "staff": { "cashierName": "Alice" },
                    "customer": customer,
                    "items": items,
                    "payment": {
                        "paymentMethod": "cash", "advances": [], "isCredit": due_date.is_some(),
                        "dueDate": due_date,
                        "amountReceivedCents": if due_date.is_some() { 0 } else { 100_000 },
                    },
                    "shopProfileSnapshot": { "tradingName": "Tech Shop" },
                })),
            )
            .await;
        text(&sold["invoice"]["key"])
    }
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn line(name: &str, price_cents: i64, quantity: i64) -> Value {
    json!({ "name": name, "unitPriceCents": price_cents, "quantity": quantity,
            "discountCents": 0, "sourceType": "retail" })
}

/// The given fields of every row, in order.
fn columns(page: &Value, fields: &[&str]) -> Vec<Vec<Value>> {
    page["items"]
        .as_array()
        .expect("a page has items")
        .iter()
        .map(|row| fields.iter().map(|field| row[*field].clone()).collect())
        .collect()
}

async fn scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let shop = Shop {
        app,
        token: common::mint_token(
            &app.config,
            Some(Role::Admin),
            roles::default_permissions(Role::Admin),
        ),
    };
    let customer_key = common::register_customer(app, "Nimal Perera", "0771234567").await;
    let other_key = common::register_customer(app, "Sunil Silva", "0777654321").await;
    let nimal = json!({ "customerKey": customer_key });
    let ledger = format!("/api/customers/{customer_key}/ledger");

    // Nobody has bought anything yet.
    assert_eq!(
        shop.ok("GET", &ledger, None).await,
        json!({ "balanceDueCents": 0, "overdueCents": 0, "unpaidBillCount": 0 })
    );
    let nothing = shop.ok("GET", &format!("{ledger}/activity"), None).await;
    assert_eq!(
        nothing,
        json!({ "items": [], "total": 0, "page": 1, "limit": 20 })
    );

    // Three credit bills, a till sale, and someone else's bill that must never show.
    let late = shop
        .sell(
            nimal.clone(),
            json!([line("Cable", 1_000, 12)]),
            Some("2026-01-05"),
        )
        .await;
    let later = shop
        .sell(
            nimal.clone(),
            json!([line("Mouse", 3_000, 1)]),
            Some("2099-02-01"),
        )
        .await;
    let soon = shop
        .sell(
            nimal.clone(),
            json!([line("Cable", 1_200, 1)]),
            Some("2099-01-01"),
        )
        .await;
    let till = shop
        .sell(nimal.clone(), json!([line("Pen", 50, 2)]), None)
        .await;
    let desk = shop
        .sell(
            json!({ "customerKey": other_key }),
            json!([line("Desk", 9_000, 1), line("Lamp", 500, 1)]),
            Some("2026-01-05"),
        )
        .await;

    // The late bill: 2 returned, 4,000 paid, so 6,000 is left.
    shop.ok(
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": late, "paymentMethod": "cash",
            "returnedItems": [{ "name": "Cable", "quantity": 2,
                                "condition": "resalable", "reason": "defective" }],
        })),
    )
    .await;
    shop.ok(
        "POST",
        &format!("/api/billing/invoices/{late}/payments"),
        Some(json!({ "amountCents": 4_000, "paymentMethod": "card" })),
    )
    .await;
    // The later bill was a mistake.
    shop.ok(
        "POST",
        &format!("/api/billing/invoices/{later}/void"),
        Some(json!({ "reason": "Entered twice" })),
    )
    .await;

    assert_eq!(
        shop.ok("GET", &ledger, None).await,
        json!({ "balanceDueCents": 7_200, "overdueCents": 6_000, "unpaidBillCount": 2,
                "nextDueDate": "2099-01-01" })
    );

    let unpaid = shop
        .ok("GET", &format!("{ledger}/bills?view=unpaid"), None)
        .await;
    assert_eq!(
        columns(
            &unpaid,
            &[
                "invoiceKey",
                "status",
                "isOverdue",
                "totalCents",
                "paidCents",
                "returnedCents",
                "balanceDueCents",
            ],
        ),
        [
            json!([late, "partially_paid", true, 12_000, 4_000, 2_000, 6_000]),
            json!([soon, "pending", false, 1_200, 0, 0, 1_200]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );
    let all = shop
        .ok("GET", &format!("{ledger}/bills?view=all"), None)
        .await;
    assert_eq!(
        columns(&all, &["invoiceKey", "status", "balanceDueCents"]),
        [
            json!([till, "paid", 0]),
            json!([soon, "pending", 1_200]),
            json!([later, "voided", 0]),
            json!([late, "partially_paid", 6_000]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );
    let second = shop
        .ok(
            "GET",
            &format!("{ledger}/bills?view=all&page=2&limit=3"),
            None,
        )
        .await;
    assert_eq!(columns(&second, &["invoiceKey"]), [[json!(late)]]);
    assert_eq!(second["total"], 4);

    let activity = shop.ok("GET", &format!("{ledger}/activity"), None).await;
    assert_eq!(
        columns(
            &activity,
            &[
                "kind",
                "invoiceKey",
                "isVoided",
                "amountCents",
                "effectCents",
                "balanceAfterCents",
            ],
        ),
        [
            json!(["payment", late, false, 4_000, -4_000, 7_200]),
            json!(["return", late, false, 2_000, -2_000, 11_200]),
            json!(["bill", till, false, 100, 0, 13_200]),
            json!(["bill", soon, false, 1_200, 1_200, 13_200]),
            json!(["bill", later, true, 3_000, 0, 12_000]),
            json!(["bill", late, false, 12_000, 12_000, 12_000]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );

    // What each row was for: the bill's lines, the goods brought back, nothing on a payment.
    assert_eq!(
        columns(&all, &["itemNames"]),
        [["Pen"], ["Cable"], ["Mouse"], ["Cable"]].map(|names| vec![json!(names)])
    );
    assert_eq!(
        columns(&activity, &["kind", "itemNames"]),
        [
            json!(["payment", []]),
            json!(["return", ["Cable"]]),
            json!(["bill", ["Pen"]]),
            json!(["bill", ["Cable"]]),
            json!(["bill", ["Mouse"]]),
            json!(["bill", ["Cable"]]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );
    // An exchange names what came back, then what was given for it.
    shop.ok(
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": desk, "paymentMethod": "cash",
            "returnedItems": [{ "name": "Desk", "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
            "exchangeItems": [line("Table", 9_000, 1)],
        })),
    )
    .await;
    let exchanged = shop
        .ok(
            "GET",
            &format!("/api/customers/{other_key}/ledger/activity"),
            None,
        )
        .await;
    assert_eq!(
        columns(&exchanged, &["kind", "itemNames"]),
        [
            json!(["return", ["Desk", "Table"]]),
            json!(["bill", ["Desk", "Lamp"]]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );

    let payments = shop.ok("GET", &format!("{ledger}/payments"), None).await;
    assert_eq!(
        columns(&payments, &["invoiceKey", "paymentMethod", "amountCents"]),
        [json!([late, "card", 4_000]), json!([till, "cash", 100])]
            .map(|row| row.as_array().expect("a row").clone())
    );

    // 12 + 1 cables less 2 returned; the voided mouse was never theirs.
    let items = shop.ok("GET", &format!("{ledger}/items"), None).await;
    assert_eq!(
        columns(
            &items,
            &["name", "quantity", "lastUnitPriceCents", "lastInvoiceKey"],
        ),
        [
            json!(["Pen", 2, 50, till]),
            json!(["Cable", 11, 1_200, soon]),
        ]
        .map(|row| row.as_array().expect("a row").clone())
    );

    // Quotations narrow to one customer the same way.
    for (key, name) in [(&customer_key, "Nimal Perera"), (&other_key, "Sunil Silva")] {
        shop.ok(
            "POST",
            "/api/quotations",
            Some(json!({
                "customer": { "customerKey": key, "customerName": name },
                "validUntil": "2099-01-01",
                "items": [{ "name": "Mouse", "unitPriceCents": 3_000, "quantity": 1,
                            "discountCents": 0 }],
            })),
        )
        .await;
    }
    let quotations = shop
        .ok(
            "GET",
            &format!("/api/quotations?customerKey={customer_key}"),
            None,
        )
        .await;
    assert_eq!(quotations["total"], 1, "{quotations}");
    assert_eq!(quotations["quotations"][0]["customerName"], "Nimal Perera");

    // Refusals: no such customer, no such view, no view, nobody signed in.
    for path in ["", "/activity", "/bills?view=all", "/payments", "/items"] {
        let (status, reply) = shop
            .call(
                "GET",
                &format!("/api/customers/cust_gone/ledger{path}"),
                None,
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {reply}");
        assert_eq!(reply["code"], "CUSTOMER_NOT_FOUND");
    }
    for query in ["/bills", "/bills?view=some"] {
        let (status, _) = shop.call("GET", &format!("{ledger}{query}"), None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    let nobody = Shop {
        app,
        token: String::new(),
    };
    let (status, _) = nobody.call("GET", &ledger, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn customer_ledger_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn customer_ledger_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo()
        .drop()
        .await
        .expect("the test database is dropped");
}
