//! Opens the shift that a test's cash goes into: cash is refused while the user has none open.

use super::mint_token;
use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::core::constants::{codes, roles};
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

/// Opens a shift for the user every `mint_token` token stands for.
#[allow(dead_code)]
pub async fn open_shift(router: &Router, config: &Config) {
    let token = mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    open_shift_as(router, &token).await;
}

/// Opens a shift for the user of `token`. Tests on the shared MongoDB database have one user
/// between them, so another test may have opened the shift already.
#[allow(dead_code)]
pub async fn open_shift_as(router: &Router, token: &str) {
    let request = Request::builder()
        .method("POST")
        .uri("/api/sessions/open")
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(
            json!({ "terminalId": "term_test", "openingFloatCents": 10_000_000 }).to_string(),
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
    assert!(
        status == StatusCode::CREATED || body["code"] == codes::SESSION_ALREADY_OPEN,
        "opening a shift: {body}"
    );
}
