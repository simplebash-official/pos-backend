//! Shared setup for the `sqlite_integration_test` tests.

use crate::common;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
use axum::http::{Request, StatusCode};
use serde_json::Value;
use simplebash_pos_backend::app::AppState;
use simplebash_pos_backend::clients::db::Db;
use simplebash_pos_backend::core::config::Config;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::core::logging::SqlLogging;
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::{app, clients};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub(crate) struct SqliteTestContext {
    pub(crate) router: axum::Router,
    pub(crate) config: Arc<Config>,
    pub(crate) db_path: std::path::PathBuf,
}

impl Drop for SqliteTestContext {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.db_path);
        let shm = self.db_path.with_extension("db-shm");
        let wal = self.db_path.with_extension("db-wal");
        let _ = std::fs::remove_file(shm);
        let _ = std::fs::remove_file(wal);
    }
}

pub(crate) async fn setup_sqlite_app() -> SqliteTestContext {
    dotenvy::dotenv().ok();
    let db_path = std::env::temp_dir().join(format!("pos_test_{}.db", Uuid::new_v4()));
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());

    let pool = clients::sqlite::connect(&db_url, SqlLogging::Off)
        .await
        .expect("failed to initialize SQLite test database");

    let mock_doc_server_url = common::start_mock_document_server().await;

    let config = common::test_config(&[
        ("DATABASE_URL", &db_url),
        ("DOCUMENT_SERVER_URL", &mock_doc_server_url),
        (
            "GENERATED_DOCUMENTS_DIR",
            &std::env::temp_dir().display().to_string(),
        ),
    ]);

    let config = Arc::new(config);
    let document_server = Arc::new(clients::document_server::DocumentServerClient::new(
        config.document_server_url.clone(),
        config.document_server_api_key.clone(),
    ));
    let db_handle = Db::Sqlite(pool);
    simplebash_pos_backend::modules::settings::service::ensure_shop_profile(&db_handle, None)
        .await
        .expect("shop profile should initialize in SQLite test context");
    simplebash_pos_backend::modules::cash_settings::service::ensure_settings(&db_handle)
        .await
        .expect("cash settings should initialize in SQLite test context");
    let reports_engine = Arc::new(
        simplebash_pos_backend::modules::reports::engine::AnalyticsEngine::new(db_handle.clone()),
    );
    let state = AppState {
        config: config.clone(),
        db: db_handle,
        document_server,
        reports_engine,
    };

    SqliteTestContext {
        router: app::build_router(state),
        config,
        db_path,
    }
}

pub(crate) async fn execute(router: &axum::Router, request: Request<Body>) -> (StatusCode, Value) {
    let request = crate::common::on_loaded_job(router, request).await;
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
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

pub(crate) async fn send_authed(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> (StatusCode, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json");
    let body_bytes = match body {
        Some(val) => Body::from(serde_json::to_vec(&val).expect("the value serializes to JSON")),
        None => Body::empty(),
    };
    execute(
        router,
        builder
            .body(body_bytes)
            .expect("the value serializes to JSON"),
    )
    .await
}

/// Creates one record and returns its key.
pub(crate) async fn create(ctx: &SqliteTestContext, token: &str, uri: &str, body: Value) -> Value {
    let (status, created) = send_authed(&ctx.router, "POST", uri, Some(body), token).await;
    assert!(status.is_success(), "Body: {created}");
    created["data"]["key"].clone()
}

/// Asserts that `?search=term` on a list returns exactly the records with the `expected` keys.
pub(crate) async fn assert_search(
    ctx: &SqliteTestContext,
    token: &str,
    (uri, list): (&str, &str),
    term: &str,
    expected: &[&Value],
) {
    // A term may carry more query parameters, as in `a&category=x`.
    let uri = format!("{uri}?search={term}");
    let (status, body) = send_authed(&ctx.router, "GET", &uri, None, token).await;
    assert_eq!(status, StatusCode::OK, "Body: {body}");
    let mut found: Vec<&str> = body["data"][list]
        .as_array()
        .expect("the list is an array")
        .iter()
        .map(|job| job["key"].as_str().expect("the key is a string"))
        .collect();
    found.sort_unstable();
    let mut expected: Vec<&str> = expected
        .iter()
        .map(|key| key.as_str().expect("the key is a string"))
        .collect();
    expected.sort_unstable();
    assert_eq!(found, expected, "{uri}");
    // Short lists (users, suppliers, employees) are not paginated and carry no total.
    if let Some(total) = body["data"].get("total") {
        assert_eq!(*total, expected.len(), "{uri}");
    }
}

pub(crate) fn admin_token(config: &Config) -> String {
    common::mint_token(
        config,
        Some(Role::Admin),
        roles::default_permissions(Role::Admin),
    )
}
