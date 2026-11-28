//! The owner deleting their own employee profile on one device: the other device ends up with
//! the profile gone and the Admin account unlinked, and the profile can be made again there.

use serde_json::{Value, json};
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::{CreateUserRequest, Role};
use simplebash_pos_backend::modules::users;

use crate::helpers::{Device, as_pulled};

/// The employee key the device's Admin account is linked to, as stored.
async fn admin_link(device: &Device) -> Option<String> {
    sqlx::query_scalar("SELECT employee_key FROM users WHERE role = 'admin'")
        .fetch_one(device.pool())
        .await
        .expect("there is one admin")
}

/// Sends everything `from` has queued to `to`, as a push followed by a pull would.
async fn hand_over(from: &Device, to: &Device) -> Vec<Value> {
    let changes = as_pulled(&from.drain_outbox().await);
    to.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes })),
    )
    .await;
    changes
}

#[tokio::test]
async fn the_owner_deleting_their_profile_reaches_the_other_device() {
    let a = Device::new().await;
    let b = Device::new().await;
    a.sync("POST", "/api/sync/enable", Some(json!({}))).await;
    users::service::create_user(
        &a.app.db_handle,
        CreateUserRequest {
            name: "Shop Owner".to_string(),
            username: roles::ADMIN_USERNAME.to_string(),
            password: "Password123!".to_string(),
            role: Role::Admin,
            employee_key: None,
            email: None,
        },
    )
    .await
    .expect("the admin account is created");

    let owner = a
        .api(
            "POST",
            "/api/employees/me",
            Some(json!({ "phone": "0771234567" })),
        )
        .await["data"]
        .clone();
    let id = owner["id"].as_str().expect("the profile has an id");
    let key = owner["key"].as_str().expect("the profile has a key");
    hand_over(&a, &b).await;
    assert_eq!(admin_link(&b).await.as_deref(), Some(key));

    a.api("DELETE", &format!("/api/employees/{id}"), None).await;
    assert_eq!(admin_link(&a).await, None);

    let changes = hand_over(&a, &b).await;
    let change = |resource: &str| {
        changes
            .iter()
            .find(|c| c["resource"] == resource)
            .unwrap_or_else(|| panic!("no `{resource}` change in {changes:?}"))
    };
    assert_eq!(change("employees")["op"], "delete");
    assert_eq!(change("users")["op"], "upsert");
    assert!(
        change("users")["payload"]["employeeKey"].is_null(),
        "{changes:?}"
    );

    assert_eq!(admin_link(&b).await, None);
    let deleted_at: Option<String> =
        sqlx::query_scalar("SELECT deleted_at FROM employees WHERE key = ?")
            .bind(key)
            .fetch_one(b.pool())
            .await
            .expect("the profile row stays as a tombstone");
    assert!(deleted_at.is_some());

    let again = b
        .api(
            "POST",
            "/api/employees/me",
            Some(json!({ "phone": "0771234567" })),
        )
        .await;
    assert_eq!(
        admin_link(&b).await.as_deref(),
        again["data"]["key"].as_str()
    );
}
