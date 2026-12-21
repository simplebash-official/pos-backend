mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode};

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use serde_json::{Value, json};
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
async fn credit_note_resalable_serial_transitions_to_returned_resalable_and_within_warranty() {
    let app = common::spawn_app().await;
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

    let resalable = list_serials(&app, &prod_key, Some("returned_resalable")).await;
    assert_eq!(resalable.len(), 1);
    assert_eq!(resalable[0]["serialNumber"], serial);
}

#[tokio::test]
async fn credit_note_damaged_write_off_serial_transitions_to_written_off() {
    let app = common::spawn_app().await;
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
    let resalable = list_serials(&app, &prod_key, Some("returned_resalable")).await;
    assert_eq!(resalable.len(), 1);
    assert_eq!(resalable[0]["serialNumber"], serial);
}
