//! One trading day with every case of the cost rule, checked against hand-computed figures on
//! every report that shows profit.

use crate::common;
use crate::shop::{Shop, int, text};

use chrono::{Duration, Utc};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::utils::{shop_day, shop_midnight};

const SALES: i64 = 5_000;
const REFUNDS: i64 = 900;
const COST: i64 = 1_921;
const GROSS: i64 = SALES - REFUNDS - COST;
/// A job handed back with no bill, as older versions allowed: nobody rang it up.
const UNBILLED_JOB_COST: i64 = 120;
/// Product bill lines less returns plus exchanges, and their cost.
const PRODUCT_REVENUE: i64 = 1_800;
const PRODUCT_COST: i64 = 901;

fn no_cover() -> Value {
    json!({ "coverage": { "kind": "none" } })
}

async fn repair(shop: &Shop<'_>, customer: &str, price: i64, cost: i64) -> Value {
    shop.ok(
        "POST",
        "/api/repairs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer },
            "deviceModel": "Phone", "issueDescription": "Broken", "status": "ready",
            "items": [{ "description": "Fix", "laborCents": price, "laborCostCents": cost,
                        "warranty": no_cover() }],
        })),
    )
    .await
}

async fn print_job(shop: &Shop<'_>, customer: &str, status: &str, price: i64, cost: i64) -> Value {
    shop.ok(
        "POST",
        "/api/print-jobs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer }, "jobType": "mug", "quantity": 1,
            "status": status,
            "items": [{
                "description": "Mug", "quantity": 1, "warranty": no_cover(),
                "source": { "type": "service", "unitPriceCents": price, "unitCostCents": cost },
            }],
        })),
    )
    .await
}

fn job_line(source: &str, job: &Value, price: i64, handover: &str) -> Value {
    json!([{
        "sourceType": source, "sourceTicketKey": job["key"], "handover": handover,
        "name": "Job", "unitPriceCents": price, "quantity": 1, "discountCents": 0,
    }])
}

async fn credit_note(shop: &Shop<'_>, body: Value) -> String {
    let note = shop
        .ok("POST", "/api/billing/credit-notes", Some(body))
        .await;
    text(&note["key"])
}

fn returned(shop: &Shop<'_>, condition: &str) -> Value {
    json!({
        "productKey": shop.product_key, "sellingPriceCents": 300, "quantity": 1,
        "condition": condition, "reason": "defective",
    })
}

async fn void(shop: &Shop<'_>, kind: &str, key: &str) {
    shop.ok(
        "POST",
        &format!("/api/billing/{kind}/{key}/void"),
        Some(json!({ "reason": "Entered by mistake" })),
    )
    .await;
}

/// Hands a print job back with no bill, as only an older version could: written straight to the
/// database.
async fn hand_back_unbilled(app: &common::TestApp, job_key: &str) {
    match &app.db_handle {
        Db::Sqlite(pool) => {
            sqlx::query(
                "UPDATE print_jobs SET status = 'delivered', delivered_at = ? WHERE key = ?",
            )
            .bind(Utc::now().to_rfc3339())
            .bind(job_key)
            .execute(pool)
            .await
            .expect("the job is handed back");
        }
        Db::Mongo(_) => {
            app.mongo()
                .collection::<Document>("print_jobs")
                .update_one(
                    doc! { "key": job_key },
                    doc! { "$set": { "status": "delivered", "delivered_at": BsonDateTime::now() } },
                )
                .await
                .expect("the job is handed back");
        }
    }
}

/// Moves a bill to 01:30 shop time today, which is yesterday in UTC.
async fn ring_up_after_midnight(app: &common::TestApp, invoice_key: &str) {
    let at = shop_midnight(shop_day(Utc::now())) + Duration::minutes(90);
    match &app.db_handle {
        Db::Sqlite(pool) => {
            sqlx::query("UPDATE invoices SET created_at = ? WHERE key = ?")
                .bind(at.to_rfc3339())
                .bind(invoice_key)
                .execute(pool)
                .await
                .expect("the bill moves");
        }
        Db::Mongo(_) => {
            app.mongo()
                .collection::<Document>("invoices")
                .update_one(
                    doc! { "key": invoice_key },
                    doc! { "$set": { "created_at": BsonDateTime::from_chrono(at) } },
                )
                .await
                .expect("the bill moves");
        }
    }
}

async fn trade(app: &common::TestApp, shop: &Shop<'_>) {
    let customer = common::register_customer(app, "Kamal Perera", "0771234567").await;
    // Two units at 100 and one at 101: a line of three costs 301, not three times the average.
    shop.purchase(2, 100, 300).await;
    shop.purchase(1, 101, 300).await;
    shop.sell(json!([shop.product_line(300, 3)])).await;
    shop.purchase(12, 150, 300).await;

    // Billed and handed over; billed and still waiting; billed and then deleted.
    let handed = repair(shop, &customer, 1_000, 400).await;
    shop.sell_to(&customer, job_line("repair", &handed, 1_000, "now"))
        .await;
    let waiting = print_job(shop, &customer, "ready", 500, 200).await;
    shop.sell_to(&customer, job_line("print", &waiting, 500, "later"))
        .await;
    let removed = repair(shop, &customer, 800, 300).await;
    shop.sell_to(&customer, job_line("repair", &removed, 800, "now"))
        .await;
    shop.ok(
        "DELETE",
        &format!("/api/repairs/{}", text(&removed["key"])),
        None,
    )
    .await;
    // Handed over with no bill, before every job had to have one.
    let unbilled = print_job(shop, &customer, "ready", 1_000, 120).await;
    hand_back_unbilled(app, &text(&unbilled["key"])).await;
    // Its bill is voided: the job is ready again, so nothing counts its cost until it is billed.
    let voided_job = print_job(shop, &customer, "ready", 700, 90).await;
    let bill = shop
        .sell_to(&customer, job_line("print", &voided_job, 700, "now"))
        .await;
    void(shop, "invoices", &text(&bill["key"])).await;

    // Four units; then one back to the shelf, one damaged, one held and later found sellable.
    let sale = shop.sell(json!([shop.product_line(300, 4)])).await;
    let mut damaged = returned(shop, "damaged");
    damaged["disposition"] = json!("write_off_scrap");
    let held = credit_note(
        shop,
        json!({
            "invoiceKey": sale["key"], "paymentMethod": "cash",
            "returnedItems": [
                returned(shop, "resalable"), damaged, returned(shop, "pending_inspection")
            ],
        }),
    )
    .await;
    shop.ok(
        "POST",
        &format!("/api/billing/credit-notes/{held}/resolve"),
        Some(json!({ "lines": [{ "lineIndex": 2, "condition": "resalable" }] })),
    )
    .await;
    // The fourth is exchanged for two.
    credit_note(
        shop,
        json!({
            "invoiceKey": sale["key"], "paymentMethod": "cash",
            "returnedItems": [returned(shop, "resalable")],
            "exchangeItems": [shop.product_line(300, 2)],
        }),
    )
    .await;
    // A return without a receipt.
    credit_note(
        shop,
        json!({
            "noReceipt": true, "overrideReason": "Known customer", "paymentMethod": "cash",
            "returnedItems": [returned(shop, "resalable")],
        }),
    )
    .await;

    // A voided bill counts nowhere.
    let mistake = shop.sell(json!([shop.product_line(300, 1)])).await;
    void(shop, "invoices", &text(&mistake["key"])).await;
    // A voided return counts nowhere; its sale still does.
    let kept = shop.sell(json!([shop.product_line(300, 1)])).await;
    let undone = credit_note(
        shop,
        json!({
            "invoiceKey": kept["key"], "paymentMethod": "cash",
            "returnedItems": [returned(shop, "resalable")],
        }),
    )
    .await;
    void(shop, "credit-notes", &undone).await;

    let late = shop.sell(json!([shop.product_line(300, 1)])).await;
    ring_up_after_midnight(app, &text(&late["key"])).await;
}

fn sum(rows: &Value, field: &str) -> i64 {
    rows.as_array()
        .expect("a list")
        .iter()
        .map(|row| int(&row[field]))
        .sum()
}

async fn every_report_agrees(app: &common::TestApp) {
    let shop = Shop::new(app).await;
    trade(app, &shop).await;
    let today = shop_day(Utc::now());

    let day = today.format("%Y-%m-%d");
    let report = shop
        .ok(
            "GET",
            &format!("/api/finance-reports/profit-loss?from={day}&to={day}"),
            None,
        )
        .await;
    assert_eq!(report["salesCents"], SALES, "{report}");
    assert_eq!(report["refundsCents"], REFUNDS, "{report}");
    assert_eq!(report["costOfGoodsCents"], COST, "{report}");
    assert_eq!(report["grossProfitCents"], GROSS, "{report}");
    let before = (today - Duration::days(1)).format("%Y-%m-%d");
    let earlier = shop
        .ok(
            "GET",
            &format!("/api/finance-reports/profit-loss?from={before}&to={before}"),
            None,
        )
        .await;
    assert_eq!(earlier["grossProfitCents"], 0, "{earlier}");

    let summary = shop
        .ok("GET", "/api/reports/analytics/summary?preset=today", None)
        .await;
    let kpis = &summary["current"];
    assert_eq!(kpis["grossProfitCents"], GROSS, "{kpis}");
    assert_eq!(kpis["retailCogsCents"], PRODUCT_COST, "{kpis}");
    assert_eq!(
        kpis["serviceMaterialCostCents"],
        COST - PRODUCT_COST,
        "{kpis}"
    );
    assert_eq!(kpis["netProfitCents"], GROSS, "no commission: {kpis}");
    assert_eq!(kpis["cogsCoverageBps"], 10_000, "{kpis}");

    let series = shop
        .ok(
            "GET",
            "/api/reports/analytics/timeseries?preset=today",
            None,
        )
        .await;
    assert_eq!(series["totals"]["revenueCents"], SALES, "{series}");
    assert_eq!(series["totals"]["refundsCents"], REFUNDS, "{series}");
    assert_eq!(series["totals"]["grossProfitCents"], GROSS, "{series}");

    let dashboard = shop
        .ok("GET", "/api/reports/dashboard?preset=today", None)
        .await;
    assert_eq!(dashboard["estimatedCogsCents"], COST, "{dashboard}");
    assert_eq!(dashboard["estimatedGrossProfitCents"], GROSS, "{dashboard}");

    let month = today.format("%Y-%m");
    let monthly = shop
        .ok(
            "GET",
            &format!("/api/reports/monthly-profit?month={month}"),
            None,
        )
        .await;
    assert_eq!(monthly["grossProfitCents"], GROSS, "{monthly}");
    assert_eq!(
        sum(&monthly["dailyBreakdown"], "grossProfitCents"),
        GROSS,
        "{monthly}"
    );

    let customers = shop
        .ok(
            "GET",
            "/api/reports/analytics/top-customers?preset=today",
            None,
        )
        .await;
    assert_eq!(
        sum(&customers["customers"], "grossProfitCents"),
        GROSS,
        "{customers}"
    );
    let cashiers = shop
        .ok(
            "GET",
            "/api/reports/analytics/cashier-performance?preset=today",
            None,
        )
        .await;
    assert_eq!(
        sum(&cashiers["cashiers"], "grossProfitCents"),
        GROSS + UNBILLED_JOB_COST,
        "{cashiers}"
    );
    let categories = shop
        .ok(
            "GET",
            "/api/reports/analytics/sales-by-category?preset=today",
            None,
        )
        .await;
    assert_eq!(
        categories["totalRevenueCents"], PRODUCT_REVENUE,
        "{categories}"
    );
    assert_eq!(
        categories["totalGrossProfitCents"],
        PRODUCT_REVENUE - PRODUCT_COST,
        "{categories}"
    );
}

#[tokio::test]
async fn every_report_agrees_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    every_report_agrees(&app).await;
}

#[tokio::test]
async fn every_report_agrees_on_mongo() {
    let app = common::spawn_app_isolated().await;
    every_report_agrees(&app).await;
    app.mongo().drop().await.ok();
}
