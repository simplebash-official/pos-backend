use crate::app::AppState;
use crate::core::constants::modules;
use crate::core::error::AppResult;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::modules::presence::model::PresenceSnapshot;
use crate::modules::presence::service;
use crate::modules::tenants::routes::authorize_internal;
use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use chrono::Utc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

/// Every shop with someone online right now. Requires `X-Provision-Secret`.
#[utoipa::path(
    get,
    path = "/presence",
    tag = modules::PRESENCE,
    responses(
        (status = 200, description = "Online shops with their web users and desktops", body = ApiResponse<PresenceSnapshot>),
        (status = 401, description = "Missing or wrong provisioning secret", body = ErrorResponse),
        (status = 404, description = "The endpoint is not enabled on this deployment", body = ErrorResponse),
    )
)]
pub(super) async fn online_shops(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> AppResult<Json<ApiResponse<PresenceSnapshot>>> {
    authorize_internal(&state, &headers)?;
    let snapshot = service::snapshot(&state.db, Utc::now()).await?;
    Ok(Json(ApiResponse::success(snapshot, "Online shops")))
}

/// The internal (server-to-server) presence route, mounted under `/api/internal`.
pub fn internal_router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(online_shops))
}
