mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode, header};
use serde_json::json;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn send_request(
    router: &axum::Router,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value) {
    let mut builder = Request::builder().method(method).uri(uri);

    if let Some(t) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {t}"));
    }

    let request = if let Some(json_body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json_body).expect("the value serializes to JSON"),
            ))
            .expect("the value serializes to JSON")
    } else {
        builder
            .body(Body::empty())
            .expect("the value serializes to JSON")
    };

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    let status = response.status();
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the awaited step succeeds");

    let json: serde_json::Value = if body_bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null)
    };

    (status, json)
}

#[tokio::test]
async fn test_setup_status_on_fresh_database() {
    let app = common::spawn_app_sqlite().await;

    let (status, res) =
        send_request(&app.router, "GET", "/api/system/setup-status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(res["success"], true);
    assert_eq!(res["data"]["setupCompleted"], false);
    assert_eq!(res["data"]["isFirstRun"], true);
    assert!(res["data"]["installationId"].is_string());
    assert!(res["data"]["installedAt"].is_string());
}

#[tokio::test]
async fn test_setup_without_sample_data_creates_clean_database() {
    let app = common::spawn_app_sqlite().await;

    // 1. Initial setup with load_sample_data = false
    let (setup_status, setup_res) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({
            "loadSampleData": false,
            "adminName": "Clean Shop Owner",
            "adminPassword": "password123"
        })),
    )
    .await;

    assert_eq!(setup_status, StatusCode::OK);
    assert_eq!(setup_res["success"], true);
    assert_eq!(setup_res["data"]["setupCompleted"], true);
    assert_eq!(setup_res["data"]["sampleDataLoaded"], false);
    assert_eq!(setup_res["data"]["adminUsername"], "admin");

    let token = setup_res["data"]["token"]
        .as_str()
        .expect("token should be present for auto-login");
    assert!(!token.is_empty());

    // 2. Verify all catalog and operations tables remain clean and empty
    let (prod_status, prod_res) = send_request(
        &app.router,
        "GET",
        "/api/inventory/products",
        Some(token),
        None,
    )
    .await;
    assert_eq!(prod_status, StatusCode::OK);
    assert_eq!(
        prod_res["data"]["items"]
            .as_array()
            .expect("the value is an array")
            .len(),
        0
    );

    let (cust_status, cust_res) =
        send_request(&app.router, "GET", "/api/customers", Some(token), None).await;
    assert_eq!(cust_status, StatusCode::OK);
    assert_eq!(
        cust_res["data"]["customers"]
            .as_array()
            .expect("the value is an array")
            .len(),
        0
    );

    let (sup_status, sup_res) =
        send_request(&app.router, "GET", "/api/suppliers", Some(token), None).await;
    assert_eq!(sup_status, StatusCode::OK);
    assert_eq!(
        sup_res["data"]["suppliers"]
            .as_array()
            .expect("the value is an array")
            .len(),
        0
    );

    let (cat_status, cat_res) = send_request(
        &app.router,
        "GET",
        "/api/inventory/categories",
        Some(token),
        None,
    )
    .await;
    assert_eq!(cat_status, StatusCode::OK);
    // No sample categories: only the built-in "Uncategorized" every shop has.
    let categories = cat_res["data"]["categories"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(categories.len(), 1);
    assert_eq!(categories[0]["key"], "cat_uncategorized");

    // 3. Status endpoint now reflects setup completed with clean tables
    let (status, status_res) =
        send_request(&app.router, "GET", "/api/system/setup-status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(status_res["data"]["setupCompleted"], true);
    assert_eq!(status_res["data"]["isFirstRun"], false);
    assert_eq!(status_res["data"]["sampleDataLoaded"], false);

    // 4. Repeated setup call must be rejected with 409 Conflict
    let (dup_status, dup_res) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({
            "loadSampleData": true,
            "adminPassword": "password123"
        })),
    )
    .await;
    assert_eq!(dup_status, StatusCode::CONFLICT);
    assert_eq!(dup_res["code"], "SETUP_ALREADY_COMPLETED");
}

#[tokio::test]
async fn test_setup_with_sample_data_populates_catalog_and_operations() {
    let app = common::spawn_app_sqlite().await;

    // 1. Initial setup with load_sample_data = true
    let (setup_status, setup_res) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({
            "loadSampleData": true,
            "adminName": "Demo Admin",
            "adminPassword": "password123"
        })),
    )
    .await;

    assert_eq!(setup_status, StatusCode::OK);
    assert_eq!(setup_res["success"], true);
    assert_eq!(setup_res["data"]["setupCompleted"], true);
    assert_eq!(setup_res["data"]["sampleDataLoaded"], true);

    let token = setup_res["data"]["token"]
        .as_str()
        .expect("token should be present for auto-login");

    // 2. Verify products, categories, customers, and suppliers are populated
    let (prod_status, prod_res) = send_request(
        &app.router,
        "GET",
        "/api/inventory/products",
        Some(token),
        None,
    )
    .await;
    assert_eq!(prod_status, StatusCode::OK);
    assert!(
        prod_res["data"]["pagination"]["total"]
            .as_u64()
            .expect("the value is an unsigned integer")
            >= 50
    );
    assert!(
        prod_res["data"]["items"]
            .as_array()
            .expect("the value is an array")
            .len()
            >= 20
    );

    let (cust_status, cust_res) =
        send_request(&app.router, "GET", "/api/customers", Some(token), None).await;
    assert_eq!(cust_status, StatusCode::OK);
    assert_eq!(cust_res["data"]["total"], 20);
    assert_eq!(
        cust_res["data"]["customers"]
            .as_array()
            .expect("the value is an array")
            .len(),
        10
    );

    let (sup_status, sup_res) =
        send_request(&app.router, "GET", "/api/suppliers", Some(token), None).await;
    assert_eq!(sup_status, StatusCode::OK);
    assert_eq!(
        sup_res["data"]["suppliers"]
            .as_array()
            .expect("the value is an array")
            .len(),
        5
    );

    let (cat_status, cat_res) = send_request(
        &app.router,
        "GET",
        "/api/inventory/categories",
        Some(token),
        None,
    )
    .await;
    assert_eq!(cat_status, StatusCode::OK);
    assert!(
        cat_res["data"]["categories"]
            .as_array()
            .expect("the value is an array")
            .len()
            >= 3
    );

    // 3. Status endpoint reflects sample data loaded
    let (status, status_res) =
        send_request(&app.router, "GET", "/api/system/setup-status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(status_res["data"]["setupCompleted"], true);
    assert_eq!(status_res["data"]["sampleDataLoaded"], true);
}

#[tokio::test]
async fn test_setup_with_snake_case_payload_succeeds() {
    let app = common::spawn_app_sqlite().await;

    // Test that backend gracefully accepts snake_case fields sent by frontend
    let (setup_status, setup_res) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({
            "load_sample_data": false,
            "admin_name": "Snake Case Admin",
            "admin_password": "password123"
        })),
    )
    .await;

    assert_eq!(setup_status, StatusCode::OK);
    assert_eq!(setup_res["success"], true);
    assert_eq!(setup_res["data"]["setupCompleted"], true);
    assert_eq!(setup_res["data"]["sampleDataLoaded"], false);
    assert_eq!(setup_res["data"]["adminUsername"], "admin");
}

#[tokio::test]
async fn test_setup_requires_an_explicit_admin_password() {
    let app = common::spawn_app_sqlite().await;

    for body in [
        json!({ "loadSampleData": false }),
        json!({ "loadSampleData": false, "adminPassword": "short" }),
    ] {
        let (status, res) =
            send_request(&app.router, "POST", "/api/system/setup", None, Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{res}");
    }

    // A rejected attempt must not consume the one-time setup.
    let (_, status_res) =
        send_request(&app.router, "GET", "/api/system/setup-status", None, None).await;
    assert_eq!(status_res["data"]["setupCompleted"], false);

    let (ok_status, _) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({
            "loadSampleData": false,
            "adminPassword": "longenough1"
        })),
    )
    .await;
    assert_eq!(ok_status, StatusCode::OK);
}

/// The password is stored exactly as it was typed, so typing it the same way at the next sign-in
/// works, and the sign-in that ends the setup is in the login history like any other.
#[tokio::test]
async fn the_setup_password_is_kept_as_typed_and_its_sign_in_is_recorded() {
    let app = common::spawn_app_sqlite().await;
    let typed = " spaced password ";

    let (status, blank) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({ "loadSampleData": false, "adminPassword": "          " })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{blank}");

    let (status, setup) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({ "loadSampleData": false, "adminPassword": typed })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    let token = setup["data"]["token"].as_str().expect("a signed-in token");

    let (status, sessions) =
        send_request(&app.router, "GET", "/api/auth/sessions", Some(token), None).await;
    assert_eq!(status, StatusCode::OK, "{sessions}");
    assert_eq!(sessions["data"]["total"], 1, "{sessions}");

    let (status, login) = send_request(
        &app.router,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({ "username": "admin", "password": typed })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{login}");
}

/// A web owner signs in with an account token, whose subject is not a local user id. Their own PIN
/// is set on the shop's Admin, the same account `GET /auth/me` answers with.
#[tokio::test]
async fn an_owner_with_an_account_token_can_set_their_own_pin() {
    let app = common::spawn_app_sqlite().await;
    let (status, setup) = send_request(
        &app.router,
        "POST",
        "/api/system/setup",
        None,
        Some(json!({ "loadSampleData": false, "adminPassword": "password123" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{setup}");

    let owner = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let (status, body) = send_request(
        &app.router,
        "POST",
        "/api/auth/set-pin",
        Some(&owner),
        Some(json!({ "pin": "4321" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let pin_hash: Option<String> =
        sqlx::query_scalar("SELECT pin_hash FROM users WHERE username = 'admin'")
            .fetch_one(app.db_handle.as_sqlite().expect("a SQLite database"))
            .await
            .expect("the admin is stored");
    assert!(pin_hash.is_some());
}
