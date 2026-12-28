//! The combined Jobs list, on SQLite and on a throwaway Atlas database: repairs and print jobs in
//! one newest-change-first order, every filter, paging, the page cap and the stats.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn send(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> (StatusCode, Value) {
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
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|err| {
            panic!(
                "{method} {uri} answered {status} with {:?}: {err}",
                String::from_utf8_lossy(&bytes)
            )
        })
    };
    (status, json)
}

async fn ok(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> Value {
    let (status, answer) = send(app, method, uri, body, token).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

/// The keys on one page of a list, sorted.
/// The keys of one page, in the order the list gave them.
fn order(page: &Value) -> Vec<String> {
    page["jobs"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|row| text(&row["job"]["key"]))
        .collect()
}

async fn list(app: &common::TestApp, token: &str, query: &str) -> Value {
    ok(app, "GET", &format!("/api/jobs?{query}"), None, token).await
}

async fn refused(app: &common::TestApp, token: &str, query: &str) -> Value {
    let (status, body) = send(app, "GET", &format!("/api/jobs?{query}"), None, token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
    body
}

/// Creates a job and waits a moment, so each has its own `updated_at`.
async fn make(app: &common::TestApp, token: &str, path: &str, body: Value) -> String {
    let job = ok(app, "POST", path, Some(body), token).await;
    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    text(&job["key"])
}

async fn scenario(app: &common::TestApp) {
    let token = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let nimal = common::register_customer(app, "Nimal Perera", "0771234567").await;
    let kamal = common::register_customer(app, "Kamal Silva", "0779999999").await;
    let technician = ok(
        app,
        "POST",
        "/api/employees",
        Some(json!({
            "name": "Sunil", "phone": "0712223334", "role": "technician",
            "defaultSplitType": "percentage", "defaultSplitValue": 10.0,
        })),
        &token,
    )
    .await;
    let technician = text(&technician["key"]);

    let repair = |customer: &str, model: &str, status: &str, promised: &str, who: Option<&str>| {
        json!({ "advance": null, "customer": { "customerKey": customer }, "deviceModel": model,
                "issueDescription": "Broken", "status": status,
                "items": [{ "description": "Fix", "laborCents": 2500,
                            "warranty": { "coverage": { "kind": "none" } } }],
                "promisedReadyAt": promised, "assignment": { "assignedEmployeeId": who } })
    };
    let print = |customer: &str, status: &str, promised: &str| {
        json!({ "advance": null, "customer": { "customerKey": customer }, "jobType": "mug", "quantity": 2,
                "status": status, "promisedReadyAt": promised,
                "items": [{ "description": "Print", "quantity": 1,
                            "source": { "type": "service", "unitPriceCents": 24000 },
                            "warranty": { "coverage": { "kind": "none" } } }] })
    };
    // Oldest first; the list must give them back newest first.
    let r1 = make(
        app,
        &token,
        "/api/repairs",
        repair(
            &nimal,
            "Galaxy A15",
            "received",
            "2000-01-01",
            Some(&technician),
        ),
    )
    .await;
    let p1 = make(
        app,
        &token,
        "/api/print-jobs",
        print(&nimal, "received", "2999-12-31"),
    )
    .await;
    let r2 = make(
        app,
        &token,
        "/api/repairs",
        repair(&nimal, "Zenfone 9", "ready", "2999-12-31", None),
    )
    .await;
    let p2 = make(
        app,
        &token,
        "/api/print-jobs",
        print(&kamal, "ready", "2000-01-01"),
    )
    .await;
    let r3 = make(
        app,
        &token,
        "/api/repairs",
        repair(&kamal, "Pixel 7", "cancelled", "2000-01-01", None),
    )
    .await;

    let all = list(app, &token, "").await;
    assert_eq!(
        order(&all),
        [
            r3.as_str(),
            p2.as_str(),
            r2.as_str(),
            p1.as_str(),
            r1.as_str()
        ],
        "{all}"
    );
    assert_eq!(all["total"], 5);
    assert_eq!(all["jobs"][0]["kind"], "repair");
    assert_eq!(all["jobs"][1]["kind"], "print_job");

    assert_eq!(
        order(&list(app, &token, "kind=repair").await),
        [r3.as_str(), r2.as_str(), r1.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "kind=print_job").await),
        [p2.as_str(), p1.as_str()]
    );

    // Stages: open is what the shop still works on, so neither the ready nor the cancelled ones;
    // overdue is open with a past promised day, so the ready print job promised in 2000 is not.
    assert_eq!(
        order(&list(app, &token, "stage=open").await),
        [p1.as_str(), r1.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "stage=overdue").await),
        [r1.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "stage=ready").await),
        [p2.as_str(), r2.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "stage=received").await),
        [p1.as_str(), r1.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "stage=cancelled").await),
        [r3.as_str()]
    );
    assert_eq!(list(app, &token, "stage=delivered").await["total"], 0);
    assert_eq!(list(app, &token, "stage=diagnosing").await["total"], 0);
    assert_eq!(
        order(&list(app, &token, "stage=overdue&kind=repair").await),
        [r1.as_str()]
    );

    // Each filter on its own stored field (SQLite drops a key it does not know, silently).
    let who = list(app, &token, &format!("assignedEmployeeId={technician}")).await;
    assert_eq!(order(&who), [r1.as_str()], "{who}");
    assert_eq!(
        order(&list(app, &token, &format!("customerKey={kamal}")).await),
        [r3.as_str(), p2.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "search=zenfone").await),
        [r2.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "search=mug").await),
        [p2.as_str(), p1.as_str()]
    );
    // A ticket number may be typed short; digits inside other words are only text. No device is
    // called "galaxy 3", and REP-000003 is not an answer to it.
    assert_eq!(
        order(&list(app, &token, "search=rep-3").await),
        [r3.as_str()]
    );
    assert_eq!(
        order(&list(app, &token, "search=PRN-2").await),
        [p2.as_str()]
    );
    assert_eq!(list(app, &token, "search=galaxy%203").await["total"], 0);
    assert_eq!(list(app, &token, "datePreset=today").await["total"], 5);
    assert_eq!(
        list(app, &token, "search=nothing-like-this").await["total"],
        0
    );

    // Paging walks the same order as one big page.
    let mut walked = Vec::new();
    for page in 1..=3 {
        let one = list(app, &token, &format!("limit=2&page={page}")).await;
        assert_eq!(one["totalPages"], 3, "{one}");
        walked.extend(order(&one));
    }
    assert_eq!(walked, order(&all));

    // The list reaches 1000 jobs deep and says so plainly beyond that.
    list(app, &token, "limit=100&page=10").await;
    let deep = refused(app, &token, "limit=100&page=11").await;
    assert_eq!(deep["code"], "JOBS_PAGE_TOO_DEEP", "{deep}");
    refused(app, &token, "limit=1&page=1001").await;
    // A blank key is a mistake, not "every job".
    for blank in ["assignedEmployeeId=", "customerKey=%20"] {
        refused(app, &token, blank).await;
    }

    let stats = ok(app, "GET", "/api/jobs/stats", None, &token).await;
    assert_eq!(stats["todayJobCount"], 5, "{stats}");
    assert_eq!(stats["openJobCount"], 2, "{stats}");
    assert_eq!(stats["overdueJobCount"], 1, "{stats}");
    assert_eq!(stats["readyJobCount"], 2, "{stats}");
    let repairs = ok(app, "GET", "/api/jobs/stats?kind=repair", None, &token).await;
    assert_eq!(repairs["openJobCount"], 1, "{repairs}");
    assert_eq!(repairs["overdueJobCount"], 1, "{repairs}");
    assert_eq!(repairs["readyJobCount"], 1, "{repairs}");

    // The dashboard agrees: the late job still being worked on is a reminder, the late job that is
    // ready is only waiting for its customer.
    let reminders = ok(app, "GET", "/api/reports/reminders?limit=100", None, &token).await;
    let reminded: Vec<&str> = reminders["reminders"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|entry| entry["key"].as_str().expect("a key"))
        .collect();
    assert_eq!(reminded, [r1.as_str()], "{reminders}");
    let pulse = ok(app, "GET", "/api/reports/dashboard-pulse", None, &token).await;
    assert_eq!(pulse["readyRepairsCount"], 1, "{pulse}");
    assert_eq!(pulse["readyPrintJobsCount"], 1, "{pulse}");
    assert_eq!(pulse["uncollectedReadyValueCents"], 2500 + 24000, "{pulse}");
    let waiting = &pulse["readyPrintJobs"][0];
    assert_eq!(waiting["jobType"], "mug", "{pulse}");
    assert_eq!(waiting["quantity"], 2, "{pulse}");
    assert_eq!(waiting["customerName"], "Kamal Silva", "{pulse}");
}

#[tokio::test]
async fn jobs_list_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn jobs_list_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
