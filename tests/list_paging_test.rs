//! Every list takes the same page and size rules: a size of 0 is the smallest page, not a crash,
//! and text typed in a search box is searched for as it is written.

mod common;

use axum::body::Body;
use axum::http::header::AUTHORIZATION;
use axum::http::{Request, StatusCode};
use serde_json::Value;
use simplebash_pos_backend::core::constants::roles;
use simplebash_pos_backend::domain::users::Role;
use tower::ServiceExt;

const LISTS: [&str; 14] = [
    "/api/expenses",
    "/api/incomes",
    "/api/sessions",
    "/api/sessions/movements",
    "/api/purchases",
    "/api/purchase-receipts",
    "/api/supplier-credits",
    "/api/supplier-products",
    "/api/inventory/stock-movements",
    "/api/warranties",
    "/api/warranty-claims?status=all",
    "/api/billing/invoices",
    "/api/quotations",
    "/api/advances",
];

async fn get(app: &common::TestApp, uri: &str) -> (StatusCode, Value) {
    let permissions = roles::default_permissions(Role::Admin);
    let token = common::mint_token(&app.config, Some(Role::Admin), permissions);
    let request = Request::builder()
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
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
        .expect("a body");
    let body = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| panic!("{uri}: {status} {}", String::from_utf8_lossy(&bytes)));
    (status, body)
}

async fn a_page_size_of_zero_is_the_smallest_page(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    for list in LISTS {
        let separator = if list.contains('?') { '&' } else { '?' };
        let (status, body) = get(app, &format!("{list}{separator}page=0&limit=0")).await;
        assert_eq!(status, StatusCode::OK, "{list}: {body}");
        let data = &body["data"];
        let page = if data["pagination"].is_object() {
            &data["pagination"]
        } else {
            data
        };
        assert_eq!(
            (&page["page"], &page["limit"]),
            (&1.into(), &1.into()),
            "{list}: {body}"
        );
    }
}

async fn a_shift_search_takes_the_text_as_written(app: &common::TestApp) {
    common::open_shift(&app.router, &app.config).await;
    for (typed, found) in [("SES-", 1), ("%25", 0), ("_ES", 0), ("(", 0)] {
        let (status, body) = get(app, &format!("/api/sessions?search={typed}")).await;
        assert_eq!(status, StatusCode::OK, "{typed}: {body}");
        assert_eq!(body["data"]["total"], found, "{typed}: {body}");
    }
}

#[tokio::test]
async fn a_page_size_of_zero_is_the_smallest_page_on_sqlite() {
    a_page_size_of_zero_is_the_smallest_page(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_page_size_of_zero_is_the_smallest_page_on_mongo() {
    a_page_size_of_zero_is_the_smallest_page(&common::spawn_app_isolated().await).await;
}

#[tokio::test]
async fn a_shift_search_takes_the_text_as_written_on_sqlite() {
    a_shift_search_takes_the_text_as_written(&common::spawn_app_sqlite().await).await;
}

#[tokio::test]
async fn a_shift_search_takes_the_text_as_written_on_mongo() {
    a_shift_search_takes_the_text_as_written(&common::spawn_app_isolated().await).await;
}
