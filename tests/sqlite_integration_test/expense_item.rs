//! What a cost was spent on, on the embedded SQLite engine: asked for on expenses and regular
//! bills unless a supplier or stock purchase already explains them.

use axum::http::StatusCode;
use serde_json::{Value, json};
use simplebash_pos_backend::clients;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::core::utils::shop_day;
use simplebash_pos_backend::domain::cash_categories::category_key;
use simplebash_pos_backend::domain::sessions::CashMovementType;
use simplebash_pos_backend::modules::cash_categories;
use sqlx::Row;

use crate::helpers::{SqliteTestContext, admin_token, send_authed, setup_sqlite_app};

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

fn expense(category: &str, item: Value) -> Value {
    json!({
        "expenseDate": today(), "categoryKey": category, "itemDescription": item,
        "amountCents": 1_000, "paidFrom": "bank"
    })
}

async fn call(
    ctx: &SqliteTestContext,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_authed(&ctx.router, method, uri, body, token).await
}

#[tokio::test]
async fn an_expense_says_what_it_was_spent_on() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let stationery = category_key(CashMovementType::PettyExpense, "Stationery and supplies");

    for refused in [json!(null), json!("   "), json!("x".repeat(101))] {
        let body = Some(expense(&stationery, refused.clone()));
        let (status, reply) = call(&ctx, &token, "POST", "/api/expenses", body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}: {reply}");
    }

    let body = Some(expense(&stationery, json!("  Black toner  ")));
    let (status, reply) = call(&ctx, &token, "POST", "/api/expenses", body).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["data"]["expense"]["itemDescription"], "Black toner");
    // The refusals above took no expense number.
    assert_eq!(reply["data"]["expense"]["number"], "EXP-000001");

    let longest = Some(expense(&stationery, json!("x".repeat(100))));
    let (status, reply) = call(&ctx, &token, "POST", "/api/expenses", longest).await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");

    let (_, found) = call(
        &ctx,
        &token,
        "GET",
        "/api/expenses?search=black%20toner",
        None,
    )
    .await;
    assert_eq!(found["data"]["total"], 1, "{found}");
    assert_eq!(
        found["data"]["expenses"][0]["itemDescription"],
        "Black toner"
    );
}

#[tokio::test]
async fn supplier_and_stock_costs_need_no_description() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);

    let group = json!({ "name": "Ink", "icon": "box", "color": "blue" });
    let (_, group) = call(
        &ctx,
        &token,
        "POST",
        "/api/inventory/categories",
        Some(group),
    )
    .await;
    let supplier = json!({
        "name": "Town Ink", "contactPerson": "Nimal", "primaryPhone": "0771234567",
        "address": "Colombo", "suppliedCategories": [group["data"]["key"]]
    });
    let (status, supplier) = call(&ctx, &token, "POST", "/api/suppliers", Some(supplier)).await;
    assert_eq!(status, StatusCode::CREATED, "{supplier}");

    for category in [
        category_key(CashMovementType::SupplierPayment, "Settle credit balance"),
        category_key(
            CashMovementType::SupplierPayment,
            "Stock purchase (cash on delivery)",
        ),
    ] {
        let mut body = expense(&category, json!(null));
        body["payeeKey"] = supplier["data"]["key"].clone();
        let body = Some(body);
        let (status, reply) = call(&ctx, &token, "POST", "/api/expenses", body).await;
        assert_eq!(status, StatusCode::CREATED, "{category}: {reply}");
        assert!(reply["data"]["expense"].get("itemDescription").is_none());
    }
}

#[tokio::test]
async fn a_regular_bill_says_what_it_pays_for() {
    let ctx = shop().await;
    let token = admin_token(&ctx.config);
    let electricity = category_key(CashMovementType::RentAndBills, "Electricity");
    let bill = |item: Value| {
        json!({
            "categoryKey": electricity, "itemDescription": item, "amountCents": 5_000,
            "dueDay": 5, "remindDaysBefore": 3, "paidFrom": "bank"
        })
    };

    let (status, reply) = call(
        &ctx,
        &token,
        "POST",
        "/api/recurring-expenses",
        Some(bill(json!(" "))),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let (status, reply) = call(
        &ctx,
        &token,
        "POST",
        "/api/recurring-expenses",
        Some(bill(json!("Shop meter"))),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{reply}");
    assert_eq!(reply["data"]["itemDescription"], "Shop meter");
    let uri = format!(
        "/api/recurring-expenses/{}",
        reply["data"]["key"].as_str().expect("the key is a string")
    );

    let (status, reply) = call(
        &ctx,
        &token,
        "PATCH",
        &uri,
        Some(json!({ "itemDescription": "" })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    let change = Some(json!({ "itemDescription": "Workshop meter", "note": "" }));
    let (status, reply) = call(&ctx, &token, "PATCH", &uri, change).await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["data"]["itemDescription"], "Workshop meter");

    // A bill entered before the question was asked can still be stopped.
    let url = format!("sqlite://{}", ctx.db_path.display());
    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the test database opens");
    sqlx::query("UPDATE recurring_expenses SET item_description = NULL")
        .execute(&pool)
        .await
        .expect("the description is removed");
    let (status, reply) = call(
        &ctx,
        &token,
        "PATCH",
        &uri,
        Some(json!({ "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert!(reply["data"].get("itemDescription").is_none());
}

#[tokio::test]
async fn an_existing_database_gains_the_columns() {
    let ctx = shop().await;
    let url = format!("sqlite://{}", ctx.db_path.display());
    let pool = clients::sqlite::connect(&url, SqlLogging::Off)
        .await
        .expect("the test database opens");
    for table in ["expenses", "recurring_expenses"] {
        // The capture triggers name every column, so they go before a column can.
        for suffix in ["ins", "upd", "del"] {
            sqlx::query(&format!("DROP TRIGGER IF EXISTS sync_{table}_{suffix}"))
                .execute(&pool)
                .await
                .expect("the trigger is dropped");
        }
        sqlx::query(&format!("ALTER TABLE {table} DROP COLUMN item_description"))
            .execute(&pool)
            .await
            .expect("the column is dropped");
    }

    clients::sqlite::init_db(&pool)
        .await
        .expect("the database upgrades");

    for table in ["expenses", "recurring_expenses"] {
        let columns = sqlx::query(&format!("SELECT name FROM pragma_table_info('{table}')"))
            .fetch_all(&pool)
            .await
            .expect("the columns are listed");
        assert!(
            columns
                .iter()
                .any(|row| row.get::<String, _>("name") == "item_description"),
            "{table}"
        );
    }
}
