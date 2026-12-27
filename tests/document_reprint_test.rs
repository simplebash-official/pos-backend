//! A reprint shows the bill as it stands now, a print nothing changed on is served from the stored
//! file, and "original" still serves the first file the customer received, whichever way it was
//! stored. Runs on SQLite.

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
    common::open_shift(&app.router, &app.config).await;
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
    assert_eq!(without_digest(&document_type), "a4-invoice--r3");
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
    assert_eq!(types.len(), 2, "{types:?}");
    assert_eq!(types[0], "a4-invoice");
    assert_eq!(without_digest(&types[1]), "a4-invoice--r3");

    let (status, original) = call(&app, &print("original"), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(original, b"printed before");

    std::fs::remove_dir_all(old_file.parent().expect("the file is in a folder")).ok();
}

/// `document_type` without the digest of the printed data, which differs from sale to sale.
fn without_digest(document_type: &str) -> String {
    let (design, rest) = document_type
        .split_once("--data-")
        .expect("an invoice print names its data");
    let (digest, revision) = rest.split_at(16);
    assert!(digest.bytes().all(|b| b.is_ascii_hexdigit()), "{digest}");
    format!("{design}{revision}")
}

async fn sell_on_credit(app: &common::TestApp) -> String {
    let customer_key = common::register_customer(app, "Nimal Perera", "0771234567").await;
    let sale = ok(
        app,
        "/api/billing/sales",
        json!({
            "staff": { "cashierName": "Alice" },
            "customer": { "customerKey": customer_key },
            "items": [{
                "name": "Screen", "unitPriceCents": 5_000, "quantity": 2,
                "discountCents": 0, "sourceType": "retail",
            }],
            "payment": {
                "paymentMethod": "cash", "advances": [], "isCredit": true,
                "dueDate": "2099-01-01", "amountReceivedCents": 0,
            },
            "shopProfileSnapshot": { "tradingName": "TechFix" },
        }),
    )
    .await;
    sale["invoice"]["key"]
        .as_str()
        .expect("the sale has a key")
        .to_string()
}

async fn ok(app: &common::TestApp, uri: &str, body: Value) -> Value {
    let (status, bytes) = call(app, uri, Some(body)).await;
    let reply: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    assert_eq!(status, StatusCode::OK, "{uri}: {reply}");
    reply["data"].clone()
}

/// The PDF as text: the stand-in document-server writes the data it was given into it.
async fn print(app: &common::TestApp, invoice: &str, document: &str) -> String {
    let uri = format!("/api/billing/invoices/{invoice}/documents/{document}");
    let (status, bytes) = call(app, &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    String::from_utf8_lossy(&bytes).into_owned()
}

#[tokio::test]
async fn a_reprint_shows_the_bill_as_it_stands_now() {
    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let invoice = sell_on_credit(&app).await;
    for document in [
        "a4-invoice?design=current",
        "thermal-receipt?design=current&paperWidthMm=80",
    ] {
        let before = stored(&app).await.len();
        print(&app, &invoice, document).await;
        print(&app, &invoice, document).await;
        assert_eq!(
            stored(&app).await.len(),
            before + 1,
            "nothing changed, so the stored file is served"
        );
    }
    let first = print(&app, &invoice, "a4-invoice?design=current").await;
    assert!(first.contains(r#""balanceDueCents":10000"#), "{first}");

    ok(
        &app,
        &format!("/api/billing/invoices/{invoice}/payments"),
        json!({ "amountCents": 4_000, "paymentMethod": "cash" }),
    )
    .await;
    for document in [
        "a4-invoice?design=current",
        "thermal-receipt?design=current&paperWidthMm=80",
    ] {
        let paid = print(&app, &invoice, document).await;
        assert!(paid.contains(r#""balanceDueCents":6000"#), "{paid}");
    }

    ok(
        &app,
        "/api/billing/credit-notes",
        json!({
            "invoiceKey": invoice, "paymentMethod": "cash",
            "returnedItems": [{ "name": "Screen", "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
        }),
    )
    .await;
    // The return hands the 4,000 paid back as cash, so the screen that was kept is still owed.
    let returned = print(&app, &invoice, "a4-invoice?design=current").await;
    assert!(returned.contains(r#""returnedQuantity":1"#), "{returned}");
    assert!(returned.contains(r#""balanceDueCents":5000"#), "{returned}");

    let original = print(&app, &invoice, "a4-invoice?design=original").await;
    assert_eq!(original, first, "the original is the first file");
}

#[tokio::test]
async fn a_voided_bill_reprints_as_voided() {
    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let invoice = sell_on_credit(&app).await;
    let first = print(&app, &invoice, "a4-invoice?design=current").await;
    ok(
        &app,
        &format!("/api/billing/invoices/{invoice}/void"),
        json!({ "reason": "Entered twice" }),
    )
    .await;
    let voided = print(&app, &invoice, "a4-invoice?design=current").await;
    assert_ne!(voided, first);
    assert!(voided.contains(r#""status":"voided""#), "{voided}");
}

/// Sells two screens over the counter for 10,000 cents, paid in full the given way.
async fn sell_paid(app: &common::TestApp, payment: Value) -> String {
    let sale = ok(
        app,
        "/api/billing/sales",
        json!({
            "staff": { "cashierName": "Alice" },
            "items": [{
                "name": "Screen", "unitPriceCents": 5_000, "quantity": 2,
                "discountCents": 0, "sourceType": "retail",
            }],
            "payment": payment,
            "shopProfileSnapshot": { "tradingName": "TechFix" },
        }),
    )
    .await;
    sale["invoice"]["key"]
        .as_str()
        .expect("the sale has a key")
        .to_string()
}

/// `(kind, amountCents)` of every row "Payments received" was drawn from.
async fn printed_payments(
    app: &common::TestApp,
    invoice: &str,
    document: &str,
) -> Vec<(String, i64)> {
    let text = print(app, invoice, document).await;
    let (_, rest) = text
        .split_once(r#""payments":"#)
        .expect("the print names its payments");
    let rows: Vec<Value> = serde_json::Deserializer::from_str(rest)
        .into_iter()
        .next()
        .expect("the list has a value")
        .expect("the list is JSON");
    rows.iter()
        .map(|row| {
            let kind = row["kind"].as_str().expect("a row has a kind");
            let cents = row["amountCents"].as_i64().expect("a row has an amount");
            (kind.to_string(), cents)
        })
        .collect()
}

#[tokio::test]
async fn payments_are_listed_only_when_the_totals_do_not_say_it_all() {
    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let cash = sell_paid(
        &app,
        json!({ "paymentMethod": "cash", "advances": [], "isCredit": false,
                "amountReceivedCents": 12_000 }),
    )
    .await;
    let card = sell_paid(
        &app,
        json!({ "paymentMethod": "card", "advances": [], "isCredit": false,
                "cardLast4": "1234" }),
    )
    .await;
    let credit = sell_on_credit(&app).await;
    ok(
        &app,
        &format!("/api/billing/invoices/{credit}/payments"),
        json!({ "amountCents": 10_000, "paymentMethod": "cash" }),
    )
    .await;
    let payment = |cents| ("payment".to_string(), cents);
    let documents = [
        "a4-invoice?design=current",
        "thermal-receipt?design=current&paperWidthMm=80",
    ];
    for document in documents {
        assert_eq!(printed_payments(&app, &cash, document).await, []);
        assert_eq!(printed_payments(&app, &card, document).await, []);
        assert_eq!(
            printed_payments(&app, &credit, document).await,
            [payment(10_000)],
            "a credit bill says when it was paid"
        );
    }

    ok(
        &app,
        "/api/billing/credit-notes",
        json!({
            "invoiceKey": cash, "paymentMethod": "cash",
            "returnedItems": [{ "name": "Screen", "quantity": 1,
                                "condition": "resalable", "reason": "defective" }],
        }),
    )
    .await;
    for document in documents {
        assert_eq!(
            printed_payments(&app, &cash, document).await,
            [payment(10_000), ("refund".to_string(), 5_000)]
        );
    }
}
