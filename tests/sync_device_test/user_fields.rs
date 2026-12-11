//! A login's email and preferences travel with it: neither the device that receives a user
//! change nor the one that gets a later edit back may lose them.

use jsonwebtoken::{EncodingKey, Header, encode};
use serde_json::{Value, json};
use simplebash_pos_backend::domain::users::{CreateUserRequest, Role};
use simplebash_pos_backend::modules::users;

use crate::helpers::{Device, as_pulled};

/// The login's email, preferences and password hash, as stored.
async fn stored(device: &Device, key: &str) -> (Option<String>, Option<Value>, String) {
    let (email, preferences, password_hash): (Option<String>, Option<String>, String) =
        sqlx::query_as("SELECT email, preferences_json, password_hash FROM users WHERE key = ?")
            .bind(key)
            .fetch_one(device.pool())
            .await
            .expect("the login is stored");
    let preferences =
        preferences.map(|raw| serde_json::from_str(&raw).expect("the preferences are JSON"));
    (email, preferences, password_hash)
}

/// Sends everything `from` has queued to `to`, as a push followed by a pull would.
async fn send_changes(from: &Device, to: &Device) {
    let changes = as_pulled(&from.drain_outbox().await);
    to.sync(
        "POST",
        "/api/sync/apply",
        Some(json!({ "mode": "incremental", "changes": changes })),
    )
    .await;
}

#[tokio::test]
async fn a_login_keeps_its_email_and_preferences_through_sync() {
    let a = Device::new().await;
    let b = Device::new().await;
    a.sync("POST", "/api/sync/enable", Some(json!({}))).await;
    b.sync("POST", "/api/sync/enable", Some(json!({}))).await;
    let user = users::service::create_user(
        &a.app.db_handle,
        CreateUserRequest {
            name: "Cashier".to_string(),
            username: "cashier".to_string(),
            password: "Password123!".to_string(),
            role: Role::Staff,
            employee_key: None,
            email: Some("cashier@example.com".to_string()),
        },
    )
    .await
    .expect("the login is created");
    let own_token = encode(
        &Header::default(),
        &json!({ "sub": user.id, "role": "staff", "permissions": [], "exp": 9_999_999_999u64 }),
        &EncodingKey::from_secret(a.app.config.jwt_secret.as_bytes()),
    )
    .expect("the token encodes");
    let (status, body) = a
        .call(
            "PATCH",
            "/api/auth/me/preferences",
            Some(json!({ "billingCatalogSort": "price_desc", "billingLayout": "counter" })),
            Some(&own_token),
        )
        .await;
    assert!(status.is_success(), "{status}: {body}");
    let email = Some("cashier@example.com".to_string());
    let preferences =
        Some(json!({ "billingCatalogSort": "price_desc", "billingLayout": "counter" }));
    let (_, _, first_hash) = stored(&a, &user.key).await;

    send_changes(&a, &b).await;
    let (b_email, b_preferences, _) = stored(&b, &user.key).await;

    b.api(
        "PATCH",
        &format!("/api/users/{}", user.id),
        Some(json!({ "password": "NewPassword123!" })),
    )
    .await;
    send_changes(&b, &a).await;
    let (a_email, a_preferences, a_hash) = stored(&a, &user.key).await;

    assert_ne!(a_hash, first_hash, "the password change reached device A");
    assert_eq!(
        [(b_email, b_preferences), (a_email, a_preferences)],
        [(email.clone(), preferences.clone()), (email, preferences)],
        "[received by B, A after B's change came back]"
    );
}
