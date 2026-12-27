mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode};

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::core::constants::roles;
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

fn staff_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    )
}

fn admin_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}

async fn seed_category_with_subcategory(app: &common::TestApp) -> (String, String) {
    let token = admin_token(&app.config);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/inventory/categories",
        Some(json!({
            "name": format!("Serial Test Category {}", Uuid::new_v4()),
            "icon": "Box",
            "color": "blue",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    let category_key = body["data"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    let (status, body) = send_authed(
        &app.router,
        "POST",
        &format!("/api/inventory/categories/{category_key}/subcategories"),
        Some(json!({ "name": "Phones" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    // `POST /categories/{key}/subcategories` returns the whole updated
    // `CategoryInfo` (not the bare new subcategory) — take the last nested
    // subcategory, the one just added.
    let subcategory_key = body["data"]["subcategories"]
        .as_array()
        .expect("the value is an array")
        .last()
        .expect("the list is not empty")["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    (category_key, subcategory_key)
}

/// Price every serialized unit in these tests is received (and so sold) at.
const SERIAL_PRICE_CENTS: i64 = 50000;

/// Creates a serialized product (no initial stock — a serialized product's
/// bundled-supplier-intake path is out of scope, see
/// `service::product::create_product`'s comment) with a warranty period.
async fn seed_serialized_product(
    app: &common::TestApp,
    warranty_months: i64,
) -> (String, String, i64) {
    let (category_key, subcategory_key) = seed_category_with_subcategory(app).await;
    let token = admin_token(&app.config);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": "Serialized Test Phone",
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "warranty": {
                "coverage": { "kind": "limited", "value": warranty_months, "unit": "months" },
                "warrantyType": "shop",
            },
            "minStockThreshold": 1,
            "isSerialized": true,
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    (
        body["data"]["id"]
            .as_str()
            .expect("the value is a string")
            .to_string(),
        body["data"]["key"]
            .as_str()
            .expect("the value is a string")
            .to_string(),
        SERIAL_PRICE_CENTS,
    )
}

async fn seed_supplier(app: &common::TestApp) -> String {
    let token = admin_token(&app.config);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/suppliers",
        Some(json!({
            "name": format!("Serial Test Supplier {}", Uuid::new_v4()),
            "contactPerson": "Jane Supplier",
            "primaryPhone": format!("+9477{:07}", Uuid::new_v4().as_u128() % 10_000_000),
            "address": "123 Test Street, Colombo",
            "suppliedCategories": ["Phones"],
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    body["data"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string()
}

async fn record_purchase(
    app: &common::TestApp,
    supplier_key: &str,
    product_key: &str,
    quantity: i64,
    unit_cost_cents: i64,
    serial_numbers: Option<Vec<String>>,
) -> (StatusCode, Value) {
    let token = admin_token(&app.config);
    let mut line = json!({
        "productKey": product_key,
        "quantity": quantity,
        "lineTotalCents": quantity * unit_cost_cents,
        "sellingPriceCents": SERIAL_PRICE_CENTS,
    });
    if let Some(serials) = serial_numbers {
        line["serialNumbers"] = json!(serials);
    }
    let body = json!({
        "supplierKey": supplier_key,
        "date": chrono::Utc::now().to_rfc3339(),
        "lines": [line],
    });
    send_authed(
        &app.router,
        "POST",
        "/api/purchase-receipts",
        Some(body),
        &token,
    )
    .await
}

async fn list_serials(
    app: &common::TestApp,
    product_key: &str,
    status: Option<&str>,
) -> Vec<Value> {
    let token = staff_token(&app.config);
    let uri = match status {
        Some(s) => format!("/api/inventory/products/{product_key}/serials?status={s}"),
        None => format!("/api/inventory/products/{product_key}/serials"),
    };
    let (status_code, body) = send_authed(&app.router, "GET", &uri, None, &token).await;
    assert_eq!(status_code, StatusCode::OK, "Body: {body}");
    body["data"]["items"]
        .as_array()
        .expect("the value is an array")
        .clone()
}

fn unique_serials(prefix: &str, count: i64) -> Vec<String> {
    (0..count)
        .map(|i| format!("{prefix}-{}-{}", Uuid::new_v4(), i))
        .collect()
}

#[tokio::test]
async fn purchase_receipt_mints_in_stock_serials_for_a_serialized_product() {
    let app = common::spawn_app().await;
    let (_prod_id, prod_key, _price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;

    let serials = unique_serials("MINT", 3);
    let (status, body) = record_purchase(
        &app,
        &supplier_key,
        &prod_key,
        3,
        30000,
        Some(serials.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");

    let in_stock = list_serials(&app, &prod_key, Some("in_stock")).await;
    assert_eq!(in_stock.len(), 3);
    let minted: Vec<String> = in_stock
        .iter()
        .map(|s| {
            s["serialNumber"]
                .as_str()
                .expect("the value is a string")
                .to_string()
        })
        .collect();
    for serial in &serials {
        assert!(minted.contains(serial), "expected {serial} to be minted");
    }
}

#[tokio::test]
async fn purchase_receipt_rejects_wrong_serial_count_for_a_serialized_product() {
    let app = common::spawn_app().await;
    let (_prod_id, prod_key, _price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;

    let (status, body) = record_purchase(
        &app,
        &supplier_key,
        &prod_key,
        3,
        30000,
        Some(unique_serials("SHORT", 2)),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
}

#[tokio::test]
async fn purchase_receipt_rejects_a_duplicate_serial_number() {
    let app = common::spawn_app().await;
    let (_prod_id, prod_key, _price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;

    let dup = unique_serials("DUP", 1);
    let (status, body) =
        record_purchase(&app, &supplier_key, &prod_key, 1, 30000, Some(dup.clone())).await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");

    let (status2, body2) =
        record_purchase(&app, &supplier_key, &prod_key, 1, 30000, Some(dup)).await;
    assert_eq!(status2, StatusCode::CONFLICT, "Body: {body2}");
    assert_eq!(body2["code"], "SERIAL_ALREADY_EXISTS");
}

/// Completes a retail sale for a serialized product, providing `serialNumbers`.
async fn complete_serialized_sale(
    app: &common::TestApp,
    token: &str,
    product_key: &str,
    serial_numbers: Vec<String>,
    unit_price_cents: i64,
) -> (StatusCode, Value) {
    let quantity = serial_numbers.len() as i64;
    complete_serialized_sale_with_quantity(
        app,
        token,
        product_key,
        serial_numbers,
        quantity,
        unit_price_cents,
    )
    .await
}

/// Same as `complete_serialized_sale` but lets the caller supply a
/// `quantity` independent of `serial_numbers.len()` — needed to exercise
/// the exact-count validation itself (a mismatch is the point of the test).
async fn complete_serialized_sale_with_quantity(
    app: &common::TestApp,
    token: &str,
    product_key: &str,
    serial_numbers: Vec<String>,
    quantity: i64,
    unit_price_cents: i64,
) -> (StatusCode, Value) {
    let body = json!({
        "staff": { "cashierName": "Cashier Bob" },
        "items": [{
            "productKey": product_key,
            "quantity": quantity,
            "discountCents": 0,
            "sourceType": "retail",
            "serialNumbers": serial_numbers,
        }],
        "payment": {
            "paymentMethod": "cash",
            "advances": [], "isCredit": false,
            "amountReceivedCents": unit_price_cents * quantity
        },
        "shopProfileSnapshot": { "tradingName": "Tech Shop" }
    });
    send_authed(&app.router, "POST", "/api/billing/sales", Some(body), token).await
}

#[tokio::test]
async fn sale_of_serialized_product_requires_exact_serial_count() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;
    let serials = unique_serials("CNT", 2);
    let (status, body) = record_purchase(
        &app,
        &supplier_key,
        &prod_key,
        2,
        30000,
        Some(serials.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");

    // Sell quantity 2 but supply only 1 serial number.
    let (sale_status, sale_body) = complete_serialized_sale_with_quantity(
        &app,
        &token,
        &prod_key,
        vec![serials[0].clone()],
        2,
        price,
    )
    .await;
    assert_eq!(sale_status, StatusCode::BAD_REQUEST, "Body: {sale_body}");
}

#[tokio::test]
async fn sale_of_serialized_product_rejects_unknown_serial() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;

    let (sale_status, sale_body) = complete_serialized_sale(
        &app,
        &token,
        &prod_key,
        vec!["NOPE-NOT-REAL".to_string()],
        price,
    )
    .await;
    assert_eq!(sale_status, StatusCode::NOT_FOUND, "Body: {sale_body}");
    assert_eq!(sale_body["code"], "SERIAL_NOT_FOUND");
}

#[tokio::test]
async fn sale_of_serialized_product_rejects_an_already_sold_serial() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;
    let serials = unique_serials("RESOLD", 1);
    let (status, body) = record_purchase(
        &app,
        &supplier_key,
        &prod_key,
        1,
        30000,
        Some(serials.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");

    let (first_status, first_body) =
        complete_serialized_sale(&app, &token, &prod_key, serials.clone(), price).await;
    assert_eq!(first_status, StatusCode::OK, "Body: {first_body}");

    let (second_status, second_body) =
        complete_serialized_sale(&app, &token, &prod_key, serials, price).await;
    assert_eq!(second_status, StatusCode::CONFLICT, "Body: {second_body}");
    assert_eq!(second_body["code"], "SERIAL_ALREADY_SOLD");
}

#[tokio::test]
async fn sale_of_serialized_product_flips_serial_to_sold_and_issues_its_warranty() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let supplier_key = seed_supplier(&app).await;
    let serials = unique_serials("SOLD", 1);
    let (status, body) = record_purchase(
        &app,
        &supplier_key,
        &prod_key,
        1,
        30000,
        Some(serials.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");

    let (sale_status, sale_body) =
        complete_serialized_sale(&app, &token, &prod_key, serials.clone(), price).await;
    assert_eq!(sale_status, StatusCode::OK, "Body: {sale_body}");

    let sold = list_serials(&app, &prod_key, Some("sold")).await;
    assert_eq!(sold.len(), 1);
    assert_eq!(sold[0]["serialNumber"], serials[0]);
    assert!(sold[0].get("warrantyExpiresAt").is_none(), "{}", sold[0]);
    assert_eq!(sold[0]["invoiceKey"], sale_body["data"]["invoice"]["key"]);

    // The warranty is its own record, one per sold serial.
    let invoice_key = sale_body["data"]["invoice"]["key"]
        .as_str()
        .expect("the value is a string");
    let (status, warranties) = send_authed(
        &app.router,
        "GET",
        &format!("/api/warranties?invoiceKey={invoice_key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{warranties}");
    let items = warranties["data"]["items"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(items.len(), 1, "{warranties}");
    assert_eq!(items[0]["serialNumber"], serials[0]);
    assert_eq!(items[0]["coverage"]["value"], 12);
    assert_eq!(items[0]["state"], "active");

    // The unit sells at, and is costed from, the batch it was received in.
    let line = &sale_body["data"]["invoice"]["items"][0];
    assert_eq!(line["unitPriceCents"], SERIAL_PRICE_CENTS);
    assert_eq!(line["unitCostCents"], 30000);
    assert_eq!(line["batchAllocations"][0]["batchKey"], sold[0]["batchKey"]);
    assert_eq!(line["batchAllocations"][0]["quantity"], 1);

    let in_stock = list_serials(&app, &prod_key, Some("in_stock")).await;
    assert!(in_stock.is_empty());
}

#[tokio::test]
async fn voiding_an_invoice_puts_its_sold_serials_back_in_stock_on_mongo() {
    void_puts_sold_serials_back_in_stock(common::spawn_app().await).await;
}

#[tokio::test]
async fn voiding_an_invoice_puts_its_sold_serials_back_in_stock_on_sqlite() {
    void_puts_sold_serials_back_in_stock(common::spawn_app_sqlite().await).await;
}

async fn void_puts_sold_serials_back_in_stock(app: common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let admin = admin_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/invoices/{invoice_key}/void"),
        Some(json!({ "reason": "Entered by mistake" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(
        body["message"], "Invoice voided successfully",
        "voiding must not leave warnings: {body}"
    );

    let in_stock = list_serials(&app, &prod_key, Some("in_stock")).await;
    let unit = in_stock
        .iter()
        .find(|s| s["serialNumber"] == serial.as_str())
        .unwrap_or_else(|| panic!("serial {serial} is back in stock: {in_stock:?}"));
    assert!(unit.get("invoiceKey").is_none(), "unit: {unit}");
    assert!(unit.get("soldAt").is_none(), "unit: {unit}");

    // The released unit can be sold again.
    let (status, body) =
        complete_serialized_sale(&app, &token, &prod_key, vec![serial.clone()], price).await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
}

/// Sells one serialized unit and returns its invoice key + serial number.
async fn sell_one_serialized_unit(
    app: &common::TestApp,
    token: &str,
    prod_key: &str,
    price: i64,
    warranty_months: i64,
) -> (String, String) {
    let _ = warranty_months;
    let supplier_key = seed_supplier(app).await;
    let serials = unique_serials("RET", 1);
    let (status, body) = record_purchase(
        app,
        &supplier_key,
        prod_key,
        1,
        30000,
        Some(serials.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "Body: {body}");
    let (sale_status, sale_body) =
        complete_serialized_sale(app, token, prod_key, serials.clone(), price).await;
    assert_eq!(sale_status, StatusCode::OK, "Body: {sale_body}");
    (
        sale_body["data"]["invoice"]["key"]
            .as_str()
            .expect("the value is a string")
            .to_string(),
        serials[0].clone(),
    )
}

#[tokio::test]
async fn credit_note_requires_serial_number_for_a_serialized_line() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, _serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key,
                "quantity": 1,
                "reason": "defective",
                "condition": "resalable",
            }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
}

#[tokio::test]
async fn credit_note_resalable_serial_goes_back_in_stock_and_reports_within_warranty() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key,
                "quantity": 1,
                "reason": "defective",
                "condition": "resalable",
                "serialNumber": serial,
            }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["returnedItems"][0]["withinWarranty"], true);

    let resalable = list_serials(&app, &prod_key, Some("in_stock")).await;
    assert_eq!(resalable.len(), 1);
    assert_eq!(resalable[0]["serialNumber"], serial);
}

#[tokio::test]
async fn credit_note_damaged_write_off_serial_transitions_to_written_off() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key,
                "quantity": 1,
                "reason": "defective",
                "condition": "damaged",
                "disposition": "write_off_scrap",
                "serialNumber": serial,
            }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let written_off = list_serials(&app, &prod_key, Some("written_off")).await;
    assert_eq!(written_off.len(), 1);
    assert_eq!(written_off[0]["serialNumber"], serial);
}

#[tokio::test]
async fn credit_note_damaged_return_to_supplier_serial_transitions_to_under_warranty_claim() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key,
                "quantity": 1,
                "reason": "warranty_claim",
                "condition": "damaged",
                "disposition": "return_to_supplier",
                "serialNumber": serial,
            }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let claims = list_serials(&app, &prod_key, Some("under_warranty_claim")).await;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0]["serialNumber"], serial);
}

#[tokio::test]
async fn credit_note_pending_inspection_serial_transitions_to_returned_faulty() {
    let app = common::spawn_app().await;
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (_prod_id, prod_key, price) = seed_serialized_product(&app, 12).await;
    let (invoice_key, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key,
                "quantity": 1,
                "reason": "other",
                "condition": "pending_inspection",
                "serialNumber": serial,
            }],
            "paymentMethod": "cash",
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");

    let faulty = list_serials(&app, &prod_key, Some("returned_faulty")).await;
    assert_eq!(faulty.len(), 1);
    assert_eq!(faulty[0]["serialNumber"], serial);

    // The inspection finds it sellable: resolving the credit note puts the serial back.
    let credit_note_key = body["data"]["key"].as_str().expect("a credit note key");
    let admin = admin_token(&app.config);
    let (status, resolved) = send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/credit-notes/{credit_note_key}/resolve"),
        Some(json!({ "lines": [{ "lineIndex": 0, "condition": "resalable" }] })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {resolved}");
    assert_eq!(
        list_serials(&app, &prod_key, Some("returned_faulty"))
            .await
            .len(),
        0
    );
    let resalable = list_serials(&app, &prod_key, Some("in_stock")).await;
    assert_eq!(resalable.len(), 1);
    assert_eq!(resalable[0]["serialNumber"], serial);
}

/// Returns one unit of `invoice_key` in the given condition and answers the credit note's key.
async fn return_unit(
    app: &common::TestApp,
    invoice_key: &str,
    prod_key: &str,
    serial: &str,
    condition: &str,
) -> String {
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{
                "productKey": prod_key, "quantity": 1, "reason": "defective",
                "condition": condition, "serialNumber": serial,
            }],
            "paymentMethod": "cash",
        })),
        &staff_token(&app.config),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["key"].as_str().expect("a key").to_string()
}

async fn void_note(app: &common::TestApp, note_key: &str) -> (StatusCode, Value) {
    send_authed(
        &app.router,
        "POST",
        &format!("/api/billing/credit-notes/{note_key}/void"),
        Some(json!({ "reason": "Entered by mistake" })),
        &admin_token(&app.config),
    )
    .await
}

async fn stock_of(app: &common::TestApp, prod_id: &str) -> i64 {
    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/inventory/products/{prod_id}"),
        None,
        &admin_token(&app.config),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["stockQuantity"].as_i64().expect("a number")
}

/// The one unit of `prod_key` with this serial number, whatever its status.
async fn unit(app: &common::TestApp, prod_key: &str, serial: &str) -> Value {
    list_serials(app, prod_key, None)
        .await
        .into_iter()
        .find(|unit| unit["serialNumber"] == serial)
        .expect("the serial is tracked")
}

/// A unit returned in sellable condition can be sold again, and only the return that last touched
/// it can be voided.
async fn resale_after_return_scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (prod_id, prod_key, price) = seed_serialized_product(app, 12).await;
    let (first_sale, serial) = sell_one_serialized_unit(app, &token, &prod_key, price, 12).await;
    assert_eq!(stock_of(app, &prod_id).await, 0);

    let first_return = return_unit(app, &first_sale, &prod_key, &serial, "resalable").await;
    assert_eq!(stock_of(app, &prod_id).await, 1);
    let back = unit(app, &prod_key, &serial).await;
    assert_eq!(back["status"], "in_stock", "{back}");
    assert_eq!(back["creditNoteKey"], first_return.as_str());
    assert!(back.get("invoiceKey").is_none(), "{back}");
    assert!(back.get("soldAt").is_none(), "{back}");
    let (status, found) = send_authed(
        &app.router,
        "GET",
        &format!("/api/inventory/serials/by-number/{serial}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["data"]["sellingPriceCents"], price);

    let (status, body) =
        complete_serialized_sale(app, &token, &prod_key, vec![serial.clone()], price).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let second_sale = body["data"]["invoice"]["key"]
        .as_str()
        .expect("a key")
        .to_string();
    assert_eq!(stock_of(app, &prod_id).await, 0);
    assert_eq!(
        unit(app, &prod_key, &serial).await["invoiceKey"],
        second_sale.as_str()
    );

    // The unit now belongs to the second customer: the first return stands.
    let (status, body) = void_note(app, &first_return).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "SERIAL_ALREADY_SOLD");

    // Also when it has come back since: it is in stock because of the second return.
    let second_return = return_unit(app, &second_sale, &prod_key, &serial, "resalable").await;
    let (status, body) = void_note(app, &first_return).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 1);
    assert_eq!(unit(app, &prod_key, &serial).await["status"], "in_stock");

    let (status, body) = void_note(app, &second_return).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 0);
    let kept = unit(app, &prod_key, &serial).await;
    assert_eq!(kept["status"], "sold", "{kept}");
    assert_eq!(kept["invoiceKey"], second_sale.as_str());
}

#[tokio::test]
async fn a_returned_unit_can_be_sold_again_on_mongo() {
    resale_after_return_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn a_returned_unit_can_be_sold_again_on_sqlite() {
    resale_after_return_scenario(&common::spawn_app_sqlite().await).await;
}

/// Voiding a return gives the unit back to its sale, with the sale's own date, whatever condition
/// it came back in.
async fn voided_return_scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    for condition in ["resalable", "open_box_discount", "pending_inspection"] {
        let (prod_id, prod_key, price) = seed_serialized_product(app, 12).await;
        let (sale, serial) = sell_one_serialized_unit(app, &token, &prod_key, price, 12).await;
        let note = return_unit(app, &sale, &prod_key, &serial, condition).await;
        let (status, body) = void_note(app, &note).await;
        assert_eq!(status, StatusCode::OK, "{condition}: {body}");
        assert_eq!(stock_of(app, &prod_id).await, 0, "{condition}");

        let kept = unit(app, &prod_key, &serial).await;
        assert_eq!(kept["status"], "sold", "{condition}: {kept}");
        assert_eq!(kept["invoiceKey"], sale.as_str());
        let (_, invoice) = send_authed(
            &app.router,
            "GET",
            &format!("/api/billing/invoices/{sale}"),
            None,
            &token,
        )
        .await;
        assert_eq!(kept["soldAt"], invoice["data"]["createdAt"], "{condition}");

        let (status, body) =
            complete_serialized_sale(app, &token, &prod_key, vec![serial], price).await;
        assert_eq!(status, StatusCode::CONFLICT, "{condition}: {body}");
    }
}

#[tokio::test]
async fn voiding_a_return_gives_the_unit_back_to_its_sale_on_mongo() {
    voided_return_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn voiding_a_return_gives_the_unit_back_to_its_sale_on_sqlite() {
    voided_return_scenario(&common::spawn_app_sqlite().await).await;
}

/// Creates an item as an admin with these fields on top of the required ones.
async fn create_item(app: &common::TestApp, extra: Value) -> (StatusCode, Value) {
    let (category_key, subcategory_key) = seed_category_with_subcategory(app).await;
    let mut body = json!({
        "name": format!("Item {}", Uuid::new_v4()),
        "categoryKey": category_key, "subcategoryKey": subcategory_key,
        "warranty": { "coverage": { "kind": "none" } }, "minStockThreshold": 1,
    });
    for (field, value) in extra.as_object().expect("an object") {
        body[field] = value.clone();
    }
    send_authed(
        &app.router,
        "POST",
        "/api/inventory/products",
        Some(body),
        &admin_token(&app.config),
    )
    .await
}

async fn adjust(app: &common::TestApp, prod_id: &str, body: Value) -> (StatusCode, Value) {
    send_authed(
        &app.router,
        "PATCH",
        &format!("/api/inventory/products/{prod_id}/stock"),
        Some(body),
        &admin_token(&app.config),
    )
    .await
}

async fn only_batch(app: &common::TestApp, prod_key: &str) -> String {
    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/inventory/products/{prod_key}/batches"),
        None,
        &admin_token(&app.config),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["items"][0]["key"]
        .as_str()
        .expect("a key")
        .to_string()
}

/// Sets how many units a product and its one batch hold, behind the API's back.
async fn force_units(app: &common::TestApp, prod_key: &str, batch_key: &str, units: i64) {
    match &app.db_handle {
        Db::Mongo(_) => {
            for (table, key, field) in [
                ("products", prod_key, "stock_quantity"),
                ("stock_batches", batch_key, "remaining_quantity"),
            ] {
                app.mongo()
                    .collection::<Document>(table)
                    .update_one(doc! { "key": key }, doc! { "$set": { field: units } })
                    .await
                    .expect("the row is updated");
            }
        }
        Db::Sqlite(pool) => {
            for (sql, key) in [
                (
                    "UPDATE products SET stock_quantity = ? WHERE key = ?",
                    prod_key,
                ),
                (
                    "UPDATE stock_batches SET remaining_quantity = ? WHERE key = ?",
                    batch_key,
                ),
            ] {
                sqlx::query(sql)
                    .bind(units)
                    .bind(key)
                    .execute(pool)
                    .await
                    .expect("the row is updated");
            }
        }
    }
}

/// A serialized item's units only come in and go out with their serial numbers.
async fn serials_move_with_units_scenario(app: &common::TestApp) {
    // Starting stock has nowhere to name serial numbers.
    let (status, body) = create_item(
        app,
        json!({ "isSerialized": true, "openingStock": {
            "quantity": 5, "unitCostCents": 30000, "sellingPriceCents": 50000 } }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (prod_id, prod_key, price) = seed_serialized_product(app, 12).await;
    let supplier_key = seed_supplier(app).await;
    let serials = unique_serials("ADJ", 5);
    let (status, body) = record_purchase(
        app,
        &supplier_key,
        &prod_key,
        2,
        30000,
        Some(serials[..2].to_vec()),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let batch = only_batch(app, &prod_key).await;
    let out = |units: i64, named: &[String]| json!({ "delta": -units, "batchKey": batch, "reason": "Damaged", "serialNumbers": named });

    // Out: the unit must be named, and is then written off.
    let (status, body) = adjust(app, &prod_id, out(1, &[])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 2);
    let (status, body) = adjust(app, &prod_id, out(1, &serials[..2])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = adjust(app, &prod_id, out(1, &serials[..1])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["stockQuantity"], 1);
    assert_eq!(
        unit(app, &prod_key, &serials[0]).await["status"],
        "written_off"
    );
    assert_eq!(
        unit(app, &prod_key, &serials[1]).await["status"],
        "in_stock"
    );

    // In: one number per unit, none tracked already.
    let into = |units: i64, named: &[String]| {
        json!({ "delta": units, "reason": "Found", "unitCostCents": 30000,
                "sellingPriceCents": 50000, "serialNumbers": named })
    };
    let (status, body) = adjust(app, &prod_id, into(2, &serials[2..3])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = adjust(app, &prod_id, into(1, &serials[1..2])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "SERIAL_ALREADY_EXISTS");
    let twice = [serials[2].clone(), serials[2].clone()];
    let (status, body) = adjust(app, &prod_id, into(2, &twice)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 1);
    let (status, body) = adjust(app, &prod_id, into(2, &serials[2..4])).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["stockQuantity"], 3);
    assert_eq!(
        list_serials(app, &prod_key, Some("in_stock")).await.len(),
        3
    );

    // A unit of another delivery, or one already gone, is not in this one.
    let (status, body) = adjust(app, &prod_id, out(1, &serials[2..3])).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = adjust(app, &prod_id, out(1, &serials[..1])).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 3);

    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let (status, body) =
        complete_serialized_sale(app, &token, &prod_key, vec![serials[2].clone()], price).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A return with no bill cannot say which unit came back.
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "noReceipt": true, "overrideReason": "No bill",
            "returnedItems": [{ "productKey": prod_key, "quantity": 1, "reason": "other",
                                "condition": "pending_inspection", "sellingPriceCents": 50000 }],
            "paymentMethod": "cash",
        })),
        &admin_token(&app.config),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[tokio::test]
async fn serials_move_with_their_units_on_mongo() {
    serials_move_with_units_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn serials_move_with_their_units_on_sqlite() {
    serials_move_with_units_scenario(&common::spawn_app_sqlite().await).await;
}

/// Stock that already disagrees with its serial numbers can still be put right by hand.
async fn damaged_stock_scenario(app: &common::TestApp) {
    let supplier_key = seed_supplier(app).await;
    let received = |units: i64| {
        let supplier_key = supplier_key.clone();
        async move {
            let (prod_id, prod_key, _) = seed_serialized_product(app, 12).await;
            let serials = unique_serials("DMG", units);
            let (status, body) = record_purchase(
                app,
                &supplier_key,
                &prod_key,
                units,
                30000,
                Some(serials.clone()),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            let batch = only_batch(app, &prod_key).await;
            (prod_id, prod_key, batch, serials)
        }
    };

    // Three units, one serial number: the two others leave unnamed, the last one does not.
    let (prod_id, prod_key, batch, _) = received(1).await;
    force_units(app, &prod_key, &batch, 3).await;
    let out = json!({ "delta": -2, "batchKey": batch, "reason": "Recount" });
    let (status, body) = adjust(app, &prod_id, out).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let out = json!({ "delta": -1, "batchKey": batch, "reason": "Recount" });
    let (status, body) = adjust(app, &prod_id, out).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 1);

    // One unit, two serial numbers: it leaves when it is named.
    let (prod_id, prod_key, batch, serials) = received(2).await;
    force_units(app, &prod_key, &batch, 1).await;
    let out = json!({ "delta": -1, "batchKey": batch, "reason": "Recount" });
    let (status, body) = adjust(app, &prod_id, out).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let out = json!({ "delta": -1, "batchKey": batch, "reason": "Recount",
                      "serialNumbers": [serials[0]] });
    let (status, body) = adjust(app, &prod_id, out).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["stockQuantity"], 0);
}

#[tokio::test]
async fn stock_that_disagrees_with_its_serials_can_be_put_right_on_mongo() {
    damaged_stock_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn stock_that_disagrees_with_its_serials_can_be_put_right_on_sqlite() {
    damaged_stock_scenario(&common::spawn_app_sqlite().await).await;
}

/// Serial number tracking changes only while none is in stock, and a unit waiting for inspection
/// from before cannot enter stock without a number.
async fn tracking_change_scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let admin = admin_token(&app.config);
    let (status, body) = create_item(
        app,
        json!({ "openingStock": {
            "quantity": 1, "unitCostCents": 30000, "sellingPriceCents": 50000 } }),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let prod_id = body["data"]["id"].as_str().expect("an id").to_string();
    let prod_key = body["data"]["key"].as_str().expect("a key").to_string();
    let batch = only_batch(app, &prod_key).await;
    let track = || async {
        send_authed(
            &app.router,
            "PUT",
            &format!("/api/inventory/products/{prod_id}"),
            Some(json!({ "isSerialized": true })),
            &admin,
        )
        .await
    };
    let (status, body) = adjust(
        app,
        &prod_id,
        json!({ "delta": -1, "batchKey": batch, "reason": "x", "serialNumbers": ["SN-1"] }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "noReceipt": true, "overrideReason": "No bill",
            "returnedItems": [{ "productKey": prod_key, "quantity": 1, "reason": "other",
                                "condition": "pending_inspection", "sellingPriceCents": 50000 }],
            "paymentMethod": "cash",
        })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let note = body["data"]["key"].as_str().expect("a key").to_string();

    let (status, body) = track().await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let out = json!({ "delta": -1, "batchKey": batch, "reason": "Recount" });
    let (status, body) = adjust(app, &prod_id, out).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = track().await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let resolve = |line: Value| {
        let uri = format!("/api/billing/credit-notes/{note}/resolve");
        let admin = admin.clone();
        async move {
            send_authed(
                &app.router,
                "POST",
                &uri,
                Some(json!({ "lines": [line] })),
                &admin,
            )
            .await
        }
    };
    let (status, body) = resolve(json!({ "lineIndex": 0, "condition": "resalable" })).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(stock_of(app, &prod_id).await, 0);
    let scrap = json!({ "lineIndex": 0, "condition": "damaged",
                        "disposition": "write_off_scrap" });
    let (status, body) = resolve(scrap).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn tracking_changes_only_with_no_stock_on_mongo() {
    tracking_change_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn tracking_changes_only_with_no_stock_on_sqlite() {
    tracking_change_scenario(&common::spawn_app_sqlite().await).await;
}

/// The old `returned_resalable` status is rewritten once: back in stock, or sold again when the
/// return was voided.
#[tokio::test]
async fn old_returned_units_are_put_right_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    let Db::Sqlite(pool) = &app.db_handle else {
        panic!("this app runs on SQLite");
    };
    common::open_shift(&app.router, &app.config).await;
    let token = staff_token(&app.config);
    let mut units = Vec::new();
    for _ in 0..2 {
        let (_, prod_key, price) = seed_serialized_product(&app, 12).await;
        let (sale, serial) = sell_one_serialized_unit(&app, &token, &prod_key, price, 12).await;
        let note = return_unit(&app, &sale, &prod_key, &serial, "resalable").await;
        sqlx::query(
            "UPDATE product_serials SET status = 'returned_resalable', invoice_key = ?, \
             sold_at = '2026-11-01T05:00:00.000Z' WHERE serial_number = ?",
        )
        .bind(&sale)
        .bind(&serial)
        .execute(pool)
        .await
        .expect("the old status is written");
        units.push((prod_key, serial, sale, note));
    }
    sqlx::query("UPDATE credit_notes SET status = 'voided' WHERE key = ?")
        .bind(&units[1].3)
        .execute(pool)
        .await
        .expect("the note is voided");

    for _ in 0..2 {
        simplebash_pos_backend::modules::inventory::migration::migrate_sqlite(pool)
            .await
            .expect("the migration runs");
        let kept = unit(&app, &units[0].0, &units[0].1).await;
        assert_eq!(kept["status"], "in_stock", "{kept}");
        assert!(kept.get("invoiceKey").is_none(), "{kept}");
        assert!(kept.get("soldAt").is_none(), "{kept}");
        let sold = unit(&app, &units[1].0, &units[1].1).await;
        assert_eq!(sold["status"], "sold", "{sold}");
        assert_eq!(sold["invoiceKey"], units[1].2.as_str());
    }
}

/// The same rewrite over every shop of a MongoDB database, with the batches a person must count.
#[tokio::test]
async fn old_returned_units_are_put_right_on_mongo() {
    use simplebash_pos_backend::modules::inventory::migration::migrate_mongo;
    use simplebash_pos_backend::modules::inventory::service::stock_batch_migration::Mode;

    let app = common::spawn_app_multi_tenant().await;
    let db = app.mongo();
    let insert = |table: &'static str, rows: Vec<Document>| async move {
        db.collection::<Document>(table)
            .insert_many(rows)
            .await
            .expect("the rows are inserted");
    };
    insert(
        "credit_notes",
        vec![
            doc! { "tenant_id": "t1", "key": "cn_1", "status": "voided", "credit_note_number": "1" },
            doc! { "tenant_id": "t2", "key": "cn_2", "status": "resolved", "credit_note_number": "2" },
        ],
    )
    .await;
    insert(
        "products",
        vec![
            doc! { "tenant_id": "t1", "key": "p1", "sku": "p1", "is_serialized": true },
            doc! { "tenant_id": "t2", "key": "p2", "sku": "p2", "is_serialized": true },
        ],
    )
    .await;
    insert(
        "stock_batches",
        vec![
            doc! { "tenant_id": "t1", "key": "b1", "product_key": "p1", "remaining_quantity": 2_i64 },
            doc! { "tenant_id": "t2", "key": "b2", "product_key": "p2", "remaining_quantity": 1_i64 },
        ],
    )
    .await;
    let old = |shop: &str, key: &str, product: &str, batch: &str, note: &str| {
        doc! { "tenant_id": shop, "key": key, "serial_number": key, "product_key": product,
        "batch_key": batch, "status": "returned_resalable", "credit_note_key": note,
        "invoice_key": "inv", "version": 3 }
    };
    insert(
        "product_serials",
        vec![
            old("t1", "s1", "p1", "b1", "cn_1"),
            old("t2", "s2", "p2", "b2", "cn_2"),
        ],
    )
    .await;

    for (mode, statuses) in [
        (Mode::DryRun, ["returned_resalable", "returned_resalable"]),
        (Mode::Apply, ["sold", "in_stock"]),
    ] {
        let report = migrate_mongo(db, mode).await.expect("the run succeeds");
        assert_eq!((report.sold, report.in_stock), (1, 1));
        // The voided return leaves its batch with two units and no serial number.
        assert_eq!(report.gaps.len(), 1, "{:?}", report.gaps);
        assert_eq!(report.gaps[0].batch_key, "b1");
        assert_eq!((report.gaps[0].units, report.gaps[0].serials), (2, 0));
        for (key, status) in ["s1", "s2"].into_iter().zip(statuses) {
            let row = db
                .collection::<Document>("product_serials")
                .find_one(doc! { "key": key })
                .await
                .expect("the read succeeds")
                .expect("the serial exists");
            assert_eq!(row.get_str("status").expect("a status"), status);
            assert_eq!(row.contains_key("invoice_key"), status != "in_stock");
        }
    }
    db.drop().await.expect("the test database is dropped");
}
