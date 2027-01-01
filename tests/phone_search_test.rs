//! Every list that searches phone numbers finds one however it was typed and however it is stored,
//! on SQLite and on a throwaway Atlas database.

mod common;

use axum::body::Body;
use axum::http::Request;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

/// How the number is stored on the records, and ways a person may look for it.
const STORED: [&str; 3] = ["0766665142", "076 666 5142", "+94766665142"];
const FINDS: [&str; 7] = [
    "0766665142",
    "076%20666%205142",
    "076-666-5142",
    "%2B94%2076%20666%205142",
    "766665142",
    "666%205142",
    "6665142",
];

async fn send(app: &common::TestApp, method: &str, uri: &str, body: Option<Value>) -> Value {
    let token = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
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
    let answer: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

/// How many rows of the list at `uri` (its array is `rows`) match the search.
async fn found(app: &common::TestApp, uri: &str, rows: &str, search: &str) -> usize {
    let list = send(app, "GET", &format!("{uri}search={search}"), None).await;
    list[rows]
        .as_array()
        .unwrap_or_else(|| panic!("{uri} has no {rows}: {list}"))
        .len()
}

/// One customer, supplier, employee, quotation, bill, repair and print job with this phone.
async fn records_with(app: &common::TestApp, name: &str, phone: &str) {
    let customer = common::register_customer(app, name, phone).await;
    let writes = [
        (
            "/api/suppliers",
            json!({ "name": format!("{name} Traders"), "address": "Colombo",
                    "contactPersons": [{ "name": name, "phoneNumbers": [phone] }],
                    "suppliedCategories": ["Displays"] }),
        ),
        (
            "/api/employees",
            json!({ "name": name, "phone": phone, "role": "technician",
                    "defaultSplitType": "percentage", "defaultSplitValue": 10.0 }),
        ),
        (
            "/api/quotations",
            json!({ "customer": { "customerName": name, "customerPhone": phone },
                    "items": [{ "name": "Screen", "unitPriceCents": 10000, "quantity": 1 }],
                    "validUntil": "2099-01-01", "preparedBy": "Kamal" }),
        ),
        (
            "/api/billing/sales",
            json!({ "staff": { "cashierName": "Alice" },
                    "customer": { "customerKey": customer },
                    "items": [{ "name": "Screen", "unitPriceCents": 5000, "quantity": 1,
                                "discountCents": 0, "sourceType": "retail" }],
                    "payment": { "paymentMethod": "cash", "advances": [], "isCredit": true,
                                 "dueDate": "2099-01-01", "amountReceivedCents": 0 },
                    "shopProfileSnapshot": { "tradingName": "TechFix" } }),
        ),
        (
            "/api/repairs",
            json!({ "advance": null, "customer": { "customerKey": customer },
                    "deviceModel": "Zenfone", "issueDescription": "Broken", "status": "received",
                    "items": [], "promisedReadyAt": "2099-01-01",
                    "assignment": { "assignedEmployeeId": null } }),
        ),
        (
            "/api/print-jobs",
            json!({ "advance": null, "customer": { "customerKey": customer }, "jobType": "mug",
                    "quantity": 1, "status": "received", "promisedReadyAt": "2099-01-01",
                    "items": [] }),
        ),
    ];
    for (uri, body) in writes {
        send(app, "POST", uri, Some(body)).await;
    }
}

const LISTS: [(&str, &str, usize); 7] = [
    ("/api/customers?", "customers", 1),
    ("/api/suppliers?", "suppliers", 1),
    ("/api/employees?", "employees", 1),
    ("/api/quotations?", "quotations", 1),
    ("/api/billing/invoices?", "invoices", 1),
    ("/api/reports/outstanding?", "invoices", 1),
    ("/api/jobs?", "jobs", 2),
];

async fn scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    for (name, phone) in ["Nimal", "Kamal", "Sunil"].into_iter().zip(STORED) {
        records_with(app, name, phone).await;
    }
    records_with(app, "Asha 5142", "0771234567").await;

    for (uri, rows, each) in LISTS {
        for search in FINDS {
            // "5142" is also in a name, but none of these searches is only that.
            assert_eq!(
                found(app, uri, rows, search).await,
                STORED.len() * each,
                "{uri} searched for {search}"
            );
        }
        // The end of the number is in three phones and in one name.
        assert_eq!(found(app, uri, rows, "5142").await, 4 * each, "{uri}");
        // Words are still searched as words, and no number answers to them.
        assert_eq!(found(app, uri, rows, "asha").await, each, "{uri}");
        assert_eq!(found(app, uri, rows, "asha%205142").await, each, "{uri}");
        assert_eq!(found(app, uri, rows, "076%20666%209999").await, 0, "{uri}");
        assert_eq!(found(app, uri, rows, "phone%200766665142").await, 0);
    }
}

#[tokio::test]
async fn phone_search_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn phone_search_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
