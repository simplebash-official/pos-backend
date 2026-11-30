//! Saving the shop's ready-made services: a save names the copy it changes, so an older form
//! never overwrites a newer change, and a name a renamed service still holds is explained.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn add(app: &common::TestApp, uri: &str, body: &Value, token: &str) -> (StatusCode, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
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
    (
        status,
        serde_json::from_slice(&bytes).expect("the body is JSON"),
    )
}

async fn saves(app: &common::TestApp, uri: &str, price: &str) {
    let manager = common::mint_token(
        &app.config,
        Some(Role::Manager),
        roles::default_permissions(Role::Manager),
    );
    let mut service = json!({
        "name": "Design", "warranty": { "coverage": { "kind": "none" } }, "active": true,
    });
    service[price] = json!(500);
    let (status, created) = add(app, uri, &service, &manager).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let one = format!("{uri}/{}", created["data"]["key"].as_str().expect("a key"));

    let (status, body) = common::put_versioned(app, &one, &service, None, &manager).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "no version named: {body}");

    let mut renamed = service.clone();
    renamed["name"] = json!("Design pro");
    let (status, body) = common::put_versioned(app, &one, &renamed, Some(1), &manager).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A form opened before the rename may not undo it.
    let mut stale = service.clone();
    stale[price] = json!(900);
    let (status, body) = common::put_versioned(app, &one, &stale, Some(1), &manager).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "VERSION_CONFLICT", "{body}");
    assert_eq!(body["details"]["serverVersion"], 2, "{body}");
    assert_eq!(body["details"]["server"]["name"], "Design pro", "{body}");
    assert_eq!(body["details"]["server"][price], 500, "{body}");

    // The old name is still the renamed service's own.
    let (status, body) = add(app, uri, &service, &manager).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(
        body["message"],
        "\"Design\" was used by the service now called Design pro. Choose a different name, \
         or rename that service back."
    );
    renamed["active"] = json!(false);
    let (status, body) = common::put_versioned(app, &one, &renamed, Some(2), &manager).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = add(app, uri, &service, &manager).await;
    assert!(
        body["message"]
            .as_str()
            .expect("a message")
            .contains("Design pro (hidden)"),
        "{body}"
    );

    // Renaming it back is allowed.
    let (status, body) = common::put_versioned(app, &one, &service, Some(3), &manager).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn print_and_repair_services_are_saved_only_over_the_copy_named() {
    let app = common::spawn_app_sqlite().await;
    saves(&app, "/api/print-services", "unitPriceCents").await;
    saves(&app, "/api/repair-services", "laborCents").await;
}
