//! Integration tests for the mobile app's sign-in: `POST /api/auth/mobile/login`,
//! `POST /api/auth/refresh` and `POST /api/auth/logout`, run against SQLite (single-shop mode)
//! with `MOBILE_AUTH=enabled`.
//!
//! Covers the whole lifecycle: login, rotation, reuse detection (a copied token kills the whole
//! sign-in), concurrent refreshes, expiry, logout, revocation after a password change, the
//! Admin-only rule, device validation, and that web login and the stored rows stay what they were.

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::codes;
use simplebash_pos_backend::domain::users::{CreateUserRequest, Role};
use simplebash_pos_backend::modules::users::service as users_service;
use simplebash_pos_backend::seeds;
use tower::ServiceExt;

const ADMIN_PASSWORD: &str = "admin@1234";

/// Turns mobile sign-in on for every app this test binary builds.
fn enable_mobile_auth() {
    common::set_config_override("MOBILE_AUTH", "enabled");
    common::set_config_override("MOBILE_ACCESS_TOKEN_MINUTES", "15");
    common::set_config_override("REFRESH_TOKEN_TTL_DAYS", "30");
    common::set_config_override("REFRESH_FAMILY_MAX_DAYS", "90");
}

async fn spawn() -> common::TestApp {
    enable_mobile_auth();
    let app = common::spawn_app_sqlite().await;
    seeds::admin::seed_admin(&app.db_handle, &app.config.seed_admin)
        .await
        .expect("seed_admin succeeds");
    app
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let request = match body {
        Some(json_body) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json_body).expect("the value serializes to JSON"),
            ))
            .expect("the request builds"),
        None => builder.body(Body::empty()).expect("the request builds"),
    };
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the request succeeds");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body reads completely");
    let json = serde_json::from_slice(&bytes).expect("the response is JSON");
    (status, json)
}

fn mobile_login_body(username: &str, password: &str) -> Value {
    json!({
        "username": username,
        "password": password,
        "installId": "install-1",
        "deviceName": "Pixel 8",
        "platform": "android",
    })
}

async fn mobile_login(app: &common::TestApp) -> Value {
    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/mobile/login",
        None,
        Some(mobile_login_body("admin", ADMIN_PASSWORD)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

async fn refresh(app: &common::TestApp, refresh_token: &str) -> (StatusCode, Value) {
    send(
        &app.router,
        "POST",
        "/api/auth/refresh",
        None,
        Some(json!({ "refreshToken": refresh_token })),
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
async fn login_returns_a_short_access_token_and_a_refresh_token() {
    let app = spawn().await;
    let data = mobile_login(&app).await;

    assert_eq!(data["expiresIn"], 15 * 60);
    assert_eq!(data["user"]["role"], "admin");
    let refresh_token = refresh_token_of(&data);
    assert_eq!(refresh_token.len(), 64);
    assert!(data["refreshExpiresAt"].is_string());

    let (status, me) = send(
        &app.router,
        "GET",
        "/api/auth/me",
        Some(data["token"].as_str().expect("an access token")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{me}");
    assert_eq!(me["data"]["username"], "admin");
}

#[tokio::test]
async fn the_raw_refresh_token_is_never_stored() {
    let app = spawn().await;
    let refresh_token = refresh_token_of(&mobile_login(&app).await);

    let pool = app.db_handle.as_sqlite().expect("sqlite pool");
    let hashes: Vec<String> = sqlx::query_scalar("SELECT token_hash FROM refresh_tokens")
        .fetch_all(pool)
        .await
        .expect("the refresh tokens read");
    assert_eq!(hashes.len(), 1);
    assert_ne!(hashes[0], refresh_token);
    assert_eq!(hashes[0].len(), 64);
}

#[tokio::test]
async fn refreshing_rotates_the_token_and_the_old_one_is_a_reuse() {
    let app = spawn().await;
    let first = refresh_token_of(&mobile_login(&app).await);

    let (status, body) = refresh(&app, &first).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second = refresh_token_of(&body["data"]);
    assert_ne!(first, second);
    assert_eq!(body["data"]["expiresIn"], 15 * 60);

    // The new access token works.
    let (status, _) = send(
        &app.router,
        "GET",
        "/api/auth/me",
        Some(body["data"]["token"].as_str().expect("an access token")),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    // Presenting the exchanged token again proves it was copied: 401, and the sign-in is gone.
    let (status, reuse) = refresh(&app, &first).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(reuse["code"], codes::REFRESH_TOKEN_REUSED);

    // Even the legitimate newest token died with its family.
    let (status, dead) = refresh(&app, &second).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(dead["code"], codes::REFRESH_TOKEN_INVALID);
}

#[tokio::test]
async fn of_two_simultaneous_refreshes_with_the_same_token_exactly_one_wins() {
    let app = spawn().await;
    let token = refresh_token_of(&mobile_login(&app).await);

    let (first, second) = tokio::join!(refresh(&app, &token), refresh(&app, &token));
    let statuses = [first.0, second.0];
    assert_eq!(
        statuses.iter().filter(|s| **s == StatusCode::OK).count(),
        1,
        "{statuses:?}"
    );
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == StatusCode::UNAUTHORIZED)
            .count(),
        1,
        "{statuses:?}"
    );
}

#[tokio::test]
async fn an_unknown_or_blank_refresh_token_is_invalid() {
    let app = spawn().await;
    for token in ["not-a-real-token", "   "] {
        let (status, body) = refresh(&app, token).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);
    }
}

#[tokio::test]
async fn an_expired_token_is_refused_without_revoking_anything() {
    let app = spawn().await;
    let pool = app.db_handle.as_sqlite().expect("sqlite pool");

    let token = refresh_token_of(&mobile_login(&app).await);
    sqlx::query("UPDATE refresh_tokens SET expires_at = '2020-01-01T00:00:00.000Z'")
        .execute(pool)
        .await
        .expect("the token ages");
    let (status, body) = refresh(&app, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_EXPIRED);

    let revoked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM refresh_tokens WHERE revoked_at IS NOT NULL")
            .fetch_one(pool)
            .await
            .expect("the revoked rows count");
    assert_eq!(revoked, 0, "an expired token is not a reuse");
}

#[tokio::test]
async fn a_sign_in_past_its_family_cap_cannot_refresh_however_fresh_the_token() {
    let app = spawn().await;
    let pool = app.db_handle.as_sqlite().expect("sqlite pool");

    let token = refresh_token_of(&mobile_login(&app).await);
    sqlx::query("UPDATE refresh_tokens SET family_expires_at = '2020-01-01T00:00:00.000Z'")
        .execute(pool)
        .await
        .expect("the family ages");
    let (status, body) = refresh(&app, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_EXPIRED);
}

#[tokio::test]
async fn logout_ends_the_sign_in_and_can_be_repeated() {
    let app = spawn().await;
    let token = refresh_token_of(&mobile_login(&app).await);

    for _ in 0..2 {
        let (status, body) = send(
            &app.router,
            "POST",
            "/api/auth/logout",
            None,
            Some(json!({ "refreshToken": token })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["data"], true);
    }

    let (status, body) = refresh(&app, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);

    // Logging out with a token nobody issued is not an error either.
    let (status, _) = send(
        &app.router,
        "POST",
        "/api/auth/logout",
        None,
        Some(json!({ "refreshToken": "never-issued" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn a_password_change_ends_every_sign_in_and_the_old_access_token() {
    let app = spawn().await;
    let data = mobile_login(&app).await;
    let refresh_token = refresh_token_of(&data);
    let access_token = data["token"].as_str().expect("an access token").to_string();

    users_service::reset_admin_credentials(&app.db_handle, "N3w!Passw0rd")
        .await
        .expect("the password resets");

    let (status, body) = refresh(&app, &refresh_token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);

    let (status, body) = send(
        &app.router,
        "GET",
        "/api/auth/me",
        Some(&access_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::SESSION_REVOKED);

    // Signing in again with the new password starts a fresh sign-in.
    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/mobile/login",
        None,
        Some(mobile_login_body("admin", "N3w!Passw0rd")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn a_deactivated_account_cannot_refresh() {
    let app = spawn().await;
    let refresh_token = refresh_token_of(&mobile_login(&app).await);
    let pool = app.db_handle.as_sqlite().expect("sqlite pool");

    sqlx::query("UPDATE users SET is_active = 0 WHERE username = 'admin'")
        .execute(pool)
        .await
        .expect("the account deactivates");

    let (status, body) = refresh(&app, &refresh_token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::USER_INACTIVE);

    // Reactivating the account does not bring the old sign-in back.
    sqlx::query("UPDATE users SET is_active = 1 WHERE username = 'admin'")
        .execute(pool)
        .await
        .expect("the account reactivates");
    let (status, body) = refresh(&app, &refresh_token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::REFRESH_TOKEN_INVALID);
}

#[tokio::test]
async fn only_the_admin_may_sign_in_on_mobile() {
    let app = spawn().await;
    users_service::create_user(
        &app.db_handle,
        CreateUserRequest {
            name: "Mina Manager".to_string(),
            username: "mina".to_string(),
            password: "Manager!Pass1".to_string(),
            role: Role::Manager,
            employee_key: None,
            email: None,
        },
    )
    .await
    .expect("the manager is created");

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/mobile/login",
        None,
        Some(mobile_login_body("mina", "Manager!Pass1")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], codes::ADMIN_REQUIRED);

    let pool = app.db_handle.as_sqlite().expect("sqlite pool");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM refresh_tokens")
        .fetch_one(pool)
        .await
        .expect("the rows count");
    assert_eq!(rows, 0, "a refused login issues nothing");
}

#[tokio::test]
async fn a_wrong_password_is_an_ordinary_sign_in_failure() {
    let app = spawn().await;
    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/mobile/login",
        None,
        Some(mobile_login_body("admin", "wrong-password")),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::INVALID_CREDENTIALS);
}

#[tokio::test]
async fn the_device_description_is_required_and_bounded() {
    let app = spawn().await;
    let too_long = "x".repeat(129);
    for (install_id, device_name) in [
        ("", "Pixel"),
        ("   ", "Pixel"),
        (too_long.as_str(), "Pixel"),
        ("id", ""),
        ("id", &"y".repeat(121)),
    ] {
        let (status, body) = send(
            &app.router,
            "POST",
            "/api/auth/mobile/login",
            None,
            Some(json!({
                "username": "admin",
                "password": ADMIN_PASSWORD,
                "installId": install_id,
                "deviceName": device_name,
                "platform": "ios",
            })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    }
}

#[tokio::test]
async fn web_login_is_unchanged_and_issues_no_refresh_token() {
    let app = spawn().await;
    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({ "username": "admin", "password": ADMIN_PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"].get("refreshToken").is_none());
    assert_eq!(body["data"]["expiresIn"], 12 * 3600);
}
