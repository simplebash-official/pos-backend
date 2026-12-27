//! Voiding the bill of a repair or print job, end to end on SQLite and on a throwaway MongoDB
//! database: every stock part the bill took goes back to its batch exactly once (price tiers
//! shared with other lines of the same bill, and serial numbers), a handed-back job is ready for
//! pickup again and can be billed again, other statuses are kept, and a deleted job's parts come
//! back too.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::middleware::auth::Claims;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

async fn send(
    app: &common::TestApp,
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
    let request = common::on_loaded_job(&app.router, request).await;
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body reads");
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("the body is JSON")
    };
    (status, json)
}

/// Sends a request that must succeed, and returns its `data`.
async fn ok(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> Value {
    let (status, answer) = send(app, method, uri, body, token).await;
    assert!(status.is_success(), "{method} {uri}: {status} {answer}");
    answer["data"].clone()
}

fn token_for(app: &common::TestApp, user: &str, role: Role, name: &str) -> String {
    let claims = Claims {
        sub: user.to_string(),
        exp: 9_999_999_999,
        role: Some(role),
        permissions: roles::default_permissions(role)
            .iter()
            .map(|p| p.to_string())
            .collect(),
        tid: None,
        scope: None,
        did: None,
        name: Some(name.to_string()),
        pwv: None,
    };
    jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &claims,
        &jsonwebtoken::EncodingKey::from_secret(app.config.jwt_secret.as_bytes()),
    )
    .expect("the token encodes")
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn months(value: u32) -> Value {
    json!({ "coverage": { "kind": "limited", "value": value, "unit": "months" }, "warrantyType": "shop" })
}

/// The price every screen in stock sells at.
const SCREEN_PRICE_CENTS: i64 = 12_000;

struct Shop {
    admin: String,
    staff: String,
    customer: String,
    /// Key and id of a product sold by price tier: 6 in stock.
    screen: (String, String),
    /// Key and id of a product with serial numbers: both units in stock.
    battery: (String, String),
    cells: [String; 2],
}

impl Shop {
    async fn open(app: &common::TestApp) -> Shop {
        simplebash_pos_backend::seeds::admin::seed_admin(&app.db_handle, &app.config.seed_admin)
            .await
            .expect("the admin is seeded");
        let admin = token_for(app, "admin", Role::Admin, "Owner Olivia");
        common::open_shift_as(&app.router, &admin).await;
        let staff = token_for(app, "staff_kamal", Role::Staff, "Cashier Kamal");
        common::open_shift_as(&app.router, &staff).await;
        let customer = common::register_customer(app, "Nimal Perera", "0771234567").await;
        let category = ok(
            app,
            "POST",
            "/api/inventory/categories",
            Some(json!({
                "name": format!("Parts {}", uuid::Uuid::new_v4()), "icon": "Box", "color": "blue",
                "subcategories": ["Spares"],
            })),
            &admin,
        )
        .await;
        let base = |name: &str| {
            json!({
                "name": format!("{name} {}", &uuid::Uuid::new_v4().simple().to_string()[..6]),
                "categoryKey": category["key"],
                "subcategoryKey": category["subcategories"][0]["key"],
                "minStockThreshold": 1,
                "warranty": months(1),
            })
        };
        let mut screen_body = base("Screen");
        screen_body["openingStock"] = json!({
            "quantity": 6, "unitCostCents": 4_000, "sellingPriceCents": SCREEN_PRICE_CENTS,
        });
        let screen = ok(
            app,
            "POST",
            "/api/inventory/products",
            Some(screen_body),
            &admin,
        )
        .await;
        let mut battery_body = base("Battery");
        battery_body["isSerialized"] = json!(true);
        let battery = ok(
            app,
            "POST",
            "/api/inventory/products",
            Some(battery_body),
            &admin,
        )
        .await;
        let supplier = ok(
            app,
            "POST",
            "/api/suppliers",
            Some(json!({
                "name": format!("Supplier {}", uuid::Uuid::new_v4()), "contactPerson": "Jane",
                "primaryPhone": "+94770000001", "address": "Colombo",
                "suppliedCategories": ["Parts"],
            })),
            &admin,
        )
        .await;
        let tag = uuid::Uuid::new_v4().simple().to_string();
        let cells = [format!("BAT{}0", &tag[..10]), format!("BAT{}1", &tag[..10])];
        ok(
            app,
            "POST",
            "/api/purchase-receipts",
            Some(json!({
                "supplierKey": supplier["key"],
                "date": chrono::Utc::now().to_rfc3339(),
                "lines": [{
                    "productKey": battery["key"], "quantity": 2, "lineTotalCents": 4_000,
                    "sellingPriceCents": 6_000, "serialNumbers": cells,
                }],
            })),
            &admin,
        )
        .await;
        Shop {
            admin,
            staff,
            customer,
            screen: (text(&screen["key"]), text(&screen["id"])),
            battery: (text(&battery["key"]), text(&battery["id"])),
            cells,
        }
    }

    /// A ready repair job: a covered screen from stock and, when named, a covered battery.
    async fn repair(&self, app: &common::TestApp, cell: Option<&str>) -> String {
        let mut items = vec![json!({
            "description": "Replace screen", "laborCents": 2_500, "warranty": months(3),
            "part": { "source": "stock", "productKey": self.screen.0,
                      "sellingPriceCents": SCREEN_PRICE_CENTS },
        })];
        if let Some(serial) = cell {
            items.push(json!({
                "description": "Replace battery", "laborCents": 1_000, "warranty": months(3),
                "part": { "source": "stock", "productKey": self.battery.0,
                          "serialNumber": serial },
            }));
        }
        let created = ok(
            app,
            "POST",
            "/api/repairs",
            Some(json!({
                "advance": null, "customer": { "customerKey": self.customer },
                "deviceModel": "Galaxy A55",
                "issueDescription": "Cracked screen",
                "status": "ready",
                "items": items,
            })),
            &self.staff,
        )
        .await;
        text(&created["key"])
    }

    /// A ready print job using two screens from the same price tier.
    async fn print_job(&self, app: &common::TestApp) -> String {
        let created = ok(
            app,
            "POST",
            "/api/print-jobs",
            Some(json!({
                "advance": null, "customer": { "customerKey": self.customer },
                "jobType": "mug", "quantity": 2, "status": "ready",
                "items": [{ "description": "Printed panel", "quantity": 2,
                    "warranty": { "coverage": { "kind": "none" } },
                    "source": { "type": "stock", "productKey": self.screen.0,
                                "sellingPriceCents": SCREEN_PRICE_CENTS } }],
            })),
            &self.staff,
        )
        .await;
        text(&created["key"])
    }

    /// Sells the lines for cash and returns the invoice's key.
    async fn bill(&self, app: &common::TestApp, lines: Value) -> String {
        let sold = ok(
            app,
            "POST",
            "/api/billing/sales",
            Some(json!({
                "staff": { "cashierName": "Cashier Kamal" },
                "customer": { "customerKey": self.customer },
                "items": lines,
                "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false,
                             "amountReceivedCents": 10_000_000 },
                "shopProfileSnapshot": { "tradingName": "Void Test Shop" },
            })),
            &self.staff,
        )
        .await;
        assert_eq!(sold["warnings"], json!([]), "{sold}");
        text(&sold["invoice"]["key"])
    }

    /// Voids the invoice, which must undo everything without a warning.
    async fn void(&self, app: &common::TestApp, invoice_key: &str) {
        let (status, body) = send(
            app,
            "POST",
            &format!("/api/billing/invoices/{invoice_key}/void"),
            Some(json!({ "reason": "Entered by mistake" })),
            &self.admin,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        // The route says what could not be undone in its message.
        assert_eq!(body["message"], "Invoice voided successfully", "{body}");
    }

    async fn job(&self, app: &common::TestApp, path: &str, key: &str) -> Value {
        ok(app, "GET", &format!("/api/{path}/{key}"), None, &self.staff).await
    }

    /// Units of the screen and of the battery in stock.
    async fn stock(&self, app: &common::TestApp) -> (i64, i64) {
        let mut counts = Vec::new();
        for product in [&self.screen, &self.battery] {
            let found = ok(
                app,
                "GET",
                &format!("/api/inventory/products/{}", product.1),
                None,
                &self.staff,
            )
            .await;
            counts.push(found["stockQuantity"].as_i64().expect("a number"));
        }
        (counts[0], counts[1])
    }

    /// Whether the unit can be scanned and sold.
    async fn serial_in_stock(&self, app: &common::TestApp, serial: &str) -> bool {
        let (status, body) = send(
            app,
            "GET",
            &format!("/api/inventory/serials/by-number/{serial}"),
            None,
            &self.staff,
        )
        .await;
        match status {
            StatusCode::OK => true,
            StatusCode::CONFLICT => false,
            other => panic!("unexpected {other}: {body}"),
        }
    }

    /// The states of every warranty the repair job was ever given, sorted.
    async fn warranty_states(&self, app: &common::TestApp, repair_key: &str) -> Vec<String> {
        let found = ok(
            app,
            "GET",
            &format!("/api/warranties?repairKey={repair_key}"),
            None,
            &self.staff,
        )
        .await;
        let mut states: Vec<String> = found["items"]
            .as_array()
            .expect("an array")
            .iter()
            .map(|warranty| text(&warranty["state"]))
            .collect();
        states.sort();
        states
    }
}

fn ticket(ticket_type: &str, key: &str, handover: &str) -> Value {
    json!({ "quantity": 1, "discountCents": 0, "sourceType": ticket_type,
            "sourceTicketKey": key, "handover": handover })
}

/// One bill with a repair, a print job and a retail line, two of them from the same price tier.
async fn voiding_returns_parts_and_reopens_jobs(app: &common::TestApp, shop: &Shop) {
    let cell = shop.cells[0].as_str();
    let repair = shop.repair(app, Some(cell)).await;
    let print = shop.print_job(app).await;
    let retail = json!({ "productKey": shop.screen.0, "sellingPriceCents": SCREEN_PRICE_CENTS,
                         "quantity": 1, "discountCents": 0, "sourceType": "retail" });
    let invoice = shop
        .bill(
            app,
            json!([
                ticket("repair", &repair, "now"),
                ticket("print", &print, "later"),
                retail,
            ]),
        )
        .await;
    assert_eq!(shop.stock(app).await, (2, 1));
    assert!(!shop.serial_in_stock(app, cell).await);

    shop.void(app, &invoice).await;
    assert_eq!(
        shop.stock(app).await,
        (6, 2),
        "every unit is back, once each"
    );
    assert!(shop.serial_in_stock(app, cell).await);
    for (path, key) in [("repairs", &repair), ("print-jobs", &print)] {
        let job = shop.job(app, path, key).await;
        assert_eq!(job["status"], "ready", "{job}");
        assert!(job.get("deliveredAt").is_none(), "{job}");
        assert!(job.get("billedInvoiceKey").is_none(), "{job}");
        assert!(job.get("billedInvoiceNumber").is_none(), "{job}");
    }
    assert_eq!(shop.warranty_states(app, &repair).await, ["void", "void"]);

    // Billed again: the parts leave once, and the job gets one new set of warranties.
    let again = shop
        .bill(
            app,
            json!([
                ticket("repair", &repair, "now"),
                ticket("print", &print, "now")
            ]),
        )
        .await;
    assert_eq!(shop.stock(app).await, (3, 1));
    assert!(!shop.serial_in_stock(app, cell).await);
    assert_eq!(
        shop.warranty_states(app, &repair).await,
        ["active", "active", "void", "void"]
    );
    assert_eq!(
        shop.job(app, "repairs", &repair).await["billedInvoiceKey"],
        again.as_str()
    );

    // Voiding the second bill returns only what it took.
    shop.void(app, &again).await;
    assert_eq!(shop.stock(app).await, (6, 2));
}

/// A job deleted after it was billed no longer exists to ask, so its bill says what it took.
async fn voiding_returns_the_parts_of_a_deleted_job(app: &common::TestApp, shop: &Shop) {
    let cell = shop.cells[1].as_str();
    let repair = shop.repair(app, Some(cell)).await;
    let invoice = shop
        .bill(app, json!([ticket("repair", &repair, "now")]))
        .await;
    assert_eq!(shop.stock(app).await, (5, 1));
    ok(
        app,
        "DELETE",
        &format!("/api/repairs/{repair}"),
        None,
        &shop.admin,
    )
    .await;

    shop.void(app, &invoice).await;
    assert_eq!(shop.stock(app).await, (6, 2));
    assert!(shop.serial_in_stock(app, cell).await);
}

/// Only a handed-back job goes back to ready; a cancelled one stays cancelled.
async fn voiding_keeps_any_other_status(app: &common::TestApp, shop: &Shop) {
    let repair = shop.repair(app, None).await;
    let invoice = shop
        .bill(app, json!([ticket("repair", &repair, "later")]))
        .await;
    ok(
        app,
        "PATCH",
        &format!("/api/repairs/{repair}"),
        Some(json!({ "status": "cancelled" })),
        &shop.staff,
    )
    .await;

    shop.void(app, &invoice).await;
    let job = shop.job(app, "repairs", &repair).await;
    assert_eq!(job["status"], "cancelled", "{job}");
    assert!(job.get("billedInvoiceKey").is_none(), "{job}");
    assert_eq!(shop.stock(app).await, (6, 2));
}

async fn scenario(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    let shop = Shop::open(app).await;
    voiding_returns_parts_and_reopens_jobs(app, &shop).await;
    voiding_returns_the_parts_of_a_deleted_job(app, &shop).await;
    voiding_keeps_any_other_status(app, &shop).await;
}

#[tokio::test]
async fn ticket_void_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn ticket_void_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
