//! An itemised job on the bill, on the embedded SQLite engine: the line stays one line and its
//! total, and carries one row per service or item for the printed documents and the till.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::helpers::{SqliteTestContext, admin_token, create, send_authed, setup_sqlite_app};
use crate::lifecycle::send_authed_raw;

async fn customer(ctx: &SqliteTestContext, token: &str) -> String {
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/customers",
        Some(json!({ "name": "Nuwan", "primaryPhone": "0714455667" })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["key"]
        .as_str()
        .expect("the key is a string")
        .to_string()
}

async fn job(ctx: &SqliteTestContext, token: &str, uri: &str) -> Value {
    let (status, body) = send_authed(&ctx.router, "GET", uri, None, token).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

async fn sell(ctx: &SqliteTestContext, token: &str, sale: Value) -> Value {
    let (status, sold) =
        send_authed(&ctx.router, "POST", "/api/billing/sales", Some(sale), token).await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    sold["data"]["invoice"].clone()
}

fn sale(customer: &str, source_type: &str, ticket: &str, discount_cents: i64, due: i64) -> Value {
    json!({
        "staff": { "cashierName": "Default Admin" },
        "items": [{ "sourceTicketKey": ticket, "sourceType": source_type, "quantity": 1,
            "discountCents": discount_cents, "handover": "now" }],
        "customer": { "customerKey": customer },
        "pricingAdjustments": { "discountType": "fixed", "discountValue": 0 },
        "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false, "amountReceivedCents": due },
        "shopProfileSnapshot": { "tradingName": "TechFix" }
    })
}

/// What the rows add up to, less their own discounts: the job's price.
fn rows_net(rows: &Value) -> i64 {
    rows.as_array()
        .expect("rows are a list")
        .iter()
        .map(|row| {
            let cents = |field: &str| row[field].as_i64().expect("a row amount");
            cents("quantity") * cents("unitPriceCents") - cents("discountCents")
        })
        .sum()
}

#[tokio::test]
async fn an_itemised_repair_bills_one_line_with_a_row_per_service() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let customer = customer(&ctx, &token).await;
    let key = create(
        &ctx,
        &token,
        "/api/repairs",
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "deviceModel": "iPhone 12 Pro Max",
            "issueDescription": "Broken glass",
            "status": "ready",
            "items": [
                { "description": "Replace screen", "laborCents": 500000,
                  "part": { "source": "outside", "name": "OLED", "priceCents": 1000000,
                            "costCents": 700000 },
                  "warranty": { "coverage": { "kind": "limited", "value": 6, "unit": "months" },
                                "warrantyType": "shop" } },
                { "description": "Battery change", "laborCents": 650000,
                  "discount": { "type": "fixed", "cents": 50000 },
                  "warranty": { "coverage": { "kind": "none" } } }
            ],
        }),
    )
    .await;
    let key = key.as_str().expect("the key is a string");

    let repair = job(&ctx, &token, &format!("/api/repairs/{key}")).await;
    assert_eq!(rows_net(&repair["billItems"]), repair["priceCents"]);

    // The till takes a further 200.00 off the job.
    let invoice = sell(&ctx, &token, sale(&customer, "repair", key, 20000, 2080000)).await;
    let line = &invoice["items"][0];
    assert_eq!(invoice["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(line["name"], "iPhone 12 Pro Max");
    assert_eq!(line["unitPriceCents"], 2150000);
    assert_eq!(line["discountCents"], 70000);
    assert_eq!(line["totalCents"], 2080000);
    assert_eq!(line["jobItems"], repair["billItems"]);
    assert_eq!(line["jobItems"][0]["description"], "Replace screen");
    assert_eq!(line["jobItems"][0]["quantity"], 1);
    assert_eq!(line["jobItems"][0]["unitPriceCents"], 1500000);
    assert_eq!(line["jobItems"][0]["discountCents"], 0);
    assert_eq!(line["jobItems"][1]["description"], "Battery change");
    assert_eq!(line["jobItems"][1]["discountCents"], 50000);

    // The printed page gets the rows, and the warranty names the row it belongs under.
    let invoice_key = invoice["key"].as_str().expect("the key is a string");
    let (status, _, bytes) = send_authed_raw(
        &ctx.router,
        "GET",
        &format!("/api/billing/invoices/{invoice_key}/documents/a4-invoice?design=current"),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(bytes).expect("the mock answers with text");
    let (_, body) = text.split_once(" body=").expect("the mock echoes the body");
    let page: Value = serde_json::from_str(body).expect("the body is JSON");
    assert_eq!(page["items"][0]["jobItems"], line["jobItems"]);
    assert_eq!(
        page["items"][0]["warranties"][0]["jobItemKey"],
        line["jobItems"][0]["key"]
    );

    // A refund of the job rewrites the invoice's lines; the rows stay on it.
    let (status, noted) = send_authed(
        &ctx.router,
        "POST",
        "/api/billing/credit-notes",
        Some(json!({
            "invoiceKey": invoice_key,
            "returnedItems": [{ "sourceTicketKey": key, "name": "iPhone 12 Pro Max",
                "quantity": 1, "condition": "resalable", "reason": "defective" }],
            "paymentMethod": "cash"
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{noted}");
    let after = job(
        &ctx,
        &token,
        &format!("/api/billing/invoices/{invoice_key}"),
    )
    .await;
    assert_eq!(after["items"][0]["returnedQuantity"], 1);
    assert_eq!(after["items"][0]["jobItems"], line["jobItems"]);
}

#[tokio::test]
async fn an_itemised_print_job_is_named_by_its_work_and_keeps_quantities() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let customer = customer(&ctx, &token).await;
    let key = create(
        &ctx,
        &token,
        "/api/print-jobs",
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "jobType": "mug",
            "quantity": 50,
            "status": "ready",
            "items": [{ "description": "Mug printing", "quantity": 50,
                "source": { "type": "service", "unitPriceCents": 40000 },
                "discount": { "type": "percentage", "basisPoints": 1000 },
                "warranty": { "coverage": { "kind": "none" } } }],
        }),
    )
    .await;
    let key = key.as_str().expect("the key is a string");

    let print_job = job(&ctx, &token, &format!("/api/print-jobs/{key}")).await;
    assert_eq!(rows_net(&print_job["billItems"]), print_job["priceCents"]);

    let invoice = sell(&ctx, &token, sale(&customer, "print", key, 0, 1800000)).await;
    let line = &invoice["items"][0];
    assert_eq!(line["name"], "Mug printing");
    assert_eq!(line["totalCents"], 1800000);
    assert_eq!(line["jobItems"][0]["quantity"], 50);
    assert_eq!(line["jobItems"][0]["unitPriceCents"], 40000);
    assert_eq!(line["jobItems"][0]["discountCents"], 200000);
}

#[tokio::test]
async fn a_one_line_job_carries_no_rows() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let customer = customer(&ctx, &token).await;
    let key = create(
        &ctx,
        &token,
        "/api/repairs",
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "deviceModel": "iPhone 15",
            "issueDescription": "Broken glass",
            "status": "ready",
            "items": [{ "description": "Cleaning", "laborCents": 40000,
                "warranty": { "coverage": { "kind": "none" } } }],
            "oneLine": { "name": "Full service",
                "warranty": { "coverage": { "kind": "none" } } },
        }),
    )
    .await;
    let key = key.as_str().expect("the key is a string");

    let repair = job(&ctx, &token, &format!("/api/repairs/{key}")).await;
    assert_eq!(repair.get("billItems"), None);

    let invoice = sell(&ctx, &token, sale(&customer, "repair", key, 0, 40000)).await;
    assert_eq!(invoice["items"][0]["name"], "Full service");
    assert_eq!(invoice["items"][0].get("jobItems"), None);
}
