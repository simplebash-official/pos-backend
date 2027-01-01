//! Requests that name the version they save over, as the ready-made service and job routes require.

use super::TestApp;
use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{HeaderValue, Method, Request, StatusCode};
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

/// Gives a job edit or delete the version a screen would send: the one the job has when it is opened, just
/// before the save. Every other request passes through unchanged.
#[allow(dead_code)]
pub async fn on_loaded_job(router: &Router, mut request: Request<Body>) -> Request<Body> {
    let path = request.uri().path().to_string();
    let edits_job = matches!(*request.method(), Method::PATCH | Method::DELETE)
        && (path.starts_with("/api/repairs/") || path.starts_with("/api/print-jobs/"));
    if !edits_job {
        return request;
    }
    let mut open = Request::builder().uri(&path);
    if let Some(authorization) = request.headers().get(AUTHORIZATION) {
        open = open.header(AUTHORIZATION, authorization);
    }
    let response = router
        .clone()
        .oneshot(
            open.body(Body::empty())
                .expect("the request is well formed"),
        )
        .await
        .expect("the router answers");
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body reads");
    let opened: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    // A job that cannot be opened is refused for that reason, whatever version is named.
    let version = opened["data"]["version"].as_i64().unwrap_or(1);
    request
        .headers_mut()
        .insert(IF_MATCH, HeaderValue::from(version));
    request
}
