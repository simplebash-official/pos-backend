//! The mobile sign-in in `TENANT_MODE=multi`, against a real MongoDB (MONGODB_URI) in a throwaway
//! database. `POST /auth/refresh` and `POST /auth/logout` carry no bearer token, so the shop code in
//! the body is the only thing that puts them inside a tenant: these tests prove a token cannot be
//! used through another shop, that a suspended shop is refused, and that the shop code is required.

mod common;

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHasher, SaltString};
use axum::Router;
use axum::body::Body;
use axum::http::header::CONTENT_TYPE;
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::indexes::ensure_indexes;
use simplebash_pos_backend::core::config::TenantMode;
use simplebash_pos_backend::core::constants::codes;
use tower::ServiceExt;

const SECRET: &str = "test-provision-secret-0123456789";
const PASSWORD: &str = "correct-horse-1";
const SINCE: &str = "2026-10-01T08:30:00Z";

/// A tenant id no other test (running in the same process, sharing the suspension cache) uses.
fn tenant_id() -> String {
    format!("tnt_{}", &uuid::Uuid::new_v4().simple().to_string()[..16])
}

fn argon2_hash(password: &str) -> String {
    Argon2::default()
        .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
        .expect("the password hashes")
        .to_string()
}

async fn send(
    router: &Router,
    method: &str,
    uri: &str,
    secret: Option<&str>,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if body.is_some() {
        request = request.header(CONTENT_TYPE, "application/json");
    }
    if let Some(secret) = secret {
        request = request.header("x-provision-secret", secret);
    }
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = router
        .clone()
        .oneshot(
            request
                .body(Body::from(body.map(|b| b.to_string()).unwrap_or_default()))
                .expect("the request is well formed"),
        )
        .await
        .expect("the request succeeds");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the response body reads");
    (
        status,
        serde_json::from_slice(&bytes).expect("the response is JSON"),
    )
}

async fn provision(router: &Router, tenant: &str, code: &str, shop_name: &str) {
    let (status, body) = send(
        router,
        "POST",
        "/api/internal/provision",
        Some(SECRET),
        None,
        Some(json!({
            "tenantId": tenant, "shopCode": code, "name": shop_name,
            "owner": { "username": "admin", "name": "Owner", "passwordHash": argon2_hash(PASSWORD) },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

async fn mobile_login(router: &Router, code: &str) -> Value {
    let (status, body) = send(
        router,
        "POST",
        "/api/auth/mobile/login",
        None,
        None,
        Some(json!({
            "username": "admin", "password": PASSWORD, "shopCode": code,
            "installId": "install-1", "deviceName": "Pixel 8", "platform": "android",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

async fn refresh(router: &Router, code: Option<&str>, token: &str) -> (StatusCode, Value) {
    let mut body = json!({ "refreshToken": token });
    if let Some(code) = code {
        body["shopCode"] = json!(code);
    }
    send(router, "POST", "/api/auth/refresh", None, None, Some(body)).await
}

/// Suspends or reinstates the shop the way the operator console does.
async fn set_suspended(router: &Router, tenant: &str, suspended: bool) -> (StatusCode, Value) {
    let body = if suspended {
        json!({ "suspended": true, "suspendedAt": SINCE, "reason": "unpaid invoice" })
    } else {
        json!({ "suspended": false })
    };
    send(
        router,
        "PUT",
        &format!("/api/internal/tenants/{tenant}/status"),
        Some(SECRET),
        None,
        Some(body),
    )
    .await
}

fn refresh_token_of(data: &Value) -> String {
    data["refreshToken"]
        .as_str()
        .expect("the response carries a refresh token")
        .to_string()
}

#[tokio::test]
async fn a_refresh_token_only_works_through_its_own_shop() {
    common::set_config_override("MOBILE_AUTH", "enabled");
    common::set_config_override("MOBILE_ACCESS_TOKEN_MINUTES", "15");
    common::set_config_override("REFRESH_TOKEN_TTL_DAYS", "30");
    common::set_config_override("REFRESH_FAMILY_MAX_DAYS", "90");
    let app = common::spawn_app_multi_tenant_with_secret(Some(SECRET)).await;
    ensure_indexes(app.mongo(), TenantMode::Multi).await;
    let (ann, bob) = (tenant_id(), tenant_id());
    provision(&app.router, &ann, "ann-s-phones", "Ann's Phones").await;
    provision(&app.router, &bob, "bob-repairs", "Bob Repairs").await;

    let login = mobile_login(&app.router, "ann-s-phones").await;
    assert_eq!(login["shopName"], "Ann's Phones");
    let token = refresh_token_of(&login);

    // Another shop's code cannot redeem it, and it is not burned by the attempt.
    let (status, body) = refresh(&app.router, Some("bob-repairs"), &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);

    // No shop code at all, and a code no shop has.
    let (status, _) = refresh(&app.router, None, &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = refresh(&app.router, Some("no-such-shop"), &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);

    // Its own shop works, and the new access token belongs to that shop's admin.
    let (status, body) = refresh(&app.router, Some("ann-s-phones"), &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, me) = send(
        &app.router,
        "GET",
        "/api/auth/me",
        None,
        Some(body["data"]["token"].as_str().expect("an access token")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["data"]["username"], "admin");

    // Reusing the exchanged token through the right shop ends the sign-in.
    let (status, body) = refresh(&app.router, Some("ann-s-phones"), &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_REUSED);

    let _ = app.mongo().drop().await;
}

#[tokio::test]
async fn a_suspended_shop_cannot_sign_in_or_refresh_and_can_again_once_reinstated() {
    common::set_config_override("MOBILE_AUTH", "enabled");
    common::set_config_override("MOBILE_ACCESS_TOKEN_MINUTES", "15");
    common::set_config_override("REFRESH_TOKEN_TTL_DAYS", "30");
    common::set_config_override("REFRESH_FAMILY_MAX_DAYS", "90");
    let app = common::spawn_app_multi_tenant_with_secret(Some(SECRET)).await;
    ensure_indexes(app.mongo(), TenantMode::Multi).await;
    let tenant = tenant_id();
    provision(&app.router, &tenant, "ann-s-phones", "Ann's Phones").await;

    let token = refresh_token_of(&mobile_login(&app.router, "ann-s-phones").await);

    let (status, body) = set_suspended(&app.router, &tenant, true).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = refresh(&app.router, Some("ann-s-phones"), &token).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], codes::ACCOUNT_SUSPENDED);
    assert_eq!(body["details"]["reason"], "unpaid invoice");

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/mobile/login",
        None,
        None,
        Some(json!({
            "username": "admin", "password": PASSWORD, "shopCode": "ann-s-phones",
            "installId": "install-1", "deviceName": "Pixel 8", "platform": "android",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], codes::ACCOUNT_SUSPENDED);

    // Reinstated: the refresh the suspension refused was never consumed, so it works now.
    let (status, body) = set_suspended(&app.router, &tenant, false).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = refresh(&app.router, Some("ann-s-phones"), &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let _ = app.mongo().drop().await;
}
