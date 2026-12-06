use crate::app::AppState;
use crate::core::constants::permissions as perm;
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::middleware::sync_headers::{DeviceId, IfMatch};
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::expenses::{
    CreateExpensePaymentRequest, CreateExpenseRequest, ExpenseDetail, ExpenseListQuery,
    ExpenseListResponse, ExpenseStats, RemoveExpenseRequest, RemovedExpense,
    UpdateExpensePaymentRequest, UpdateExpenseRequest,
};
use crate::modules::expenses::service;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(
    post,
    path = "/{key}/payments",
    params(("key" = String, Path, description = "Expense key")),
    request_body = CreateExpensePaymentRequest,
    responses(
        (status = 201, description = "Payment recorded", body = ApiResponse<ExpenseDetail>),
        (status = 409, description = "More than is still owed", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn add_expense_payment(
    State(state): State<AppState>,
    current_user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<CreateExpensePaymentRequest>,
) -> AppResult<(StatusCode, Json<ApiResponse<ExpenseDetail>>)> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let name = current_user.resolve_name(&state.db).await?;
    let detail = service::add_payment(&state.db, &key, current_user.user_id, name, body).await?;
    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::success(
            detail,
            "Payment recorded successfully",
        )),
    ))
}

#[utoipa::path(
    post,
    path = "/",
    request_body = CreateExpenseRequest,
    responses(
        (status = 201, description = "Expense entered", body = ApiResponse<ExpenseDetail>),
        (status = 400, description = "Validation failed", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn create_expense(
    State(state): State<AppState>,
    current_user: CurrentUser,
    device_id: DeviceId,
    Json(body): Json<CreateExpenseRequest>,
) -> AppResult<(StatusCode, Json<ApiResponse<ExpenseDetail>>)> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let name = current_user.resolve_name(&state.db).await?;
    let detail =
        service::create_expense(&state.db, current_user.user_id, name, body, device_id.0).await?;
    Ok((
        StatusCode::CREATED,
        Json(ApiResponse::success(
            detail,
            "Expense recorded successfully",
        )),
    ))
}

#[utoipa::path(
    get,
    path = "/{key}",
    params(("key" = String, Path, description = "Expense key")),
    responses(
        (status = 200, description = "The expense with its payments", body = ApiResponse<ExpenseDetail>),
        (status = 404, description = "Expense not found", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn get_expense(
    State(state): State<AppState>,
    current_user: CurrentUser,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<ExpenseDetail>>> {
    current_user.require_permission(perm::EXPENSES_VIEW)?;
    let detail = service::get_expense(&state.db, &key).await?;
    Ok(Json(ApiResponse::success(
        detail,
        "Expense retrieved successfully",
    )))
}

#[utoipa::path(
    get,
    path = "/stats",
    responses((status = 200, description = "This month's costs and what is still owed", body = ApiResponse<ExpenseStats>)),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn get_expense_stats(
    State(state): State<AppState>,
    current_user: CurrentUser,
) -> AppResult<Json<ApiResponse<ExpenseStats>>> {
    current_user.require_permission(perm::EXPENSES_VIEW)?;
    let stats = service::get_stats(&state.db).await?;
    Ok(Json(ApiResponse::success(
        stats,
        "Expense stats retrieved successfully",
    )))
}

#[utoipa::path(
    get,
    path = "/",
    params(ExpenseListQuery),
    responses((status = 200, description = "Ledger expenses and drawer payments, newest first", body = ApiResponse<ExpenseListResponse>)),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn list_expenses(
    State(state): State<AppState>,
    current_user: CurrentUser,
    Query(query): Query<ExpenseListQuery>,
) -> AppResult<Json<ApiResponse<ExpenseListResponse>>> {
    current_user.require_permission(perm::EXPENSES_VIEW)?;
    let response = service::list_expenses(&state.db, query).await?;
    Ok(Json(ApiResponse::success(
        response,
        "Expenses retrieved successfully",
    )))
}

#[utoipa::path(
    put,
    path = "/{key}",
    params(
        ("key" = String, Path, description = "Expense key"),
        ("If-Match" = i64, Header, description = "The expense's `version` as last read")
    ),
    request_body = UpdateExpenseRequest,
    responses(
        (status = 200, description = "Expense changed", body = ApiResponse<ExpenseDetail>),
        (status = 404, description = "Expense not found", body = ErrorResponse),
        (status = 409, description = "Below what is paid, changed elsewhere, or it paid supplier invoices", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn update_expense(
    State(state): State<AppState>,
    current_user: CurrentUser,
    if_match: IfMatch,
    Path(key): Path<String>,
    Json(body): Json<UpdateExpenseRequest>,
) -> AppResult<Json<ApiResponse<ExpenseDetail>>> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let detail = service::update_expense(&state.db, &key, if_match.required()?, body).await?;
    Ok(Json(ApiResponse::success(
        detail,
        "Expense changed successfully",
    )))
}

#[utoipa::path(
    post,
    path = "/{key}/delete",
    params(
        ("key" = String, Path, description = "Expense key"),
        ("If-Match" = i64, Header, description = "The expense's `version` as last read")
    ),
    request_body = RemoveExpenseRequest,
    responses(
        (status = 200, description = "Expense and its payments deleted", body = ApiResponse<RemovedExpense>),
        (status = 404, description = "Expense not found", body = ErrorResponse),
        (status = 409, description = "Changed elsewhere, or it paid supplier invoices", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn delete_expense(
    State(state): State<AppState>,
    current_user: CurrentUser,
    if_match: IfMatch,
    Path(key): Path<String>,
    Json(body): Json<RemoveExpenseRequest>,
) -> AppResult<Json<ApiResponse<RemovedExpense>>> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let name = current_user.resolve_name(&state.db).await?;
    let removed =
        service::delete_expense(&state.db, &key, if_match.required()?, name, body).await?;
    Ok(Json(ApiResponse::success(
        removed,
        "Expense deleted successfully",
    )))
}

#[utoipa::path(
    put,
    path = "/{key}/payments/{payment_key}",
    params(
        ("key" = String, Path, description = "Expense key"),
        ("payment_key" = String, Path, description = "Payment key"),
        ("If-Match" = i64, Header, description = "The payment's `version` as last read")
    ),
    request_body = UpdateExpensePaymentRequest,
    responses(
        (status = 200, description = "Payment changed", body = ApiResponse<ExpenseDetail>),
        (status = 404, description = "Expense or payment not found", body = ErrorResponse),
        (status = 409, description = "More than is owed, changed elsewhere, or it paid supplier invoices", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn update_expense_payment(
    State(state): State<AppState>,
    current_user: CurrentUser,
    if_match: IfMatch,
    Path((key, payment_key)): Path<(String, String)>,
    Json(body): Json<UpdateExpensePaymentRequest>,
) -> AppResult<Json<ApiResponse<ExpenseDetail>>> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let detail =
        service::update_payment(&state.db, &key, &payment_key, if_match.required()?, body).await?;
    Ok(Json(ApiResponse::success(
        detail,
        "Payment changed successfully",
    )))
}

#[utoipa::path(
    post,
    path = "/{key}/payments/{payment_key}/delete",
    params(
        ("key" = String, Path, description = "Expense key"),
        ("payment_key" = String, Path, description = "Payment key"),
        ("If-Match" = i64, Header, description = "The payment's `version` as last read")
    ),
    request_body = RemoveExpenseRequest,
    responses(
        (status = 200, description = "Payment deleted", body = ApiResponse<ExpenseDetail>),
        (status = 404, description = "Expense or payment not found", body = ErrorResponse),
        (status = 409, description = "Changed elsewhere, or it paid supplier invoices", body = ErrorResponse)
    ),
    security(("bearerAuth" = [])),
    tag = "Expenses"
)]
pub(super) async fn delete_expense_payment(
    State(state): State<AppState>,
    current_user: CurrentUser,
    if_match: IfMatch,
    Path((key, payment_key)): Path<(String, String)>,
    Json(body): Json<RemoveExpenseRequest>,
) -> AppResult<Json<ApiResponse<ExpenseDetail>>> {
    current_user.require_permission(perm::EXPENSES_MANAGE)?;
    let name = current_user.resolve_name(&state.db).await?;
    let detail = service::delete_payment(
        &state.db,
        &key,
        &payment_key,
        if_match.required()?,
        name,
        body,
    )
    .await?;
    Ok(Json(ApiResponse::success(
        detail,
        "Payment deleted successfully",
    )))
}

/// Routes of the expenses module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        // Reads
        .routes(routes!(list_expenses))
        .routes(routes!(get_expense_stats))
        .routes(routes!(get_expense))
        // Writes
        .routes(routes!(create_expense))
        .routes(routes!(add_expense_payment))
        .routes(routes!(update_expense))
        .routes(routes!(delete_expense))
        .routes(routes!(update_expense_payment))
        .routes(routes!(delete_expense_payment))
}
