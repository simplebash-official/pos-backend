//! The shop owner (the Admin) as the person who does a repair or print job: the Admin makes
//! their own employee profile (`POST /employees/me`), is then a normal choice for assignment,
//! never takes a commission (a split on their job is refused, and moving a job to them clears
//! the split it had), and may delete that profile again. Deleting it unlinks the Admin login,
//! and jobs that already name a deleted profile stay savable. The delete rules run on SQLite and
//! on a throwaway Mongo database.

mod common;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::{CreateUserRequest, Role};
use simplebash_pos_backend::modules::users;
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

fn token(app: &common::TestApp, role: Role) -> String {
    common::mint_token(&app.config, Some(role), roles::default_permissions(role))
}

fn repair(customer_key: &str, assignment: Value) -> Value {
    json!({
        "advance": null, "customer": { "customerKey": customer_key },
        "deviceModel": "iPhone 14",
        "issueDescription": "Cracked screen",
        "items": [],
        "assignment": assignment,
    })
}

#[tokio::test]
async fn the_owner_makes_their_own_profile_once_and_takes_no_commission() {
    let app = common::spawn_app_sqlite().await;
    let customer = common::register_customer(&app, "Kasun Silva", "0771000000").await;
    users::service::create_user(
        &app.db_handle,
        CreateUserRequest {
            name: "Mayura Owner".to_string(),
            username: roles::ADMIN_USERNAME.to_string(),
            password: "Password123!".to_string(),
            role: Role::Admin,
            employee_key: None,
            email: None,
        },
    )
    .await
    .expect("the admin account is created");
    let admin = token(&app, Role::Admin);

    // Only the Admin may make it.
    let (status, _) = send(
        &app,
        "POST",
        "/api/employees/me",
        Some(json!({ "phone": "0771234567" })),
        &token(&app, Role::Manager),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // The phone is checked like any employee's.
    let (status, _) = send(
        &app,
        "POST",
        "/api/employees/me",
        Some(json!({ "phone": "" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = send(
        &app,
        "POST",
        "/api/employees/me",
        Some(json!({ "phone": "0771234567" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let owner = body["data"].clone();
    assert_eq!(owner["role"], "owner");
    assert_eq!(owner["name"], "Mayura Owner");
    assert_eq!(owner["login"]["username"], roles::ADMIN_USERNAME);
    let owner_key = owner["key"].as_str().expect("the key is a string");

    // A second profile is refused.
    let (status, body) = send(
        &app,
        "POST",
        "/api/employees/me",
        Some(json!({ "phone": "0771234567" })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "OWNER_PROFILE_EXISTS");

    // A job for the owner with a commission is refused.
    let (status, body) = send(
        &app,
        "POST",
        "/api/repairs",
        Some(repair(
            &customer,
            json!({ "assignedEmployeeId": owner_key, "splitType": "percentage", "splitValue": 20.0 }),
        )),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "OWNER_HAS_NO_COMMISSION");

    // Without one it is saved, under the owner's name.
    let (status, body) = send(
        &app,
        "POST",
        "/api/repairs",
        Some(repair(
            &customer,
            json!({ "assignedEmployeeId": owner_key }),
        )),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["assignedEmployeeName"], "Mayura Owner");
    assert!(body["data"]["splitType"].is_null());

    // Moving a job that had a commission to the owner clears it; a split sent later is refused.
    let (status, technician) = send(
        &app,
        "POST",
        "/api/employees",
        Some(json!({
            "name": "Kamal", "phone": "0779999999", "role": "technician",
            "defaultSplitType": "percentage", "defaultSplitValue": 20.0,
        })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{technician}");
    let (status, job) = send(
        &app,
        "POST",
        "/api/repairs",
        Some(repair(
            &customer,
            json!({
                "assignedEmployeeId": technician["data"]["key"],
                "splitType": "percentage", "splitValue": 20.0,
            }),
        )),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{job}");
    assert_eq!(job["data"]["splitType"], "percentage");
    let job_id = job["data"]["id"].as_str().expect("the job has an id");

    let (status, body) = send(
        &app,
        "PATCH",
        &format!("/api/repairs/{job_id}"),
        Some(json!({ "assignment": { "assignedEmployeeId": owner_key } })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["assignedEmployeeName"], "Mayura Owner");
    assert!(body["data"]["splitType"].is_null(), "{body}");
    assert!(body["data"]["splitValue"].is_null(), "{body}");

    let (status, body) = send(
        &app,
        "PATCH",
        &format!("/api/repairs/{job_id}"),
        Some(json!({ "assignment": { "splitType": "fixed", "splitValue": 500.0 } })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "OWNER_HAS_NO_COMMISSION");

    // Print jobs follow the same rule.
    let print_customer = common::register_customer(&app, "Nadeesha Perera", "0711234567").await;
    let print_job = |assignment: Value| {
        json!({
            "advance": null, "customer": { "customerKey": print_customer },
            "jobType": "t-shirt",
            "quantity": 12,
            "items": [{ "description": "Printing", "quantity": 1,
                    "source": { "type": "service", "unitPriceCents": 240000 },
                    "warranty": { "coverage": { "kind": "none" } } }],
            "assignment": assignment,
        })
    };
    let (status, body) = send(
        &app,
        "POST",
        "/api/print-jobs",
        Some(print_job(
            json!({ "assignedEmployeeId": owner_key, "splitType": "fixed", "splitValue": 100.0 }),
        )),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["code"], "OWNER_HAS_NO_COMMISSION");
    let (status, body) = send(
        &app,
        "POST",
        "/api/print-jobs",
        Some(print_job(json!({ "assignedEmployeeId": owner_key }))),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["assignedEmployeeName"], "Mayura Owner");
}

async fn create_admin(app: &common::TestApp) {
    users::service::create_user(
        &app.db_handle,
        CreateUserRequest {
            name: "Mayura Owner".to_string(),
            username: roles::ADMIN_USERNAME.to_string(),
            password: "Password123!".to_string(),
            role: Role::Admin,
            employee_key: None,
            email: None,
        },
    )
    .await
    .expect("the admin account is created");
}

/// The employee key the Admin account is linked to, as stored.
async fn admin_link(app: &common::TestApp) -> Option<String> {
    users::service::find_admin_document(&app.db_handle)
        .await
        .expect("the users read")
        .expect("there is an admin")
        .employee_key
}

/// Sends a request that must create or change something, and returns the record it answers with.
async fn saved(app: &common::TestApp, method: &str, uri: &str, body: Value, token: &str) -> Value {
    let (status, body) = send(app, method, uri, Some(body), token).await;
    assert!(status.is_success(), "{method} {uri} -> {status}: {body}");
    body["data"].clone()
}

fn text<'a>(record: &'a Value, field: &str) -> &'a str {
    record[field]
        .as_str()
        .unwrap_or_else(|| panic!("`{field}` is missing in {record}"))
}

async fn technician(app: &common::TestApp, name: &str, phone: &str, token: &str) -> Value {
    saved(
        app,
        "POST",
        "/api/employees",
        json!({
            "name": name, "phone": phone, "role": "technician",
            "defaultSplitType": "percentage", "defaultSplitValue": 20.0,
        }),
        token,
    )
    .await
}

async fn the_owner_deletes_their_profile(app: &common::TestApp) {
    let customer = common::register_customer(app, "Kasun Silva", "0771000000").await;
    create_admin(app).await;
    let admin = token(app, Role::Admin);
    let manager = token(app, Role::Manager);

    let owner = saved(
        app,
        "POST",
        "/api/employees/me",
        json!({ "phone": "0771234567" }),
        &admin,
    )
    .await;
    let owner_id = text(&owner, "id");
    let owner_key = text(&owner, "key");
    let owner_uri = format!("/api/employees/{owner_id}");

    let owner_repair = saved(
        app,
        "POST",
        "/api/repairs",
        repair(&customer, json!({ "assignedEmployeeId": owner_key })),
        &admin,
    )
    .await;
    let owner_print = saved(
        app,
        "POST",
        "/api/print-jobs",
        json!({
            "advance": null, "customer": { "customerKey": customer },
            "jobType": "mug",
            "quantity": 1,
            "items": [],
            "assignment": { "assignedEmployeeId": owner_key },
        }),
        &admin,
    )
    .await;

    // A Manager may delete staff, but not the owner's own profile, one at a time or in a batch.
    let (status, body) = send(app, "DELETE", &owner_uri, None, &manager).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "ADMIN_REQUIRED");
    let batch = saved(
        app,
        "DELETE",
        "/api/employees/batch",
        json!({ "ids": [owner_id] }),
        &manager,
    )
    .await;
    assert_eq!(batch["deletedCount"], 0);
    assert_eq!(admin_link(app).await.as_deref(), Some(owner_key));

    // Another person's login still protects their profile, also against the Admin.
    let nimal = technician(app, "Nimal", "0778888888", &admin).await;
    let nimal_key = text(&nimal, "key");
    users::service::create_user(
        &app.db_handle,
        CreateUserRequest {
            name: "Nimal".to_string(),
            username: "nimal".to_string(),
            password: "Password123!".to_string(),
            role: Role::Staff,
            employee_key: Some(nimal_key.to_string()),
            email: None,
        },
    )
    .await
    .expect("the staff account is created");
    let (status, body) = send(
        app,
        "DELETE",
        &format!("/api/employees/{}", text(&nimal, "id")),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["code"], "EMPLOYEE_HAS_LOGIN");

    // The owner deletes their own profile: it is gone and the Admin account no longer names it.
    let (status, body) = send(app, "DELETE", &owner_uri, None, &admin).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(admin_link(app).await, None);
    let (status, body) = send(app, "GET", &owner_uri, None, &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    let (status, body) = send(app, "DELETE", &owner_uri, None, &admin).await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // Jobs that already name the profile are saved as the screen sends them, and keep the name.
    let same_owner = json!({
        "assignedEmployeeId": owner_key, "assignedEmployeeName": "Mayura Owner",
    });
    let repair_uri = format!("/api/repairs/{}", text(&owner_repair, "id"));
    let changed = saved(
        app,
        "PATCH",
        &repair_uri,
        json!({ "issueDescription": "Cracked screen and back", "assignment": same_owner }),
        &admin,
    )
    .await;
    assert_eq!(changed["issueDescription"], "Cracked screen and back");
    assert_eq!(changed["assignedEmployeeId"], owner_key);
    assert_eq!(changed["assignedEmployeeName"], "Mayura Owner");
    assert!(changed["splitType"].is_null(), "{changed}");
    let print_uri = format!("/api/print-jobs/{}", text(&owner_print, "id"));
    let changed = saved(
        app,
        "PATCH",
        &print_uri,
        json!({ "note": "Blue mug", "assignment": same_owner }),
        &admin,
    )
    .await;
    assert_eq!(changed["note"], "Blue mug");
    assert_eq!(changed["assignedEmployeeName"], "Mayura Owner");

    // The deleted profile cannot be given a split, or a job it did not already have.
    for uri in [&repair_uri, &print_uri] {
        let (status, body) = send(
            app,
            "PATCH",
            uri,
            Some(json!({ "assignment": {
                "assignedEmployeeId": owner_key, "splitType": "fixed", "splitValue": 100.0,
            } })),
            &admin,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["code"], "EMPLOYEE_NOT_FOUND");
    }
    let (status, body) = send(
        app,
        "POST",
        "/api/repairs",
        Some(repair(
            &customer,
            json!({ "assignedEmployeeId": owner_key }),
        )),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["code"], "EMPLOYEE_NOT_FOUND");

    // Someone else can take the job over.
    let kamal = technician(app, "Kamal", "0779999999", &admin).await;
    let kamal_key = text(&kamal, "key");
    let kamal_split = json!({
        "assignedEmployeeId": kamal_key, "splitType": "percentage", "splitValue": 20.0,
    });
    let changed = saved(
        app,
        "PATCH",
        &repair_uri,
        json!({ "assignment": kamal_split }),
        &admin,
    )
    .await;
    assert_eq!(changed["assignedEmployeeName"], "Kamal");

    // The same holds for any deleted technician, whose job carries a split.
    let (status, body) = send(
        app,
        "DELETE",
        &format!("/api/employees/{}", text(&kamal, "id")),
        None,
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let changed = saved(
        app,
        "PATCH",
        &repair_uri,
        json!({ "issueDescription": "Back glass only", "assignment": kamal_split }),
        &admin,
    )
    .await;
    assert_eq!(changed["assignedEmployeeName"], "Kamal");
    assert_eq!(changed["splitValue"], 20.0);
    let (status, body) = send(
        app,
        "PATCH",
        &repair_uri,
        Some(json!({ "assignment": {
            "assignedEmployeeId": kamal_key, "splitType": "percentage", "splitValue": 30.0,
        } })),
        &admin,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    // The owner can add themselves again, and remove that profile in a batch.
    let again = saved(
        app,
        "POST",
        "/api/employees/me",
        json!({ "phone": "0771234567" }),
        &admin,
    )
    .await;
    assert_ne!(text(&again, "key"), owner_key);
    assert_eq!(admin_link(app).await.as_deref(), Some(text(&again, "key")));
    let batch = saved(
        app,
        "DELETE",
        "/api/employees/batch",
        json!({ "ids": [text(&again, "id")] }),
        &admin,
    )
    .await;
    assert_eq!(batch["deletedCount"], 1);
    assert_eq!(admin_link(app).await, None);
}

#[tokio::test]
async fn the_owner_deletes_their_profile_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    the_owner_deletes_their_profile(&app).await;
}

#[tokio::test]
async fn the_owner_deletes_their_profile_on_mongo() {
    let app = common::spawn_app_isolated().await;
    the_owner_deletes_their_profile(&app).await;
    app.mongo()
        .drop()
        .await
        .expect("the throwaway database is dropped");
}
