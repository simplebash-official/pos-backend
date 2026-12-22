//! An advance taken while a repair or print job is created: the job, the advance, the shift's
//! cash counter and the drawer are saved together, and every refusal saves none of them.

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

use crate::common;
use crate::common::TestApp;
use crate::helpers::{mint_token_for, send_authed, send_authed_with_device};

/// The two kinds of job: its route and the `job.kind` an advance for it carries.
const JOB_KINDS: [(&str, &str); 2] = [("/api/repairs", "repair"), ("/api/print-jobs", "print_job")];

fn job_body(uri: &str, customer: &str, advance: Value) -> Value {
    let mut body = if uri == "/api/repairs" {
        json!({
            "customer": { "customerKey": customer },
            "deviceModel": "iPhone 14",
            "issueDescription": "Cracked screen",
            "items": [],
        })
    } else {
        json!({
            "customer": { "customerKey": customer },
            "jobType": "t-shirt",
            "quantity": 2,
            "items": [],
        })
    };
    body["advance"] = advance;
    body
}

async fn post(app: &TestApp, token: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    send_authed(&app.router, "POST", uri, Some(body), token).await
}

async fn read(app: &TestApp, token: &str, uri: &str) -> Value {
    let (status, body) = send_authed(&app.router, "GET", uri, None, token).await;
    assert_eq!(status, StatusCode::OK, "{uri}: {body}");
    body["data"].clone()
}

/// What a refused request must leave unchanged: jobs of both kinds, advances and the drawer.
async fn written(app: &TestApp, token: &str) -> (Value, Value, Value, Value) {
    (
        read(app, token, "/api/repairs").await["total"].clone(),
        read(app, token, "/api/print-jobs").await["total"].clone(),
        read(app, token, "/api/advances").await["total"].clone(),
        read(app, token, "/api/sessions/drawer-state").await["currentBalanceCents"].clone(),
    )
}

async fn refused(app: &TestApp, token: &str, uri: &str, body: Value, status: StatusCode) -> Value {
    let before = written(app, token).await;
    let (actual, answer) = post(app, token, uri, body).await;
    assert_eq!(actual, status, "{uri}: {answer}");
    assert_eq!(
        written(app, token).await,
        before,
        "{uri} wrote something: {answer}"
    );
    answer
}

/// A body the server cannot read is answered in plain text, so only the status is checked.
async fn assert_unreadable(app: &TestApp, token: &str, uri: &str, body: Value) {
    let before = written(app, token).await;
    let request = Request::post(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("a response");
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY, "{uri}");
    assert_eq!(written(app, token).await, before, "{uri} wrote something");
}

async fn scenario(app: &TestApp) {
    let customer = common::register_customer(app, "Intake Payer", "0779876543").await;
    let user = format!("intake_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let token = mint_token_for(
        &app.config,
        &user,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    );
    let cash = json!({ "amountCents": 200_000, "paymentMethod": "cash" });
    let online = json!({ "amountCents": 30_000, "paymentMethod": "online", "reference": "TRF-7" });
    let card = json!({ "amountCents": 40_000, "paymentMethod": "card", "cardLast4": "4242" });

    // No shift: cash and card are refused with nothing saved; online is taken.
    for (uri, _) in JOB_KINDS {
        for payment in [&cash, &card] {
            let body = job_body(uri, &customer, payment.clone());
            let answer = refused(app, &token, uri, body, StatusCode::CONFLICT).await;
            assert_eq!(answer["code"], "NO_ACTIVE_SESSION");
        }
    }
    let (status, job) = post(
        app,
        &token,
        JOB_KINDS[0].0,
        job_body(JOB_KINDS[0].0, &customer, online.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert!(job["data"]["advance"].get("sessionKey").is_none());

    let (status, shift) = send_authed_with_device(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "intake-till", "openingFloatCents": 100_000 })),
        &token,
        Some("intake-till"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{shift}");
    let shift_key = shift["data"]["key"].as_str().expect("a key").to_string();

    // Each kind of job with each method: one advance, linked to the job just made.
    let mut drawer_cents = 100_000;
    for (uri, kind) in JOB_KINDS {
        for payment in [&cash, &card, &online] {
            let (status, job) =
                post(app, &token, uri, job_body(uri, &customer, payment.clone())).await;
            assert_eq!(status, StatusCode::OK, "{job}");
            let data = &job["data"];
            let advance = &data["advance"];
            assert_eq!(advance["amountCents"], payment["amountCents"]);
            assert_eq!(advance["paymentMethod"], payment["paymentMethod"]);
            assert_eq!(advance["status"], "held");
            assert_eq!(advance["customerKey"], customer.as_str());
            assert_eq!(advance["job"]["kind"], kind);
            assert_eq!(advance["job"]["key"], data["key"]);
            assert_eq!(advance["job"]["ticketNumber"], data["ticketNumber"]);
            assert_eq!(advance["sessionKey"], shift_key.as_str());
            if payment["paymentMethod"] == "cash" {
                drawer_cents += 200_000;
            }
            let job_key = data["key"].as_str().expect("a key");
            let listed = read(app, &token, &format!("/api/advances?jobKey={job_key}")).await;
            assert_eq!(listed["total"], 1, "{listed}");
        }
    }
    let drawer = read(app, &token, "/api/sessions/drawer-state").await;
    assert_eq!(drawer["currentBalanceCents"], drawer_cents);
    let session = read(app, &token, &format!("/api/sessions/{shift_key}")).await;
    assert_eq!(session["totalCashAdvancesCents"], 400_000);

    let without_receive: Vec<&str> = roles::default_permissions(Role::Staff)
        .iter()
        .copied()
        .filter(|p| *p != "advances:receive")
        .collect();
    let no_receive = mint_token_for(&app.config, &user, Some(Role::Staff), &without_receive);

    for (uri, _) in JOB_KINDS {
        // `advance` must be said, and `null` is a job alone.
        let mut unsaid = job_body(uri, &customer, Value::Null);
        unsaid.as_object_mut().expect("an object").remove("advance");
        assert_unreadable(app, &token, uri, unsaid).await;
        let (status, job) = post(app, &token, uri, job_body(uri, &customer, Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{job}");
        assert_eq!(job["data"].get("advance"), Some(&Value::Null));

        for invalid in [
            json!({ "amountCents": 0, "paymentMethod": "cash" }),
            json!({ "amountCents": 100, "paymentMethod": "cash", "reference": "R" }),
            json!({ "amountCents": 100, "paymentMethod": "card" }),
            json!({ "amountCents": 100, "paymentMethod": "online" }),
        ] {
            let body = job_body(uri, &customer, invalid);
            refused(app, &token, uri, body, StatusCode::BAD_REQUEST).await;
        }

        let mut cancelled = job_body(uri, &customer, cash.clone());
        cancelled["status"] = json!("cancelled");
        let answer = refused(app, &token, uri, cancelled, StatusCode::CONFLICT).await;
        assert_eq!(answer["code"], "ADVANCE_JOB_CLOSED");

        // Without the permission the job alone is still allowed.
        let before = written(app, &token).await;
        let (status, body) = post(
            app,
            &no_receive,
            uri,
            job_body(uri, &customer, cash.clone()),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(written(app, &token).await, before);
        let (status, body) =
            post(app, &no_receive, uri, job_body(uri, &customer, Value::Null)).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // A shift being counted takes no money.
    let (status, body) = send_authed_with_device(
        &app.router,
        "POST",
        &format!("/api/sessions/{shift_key}/blind-count"),
        Some(json!({ "countedCashCents": drawer_cents })),
        &token,
        Some("intake-till"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for (uri, _) in JOB_KINDS {
        let body = job_body(uri, &customer, cash.clone());
        let answer = refused(app, &token, uri, body, StatusCode::CONFLICT).await;
        assert_eq!(answer["code"], "SESSION_CLOSING");
    }
}

#[tokio::test]
async fn advances_at_intake_sqlite() {
    scenario(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn advances_at_intake_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
