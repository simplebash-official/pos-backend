//! Landlords and companies that rent and bill payments go to.

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use tower::ServiceExt;

/// Saves a landlord or company called `name` and returns its key.
#[allow(dead_code)]
pub async fn save_vendor(router: &Router, token: &str, name: &str) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/payees")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(
            json!({ "payeeType": "vendor", "name": name }).to_string(),
        ))
        .expect("the request is well formed");
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the reply is read");
    let body: Value = serde_json::from_slice(&bytes).expect("the reply is JSON");
    assert_eq!(status, StatusCode::CREATED, "saving {name}: {body}");
    let key = body["data"]["key"].as_str();
    key.expect("the payee has a key").to_string()
}
