// Service items (a photocopy, lamination): sold without counting stock, at one price of their
// own. Creating and editing them, selling, returning and quoting them, and every place that
// works on counted stock refusing them. On SQLite and on a throwaway Atlas DB.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const PRICE: i64 = 1_000;

fn token(app: &common::TestApp, role: Role) -> String {
    common::mint_token(&app.config, Some(role), roles::default_permissions(role))
}

async fn send(
    app: &common::TestApp,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"));
    let request = match body {
        Some(value) => builder
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(value.to_string()))
            .expect("the request is well formed"),
        None => builder
            .body(Body::empty())
            .expect("the request is well formed"),
    };
    let request = common::on_loaded_job(&app.router, request).await;
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body reads");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    (status, json)
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn sale(product_key: &str, price: i64, quantity: i64, discount: i64) -> Value {
    json!({
        "staff": { "cashierName": "Cashier Alice" },
        "items": [{
            "productKey": product_key, "sellingPriceCents": price, "quantity": quantity,
            "discountCents": discount, "sourceType": "retail"
        }],
        "payment": {
            "paymentMethod": "cash", "advances": [], "isCredit": false,
            "amountReceivedCents": price * quantity - discount
        },
        "shopProfileSnapshot": { "tradingName": "Copy Shop" }
    })
}

fn returned(invoice_key: &str, product_key: &str, condition: &str) -> Value {
    json!({
        "invoiceKey": invoice_key,
        "returnedItems": [{ "productKey": product_key, "quantity": 1, "condition": condition }],
        "paymentMethod": "cash"
    })
}

async fn scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let admin = token(app, Role::Admin);
    let staff = token(app, Role::Staff);

    let (status, category) = send(
        app,
        &admin,
        "POST",
        "/api/inventory/categories",
        Some(json!({
            "name": "Copies", "icon": "Box", "color": "blue", "subcategories": ["Counter"],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{category}");
    let category_key = text(&category["data"]["key"]);
    let subcategory_key = text(&category["data"]["subcategories"][0]["key"]);
    let body = |name: &str, extra: Value| {
        let mut body = json!({
            "name": name, "categoryKey": category_key, "subcategoryKey": subcategory_key,
            "warranty": { "coverage": { "kind": "none" } },
        });
        for (field, value) in extra.as_object().expect("the extra fields are an object") {
            body[field] = value.clone();
        }
        body
    };

    // ---- Creating: one price, and nothing that belongs to counted stock ----
    let service = json!({ "isService": true, "servicePriceCents": PRICE });
    let refused = [
        json!({ "isService": true }),
        json!({ "isService": true, "servicePriceCents": -1 }),
        json!({ "servicePriceCents": PRICE }),
        json!({ "isService": true, "servicePriceCents": PRICE, "minStockThreshold": 1 }),
        json!({ "isService": true, "servicePriceCents": PRICE, "isSerialized": true }),
        json!({ "isService": true, "servicePriceCents": PRICE,
                "openingStock": { "quantity": 1, "unitCostCents": 1, "sellingPriceCents": 2 } }),
        json!({ "isService": true, "servicePriceCents": PRICE,
                "warranty": { "coverage": { "kind": "limited", "value": 1, "unit": "months" },
                              "warrantyType": "shop" } }),
    ];
    for extra in refused {
        let (status, answer) = send(
            app,
            &admin,
            "POST",
            "/api/inventory/products",
            Some(body("Refused", extra)),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    }
    let (status, created) = send(
        app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(body("Photocopy A4", service)),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let id = text(&created["data"]["id"]);
    let key = text(&created["data"]["key"]);
    let product_uri = format!("/api/inventory/products/{id}");

    // ---- Reading: its price is its one tier; staff never see a cost ----
    let (_, read) = send(app, &admin, "GET", &product_uri, None).await;
    assert_eq!(read["data"]["isService"], true, "{read}");
    assert_eq!(read["data"]["stockQuantity"], 0);
    assert_eq!(read["data"]["priceTiers"][0]["sellingPriceCents"], PRICE);
    assert_eq!(read["data"]["priceTiers"][0]["minUnitCostCents"], 0);
    let (_, as_staff) = send(app, &staff, "GET", &product_uri, None).await;
    assert!(
        as_staff["data"]["priceTiers"][0]["minUnitCostCents"].is_null(),
        "{as_staff}"
    );
    let (_, listed) = send(
        app,
        &admin,
        "GET",
        "/api/inventory/products?sortBy=sellingPriceCents&sortOrder=asc&limit=10",
        None,
    )
    .await;
    assert_eq!(
        listed["data"]["items"][0]["lastDelivery"],
        Value::Null,
        "{listed}"
    );

    // ---- Editing: the price changes, the kind never does ----
    let (status, edited) = send(
        app,
        &admin,
        "PUT",
        &product_uri,
        Some(json!({ "servicePriceCents": 1_200, "isService": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{edited}");
    assert_eq!(edited["data"]["isService"], true);
    assert_eq!(edited["data"]["priceTiers"][0]["sellingPriceCents"], 1_200);
    let (status, answer) = send(
        app,
        &admin,
        "PUT",
        &product_uri,
        Some(json!({ "minStockThreshold": 2 })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, answer) = send(
        app,
        &admin,
        "PUT",
        &product_uri,
        Some(json!({ "servicePriceCents": PRICE })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // ---- Everything that works on counted stock refuses it ----
    let (status, answer) = send(
        app,
        &admin,
        "PATCH",
        &format!("{product_uri}/stock"),
        Some(json!({ "delta": 5, "unitCostCents": 1, "sellingPriceCents": PRICE })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (_, supplier) = send(
        app,
        &admin,
        "POST",
        "/api/suppliers",
        Some(json!({
            "name": "Paper House", "contactPerson": "Nimal", "primaryPhone": "0771234567",
            "address": "Colombo", "suppliedCategories": [category_key],
        })),
    )
    .await;
    let supplier_key = text(&supplier["data"]["key"]);
    let (status, answer) = send(
        app,
        &admin,
        "POST",
        "/api/supplier-products",
        Some(json!({ "supplierKey": supplier_key, "productKey": key })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, answer) = send(
        app,
        &admin,
        "POST",
        "/api/purchase-receipts",
        Some(json!({
            "supplierKey": supplier_key, "date": "2026-03-01T00:00:00Z", "confirmDuplicate": false,
            "lines": [{ "productKey": key, "quantity": 1, "lineTotalCents": 100,
                        "sellingPriceCents": PRICE }],
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let customer = common::register_customer(app, "Nimal Perera", "0771234567").await;
    let (status, answer) = send(
        app,
        &admin,
        "POST",
        "/api/repairs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer }, "deviceModel": "A55", "serialNumber": "S1",
            "issueDescription": "Broken",
            "items": [{ "description": "Copy", "laborCents": 0,
                        "warranty": { "coverage": { "kind": "none" } },
                        "part": { "source": "stock", "productKey": key,
                                  "sellingPriceCents": PRICE } }],
        })),
    )
    .await;
    assert!(status.is_client_error(), "{answer}");
    assert!(answer.to_string().contains("service item"), "{answer}");

    // ---- A quotation for it is never waiting for stock ----
    let quote = |price: i64| {
        json!({
            "customer": { "customerName": "Nimal Perera", "customerPhone": "0771234567" },
            "items": [{ "productKey": key, "name": "Photocopy A4", "unitPriceCents": price, "sellingPriceCents": price,
                        "quantity": 500 }],
            "preparedBy": "Kamal",
            "validUntil": (chrono::Utc::now() + chrono::Duration::days(7))
                .format("%Y-%m-%d").to_string(),
        })
    };
    let (status, quoted) = send(app, &admin, "POST", "/api/quotations", Some(quote(PRICE))).await;
    assert_eq!(status, StatusCode::OK, "{quoted}");
    assert_eq!(quoted["data"]["hasOutOfStockItems"], false);
    let (status, answer) = send(app, &admin, "POST", "/api/quotations", Some(quote(900))).await;
    assert!(status.is_client_error(), "{answer}");

    // ---- Selling: any quantity, a discount, no stock, a known cost of nothing ----
    for (price, extra) in [(900, json!({})), (PRICE, json!({ "serialNumbers": ["X"] }))] {
        let mut request = sale(&key, price, 1, 0);
        for (field, value) in extra.as_object().expect("the extra fields are an object") {
            request["items"][0][field] = value.clone();
        }
        let (status, answer) = send(app, &admin, "POST", "/api/billing/sales", Some(request)).await;
        assert!(status.is_client_error(), "{answer}");
    }
    let (status, sold) = send(
        app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(sale(&key, PRICE, 200, 500)),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    let invoice = &sold["data"]["invoice"];
    let invoice_key = text(&invoice["key"]);
    assert_eq!(invoice["totalCents"], 200 * PRICE - 500);
    assert_eq!(invoice["items"][0]["unitCostCents"], 0, "{invoice}");
    let (_, after) = send(app, &admin, "GET", &product_uri, None).await;
    assert_eq!(after["data"]["stockQuantity"], 0, "{after}");

    let (_, pulse) = send(app, &admin, "GET", "/api/reports/dashboard-pulse", None).await;
    assert!(
        pulse["data"]["fastMovers"][0]["remainingStock"].is_null(),
        "{pulse}"
    );
    let (_, valuation) = send(app, &admin, "GET", "/api/reports/inventory-valuation", None).await;
    assert_eq!(valuation["data"]["totalProductsCount"], 0, "{valuation}");
    assert_eq!(
        valuation["data"]["outOfStockProductsCount"], 0,
        "{valuation}"
    );

    // ---- Returning: the money only ----
    let (status, answer) = send(
        app,
        &admin,
        "POST",
        "/api/billing/credit-notes",
        Some(returned(&invoice_key, &key, "pending_inspection")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let (status, note) = send(
        app,
        &admin,
        "POST",
        "/api/billing/credit-notes",
        Some(returned(&invoice_key, &key, "resalable")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{note}");
    let no_receipt = |price: i64, condition: &str| {
        json!({
            "noReceipt": true, "overrideReason": "Bill lost", "paymentMethod": "cash",
            "returnedItems": [{ "productKey": key, "sellingPriceCents": price, "quantity": 1,
                                "condition": condition }],
        })
    };
    for request in [
        no_receipt(900, "resalable"),
        no_receipt(PRICE, "pending_inspection"),
    ] {
        let (status, answer) = send(
            app,
            &admin,
            "POST",
            "/api/billing/credit-notes",
            Some(request),
        )
        .await;
        assert!(status.is_client_error(), "{answer}");
    }
    let (status, note) = send(
        app,
        &admin,
        "POST",
        "/api/billing/credit-notes",
        Some(no_receipt(PRICE, "resalable")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{note}");

    // ---- Voiding a sale of it ----
    let (_, second) = send(
        app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(sale(&key, PRICE, 1, 0)),
    )
    .await;
    let second_key = text(&second["data"]["invoice"]["key"]);
    let (status, voided) = send(
        app,
        &admin,
        "POST",
        &format!("/api/billing/invoices/{second_key}/void"),
        Some(json!({ "reason": "Wrong count" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{voided}");
    let (_, after) = send(app, &admin, "GET", &product_uri, None).await;
    assert_eq!(after["data"]["stockQuantity"], 0, "{after}");
}

#[tokio::test]
async fn a_service_item_sells_without_stock_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn a_service_item_sells_without_stock_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}

#[tokio::test]
async fn an_old_sqlite_database_gains_the_service_item_columns() {
    use simplebash_pos_backend::clients::sqlite;
    use simplebash_pos_backend::core::logging::SqlLogging;
    use sqlx::Executor;

    let path = std::env::temp_dir().join(format!("pos_svc_mig_{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite://{}?mode=rwc", path.display());
    let pool = sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the database opens");
    for statement in [
        "ALTER TABLE products DROP COLUMN is_service",
        "ALTER TABLE products DROP COLUMN service_price_cents",
        "INSERT INTO products (key, id, sku, name, category_key, subcategory_key, warranty, \
         created_at, updated_at) VALUES ('prd_old', '65f1a1a1a1a1a1a1a1a1a1c1', 'OLD-1', 'Old', \
         'cat', 'sub', '{}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    ] {
        pool.execute(statement)
            .await
            .expect("the old table is set up");
    }
    pool.close().await;

    let pool = sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the old database opens again");
    let row: (i64, Option<i64>) =
        sqlx::query_as("SELECT is_service, service_price_cents FROM products")
            .fetch_one(&pool)
            .await
            .expect("the columns were added");
    assert_eq!(row, (0, None));
    pool.close().await;
    std::fs::remove_file(&path).expect("the scratch database is removed");
}
