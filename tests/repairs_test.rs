mod common;

use axum::body::Body;

use axum::http::{Request, StatusCode};

use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use mongodb::bson::DateTime as BsonDateTime;
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::id::generate_id;
use simplebash_pos_backend::domain::repairs::{RepairItem, RepairKind};
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::domain::warranties::ProductWarranty;
use simplebash_pos_backend::modules::repairs::model::RepairDocument;
use tower::ServiceExt;

async fn execute(router: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the awaited step succeeds");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("the text is valid JSON")
    };
    (status, json)
}

async fn send(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
    execute(router, request).await
}

async fn send_authed(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
    execute(router, request).await
}

/// The status of a request whose body the server refuses before any handler runs: that answer is
/// plain text, not the JSON envelope the other helpers parse.
async fn post_status(app: &common::TestApp, uri: &str, body: Value, token: &str) -> StatusCode {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::from(body.to_string()))
        .expect("the request is well formed");
    app.router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds")
        .status()
}

fn staff_token(config: &simplebash_pos_backend::core::config::Config) -> String {
    common::mint_token(
        config,
        Some(Role::Staff),
        roles::default_permissions(Role::Staff),
    )
}

fn unprivileged_token(config: &simplebash_pos_backend::core::config::Config) -> String {
    common::mint_token(config, Some(Role::Staff), &[])
}

/// A repair request for a customer registered just for it (named "Kasun Silva", phone
/// `077{phone_suffix}`).
async fn sample_repair_payload(app: &common::TestApp, phone_suffix: &str) -> Value {
    let customer_key =
        common::register_customer(app, "Kasun Silva", &format!("077{phone_suffix}")).await;
    json!({
        "advance": null, "customer": { "customerKey": customer_key },
        "deviceModel": "iPhone 14",
        "issueDescription": "Cracked screen",
        "items": [{ "description": "Replace screen", "laborCents": 850000, "warranty": { "coverage": { "kind": "none" } } }],
    })
}

async fn sample_repair_payload_without_price(app: &common::TestApp, phone_suffix: &str) -> Value {
    let customer_key =
        common::register_customer(app, "Kasun Silva", &format!("077{phone_suffix}")).await;
    json!({
        "advance": null, "customer": { "customerKey": customer_key },
        "deviceModel": "iPhone 14",
        "issueDescription": "Cracked screen",
        "items": [],
    })
}

#[tokio::test]
async fn unauthenticated_requests_are_rejected() {
    let app = common::spawn_app().await;

    let (status, _) = send(&app.router, "GET", "/api/repairs", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let (status, _) = send(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "1234567").await),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn create_without_repairs_write_permission_is_rejected() {
    let app = common::spawn_app().await;
    let token = unprivileged_token(&app.config);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "1111111").await),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "Body: {body}");
    assert_eq!(body["code"], "PERMISSION_DENIED");
}

#[tokio::test]
async fn create_repair_reserves_ticket_number_and_defaults_status_to_received() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "2222222").await),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let data = &body["data"];
    assert_eq!(data["status"], "received");
    assert_eq!(data["customerName"], "Kasun Silva");
    assert_eq!(data["priceCents"], 850000);
    assert_eq!(data["costCents"], 0);
    assert_eq!(data["kind"]["kind"], "standard");
    assert!(
        data["items"][0]["key"]
            .as_str()
            .expect("the value is a string")
            .starts_with("rit_"),
        "an item gets an rit_ key, got {body}"
    );
    assert!(
        data["ticketNumber"]
            .as_str()
            .expect("the value is a string")
            .starts_with("REP-"),
        "ticket number must start with REP-, got {}",
        data["ticketNumber"]
    );
    assert!(
        data["key"]
            .as_str()
            .expect("the value is a string")
            .starts_with("rep_")
    );
    assert!(
        data.get("promisedReadyAt").is_none() || data["promisedReadyAt"].is_null(),
        "no promised date unless one was given"
    );
    assert_eq!(data["isOverdue"], false);
}

#[tokio::test]
async fn repair_promised_ready_at_round_trips_and_drives_is_overdue() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    // Create with a past promised date → job is open, so it reads overdue.
    let mut payload = sample_repair_payload(&app, "2424242").await;
    payload["promisedReadyAt"] = json!("2000-01-01");
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["promisedReadyAt"], "2000-01-01");
    assert_eq!(body["data"]["isOverdue"], true);
    let key = body["data"]["key"]
        .as_str()
        .expect("the value is a string")
        .to_string();

    // A future promised date clears the overdue flag.
    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({ "promisedReadyAt": "2999-12-31" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["promisedReadyAt"], "2999-12-31");
    assert_eq!(body["data"]["isOverdue"], false);

    // Handing back a past-promised job, with its bill, also clears overdue.
    let (_, body) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({ "promisedReadyAt": "2000-01-01", "status": "ready" })),
        &token,
    )
    .await;
    assert_eq!(body["data"]["isOverdue"], true);
    let (status, sold) = send_authed(
        &app.router,
        "POST",
        "/api/billing/sales",
        Some(json!({
            "staff": { "cashierName": "Cashier Kamal" },
            "customer": { "customerKey": body["data"]["customerKey"] },
            "items": [{ "quantity": 1, "discountCents": 0, "sourceType": "repair",
                        "sourceTicketKey": key, "handover": "now" }],
            "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false,
                         "amountReceivedCents": 850000 },
            "shopProfileSnapshot": { "tradingName": "Repair Test Shop" },
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {sold}");
    let (_, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs/{key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(body["data"]["status"], "delivered", "Body: {body}");
    assert_eq!(body["data"]["isOverdue"], false);
}

#[tokio::test]
async fn repair_rejects_malformed_promised_ready_at() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload(&app, "2525252").await;
    payload["promisedReadyAt"] = json!("next tuesday");
    let (status, _) = send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn create_repair_rejects_invalid_status_and_negative_cost() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload(&app, "3333333").await;
    payload["status"] = json!("not-a-real-status");
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
    assert_eq!(body["code"], "INVALID_JOB_STATUS");

    let mut payload = sample_repair_payload(&app, "4444444").await;
    payload["items"][0]["laborCents"] = json!(-100);
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
}

#[tokio::test]
async fn create_repair_without_price_succeeds_while_received_or_diagnosing() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload_without_price(&app, "9111111").await),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let data = &body["data"];
    assert_eq!(data["status"], "received");
    assert_eq!(data["items"], json!([]), "Body: {body}");
    assert_eq!(data["priceCents"], 0);

    let mut payload = sample_repair_payload_without_price(&app, "9111112").await;
    payload["status"] = json!("diagnosing");
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["status"], "diagnosing");
}

#[tokio::test]
async fn create_repair_without_price_rejects_advanced_status() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload_without_price(&app, "9111113").await;
    payload["status"] = json!("ready");
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
    assert_eq!(body["code"], "REPAIR_PRICE_REQUIRED");

    let mut payload = sample_repair_payload_without_price(&app, "9111114").await;
    payload["status"] = json!("delivered");
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
    assert_eq!(body["code"], "REPAIR_PRICE_REQUIRED");
}

#[tokio::test]
async fn update_repair_rejects_status_transition_to_ready_without_price() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let (_, created) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload_without_price(&app, "9111115").await),
        &token,
    )
    .await;
    let key = created["data"]["key"]
        .as_str()
        .expect("the value is a string");

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({ "status": "ready" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "Body: {body}");
    assert_eq!(body["code"], "REPAIR_PRICE_REQUIRED");

    let (status, body) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({ "status": "ready", "items": [{ "description": "Replace screen", "laborCents": 50000, "warranty": { "coverage": { "kind": "none" } } }] })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(body["data"]["status"], "ready");
    assert_eq!(body["data"]["priceCents"], 50000);
}

#[tokio::test]
async fn get_repair_by_id_and_key_and_update_status() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let (_, created) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "5555555").await),
        &token,
    )
    .await;
    let id = created["data"]["id"]
        .as_str()
        .expect("the value is a string");
    let key = created["data"]["key"]
        .as_str()
        .expect("the value is a string");

    let (status, by_id) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs/{id}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_id["data"]["key"], key);

    let (status, by_key) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs/{key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(by_key["data"]["id"], id);

    let (status, updated) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({ "status": "in_repair" })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {updated}");
    assert_eq!(updated["data"]["status"], "in_repair");
    assert_eq!(
        updated["data"]["customerName"], "Kasun Silva",
        "unspecified fields must be left unchanged"
    );
}

/// A unique tag with no digits: the repair search also reads any digits in the query as a
/// ticket number (`REP-000012`), which would match other tests' repairs in a shared database.
fn letters_only_tag() -> String {
    uuid::Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(12)
        .map(|c| {
            char::from(b'a' + u8::try_from(c.to_digit(16).expect("a hex digit")).expect("below 16"))
        })
        .collect()
}

#[tokio::test]
async fn list_repairs_filters_by_search_and_status() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let unique = letters_only_tag();
    let mut payload = sample_repair_payload(&app, "6666666").await;
    payload["customer"]["customerKey"] =
        json!(common::register_customer(&app, &format!("Findable-{unique}"), "0776666666").await);
    send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;

    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs?search=Findable-{unique}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let repairs = body["data"]["repairs"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(repairs.len(), 1, "Body: {body}");
    assert_eq!(repairs[0]["customerName"], format!("Findable-{unique}"));

    let (status, body) = send_authed(
        &app.router,
        "GET",
        "/api/repairs?status=cancelled",
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for repair in body["data"]["repairs"]
        .as_array()
        .expect("the value is an array")
    {
        assert_eq!(repair["status"], "cancelled");
    }
}

#[tokio::test]
async fn list_repairs_filters_by_date_preset() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let unique = letters_only_tag();
    let name = format!("DatePreset-{unique}");
    let now = BsonDateTime::now();
    let yesterday = BsonDateTime::from_chrono(now.to_chrono() - chrono::Duration::days(1));
    seed_repair_with_named(app.mongo(), &name, "received", Some(1000), now).await;
    seed_repair_with_named(app.mongo(), &name, "received", Some(2000), yesterday).await;

    // No datePreset — search alone finds both.
    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs?search={name}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    assert_eq!(
        body["data"]["repairs"]
            .as_array()
            .expect("the value is an array")
            .len(),
        2
    );

    // datePreset=today narrows to just the one created "now".
    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs?search={name}&datePreset=today"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let repairs = body["data"]["repairs"]
        .as_array()
        .expect("the value is an array");
    assert_eq!(repairs.len(), 1, "Body: {body}");
    assert_eq!(repairs[0]["priceCents"], 1000);
}

#[tokio::test]
async fn delete_repair_soft_deletes_and_excludes_from_lists() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let (_, created) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "7777777").await),
        &token,
    )
    .await;
    let key = created["data"]["key"]
        .as_str()
        .expect("the value is a string");

    let (status, _) = send_authed(
        &app.router,
        "DELETE",
        &format!("/api/repairs/{key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs/{key}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "Body: {body}");
    assert_eq!(body["code"], "REPAIR_NOT_FOUND");
}

async fn seed_customer(app: &common::TestApp, phone_suffix: &str) -> (String, String) {
    let token = staff_token(&app.config);
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/customers",
        Some(json!({
            "name": "Real Customer Name",
            "primaryPhone": format!("071{phone_suffix}"),
        })),
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    (
        body["data"]["key"]
            .as_str()
            .expect("the value is a string")
            .to_string(),
        body["data"]["primaryPhone"]
            .as_str()
            .expect("the value is a string")
            .to_string(),
    )
}

#[tokio::test]
async fn create_repair_takes_name_and_phone_from_the_customer_record() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (customer_key, customer_phone) = seed_customer(&app, "8888881").await;

    // The request names only the customer; the ticket carries that record's name and phone.
    let (status, body) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(json!({
            "advance": null, "customer": {
                "customerKey": customer_key,
            },
            "deviceModel": "iPhone 14",
            "issueDescription": "Cracked screen",
            "items": [{ "description": "Replace screen", "laborCents": 850000, "warranty": { "coverage": { "kind": "none" } } }],
        })),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let data = &body["data"];
    assert_eq!(data["customerName"], "Real Customer Name");
    assert_eq!(data["customerPhone"], customer_phone);
}

#[tokio::test]
async fn update_repair_to_another_customer_takes_that_customers_name_and_phone() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);
    let (_, created) = send_authed(
        &app.router,
        "POST",
        "/api/repairs",
        Some(sample_repair_payload(&app, "8888882").await),
        &token,
    )
    .await;
    let key = created["data"]["key"]
        .as_str()
        .expect("the value is a string");

    let (customer_key, customer_phone) = seed_customer(&app, "8888883").await;

    let (status, updated) = send_authed(
        &app.router,
        "PATCH",
        &format!("/api/repairs/{key}"),
        Some(json!({
            "customer": {
                "customerKey": customer_key,
            },
        })),
        &token,
    )
    .await;

    assert_eq!(status, StatusCode::OK, "Body: {updated}");
    assert_eq!(updated["data"]["customerName"], "Real Customer Name");
    assert_eq!(updated["data"]["customerPhone"], customer_phone);
}

/// Inserts a minimal `RepairDocument` directly, bypassing `POST /repairs`,
/// so tests can control `created_at`/`status`/the price
/// precisely. `customer_name` defaults to a fixed placeholder via
/// `seed_repair_with` below when a test doesn't need to scope a search
/// against the shared test DB.
async fn seed_repair_with_named(
    db: &mongodb::Database,
    customer_name: &str,
    status: &str,
    price_cents: Option<i64>,
    created_at: BsonDateTime,
) -> String {
    let key = generate_id("rep");
    db.collection::<RepairDocument>("repairs")
        .insert_one(RepairDocument {
            one_line: None,
            id: None,
            key: key.clone(),
            ticket_number: format!("REP-{}", &key[4..]),
            customer_key: generate_id("cus"),
            customer_name: customer_name.to_string(),
            customer_phone: "0770000000".to_string(),
            device_model: "Test Device".to_string(),
            serial_number: None,
            issue_description: "Stats test seed".to_string(),
            promised_ready_at: None,
            status: status.to_string(),
            kind: RepairKind::Standard,
            items: price_cents
                .map(|price| RepairItem {
                    key: generate_id("rit"),
                    description: "Stats test work".to_string(),
                    labor_cents: price,
                    labor_cost_cents: None,
                    part: None,
                    part_cents: 0,
                    part_cost_cents: 0,
                    discount: None,
                    warranty: ProductWarranty::none(),
                })
                .into_iter()
                .collect(),
            price_cents: price_cents.unwrap_or(0),
            cost_cents: 0,
            assigned_employee_id: None,
            assigned_employee_name: None,
            split_type: None,
            split_value: None,
            billed_invoice_key: None,
            billed_invoice_number: None,
            delivered_at: (status == "delivered").then_some(created_at),
            version: 1,
            created_at,
            updated_at: created_at,
            deleted_at: None,
            updated_by_device: None,
        })
        .await
        .expect("the awaited step succeeds");
    key
}

async fn seed_repair_with(
    db: &mongodb::Database,
    status: &str,
    price_cents: Option<i64>,
    created_at: BsonDateTime,
) -> String {
    seed_repair_with_named(db, "Stats Test Customer", status, price_cents, created_at).await
}

#[tokio::test]
async fn repairs_stats_endpoint_requires_auth() {
    let app = common::spawn_app().await;
    let (status, _) = send(&app.router, "GET", "/api/repairs/stats", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn repairs_stats_endpoint_returns_today_job_count_revenue_pending_count_and_avg_value() {
    // `spawn_app`'s DB is shared across the suite, which every other test
    // tolerates by scoping its own queries — not possible here since the
    // stats endpoint aggregates the WHOLE collection with no filter. So
    // this test connects its own throwaway database, seeds only into that,
    // and calls the service function directly (bypassing HTTP/router
    // entirely) to get exact, uncontaminated numbers.
    // Atlas caps database names at 38 bytes.
    let db_name = format!(
        "jtstats_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..24]
    );
    let db = simplebash_pos_backend::clients::mongo::connect(&common::mongo_uri(), &db_name)
        .await
        .expect("failed to connect to isolated stats test database");

    let now = BsonDateTime::now();
    let yesterday = BsonDateTime::from_chrono(now.to_chrono() - chrono::Duration::days(1));

    // Today: 2 open tickets (received, in_repair — one priceless) + 1
    // delivered (still counts toward today's job count/revenue, but not
    // pending).
    seed_repair_with(&db, "received", Some(5000), now).await;
    seed_repair_with(&db, "in_repair", None, now).await;
    seed_repair_with(&db, "delivered", Some(3000), now).await;
    // Backdated open ticket — must NOT count toward today's job
    // count/revenue, but DOES count toward the all-time pending count.
    seed_repair_with(&db, "diagnosing", Some(2000), yesterday).await;
    // Backdated cancelled ticket — excluded from pending entirely.
    seed_repair_with(&db, "cancelled", Some(1000), yesterday).await;

    let db_handle = simplebash_pos_backend::clients::db::Db::from_mongo(db.clone());
    let stats = simplebash_pos_backend::modules::repairs::service::get_repair_stats(&db_handle)
        .await
        .expect("get_repair_stats should succeed");

    // today_job_count includes all 3 tickets created "now", regardless of status.
    assert_eq!(stats.today_job_count, 3);
    // today_revenue_cents treats the priceless in_repair ticket as 0.
    assert_eq!(stats.today_revenue_cents, 5000 + 3000);
    // pending_job_count = all non-delivered/cancelled tickets, any date:
    // "received" + "in_repair" (today) + "diagnosing" (yesterday) = 3.
    assert_eq!(stats.pending_job_count, 3);
    // Rounded (not truncated) average: 8000 / 3 = 2666.67 -> 2667.
    assert_eq!(stats.avg_job_value_cents, 2667);

    db.drop().await.ok();
}

// ============================================================================
// Employee assignment FK resolution
// ============================================================================

fn admin_token(config: &simplebash_pos_backend::core::config::Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}

async fn create_employee_via_api(router: &axum::Router, token: &str) -> Value {
    let (status, body) = send_authed(
        router,
        "POST",
        "/api/employees",
        Some(json!({
            "name": format!("Test Technician {}", uuid::Uuid::new_v4()),
            "phone": "0771234567",
            "role": "technician",
            "defaultSplitType": "percentage",
            "defaultSplitValue": 20.0,
        })),
        token,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["data"].clone()
}

#[tokio::test]
async fn create_repair_with_valid_assigned_employee_id_resolves_name() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);
    let employee = create_employee_via_api(&app.router, &admin).await;
    let employee_key = employee["key"].as_str().expect("the value is a string");

    let mut payload = sample_repair_payload(&app, "9990001").await;
    payload["assignment"] = json!({
        "assignedEmployeeId": employee_key,
        // A client-sent name must never be trusted once the id resolves.
        "assignedEmployeeName": "Someone Else Entirely",
        "splitType": "percentage",
        "splitValue": 20.0,
    });

    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["assignedEmployeeId"], employee_key);
    assert_eq!(body["data"]["assignedEmployeeName"], employee["name"]);
}

#[tokio::test]
async fn create_repair_with_unknown_assigned_employee_id_is_not_found() {
    let app = common::spawn_app().await;
    let admin = admin_token(&app.config);

    let mut payload = sample_repair_payload(&app, "9990002").await;
    payload["assignment"] = json!({ "assignedEmployeeId": "emp_does_not_exist" });

    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "EMPLOYEE_NOT_FOUND");
}

#[tokio::test]
async fn create_repair_without_a_customer_is_rejected() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload(&app, "9990003").await;
    payload
        .as_object_mut()
        .expect("the payload is an object")
        .remove("customer");
    let status = post_status(&app, "/api/repairs", payload, &token).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn create_repair_with_typed_name_and_phone_instead_of_a_customer_key_is_rejected() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload(&app, "9990004").await;
    payload["customer"] = json!({
        "customerName": "Kasun Silva",
        "customerPhone": "0779990004"
    });
    let status = post_status(&app, "/api/repairs", payload, &token).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn create_repair_for_an_unknown_customer_is_not_found() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let mut payload = sample_repair_payload(&app, "9990006").await;
    payload["customer"] = json!({ "customerKey": generate_id("cus") });
    let (status, body) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "Body: {body}");
}

#[tokio::test]
async fn search_repairs_by_customer_phone() {
    let app = common::spawn_app().await;
    let token = staff_token(&app.config);

    let unique_phone = "0719876543";
    let mut payload = sample_repair_payload(&app, "9990005").await;
    payload["customer"] = json!({
        "customerKey": common::register_customer(&app, "Phone Search Target", unique_phone).await
    });
    let (status, created) =
        send_authed(&app.router, "POST", "/api/repairs", Some(payload), &token).await;
    assert_eq!(status, StatusCode::OK, "Body: {created}");
    let key = created["data"]["key"].as_str().expect("key is string");

    let (status, body) = send_authed(
        &app.router,
        "GET",
        &format!("/api/repairs?search={unique_phone}"),
        None,
        &token,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let repairs = body["data"]["repairs"].as_array().expect("array");
    assert!(
        repairs.iter().any(|r| r["key"] == key),
        "created repair must be found when searching by phone number"
    );
}
