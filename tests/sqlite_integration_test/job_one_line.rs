//! "Print as one line" on a job, on the embedded SQLite engine: the bill, its warranty and the job
//! slip show one named piece of work, while the job keeps every item. The mock document server
//! answers with the payload it was given, so the test reads what was printed.

use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::helpers::{SqliteTestContext, admin_token, create, send_authed, setup_sqlite_app};
use crate::lifecycle::send_authed_raw;

/// The data a document endpoint sent to be rendered.
async fn printed(ctx: &SqliteTestContext, token: &str, uri: &str) -> Value {
    let (status, _, bytes) = send_authed_raw(&ctx.router, "GET", uri, token).await;
    assert_eq!(status, StatusCode::OK, "{uri}");
    let text = String::from_utf8(bytes).expect("the mock answers with text");
    let (_, body) = text.split_once(" body=").expect("the mock echoes the body");
    serde_json::from_str(body).expect("the body is JSON")
}

async fn customer(ctx: &SqliteTestContext, token: &str) -> String {
    let (status, body) = send_authed(
        &ctx.router,
        "POST",
        "/api/customers",
        Some(json!({ "name": "Saman", "primaryPhone": "0771234567" })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["key"]
        .as_str()
        .expect("the key is a string")
        .to_string()
}

fn six_months() -> Value {
    json!({ "coverage": { "kind": "limited", "value": 6, "unit": "months" },
        "warrantyType": "shop" })
}

fn sale(customer: &str, source_type: &str, ticket: &str, handover: &str) -> Value {
    json!({
        "staff": { "cashierName": "Default Admin" },
        "items": [{ "sourceTicketKey": ticket, "sourceType": source_type, "quantity": 1,
            "discountCents": 0, "handover": handover }],
        "customer": { "customerKey": customer },
        "pricingAdjustments": { "discountType": "fixed", "discountValue": 0 },
        "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false, "amountReceivedCents": 44800 },
        "shopProfileSnapshot": { "tradingName": "TechFix" }
    })
}

async fn warranties(ctx: &SqliteTestContext, token: &str, invoice: &str) -> Value {
    let (status, body) = send_authed(
        &ctx.router,
        "GET",
        &format!("/api/warranties?invoiceKey={invoice}"),
        None,
        token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"]["items"].clone()
}

#[tokio::test]
async fn a_one_line_repair_bills_one_name_with_one_warranty() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let customer = customer(&ctx, &token).await;
    // The fee has no cover of its own and the part has a year: one warranty replaces both.
    let job = json!({
        "advance": null, "customer": { "customerKey": customer },
        "deviceModel": "iPhone 15",
        "issueDescription": "Broken glass",
        "status": "ready",
        "items": [
            { "description": "Cleaning", "laborCents": 40000,
              "warranty": { "coverage": { "kind": "none" } } },
            { "description": "SSD", "laborCents": 4800,
              "warranty": { "coverage": { "kind": "limited", "value": 1, "unit": "years" },
                            "warrantyType": "shop" } }
        ],
    });
    for bad in [
        json!({ "name": "  ", "warranty": six_months() }),
        json!({ "name": "x".repeat(101), "warranty": six_months() }),
        json!({ "name": "Glass" }),
    ] {
        let mut body = job.clone();
        body["oneLine"] = bad;
        let (status, refused) =
            send_authed(&ctx.router, "POST", "/api/repairs", Some(body), &token).await;
        assert!(status.is_client_error(), "{refused}");
    }

    let key = create(&ctx, &token, "/api/repairs", job).await;
    let key = key.as_str().expect("the key is a string");
    let uri = format!("/api/repairs/{key}");
    for (change, expected) in [
        (
            json!({ "name": "  Glass replacement ", "warranty": six_months() }),
            true,
        ),
        (Value::Null, false),
        (
            json!({ "name": "Glass replacement", "warranty": six_months() }),
            true,
        ),
    ] {
        let (status, body) = send_authed(
            &ctx.router,
            "PATCH",
            &uri,
            Some(json!({ "oneLine": change })),
            &token,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["data"]["oneLine"]["name"] == "Glass replacement",
            expected
        );
    }
    // Leaving the key out keeps it.
    let (status, kept) = send_authed(
        &ctx.router,
        "PATCH",
        &uri,
        Some(json!({ "issueDescription": "Glass" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept["data"]["oneLine"]["name"], "Glass replacement");
    assert_eq!(kept["data"]["items"].as_array().map(Vec::len), Some(2));

    let slip = printed(
        &ctx,
        &token,
        &format!("/api/job-receipts/document?jobs={key}&paper=a5"),
    )
    .await;
    assert_eq!(slip["jobs"][0]["itemLines"], json!(["Glass replacement"]));

    let (status, sold) = send_authed(
        &ctx.router,
        "POST",
        "/api/billing/sales",
        Some(sale(&customer, "repair", key, "now")),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    let invoice = &sold["data"]["invoice"];
    assert_eq!(invoice["items"][0]["name"], "Glass replacement");
    assert_eq!(invoice["totalCents"], 44800);
    let invoice = invoice["key"].as_str().expect("the key is a string");
    let issued = warranties(&ctx, &token, invoice).await;
    assert_eq!(issued.as_array().map(Vec::len), Some(1), "{issued}");
    assert_eq!(issued[0]["itemName"], "Glass replacement (iPhone 15)");
    assert_eq!(issued[0]["coverage"]["value"], 6);
    let page = printed(
        &ctx,
        &token,
        &format!("/api/billing/invoices/{invoice}/documents/a4-invoice?design=current"),
    )
    .await;
    assert_eq!(
        page["items"][0]["warranties"].as_array().map(Vec::len),
        Some(1),
        "{page}"
    );

    let (status, locked) = send_authed(
        &ctx.router,
        "PATCH",
        &uri,
        Some(json!({ "oneLine": null })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{locked}");
}

#[tokio::test]
async fn a_one_line_print_job_handed_back_later_gets_one_warranty() {
    let ctx = setup_sqlite_app().await;
    crate::common::open_shift(&ctx.router, &ctx.config).await;
    let token = admin_token(&ctx.config);
    let customer = customer(&ctx, &token).await;
    let line = |description: &str, cents: i64| {
        json!({ "description": description, "quantity": 1,
            "source": { "type": "service", "unitPriceCents": cents },
            "warranty": { "coverage": { "kind": "none" } } })
    };
    let key = create(
        &ctx,
        &token,
        "/api/print-jobs",
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "jobType": "t-shirt",
            "quantity": 1,
            "status": "ready",
            "items": [line("Design", 40000), line("Print", 4800)],
            "oneLine": { "name": "Team shirts", "warranty": six_months() },
        }),
    )
    .await;
    let key = key.as_str().expect("the key is a string");

    let (status, sold) = send_authed(
        &ctx.router,
        "POST",
        "/api/billing/sales",
        Some(sale(&customer, "print", key, "later")),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{sold}");
    let invoice = &sold["data"]["invoice"];
    assert_eq!(invoice["items"][0]["name"], "Team shirts");
    let invoice = invoice["key"].as_str().expect("the key is a string");
    assert_eq!(
        warranties(&ctx, &token, invoice)
            .await
            .as_array()
            .map(Vec::len),
        Some(0)
    );

    let (status, handed_back) = send_authed(
        &ctx.router,
        "PATCH",
        &format!("/api/print-jobs/{key}"),
        Some(json!({ "status": "delivered" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{handed_back}");
    let issued = warranties(&ctx, &token, invoice).await;
    assert_eq!(issued.as_array().map(Vec::len), Some(1), "{issued}");
    assert!(
        issued[0]["itemName"]
            .as_str()
            .is_some_and(|name| name.starts_with("Team shirts (")),
        "{issued}"
    );
}

#[tokio::test]
async fn an_older_sqlite_database_gains_the_columns() {
    use simplebash_pos_backend::clients;
    use simplebash_pos_backend::core::logging::SqlLogging;

    let ctx = setup_sqlite_app().await;
    let url = format!("sqlite://{}?mode=rwc", ctx.db_path.display());
    let columns = |pool: sqlx::SqlitePool| async move {
        let mut found = Vec::new();
        for table in ["repairs", "print_jobs"] {
            let count: i64 = sqlx::query_scalar(&format!(
                "SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name IN ('one_line', 'deletion')"
            ))
            .fetch_one(&pool)
            .await
            .expect("the table info reads");
            found.push(count);
        }
        found
    };

    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the database opens");
    // As it was before the feature: no columns, and no sync trigger naming it.
    for statement in [
        "DROP TRIGGER IF EXISTS sync_repairs_upd",
        "DROP TRIGGER IF EXISTS sync_repairs_ins",
        "DROP TRIGGER IF EXISTS sync_print_jobs_upd",
        "DROP TRIGGER IF EXISTS sync_print_jobs_ins",
        "ALTER TABLE repairs DROP COLUMN one_line",
        "ALTER TABLE print_jobs DROP COLUMN one_line",
        "ALTER TABLE repairs DROP COLUMN deletion",
        "ALTER TABLE print_jobs DROP COLUMN deletion",
    ] {
        sqlx::query(statement)
            .execute(&pool)
            .await
            .expect("the old shape is made");
    }
    assert_eq!(columns(pool.clone()).await, [0, 0]);
    pool.close().await;

    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the old database opens");
    assert_eq!(columns(pool).await, [2, 2]);
}
