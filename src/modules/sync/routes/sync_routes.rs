use crate::app::AppState;
use crate::core::config::TenantMode;
use crate::core::constants::modules;
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::sync::SyncStatusResponse;
use crate::modules::tenants::repository as tenants_repository;
use axum::Json;
use axum::extract::State;
use chrono::Utc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

/// Routes of the sync module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(sync_status))
        .merge(crate::modules::sync::routes_v2::router())
        .merge(crate::modules::sync::routes_local::router())
}

#[utoipa::path(get, path = "/status", tag = modules::SYNC,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Server time, and whether this cloud shop finished its first-time setup", body = ApiResponse<SyncStatusResponse>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
    )
)]
pub(super) async fn sync_status(
    current_user: CurrentUser,
    State(state): State<AppState>,
) -> AppResult<Json<ApiResponse<SyncStatusResponse>>> {
    let mut result = SyncStatusResponse {
        server_time: Utc::now(),
        setup_completed: false,
        sample_data_loaded: false,
    };
    // A cloud shop reports whether its own first-time setup is done, so a device
    // joining it knows whether to offer the demo/clean choice.
    if state.config.tenant_mode == TenantMode::Multi
        && let Some(tenant_id) = current_user.tenant_id.as_deref()
        && let Some(tenant) = tenants_repository::find_tenant_by_key(&state.db, tenant_id).await?
    {
        result.setup_completed = tenant.setup_completed;
        result.sample_data_loaded = tenant.sample_data_loaded;
    }
    Ok(Json(ApiResponse::success(result, "Sync status retrieved")))
}
