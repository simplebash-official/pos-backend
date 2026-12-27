//! Two people editing the same repair or print job: a save must name the version it was made on,
//! and one made on an older copy is refused, so nobody's lines disappear without a word.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn send(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    version: Option<i64>,
    body: &Value,
) -> (StatusCode, Value) {
    let permissions = roles::default_permissions(Role::Admin);
    let token = common::mint_token(&app.config, Some(Role::Admin), permissions);
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"));
    if let Some(version) = version {
        request = request.header(IF_MATCH, version);
    }
    let request = request
        .body(Body::from(body.to_string()))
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
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("{uri}: {status} {}", String::from_utf8_lossy(&bytes)));
    (status, body)
}

/// One job, edited by two people who both opened it at the same version.
async fn an_edit_made_on_an_older_copy_is_refused(
    app: &common::TestApp,
    route: &str,
    new_job: Value,
    line: Value,
) {
    let (status, created) = send(app, "POST", route, None, &new_job).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let opened = created["data"]["version"].as_i64().expect("a version");
    let key = created["data"]["key"].as_str().expect("a key");
    let uri = format!("{route}/{key}");

    let (status, body) = send(app, "PATCH", &uri, None, &json!({ "status": "ready" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {body}");

    let added = json!({ "items": [line] });
    let (status, saved) = send(app, "PATCH", &uri, Some(opened), &added).await;
    assert_eq!(status, StatusCode::OK, "{route}: {saved}");
    assert_eq!(saved["data"]["version"], opened + 1);

    let emptied = json!({ "items": [] });
    let (status, body) = send(app, "PATCH", &uri, Some(opened), &emptied).await;
    assert_eq!(status, StatusCode::CONFLICT, "{route}: {body}");
    assert_eq!(body["code"], "VERSION_CONFLICT");
    assert_eq!(body["details"]["serverVersion"], opened + 1, "{body}");
    assert_eq!(body["details"]["server"], saved["data"], "{body}");

    let (_, kept) = send(app, "GET", &uri, None, &Value::Null).await;
    assert_eq!(kept["data"]["items"], saved["data"]["items"], "{route}");
}

async fn both_kinds_of_job(app: &common::TestApp) {
    let customer = common::register_customer(app, "Kasun Silva", "0771234567").await;
    let no_warranty = json!({ "coverage": { "kind": "none" } });
    let repair = json!({
        "advance": null, "customer": { "customerKey": customer }, "deviceModel": "iPhone 14",
        "issueDescription": "Cracked screen", "items": [],
    });
    let work = json!({
        "description": "Replace screen", "laborCents": 850_000, "warranty": no_warranty,
    });
    an_edit_made_on_an_older_copy_is_refused(app, "/api/repairs", repair, work).await;

    let print = json!({
        "advance": null, "customer": { "customerKey": customer }, "jobType": "mug",
        "quantity": 1, "items": [],
    });
    let line = json!({
        "description": "Mug", "quantity": 1, "warranty": no_warranty,
        "source": { "type": "service", "unitPriceCents": 150_000 },
    });
    an_edit_made_on_an_older_copy_is_refused(app, "/api/print-jobs", print, line).await;
}

#[tokio::test]
async fn a_job_edit_names_its_version_on_sqlite() {
    both_kinds_of_job(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_job_edit_names_its_version_on_mongo() {
    both_kinds_of_job(&common::spawn_app_isolated().await).await;
}
