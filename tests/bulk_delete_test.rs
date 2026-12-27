//! Deleting several records at once: every list follows one rule. What can go is deleted and says
//! which device did it; what cannot stays and is named with the reason. Each scenario runs on
//! SQLite and MongoDB.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const DEVICE: &str = "dev_counter";

struct Shop<'a> {
    app: &'a common::TestApp,
    admin: String,
}

impl<'a> Shop<'a> {
    async fn new(app: &'a common::TestApp) -> Self {
        common::open_shift(&app.router, &app.config).await;
        let permissions = roles::default_permissions(Role::Admin);
        let admin = common::mint_token(&app.config, Some(Role::Admin), permissions);
        Self { app, admin }
    }

    async fn send(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(CONTENT_TYPE, "application/json")
            .header(AUTHORIZATION, format!("Bearer {}", self.admin))
            .header("x-device-id", DEVICE)
            .header(IF_MATCH, "1")
            .body(Body::from(body.to_string()))
            .expect("the request is well formed");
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
        (
            status,
            serde_json::from_slice(&bytes).expect("the body is JSON"),
        )
    }

    async fn create(&self, uri: &str, body: Value) -> Value {
        let (status, answer) = self.send("POST", uri, body).await;
        assert!(status.is_success(), "{uri}: {status} {answer}");
        answer["data"].clone()
    }

    async fn product(&self, name: &str) -> Value {
        let category = json!({ "name": format!("{name} parts"), "icon": "Box", "color": "blue",
                               "subcategories": ["Items"] });
        let category = self.create("/api/inventory/categories", category).await;
        let product = json!({ "name": name, "minStockThreshold": 1, "categoryKey": category["key"],
            "subcategoryKey": category["subcategories"][0]["key"],
            "warranty": { "coverage": { "kind": "none" } } });
        self.create("/api/inventory/products", product).await
    }

    /// The device that last wrote `record` in `table`, and whether the record is deleted.
    async fn last_write(&self, table: &str, record: &Value) -> (Option<String>, bool) {
        let key = record["key"].as_str().expect("a record has a key");
        match &self.app.db_handle {
            Db::Sqlite(pool) => {
                let sql = format!(
                    "SELECT updated_by_device, deleted_at IS NOT NULL FROM {table} WHERE key = ?"
                );
                sqlx::query_as(&sql)
                    .bind(key)
                    .fetch_one(pool)
                    .await
                    .expect("the row is there")
            }
            Db::Mongo(_) => {
                let records = self.app.mongo().collection::<Document>(table);
                let found = records
                    .find_one(doc! { "key": key })
                    .await
                    .expect("the read works")
                    .expect("the document is there");
                let device = found.get_str("updated_by_device").ok().map(str::to_owned);
                (device, found.get_datetime("deleted_at").is_ok())
            }
        }
    }

    /// Deletes `free` together with `kept` and a made-up id: only `free` goes.
    async fn assert_rule(
        &self,
        uri: &str,
        field: &str,
        free: &Value,
        kept: Option<(&Value, &str)>,
    ) {
        let mut ids = vec![free["id"].clone(), json!("not-an-id")];
        ids.extend(kept.map(|(record, _)| record["id"].clone()));
        let (status, answer) = self.send("DELETE", uri, json!({ field: ids })).await;
        assert_eq!(status, StatusCode::OK, "{uri}: {answer}");
        assert_eq!(answer["data"]["deletedCount"], 1, "{uri}: {answer}");
        let skipped = answer["data"]["skipped"]
            .as_array()
            .expect("the skipped ones are named");
        assert_eq!(skipped.len(), ids.len() - 1, "{uri}: {answer}");
        assert_eq!(skipped[0]["id"], "not-an-id", "{uri}: {answer}");
        if let Some((record, code)) = kept {
            assert_eq!(skipped[1]["id"], record["id"], "{uri}: {answer}");
            assert_eq!(skipped[1]["code"], code, "{uri}: {answer}");
            // People read this one, so an amount in it is in rupees.
            let reason = skipped[1]["message"].as_str().expect("a reason");
            assert!(!reason.contains(" cents"), "{uri}: {reason}");
        }
        let table = uri
            .split('/')
            .nth(if field == "ids" { 2 } else { 3 })
            .expect("a table");
        let written = self.last_write(table, free).await;
        assert_eq!(written, (Some(DEVICE.to_owned()), true), "{uri}");
    }
}

async fn every_list_deletes_by_one_rule(app: &common::TestApp) {
    let shop = Shop::new(app).await;

    let product = shop.product("Cable").await;
    shop.assert_rule("/api/inventory/products", "productIds", &product, None)
        .await;

    let customer = |name: &str, phone: &str| json!({ "name": name, "primaryPhone": phone });
    let free = shop
        .create("/api/customers", customer("Nimal", "0771234567"))
        .await;
    let holding = shop
        .create("/api/customers", customer("Kamal", "0777654321"))
        .await;
    let advance = json!({ "customerKey": holding["key"], "amountCents": 5_000,
                          "paymentMethod": "cash", "note": "For a screen" });
    shop.create("/api/advances", advance).await;
    let kept = Some((&holding, "CUSTOMER_HAS_HELD_ADVANCE"));
    shop.assert_rule("/api/customers/batch", "ids", &free, kept)
        .await;

    let supplier = json!({ "name": "Colombo Parts", "contactPerson": "Ruwan",
        "primaryPhone": "0112345678", "address": "Colombo", "suppliedCategories": ["Screens"] });
    let supplier = shop.create("/api/suppliers", supplier).await;
    shop.assert_rule("/api/suppliers/batch", "ids", &supplier, None)
        .await;
    // A deleted supplier's categories are no longer offered.
    let (status, answer) = shop
        .send("GET", "/api/suppliers/categories", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["data"]["categories"], json!([]), "{answer}");

    let employee = json!({ "name": "Sunil", "role": "technician", "phone": "0771112223",
        "defaultSplitType": "percentage", "defaultSplitValue": 10.0 });
    let employee = shop.create("/api/employees", employee).await;
    shop.assert_rule("/api/employees/batch", "ids", &employee, None)
        .await;
}

async fn an_edited_product_names_the_device(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    let product = shop.product("Cable").await;
    let uri = format!(
        "/api/inventory/products/{}",
        product["id"].as_str().expect("an id")
    );
    let (status, answer) = shop
        .send("PUT", &uri, json!({ "name": "Long cable" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let written = shop.last_write("products", &product).await;
    assert_eq!(written, (Some(DEVICE.to_owned()), false));
}

#[tokio::test]
async fn every_list_deletes_by_one_rule_on_sqlite() {
    every_list_deletes_by_one_rule(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn every_list_deletes_by_one_rule_on_mongo() {
    every_list_deletes_by_one_rule(&common::spawn_app_isolated().await).await;
}

#[tokio::test]
async fn an_edited_product_names_the_device_on_sqlite() {
    an_edited_product_names_the_device(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn an_edited_product_names_the_device_on_mongo() {
    an_edited_product_names_the_device(&common::spawn_app_isolated().await).await;
}
