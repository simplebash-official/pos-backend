//! When a job was handed back: recorded on every way to deliver it, cleared when it comes back,
//! and filled in once for jobs from before it was recorded.

use crate::common;
use crate::shop::{Shop, text};

use serde_json::{Value, json};
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::modules::billing::migration::migrate_job_cost_history_sqlite;
use sqlx::SqlitePool;

fn service_line(cost: i64) -> Value {
    json!({
        "description": "Mug", "quantity": 1, "warranty": { "coverage": { "kind": "none" } },
        "source": { "type": "service", "unitPriceCents": 1_000, "unitCostCents": cost },
    })
}

async fn print_job(shop: &Shop<'_>, customer: &str, status: &str) -> Value {
    shop.ok(
        "POST",
        "/api/print-jobs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer }, "jobType": "mug", "quantity": 1,
            "status": status, "items": [service_line(400)],
        })),
    )
    .await
}

/// The bill line that charges a print job and hands it over at once.
fn billing(job: &Value) -> Value {
    json!([{
        "sourceType": "print", "sourceTicketKey": job["key"], "handover": "now",
        "name": "Mug", "unitPriceCents": 1_000, "quantity": 1, "discountCents": 0,
    }])
}

fn pool(app: &common::TestApp) -> &SqlitePool {
    match &app.db_handle {
        Db::Sqlite(pool) => pool,
        Db::Mongo(_) => panic!("this test runs on SQLite"),
    }
}

#[tokio::test]
async fn the_hand_back_time_follows_the_delivered_status() {
    let app = common::spawn_app_sqlite().await;
    let shop = Shop::new(&app).await;
    let customer = common::register_customer(&app, "Kamal Perera", "0771234567").await;

    let job = print_job(&shop, &customer, "ready").await;
    assert!(job.get("deliveredAt").is_none(), "{job}");
    let uri = format!("/api/print-jobs/{}", text(&job["key"]));
    let mut later = billing(&job);
    later[0]["handover"] = json!("later");
    shop.sell_to(&customer, later).await;
    let waiting = shop.ok("GET", &uri, None).await;
    assert!(waiting.get("deliveredAt").is_none(), "{waiting}");
    let handed = shop
        .ok("PATCH", &uri, Some(json!({ "status": "delivered" })))
        .await;
    let at = text(&handed["deliveredAt"]);
    // A later change of a delivered job keeps the time it was handed back.
    let noted = shop
        .ok("PATCH", &uri, Some(json!({ "note": "Collected" })))
        .await;
    assert_eq!(noted["deliveredAt"], at.as_str(), "{noted}");
    let reopened = shop
        .ok("PATCH", &uri, Some(json!({ "status": "ready" })))
        .await;
    assert!(reopened.get("deliveredAt").is_none(), "{reopened}");

    // Billed and handed over in one step.
    let billed = print_job(&shop, &customer, "ready").await;
    shop.sell_to(&customer, billing(&billed)).await;
    let billed = shop
        .ok(
            "GET",
            &format!("/api/print-jobs/{}", text(&billed["key"])),
            None,
        )
        .await;
    assert!(billed["deliveredAt"].is_string(), "{billed}");
}

#[tokio::test]
async fn old_delivered_jobs_and_billed_lines_are_filled_in_once() {
    let app = common::spawn_app_sqlite().await;
    let shop = Shop::new(&app).await;
    let customer = common::register_customer(&app, "Kamal Perera", "0771234567").await;
    let job = print_job(&shop, &customer, "ready").await;
    let invoice = shop.sell_to(&customer, billing(&job)).await;
    // The rows as an older version saved them.
    sqlx::query("UPDATE print_jobs SET delivered_at = NULL")
        .execute(pool(&app))
        .await
        .expect("the job updates");
    sqlx::query("UPDATE invoices SET items = json_remove(items, '$[0].unitCostCents')")
        .execute(pool(&app))
        .await
        .expect("the invoice updates");

    for _ in 0..2 {
        migrate_job_cost_history_sqlite(pool(&app))
            .await
            .expect("the history moves");
        let (delivered_at, updated_at): (String, String) =
            sqlx::query_as("SELECT delivered_at, updated_at FROM print_jobs")
                .fetch_one(pool(&app))
                .await
                .expect("the job reads");
        assert_eq!(delivered_at, updated_at);
        let stored = shop
            .ok(
                "GET",
                &format!("/api/billing/invoices/{}", text(&invoice["key"])),
                None,
            )
            .await;
        assert_eq!(stored["items"][0]["unitCostCents"], 400, "{stored}");
    }
}
