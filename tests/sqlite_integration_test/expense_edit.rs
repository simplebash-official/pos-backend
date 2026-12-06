//! Editing and deleting expenses and their payments, on the embedded SQLite engine.

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::modules::cash_categories;

use crate::common;
use crate::helpers::{SqliteTestContext, admin_token, execute, send_authed, setup_sqlite_app};

async fn shop() -> SqliteTestContext {
    let ctx = setup_sqlite_app().await;
    let url = format!("sqlite://{}", ctx.db_path.display());
    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the test database opens");
    cash_categories::service::ensure_system_categories(&Db::Sqlite(pool))
        .await
        .expect("the categories are seeded");
    ctx
}

fn today() -> String {
    shop_day(chrono::Utc::now()).format("%Y-%m-%d").to_string()
}

fn stationery() -> String {
    category_key(CashMovementType::PettyExpense, "Stationery and supplies")
}

/// A request that names the version it was loaded at.
async fn matched(
    ctx: &SqliteTestContext,
    token: &str,
    method: &str,
    uri: &str,
    version: Option<i64>,
    body: Value,
) -> (StatusCode, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json");
    if let Some(version) = version {
        builder = builder.header(IF_MATCH, version.to_string());
    }
    let request = builder
        .body(Body::from(body.to_string()))
        .expect("the request is well formed");
    execute(&ctx.router, request).await
}

async fn create(ctx: &SqliteTestContext, token: &str, amount: i64, paid: bool) -> Value {
    let mut body = json!({
        "expenseDate": today(), "categoryKey": stationery(), "itemDescription": "Toner",
        "payeeName": "Office Mart", "amountCents": amount,
    });
    if paid {
        body["paidFrom"] = json!("bank");
    } else {
        body["dueDate"] = json!(today());
    }
    let (status, reply) =
        send_authed(&ctx.router, "POST", "/api/expenses", Some(body), token).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    reply["data"].clone()
}

/// The edit of a bill of which `paid` is paid: a due date only while something is owed.
fn edit_body(amount: i64, paid: i64) -> Value {
    let mut body = json!({
        "expenseDate": today(), "categoryKey": stationery(), "itemDescription": "Black toner",
        "payeeName": "Office Mart", "amountCents": amount,
    });
    if amount > paid {
        body["dueDate"] = json!(today());
    }
    body
}

#[tokio::test]
async fn an_expense_can_be_edited_within_what_is_paid() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let detail = create(&ctx, &token, 10_000, true).await;
    let key = detail["expense"]["key"]
        .as_str()
        .expect("a key")
        .to_string();
    let version = detail["expense"]["version"].as_i64().expect("a version");
    let uri = format!("/api/expenses/{key}");

    // Below what is paid: refused.
    let (status, reply) = matched(
        &ctx,
        &token,
        "PUT",
        &uri,
        Some(version),
        edit_body(9_999, 10_000),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");

    // No version named: refused.
    let (status, _) = matched(&ctx, &token, "PUT", &uri, None, edit_body(12_000, 10_000)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Raised: the rest is owed and the version moves on.
    let (status, reply) = matched(
        &ctx,
        &token,
        "PUT",
        &uri,
        Some(version),
        edit_body(12_000, 10_000),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    let edited = &reply["data"]["expense"];
    assert_eq!(edited["amountCents"], 12_000);
    assert_eq!(edited["balanceCents"], 2_000);
    assert_eq!(edited["itemDescription"], "Black toner");
    assert_eq!(edited["version"].as_i64(), Some(version + 1));

    // The old version is stale now.
    let (status, reply) = matched(
        &ctx,
        &token,
        "PUT",
        &uri,
        Some(version),
        edit_body(12_000, 10_000),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
}

#[tokio::test]
async fn a_payment_is_edited_and_deleted_on_its_own() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let detail = create(&ctx, &token, 10_000, true).await;
    let key = detail["expense"]["key"]
        .as_str()
        .expect("a key")
        .to_string();
    let payment = &detail["payments"][0];
    let payment_key = payment["key"].as_str().expect("a key").to_string();
    let version = payment["version"].as_i64().expect("a version");
    let uri = format!("/api/expenses/{key}/payments/{payment_key}");

    // More than the bill: refused.
    let body =
        |amount: i64| json!({ "amountCents": amount, "paidFrom": "bank", "paidOn": today() });
    let (status, reply) = matched(&ctx, &token, "PUT", &uri, Some(version), body(10_001)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");

    let (status, reply) = matched(&ctx, &token, "PUT", &uri, Some(version), body(4_000)).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["data"]["expense"]["balanceCents"], 6_000);

    // Deleting needs a reason.
    let delete = format!("{uri}/delete");
    let (status, _) = matched(
        &ctx,
        &token,
        "POST",
        &delete,
        Some(version + 1),
        json!({ "reason": "  " }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, reply) = matched(
        &ctx,
        &token,
        "POST",
        &delete,
        Some(version + 1),
        json!({ "reason": "Paid twice" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["data"]["payments"], json!([]));
    assert_eq!(reply["data"]["expense"]["balanceCents"], 10_000);
}

#[tokio::test]
async fn a_deleted_expense_disappears_everywhere() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let detail = create(&ctx, &token, 10_000, true).await;
    let key = detail["expense"]["key"]
        .as_str()
        .expect("a key")
        .to_string();
    let version = detail["expense"]["version"].as_i64().expect("a version");
    let uri = format!("/api/expenses/{key}");

    let (status, _) = matched(
        &ctx,
        &token,
        "POST",
        &format!("{uri}/delete"),
        Some(version),
        json!({}),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    let (status, reply) = matched(
        &ctx,
        &token,
        "POST",
        &format!("{uri}/delete"),
        Some(version),
        json!({ "reason": "Entered by mistake" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["data"]["number"], "EXP-000001");

    let (_, list) = send_authed(&ctx.router, "GET", "/api/expenses", None, &token).await;
    assert_eq!(list["data"]["total"], 0, "{list}");
    let (_, stats) = send_authed(&ctx.router, "GET", "/api/expenses/stats", None, &token).await;
    assert_eq!(
        stats["data"]["paidCents"].as_i64().unwrap_or(0),
        0,
        "{stats}"
    );

    for (method, path) in [("GET", uri.clone())] {
        let (status, _) = send_authed(&ctx.router, method, &path, None, &token).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, _) = matched(
        &ctx,
        &token,
        "PUT",
        &uri,
        Some(version + 1),
        edit_body(10_000, 10_000),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // The number is retired: the next expense is 2.
    let next = create(&ctx, &token, 500, true).await;
    assert_eq!(next["expense"]["number"], "EXP-000002");
}

#[tokio::test]
async fn only_managers_edit_and_delete() {
    let ctx = shop().await;
    let admin = admin_token(&ctx.config);
    let staff = common::mint_token(
        &ctx.config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    );
    let detail = create(&ctx, &admin, 1_000, true).await;
    let key = detail["expense"]["key"]
        .as_str()
        .expect("a key")
        .to_string();
    let payment_key = detail["payments"][0]["key"]
        .as_str()
        .expect("a key")
        .to_string();

    for (method, uri, body) in [
        (
            "PUT",
            format!("/api/expenses/{key}"),
            edit_body(1_000, 1_000),
        ),
        (
            "POST",
            format!("/api/expenses/{key}/delete"),
            json!({ "reason": "x" }),
        ),
        (
            "PUT",
            format!("/api/expenses/{key}/payments/{payment_key}"),
            json!({ "amountCents": 500, "paidFrom": "bank", "paidOn": today() }),
        ),
        (
            "POST",
            format!("/api/expenses/{key}/payments/{payment_key}/delete"),
            json!({ "reason": "x" }),
        ),
    ] {
        let (status, _) = matched(&ctx, &staff, method, &uri, Some(1), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}");
    }
}
