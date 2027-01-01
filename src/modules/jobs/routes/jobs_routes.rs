//! Handlers of `GET /jobs` and `GET /jobs/stats`.

use crate::app::AppState;
use crate::core::constants::{modules, permissions as perm};
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::jobs::{JobListQuery, JobListResponse, JobStage, JobStats, JobStatsQuery};
use crate::modules::jobs::service;
use axum::Json;
use axum::extract::{Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(get, path = "/", tag = modules::JOBS, params(JobListQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "One page of repair and print jobs, newest change first unless a sort is asked for", body = ApiResponse<JobListResponse>),
        (status = 400, description = "A blank filter, a date that is not a day, a range that ends before it starts, half a sort, or a page deeper than the list reaches", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "The deleted jobs were asked for without `jobs:delete`", body = ErrorResponse),
    )
)]
pub(super) async fn list_jobs(
    user: CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<JobListQuery>,
) -> AppResult<Json<ApiResponse<JobListResponse>>> {
    if query.stage == Some(JobStage::Deleted) {
        user.require_permission(perm::JOBS_DELETE)?;
    }
    let response = service::list_jobs(&state.db, query).await?;
    Ok(Json(ApiResponse::success(
        response,
        "Jobs retrieved successfully",
    )))
}

#[utoipa::path(get, path = "/stats", tag = modules::JOBS, params(JobStatsQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Today's numbers and the open, overdue and ready counts", body = ApiResponse<JobStats>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
    )
)]
pub(super) async fn get_job_stats(
    _user: CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<JobStatsQuery>,
) -> AppResult<Json<ApiResponse<JobStats>>> {
    let stats = service::get_job_stats(&state.db, query).await?;
    Ok(Json(ApiResponse::success(
        stats,
        "Job stats retrieved successfully",
    )))
}

/// Routes of the jobs module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_jobs))
        .routes(routes!(get_job_stats))
}
