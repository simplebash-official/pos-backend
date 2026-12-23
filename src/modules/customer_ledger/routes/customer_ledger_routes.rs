//! `GET /api/customers/{id}/ledger` and the lists under it. Like the invoice list, any signed-in
//! user may read them.

use crate::app::AppState;
use crate::core::constants::modules;
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::customer_ledger::{
    LedgerActivity, LedgerBill, LedgerBillsQuery, LedgerItem, LedgerPage, LedgerPageQuery,
    LedgerPayment, LedgerSummary,
};
use crate::modules::customer_ledger::service;
use axum::Json;
use axum::extract::{Path, Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(get, path = "/{id}/ledger", tag = modules::CUSTOMERS,
    params(("id" = String, Path, description = "Customer ID or prefixed key"),),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "What the customer owes, how much of it is overdue, and what is due next", body = ApiResponse<LedgerSummary>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Customer not found", body = ErrorResponse),
    )
)]
/// What the customer owes now.
pub(super) async fn get_ledger_summary(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<ApiResponse<LedgerSummary>>> {
    let data = service::summary(&state.db, &id).await?;
    Ok(Json(ApiResponse::success(
        data,
        "Customer balance retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/{id}/ledger/activity", tag = modules::CUSTOMERS,
    params(("id" = String, Path, description = "Customer ID or prefixed key"), LedgerPageQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Bills, payments on credit bills and returns, newest first, each with what the customer owed after it", body = ApiResponse<LedgerPage<LedgerActivity>>),
        (status = 400, description = "A query value is missing or unknown", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Customer not found", body = ErrorResponse),
    )
)]
/// What happened, and the balance after each.
pub(super) async fn list_ledger_activity(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<LedgerPageQuery>,
) -> AppResult<Json<ApiResponse<LedgerPage<LedgerActivity>>>> {
    let data = service::activity(&state.db, &id, query).await?;
    Ok(Json(ApiResponse::success(
        data,
        "Customer activity retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/{id}/ledger/bills", tag = modules::CUSTOMERS,
    params(("id" = String, Path, description = "Customer ID or prefixed key"), LedgerBillsQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Unpaid bills by due date, or every bill newest first, with what is left to pay on each", body = ApiResponse<LedgerPage<LedgerBill>>),
        (status = 400, description = "A query value is missing or unknown", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Customer not found", body = ErrorResponse),
    )
)]
/// The bills and what is left on them.
pub(super) async fn list_ledger_bills(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<LedgerBillsQuery>,
) -> AppResult<Json<ApiResponse<LedgerPage<LedgerBill>>>> {
    let data = service::bills(&state.db, &id, query).await?;
    Ok(Json(ApiResponse::success(
        data,
        "Customer bills retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/{id}/ledger/items", tag = modules::CUSTOMERS,
    params(("id" = String, Path, description = "Customer ID or prefixed key"), LedgerPageQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "What the customer has bought and kept, the latest first", body = ApiResponse<LedgerPage<LedgerItem>>),
        (status = 400, description = "A query value is missing or unknown", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Customer not found", body = ErrorResponse),
    )
)]
/// What the customer has kept.
pub(super) async fn list_ledger_items(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<LedgerPageQuery>,
) -> AppResult<Json<ApiResponse<LedgerPage<LedgerItem>>>> {
    let data = service::items(&state.db, &id, query).await?;
    Ok(Json(ApiResponse::success(
        data,
        "Customer items retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/{id}/ledger/payments", tag = modules::CUSTOMERS,
    params(("id" = String, Path, description = "Customer ID or prefixed key"), LedgerPageQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Every payment on the customer's bills, newest first; money handed back is negative", body = ApiResponse<LedgerPage<LedgerPayment>>),
        (status = 400, description = "A query value is missing or unknown", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Customer not found", body = ErrorResponse),
    )
)]
/// The payments on every bill.
pub(super) async fn list_ledger_payments(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<LedgerPageQuery>,
) -> AppResult<Json<ApiResponse<LedgerPage<LedgerPayment>>>> {
    let data = service::payments(&state.db, &id, query).await?;
    Ok(Json(ApiResponse::success(
        data,
        "Customer payments retrieved successfully",
    )))
}

/// The routes of a customer's history, mounted beside the customer routes.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_ledger_summary))
        .routes(routes!(list_ledger_activity))
        .routes(routes!(list_ledger_bills))
        .routes(routes!(list_ledger_items))
        .routes(routes!(list_ledger_payments))
}
