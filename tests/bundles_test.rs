//! Bundles (saved lists of products and quantities), end to end on SQLite and on a throwaway
//! Atlas database: create, list, search, replace, delete, every validation rule, the version
//! check, and who may read or change them.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, IF_MATCH};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const URI: &str = "/api/bundles";

struct Tokens {
    admin: String,
    manager: String,
    staff: String,
}

async fn send(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
    version: Option<i64>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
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
    (
        status,
        serde_json::from_slice(&bytes).expect("the body is JSON"),
    )
}

async fn ok(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
    version: Option<i64>,
) -> Value {
    let (status, answer) = send(app, method, uri, body, Some(token), version).await;
    assert!(status.is_success(), "{method} {uri}: {answer}");
    answer["data"].clone()
}

async fn refused(
    app: &common::TestApp,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
    version: Option<i64>,
    expected: (StatusCode, &str),
) -> Value {
    let (status, answer) = send(app, method, uri, body, Some(token), version).await;
    assert_eq!(status, expected.0, "{method} {uri}: {answer}");
    assert_eq!(answer["code"], expected.1, "{method} {uri}: {answer}");
    answer
}

fn text(value: &Value) -> String {
    value.as_str().expect("the value is a string").to_string()
}

fn bundle(name: &str, items: &[(&str, i64)]) -> Value {
    json!({
        "name": name,
        "items": items
            .iter()
            .map(|(key, quantity)| json!({ "productKey": key, "quantity": quantity }))
            .collect::<Vec<_>>(),
    })
}

struct Products {
    pen: String,
    book: String,
    phone: String,
    copy: String,
    gone: String,
}

async fn make_products(app: &common::TestApp, admin: &str) -> Products {
    let category = ok(
        app,
        "POST",
        "/api/inventory/categories",
        Some(json!({
            "name": "Stationery", "icon": "Box", "color": "blue", "subcategories": ["Desk"],
        })),
        admin,
        None,
    )
    .await;
    let category_key = text(&category["key"]);
    let subcategory_key = text(&category["subcategories"][0]["key"]);
    let make = |name: &str, extra: Value| {
        let mut body = json!({
            "name": name, "categoryKey": category_key, "subcategoryKey": subcategory_key,
            "warranty": { "coverage": { "kind": "none" } },
        });
        for (field, value) in extra.as_object().expect("the extra fields are an object") {
            body[field] = value.clone();
        }
        body
    };
    let bodies = [
        make("Pen", json!({})),
        make("Book", json!({})),
        make("Phone", json!({ "isSerialized": true })),
        make(
            "Photocopy",
            json!({ "isService": true, "servicePriceCents": 500 }),
        ),
        make("Discontinued", json!({})),
    ];
    let mut created = Vec::new();
    for body in bodies {
        let (status, answer) = send(
            app,
            "POST",
            "/api/inventory/products",
            Some(body),
            Some(admin),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
        created.push((text(&answer["data"]["key"]), text(&answer["data"]["id"])));
    }
    // Delete the last one so its key names a product that no longer exists.
    let (gone_key, gone_id) = created[4].clone();
    ok(
        app,
        "DELETE",
        &format!("/api/inventory/products/{gone_id}"),
        None,
        admin,
        Some(1),
    )
    .await;
    Products {
        pen: created[0].0.clone(),
        book: created[1].0.clone(),
        phone: created[2].0.clone(),
        copy: created[3].0.clone(),
        gone: gone_key,
    }
}

const INVALID: (StatusCode, &str) = (StatusCode::BAD_REQUEST, "VALIDATION_ERROR");

async fn scenario(app: &common::TestApp) {
    let token =
        |role| common::mint_token(&app.config, Some(role), roles::default_permissions(role));
    let tokens = Tokens {
        admin: token(Role::Admin),
        manager: token(Role::Manager),
        staff: token(Role::Staff),
    };
    let products = make_products(app, &tokens.admin).await;

    // Nothing is preloaded.
    let list = ok(app, "GET", URI, None, &tokens.staff, None).await;
    assert_eq!(list["total"], 0);

    // Create: a manager saves one; the name is trimmed; a service item is allowed.
    let created = ok(
        app,
        "POST",
        URI,
        Some(bundle(
            "  Exam kit ",
            &[(&products.pen, 2), (&products.copy, 3)],
        )),
        &tokens.manager,
        None,
    )
    .await;
    let key = text(&created["key"]);
    assert!(key.starts_with("bnd_"), "{created}");
    assert_eq!(created["name"], "Exam kit");
    assert_eq!(created["version"], 1);
    assert_eq!(created["items"].as_array().expect("items").len(), 2);

    let second = ok(
        app,
        "POST",
        URI,
        Some(bundle("Back to school", &[(&products.book, 1)])),
        &tokens.admin,
        None,
    )
    .await;
    let second_key = text(&second["key"]);

    // Names are not unique.
    ok(
        app,
        "POST",
        URI,
        Some(bundle("Exam kit", &[(&products.book, 5)])),
        &tokens.admin,
        None,
    )
    .await;

    // List: ordered by name, searchable, paged, and Staff may read.
    let list = ok(app, "GET", URI, None, &tokens.staff, None).await;
    let names: Vec<String> = list["bundles"]
        .as_array()
        .expect("bundles")
        .iter()
        .map(|b| text(&b["name"]))
        .collect();
    assert_eq!(names, ["Back to school", "Exam kit", "Exam kit"]);
    assert_eq!(list["total"], 3);
    let found = ok(
        app,
        "GET",
        &format!("{URI}?search=EXAM"),
        None,
        &tokens.staff,
        None,
    )
    .await;
    assert_eq!(found["total"], 2);
    let page = ok(
        app,
        "GET",
        &format!("{URI}?limit=2&page=2"),
        None,
        &tokens.staff,
        None,
    )
    .await;
    assert_eq!(page["bundles"].as_array().expect("bundles").len(), 1);
    assert_eq!(page["totalPages"], 2);

    // Validation.
    let bad = [
        bundle("", &[(&products.pen, 1)]),
        bundle("   ", &[(&products.pen, 1)]),
        bundle(&"x".repeat(101), &[(&products.pen, 1)]),
        bundle("Empty", &[]),
        bundle("Zero", &[(&products.pen, 0)]),
        bundle("Huge", &[(&products.pen, 10_001)]),
        bundle("Twice", &[(&products.pen, 1), (&products.pen, 2)]),
    ];
    for body in bad {
        refused(
            app,
            "POST",
            URI,
            Some(body.clone()),
            &tokens.admin,
            None,
            INVALID,
        )
        .await;
    }
    refused(
        app,
        "POST",
        URI,
        Some(bundle("Gone", &[(&products.gone, 1)])),
        &tokens.admin,
        None,
        (StatusCode::BAD_REQUEST, "BUNDLE_PRODUCT_NOT_FOUND"),
    )
    .await;
    let answer = refused(
        app,
        "POST",
        URI,
        Some(bundle("Serial", &[(&products.phone, 1)])),
        &tokens.admin,
        None,
        (StatusCode::BAD_REQUEST, "BUNDLE_SERIAL_PRODUCT"),
    )
    .await;
    assert!(text(&answer["message"]).contains("Phone"), "{answer}");

    // Replace: needs If-Match, bumps the version, and a stale one is a 409 with the server copy.
    refused(
        app,
        "PUT",
        &format!("{URI}/{key}"),
        Some(bundle("Exam kit 2", &[(&products.pen, 4)])),
        &tokens.manager,
        None,
        INVALID,
    )
    .await;
    let replaced = ok(
        app,
        "PUT",
        &format!("{URI}/{key}"),
        Some(bundle("Exam kit 2", &[(&products.pen, 4)])),
        &tokens.manager,
        Some(1),
    )
    .await;
    assert_eq!(replaced["version"], 2);
    assert_eq!(
        replaced["items"],
        json!([{ "productKey": products.pen, "quantity": 4 }])
    );
    let conflict = refused(
        app,
        "PUT",
        &format!("{URI}/{key}"),
        Some(bundle("Stale", &[(&products.pen, 1)])),
        &tokens.admin,
        Some(1),
        (StatusCode::CONFLICT, "VERSION_CONFLICT"),
    )
    .await;
    assert_eq!(conflict["details"]["serverVersion"], 2, "{conflict}");
    assert_eq!(conflict["details"]["server"]["name"], "Exam kit 2");
    refused(
        app,
        "PUT",
        &format!("{URI}/bnd_missing"),
        Some(bundle("Nope", &[(&products.pen, 1)])),
        &tokens.admin,
        Some(1),
        (StatusCode::NOT_FOUND, "BUNDLE_NOT_FOUND"),
    )
    .await;

    // Who may do what.
    refused(
        app,
        "POST",
        URI,
        Some(bundle("Staff", &[(&products.pen, 1)])),
        &tokens.staff,
        None,
        (StatusCode::FORBIDDEN, "PERMISSION_DENIED"),
    )
    .await;
    refused(
        app,
        "PUT",
        &format!("{URI}/{key}"),
        Some(bundle("Staff", &[(&products.pen, 1)])),
        &tokens.staff,
        Some(2),
        (StatusCode::FORBIDDEN, "PERMISSION_DENIED"),
    )
    .await;
    refused(
        app,
        "DELETE",
        &format!("{URI}/{key}"),
        None,
        &tokens.staff,
        Some(2),
        (StatusCode::FORBIDDEN, "PERMISSION_DENIED"),
    )
    .await;
    let (status, _) = send(app, "GET", URI, None, None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Delete: needs the current version; then it is gone from the list and cannot be changed.
    refused(
        app,
        "DELETE",
        &format!("{URI}/{second_key}"),
        None,
        &tokens.manager,
        Some(7),
        (StatusCode::CONFLICT, "VERSION_CONFLICT"),
    )
    .await;
    let deleted = ok(
        app,
        "DELETE",
        &format!("{URI}/{second_key}"),
        None,
        &tokens.manager,
        Some(1),
    )
    .await;
    assert_eq!(deleted["version"], 2);
    let list = ok(app, "GET", URI, None, &tokens.staff, None).await;
    assert_eq!(list["total"], 2);
    refused(
        app,
        "DELETE",
        &format!("{URI}/{second_key}"),
        None,
        &tokens.manager,
        Some(2),
        (StatusCode::NOT_FOUND, "BUNDLE_NOT_FOUND"),
    )
    .await;
}

#[tokio::test]
async fn bundles_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    scenario(&app).await;
}

#[tokio::test]
async fn bundles_on_mongo() {
    let app = common::spawn_app_isolated().await;
    scenario(&app).await;
    app.mongo()
        .drop()
        .await
        .expect("the test database is dropped");
}
