//! The photocopy and print out order types, on SQLite and on a throwaway Atlas database: they
//! can be saved and changed, are found by name, take no frames, and are named (never shown as a
//! stored code) on the job slip, the ready alert, the reminder and the employee's earnings.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const JOBS: &str = "/api/print-jobs";

async fn send(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
    let request = common::on_loaded_job(&app.router, request).await;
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
    (status, String::from_utf8_lossy(&bytes).into_owned())
}

/// Sends a request that must succeed, and returns its `data`.
async fn ok(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> Value {
    let (status, text) = send(app, method, uri, body, token).await;
    assert!(status.is_success(), "{method} {uri}: {status} {text}");
    let mut answer: Value = serde_json::from_str(&text).expect("the body is JSON");
    answer["data"].take()
}

fn text(value: &Value) -> &str {
    value.as_str().expect("a text value")
}

fn order(customer: &str, job_type: &str, employee: &str) -> Value {
    json!({
        "advance": null, "customer": { "customerKey": customer },
        "assignment": { "assignedEmployeeId": employee, "splitType": "fixed", "splitValue": 100.0 },
        "jobType": job_type,
        "quantity": 20,
        "promisedReadyAt": simplebash_pos_backend::core::utils::shop_today().to_string(),
        "items": [{ "description": "Copies", "quantity": 20,
                    "source": { "type": "service", "unitPriceCents": 1000 },
                    "warranty": { "coverage": { "kind": "none" } } }],
    })
}

async fn found(app: &common::TestApp, search: &str, token: &str) -> Vec<String> {
    let list = ok(app, "GET", &format!("{JOBS}?search={search}"), None, token).await;
    let mut types: Vec<String> = list["printJobs"]
        .as_array()
        .expect("a list of jobs")
        .iter()
        .map(|job| text(&job["jobType"]).to_string())
        .collect();
    types.sort();
    types
}

async fn scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let admin = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let customer = common::register_customer(app, "Nimal Perera", "0771234567").await;
    let employee = ok(
        app,
        "POST",
        "/api/employees",
        Some(json!({
            "name": "Kamal", "phone": "0779999999", "role": "technician",
            "defaultSplitType": "fixed", "defaultSplitValue": 100.0,
        })),
        &admin,
    )
    .await;
    let employee = text(&employee["key"]);

    let copies = ok(
        app,
        "POST",
        JOBS,
        Some(order(&customer, "photo-copy", employee)),
        &admin,
    )
    .await;
    let prints = ok(
        app,
        "POST",
        JOBS,
        Some(order(&customer, "print-out", employee)),
        &admin,
    )
    .await;
    let mug = ok(
        app,
        "POST",
        JOBS,
        Some(order(&customer, "mug", employee)),
        &admin,
    )
    .await;
    assert_eq!(copies["jobType"], "photo-copy");
    assert_eq!(prints["jobType"], "print-out");

    assert_eq!(found(app, "photo%20copy", &admin).await, ["photo-copy"]);
    assert_eq!(found(app, "Print%20Outs", &admin).await, ["print-out"]);
    assert_eq!(found(app, "mug", &admin).await, ["mug"]);
    assert!(found(app, "poster", &admin).await.is_empty());

    // An order can be changed to one of them, and neither takes frames.
    let mug_uri = format!("{JOBS}/{}", text(&mug["id"]));
    let changed = ok(
        app,
        "PATCH",
        &mug_uri,
        Some(json!({ "jobType": "print-out" })),
        &admin,
    )
    .await;
    assert_eq!(changed["jobType"], "print-out");
    let frame = ok(
        app,
        "POST",
        "/api/print-frame-sizes",
        Some(json!({ "size": "8x10", "widthHundredthsInch": 100 })),
        &admin,
    )
    .await;
    let mut framed = order(&customer, "photo-copy", employee);
    framed["frames"] = json!([{ "frameSizeKey": frame["key"], "quantity": 1 }]);
    let (status, answer) = send(app, "POST", JOBS, Some(framed), &admin).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(
        answer.contains("Only a Photo & Framing job lists frames"),
        "{answer}"
    );

    let reminders = ok(app, "GET", "/api/reports/reminders?limit=100", None, &admin).await;
    let titles: Vec<&str> = reminders["reminders"]
        .as_array()
        .expect("a list of reminders")
        .iter()
        .map(|reminder| text(&reminder["title"]))
        .collect();
    assert!(titles.contains(&"Photo Copy x20"), "{titles:?}");
    assert!(titles.contains(&"Print Outs x20"), "{titles:?}");

    let copies_uri = format!("{JOBS}/{}", text(&copies["id"]));
    ok(
        app,
        "PATCH",
        &copies_uri,
        Some(json!({ "status": "ready" })),
        &admin,
    )
    .await;
    let notifications = ok(
        app,
        "GET",
        "/api/notifications?state=unread&limit=50",
        None,
        &admin,
    )
    .await;
    assert!(
        notifications
            .to_string()
            .contains("The Photo Copy order for Nimal Perera"),
        "{notifications}"
    );

    let slip = format!(
        "/api/job-receipts/document?jobs={}&paper=a5",
        text(&prints["key"])
    );
    let (status, pdf) = send(app, "GET", &slip, None, &admin).await;
    assert_eq!(status, StatusCode::OK, "{pdf}");
    assert!(pdf.contains("\"detail\":\"20 × Print Outs\""), "{pdf}");

    // The employee earns once the order is billed and handed back.
    ok(
        app,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Cashier Kamal" },
            "customer": { "customerKey": customer },
            "items": [{ "quantity": 1, "discountCents": 0, "sourceType": "print",
                        "sourceTicketKey": copies["key"], "handover": "now" }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false, "amountReceivedCents": 100_000 },
            "shopProfileSnapshot": { "tradingName": "Print Test Shop" },
        })),
        &admin,
    )
    .await;
    let earnings = ok(
        app,
        "GET",
        &format!("/api/reports/employee-commissions/{employee}/items"),
        None,
        &admin,
    )
    .await;
    assert_eq!(
        earnings["records"][0]["description"], "Photo Copy",
        "{earnings}"
    );
}

#[tokio::test]
async fn print_job_types_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn print_job_types_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo()
        .drop()
        .await
        .expect("the test database is dropped");
}
