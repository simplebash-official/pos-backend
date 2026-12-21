use crate::app::AppState;
use crate::core::constants::{modules, permissions as perm};
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::middleware::sync_headers::{DeviceId, IfMatch};
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::bundles::{Bundle, BundleListQuery, BundleListResponse, BundleRequest};
use crate::modules::bundles::service;
use axum::Json;
use axum::extract::{Path, Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(get, path = "/", tag = modules::BUNDLES, params(BundleListQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Bundles by name, one page", body = ApiResponse<BundleListResponse>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
pub(super) async fn list_bundles(
    user: CurrentUser,
    State(state): State<AppState>,
    Query(query): Query<BundleListQuery>,
) -> AppResult<Json<ApiResponse<BundleListResponse>>> {
    user.require_permission(perm::BUNDLES_USE)?;
    let response = service::list_bundles(&state.db, query).await?;
    Ok(Json(ApiResponse::success(
        response,
        "Bundles retrieved successfully",
    )))
}

#[utoipa::path(post, path = "/", tag = modules::BUNDLES,
    request_body = BundleRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Bundle created", body = ApiResponse<Bundle>),
        (status = 400, description = "Validation error", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
pub(super) async fn create_bundle(
    user: CurrentUser,
    State(state): State<AppState>,
    device_id: DeviceId,
    Json(body): Json<BundleRequest>,
) -> AppResult<Json<ApiResponse<Bundle>>> {
    user.require_permission(perm::BUNDLES_MANAGE)?;
    let bundle = service::create_bundle(&state.db, body, device_id.0).await?;
    Ok(Json(ApiResponse::success(
        bundle,
        "Bundle created successfully",
    )))
}

#[utoipa::path(put, path = "/{key}", tag = modules::BUNDLES,
    params(("key" = String, Path, description = "The bundle's key (bnd_...)")),
    request_body = BundleRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Bundle replaced", body = ApiResponse<Bundle>),
        (status = 400, description = "Validation error or missing If-Match", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Bundle not found", body = ErrorResponse),
        (status = 409, description = "Version conflict", body = ErrorResponse),
    )
)]
pub(super) async fn replace_bundle(
    user: CurrentUser,
    State(state): State<AppState>,
    if_match: IfMatch,
    device_id: DeviceId,
    Path(key): Path<String>,
    Json(body): Json<BundleRequest>,
) -> AppResult<Json<ApiResponse<Bundle>>> {
    user.require_permission(perm::BUNDLES_MANAGE)?;
    let bundle =
        service::replace_bundle(&state.db, &key, body, if_match.required()?, device_id.0).await?;
    Ok(Json(ApiResponse::success(
        bundle,
        "Bundle updated successfully",
    )))
}

#[utoipa::path(delete, path = "/{key}", tag = modules::BUNDLES,
    params(("key" = String, Path, description = "The bundle's key (bnd_...)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Bundle deleted", body = ApiResponse<Bundle>),
        (status = 400, description = "Missing If-Match", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Bundle not found", body = ErrorResponse),
        (status = 409, description = "Version conflict", body = ErrorResponse),
    )
)]
pub(super) async fn delete_bundle(
    user: CurrentUser,
    State(state): State<AppState>,
    if_match: IfMatch,
    device_id: DeviceId,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<Bundle>>> {
    user.require_permission(perm::BUNDLES_MANAGE)?;
    let bundle = service::delete_bundle(&state.db, &key, if_match.required()?, device_id.0).await?;
    Ok(Json(ApiResponse::success(
        bundle,
        "Bundle deleted successfully",
    )))
}

/// Routes of the bundles module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_bundles, create_bundle))
        .routes(routes!(replace_bundle, delete_bundle))
}
