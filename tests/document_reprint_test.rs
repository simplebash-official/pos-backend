//! A PDF printed before the current render revision is drawn again on the next print, and
//! "original" still serves the first file the customer received. Runs on SQLite.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use sqlx::{Row, SqlitePool};
use tower::ServiceExt;

async fn call(app: &common::TestApp, uri: &str, body: Option<Value>) -> (StatusCode, Vec<u8>) {
    let token = common::mint_token(
        &app.config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    );
    let request = Request::builder()
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .expect("the request is well formed");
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
    (status, bytes.to_vec())
}

fn pool(app: &common::TestApp) -> &SqlitePool {
    match &app.db_handle {
        Db::Sqlite(pool) => pool,
        Db::Mongo(_) => panic!("this test runs on SQLite"),
    }
}

/// `(document_type, file_path)` of every stored print, oldest first.
async fn stored(app: &common::TestApp) -> Vec<(String, String)> {
    sqlx::query("SELECT document_type, file_path FROM generated_documents ORDER BY created_at")
        .fetch_all(pool(app))
        .await
        .expect("the rows read")
        .iter()
        .map(|row| (row.get("document_type"), row.get("file_path")))
        .collect()
}

#[tokio::test]
async fn an_older_print_is_drawn_again_and_stays_the_original() {
    let app = common::spawn_app_sqlite().await;
    let (status, bytes) = call(
        &app,
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Nimal" },
            "items": [{
                "name": "Widget", "unitPriceCents": 1_000, "quantity": 1,
                "discountCents": 0, "sourceType": "retail",
            }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "TechFix" },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let sale: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    let invoice = sale["data"]["invoice"]["key"]
        .as_str()
        .expect("the sale has a key")
        .to_string();
    let print = |design: &str| {
        format!("/api/billing/invoices/{invoice}/documents/a4-invoice?design={design}")
    };

    // A print, then made to look like one from before render revisions.
    let (status, _) = call(&app, &print("current"), None).await;
    assert_eq!(status, StatusCode::OK);
    let (document_type, file_path) = stored(&app).await.remove(0);
    assert_eq!(document_type, "a4-invoice--r3");
    sqlx::query("UPDATE generated_documents SET document_type = 'a4-invoice'")
        .execute(pool(&app))
        .await
        .expect("the row updates");
    let old_file = std::path::Path::new(&app.config.generated_documents_dir).join(file_path);
    std::fs::write(&old_file, b"printed before").expect("the file writes");

    // The next print is drawn afresh and kept beside the old one.
    let (status, current) = call(&app, &print("current"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(current, b"printed before");
    let types: Vec<String> = stored(&app).await.into_iter().map(|row| row.0).collect();
    assert_eq!(types, ["a4-invoice", "a4-invoice--r3"]);

    let (status, original) = call(&app, &print("original"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(original, b"printed before");

    std::fs::remove_dir_all(old_file.parent().expect("the file is in a folder")).ok();
}
