use crate::app::AppState;
use crate::core::constants::{modules, permissions as perm};
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::middleware::sync_headers::{DeviceId, IfMatch};
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::job_deletion::DeleteJobRequest;
use crate::domain::print_jobs::{
    CreatePrintJobRequest, CreatedPrintJob, PrintJob, PrintJobListQuery, PrintJobListResponse,
    UpdatePrintJobRequest,
};
use crate::modules::advances::service::{IntakeAdvance, Receiver};
use crate::modules::print_jobs::service;
use crate::modules::warranties::service::WarrantyActor;
use axum::Json;
use axum::extract::{Path, Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(post, path = "/", tag = modules::PRINT_JOBS, request_body = CreatePrintJobRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Print job created", body = ApiResponse<CreatedPrintJob>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 409, description = "The advance cannot be taken: no open shift, a shift being counted, or a cancelled job", body = ErrorResponse),
    )
)]
pub(super) async fn create_print_job(
    user: CurrentUser,
    State(state): State<AppState>,
    device_id: DeviceId,
    Json(mut body): Json<CreatePrintJobRequest>,
) -> AppResult<Json<ApiResponse<CreatedPrintJob>>> {
    user.require_permission(perm::PRINT_JOBS_WRITE)?;
    let intake = match body.advance.take() {
        Some(payment) => {
            user.require_permission(perm::ADVANCES_RECEIVE)?;
            let name = user.resolve_name(&state.db).await?;
            Some(IntakeAdvance {
                payment,
                receiver: Receiver {
                    user_id: user.user_id,
                    name,
                    device_id: device_id.0.clone(),
                },
            })
        }
        None => None,
    };
    let print_job = service::create_print_job(&state.db, body, device_id.0, intake).await?;
    state.reports_engine.invalidate_all();
    Ok(Json(ApiResponse::success(
        print_job,
        "Print job created successfully",
    )))
}

#[utoipa::path(delete, path = "/{id}", tag = modules::PRINT_JOBS,
    params(("id" = String, Path, description = "Print job ID or prefixed key"),
        ("If-Match" = i64, Header, description = "The job's `version` as last read")),
    request_body = DeleteJobRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Print job deleted", body = ApiResponse<PrintJob>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Print job not found", body = ErrorResponse),
        (status = 409, description = "Billed, handed back, changed elsewhere, or its held advance changed", body = ErrorResponse),
    )
)]
pub(super) async fn delete_print_job(
    user: CurrentUser,
    State(state): State<AppState>,
    device_id: DeviceId,
    if_match: IfMatch,
    Path(id): Path<String>,
    Json(body): Json<DeleteJobRequest>,
) -> AppResult<Json<ApiResponse<PrintJob>>> {
    user.require_permission(perm::JOBS_DELETE)?;
    let actor = WarrantyActor {
        name: user.resolve_name(&state.db).await?,
        user_id: user.user_id,
    };
    let print_job = service::delete_print_job(
        &state.db,
        &id,
        if_match.required()?,
        body,
        &actor,
        device_id.0,
    )
    .await?;
    state.reports_engine.invalidate_all();
    Ok(Json(ApiResponse::success(
        print_job,
        "Print job deleted successfully",
    )))
}

#[utoipa::path(get, path = "/{id}", tag = modules::PRINT_JOBS,
    params(("id" = String, Path, description = "Print job ID or prefixed key")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Get a print job", body = ApiResponse<PrintJob>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 404, description = "Print job not found", body = ErrorResponse),
    )
)]
pub(super) async fn get_print_job(
    _user: CurrentUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> AppResult<Json<ApiResponse<PrintJob>>> {
    let print_job = service::get_print_job_or_deleted(&state.db, &id).await?;
    Ok(Json(ApiResponse::success(
        print_job,
        "Print job retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/", tag = modules::PRINT_JOBS, params(PrintJobListQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "List print jobs with search, status filtering, and pagination", body = ApiResponse<PrintJobListResponse>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
    )
)]
pub(super) async fn list_print_jobs(
    _user: CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<PrintJobListQuery>,
) -> AppResult<Json<ApiResponse<PrintJobListResponse>>> {
    let response = service::list_print_jobs(&state.db, query).await?;
    Ok(Json(ApiResponse::success(
        response,
        "Print jobs retrieved successfully",
    )))
}

/// Routes of the print jobs module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_print_jobs, create_print_job))
        .routes(routes!(get_print_job, update_print_job, delete_print_job))
}

#[utoipa::path(patch, path = "/{id}", tag = modules::PRINT_JOBS,
    params(
        ("id" = String, Path, description = "Print job ID or prefixed key"),
        ("If-Match" = i64, Header, description = "The version of the job the change was made on"),
    ),
    request_body = UpdatePrintJobRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Print job updated", body = ApiResponse<PrintJob>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Print job not found", body = ErrorResponse),
        (status = 409, description = "The job changed since that version (`VERSION_CONFLICT`), or its work is locked", body = ErrorResponse),
    )
)]
pub(super) async fn update_print_job(
    user: CurrentUser,
    State(state): State<AppState>,
    device_id: DeviceId,
    if_match: IfMatch,
    Path(id): Path<String>,
    Json(body): Json<UpdatePrintJobRequest>,
) -> AppResult<Json<ApiResponse<PrintJob>>> {
    user.require_permission(perm::PRINT_JOBS_WRITE)?;
    let actor = WarrantyActor {
        user_id: user.user_id.clone(),
        name: user.resolve_name(&state.db).await?,
    };
    let print_job = service::update_print_job(
        &state.db,
        &id,
        if_match.required()?,
        body,
        device_id.0,
        &actor,
    )
    .await?;
    state.reports_engine.invalidate_all();
    Ok(Json(ApiResponse::success(
        print_job,
        "Print job updated successfully",
    )))
}
