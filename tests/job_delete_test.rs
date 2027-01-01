//! Deleting a repair or print job, end to end on SQLite and on a throwaway MongoDB database: who
//! may, what is refused, the reason that is kept, the Deleted list, the advance money, and the
//! warranty claim a deleted job is taken off.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::middleware::auth::Claims;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const KINDS: [(&str, &str); 2] = [("repairs", "repair"), ("print-jobs", "print_job")];

async fn send_with(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
    version: Option<i64>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json")
        .header(AUTHORIZATION, format!("Bearer {token}"));
    if let Some(version) = version {
        request = request.header(IF_MATCH, version);
    }
    let request = request
        .body(match body {
            Some(value) => Body::from(value.to_string()),
            None => Body::empty(),
        })
        .expect("the request is well formed");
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
    let json = serde_json::from_slice(&bytes).expect("the body is JSON");
    (status, json)
}

async fn send(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> (StatusCode, Value) {
    send_with(app, method, uri, body, token, None).await
}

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

struct Shop<'a> {
    app: &'a common::TestApp,
    admin: String,
    manager: String,
    staff: String,
    customer: String,
}

impl Shop<'_> {
    async fn open(app: &common::TestApp) -> Shop<'_> {
        simplebash_pos_backend::seeds::admin::seed_admin(&app.db_handle, &app.config.seed_admin)
            .await
            .expect("the admin is seeded");
        let admin = token_for(app, "admin", Role::Admin, "Owner Olivia");
        common::open_shift_as(&app.router, &admin).await;
        Shop {
            app,
            admin,
            manager: token_for(app, "manager_mala", Role::Manager, "Manager Mala"),
            staff: token_for(app, "staff_kamal", Role::Staff, "Cashier Kamal"),
            customer: common::register_customer(app, "Nimal Perera", "0771234567").await,
        }
    }

    /// A ready job with one Rs. 25 line of work.
    async fn job(&self, path: &str) -> Value {
        let warranty = json!({
            "coverage": { "kind": "limited", "value": 3, "unit": "months" }, "warrantyType": "shop",
        });
        let customer = json!({ "customerKey": self.customer });
        let body = if path == "repairs" {
            json!({ "advance": null, "customer": customer, "deviceModel": "Galaxy A55",
                    "issueDescription": "Cracked screen", "status": "ready",
                    "items": [{ "description": "Fix", "laborCents": 2_500, "warranty": warranty }] })
        } else {
            json!({ "advance": null, "customer": customer, "jobType": "mug", "quantity": 1,
                    "status": "ready",
                    "items": [{ "description": "Print", "quantity": 1, "warranty": warranty,
                                "source": { "type": "service", "unitPriceCents": 2_500 } }] })
        };
        ok(
            self.app,
            "POST",
            &format!("/api/{path}"),
            Some(body),
            &self.staff,
        )
        .await
    }

    async fn read(&self, path: &str, key: &str) -> Value {
        ok(
            self.app,
            "GET",
            &format!("/api/{path}/{key}"),
            None,
            &self.staff,
        )
        .await
    }

    /// Deletes the job at the version it has now.
    async fn delete(&self, path: &str, key: &str, body: Value, token: &str) -> (StatusCode, Value) {
        let version = self.read(path, key).await["version"].as_i64();
        let uri = format!("/api/{path}/{key}");
        send_with(self.app, "DELETE", &uri, Some(body), token, version).await
    }

    async fn refused(&self, path: &str, key: &str, body: Value, status: StatusCode, code: &str) {
        let (answered, answer) = self.delete(path, key, body, &self.admin).await;
        assert_eq!(answered, status, "{answer}");
        assert_eq!(answer["code"], code, "{answer}");
        assert!(self.read(path, key).await.get("deletion").is_none());
    }

    async fn deleted_list(&self, query: &str) -> Vec<String> {
        let page = ok(
            self.app,
            "GET",
            &format!("/api/jobs?stage=deleted{query}"),
            None,
            &self.manager,
        )
        .await;
        let keys: Vec<String> = page["jobs"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|row| text(&row["job"]["key"]))
            .collect();
        assert_eq!(page["total"], keys.len(), "{page}");
        keys
    }

    async fn sale(&self, path: &str, key: &str, handover: &str) -> (StatusCode, Value) {
        let source = if path == "repairs" { "repair" } else { "print" };
        send(
            self.app,
            "POST",
            "/api/billing/sales",
            Some(json!({
                "staff": { "cashierName": "Owner Olivia" },
                "customer": { "customerKey": self.customer },
                "items": [{ "quantity": 1, "discountCents": 0, "sourceType": source,
                            "sourceTicketKey": key, "handover": handover }],
                "payment": { "paymentMethod": "cash", "advances": [], "isCredit": false,
                             "amountReceivedCents": 1_000_000 },
                "shopProfileSnapshot": { "tradingName": "Delete Test Shop" },
            })),
            &self.admin,
        )
        .await
    }

    async fn drawer(&self) -> i64 {
        ok(
            self.app,
            "GET",
            "/api/sessions/drawer-state",
            None,
            &self.admin,
        )
        .await["currentBalanceCents"]
            .as_i64()
            .expect("the balance is a number")
    }

    async fn held_for_customer(&self) -> i64 {
        let uri = format!("/api/advances?customerKey={}", self.customer);
        ok(self.app, "GET", &uri, None, &self.admin).await["advances"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|advance| advance["remainingCents"].as_i64().expect("a number"))
            .sum()
    }
}

fn reason(text: &str, held: i64) -> Value {
    json!({ "reason": text, "heldAdvanceCents": held })
}

/// A job without money: who may delete it, what the request needs, and where it shows afterwards.
async fn plain_job(shop: &Shop<'_>) {
    let before = ok(shop.app, "GET", "/api/jobs/stats", None, &shop.admin).await;
    for (path, _) in KINDS {
        let job = shop.job(path).await;
        let key = text(&job["key"]);
        let number = text(&job["ticketNumber"]);
        let uri = format!("/api/{path}/{key}");

        let (status, body) = shop
            .delete(path, &key, reason("Entered twice", 0), &shop.staff)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        shop.refused(
            path,
            &key,
            reason("  ", 0),
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
        )
        .await;
        let long = "x".repeat(201);
        shop.refused(
            path,
            &key,
            reason(&long, 0),
            StatusCode::BAD_REQUEST,
            "VALIDATION_ERROR",
        )
        .await;
        // No version, and an older one.
        let body = Some(reason("Entered twice", 0));
        let (status, answer) = send(shop.app, "DELETE", &uri, body.clone(), &shop.admin).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        let version = job["version"].as_i64().expect("a number");
        let (status, answer) = send_with(
            shop.app,
            "DELETE",
            &uri,
            body,
            &shop.admin,
            Some(version - 1),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["code"], "VERSION_CONFLICT", "{answer}");

        let (status, answer) = shop
            .delete(path, &key, reason("  Entered twice ", 0), &shop.manager)
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let gone = &answer["data"];
        assert_eq!(gone["deletion"]["reason"], "Entered twice");
        assert_eq!(gone["deletion"]["deletedByName"], "Manager Mala");
        assert!(gone["deletion"]["deletedAt"].is_string());
        assert_eq!(gone["status"], "ready", "it keeps the status it had");
        assert_eq!(gone["version"], version + 1);

        // Its own address still opens it; every list leaves it out.
        assert_eq!(shop.read(path, &key).await["deletion"], gone["deletion"]);
        for list in [
            format!("/api/{path}?customerKey={}", shop.customer),
            format!("/api/jobs?customerKey={}", shop.customer),
            "/api/jobs?stage=ready".to_string(),
        ] {
            let page = ok(shop.app, "GET", &list, None, &shop.staff).await;
            assert_eq!(page["total"], 0, "{list}: {page}");
        }

        // The Deleted list, its search, and who may read it.
        assert_eq!(shop.deleted_list("").await[0], key, "last deleted first");
        assert_eq!(
            shop.deleted_list(&format!("&search={number}")).await,
            std::slice::from_ref(&key)
        );
        assert!(
            shop.deleted_list("&search=nothing-like-it")
                .await
                .is_empty()
        );

        // Nothing more can happen to it.
        let (status, answer) = shop
            .delete(path, &key, reason("Again", 0), &shop.admin)
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        let change = Some(json!({ "status": "received" }));
        let (status, answer) = send_with(
            shop.app,
            "PATCH",
            &uri,
            change,
            &shop.admin,
            Some(version + 1),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        let (status, answer) = shop.sale(path, &key, "now").await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    }
    let (status, body) = send(
        shop.app,
        "GET",
        "/api/jobs?stage=deleted",
        None,
        &shop.staff,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let after = ok(shop.app, "GET", "/api/jobs/stats", None, &shop.admin).await;
    assert_eq!(after, before, "a deleted job is in no count");
    assert_eq!(shop.deleted_list("").await.len(), 2);
}

/// Billed and handed-back jobs are refused; voiding the bill makes the job deletable.
async fn billed_job(shop: &Shop<'_>) {
    for (path, _) in KINDS {
        let locked = if path == "repairs" {
            "REPAIR_ITEMS_LOCKED"
        } else {
            "PRINT_JOB_ITEMS_LOCKED"
        };
        let key = text(&shop.job(path).await["key"]);
        let (status, sold) = shop.sale(path, &key, "now").await;
        assert!(status.is_success(), "{sold}");
        let invoice = &sold["data"]["invoice"];
        let (status, answer) = shop
            .delete(path, &key, reason("Mistake", 0), &shop.admin)
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert_eq!(answer["code"], locked, "{answer}");
        assert!(
            text(&answer["message"]).contains(&text(&invoice["invoiceNumber"])),
            "it names the bill: {answer}"
        );
        ok(
            shop.app,
            "POST",
            &format!("/api/billing/invoices/{}/void", text(&invoice["key"])),
            Some(json!({ "reason": "Wrong bill" })),
            &shop.admin,
        )
        .await;
        let (status, answer) = shop
            .delete(path, &key, reason("Mistake", 0), &shop.admin)
            .await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
}

/// Advance money: the person must have seen what is held, and each choice leaves the right money.
async fn job_with_an_advance(shop: &Shop<'_>) {
    for (path, kind) in KINDS {
        for choice in ["leave", "refund", "forfeit"] {
            let job = shop.job(path).await;
            let key = text(&job["key"]);
            let (drawer, held) = (shop.drawer().await, shop.held_for_customer().await);
            let take = |cents: i64| {
                json!({ "customerKey": shop.customer, "amountCents": cents,
                        "paymentMethod": "cash", "job": { "kind": kind, "key": key } })
            };
            let advance = ok(
                shop.app,
                "POST",
                "/api/advances",
                Some(take(1_000)),
                &shop.admin,
            )
            .await;
            assert_eq!(shop.drawer().await, drawer + 1_000);
            shop.refused(
                path,
                &key,
                reason("Mistake", 0),
                StatusCode::CONFLICT,
                "JOB_ADVANCE_CHANGED",
            )
            .await;

            let left = if choice == "leave" {
                1_000
            } else {
                ok(
                    shop.app,
                    "POST",
                    &format!("/api/advances/{}/{choice}", text(&advance["key"])),
                    Some(json!({ "amountCents": 1_000, "reason": "Job deleted" })),
                    &shop.admin,
                )
                .await;
                0
            };
            let (status, answer) = shop
                .delete(path, &key, reason("Mistake", left), &shop.admin)
                .await;
            assert_eq!(status, StatusCode::OK, "{answer}");
            let paid_back = if choice == "refund" { 1_000 } else { 0 };
            assert_eq!(shop.drawer().await, drawer + 1_000 - paid_back, "{choice}");
            assert_eq!(shop.held_for_customer().await, held + left, "{choice}");

            let (status, answer) = send(
                shop.app,
                "POST",
                "/api/advances",
                Some(take(500)),
                &shop.admin,
            )
            .await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
        }
    }
}

/// A warranty claim is freed when the rework or paid job it opened is deleted.
async fn job_from_a_claim(shop: &Shop<'_>) {
    for (path, _) in KINDS {
        let (rework, paid, warranty_job) = if path == "repairs" {
            ("reworkRepairKey", "paidRepairKey", "repairKey")
        } else {
            ("reworkPrintJobKey", "paidPrintJobKey", "printJobKey")
        };
        for (decision, route, link) in [
            ("repair", "rework", rework),
            (
                "reject",
                if path == "repairs" {
                    "paid-repair"
                } else {
                    "paid-print-job"
                },
                paid,
            ),
        ] {
            let original = text(&shop.job(path).await["key"]);
            let (status, sold) = shop.sale(path, &original, "now").await;
            assert!(status.is_success(), "{sold}");
            let warranties = ok(
                shop.app,
                "GET",
                &format!("/api/warranties?{warranty_job}={original}"),
                None,
                &shop.admin,
            )
            .await;
            let claim = ok(
                shop.app,
                "POST",
                "/api/warranty-claims",
                Some(json!({
                    "warrantyKey": warranties["items"][0]["key"],
                    "issueDescription": "Faulty again",
                    "voidChecks": { "screenCracked": false, "liquidDamage": false,
                                    "sealBroken": false, "tampered": false },
                })),
                &shop.admin,
            )
            .await;
            let claim_uri = format!("/api/warranty-claims/{}", text(&claim["key"]));
            for (step, body) in [
                ("inspect", json!({ "inspectionNotes": "Looked at it" })),
                ("decide", json!({ "decision": decision })),
            ] {
                ok(
                    shop.app,
                    "POST",
                    &format!("{claim_uri}/{step}"),
                    Some(body),
                    &shop.admin,
                )
                .await;
            }
            let open_uri = format!("{claim_uri}/{route}");
            let body = (decision == "reject").then(|| json!({}));
            let opened = ok(shop.app, "POST", &open_uri, body.clone(), &shop.admin).await;
            let job_key = text(&opened[link]);
            let number = text(&shop.read(path, &job_key).await["ticketNumber"]);
            let (status, answer) = shop
                .delete(path, &job_key, reason("Opened by mistake", 0), &shop.admin)
                .await;
            assert_eq!(status, StatusCode::OK, "{answer}");

            let freed = ok(shop.app, "GET", &claim_uri, None, &shop.admin).await;
            assert!(!freed.to_string().contains(&job_key), "{freed}");
            let history = ok(
                shop.app,
                "GET",
                &format!("/api/warranties/{}", text(&claim["warrantyKey"])),
                None,
                &shop.admin,
            )
            .await;
            assert!(
                history.to_string().contains(&format!("{number} deleted")),
                "{history}"
            );
            let again = ok(shop.app, "POST", &open_uri, body, &shop.admin).await;
            assert_ne!(text(&again[link]), job_key);

            // Handed back, the second job has to come back to Ready before it can go.
            if decision == "repair" {
                let second = text(&again[link]);
                for status in ["ready", "delivered"] {
                    let version = shop.read(path, &second).await["version"].as_i64();
                    let (answered, body) = send_with(
                        shop.app,
                        "PATCH",
                        &format!("/api/{path}/{second}"),
                        Some(json!({ "status": status })),
                        &shop.admin,
                        version,
                    )
                    .await;
                    assert_eq!(answered, StatusCode::OK, "{body}");
                }
                let (status, answer) = shop
                    .delete(path, &second, reason("Mistake", 0), &shop.admin)
                    .await;
                assert_eq!(status, StatusCode::CONFLICT, "{answer}");
                assert!(text(&answer["message"]).contains("Ready"), "{answer}");
            }
        }
    }
}

/// A job deleted before a reason was asked for stays gone and is not in the Deleted list.
async fn job_deleted_without_a_reason(shop: &Shop<'_>) {
    let key = text(&shop.job("repairs").await["key"]);
    common::mark_job_deleted(shop.app, "repairs", &key).await;
    assert!(!shop.deleted_list("").await.contains(&key));
    let uri = format!("/api/repairs/{key}");
    let (status, body) = send(shop.app, "GET", &uri, None, &shop.admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
}

/// The scenario sends more requests in a second than one person ever would.
fn lift_the_rate_limit() {
    common::set_config_override("RATE_LIMIT_BURST", "1000000");
    common::set_config_override("RATE_LIMIT_REFILL_PER_SEC", "1000000");
}

async fn scenario(app: &common::TestApp) {
    let shop = Shop::open(app).await;
    plain_job(&shop).await;
    billed_job(&shop).await;
    job_with_an_advance(&shop).await;
    job_from_a_claim(&shop).await;
    job_deleted_without_a_reason(&shop).await;
}

#[tokio::test]
async fn job_delete_on_sqlite() {
    lift_the_rate_limit();
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn job_delete_on_mongo() {
    lift_the_rate_limit();
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo().drop().await.ok();
}
