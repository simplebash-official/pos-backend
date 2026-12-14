use super::core_rate_limit::FailureLimiter;
use super::core_rate_limit::RequestLimits;
use super::core_rate_limit::TokenBuckets;
use super::core_rate_limit::limit_requests;
use crate::core::config::{Provisioning, RateLimitBucket, RateLimits};

use std::time::{Duration, Instant};

#[test]
fn blocks_after_max_failures_and_reset_clears_it() {
    let limiter = FailureLimiter::new(3, Duration::from_secs(60));
    for _ in 0..2 {
        limiter.record_failure("k");
        assert!(limiter.check("k").is_ok());
    }
    limiter.record_failure("k");
    assert!(limiter.check("k").is_err());
    assert!(limiter.check("other").is_ok(), "keys are independent");

    limiter.reset("k");
    assert!(limiter.check("k").is_ok());
}

#[test]
fn an_expired_window_unblocks() {
    let window = Duration::from_secs(60);
    let limiter = FailureLimiter::new(1, window);
    limiter.record_failure("k");
    assert!(limiter.check("k").is_err());
    // Ages the window instead of sleeping, so a slow machine cannot change the result.
    let expired = Instant::now()
        .checked_sub(window)
        .expect("the clock is past one window");
    limiter
        .entries
        .lock()
        .expect("failure limiter mutex poisoned")
        .insert("k".to_string(), (1, expired));
    assert!(limiter.check("k").is_ok());
    // A failure after expiry starts a new window at 1, which (max 1)
    // blocks again — the count did not carry over from the old window.
    limiter.record_failure("k");
    assert!(limiter.check("k").is_err());
}

#[test]
fn live_calculations_have_their_own_bucket() {
    let limits = RequestLimits::new(&RateLimits {
        general: RateLimitBucket {
            burst: 1.0,
            refill_per_second: 0.0,
        },
        sensitive: RateLimitBucket {
            burst: 1.0,
            refill_per_second: 0.0,
        },
        live: RateLimitBucket {
            burst: 2.0,
            refill_per_second: 0.0,
        },
    });
    assert!(limits.allow("a", "/api/calc/receipt"));
    assert!(limits.allow("a", "/api/calc/receipt"));
    assert!(!limits.allow("a", "/api/calc/receipt"), "live burst spent");
    assert!(
        limits.allow("a", "/api/billing"),
        "general bucket untouched"
    );
}

#[test]
fn sensitive_paths_are_limited_harder_and_per_client() {
    let limits = RequestLimits::new(&RateLimits {
        general: RateLimitBucket {
            burst: 100.0,
            refill_per_second: 0.0,
        },
        sensitive: RateLimitBucket {
            burst: 2.0,
            refill_per_second: 0.0,
        },
        live: RateLimitBucket {
            burst: 3.0,
            refill_per_second: 0.0,
        },
    });
    assert!(limits.allow("a", "/api/auth/login"));
    assert!(limits.allow("a", "/api/auth/login"));
    assert!(
        !limits.allow("a", "/api/auth/login"),
        "sensitive burst spent"
    );
    assert!(
        limits.allow("a", "/api/billing"),
        "general routes unaffected"
    );
    assert!(
        limits.allow("b", "/api/auth/login"),
        "other clients unaffected"
    );
}

#[test]
fn general_bucket_runs_dry_and_refills() {
    let b = TokenBuckets::new(2.0, 1.0);
    let t = Instant::now();
    assert!(b.take("k", t) && b.take("k", t));
    assert!(!b.take("k", t));
    assert!(b.take("k", t + Duration::from_secs(1)));
}

#[tokio::test]
async fn middleware_answers_429_with_the_error_envelope() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use tower::ServiceExt;

    let limits = std::sync::Arc::new(RequestLimits::new(&RateLimits {
        general: RateLimitBucket {
            burst: 100.0,
            refill_per_second: 0.0,
        },
        sensitive: RateLimitBucket {
            burst: 1.0,
            refill_per_second: 0.0,
        },
        live: RateLimitBucket {
            burst: 3.0,
            refill_per_second: 0.0,
        },
    }));
    let app = Router::new()
        .route("/api/auth/shop/x", get(|| async { "ok" }))
        .layer(axum::middleware::from_fn_with_state(limits, limit_requests));
    let call = |ip: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(
                Request::builder()
                    .uri("/api/auth/shop/x")
                    .header("x-real-ip", ip)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
        }
    };
    assert_eq!(call("1.1.1.1").await.status(), 200);
    let blocked = call("1.1.1.1").await;
    assert_eq!(blocked.status(), 429);
    let body = axum::body::to_bytes(blocked.into_body(), 4096)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("RATE_LIMITED"));
    assert_eq!(call("2.2.2.2").await.status(), 200, "per-client buckets");
}

#[tokio::test]
async fn service_calls_do_not_spend_the_sensitive_bucket() {
    use axum::Router;
    use axum::body::Body;
    use axum::http::Request;
    use axum::routing::get;
    use tower::ServiceExt;

    let bucket = |burst| RateLimitBucket {
        burst,
        refill_per_second: 0.0,
    };
    let limits = std::sync::Arc::new(
        RequestLimits::new(&RateLimits {
            general: bucket(8.0),
            sensitive: bucket(1.0),
            live: bucket(1.0),
        })
        .with_provisioning(Provisioning::Enabled {
            secret: "right".to_string(),
        }),
    );
    let app = Router::new()
        .route("/api/internal/x", get(|| async { "ok" }))
        .route("/api/auth/x", get(|| async { "ok" }))
        .layer(axum::middleware::from_fn_with_state(limits, limit_requests));
    let call = |ip: &'static str, path: &'static str, secret: &'static str| {
        let app = app.clone();
        async move {
            let request = Request::builder()
                .uri(path)
                .header("x-real-ip", ip)
                .header("x-provision-secret", secret)
                .body(Body::empty())
                .unwrap();
            app.oneshot(request).await.unwrap().status()
        }
    };

    for _ in 0..5 {
        assert_eq!(call("a", "/api/internal/x", "right").await, 200);
    }
    // A wrong secret spends the strict bucket, and once it is empty even the right one waits,
    // so guessing is no faster than before.
    assert_eq!(call("a", "/api/internal/x", "wrong").await, 200);
    assert_eq!(call("a", "/api/internal/x", "wrong").await, 429);
    assert_eq!(call("a", "/api/internal/x", "right").await, 429);

    // Only the internal routes: the right secret buys nothing on sign-in.
    assert_eq!(call("b", "/api/auth/x", "right").await, 200);
    assert_eq!(call("b", "/api/auth/x", "right").await, 429);

    // The general bucket still applies.
    for _ in 0..8 {
        assert_eq!(call("c", "/api/internal/x", "right").await, 200);
    }
    assert_eq!(call("c", "/api/internal/x", "right").await, 429);
}
