//! Internal operator endpoint to list recent business activities for a given shop.

use super::tenants_routes::authorize;
use crate::app::AppState;
use crate::core::constants::modules;
use crate::core::error::AppResult;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::modules::tenants::console::{ShopActivitiesQuery, ShopActivitiesResponse};
use crate::modules::tenants::{console, service};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;

/// Retrieves a unified, chronological activity feed for a shop tenant.
/// Can optionally filter by `userKey` and `kind`. Requires `x-provision-secret`.
#[utoipa::path(
    get,
    path = "/tenants/{tenant_id}/activities",
    tag = modules::TENANTS,
    params(
        ("tenant_id" = String, Path, description = "The identity service's tenant id (`tnt_...`)"),
        ShopActivitiesQuery,
    ),
    responses(
        (status = 200, description = "Paginated activity feed", body = ApiResponse<ShopActivitiesResponse>),
        (status = 401, description = "Missing or wrong provisioning secret", body = ErrorResponse),
        (status = 404, description = "Unknown shop, or the endpoint is not enabled on this deployment", body = ErrorResponse),
    )
)]
pub(super) async fn shop_activities(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(tenant_id): Path<String>,
    Query(query): Query<ShopActivitiesQuery>,
) -> AppResult<Json<ApiResponse<ShopActivitiesResponse>>> {
    authorize(&state, &headers)?;
    let activities = service::in_shop(
        &state.db,
        tenant_id.trim(),
        console::shop_activities(&state.db, query),
    )
    .await?;
    Ok(Json(ApiResponse::success(activities, "Shop activities")))
}
