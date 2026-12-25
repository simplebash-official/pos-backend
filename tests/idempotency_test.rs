mod common;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::middleware;
use axum::routing::post;
use mongodb::bson::{DateTime as BsonDateTime, doc};
use simplebash_pos_backend::app::AppState;
use simplebash_pos_backend::clients::document_server::DocumentServerClient;
use simplebash_pos_backend::core::middleware::idempotency::{
    IdempotencyDocument, handle_idempotency,
};
use simplebash_pos_backend::domain::users::Role;
use simplebash_pos_backend::modules::reports::engine::AnalyticsEngine;
use std::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

async fn send_with_headers(
    router: &axum::Router,
    token: &str,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
    extra_headers: Vec<(&str, &str)>,
) -> (StatusCode, axum::http::HeaderMap, serde_json::Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));

    for (k, v) in extra_headers {
        builder = builder.header(k, v);
    }

    let request = if let Some(json_body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_vec(&json_body).expect("the value serializes to JSON"),
            ))
            .expect("the value serializes to JSON")
    } else {
        builder
            .body(Body::empty())
            .expect("the value serializes to JSON")
    };

    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    let status = response.status();
    let headers = response.headers().clone();
    let body_bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("the awaited step succeeds");

    let json: serde_json::Value = if body_bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&body_bytes).unwrap_or(serde_json::Value::Null)
    };

    (status, headers, json)
}

#[tokio::test]
async fn idempotency_replay_and_body_mismatch_validation() {
    let app = common::spawn_app().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-{}", Uuid::new_v4());

    let payload = serde_json::json!({ "blockSize": 10 });

    // 1. Initial request with Idempotency-Key
    let (status1, headers1, json1) = send_with_headers(
        &app.router,
        &token,
        "POST",
        "/api/sequences/repair/reserve",
        Some(payload.clone()),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(status1, StatusCode::OK, "first request: {json1}");
    assert!(headers1.get("idempotency-replayed").is_none());
    let start1 = json1["data"]["start"]
        .as_i64()
        .expect("the value is an integer");

    // 2. Replay with identical payload and same Idempotency-Key -> cached response with idempotency-replayed: true
    let (status2, headers2, json2) = send_with_headers(
        &app.router,
        &token,
        "POST",
        "/api/sequences/repair/reserve",
        Some(payload),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(status2, StatusCode::OK, "replayed request: {json2}");
    assert_eq!(
        headers2
            .get("idempotency-replayed")
            .expect("the key is present")
            .to_str()
            .expect("the header is text"),
        "true"
    );
    let start2 = json2["data"]["start"]
        .as_i64()
        .expect("the value is an integer");
    assert_eq!(
        start1, start2,
        "replayed response must match original exactly"
    );

    // 3. Request with same Idempotency-Key but different payload -> 422 IDEMPOTENCY_KEY_REUSED
    let different_payload = serde_json::json!({ "blockSize": 25 });
    let (status3, _, json3) = send_with_headers(
        &app.router,
        &token,
        "POST",
        "/api/sequences/repair/reserve",
        Some(different_payload),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(
        status3,
        StatusCode::UNPROCESSABLE_ENTITY,
        "mismatched payload: {json3}"
    );
    assert_eq!(json3["code"], "IDEMPOTENCY_KEY_REUSED");
}

#[tokio::test]
async fn login_responses_are_never_captured_into_the_idempotency_store() {
    let app = common::spawn_app().await;
    let idem_key = format!("idem-login-{}", Uuid::new_v4());

    // A login response body *is* the issued JWT. If the middleware captured
    // it, the token would sit in plaintext in `idempotency_keys` and be
    // replayed to anyone presenting the same key — so `/api/auth/*` opts out
    // of capture entirely (`is_idempotency_exempt`).
    let (status, headers, _) = send_with_headers(
        &app.router,
        "irrelevant-token",
        "POST",
        "/api/auth/login",
        Some(serde_json::json!({
            "username": format!("nobody-{}", &Uuid::new_v4().simple().to_string()[..12]),
            "password": "wrong-password",
        })),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(
        status,
        StatusCode::UNAUTHORIZED,
        "fixture expects a failed login"
    );
    assert!(headers.get("idempotency-replayed").is_none());

    let stored = app
        .mongo()
        .collection::<mongodb::bson::Document>("idempotency_keys")
        .find_one(mongodb::bson::doc! { "key": &idem_key })
        .await
        .expect("query idempotency_keys");
    assert!(
        stored.is_none(),
        "auth routes must not be recorded at all, found: {stored:?}"
    );
}

#[tokio::test]
async fn a_fresh_in_progress_record_blocks_a_concurrent_retry() {
    let app = common::spawn_app().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-inprogress-{}", Uuid::new_v4());

    // Simulates a request that is genuinely still being handled: an
    // `in_progress` record less than the staleness window old must still
    // reject a same-key retry with 409, not let it race ahead.
    let collection = app
        .mongo()
        .collection::<IdempotencyDocument>("idempotency_keys");
    collection
        .insert_one(IdempotencyDocument {
            id: None,
            key: idem_key.clone(),
            user_id: "test-user".to_string(),
            request_hash: "irrelevant".to_string(),
            status: "in_progress".to_string(),
            response_status: None,
            response_body: None,
            created_at: BsonDateTime::now(),
        })
        .await
        .expect("seed in-progress idempotency record");

    let (status, _, json) = send_with_headers(
        &app.router,
        &token,
        "POST",
        "/api/sequences/repair/reserve",
        Some(serde_json::json!({ "blockSize": 10 })),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(status, StatusCode::CONFLICT, "fresh in-progress: {json}");
    assert_eq!(json["code"], "IDEMPOTENCY_IN_PROGRESS");
}

#[tokio::test]
async fn a_stale_in_progress_record_is_treated_as_abandoned() {
    let app = common::spawn_app().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-stale-{}", Uuid::new_v4());

    // A client can disconnect mid-request (the exact scenario the frontend's
    // offline outbox retries into — see `core::middleware::idempotency`'s
    // `IN_PROGRESS_STALE_AFTER` doc comment), leaving the record stuck
    // `in_progress` forever with no 5xx response for the normal cleanup path
    // to see. Backdating `created_at` past the staleness window simulates
    // that abandonment; the retry must be let through rather than 409
    // forever.
    let stale_created_at = BsonDateTime::from_millis(
        BsonDateTime::now().timestamp_millis()
            - std::time::Duration::from_secs(90).as_millis() as i64,
    );
    let collection = app
        .mongo()
        .collection::<IdempotencyDocument>("idempotency_keys");
    collection
        .insert_one(IdempotencyDocument {
            id: None,
            key: idem_key.clone(),
            user_id: "test-user".to_string(),
            request_hash: "irrelevant".to_string(),
            status: "in_progress".to_string(),
            response_status: None,
            response_body: None,
            created_at: stale_created_at,
        })
        .await
        .expect("seed stale in-progress idempotency record");

    let (status, _, json) = send_with_headers(
        &app.router,
        &token,
        "POST",
        "/api/sequences/repair/reserve",
        Some(serde_json::json!({ "blockSize": 10 })),
        vec![("idempotency-key", &idem_key)],
    )
    .await;

    assert_eq!(status, StatusCode::OK, "stale in-progress: {json}");
    assert!(json["data"]["start"].is_i64());
}

#[tokio::test]
async fn a_forged_token_is_rejected_rather_than_bucketed_as_anonymous() {
    let app = common::spawn_app().await;
    let idem_key = format!("idem-forged-{}", Uuid::new_v4());

    // Previously an unverifiable token fell through to a `device:<id>` or
    // "anonymous" bucket, letting a caller with no valid claim read cached
    // responses out of a bucket it doesn't own. It must 401 instead, and
    // leave no record behind for a later request to collide with.
    let (status, _, _) = send_with_headers(
        &app.router,
        "not-a-valid-jwt",
        "POST",
        "/api/sequences/repair/reserve",
        Some(serde_json::json!({ "blockSize": 10 })),
        vec![("idempotency-key", &idem_key), ("x-device-id", "till-01")],
    )
    .await;

    assert_eq!(status, StatusCode::UNAUTHORIZED);

    let stored = app
        .mongo()
        .collection::<mongodb::bson::Document>("idempotency_keys")
        .find_one(mongodb::bson::doc! { "key": &idem_key })
        .await
        .expect("query idempotency_keys");
    assert!(
        stored.is_none(),
        "a rejected request must not reserve an idempotency record: {stored:?}"
    );
}

#[tokio::test]
async fn an_oversized_body_is_refused_without_being_buffered() {
    let app = common::spawn_app().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-big-{}", Uuid::new_v4());

    // Just over the cap: the middleware must stop reading and answer 413
    // instead of buffering an unbounded body into memory.
    let big = "x".repeat(
        simplebash_pos_backend::core::middleware::idempotency::MAX_IDEMPOTENT_BODY_BYTES + 1,
    );
    let request = Request::builder()
        .method("POST")
        .uri("/api/sequences/repair/reserve")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("idempotency-key", &idem_key)
        .body(Body::from(big))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn an_unauthenticated_request_never_touches_the_idempotency_store() {
    let app = common::spawn_app().await;
    let idem_key = format!("idem-anon-{}", Uuid::new_v4());

    let request = Request::builder()
        .method("POST")
        .uri("/api/sequences/repair/reserve")
        .header(header::CONTENT_TYPE, "application/json")
        .header("idempotency-key", &idem_key)
        .header("x-device-id", "till-01")
        .body(Body::from(r#"{"blockSize":10}"#))
        .expect("the request is well formed");
    let response = app
        .router
        .clone()
        .oneshot(request)
        .await
        .expect("the awaited step succeeds");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let stored = app
        .mongo()
        .collection::<mongodb::bson::Document>("idempotency_keys")
        .find_one(mongodb::bson::doc! { "key": &idem_key })
        .await
        .expect("query idempotency_keys");
    assert!(
        stored.is_none(),
        "anonymous request left a record: {stored:?}"
    );
}

/// The till gives up on a slow reply after a few seconds and closes the connection. The write it
/// asked for must still run to its end and store its answer, so that asking again with the same
/// key returns that answer instead of doing the work a second time.
#[tokio::test]
async fn a_write_runs_to_its_end_after_the_caller_hangs_up() {
    let app = common::spawn_app_sqlite().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-hangup-{}", Uuid::new_v4());
    let reserve = || {
        send_with_headers(
            &app.router,
            &token,
            "POST",
            "/api/sequences/repair/reserve",
            Some(serde_json::json!({ "blockSize": 10 })),
            vec![("idempotency-key", &idem_key)],
        )
    };

    {
        let mut first = pin::pin!(reserve());
        assert!(
            futures_util::poll!(first.as_mut()).is_pending(),
            "the first request must still be running when its caller hangs up"
        );
        // Dropped here, as the server drops a request whose connection closed.
    }

    let mut is_stored = false;
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        is_stored = sqlx::query("SELECT 1 FROM idempotency_keys WHERE key = $1 AND status = $2")
            .bind(&idem_key)
            .bind("completed")
            .fetch_optional(app.db_handle.sqlite())
            .await
            .expect("the idempotency table can be read")
            .is_some();
        if is_stored {
            break;
        }
    }
    assert!(
        is_stored,
        "the first request must finish and store its answer"
    );
    let (status, headers, json) = reserve().await;
    assert_eq!(status, StatusCode::OK, "asked again: {json}");
    assert!(
        headers.contains_key("idempotency-replayed"),
        "the second request must get the first one's answer, not run again: {json}"
    );
}

/// The desktop app's pages and its server have different addresses, so its browser hides any
/// answer without the CORS header. An answer given before the request reaches a handler (a stored
/// one, or a refused token) needs the header as much as the first one does.
#[tokio::test]
async fn answers_given_before_the_handler_can_be_read_across_origins() {
    let app = common::spawn_app_sqlite().await;
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-cors-{}", Uuid::new_v4());
    let reserve = |token: String| {
        let headers = vec![
            ("idempotency-key", idem_key.as_str()),
            ("origin", "http://till.test"),
        ];
        let body = serde_json::json!({ "blockSize": 10 });
        let uri = "/api/sequences/repair/reserve";
        let router = &app.router;
        async move { send_with_headers(router, &token, "POST", uri, Some(body), headers).await }
    };

    let first = reserve(token.clone()).await;
    let replayed = reserve(token).await;
    let refused = reserve("not-a-token".to_owned()).await;

    assert!(replayed.1.contains_key("idempotency-replayed"));
    assert_eq!(refused.0, StatusCode::UNAUTHORIZED, "{}", refused.2);
    for (answer, (_, headers, _)) in [
        ("first", first),
        ("replayed", replayed),
        ("refused", refused),
    ] {
        assert_eq!(
            headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN),
            Some(&header::HeaderValue::from_static("http://till.test")),
            "the {answer} answer"
        );
    }
}

/// A save slower than the staleness window (a big import) is still running, not abandoned: asking
/// again with its key must not start it a second time. `age_record` makes the stored record look
/// old, so that the test need not take half a minute.
async fn assert_a_running_request_is_never_taken_over(
    app: common::TestApp,
    age_record: impl AsyncFnOnce(&common::TestApp, &str),
) {
    let token = common::mint_token(&app.config, Some(Role::Admin), &[]);
    let idem_key = format!("idem-slow-{}", Uuid::new_v4());
    let runs = Arc::new(AtomicUsize::new(0));
    let state = AppState {
        config: app.config.clone(),
        db: app.db_handle.clone(),
        document_server: Arc::new(DocumentServerClient::new(
            app.config.document_server_url.clone(),
            app.config.document_server_api_key.clone(),
        )),
        reports_engine: Arc::new(AnalyticsEngine::new(app.db_handle.clone())),
    };
    let counted = runs.clone();
    let router = Router::new()
        .route(
            "/api/slow",
            post(move || async move {
                counted.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_secs(9)).await;
                "done"
            }),
        )
        .layer(middleware::from_fn_with_state(state, handle_idempotency));
    let send = || {
        send_with_headers(
            &router,
            &token,
            "POST",
            "/api/slow",
            None,
            vec![("idempotency-key", &idem_key)],
        )
    };

    let ask_again = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        age_record(&app, &idem_key).await;
        tokio::time::sleep(Duration::from_secs(6)).await;
        send().await
    };
    let ((first, _, _), (second, _, json)) = tokio::join!(send(), ask_again);

    assert_eq!(first, StatusCode::OK);
    assert_eq!(second, StatusCode::CONFLICT, "asked while running: {json}");
    assert_eq!(json["code"], "IDEMPOTENCY_IN_PROGRESS");
    assert_eq!(runs.load(Ordering::SeqCst), 1, "the save ran twice");
}

#[tokio::test]
async fn a_slow_request_is_not_taken_over_on_sqlite() {
    let app = common::spawn_app_sqlite().await;
    assert_a_running_request_is_never_taken_over(app, async |app, key| {
        sqlx::query("UPDATE idempotency_keys SET created_at = $2 WHERE key = $1")
            .bind(key)
            .bind("2000-01-01T00:00:00.000Z")
            .execute(app.db_handle.sqlite())
            .await
            .expect("the record can be aged");
    })
    .await;
}

#[tokio::test]
async fn a_slow_request_is_not_taken_over_on_mongo() {
    let app = common::spawn_app().await;
    assert_a_running_request_is_never_taken_over(app, async |app, key| {
        app.mongo()
            .collection::<IdempotencyDocument>("idempotency_keys")
            .update_one(
                doc! { "key": key },
                doc! { "$set": { "created_at": BsonDateTime::from_millis(0) } },
            )
            .await
            .expect("the record can be aged");
    })
    .await;
}
