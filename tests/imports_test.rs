mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode};

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Value, json};
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::core::constants::{codes, roles};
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

async fn send_anon(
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

fn manager_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Manager),
        roles::default_permissions(Role::Manager),
    )
}

fn admin_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}

fn staff_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    )
}

#[tokio::test]
async fn imports_routes_require_authentication() {
    let app = common::spawn_app().await;

    let (status, body) = send_anon(&app.router, "POST", "/api/imports", Some(json!({}))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::UNAUTHORIZED);

    let (status, body) = send_anon(&app.router, "GET", "/api/imports", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::UNAUTHORIZED);

    let (status, body) = send_anon(&app.router, "GET", "/api/imports/imp_123456", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["code"], codes::UNAUTHORIZED);
}

#[tokio::test]
async fn imports_reject_caller_without_inventory_write() {
    let app = common::spawn_app().await;

    let staff = staff_token(&app.config);
    let payload = json!({
        "target": "inventory",
        "fileName": "test.xlsx",
        "fileType": "xlsx",
        "rows": [
            {
                "name": "Test Item",
                "category": "Cat",
                "subcategory": "Sub",
                "sellingPrice": 100
            }
        ]
    });

    let (status, body) =
        send_authed(&app.router, "POST", "/api/imports", Some(payload), &staff).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], codes::PERMISSION_DENIED);
}

#[tokio::test]
async fn imports_process_valid_inventory_rows_and_record_batch() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);

    let unique_suffix = Uuid::new_v4().simple().to_string()[..8].to_string();
    let cat_name = format!("ImportCat {unique_suffix}");
    let subcat_name = format!("ImportSub {unique_suffix}");
    let item_1 = format!("Imported Widget A {unique_suffix}");
    let item_2 = format!("Imported Widget B {unique_suffix}");

    let payload = json!({
        "target": "inventory",
        "fileName": "stock_delivery.xlsx",
        "fileType": "xlsx",
        "fileSizeBytes": 2048,
        "rows": [
            {
                "name": item_1,
                "category": cat_name,
                "subcategory": subcat_name,
                "sellingPrice": 1500,
                "costPrice": 750,
                "stockQuantity": 10,
                "minStockThreshold": 3
            },
            {
                "name": item_2,
                "category": cat_name,
                "subcategory": subcat_name,
                "sellingPrice": 0,
                "costPrice": 1100,
                "stockQuantity": 0,
                "minStockThreshold": 2
            }
        ],
        "options": {
            "autoCreateCategories": true,
            "autoGenerateBarcodes": true
        }
    });

    let (status, body) =
        send_authed(&app.router, "POST", "/api/imports", Some(payload), &admin).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["success"], true);

    let batch = &body["data"];
    assert_eq!(batch["target"], "inventory");
    assert_eq!(batch["fileName"], "stock_delivery.xlsx");
    assert_eq!(batch["totalRows"], 2);
    assert_eq!(batch["successfulRows"], 2);
    assert_eq!(batch["failedRows"], 0);
    assert_eq!(batch["status"], "completed");

    let batch_key = batch["key"].as_str().expect("the value is a string");
    assert!(batch_key.starts_with("imp_"));

    // Verify detail endpoint
    let (detail_status, detail_body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/imports/{batch_key}"),
        None,
        &admin,
    )
    .await;
    assert_eq!(detail_status, StatusCode::OK);
    assert_eq!(detail_body["data"]["key"], batch_key);
    assert_eq!(detail_body["data"]["successfulRows"], 2);

    // Verify list endpoint
    let (list_status, list_body) = send_authed(
        &app.router,
        "GET",
        "/api/imports?target=inventory&page=1&limit=10",
        None,
        &admin,
    )
    .await;
    assert_eq!(list_status, StatusCode::OK);
    assert!(
        list_body["data"]["items"]
            .as_array()
            .expect("the value is an array")
            .iter()
            .any(|b| b["key"] == batch_key)
    );
}

#[tokio::test]
async fn imports_records_row_errors_for_invalid_rows() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);

    let unique_suffix = Uuid::new_v4().simple().to_string()[..8].to_string();
    let valid_name = format!("Valid Item {unique_suffix}");

    let payload = json!({
        "target": "inventory",
        "fileName": "corrupted_import.csv",
        "fileType": "csv",
        "rows": [
            // Row 1: Missing name
            {
                "name": "",
                "category": "Hardware",
                "subcategory": "Tools",
                "sellingPrice": 500
            },
            // Row 2: Invalid price (<= 0)
            {
                "name": "Invalid Price Item",
                "category": "Hardware",
                "subcategory": "Tools",
                "sellingPrice": -50
            },
            // Row 3: Valid row
            {
                "name": valid_name,
                "category": format!("Cat {unique_suffix}"),
                "subcategory": format!("Sub {unique_suffix}"),
                "sellingPrice": 1200
            }
        ],
        "options": {
            "autoCreateCategories": true
        }
    });

    let (status, body) =
        send_authed(&app.router, "POST", "/api/imports", Some(payload), &admin).await;
    assert_eq!(status, StatusCode::OK);

    let batch = &body["data"];
    assert_eq!(batch["totalRows"], 3);
    assert_eq!(batch["successfulRows"], 1);
    assert_eq!(batch["failedRows"], 2);
    assert_eq!(batch["status"], "partially_completed");

    let errors = batch["errors"].as_array().expect("the value is an array");
    assert_eq!(errors.len(), 2);
    assert_eq!(errors[0]["rowNumber"], 1);
    assert_eq!(errors[1]["rowNumber"], 2);
}

/// An import has nowhere to name serial numbers, so an item that tracks them comes in with no stock.
#[tokio::test]
async fn an_item_with_serial_numbers_is_not_imported_with_stock() {
    let app = common::spawn_app_sqlite().await;
    let admin = admin_token(&app.config);
    let row = |name: &str, stock: i64| {
        json!({ "name": name, "category": "Phones", "subcategory": "Android",
                "sellingPrice": 500, "costPrice": 300, "stockQuantity": stock,
                "isSerialized": "Yes" })
    };
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/imports",
        Some(json!({
            "target": "inventory", "fileName": "phones.csv", "fileType": "csv",
            "rows": [row("With stock", 5), row("Without stock", 0)],
            "options": { "autoCreateCategories": true },
        })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["successfulRows"], 1, "{body}");
    assert_eq!(body["data"]["failedRows"], 1, "{body}");
    assert_eq!(
        body["data"]["errors"][0]["field"], "stockQuantity",
        "{body}"
    );

    let (_, products) =
        send_authed(&app.router, "GET", "/api/inventory/products", None, &admin).await;
    let items = products["data"]["items"].as_array().expect("a list");
    assert_eq!(items.len(), 1, "{products}");
    assert_eq!(items[0]["name"], "Without stock");
}

/// Categories are the Admin's to add, by an import as on the category screen. Without the option a
/// Manager can still import into the categories the shop has.
#[tokio::test]
async fn only_an_admin_import_may_add_categories() {
    let app = common::spawn_app_sqlite().await;
    let manager = manager_token(&app.config);
    let admin = admin_token(&app.config);
    let import = |auto_create: bool| {
        json!({
            "target": "inventory", "fileName": "items.csv", "fileType": "csv",
            "rows": [{ "name": "Case", "category": "Covers", "subcategory": "Clear",
                       "sellingPrice": 500, "costPrice": 300, "stockQuantity": 0 }],
            "options": { "autoCreateCategories": auto_create },
        })
    };

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/imports",
        Some(import(true)),
        &manager,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], codes::ADMIN_REQUIRED, "{body}");

    let (_, history) = send_authed(&app.router, "GET", "/api/imports", None, &manager).await;
    assert_eq!(
        history["data"]["pagination"]["total"], 0,
        "a refused import leaves no batch"
    );

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/imports",
        Some(import(true)),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["successfulRows"], 1, "{body}");

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/imports",
        Some(import(false)),
        &manager,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["successfulRows"], 1, "{body}");
}

/// Import history shows prices and names from the shop's files, so it needs the same permission as
/// importing.
#[tokio::test]
async fn import_history_needs_the_permission_to_import() {
    let app = common::spawn_app_sqlite().await;
    let staff = staff_token(&app.config);
    for uri in ["/api/imports", "/api/imports/imp_any"] {
        let (status, body) = send_authed(&app.router, "GET", uri, None, &staff).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert_eq!(body["code"], codes::PERMISSION_DENIED, "{uri}: {body}");
    }
}
