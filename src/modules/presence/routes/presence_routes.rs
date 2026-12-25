use crate::app::AppState;
use crate::core::config::TenantMode;
use crate::core::constants::{codes, modules};
use crate::core::error::{AppError, AppResult};
use crate::core::middleware::auth::CurrentUser;
use crate::core::response::ErrorResponse;
use crate::modules::presence::service;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;
use uuid::Uuid;

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HeartbeatRequest {
    /// A UUID the page makes when it loads, so two tabs never overwrite each other.
    #[schema(value_type = String, format = "uuid")]
    pub tab_id: Uuid,
    /// Whether the tab is the one on screen (`document.visibilityState`).
    pub visible: bool,
}

/// Says that the caller has the POS open in a browser tab. Sent every 50 s and whenever the
/// tab is shown or hidden.
#[utoipa::path(
    put,
    path = "/",
    tag = modules::PRESENCE,
    security(("bearerAuth" = [])),
    request_body = HeartbeatRequest,
    responses(
        (status = 204, description = "Recorded"),
        (status = 401, description = "Missing or invalid token, or the account was deactivated", body = ErrorResponse),
        (status = 403, description = "A desktop's token: desktops are known by their sync", body = ErrorResponse),
        (status = 404, description = "Presence is not kept on this deployment", body = ErrorResponse),
        (status = 422, description = "`tabId` is not a UUID, or a field is missing", body = ErrorResponse),
    )
)]
pub(super) async fn heartbeat(
    user: CurrentUser,
    State(state): State<AppState>,
    Json(body): Json<HeartbeatRequest>,
) -> AppResult<StatusCode> {
    require_web_session(&state, &user)?;
    service::record_tab(&state.db, &user, body.tab_id, body.visible).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Says that a browser tab closed or signed out. Idempotent, and limited to the caller's shop.
#[utoipa::path(
    delete,
    path = "/{tab_id}",
    tag = modules::PRESENCE,
    security(("bearerAuth" = [])),
    params(("tab_id" = String, Path, description = "The `tabId` of the tab's heartbeats")),
    responses(
        (status = 204, description = "Forgotten (or already gone)"),
        (status = 400, description = "Not a UUID", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "A desktop's token", body = ErrorResponse),
        (status = 404, description = "Presence is not kept on this deployment", body = ErrorResponse),
    )
)]
pub(super) async fn leave(
    user: CurrentUser,
    State(state): State<AppState>,
    Path(tab_id): Path<Uuid>,
) -> AppResult<StatusCode> {
    require_web_session(&state, &user)?;
    service::forget_tab(&state.db, tab_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

fn require_web_session(state: &AppState, user: &CurrentUser) -> AppResult<()> {
    if state.config.tenant_mode != TenantMode::Multi {
        return Err(AppError::not_found_with_code(
            "Presence is not kept on this deployment",
            codes::PRESENCE_DISABLED,
        ));
    }
    if user.device_id.is_some() {
        return Err(AppError::forbidden_with_code(
            "A desktop is known by its sync, not by a heartbeat",
            codes::WEB_SESSION_REQUIRED,
        ));
    }
    Ok(())
}

/// Routes of the presence module.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(heartbeat))
        .routes(routes!(leave))
}
