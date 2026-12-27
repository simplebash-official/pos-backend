//! A small shop driven through the API: one product bought in batches, sales, returns and jobs.

use crate::common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

pub fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

pub fn int(value: &Value) -> i64 {
    value.as_i64().expect("the value is an integer")
}

pub struct Shop<'app> {
    app: &'app common::TestApp,
    admin: String,
    supplier_key: String,
    pub product_id: String,
    pub product_key: String,
}

impl<'app> Shop<'app> {
    pub async fn new(app: &'app common::TestApp) -> Shop<'app> {
        common::open_shift(&app.router, &app.config).await;
        let admin = common::mint_token(
            &app.config,
            Some(Role::Admin),
            roles::default_permissions(Role::Admin),
        );
        let mut shop = Shop {
            app,
            admin,
            supplier_key: String::new(),
            product_id: String::new(),
            product_key: String::new(),
        };
        let tag = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let category = shop
            .ok(
                "POST",
                "/api/inventory/categories",
                Some(json!({ "name": format!("Profit {tag}"), "icon": "box", "color": "blue" })),
            )
            .await;
        let category_key = text(&category["key"]);
        let subcategory = shop
            .ok(
                "POST",
                &format!("/api/inventory/categories/{category_key}/subcategories"),
                Some(json!({ "name": "Items" })),
            )
            .await;
        let supplier = shop
            .ok(
                "POST",
                "/api/suppliers",
                Some(json!({
                    "name": format!("Supplier {tag}"),
                    "contactPerson": "Nimal",
                    "primaryPhone": "0771234567",
                    "address": "Colombo",
                    "suppliedCategories": [category_key],
                })),
            )
            .await;
        shop.supplier_key = text(&supplier["key"]);
        let product = shop
            .ok(
                "POST",
                "/api/inventory/products",
                Some(json!({
                    "name": format!("Item {tag}"),
                    "categoryKey": category_key,
                    "subcategoryKey": subcategory["subcategories"][0]["key"],
                    "warranty": { "coverage": { "kind": "none" } },
                })),
            )
            .await;
        shop.product_id = text(&product["id"]);
        shop.product_key = text(&product["key"]);
        shop
    }

    pub async fn send(&self, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(AUTHORIZATION, format!("Bearer {}", self.admin))
            .header(CONTENT_TYPE, "application/json")
            .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
            .expect("the request is well formed");
        let request = crate::common::on_loaded_job(&self.app.router, request).await;
        let response = self
            .app
            .router
            .clone()
            .oneshot(request)
            .await
            .expect("the router answers");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("the body reads");
        let json = serde_json::from_slice(&bytes).expect("the body is JSON");
        (status, json)
    }

    /// Sends a request that must succeed and returns its `data`.
    pub async fn ok(&self, method: &str, uri: &str, body: Option<Value>) -> Value {
        let (status, answer) = self.send(method, uri, body).await;
        assert!(status.is_success(), "{method} {uri}: {status} {answer}");
        answer["data"].clone()
    }

    /// Takes delivery of `quantity` units at `cost` each, to sell at `price`.
    pub async fn purchase(&self, quantity: i64, cost: i64, price: i64) {
        self.ok(
            "POST",
            "/api/purchase-receipts",
            Some(json!({
                "supplierKey": self.supplier_key,
                "date": "2026-01-02T00:00:00Z",
                "lines": [{
                    "productKey": self.product_key,
                    "quantity": quantity,
                    "lineTotalCents": quantity * cost,
                    "sellingPriceCents": price,
                }],
            })),
        )
        .await;
    }

    /// A line selling `quantity` of the product at `price`.
    pub fn product_line(&self, price: i64, quantity: i64) -> Value {
        json!({
            "productKey": self.product_key,
            "sellingPriceCents": price,
            "quantity": quantity,
            "discountCents": 0,
            "sourceType": "retail",
        })
    }

    /// Rings up a cash sale to a walk-in and returns the invoice.
    pub async fn sell(&self, items: Value) -> Value {
        self.ring_up(json!({
            "staff": { "cashierName": "Nimal" },
            "items": items,
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "Profit Shop" },
        }))
        .await
    }

    /// The same for a registered customer, as billing their job needs.
    pub async fn sell_to(&self, customer_key: &str, items: Value) -> Value {
        self.ring_up(json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": customer_key },
            "items": items,
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "Profit Shop" },
        }))
        .await
    }

    async fn ring_up(&self, sale: Value) -> Value {
        let sale = self.ok("POST", "/api/billing/sales", Some(sale)).await;
        sale["invoice"].clone()
    }

    pub async fn stock(&self) -> i64 {
        let product = self
            .ok(
                "GET",
                &format!("/api/inventory/products/{}", self.product_id),
                None,
            )
            .await;
        int(&product["stockQuantity"])
    }
}
