//! `GET /reports/dashboard-day` over HTTP: sales are summed per shop-local day without voided
//! bills, the week comparison and suggestion come from past days, and the goal fills progress.
//! Runs on SQLite and on a throwaway MongoDB database. The arithmetic itself is unit-tested in
//! `modules::reports::service::dashboard_day`.

#[path = "../common/mod.rs"]
mod common;
// Shared with the profit tests; this file uses only part of it.
#[allow(dead_code)]
#[path = "../gross_profit_test/shop.rs"]
mod shop;

use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use serde_json::{Value, json};
use shop::{Shop, text};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::utils::{shop_day, shop_midnight};
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn move_bill(app: &common::TestApp, invoice_key: &str, at: DateTime<Utc>) {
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

async fn dashboard_day(app: &common::TestApp, token: Option<&str>) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method("GET")
        .uri("/api/reports/dashboard-day");
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .router
        .clone()
        .oneshot(
            request
                .body(Body::empty())
                .expect("the request is well formed"),
        )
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

async fn sums_shop_days_and_fills_the_goal(app: &common::TestApp) {
    let (status, _) = dashboard_day(app, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let shop = Shop::new(app).await;
    shop.purchase(10, 100, 300).await;
    let today_midnight = shop_midnight(shop_day(Utc::now()));

    // Today: 600, plus 300 rung up at 01:30 shop time (still yesterday in UTC).
    shop.sell(json!([shop.product_line(300, 2)])).await;
    let early = shop.sell(json!([shop.product_line(300, 1)])).await;
    move_bill(
        app,
        &text(&early["key"]),
        today_midnight + Duration::minutes(90),
    )
    .await;
    // A voided bill is not a sale.
    let voided = shop.sell(json!([shop.product_line(300, 1)])).await;
    shop.ok(
        "POST",
        &format!("/api/billing/invoices/{}/void", text(&voided["key"])),
        Some(json!({ "reason": "Entered by mistake" })),
    )
    .await;
    // The same weekday last week: 300 at noon.
    let last_week = shop.sell(json!([shop.product_line(300, 1)])).await;
    move_bill(
        app,
        &text(&last_week["key"]),
        today_midnight - Duration::days(7) + Duration::hours(12),
    )
    .await;

    // Any signed-in user may read it; with no goal the goal fields are null.
    let staff = common::mint_token(&app.config, Some(Role::Staff), &[]);
    let (status, body) = dashboard_day(app, Some(&staff)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = &body["data"];
    assert_eq!(data["today"], shop_day(Utc::now()).to_string());
    assert_eq!(data["todaySalesCents"], 900);
    assert_eq!(data["sameWeekdayLastWeekSalesCents"], 300);
    assert_eq!(data["changeVsLastWeekCents"], 600);
    // (300 + 0 + 0 + 0) / 4 rounded up to Rs 100.
    assert_eq!(data["suggestedGoalCents"], 10_000);
    for field in ["goalCents", "progressBasisPoints", "remainingCents"] {
        assert!(data[field].is_null(), "{field}: {data}");
    }
    let days = data["last7Days"].as_array().expect("the value is an array");
    assert_eq!(days.len(), 7);
    assert_eq!(days[6]["date"], data["today"]);
    assert_eq!(days[6]["salesCents"], 900);
    assert_eq!(days[0]["salesCents"], 0);

    // The billing screen's "today" agrees: the voided bill is left out of both figures.
    let stats = shop.ok("GET", "/api/billing/invoices/stats", None).await;
    assert_eq!(stats["todaySalesCents"], data["todaySalesCents"], "{stats}");
    assert_eq!(stats["todayInvoiceCount"], 2, "{stats}");

    shop.ok(
        "PUT",
        "/api/settings/shop-profile",
        Some(json!({ "dailySalesGoalCents": 2_000 })),
    )
    .await;

    let (_, body) = dashboard_day(app, Some(&staff)).await;
    let data = &body["data"];
    assert_eq!(data["goalCents"], 2_000);
    assert_eq!(data["progressBasisPoints"], 4_500);
    assert_eq!(data["remainingCents"], 1_100);
}

#[tokio::test]
async fn sums_shop_days_and_fills_the_goal_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    sums_shop_days_and_fills_the_goal(&app).await;
}

#[tokio::test]
async fn sums_shop_days_and_fills_the_goal_on_mongo() {
    let app = common::spawn_app_isolated().await;
    sums_shop_days_and_fills_the_goal(&app).await;
    app.mongo()
        .drop()
        .await
        .expect("the throwaway database is dropped");
}
