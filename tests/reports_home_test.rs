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
    "/api/reports/home/urgent",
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

    let (_, body) = get(&app, Some(&admin), "/api/reports/home/urgent").await;
    assert_eq!(data(&body)["items"], serde_json::json!([]));
    assert_eq!(data(&body)["totals"]["jobsOverdue"], 0);
    assert_eq!(data(&body)["totals"]["lowStock"], 0);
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
            "payment": { "paymentMethod": "cash", "isCredit": false },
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
    let repair = send_json(
        &app,
        &admin,
        "POST",
        "/api/repairs",
        Some(json!({
            "customer": { "customerKey": customer }, "deviceModel": "Phone",
            "issueDescription": "Broken", "status": "ready", "promisedReadyAt": "2020-01-01",
            "items": [{ "description": "Fix", "laborCents": 500,
                        "warranty": { "coverage": { "kind": "none" } } }],
        })),
    )
    .await;
    let repair_key = repair["key"].as_str().expect("repair key").to_owned();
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
    assert_eq!(body["data"]["repairsToday"], 1);

    // Movers: two units sold, eight left on the shelf.
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/movers").await;
    let movers = body["data"]["movers"].as_array().expect("movers");
    assert_eq!(movers.len(), 1, "{body}");
    assert_eq!(movers[0]["unitsSold"], 2);
    assert_eq!(movers[0]["revenueCents"], 600);
    assert_eq!(movers[0]["stockQuantity"], 8);
    assert_eq!(movers[0]["alertLevel"], 9);

    // Pipeline, technicians and urgent agree on the one late, unassigned job.
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/pipeline").await;
    assert_eq!(body["data"]["repairs"]["open"], 1, "{body}");
    assert_eq!(body["data"]["repairs"]["overdue"], 1);
    assert_eq!(body["data"]["jobs"][0]["key"], repair_key);
    assert!(
        body["data"]["jobs"][0]["daysLate"]
            .as_i64()
            .expect("days late")
            > 0
    );
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/technicians").await;
    assert_eq!(body["data"]["unassignedOpen"], 1);
    let (_, body) = get(&app, Some(&admin), "/api/reports/home/urgent").await;
    let ids = texts(&body["data"]["items"], "id");
    assert!(
        ids.contains(&format!("job:{repair_key}").as_str()),
        "{body}"
    );
    assert!(
        ids.contains(&format!("low:{product_key}").as_str()),
        "{body}"
    );
    assert_eq!(body["data"]["totals"]["jobsOverdue"], 1);
    assert_eq!(body["data"]["totals"]["lowStock"], 1);
}
