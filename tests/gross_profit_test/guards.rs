//! The guards around the figures.

use crate::common;
use crate::shop::{Shop, text};

use axum::http::StatusCode;
use serde_json::json;

#[tokio::test]
async fn a_bill_with_a_return_cannot_be_voided_until_the_return_is_voided() {
    let app = common::spawn_app_sqlite().await;
    let shop = Shop::new(&app).await;
    shop.purchase(10, 100, 300).await;
    let invoice = shop.sell(json!([shop.product_line(300, 4)])).await;
    let invoice_key = text(&invoice["key"]);

    // An even exchange: one unit back, one out, no money either way.
    let credit_note = shop
        .ok(
            "POST",
            "/api/billing/credit-notes",
            Some(json!({
                "invoiceKey": invoice_key,
                "returnedItems": [{
                    "productKey": shop.product_key, "sellingPriceCents": 300, "quantity": 1,
                    "condition": "resalable", "reason": "defective",
                }],
                "exchangeItems": [shop.product_line(300, 1)],
            })),
        )
        .await;
    let stock = shop.stock().await;

    let void = format!("/api/billing/invoices/{invoice_key}/void");
    let reason = json!({ "reason": "Rung up twice" });
    let (status, body) = shop.send("POST", &void, Some(reason.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "INVOICE_HAS_RETURN_CANNOT_VOID", "{body}");
    assert_eq!(shop.stock().await, stock, "a refused void moves no stock");
    let unchanged = shop
        .ok("GET", &format!("/api/billing/invoices/{invoice_key}"), None)
        .await;
    assert_eq!(unchanged["status"], "paid", "{unchanged}");

    let note_key = text(&credit_note["key"]);
    shop.ok(
        "POST",
        &format!("/api/billing/credit-notes/{note_key}/void"),
        Some(json!({ "reason": "Exchange undone" })),
    )
    .await;
    let (status, body) = shop.send("POST", &void, Some(reason)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn the_commission_report_filter_is_a_value_not_sql() {
    let app = common::spawn_app_sqlite().await;
    let shop = Shop::new(&app).await;
    let customer = common::register_customer(&app, "Kamal Perera", "0771234567").await;
    let job = shop
        .ok(
            "POST",
            "/api/print-jobs",
            Some(json!({
                "advance": null, "customer": { "customerKey": customer },
                "jobType": "mug",
                "quantity": 1,
                "status": "ready",
                "items": [{
                    "description": "Mug", "quantity": 1,
                    "warranty": { "coverage": { "kind": "none" } },
                    "source": { "type": "service", "unitPriceCents": 1_000, "unitCostCents": 400 },
                }],
            })),
        )
        .await;
    shop.sell_to(
        &customer,
        json!([{
            "sourceType": "print", "sourceTicketKey": job["key"], "handover": "now",
            "name": "Mug", "unitPriceCents": 1_000, "quantity": 1, "discountCents": 0,
        }]),
    )
    .await;

    let all = shop
        .ok(
            "GET",
            "/api/reports/employee-commissions?preset=today",
            None,
        )
        .await;
    assert_eq!(all["employees"].as_array().map(Vec::len), Some(1), "{all}");

    // Pasted into SQL this would match every job.
    let injected = shop
        .ok(
            "GET",
            "/api/reports/employee-commissions?preset=today&employeeKey=x%27%20OR%20%271%27%3D%271",
            None,
        )
        .await;
    assert_eq!(injected["employees"], json!([]), "{injected}");
}
