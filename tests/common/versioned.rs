//! A `PUT` that names the version it saves over, as the ready-made service routes require.

use super::TestApp;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use serde_json::Value;
use tower::ServiceExt;

/// Sends `body` with `If-Match: version`; `None` leaves the header out.
#[allow(dead_code)]
pub async fn put_versioned(
    app: &TestApp,
    uri: &str,
    body: &Value,
    version: Option<i64>,
    token: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("PUT")
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"));
    if let Some(version) = version {
        request = request.header(IF_MATCH, version);
    }
    let response = app
        .router
        .clone()
        .oneshot(
            request
                .body(Body::from(body.to_string()))
                .expect("the request is well formed"),
        )
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body reads");
    let json = serde_json::from_slice(&bytes).expect("the body is JSON");
    (status, json)
}
