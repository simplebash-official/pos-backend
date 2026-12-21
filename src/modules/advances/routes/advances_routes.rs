//! Routes of `/api/advances`.

use crate::app::AppState;
use crate::core::constants::{modules, permissions as perm};
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::middleware::sync_headers::DeviceId;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::advances::{
    Advance, AdvanceDetail, AdvanceListQuery, AdvanceListResponse, AdvanceReceiptQuery,
    AdvanceSettlement, ForfeitAdvanceRequest, HeldAdvanceSummary, ReceiveAdvanceRequest,
    RefundAdvanceRequest, ReverseAdvanceRequest,
};
use crate::modules::advances::service;
use crate::modules::advances::service::{Receiver, Settler};
use axum::Json;
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(post, path = "/", tag = modules::ADVANCES,
    request_body = ReceiveAdvanceRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Advance taken", body = ApiResponse<Advance>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Customer or job not found", body = ErrorResponse),
        (status = 409, description = "No open shift, or the job is already billed or closed", body = ErrorResponse),
    )
)]
pub(super) async fn receive_advance(
    user: CurrentUser,
    State(state): State<AppState>,
    device_id: DeviceId,
    Json(body): Json<ReceiveAdvanceRequest>,
) -> AppResult<Json<ApiResponse<Advance>>> {
    user.require_permission(perm::ADVANCES_RECEIVE)?;
    let name = user.resolve_name(&state.db).await?;
    let advance = service::receive_advance(
        &state.db,
        body,
        Receiver {
            user_id: user.user_id,
            name,
            device_id: device_id.0,
        },
    )
    .await?;
    state.reports_engine.invalidate_active();
    Ok(Json(ApiResponse::success(
        advance,
        "Advance recorded successfully",
    )))
}

#[utoipa::path(get, path = "/", tag = modules::ADVANCES, params(AdvanceListQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "One page of advances, newest first", body = ApiResponse<AdvanceListResponse>),
        (status = 400, description = "A date is not a day", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
pub(super) async fn list_advances(
    user: CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<AdvanceListQuery>,
) -> AppResult<Json<ApiResponse<AdvanceListResponse>>> {
    user.require_permission(perm::ADVANCES_VIEW)?;
    let page = service::list_advances(&state.db, query).await?;
    Ok(Json(ApiResponse::success(page, "Advances retrieved")))
}

#[utoipa::path(get, path = "/held-summary", tag = modules::ADVANCES,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "What the shop holds for customers, by customer and age", body = ApiResponse<HeldAdvanceSummary>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
pub(super) async fn held_summary(
    user: CurrentUser,
    State(state): State<AppState>,
) -> AppResult<Json<ApiResponse<HeldAdvanceSummary>>> {
    user.require_permission(perm::ADVANCES_VIEW)?;
    let summary = service::held_summary(&state.db).await?;
    Ok(Json(ApiResponse::success(
        summary,
        "Held advances retrieved",
    )))
}

#[utoipa::path(get, path = "/{key}", tag = modules::ADVANCES,
    params(("key" = String, Path, description = "The advance's key (`adv_...`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The advance with its settlements and the bills it paid", body = ApiResponse<AdvanceDetail>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Advance not found", body = ErrorResponse),
    )
)]
pub(super) async fn get_advance(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<AdvanceDetail>>> {
    user.require_permission(perm::ADVANCES_VIEW)?;
    let detail = service::get_advance(&state.db, &key).await?;
    Ok(Json(ApiResponse::success(detail, "Advance retrieved")))
}

#[utoipa::path(get, path = "/{key}/documents/advance-receipt", tag = modules::ADVANCES,
    params(("key" = String, Path, description = "The advance's key (`adv_...`)"), AdvanceReceiptQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The receipt as the advance stands now", content_type = "application/pdf", body = Vec<u8>),
        (status = 400, description = "`paper` missing or unknown", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Advance not found", body = ErrorResponse),
        (status = 422, description = "TEMPLATE_UNAVAILABLE: the requested or chosen design is not available; TEMPLATE_OPTIONS_INVALID: saved design settings no longer fit", body = ErrorResponse),
    )
)]
pub(super) async fn get_advance_receipt(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(query): Query<AdvanceReceiptQuery>,
) -> AppResult<Response> {
    user.require_permission(perm::ADVANCES_VIEW)?;
    let detail = service::get_advance(&state.db, &key).await?;
    let pdf_bytes =
        service::print_receipt(&state, &detail, query.paper, query.template.as_deref()).await?;
    Ok((
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/pdf")],
        Body::from(pdf_bytes),
    )
        .into_response())
}

#[utoipa::path(post, path = "/{key}/refund", tag = modules::ADVANCES,
    params(("key" = String, Path, description = "The advance's key (`adv_...`)")),
    request_body = RefundAdvanceRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Paid back", body = ApiResponse<AdvanceSettlement>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Needs advances:refund (Admin, Manager)", body = ErrorResponse),
        (status = 404, description = "Advance not found", body = ErrorResponse),
        (status = 409, description = "More than the advance holds, or no open shift for cash", body = ErrorResponse),
    )
)]
pub(super) async fn refund_advance(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<RefundAdvanceRequest>,
) -> AppResult<Json<ApiResponse<AdvanceSettlement>>> {
    user.require_permission(perm::ADVANCES_REFUND)?;
    let name = user.resolve_name(&state.db).await?;
    let settlement = service::refund_advance(
        &state.db,
        &key,
        body,
        Settler {
            user_id: user.user_id,
            name,
            may_refund: true,
        },
    )
    .await?;
    state.reports_engine.invalidate_active();
    Ok(Json(ApiResponse::success(settlement, "Advance paid back")))
}

#[utoipa::path(post, path = "/{key}/forfeit", tag = modules::ADVANCES,
    params(("key" = String, Path, description = "The advance's key (`adv_...`)")),
    request_body = ForfeitAdvanceRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Kept by the shop", body = ApiResponse<AdvanceSettlement>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Needs advances:forfeit (Admin, Manager)", body = ErrorResponse),
        (status = 404, description = "Advance not found", body = ErrorResponse),
        (status = 409, description = "More than the advance holds", body = ErrorResponse),
    )
)]
pub(super) async fn forfeit_advance(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<ForfeitAdvanceRequest>,
) -> AppResult<Json<ApiResponse<AdvanceSettlement>>> {
    user.require_permission(perm::ADVANCES_FORFEIT)?;
    let name = user.resolve_name(&state.db).await?;
    let settlement = service::forfeit_advance(
        &state.db,
        &key,
        body,
        Settler {
            user_id: user.user_id,
            name,
            may_refund: false,
        },
    )
    .await?;
    state.reports_engine.invalidate_active();
    Ok(Json(ApiResponse::success(
        settlement,
        "Advance kept by the shop",
    )))
}

#[utoipa::path(post, path = "/{key}/reverse", tag = modules::ADVANCES,
    params(("key" = String, Path, description = "The advance's key (`adv_...`)")),
    request_body = ReverseAdvanceRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Taken back out", body = ApiResponse<AdvanceSettlement>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Not the person who took it, or past the undo window, without advances:refund", body = ErrorResponse),
        (status = 404, description = "Advance not found", body = ErrorResponse),
        (status = 409, description = "Already reversed, already used or settled, or no open shift for cash", body = ErrorResponse),
    )
)]
pub(super) async fn reverse_advance(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(key): Path<String>,
    Json(body): Json<ReverseAdvanceRequest>,
) -> AppResult<Json<ApiResponse<AdvanceSettlement>>> {
    user.require_permission(perm::ADVANCES_RECEIVE)?;
    let name = user.resolve_name(&state.db).await?;
    let may_refund = user.has_permission(perm::ADVANCES_REFUND);
    let settlement = service::reverse_advance(
        &state.db,
        &key,
        body,
        Settler {
            user_id: user.user_id,
            name,
            may_refund,
        },
    )
    .await?;
    state.reports_engine.invalidate_active();
    Ok(Json(ApiResponse::success(settlement, "Advance reversed")))
}

/// The advances router, nested at `/api/advances`.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(receive_advance, list_advances))
        .routes(routes!(held_summary))
        .routes(routes!(get_advance))
        .routes(routes!(get_advance_receipt))
        .routes(routes!(refund_advance))
        .routes(routes!(forfeit_advance))
        .routes(routes!(reverse_advance))
}
