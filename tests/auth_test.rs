mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode};

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use jsonwebtoken::{DecodingKey, Validation, decode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::middleware::auth::Claims;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;
use uuid::Uuid;

async fn execute(router: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the awaited step succeeds");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("the text is valid JSON")
    };
    (status, json)
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
    execute(router, request).await
}

async fn send_authed(
    router: &axum::Router,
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
    execute(router, request).await
}

fn admin_token(config: &simplebash_pos_backend::core::config::Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}

/// Creates a user via the real (admin-provisioned) API and returns
/// `(id, username, password)`.
async fn create_user(router: &axum::Router, admin: &str, role: &str) -> (String, String, String) {
    let username = format!("auth-test-{}", &Uuid::new_v4().simple().to_string()[..12]);
    let password = "Password123!".to_string();
    let (status, body) = send_authed(
        router,
        "POST",
        "/api/users",
        Some(json!({
            "name": "Auth Test User",
            "username": &username,
            "password": &password,
            "role": role,
        })),
        admin,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "failed to create test user: {body}"
    );
    let id = body["data"]["id"]
        .as_str()
        .expect("the value is a string")
        .to_string();
    (id, username, password)
}

// ============================================================================
// Login
// ============================================================================

#[tokio::test]
async fn login_with_valid_credentials_returns_token_and_user_with_expected_role_and_permissions() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": &password })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let token = body["data"]["token"]
        .as_str()
        .expect("the value is a string");
    assert!(
        body["data"]["expiresIn"]
            .as_i64()
            .expect("the value is an integer")
            > 0
    );
    assert_eq!(body["data"]["user"]["username"], username);
    assert_eq!(body["data"]["user"]["role"], "staff");

    let decoded = decode::<Claims>(
        token,
        &DecodingKey::from_secret(app.config.jwt_secret.as_bytes()),
        &Validation::default(),
    )
    .expect("issued token must decode with the app's own secret");
    assert_eq!(decoded.claims.role, Some(Role::Staff));
    let expected: Vec<String> = roles::default_permissions(Role::Staff)
        .iter()
        .map(|p| p.to_string())
        .collect();
    let mut actual = decoded.claims.permissions.clone();
    actual.sort();
    let mut expected_sorted = expected.clone();
    expected_sorted.sort();
    assert_eq!(actual, expected_sorted);
}

#[tokio::test]
async fn login_with_wrong_password_returns_401_invalid_credentials() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, _) = create_user(&app.router, &admin, "staff").await;

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": "WrongPassword" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "INVALID_CREDENTIALS");
}

#[tokio::test]
async fn login_with_nonexistent_email_returns_same_401_invalid_credentials() {
    let app = common::spawn_app().await;

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": format!("nobody-{}", &Uuid::new_v4().simple().to_string()[..12]), "password": "whatever123" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(
        body["code"], "INVALID_CREDENTIALS",
        "a nonexistent username must fail with the same code as a wrong password, to avoid user enumeration"
    );
}

#[tokio::test]
async fn login_with_deactivated_account_returns_401_user_inactive() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (id, username, password) = create_user(&app.router, &admin, "staff").await;

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/users/{id}"),
        Some(json!({ "isActive": false })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": &password })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "USER_INACTIVE");
}

// ============================================================================
// /me
// ============================================================================

#[tokio::test]
async fn me_returns_current_user_info() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "manager").await;

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": &password })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = body["data"]["token"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["username"], username);
    assert_eq!(body["data"]["role"], "manager");
}

#[tokio::test]
async fn me_without_token_returns_401() {
    let app = common::spawn_app().await;
    let (status, _) = send(&app.router, "GET", "/api/auth/me", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn me_for_account_deactivated_after_token_issuance_returns_401() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (id, username, password) = create_user(&app.router, &admin, "staff").await;

    let (status, body) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": &password })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = body["data"]["token"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    // The token is still cryptographically valid — deactivate the account
    // out from under it and confirm /me (which re-reads from Mongo) is the
    // one place that catches this, since there is no revocation infra.
    let (status, _) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/users/{id}"),
        Some(json!({ "isActive": false })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body["code"], "USER_INACTIVE");
}

// ============================================================================
// Login sessions
// ============================================================================

#[tokio::test]
async fn login_records_a_session_visible_via_sessions_endpoint() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;

    let (status, _) = send(
        &app.router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": &username, "password": &password })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/sessions", None, &admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sessions = body["data"]["sessions"]
        .as_array()
        .expect("the value is an array");
    assert!(
        sessions
            .iter()
            .any(|s| s["username"] == username && s["role"] == "staff"),
        "expected a session entry for {username}: {sessions:?}"
    );
}

#[tokio::test]
async fn sessions_requires_sessions_view_permission() {
    let app = common::spawn_app().await;
    let staff = common::mint_token(
        &app.config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    );

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/sessions", None, &staff).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "PERMISSION_DENIED");
}

#[tokio::test]
async fn sessions_filter_by_user_id() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (id_a, username_a, password_a) = create_user(&app.router, &admin, "staff").await;
    let (_, username_b, password_b) = create_user(&app.router, &admin, "staff").await;

    for (username, password) in [(&username_a, &password_a), (&username_b, &password_b)] {
        let (status, _) = send(
            &app.router,
            "POST",
            "/api/auth/login",
            Some(json!({ "username": username, "password": password })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/auth/sessions?userId={id_a}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sessions = body["data"]["sessions"]
        .as_array()
        .expect("the value is an array");
    assert!(!sessions.is_empty());
    assert!(sessions.iter().all(|s| s["username"] == username_a));
}

// ============================================================================
// Per-login preferences
// ============================================================================

async fn login_token(router: &axum::Router, username: &str, password: &str) -> String {
    let (status, body) = send(
        router,
        "POST",
        "/api/auth/login",
        Some(json!({ "username": username, "password": password })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["token"]
        .as_str()
        .expect("the value is a string")
        .to_string()
}

#[tokio::test]
async fn preferences_default_empty_then_persist_and_come_back_from_me() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;
    let token = login_token(&app.router, &username, &password).await;

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body["data"]["preferences"]["billingCatalogSort"].is_null());

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        "/api/auth/me/preferences",
        Some(json!({ "billingCatalogSort": "price_asc" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"]["preferences"]["billingCatalogSort"],
        "price_asc"
    );

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["data"]["preferences"]["billingCatalogSort"],
        "price_asc"
    );
}

#[tokio::test]
async fn preferences_are_independent_per_login() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username_a, password_a) = create_user(&app.router, &admin, "staff").await;
    let (_, username_b, password_b) = create_user(&app.router, &admin, "staff").await;
    let token_a = login_token(&app.router, &username_a, &password_a).await;
    let token_b = login_token(&app.router, &username_b, &password_b).await;

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        "/api/auth/me/preferences",
        Some(json!({ "billingCatalogSort": "stock_desc" })),
        &token_a,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (_, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token_b).await;
    assert!(
        body["data"]["preferences"]["billingCatalogSort"].is_null(),
        "second login must not inherit the first login's choice: {body}"
    );
    let (_, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token_a).await;
    assert_eq!(
        body["data"]["preferences"]["billingCatalogSort"],
        "stock_desc"
    );
}

#[tokio::test]
async fn preferences_reject_unknown_sort_id() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;
    let token = login_token(&app.router, &username, &password).await;

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        "/api/auth/me/preferences",
        Some(json!({ "billingCatalogSort": "bogus" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn preferences_store_billing_layout_beside_the_sort() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;
    let token = login_token(&app.router, &username, &password).await;

    let (_, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert!(
        body["data"]["preferences"]["billingLayout"].is_null(),
        "{body}"
    );

    for change in [
        json!({ "billingCatalogSort": "price_asc" }),
        json!({ "billingLayout": "counter" }),
    ] {
        let (status, body) = send_authed(
            &app.router,
            "PATCH",
            "/api/auth/me/preferences",
            Some(change),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let (status, body) = send_authed(&app.router, "GET", "/api/auth/me", None, &token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["preferences"]["billingLayout"], "counter");
    assert_eq!(
        body["data"]["preferences"]["billingCatalogSort"], "price_asc",
        "saving the layout must keep the sort: {body}"
    );
}

#[tokio::test]
async fn preferences_reject_unknown_billing_layout() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let (_, username, password) = create_user(&app.router, &admin, "staff").await;
    let token = login_token(&app.router, &username, &password).await;

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        "/api/auth/me/preferences",
        Some(json!({ "billingLayout": "grid" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn preferences_require_a_token() {
    let app = common::spawn_app().await;
    let (status, _) = send(
        &app.router,
        "PATCH",
        "/api/auth/me/preferences",
        Some(json!({ "billingCatalogSort": "name_asc" })),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

async fn login_with_device(
    router: &axum::Router,
    username: &str,
    password: &str,
    device_id: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = axum::http::Request::builder()
        .method("POST")
        .uri("/api/auth/login")
        .header(axum::http::header::CONTENT_TYPE, "application/json");
    if let Some(did) = device_id {
        builder = builder.header("x-device-id", did);
    }
    let request = builder
        .body(axum::body::Body::from(
            json!({ "username": username, "password": password }).to_string(),
        ))
        .expect("the request is well formed");
    execute(router, request).await
}

async fn send_authed_device(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
    device_id: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"));
    if let Some(did) = device_id {
        builder = builder.header("x-device-id", did);
    }
    let request = builder
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
    execute(router, request).await
}

async fn run_staff_login_device_policy(app: &common::TestApp) {
    let admin = admin_token(&app.config);
    let (_staff_id, username, password) = create_user(&app.router, &admin, "staff").await;

    // 1. Personal mode with allowStaffMultiDeviceSessions = false: Staff opens on dev_1 ->
    // dev_2 and missing X-Device-Id blocked with SESSION_OPEN_ON_OTHER_DEVICE, and
    // GET /sessions/current hides the shift on dev_2.
    let (status, login_body) =
        login_with_device(&app.router, &username, &password, Some("dev_1")).await;
    assert_eq!(status, StatusCode::OK, "{login_body}");
    let staff_token = login_body["data"]["token"]
        .as_str()
        .expect("token present")
        .to_string();

    let (status, open_res) = send_authed_device(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "dev_1", "openingFloatCents": 10_000 })),
        &staff_token,
        Some("dev_1"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{open_res}");
    let session_key = open_res["data"]["key"]
        .as_str()
        .expect("session key")
        .to_string();

    let (status, same_dev_body) =
        login_with_device(&app.router, &username, &password, Some("dev_1")).await;
    assert_eq!(status, StatusCode::OK, "{same_dev_body}");

    let (status, conflict_body) =
        login_with_device(&app.router, &username, &password, Some("dev_2")).await;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict_body}");
    assert_eq!(conflict_body["code"], "SESSION_OPEN_ON_OTHER_DEVICE");

    let (status, no_device_body) = login_with_device(&app.router, &username, &password, None).await;
    assert_eq!(status, StatusCode::CONFLICT, "{no_device_body}");
    assert_eq!(no_device_body["code"], "SESSION_OPEN_ON_OTHER_DEVICE");

    let (status, cur_dev2) = send_authed_device(
        &app.router,
        "GET",
        "/api/sessions/current",
        None,
        &staff_token,
        Some("dev_2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cur_dev2}");
    assert!(
        cur_dev2["data"].is_null(),
        "locked staff shift should be hidden on dev_2: {cur_dev2}"
    );

    let (status, cur_dev1) = send_authed_device(
        &app.router,
        "GET",
        "/api/sessions/current",
        None,
        &staff_token,
        Some("dev_1"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cur_dev1}");
    assert_eq!(cur_dev1["data"]["key"], session_key);

    // 2. Close keeping 1,000 cents in drawer, enable allowStaffMultiDeviceSessions: true (no drawer
    // balance error inside Personal mode).
    let (status, close_res) = send_authed(
        &app.router,
        "POST",
        &format!("/api/sessions/{session_key}/close"),
        Some(json!({
            "countedCashCents": 10_000,
            "closingFloatCents": 1_000,
            "cashDropToSafeCents": 9_000
        })),
        &staff_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{close_res}");

    let (status, enable_multi_res) = send_authed(
        &app.router,
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({ "allowStaffMultiDeviceSessions": true })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{enable_multi_res}");
    assert_eq!(enable_multi_res["data"]["allowSharedUserSessions"], false);
    assert_eq!(
        enable_multi_res["data"]["allowStaffMultiDeviceSessions"],
        true
    );

    // 3. Personal mode with allowStaffMultiDeviceSessions = true: Staff opens on dev_1 ->
    // logging in on dev_2 or without X-Device-Id succeeds, and GET /sessions/current returns it.
    let (status, open_multi_res) = send_authed_device(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "dev_1", "openingFloatCents": 1_000 })),
        &staff_token,
        Some("dev_1"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{open_multi_res}");
    let session2_key = open_multi_res["data"]["key"]
        .as_str()
        .expect("session2 key")
        .to_string();

    let (status, dev2_login) =
        login_with_device(&app.router, &username, &password, Some("dev_2")).await;
    assert_eq!(status, StatusCode::OK, "{dev2_login}");

    let (status, no_dev_login) = login_with_device(&app.router, &username, &password, None).await;
    assert_eq!(status, StatusCode::OK, "{no_dev_login}");

    let (status, cur_dev2_multi) = send_authed_device(
        &app.router,
        "GET",
        "/api/sessions/current",
        None,
        &staff_token,
        Some("dev_2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cur_dev2_multi}");
    assert_eq!(cur_dev2_multi["data"]["key"], session2_key);

    // 4. Close and drain drawer to 0, then verify SharedShop mode works regardless of staff toggle.
    let (status, close2_res) = send_authed(
        &app.router,
        "POST",
        &format!("/api/sessions/{session2_key}/close"),
        Some(json!({
            "countedCashCents": 1_000,
            "closingFloatCents": 0,
            "cashDropToSafeCents": 1_000
        })),
        &staff_token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{close2_res}");

    let (status, mode_res) = send_authed(
        &app.router,
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({
            "allowSharedUserSessions": true,
            "allowStaffMultiDeviceSessions": false
        })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{mode_res}");

    let (status, shared_res) = send_authed(
        &app.router,
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({ "allowSharedUserSessions": true })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{shared_res}");

    let (status, open3_res) = send_authed_device(
        &app.router,
        "POST",
        "/api/sessions/open",
        Some(json!({ "terminalId": "dev_1", "openingFloatCents": 5_000 })),
        &staff_token,
        Some("dev_1"),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{open3_res}");
    let session3_key = open3_res["data"]["key"]
        .as_str()
        .expect("session3 key")
        .to_string();

    let (status, ok_body) =
        login_with_device(&app.router, &username, &password, Some("dev_2")).await;
    assert_eq!(status, StatusCode::OK, "{ok_body}");

    let (status, cur_shared_dev2) = send_authed_device(
        &app.router,
        "GET",
        "/api/sessions/current",
        None,
        &staff_token,
        Some("dev_2"),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cur_shared_dev2}");
    assert_eq!(cur_shared_dev2["data"]["key"], session3_key);
}

#[tokio::test]
async fn staff_login_on_other_device_respects_shift_mode() {
    let app = common::spawn_app_sqlite().await;
    run_staff_login_device_policy(&app).await;
}

#[tokio::test]
async fn staff_login_on_other_device_respects_shift_mode_mongo() {
    let app = common::spawn_app_isolated().await;
    run_staff_login_device_policy(&app).await;
    app.mongo().drop().await.ok();
}
