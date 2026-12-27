// The mobile Home endpoints (`/api/reports/home/*`) over HTTP, on SQLite. The bucketing and rule
// maths are unit-tested beside the services; this checks the routes: who may call them, the reply
// shape of an empty shop, and the refusals.

mod common;

use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Request, StatusCode};
use serde_json::Value;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn get(app: &common::TestApp, token: Option<&str>, uri: &str) -> (StatusCode, Value) {
    let mut request = Request::builder().method("GET").uri(uri);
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
        .expect("the request is answered");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is read");
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn token(app: &common::TestApp, role: Role) -> String {
    common::mint_token(&app.config, Some(role), roles::default_permissions(role))
}

#[tokio::test]
async fn only_report_viewers_may_read_the_home_endpoints() {
    let app = common::spawn_app_sqlite().await;
    let uri = "/api/reports/home/overview?preset=today";
    assert_eq!(get(&app, None, uri).await.0, StatusCode::UNAUTHORIZED);
    let staff = token(&app, Role::Staff);
    assert_eq!(get(&app, Some(&staff), uri).await.0, StatusCode::FORBIDDEN);
    for role in [Role::Admin, Role::Manager] {
        let (status, body) = get(&app, Some(&token(&app, role)), uri).await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
}

#[tokio::test]
async fn an_empty_shop_gets_a_dense_zero_overview() {
    let app = common::spawn_app_sqlite().await;
    let admin = token(&app, Role::Admin);
    let (status, body) = get(
        &app,
        Some(&admin),
        "/api/reports/home/overview?preset=today&comparePrevious=true",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let data = &body["data"];
    assert_eq!(data["granularity"], "hour");
    let series = data["series"].as_array().expect("series is an array");
    assert_eq!(series.len(), 24);
    assert!(
        series
            .iter()
            .all(|p| p["netSalesCents"] == 0 && p["grossProfitCents"] == 0)
    );
    assert_eq!(
        data["previousSeries"]
            .as_array()
            .expect("previous series")
            .len(),
        24
    );
    assert_eq!(data["current"]["invoiceCount"], 0);
    assert_eq!(data["previous"]["invoiceCount"], 0);
    assert_eq!(data["paymentMix"]["cashCents"], 0);
    assert_eq!(data["drawers"]["totalCents"], 0);
    assert_eq!(data["drawers"]["openShifts"], serde_json::json!([]));
    assert!(data["serverTime"].is_string());

    let (_, body) = get(
        &app,
        Some(&admin),
        "/api/reports/home/overview?preset=this_week",
    )
    .await;
    assert_eq!(body["data"]["granularity"], "day");
    assert!(body["data"].get("previous").is_none());
    assert!(body["data"].get("previousSeries").is_none());
}

#[tokio::test]
async fn the_overview_refuses_periods_the_screen_does_not_offer() {
    let app = common::spawn_app_sqlite().await;
    let admin = token(&app, Role::Admin);
    for uri in [
        "/api/reports/home/overview",
        "/api/reports/home/overview?preset=yesterday",
        "/api/reports/home/overview?preset=custom",
        "/api/reports/home/overview?preset=custom&from=2026-05-01",
        "/api/reports/home/overview?preset=today&from=2026-05-01&to=2026-05-02",
        "/api/reports/home/overview?preset=custom&from=2024-01-01&to=2026-05-02",
    ] {
        let (status, body) = get(&app, Some(&admin), uri).await;
        assert!(
            status == StatusCode::BAD_REQUEST || status == StatusCode::UNPROCESSABLE_ENTITY,
            "{uri}: {status} {body}"
        );
    }
    let (status, body) = get(
        &app,
        Some(&admin),
        "/api/reports/home/overview?preset=custom&from=2026-05-01&to=2026-05-03",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["series"].as_array().expect("series").len(), 3);
}

const SHOP_FLOOR: [&str; 6] = [
    "/api/reports/home/activity",
    "/api/reports/home/movers",
    "/api/reports/home/pipeline",
    "/api/reports/home/technicians",
    "/api/reports/home/warranty",
    "/api/reports/home/urgent?scope=urgent",
];

#[tokio::test]
async fn the_shop_floor_endpoints_follow_the_same_role_rules() {
    let app = common::spawn_app_sqlite().await;
    let staff = token(&app, Role::Staff);
    for uri in SHOP_FLOOR {
        assert_eq!(
            get(&app, None, uri).await.0,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
        assert_eq!(
            get(&app, Some(&staff), uri).await.0,
            StatusCode::FORBIDDEN,
            "{uri}"
        );
        for role in [Role::Admin, Role::Manager] {
            let (status, body) = get(&app, Some(&token(&app, role)), uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert!(body["data"]["serverTime"].is_string(), "{uri}");
        }
    }
}

#[tokio::test]
async fn an_empty_shop_gets_empty_lists_and_zero_counts_never_an_error() {
    let app = common::spawn_app_sqlite().await;
    let admin = token(&app, Role::Admin);
    let data = |body: &Value| body["data"].clone();

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/activity").await;
    assert_eq!(data(&body)["events"], serde_json::json!([]));
    assert_eq!(data(&body)["repairsToday"], 0);
    assert_eq!(data(&body)["refundsToday"], 0);

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/movers").await;
    assert_eq!(data(&body)["movers"], serde_json::json!([]));

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/pipeline").await;
    let pipeline = data(&body);
    assert_eq!(pipeline["jobs"], serde_json::json!([]));
    assert_eq!(pipeline["repairs"]["open"], 0);
    assert_eq!(
        pipeline["repairs"]["stages"]
            .as_array()
            .expect("repair stages")
            .len(),
        4
    );
    assert_eq!(
        pipeline["printJobs"]["stages"]
            .as_array()
            .expect("print stages")
            .len(),
        3
    );
    assert!(pipeline.get("averageTurnaroundHours").is_none());

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/technicians").await;
    assert_eq!(data(&body)["unassignedOpen"], 0);
    assert!(data(&body)["technicians"].is_array());

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/warranty").await;
    assert_eq!(data(&body)["openClaims"], serde_json::json!([]));
    assert_eq!(data(&body)["atSupplier"], serde_json::json!([]));
    assert_eq!(data(&body)["openTotal"], 0);

    for scope in ["urgent", "all"] {
        let (status, body) = get(
            &app,
            Some(&admin),
            &format!("/api/reports/home/urgent?scope={scope}"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(data(&body)["items"], serde_json::json!([]));
        assert_eq!(data(&body)["totals"]["jobsOverdue"], 0);
        assert_eq!(data(&body)["totals"]["lowStock"], 0);
        assert_eq!(data(&body)["totals"]["uncollectedRepairs"], 0);
        assert_eq!(data(&body)["totals"]["claimsSlow"], 0);
        assert_eq!(data(&body)["totals"]["jobsDueSoon"], 0);
        assert_eq!(data(&body)["totals"]["balancesDueSoon"], 0);
        assert_eq!(data(&body)["totals"]["quotationsStock"], 0);
        assert_eq!(data(&body)["totals"]["warrantiesEnding"], 0);
    }
}

#[tokio::test]
async fn urgent_requires_a_valid_scope_query_parameter() {
    let app = common::spawn_app_sqlite().await;
    let admin = token(&app, Role::Admin);
    for uri in [
        "/api/reports/home/urgent",
        "/api/reports/home/urgent?scope=bogus",
    ] {
        let (status, body) = get(&app, Some(&admin), uri).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}: {status} {body}");
    }
}

// ---------------------------------------------------------------------------
// A small shop with data: one product, a bill, a voided bill and an overdue job.
// ---------------------------------------------------------------------------

async fn send_json(
    app: &common::TestApp,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> Value {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the request is answered");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is read");
    let json: Value = serde_json::from_slice(&bytes).expect("the body is JSON");
    assert!(status.is_success(), "{method} {uri}: {status} {json}");
    json["data"].clone()
}

fn texts<'a>(items: &'a Value, field: &str) -> Vec<&'a str> {
    items
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item[field].as_str().expect("a string field"))
        .collect()
}

fn sum_of(items: &Value, field: &str) -> i64 {
    items
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item[field].as_i64().expect("an integer field"))
        .sum()
}

#[tokio::test]
async fn a_trading_shop_shows_its_day_without_voided_bills_and_with_its_late_job() {
    use serde_json::json;

    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let admin = token(&app, Role::Admin);
    let tag = &uuid::Uuid::new_v4().simple().to_string()[..8];

    let category = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/categories",
        Some(json!({ "name": format!("Home {tag}"), "icon": "box", "color": "blue" })),
    )
    .await;
    let category_key = category["key"].as_str().expect("category key").to_owned();
    let subcategory = send_json(
        &app,
        &admin,
        "POST",
        &format!("/api/inventory/categories/{category_key}/subcategories"),
        Some(json!({ "name": "Items" })),
    )
    .await;
    let supplier = send_json(
        &app,
        &admin,
        "POST",
        "/api/suppliers",
        Some(json!({
            "name": format!("Supplier {tag}"), "contactPerson": "Nimal",
            "primaryPhone": "0771234567", "address": "Colombo",
            "suppliedCategories": [category_key],
        })),
    )
    .await;
    let product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Item {tag}"), "categoryKey": category_key,
            "subcategoryKey": subcategory["subcategories"][0]["key"],
            "warranty": { "coverage": { "kind": "none" } },
            "minStockThreshold": 9,
        })),
    )
    .await;
    let product_key = product["key"].as_str().expect("product key").to_owned();
    send_json(
        &app,
        &admin,
        "POST",
        "/api/purchase-receipts",
        Some(json!({
            "supplierKey": supplier["key"], "date": "2026-01-02T00:00:00Z",
            "lines": [{ "productKey": product_key, "quantity": 10,
                        "lineTotalCents": 1000, "sellingPriceCents": 300 }],
        })),
    )
    .await;

    let sale = |quantity: i64| {
        json!({
            "staff": { "cashierName": "Nimal" },
            "items": [{ "productKey": product_key, "sellingPriceCents": 300,
                        "quantity": quantity, "discountCents": 0, "sourceType": "retail" }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "Home Shop" },
        })
    };
    let kept = send_json(&app, &admin, "POST", "/api/billing/sales", Some(sale(2))).await;
    let voided = send_json(&app, &admin, "POST", "/api/billing/sales", Some(sale(1))).await;
    let voided_id = voided["invoice"]["id"]
        .as_str()
        .expect("invoice id")
        .to_owned();
    send_json(
        &app,
        &admin,
        "POST",
        &format!("/api/billing/invoices/{voided_id}/void"),
        Some(json!({ "reason": "test" })),
    )
    .await;

    let customer = common::register_customer(&app, "Kamal Perera", "0771234567").await;
    // Both were promised long ago; only the one still being worked on is late.
    let repair = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer }, "deviceModel": "Phone",
            "issueDescription": "Broken", "status": "in_repair", "promisedReadyAt": "2020-01-01",
            "items": [{ "description": "Fix", "laborCents": 500,
                        "warranty": { "coverage": { "kind": "none" } } }],
        })),
    )
    .await;
    let ready_repair = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(json!({
            "advance": null, "customer": { "customerKey": customer }, "deviceModel": "Phone",
            "issueDescription": "Broken", "status": "ready", "promisedReadyAt": "2020-01-01",
            "items": [{ "description": "Fix", "laborCents": 500,
                        "warranty": { "coverage": { "kind": "none" } } }],
        })),
    )
    .await;
    let repair_key = repair["key"].as_str().expect("repair key").to_owned();
    let ready_key = ready_repair["key"].as_str().expect("repair key").to_owned();
    let invoice_key = kept["invoice"]["key"]
        .as_str()
        .expect("invoice key")
        .to_owned();

    // Overview: only the kept bill counts, and the chart's profit is the KPI profit.
    let (_, body) = get(
        &app,
        Some(&admin),
        "/api/reports/home/overview?preset=today",
    )
    .await;
    let overview = &body["data"];
    assert_eq!(overview["current"]["invoiceCount"], 1, "{body}");
    assert_eq!(overview["current"]["totalRevenueCents"], 600);
    assert_eq!(sum_of(&overview["series"], "netSalesCents"), 600);
    assert_eq!(
        sum_of(&overview["series"], "grossProfitCents"),
        overview["current"]["grossProfitCents"]
            .as_i64()
            .expect("profit")
    );
    assert_eq!(overview["paymentMix"]["cashCents"], 600);

    // Activity: the kept sale and the repair, never the voided bill.
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/activity").await;
    let events = &body["data"]["events"];
    let kinds = texts(events, "kind");
    assert_eq!(
        kinds.iter().filter(|kind| **kind == "sale").count(),
        1,
        "{body}"
    );
    assert!(kinds.contains(&"repair_received"), "{body}");
    let sale_event = events
        .as_array()
        .expect("events")
        .iter()
        .find(|event| event["kind"] == "sale")
        .expect("the sale is listed");
    assert_eq!(sale_event["amountCents"], 600);
    assert_eq!(sale_event["id"], format!("sale:{invoice_key}"));
    assert_eq!(body["data"]["repairsToday"], 2);

    // Movers: two units sold, eight left on the shelf.
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/movers").await;
    let movers = body["data"]["movers"].as_array().expect("movers");
    assert_eq!(movers.len(), 1, "{body}");
    assert_eq!(movers[0]["unitsSold"], 2);
    assert_eq!(movers[0]["revenueCents"], 600);
    assert_eq!(movers[0]["stockQuantity"], 8);
    assert_eq!(movers[0]["alertLevel"], 9);

    // Pipeline, technicians and urgent agree on the one late job; the ready one is in the shop
    // too, but neither late nor listed before the work still to do.
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/pipeline").await;
    assert_eq!(body["data"]["repairs"]["open"], 2, "{body}");
    assert_eq!(body["data"]["repairs"]["overdue"], 1);
    assert_eq!(body["data"]["jobs"][0]["key"], repair_key);
    assert!(
        body["data"]["jobs"][0]["daysLate"]
            .as_i64()
            .expect("days late")
            > 0
    );
    assert_eq!(body["data"]["jobs"][1]["key"], ready_key);
    assert!(body["data"]["jobs"][1].get("daysLate").is_none(), "{body}");
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/technicians").await;
    assert_eq!(body["data"]["unassignedOpen"], 2);
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/urgent?scope=urgent").await;
    let ids = texts(&body["data"]["items"], "id");
    assert!(
        ids.contains(&format!("job:{repair_key}").as_str()),
        "{body}"
    );
    assert!(
        ids.contains(&format!("low:{product_key}").as_str()),
        "{body}"
    );
    assert!(
        !ids.contains(&format!("job:{ready_key}").as_str())
            && !ids.contains(&format!("ready:{ready_key}").as_str()),
        "{body}"
    );
    assert_eq!(body["data"]["totals"]["jobsOverdue"], 1);
    assert_eq!(body["data"]["totals"]["lowStock"], 1);
    assert_eq!(body["data"]["totals"]["uncollectedRepairs"], 0);

    let (_, all_body) = get(&app, Some(&admin), "/api/reports/home/urgent?scope=all").await;
    let all_ids = texts(&all_body["data"]["items"], "id");
    assert!(
        all_ids.contains(&format!("job:{repair_key}").as_str()),
        "{all_body}"
    );
    assert!(
        all_ids.contains(&format!("ready:{ready_key}").as_str())
            && !all_ids.contains(&format!("job:{ready_key}").as_str()),
        "{all_body}"
    );
    assert!(
        all_ids.contains(&format!("low:{product_key}").as_str()),
        "{all_body}"
    );
    assert_eq!(all_body["data"]["totals"]["uncollectedRepairs"], 1);
}

#[tokio::test]
async fn all_scope_surfaces_every_pos_web_alert_kind_while_urgent_scope_filters_them() {
    use chrono::{Duration, Utc};
    use serde_json::json;
    use simplebash_pos_backend::clients::db::Db;
    use simplebash_pos_backend::core::utils::shop_day;

    let app = common::spawn_app_sqlite().await;
    common::open_shift(&app.router, &app.config).await;
    let admin = token(&app, Role::Admin);
    let tag = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let today = shop_day(Utc::now());
    let utc_today = today;
    let day_str = |d: chrono::NaiveDate| d.format("%Y-%m-%d").to_string();

    let category = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/categories",
        Some(json!({ "name": format!("AllScope {tag}"), "icon": "box", "color": "blue" })),
    )
    .await;
    let category_key = category["key"].as_str().expect("category key").to_owned();
    let subcategory = send_json(
        &app,
        &admin,
        "POST",
        &format!("/api/inventory/categories/{category_key}/subcategories"),
        Some(json!({ "name": "Parts" })),
    )
    .await;
    let subcategory_key = subcategory["subcategories"][0]["key"]
        .as_str()
        .expect("subcategory key")
        .to_owned();
    let supplier = send_json(
        &app,
        &admin,
        "POST",
        "/api/suppliers",
        Some(json!({
            "name": format!("Supplier {tag}"), "contactPerson": "Nimal",
            "primaryPhone": "0771234567", "address": "Colombo",
            "suppliedCategories": [category_key],
        })),
    )
    .await;
    let supplier_key = supplier["key"].as_str().expect("supplier key").to_owned();

    // Product 1: low stock (1 <= 5) AND carries a 3-day shop warranty (ending soon).
    let low_product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Charger {tag}"),
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "minStockThreshold": 5,
            "openingStock": { "quantity": 2, "unitCostCents": 400, "sellingPriceCents": 1000 },
            "warranty": {
                "coverage": { "kind": "limited", "value": 3, "unit": "days" },
                "warrantyType": "shop",
            },
        })),
    )
    .await;
    let low_product_key = low_product["key"]
        .as_str()
        .expect("low product key")
        .to_owned();

    // Product 2: starts at 0 stock (for awaiting quotation), then gets stocked for a second quote.
    let wait_product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Battery {tag}"),
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "warranty": { "coverage": { "kind": "none" } },
        })),
    )
    .await;
    let wait_product_key = wait_product["key"]
        .as_str()
        .expect("wait product key")
        .to_owned();

    let ready_product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Screen {tag}"),
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "warranty": { "coverage": { "kind": "none" } },
        })),
    )
    .await;
    let ready_product_key = ready_product["key"]
        .as_str()
        .expect("ready product key")
        .to_owned();

    let customer = common::register_customer(&app, "Saman Silva", "0779876543").await;

    // Quotations: one awaiting stock, one created out-of-stock then replenished (readyToFill).
    let quote_body = |prod_key: &str, name: &str| {
        json!({
            "customer": { "customerKey": customer },
            "items": [{
                "productKey": prod_key,
                "name": name,
                "sellingPriceCents": 2_500,
                "quantity": 1,
            }],
            "validUntil": day_str(utc_today + Duration::days(10)),
        })
    };
    let quo_wait = send_json(
        &app,
        &admin,
        "POST",
        "/api/quotations",
        Some(quote_body(&wait_product_key, "Battery")),
    )
    .await;
    let quo_wait_key = quo_wait["key"].as_str().expect("quo wait key").to_owned();
    let quo_ready = send_json(
        &app,
        &admin,
        "POST",
        "/api/quotations",
        Some(quote_body(&ready_product_key, "Screen")),
    )
    .await;
    let quo_ready_key = quo_ready["key"].as_str().expect("quo ready key").to_owned();

    // Replenish ready_product so quo_ready becomes readyToFill = true.
    send_json(
        &app,
        &admin,
        "POST",
        "/api/purchase-receipts",
        Some(json!({
            "supplierKey": supplier_key,
            "date": Utc::now().to_rfc3339(),
            "lines": [{
                "productKey": ready_product_key,
                "quantity": 5,
                "lineTotalCents": 5_000,
                "sellingPriceCents": 2_500,
            }],
        })),
    )
    .await;

    // Cash sale of low_product (drops stock 2 -> 1 <= 5, and issues two 3-day warranties:
    // one stays active so `warranties_ending` triggers, the other becomes `slow_claim`).
    let cash_sale = send_json(
        &app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": customer },
            "items": [{
                "productKey": low_product_key,
                "sellingPriceCents": 1_000,
                "quantity": 1,
                "discountCents": 0,
                "sourceType": "retail",
            }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "AllScope Shop" },
        })),
    )
    .await;
    let cash_invoice_key = cash_sale["invoice"]["key"]
        .as_str()
        .expect("cash invoice key")
        .to_owned();
    let ending_product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Cable {tag}"),
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "openingStock": { "quantity": 5, "unitCostCents": 200, "sellingPriceCents": 600 },
            "warranty": {
                "coverage": { "kind": "limited", "value": 3, "unit": "days" },
                "warrantyType": "shop",
            },
        })),
    )
    .await;
    let ending_product_key = ending_product["key"]
        .as_str()
        .expect("ending product key")
        .to_owned();
    send_json(
        &app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": customer },
            "items": [{
                "productKey": ending_product_key,
                "sellingPriceCents": 600,
                "quantity": 1,
                "discountCents": 0,
                "sourceType": "retail",
            }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "AllScope Shop" },
        })),
    )
    .await;

    // Credit sales: one overdue, one due in 3 days (both using ready_product which has 5 in stock).
    let credit_sale = |due: chrono::NaiveDate| {
        json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": customer },
            "items": [{
                "productKey": ready_product_key,
                "sellingPriceCents": 2_500,
                "quantity": 1,
                "discountCents": 0,
                "sourceType": "retail",
            }],
            "payment": {
                "paymentMethod": "credit",
                "advances": [], "isCredit": true,
                "dueDate": day_str(due),
            },
            "shopProfileSnapshot": { "tradingName": "AllScope Shop" },
        })
    };
    let bal_overdue = send_json(
        &app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(credit_sale(utc_today - Duration::days(4))),
    )
    .await;
    let bal_overdue_key = bal_overdue["invoice"]["key"]
        .as_str()
        .expect("overdue inv key")
        .to_owned();
    let bal_due_soon = send_json(
        &app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(credit_sale(utc_today + Duration::days(3))),
    )
    .await;
    let bal_due_soon_key = bal_due_soon["invoice"]["key"]
        .as_str()
        .expect("due soon inv key")
        .to_owned();

    // Warranties: one ending in 3 days (from cash_sale) + claims for slow & overdue supplier return.
    let warranties = send_json(
        &app,
        &admin,
        "GET",
        &format!("/api/warranties?invoiceKey={cash_invoice_key}"),
        None,
    )
    .await;
    let warranty_key = warranties["items"][0]["key"]
        .as_str()
        .expect("warranty key")
        .to_owned();

    let slow_claim = send_json(
        &app,
        &admin,
        "POST",
        "/api/warranty-claims",
        Some(json!({
            "warrantyKey": warranty_key,
            "issueDescription": "Intermittent charging",
            "voidChecks": {
                "screenCracked": false,
                "liquidDamage": false,
                "sealBroken": false,
                "tampered": false,
            },
        })),
    )
    .await;
    let slow_claim_key = slow_claim["key"]
        .as_str()
        .expect("slow claim key")
        .to_owned();

    // Create a second warranty item (non-ending 12-month warranty) for the supplier-return claim.
    let long_product = send_json(
        &app,
        &admin,
        "POST",
        "/api/inventory/products",
        Some(json!({
            "name": format!("Adapter {tag}"),
            "categoryKey": category_key,
            "subcategoryKey": subcategory_key,
            "openingStock": { "quantity": 5, "unitCostCents": 800, "sellingPriceCents": 1500 },
            "warranty": {
                "coverage": { "kind": "limited", "value": 12, "unit": "months" },
                "warrantyType": "shop",
            },
        })),
    )
    .await;
    let long_product_key = long_product["key"]
        .as_str()
        .expect("long product key")
        .to_owned();
    let long_sale = send_json(
        &app,
        &admin,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Nimal" },
            "customer": { "customerKey": customer },
            "items": [{
                "productKey": long_product_key,
                "sellingPriceCents": 1_500,
                "quantity": 1,
                "discountCents": 0,
                "sourceType": "retail",
            }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false },
            "shopProfileSnapshot": { "tradingName": "AllScope Shop" },
        })),
    )
    .await;
    let long_inv_key = long_sale["invoice"]["key"]
        .as_str()
        .expect("long invoice key")
        .to_owned();
    let long_warranties = send_json(
        &app,
        &admin,
        "GET",
        &format!("/api/warranties?invoiceKey={long_inv_key}"),
        None,
    )
    .await;
    let long_warranty_key = long_warranties["items"][0]["key"]
        .as_str()
        .expect("long warranty key")
        .to_owned();
    let rma_claim = send_json(
        &app,
        &admin,
        "POST",
        "/api/warranty-claims",
        Some(json!({
            "warrantyKey": long_warranty_key,
            "issueDescription": "Dead on arrival",
            "voidChecks": {
                "screenCracked": false,
                "liquidDamage": false,
                "sealBroken": false,
                "tampered": false,
            },
        })),
    )
    .await;
    let rma_claim_key = rma_claim["key"].as_str().expect("rma claim key").to_owned();
    send_json(
        &app,
        &admin,
        "POST",
        &format!("/api/warranty-claims/{rma_claim_key}/inspect"),
        Some(json!({ "inspectionNotes": "Confirmed fault" })),
    )
    .await;
    send_json(
        &app,
        &admin,
        "POST",
        &format!("/api/warranty-claims/{rma_claim_key}/supplier/send"),
        Some(json!({
            "supplierKey": supplier_key,
            "expectedBackOn": day_str(today + Duration::days(2)),
        })),
    )
    .await;

    // Backdate slow_claim (12 days ago) and rma_claim's supplier expectedBackOn (3 days ago).
    let Db::Sqlite(pool) = &app.db_handle else {
        panic!("expected sqlite test db");
    };
    sqlx::query("UPDATE warranty_claims SET received_on = ? WHERE key = ?")
        .bind(day_str(today - Duration::days(12)))
        .bind(&slow_claim_key)
        .execute(pool)
        .await
        .expect("backdate slow claim");
    sqlx::query(
        "UPDATE warranty_claims SET supplier = json_set(supplier, '$.expectedBackOn', ?) WHERE key = ?",
    )
    .bind(day_str(today - Duration::days(3)))
    .bind(&rma_claim_key)
    .execute(pool)
    .await
    .expect("backdate rma expectedBackOn");

    // Repairs: one overdue, one ready for pickup, one due in 3 days, one due in 8 days (outside window).
    let make_repair = |model: &str, status: &str, promised: chrono::NaiveDate| {
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "deviceModel": model,
            "issueDescription": "Check",
            "status": status,
            "promisedReadyAt": day_str(promised),
            "items": [{
                "description": "Labor",
                "laborCents": 500,
                "warranty": { "coverage": { "kind": "none" } },
            }],
        })
    };
    let rep_overdue = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(make_repair(
            "Late Phone",
            "in_repair",
            today - Duration::days(2),
        )),
    )
    .await;
    let rep_overdue_key = rep_overdue["key"].as_str().expect("rep overdue").to_owned();
    let rep_ready = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(make_repair(
            "Ready Phone",
            "ready",
            today + Duration::days(15),
        )),
    )
    .await;
    let rep_ready_key = rep_ready["key"].as_str().expect("rep ready").to_owned();
    let rep_due_soon = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(make_repair(
            "Soon Phone",
            "in_repair",
            today + Duration::days(3),
        )),
    )
    .await;
    let rep_due_soon_key = rep_due_soon["key"]
        .as_str()
        .expect("rep due soon")
        .to_owned();
    let rep_later = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(make_repair(
            "Later Phone",
            "in_repair",
            today + Duration::days(8),
        )),
    )
    .await;
    let rep_later_key = rep_later["key"].as_str().expect("rep later").to_owned();

    // 1. `scope=urgent`: only the 4 critical kinds, all 6 all-only totals are 0.
    let (status, urgent_body) =
        get(&app, Some(&admin), "/api/reports/home/urgent?scope=urgent").await;
    assert_eq!(status, StatusCode::OK, "{urgent_body}");
    let urgent_ids = texts(&urgent_body["data"]["items"], "id");
    assert_eq!(urgent_ids.len(), 4, "{urgent_body}");
    assert!(urgent_ids.contains(&format!("job:{rep_overdue_key}").as_str()));
    assert!(urgent_ids.contains(&format!("bal:{bal_overdue_key}").as_str()));
    assert!(urgent_ids.contains(&format!("rma:{rma_claim_key}").as_str()));
    assert!(urgent_ids.contains(&format!("low:{low_product_key}").as_str()));
    let urgent_totals = &urgent_body["data"]["totals"];
    assert_eq!(urgent_totals["jobsOverdue"], 1);
    assert_eq!(urgent_totals["balancesOverdue"], 1);
    assert_eq!(urgent_totals["supplierReturnsOverdue"], 1);
    assert_eq!(urgent_totals["lowStock"], 1);
    assert_eq!(urgent_totals["uncollectedRepairs"], 0);
    assert_eq!(urgent_totals["claimsSlow"], 0);
    assert_eq!(urgent_totals["jobsDueSoon"], 0);
    assert_eq!(urgent_totals["balancesDueSoon"], 0);
    assert_eq!(urgent_totals["quotationsStock"], 0);
    assert_eq!(urgent_totals["warrantiesEnding"], 0);

    // 2. `scope=all`: every single one of the 10 kinds appears with accurate totals & metadata.
    let (status, all_body) = get(&app, Some(&admin), "/api/reports/home/urgent?scope=all").await;
    assert_eq!(status, StatusCode::OK, "{all_body}");
    let all_items = all_body["data"]["items"].as_array().expect("items array");
    let all_ids = texts(&all_body["data"]["items"], "id");
    assert!(all_ids.contains(&format!("job:{rep_overdue_key}").as_str()));
    assert!(all_ids.contains(&format!("bal:{bal_overdue_key}").as_str()));
    assert!(all_ids.contains(&format!("rma:{rma_claim_key}").as_str()));
    assert!(all_ids.contains(&format!("low:{low_product_key}").as_str()));
    assert!(all_ids.contains(&format!("claim:{slow_claim_key}").as_str()));
    assert!(all_ids.contains(&format!("ready:{rep_ready_key}").as_str()));
    assert!(all_ids.contains(&format!("job_due:{rep_due_soon_key}").as_str()));
    assert!(
        !all_ids.contains(&format!("job_due:{rep_later_key}").as_str()),
        "day +8 must not be treated as due soon: {all_body}"
    );
    assert!(all_ids.contains(&format!("bal_due:{bal_due_soon_key}").as_str()));
    assert!(all_ids.contains(&format!("quot:{quo_wait_key}").as_str()));
    assert!(all_ids.contains(&format!("quot:{quo_ready_key}").as_str()));
    assert!(
        all_items
            .iter()
            .any(|item| item["kind"] == "warranties_ending" && item["endingSoonCount"] == 1),
        "{all_body}"
    );

    let find_item = |id: &str| {
        all_items
            .iter()
            .find(|item| item["id"] == id)
            .unwrap_or_else(|| panic!("missing item {id} in {all_body}"))
    };
    assert_eq!(
        find_item(&format!("quot:{quo_wait_key}"))["readyToFill"],
        false
    );
    assert_eq!(
        find_item(&format!("quot:{quo_ready_key}"))["readyToFill"],
        true
    );
    assert_eq!(
        find_item(&format!("job_due:{rep_due_soon_key}"))["daysUntilDue"],
        3
    );
    assert_eq!(
        find_item(&format!("bal_due:{bal_due_soon_key}"))["daysUntilDue"],
        3
    );
    assert!(
        find_item(&format!("claim:{slow_claim_key}"))["daysWaiting"]
            .as_i64()
            .expect("daysWaiting")
            > 0
    );

    let all_totals = &all_body["data"]["totals"];
    assert_eq!(all_totals["jobsOverdue"], 1);
    assert_eq!(all_totals["balancesOverdue"], 1);
    assert_eq!(all_totals["supplierReturnsOverdue"], 1);
    assert_eq!(all_totals["lowStock"], 1);
    assert_eq!(all_totals["uncollectedRepairs"], 1);
    assert_eq!(all_totals["claimsSlow"], 1);
    assert_eq!(all_totals["jobsDueSoon"], 1);
    assert_eq!(all_totals["balancesDueSoon"], 1);
    assert_eq!(all_totals["quotationsStock"], 2);
    assert_eq!(all_totals["warrantiesEnding"], 1);
}
