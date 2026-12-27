mod common;

use axum::body::Body;
use simplebash_pos_backend::domain::warranties::ProductWarranty;

use axum::http::{Request, StatusCode, header};
use bson::DateTime as BsonDateTime;
use mongodb::bson::{Document, doc};
use serde_json::Value;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::core::constants::{prefixes, roles};
use simplebash_pos_backend::core::id::generate_id;
use simplebash_pos_backend::domain::billing::{Invoice, InvoiceStatus, PaymentRecord};
use simplebash_pos_backend::domain::inventory::{BatchSource, Product};
use simplebash_pos_backend::domain::sequences::SequenceReservationResponse;
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::modules::billing::model::{InvoiceDocument, PaymentDocument};
use simplebash_pos_backend::modules::inventory::model::{
    CategoryDocument, ProductDocument, StockBatchDocument, SubcategoryDocument,
};
use simplebash_pos_backend::modules::sync::apply_mongo::test_support::hydrate_for_test;
use tower::ServiceExt;
use uuid::Uuid;

/// Admin token carrying its *real* permission set rather than an empty one,
/// so it satisfies the permission gates on the inventory routes these tests
/// drive (`inventory:read`/`inventory:write`) and not just the role checks.
fn admin_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}

async fn send_authed(
    router: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
    extra_headers: Vec<(&str, &str)>,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));

    for (k, v) in extra_headers {
        builder = builder.header(k, v);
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
    let headers = response.headers().clone();
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the awaited step succeeds");

    let json: serde_json::Value = if body_bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null)
    };

    (status, headers, json)
}

#[tokio::test]
async fn health_endpoint_returns_no_store_and_server_time() {
    let app = common::spawn_app().await;

    let request = Request::builder()
        .uri("/api/health")
        .body(Body::empty())
        .expect("the request is well formed");

    let response = app
        .router
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    assert_eq!(response.status(), StatusCode::OK);

    let cc = response
        .headers()
        .get(header::CACHE_CONTROL)
        .expect("the key is present")
        .to_str()
        .expect("the header is text");
    assert_eq!(cc, "no-store");

    let server_time = response.headers().get("x-server-time");
    assert!(server_time.is_some(), "missing x-server-time header");
    let st_str = server_time
        .expect("the step succeeds")
        .to_str()
        .expect("the header is text");
    assert!(
        chrono::DateTime::parse_from_rfc3339(st_str).is_ok(),
        "x-server-time must be RFC3339"
    );
}

#[tokio::test]
async fn sequence_reservation_allocates_sequential_blocks() {
    let app = common::spawn_app().await;
    let token = admin_token(&app.config);

    let (status, _, json1) = send_authed(
        &app.router,
        &token,
        "POST",
        "/api/sequences/invoice/reserve",
        Some(serde_json::json!({ "blockSize": 10 })),
        vec![],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "first reservation: {json1}");
    let res1: SequenceReservationResponse =
        serde_json::from_value(json1["data"].clone()).expect("the value deserializes");
    assert_eq!(res1.name, "invoice");
    assert_eq!(res1.prefix, "INV-");
    assert_eq!(res1.padding, 6);
    assert_eq!(res1.end - res1.start + 1, 10);

    let (status, _, json2) = send_authed(
        &app.router,
        &token,
        "POST",
        "/api/sequences/invoice/reserve",
        Some(serde_json::json!({ "blockSize": 5 })),
        vec![],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "second reservation: {json2}");
    let res2: SequenceReservationResponse =
        serde_json::from_value(json2["data"].clone()).expect("the value deserializes");
    assert_eq!(res2.start, res1.end + 1);
    assert_eq!(res2.end, res1.end + 5);
    assert_eq!(res2.end - res2.start + 1, 5);
}

#[tokio::test]
async fn negative_stock_rejection_returns_409_insufficient_stock() {
    let app = common::spawn_app().await;
    let token = admin_token(&app.config);

    // Seed category and subcategory
    let cat_key = generate_id("cat");
    let subcat_key = generate_id("subcat");
    let now = BsonDateTime::now();
    app.mongo()
        .collection::<CategoryDocument>("categories")
        .insert_one(CategoryDocument {
            id: None,
            key: cat_key.clone(),
            name: format!("Stock Test Cat {}", Uuid::new_v4()),
            icon: "Box".to_string(),
            color: "blue".to_string(),
            warranty_template: None,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    app.mongo()
        .collection::<SubcategoryDocument>("subcategories")
        .insert_one(SubcategoryDocument {
            id: None,
            key: subcat_key.clone(),
            category_key: cat_key.clone(),
            name: "Stock Subcat".to_string(),
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    // Create product with stock 5
    let product_key = generate_id(prefixes::PRODUCT);
    let prod_doc = ProductDocument {
        id: None,
        key: product_key.clone(),
        sku: format!("STK-{}", Uuid::new_v4().simple()),
        barcode: None,
        barcode_source: None,
        name: "Stock Test Product".to_string(),
        category_key: cat_key,
        subcategory_key: subcat_key,
        stock_quantity: 5,
        min_stock_threshold: Some(2),
        is_serialized: false,
        warranty: ProductWarranty::none(),
        version: 1,
        created_at: now,
        updated_at: now,
        deleted_at: None,
        updated_by_device: None,
        is_service: false,
        service_price_cents: None,
    };
    let insert_res = app
        .mongo()
        .collection::<ProductDocument>("products")
        .insert_one(prod_doc)
        .await
        .expect("the awaited step succeeds");
    let prod_id = insert_res
        .inserted_id
        .as_object_id()
        .expect("the value is an object id")
        .to_hex();
    let batch_key = generate_id(prefixes::STOCK_BATCH);
    app.mongo()
        .collection::<StockBatchDocument>("stock_batches")
        .insert_one(StockBatchDocument {
            id: None,
            key: batch_key.clone(),
            product_key: product_key.clone(),
            source: BatchSource::Opening,
            purchase_key: None,
            supplier_key: None,
            received_quantity: 5,
            remaining_quantity: 5,
            unit_cost_cents: 1000,
            selling_price_cents: 1500,
            received_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    // Take 10 out of a batch holding 5 (which would yield -5 stock)
    let (status, _, json) = send_authed(
        &app.router,
        &token,
        "PATCH",
        &format!("/api/inventory/products/{prod_id}/stock"),
        Some(serde_json::json!({ "delta": -10, "reason": "oversell test", "batchKey": batch_key })),
        vec![],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "response: {json}");
    assert_eq!(json["code"], "INSUFFICIENT_STOCK");
    assert_eq!(json["details"]["available"], 5);
    assert_eq!(json["details"]["requested"], 10);
    assert_eq!(json["details"]["productId"], prod_id);
    assert_eq!(json["details"]["batchKey"], batch_key);
}

#[tokio::test]
async fn optimistic_concurrency_product_version_conflict() {
    let app = common::spawn_app().await;
    let token = admin_token(&app.config);

    let cat_key = generate_id("cat");
    let subcat_key = generate_id("subcat");
    let now = BsonDateTime::now();
    app.mongo()
        .collection::<CategoryDocument>("categories")
        .insert_one(CategoryDocument {
            id: None,
            key: cat_key.clone(),
            name: format!("Opt Test Cat {}", Uuid::new_v4()),
            icon: "Box".to_string(),
            color: "blue".to_string(),
            warranty_template: None,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    app.mongo()
        .collection::<SubcategoryDocument>("subcategories")
        .insert_one(SubcategoryDocument {
            id: None,
            key: subcat_key.clone(),
            category_key: cat_key.clone(),
            name: "Opt Subcat".to_string(),
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    let prod_doc = ProductDocument {
        id: None,
        key: generate_id(prefixes::PRODUCT),
        sku: format!("OPT-{}", Uuid::new_v4().simple()),
        barcode: None,
        barcode_source: None,
        name: "Opt Concurrency Product".to_string(),
        category_key: cat_key,
        subcategory_key: subcat_key,
        stock_quantity: 10,
        min_stock_threshold: Some(2),
        is_serialized: false,
        warranty: ProductWarranty::none(),
        version: 1,
        created_at: now,
        updated_at: now,
        deleted_at: None,
        updated_by_device: Some("pos-terminal-1".to_string()),
        is_service: false,
        service_price_cents: None,
    };
    let insert_res = app
        .mongo()
        .collection::<ProductDocument>("products")
        .insert_one(prod_doc)
        .await
        .expect("the awaited step succeeds");
    let prod_id = insert_res
        .inserted_id
        .as_object_id()
        .expect("the value is an object id")
        .to_hex();

    // 1. PUT with wrong If-Match: 2 (expected 1)
    let (status, _, json) = send_authed(
        &app.router,
        &token,
        "PUT",
        &format!("/api/inventory/products/{prod_id}"),
        Some(serde_json::json!({
            "name": "Updated Product Name",
            "minStockThreshold": 2
        })),
        vec![("if-match", "2"), ("x-device-id", "pos-terminal-2")],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "should conflict: {json}");
    assert_eq!(json["code"], "VERSION_CONFLICT");
    assert_eq!(json["details"]["expectedVersion"], 2);
    assert_eq!(json["details"]["serverVersion"], 1);
    assert_eq!(json["details"]["updatedByDevice"], "pos-terminal-1");

    // 2. PUT with matching If-Match: 1 (should succeed and increment version to 2)
    let (status, _, json_ok) = send_authed(
        &app.router,
        &token,
        "PUT",
        &format!("/api/inventory/products/{prod_id}"),
        Some(serde_json::json!({
            "name": "Updated Product Name",
            "minStockThreshold": 2
        })),
        vec![("if-match", "1"), ("x-device-id", "pos-terminal-2")],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "should succeed: {json_ok}");
    let updated_product: Product =
        serde_json::from_value(json_ok["data"].clone()).expect("the value deserializes");
    assert_eq!(updated_product.version, 2);
    assert_eq!(updated_product.name, "Updated Product Name");
    assert_eq!(
        updated_product.updated_by_device,
        Some("pos-terminal-2".to_string())
    );
}

#[tokio::test]
async fn sync_status_needs_a_token_and_reports_no_setup_outside_the_cloud() {
    let app = common::spawn_app().await;

    let request = Request::builder()
        .uri("/api/sync/status")
        .body(Body::empty())
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let token = admin_token(&app.config);
    let (status, _, json) =
        send_authed(&app.router, &token, "GET", "/api/sync/status", None, vec![]).await;
    assert_eq!(status, StatusCode::OK, "sync status response: {json}");
    // Not a cloud shop: the setup flags are off (they only mean something per tenant).
    assert_eq!(json["data"]["setupCompleted"], false);
    assert_eq!(json["data"]["sampleDataLoaded"], false);
    assert!(json["data"]["serverTime"].is_string());
}

/// The stored row `key` of `table` in the form it travels to a device.
async fn as_synced(app: &common::TestApp, table: &str, resource: &str, key: &str) -> Value {
    let document = app
        .mongo()
        .collection::<Document>(table)
        .find_one(doc! { "key": key })
        .await
        .expect("the row is read")
        .expect("the row is stored");
    hydrate_for_test(&app.db_handle, resource, document)
        .await
        .expect("the row can be sent")
}

/// A row that reaches a device by sync has to be indistinguishable from the same row returned by
/// `GET /products`: camelCase, no `{"$oid"}`/`{"$date"}` wrappers, the `category`/`subcategory`
/// names resolved, and a category carrying its subcategories.
#[tokio::test]
async fn synced_items_match_the_rest_dto_shape() {
    let app = common::spawn_app().await;

    let cat_key = generate_id(prefixes::CATEGORY);
    let sub_key = generate_id(prefixes::SUBCATEGORY);
    let now = BsonDateTime::now();
    let category_name = format!("Shape Cat {}", Uuid::new_v4());
    let subcategory_name = format!("Shape Sub {}", Uuid::new_v4());

    app.mongo()
        .collection::<CategoryDocument>("categories")
        .insert_one(CategoryDocument {
            id: None,
            key: cat_key.clone(),
            name: category_name.clone(),
            icon: "Box".to_string(),
            color: "blue".to_string(),
            warranty_template: None,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    app.mongo()
        .collection::<SubcategoryDocument>("subcategories")
        .insert_one(SubcategoryDocument {
            id: None,
            key: sub_key.clone(),
            category_key: cat_key.clone(),
            name: subcategory_name.clone(),
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    let product_key = generate_id(prefixes::PRODUCT);
    app.mongo()
        .collection::<ProductDocument>("products")
        .insert_one(ProductDocument {
            id: None,
            key: product_key.clone(),
            sku: format!("SKU-{}", Uuid::new_v4()),
            barcode: None,
            barcode_source: None,
            name: "Shape Probe Product".to_string(),
            category_key: cat_key.clone(),
            subcategory_key: sub_key.clone(),
            stock_quantity: 7,
            min_stock_threshold: Some(2),
            is_serialized: false,
            warranty: ProductWarranty::none(),
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
            is_service: false,
            service_price_cents: None,
        })
        .await
        .expect("the awaited step succeeds");

    let product = as_synced(&app, "products", "products", &product_key).await;

    // Deserializing into the very type `GET /products` returns is the
    // strongest available assertion that the two feeds agree.
    let typed: Product = serde_json::from_value(product.clone())
        .expect("a sync item must deserialize as the REST Product DTO");
    assert_eq!(typed.stock_quantity, 7);
    assert_eq!(typed.version, 1);

    // The display names the read path resolves must be present, not the keys.
    assert_eq!(typed.category, category_name);
    assert_eq!(typed.subcategory, subcategory_name);

    // camelCase, and no BSON wrappers leaking through.
    assert!(product["priceTiers"].is_array());
    assert!(product.get("price_tiers").is_none());
    assert!(product["id"].is_string(), "_id must be a hex string");
    assert!(product.get("_id").is_none());
    assert!(
        product["createdAt"].is_string(),
        "dates must be ISO strings, not {{$date}}"
    );

    // A category must carry its subcategories, which live in their own
    // collection and are absent from the raw document.
    let category = as_synced(&app, "categories", "categories", &cat_key).await;
    let subcategories = category["subcategories"]
        .as_array()
        .expect("a synced category must carry its subcategories");
    assert!(
        subcategories
            .iter()
            .any(|s| s["name"] == serde_json::json!(subcategory_name)),
        "subcategories must be resolved into the category: {category}"
    );
}

/// Same guard as `synced_items_match_the_rest_dto_shape`, for invoices and payments.
#[tokio::test]
async fn synced_invoices_and_payments_match_the_rest_dto_shape() {
    let app = common::spawn_app().await;

    let invoice_key = generate_id(prefixes::INVOICE);
    let now = BsonDateTime::now();
    let invoice_number = format!("INV-{}", Uuid::new_v4());

    app.mongo()
        .collection::<InvoiceDocument>("invoices")
        .insert_one(InvoiceDocument {
            id: None,
            key: invoice_key.clone(),
            invoice_number: invoice_number.clone(),
            customer_key: None,
            customer_name_snapshot: None,
            customer_phone_snapshot: None,
            customer_address_snapshot: None,
            cashier_id: "usr_shape_test".to_string(),
            cashier_name_snapshot: "Shape Test Cashier".to_string(),
            items: vec![],
            subtotal_cents: 5000,
            discount_type: "fixed".to_string(),
            discount_value: 0.0,
            discount_cents: 0,
            total_cents: 5000,
            advance_cents: 0,
            payment_method: "cash".to_string(),
            split_payments: None,
            is_credit: false,
            amount_received_cents: Some(5000),
            change_due_cents: Some(0),
            due_date: None,
            card_last4: None,
            card_ref: None,
            online_ref: None,
            online_note: None,
            status: InvoiceStatus::Paid,
            notes: None,
            shop_profile_snapshot: serde_json::json!({ "tradingName": "Shape Test Shop" }),
            warranty_terms_snapshot: None,
            document_selection: None,
            voided_at: None,
            voided_by: None,
            voided_reason: None,
            closed_at: None,
            closed_by: None,
            credit_note_count: 0,
            refunded_cents: 0,
            session_key: None,
            version: 1,
            created_at: now,
            updated_at: now,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");

    let payment_key = generate_id(prefixes::PAYMENT);
    app.mongo()
        .collection::<PaymentDocument>("payments")
        .insert_one(PaymentDocument {
            id: None,
            key: payment_key.clone(),
            invoice_key: Some(invoice_key.clone()),
            amount_cents: 5000,
            payment_method: "cash".to_string(),
            notes: None,
            session_key: None,
            recorded_by_user_id: "usr_shape_test".to_string(),
            recorded_by_name_snapshot: "Shape Test Cashier".to_string(),
            recorded_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            advance_key: None,
        })
        .await
        .expect("the awaited step succeeds");

    let invoice = as_synced(&app, "invoices", "invoices", &invoice_key).await;
    let typed_invoice: Invoice = serde_json::from_value(invoice.clone())
        .expect("a sync item must deserialize as the REST Invoice DTO");
    assert_eq!(typed_invoice.total_cents, 5000);
    assert_eq!(typed_invoice.status, InvoiceStatus::Paid);
    assert_eq!(typed_invoice.invoice_number, invoice_number);

    // camelCase, and no BSON wrappers leaking through.
    assert!(invoice["totalCents"].is_number());
    assert!(invoice.get("total_cents").is_none());
    assert!(invoice["invoiceNumber"].is_string());
    assert!(invoice.get("invoice_number").is_none());
    assert!(invoice["id"].is_string(), "_id must be a hex string");
    assert!(invoice.get("_id").is_none());
    assert!(
        invoice["createdAt"].is_string(),
        "dates must be ISO strings, not {{$date}}"
    );

    let payment = as_synced(&app, "payments", "payments", &payment_key).await;
    let typed_payment: PaymentRecord = serde_json::from_value(payment.clone())
        .expect("a sync item must deserialize as the REST PaymentRecord DTO");
    assert_eq!(typed_payment.amount_cents, 5000);
    assert_eq!(
        typed_payment.invoice_key.as_deref(),
        Some(invoice_key.as_str())
    );

    // camelCase, and no BSON wrappers leaking through.
    assert!(payment["amountCents"].is_number());
    assert!(payment.get("amount_cents").is_none());
    assert!(payment["invoiceKey"].is_string());
    assert!(payment.get("invoice_key").is_none());
    assert!(payment["id"].is_string(), "_id must be a hex string");
    assert!(payment.get("_id").is_none());
}

/// Same guard as `synced_items_match_the_rest_dto_shape`, for employees, which carry their login.
#[tokio::test]
async fn synced_employees_match_the_rest_dto_shape() {
    let app = common::spawn_app().await;
    let token = admin_token(&app.config);

    let employee_name = format!("Shape Employee {}", Uuid::new_v4());
    let (status, _, created) = send_authed(
        &app.router,
        &token,
        "POST",
        "/api/employees",
        Some(serde_json::json!({
            "name": employee_name,
            "phone": "0771234567",
            "role": "technician",
            "defaultSplitType": "percentage",
            "defaultSplitValue": 20.0,
        })),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let employee_key = created["data"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let item = as_synced(&app, "employees", "employees", &employee_key).await;

    let typed: simplebash_pos_backend::domain::employees::Employee =
        serde_json::from_value(item.clone())
            .expect("a sync item must deserialize as the REST Employee DTO");
    assert_eq!(typed.name, employee_name);
    assert!(typed.login.is_none(), "no login was ever linked");

    // camelCase, and no BSON wrappers leaking through.
    assert!(item["defaultSplitValue"].is_number());
    assert!(item.get("default_split_value").is_none());
    assert!(item["id"].is_string(), "_id must be a hex string");
    assert!(item.get("_id").is_none());
}

/// Linking a login changes no field of the employee row itself (the link lives on the `users`
/// row), so without an `updated_at` bump sync would never send that employee again and a device
/// would show "no login" forever. See `modules::employees::service::touch_by_key`.
#[tokio::test]
async fn linking_a_login_marks_the_employee_as_changed() {
    let app = common::spawn_app().await;
    let token = admin_token(&app.config);

    let (status, _, created) = send_authed(
        &app.router,
        &token,
        "POST",
        "/api/employees",
        Some(serde_json::json!({
            "name": format!("Touch Regression {}", Uuid::new_v4()),
            "phone": "0771234567",
            "role": "technician",
            "defaultSplitType": "percentage",
            "defaultSplitValue": 20.0,
        })),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let employee_key = created["data"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let before = as_synced(&app, "employees", "employees", &employee_key).await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let (status, _, _) = send_authed(
        &app.router,
        &token,
        "POST",
        "/api/users",
        Some(serde_json::json!({
            "name": "Touch Regression Login",
            "username": format!("touch-regression-{}", &Uuid::new_v4().simple().to_string()[..12]),
            "password": "Password123!",
            "role": "staff",
            "employeeKey": employee_key,
        })),
        vec![],
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);

    let after = as_synced(&app, "employees", "employees", &employee_key).await;
    assert_ne!(before["updatedAt"], after["updatedAt"], "{after}");
    assert!(
        !after["login"].is_null(),
        "it carries the new login: {after}"
    );
}
