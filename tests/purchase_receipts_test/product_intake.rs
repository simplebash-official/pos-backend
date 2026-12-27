//! A new item saved together with the supplier deliveries it came in.

use crate::common;
use crate::helpers::send;
use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;

/// Supplier rows are Admin-only, and anything the receipt would refuse is refused before the item
/// is saved.
async fn product_intake_scenario(app: &common::TestApp) {
    let router = &app.router;
    let token =
        |role| common::mint_token(&app.config, Some(role), roles::default_permissions(role));
    let (admin, manager) = (token(Role::Admin), token(Role::Manager));
    let tag = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    let (_, category) = send(
        router,
        "POST",
        "/api/inventory/categories",
        Some(
            json!({ "name": format!("Intake {tag}"), "icon": "box", "color": "blue",
                     "subcategories": ["Items"] }),
        ),
        &admin,
    )
    .await;
    let category = &category["data"];
    let (_, supplier) = send(
        router,
        "POST",
        "/api/suppliers",
        Some(
            json!({ "name": format!("Intake {tag}"), "contactPerson": "Nimal",
                     "primaryPhone": "0771234567", "address": "Colombo",
                     "suppliedCategories": [category["key"]] }),
        ),
        &admin,
    )
    .await;
    let supplier_key = supplier["data"]["key"].as_str().expect("a key");
    let invoice = format!("INV-{tag}");
    let item = |name: &str, row: Value| {
        let mut suppliers = json!([{ "supplierKey": supplier_key, "quantity": 10,
            "costPriceCents": 1000, "sellingPriceCents": 2000, "referenceNo": invoice }]);
        for (field, value) in row.as_object().expect("an object") {
            suppliers[0][field] = value.clone();
        }
        json!({ "name": format!("{name} {tag}"), "categoryKey": category["key"],
                "subcategoryKey": category["subcategories"][0]["key"],
                "warranty": { "coverage": { "kind": "none" } }, "minStockThreshold": 1,
                "suppliers": suppliers })
    };
    let create = |body: Value, token: &str| {
        let token = token.to_string();
        async move {
            send(
                router,
                "POST",
                "/api/inventory/products",
                Some(body),
                &token,
            )
            .await
        }
    };
    let saved = || async {
        let uri = format!("/api/inventory/products?search={tag}");
        let (status, products) = send(router, "GET", &uri, None, &admin).await;
        assert_eq!(status, StatusCode::OK, "{products}");
        let uri = format!("/api/purchase-receipts?supplierKey={supplier_key}");
        let (status, receipts) = send(router, "GET", &uri, None, &admin).await;
        assert_eq!(status, StatusCode::OK, "{receipts}");
        (
            products["data"]["items"].as_array().expect("a list").len(),
            receipts["data"]["items"].as_array().expect("a list").len(),
        )
    };

    let (status, body) = create(item("Manager", json!({})), &manager).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "ADMIN_REQUIRED");
    for refused in [
        json!({ "costPriceCents": 0 }),
        json!({ "quantity": 0 }),
        json!({ "sellingPriceCents": -1 }),
        json!({ "referenceNo": "9".repeat(61) }),
    ] {
        let (status, body) = create(item("Refused", refused.clone()), &admin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}: {body}");
        assert_eq!(saved().await, (0, 0), "{refused} leaves nothing behind");
    }
    let mut serialized = item("Phone", json!({}));
    serialized["isSerialized"] = json!(true);
    let (status, body) = create(serialized, &admin).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(saved().await, (0, 0));

    // A manager still saves an item with its starting stock.
    let mut own_stock = item("Own stock", json!({}));
    own_stock["suppliers"] = json!([]);
    own_stock["openingStock"] =
        json!({ "quantity": 5, "unitCostCents": 1000, "sellingPriceCents": 2000 });
    let (status, body) = create(own_stock, &manager).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");

    // Two new items on one supplier invoice, each saved on its own.
    for name in ["First", "Second"] {
        let (status, body) = create(item(name, json!({})), &admin).await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["data"]["stockQuantity"], 10);
    }
    assert_eq!(saved().await, (3, 2));
}

#[tokio::test]
async fn a_new_item_with_supplier_deliveries_on_mongo() {
    product_intake_scenario(&common::spawn_app().await).await;
}

#[tokio::test]
async fn a_new_item_with_supplier_deliveries_on_sqlite() {
    product_intake_scenario(&common::spawn_app_sqlite().await).await;
}
