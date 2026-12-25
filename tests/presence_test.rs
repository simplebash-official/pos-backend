// Who is online now: browser heartbeats (`PUT`/`DELETE /api/presence`), desktops known by their
// sync, and the operator snapshot (`GET /api/internal/presence`). Real router in
// `TENANT_MODE=multi` against a real MongoDB (MONGODB_URI) in a throwaway database.

mod common;

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHasher, SaltString};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{DateTime, TimeDelta, Utc};
use common::TestApp;
use mongodb::bson::{Document, doc};
use serde_json::{Value, json};
use simplebash_pos_backend::modules::presence::service::snapshot;
use tower::ServiceExt;
use uuid::Uuid;

const SECRET: &str = "test-provision-secret-0123456789";
const PASSWORD: &str = "correct-horse-1";
const ONLINE_SHOPS: &str = "/api/internal/presence";

async fn send(
    app: &TestApp,
    method: &str,
    uri: &str,
    header: Option<(&str, &str)>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some((name, value)) = header {
        request = request.header(name, value);
    }
    let body = match body {
        Some(json) => {
            request = request.header("content-type", "application/json");
            Body::from(json.to_string())
        }
        None => Body::empty(),
    };
    let request = request.body(body).expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the router answers");
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the body is readable");
    // No body (204) and axum's plain-text refusal of a malformed body are both read as `Null`.
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

struct Shop {
    tenant: String,
    /// `Bearer <token>` of the shop's owner.
    owner: String,
}

/// Without `ensure_indexes`: it would create every collection of the app, and the shared test
/// cluster holds only so many. The index specs have their own unit tests.
async fn spawn() -> TestApp {
    common::spawn_app_multi_tenant_with_secret(Some(SECRET)).await
}

async fn open_shop(app: &TestApp, code: &str, name: &str) -> Shop {
    let tenant = format!("tnt_{}", &Uuid::new_v4().simple().to_string()[..16]);
    let hash = Argon2::default()
        .hash_password(PASSWORD.as_bytes(), &SaltString::generate(&mut OsRng))
        .expect("the password hashes")
        .to_string();
    let (status, body) = send(
        app,
        "POST",
        "/api/internal/provision",
        Some(("x-provision-secret", SECRET)),
        Some(json!({
            "tenantId": tenant, "shopCode": code, "name": name,
            "owner": { "username": "admin", "name": "Ann", "passwordHash": hash },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        app,
        "POST",
        "/api/auth/login",
        None,
        Some(json!({ "username": "admin", "password": PASSWORD, "shopCode": code })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = body["data"]["token"].as_str().expect("a token");
    Shop {
        tenant,
        owner: format!("Bearer {token}"),
    }
}

async fn beat(app: &TestApp, bearer: &str, tab: Uuid, visible: bool) -> StatusCode {
    let body = Some(json!({ "tabId": tab, "visible": visible }));
    let auth = Some(("authorization", bearer));
    send(app, "PUT", "/api/presence", auth, body).await.0
}

async fn leave(app: &TestApp, bearer: &str, tab: Uuid) -> StatusCode {
    let auth = Some(("authorization", bearer));
    send(app, "DELETE", &format!("/api/presence/{tab}"), auth, None)
        .await
        .0
}

async fn online(app: &TestApp) -> Value {
    let secret = Some(("x-provision-secret", SECRET));
    let (status, body) = send(app, "GET", ONLINE_SHOPS, secret, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    body["data"].clone()
}

#[tokio::test]
async fn tabs_of_one_person_are_merged_and_a_closed_tab_is_gone_at_once() {
    let app = spawn().await;
    let ann = open_shop(&app, "ann-s-phones", "Ann's Phones").await;
    let bob = open_shop(&app, "bob-repairs", "Bob Repairs").await;
    let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
    assert_eq!(online(&app).await["shops"], json!([]), "nobody yet");

    assert_eq!(
        beat(&app, &ann.owner, first, true).await,
        StatusCode::NO_CONTENT
    );
    beat(&app, &ann.owner, second, false).await;
    let seen = online(&app).await;
    assert_eq!(seen["onlineWindowSecs"], 150);
    let shops = seen["shops"].as_array().expect("a list");
    assert_eq!(shops.len(), 1, "an idle shop is not listed: {seen}");
    assert_eq!(shops[0]["tenantId"], ann.tenant);
    assert_eq!(shops[0]["shopCode"], "ann-s-phones");
    assert_eq!(shops[0]["name"], "Ann's Phones");
    assert_eq!(shops[0]["desktops"], json!([]));
    let users = shops[0]["webUsers"].as_array().expect("a list");
    assert_eq!(users.len(), 1, "two tabs, one person: {seen}");
    assert_eq!(users[0]["name"], "Ann");
    assert_eq!(users[0]["username"], "admin");
    assert_eq!(users[0]["role"], "admin");
    assert_eq!(users[0]["onScreen"], true);

    // The visible tab is hidden: only background tabs are left.
    beat(&app, &ann.owner, first, false).await;
    let seen = online(&app).await;
    assert_eq!(seen["shops"][0]["webUsers"][0]["onScreen"], false);

    // One shop can neither remove nor take over another shop's tab.
    assert_eq!(leave(&app, &bob.owner, first).await, StatusCode::NO_CONTENT);
    beat(&app, &bob.owner, first, true).await;
    let seen = online(&app).await;
    assert_eq!(seen["shops"][0]["tenantId"], ann.tenant, "{seen}");
    assert_eq!(seen["shops"][1]["tenantId"], bob.tenant, "{seen}");

    for (shop, tab) in [(&bob, first), (&ann, first), (&ann, second)] {
        leave(&app, &shop.owner, tab).await;
    }
    assert_eq!(online(&app).await["shops"], json!([]));
    assert_eq!(
        leave(&app, &ann.owner, second).await,
        StatusCode::NO_CONTENT,
        "leaving twice is harmless"
    );
    let _ = app.mongo().drop().await;
}

#[tokio::test]
async fn silence_past_the_window_means_offline() {
    let app = spawn().await;
    let ann = open_shop(&app, "ann-s-phones", "Ann's Phones").await;
    beat(&app, &ann.owner, Uuid::new_v4(), true).await;
    let device = common::registered_device_token(&app, &ann.tenant, "dev_1").await;
    let auth = format!("Bearer {device}");
    let pull = "/api/sync/pull?since=0";
    let (status, body) = send(&app, "GET", pull, Some(("authorization", &auth)), None).await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let seen_at: DateTime<Utc> = Utc::now();
    let stamp = mongodb::bson::DateTime::from_chrono(seen_at);
    for (collection, field) in [
        ("web_presence", "last_seen_at"),
        ("sync_device_state", "last_seen"),
    ] {
        let updated = app
            .mongo()
            .collection::<Document>(collection)
            .update_many(doc! {}, doc! { "$set": { field: stamp } })
            .await
            .expect("the stamp is set");
        assert_eq!(updated.matched_count, 1, "{collection}");
    }
    let shops_after = |secs: i64| {
        let db = app.db_handle.clone();
        async move {
            let now = seen_at + TimeDelta::seconds(secs);
            snapshot(&db, now).await.expect("a snapshot").shops
        }
    };
    let shops = shops_after(149).await;
    assert_eq!(shops.len(), 1);
    assert_eq!(shops[0].web_users.len(), 1);
    assert_eq!(shops[0].desktops[0].device_id, "dev_1");
    assert!(shops_after(151).await.is_empty());

    // A revoked desktop is not online however recently it was heard from.
    app.mongo()
        .collection::<Document>("sync_device_state")
        .update_one(
            doc! { "device_id": "dev_1" },
            doc! { "$set": { "revoked": true } },
        )
        .await
        .expect("the device is revoked");
    assert!(shops_after(1).await[0].desktops.is_empty());
    let _ = app.mongo().drop().await;
}

#[tokio::test]
async fn only_web_sessions_beat_and_only_the_secret_reads() {
    let app = spawn().await;
    let ann = open_shop(&app, "ann-s-phones", "Ann's Phones").await;
    let tab = Uuid::new_v4();

    let device = common::mint_device_token(&app.config, &ann.tenant, "dev_1");
    let device = format!("Bearer {device}");
    assert_eq!(beat(&app, &device, tab, true).await, StatusCode::FORBIDDEN);
    assert_eq!(leave(&app, &device, tab).await, StatusCode::FORBIDDEN);
    let body = Some(json!({ "tabId": tab, "visible": true }));
    let (status, _) = send(&app, "PUT", "/api/presence", None, body).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let auth = Some(("authorization", ann.owner.as_str()));
    for body in [
        json!({ "tabId": "not-a-uuid", "visible": true }),
        json!({ "tabId": tab }),
        json!({ "visible": true }),
    ] {
        let (status, _) = send(&app, "PUT", "/api/presence", auth, Some(body.clone())).await;
        assert!(status.is_client_error(), "{body}: {status}");
    }

    for header in [
        None,
        Some(("x-provision-secret", "wrong-secret-0123456789")),
        auth,
    ] {
        let (status, _) = send(&app, "GET", ONLINE_SHOPS, header, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{header:?}");
    }
    assert_eq!(online(&app).await["shops"], json!([]), "nothing was stored");
    let _ = app.mongo().drop().await;
}

#[tokio::test]
async fn a_single_shop_install_keeps_no_presence() {
    let app = common::spawn_app_sqlite().await;
    let token = common::mint_token(&app.config, None, &[]);
    let bearer = format!("Bearer {token}");
    let tab = Uuid::new_v4();
    assert_eq!(beat(&app, &bearer, tab, true).await, StatusCode::NOT_FOUND);
    assert_eq!(leave(&app, &bearer, tab).await, StatusCode::NOT_FOUND);
    let (status, _) = send(&app, "GET", ONLINE_SHOPS, None, None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
