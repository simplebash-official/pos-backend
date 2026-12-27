//! `/api/warranty-claims`: opening a claim and taking it through inspection, the manager's
//! decision, the supplier, the outcome and back to the customer.

use super::warranties_routes::actor;
use crate::app::AppState;
use crate::core::constants::{modules, permissions as perm};
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::core::middleware::sync_headers::DeviceId;
use crate::core::response::{ApiResponse, ErrorResponse};
use crate::domain::warranties::{
    ClaimListQuery, ClaimListResponse, CreateConditionRequest, DecideClaimRequest,
    InspectClaimRequest, OpenClaimRequest, OpenClaimsBatchRequest, OpenClaimsBatchResponse,
    PaidJobRequest, ProcessClaimRequest, ResolveClaimRequest, SendToSupplierRequest,
    SupplierReturnRequest, WarrantyClaim, WarrantyCondition, WarrantyConditionsResponse,
    WarrantySourceType,
};
use crate::modules::warranties::service;
use axum::Json;
use axum::extract::{Path, Query, State};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

#[utoipa::path(post, path = "/", tag = modules::WARRANTY_CLAIMS,
    request_body = OpenClaimRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Claim opened; the warranty is held until it is decided", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "No issue written, or an approval sent for a warranty in force", body = ErrorResponse),
        (status = 401, description = "Missing token, or the PIN is not a manager's or owner's", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Warranty or technician not found", body = ErrorResponse),
        (status = 409, description = "Cancelled, already under a claim, or run out without an approval", body = ErrorResponse),
    )
)]
/// Opens a claim. A warranty that has run out needs a manager or owner PIN and a reason.
pub(super) async fn open_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Json(body): Json<OpenClaimRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let caller = user.approval_caller(&state.db).await?;
    let claim = service::open_claim(&state.db, body, &actor, &caller, device_id).await?;
    Ok(Json(ApiResponse::success(claim, "Claim opened")))
}

#[utoipa::path(post, path = "/batch", tag = modules::WARRANTY_CLAIMS,
    request_body = OpenClaimsBatchRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "One result per item: the claim that was opened, or why that item was not", body = ApiResponse<OpenClaimsBatchResponse>),
        (status = 400, description = "No items, too many, a warranty twice, warranties of different invoices, or an approval nobody needs", body = ErrorResponse),
        (status = 401, description = "Missing token, or the PIN is not a manager's or owner's", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "A warranty was not found", body = ErrorResponse),
    )
)]
/// Opens one claim per warranty of one invoice. An item that cannot be opened is reported in
/// its result and never stops the others.
pub(super) async fn open_claims_batch(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Json(body): Json<OpenClaimsBatchRequest>,
) -> AppResult<Json<ApiResponse<OpenClaimsBatchResponse>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let caller = user.approval_caller(&state.db).await?;
    let response = service::open_claims_batch(&state.db, body, &actor, &caller, device_id).await?;
    Ok(Json(ApiResponse::success(response, "Claims processed")))
}

#[utoipa::path(post, path = "/process", tag = modules::WARRANTY_CLAIMS,
    request_body = ProcessClaimRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Claim opened, inspected and decided, with the decision's outcome carried out", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "Nothing written about what is wrong or what was found, a quantity below 1, or an approval that is not needed", body = ErrorResponse),
        (status = 401, description = "Missing token, or the PIN is not a manager's or owner's", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Warranty or product not found", body = ErrorResponse),
        (status = 409, description = "Cancelled, already under a claim, or the new unit cannot be given", body = ErrorResponse),
    )
)]
/// Takes a claim from the counter to its decision, and as far on as the outcome goes, in one
/// request. Staff send a manager or owner PIN and a reason; an Admin or Manager sends none.
pub(super) async fn process_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Json(body): Json<ProcessClaimRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let caller = user.approval_caller(&state.db).await?;
    let claim = service::process_claim(&state.db, body, &actor, &caller, device_id).await?;
    Ok(Json(ApiResponse::success(claim, "Claim processed")))
}

#[utoipa::path(get, path = "/", tag = modules::WARRANTY_CLAIMS,
    params(ClaimListQuery),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "A page of claims, oldest first", body = ApiResponse<ClaimListResponse>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
/// Lists claims for the queue, a warranty, an invoice or a supplier.
pub(super) async fn list_claims(
    State(state): State<AppState>,
    user: CurrentUser,
    Query(query): Query<ClaimListQuery>,
) -> AppResult<Json<ApiResponse<ClaimListResponse>>> {
    user.require_permission(perm::WARRANTIES_VIEW)?;
    let page = service::list_claims(&state.db, query).await?;
    Ok(Json(ApiResponse::success(page, "Claims retrieved")))
}

#[utoipa::path(get, path = "/{key}", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "The claim", body = ApiResponse<WarrantyClaim>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
    )
)]
/// One claim.
pub(super) async fn get_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTIES_VIEW)?;
    let claim = service::get_claim(&state.db, &key).await?;
    Ok(Json(ApiResponse::success(claim, "Claim retrieved")))
}

#[utoipa::path(post, path = "/{key}/inspect", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    request_body = InspectClaimRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Claim inspected", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "No notes written", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// Records what the inspection found.
pub(super) async fn inspect_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<InspectClaimRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let claim = service::inspect_claim(&state.db, &key, body, &actor).await?;
    Ok(Json(ApiResponse::success(claim, "Claim inspected")))
}

#[utoipa::path(post, path = "/{key}/decide", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    request_body = DecideClaimRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Claim decided", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "No reason given", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// A manager or the owner decides: repair, replace, refund or reject (PIN and reason).
pub(super) async fn decide_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<DecideClaimRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let caller = user.approval_caller(&state.db).await?;
    let claim = service::decide_claim(&state.db, &key, body, &actor, &caller).await?;
    Ok(Json(ApiResponse::success(claim, "Claim decided")))
}

#[utoipa::path(post, path = "/{key}/supplier/send", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    request_body = SendToSupplierRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Sent to the supplier", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "The expected return day is not a date or is past", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// Sends the item on to a supplier or maker.
pub(super) async fn send_to_supplier(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<SendToSupplierRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let claim = service::send_to_supplier(&state.db, &key, body, &actor).await?;
    Ok(Json(ApiResponse::success(claim, "Sent to the supplier")))
}

#[utoipa::path(post, path = "/{key}/supplier/return", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    request_body = SupplierReturnRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Back from the supplier", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "Malformed request", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// Records that the item is back from the supplier and what they did.
pub(super) async fn supplier_return(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
    Json(body): Json<SupplierReturnRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let claim = service::supplier_return(&state.db, &key, body, &actor).await?;
    Ok(Json(ApiResponse::success(claim, "Back from the supplier")))
}

#[utoipa::path(post, path = "/{key}/resolve", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    request_body = ResolveClaimRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Claim resolved", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "A replacement sent for a repair", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// Finishes a repair, or gives the replacement unit (taken from stock).
pub(super) async fn resolve_claim(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Path(key): Path<String>,
    Json(body): Json<ResolveClaimRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let claim = service::resolve_claim(&state.db, &key, body, &actor, device_id).await?;
    Ok(Json(ApiResponse::success(claim, "Claim resolved")))
}

#[utoipa::path(post, path = "/{key}/return", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Given back to the customer", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "Malformed request", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, or changed by someone else meanwhile", body = ErrorResponse),
    )
)]
/// Hands the item back to the customer.
pub(super) async fn return_to_customer(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let actor = actor(&state, &user).await?;
    let claim = service::return_to_customer(&state.db, &key, &actor).await?;
    Ok(Json(ApiResponse::success(
        claim,
        "Given back to the customer",
    )))
}

#[utoipa::path(post, path = "/{key}/paid-repair", tag = modules::WARRANTY_CLAIMS,
    request_body = PaidJobRequest,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Paid repair opened", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "The customer has no name or phone for a repair job", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim, warranty or original job not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, changed by someone else meanwhile, or about print work", body = ErrorResponse),
    )
)]
/// Opens a paid repair job for an item whose claim was rejected.
pub(super) async fn convert_to_paid_repair(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Path(key): Path<String>,
    Json(body): Json<PaidJobRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    user.require_permission(perm::REPAIRS_WRITE)?;
    let actor = actor(&state, &user).await?;
    let claim = service::convert_to_paid_repair(&state.db, &key, &actor, device_id, body).await?;
    Ok(Json(ApiResponse::success(claim, "Paid repair opened")))
}

#[utoipa::path(post, path = "/{key}/paid-print-job", tag = modules::WARRANTY_CLAIMS,
    request_body = PaidJobRequest,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Paid print job opened", body = ApiResponse<WarrantyClaim>),
        (status = 400, description = "No customer for the print job", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim, warranty or original job not found", body = ErrorResponse),
        (status = 409, description = "Not allowed from where the claim is, changed by someone else meanwhile, or not about print work", body = ErrorResponse),
    )
)]
/// Opens a paid print job for print work whose claim was rejected.
pub(super) async fn convert_to_paid_print_job(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Path(key): Path<String>,
    Json(body): Json<PaidJobRequest>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    user.require_permission(perm::PRINT_JOBS_WRITE)?;
    let actor = actor(&state, &user).await?;
    let claim =
        service::convert_to_paid_print_job(&state.db, &key, &actor, device_id, body).await?;
    Ok(Json(ApiResponse::success(claim, "Paid print job opened")))
}

#[utoipa::path(post, path = "/{key}/rework", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Claim key (`wcl_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Rework job opened", body = ApiResponse<WarrantyClaim>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Claim, warranty or original job not found", body = ErrorResponse),
        (status = 409, description = "Not decided as a repair, already resolved or reworked, or the warranty is not on repair or print work", body = ErrorResponse),
    )
)]
/// Opens the free rework job for a claim on repair or print work decided as a repair. Needs the
/// write permission of the kind of job it opens.
pub(super) async fn open_rework(
    State(state): State<AppState>,
    user: CurrentUser,
    DeviceId(device_id): DeviceId,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<WarrantyClaim>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let job_permission = match service::claim_source(&state.db, &key).await? {
        WarrantySourceType::Print => perm::PRINT_JOBS_WRITE,
        WarrantySourceType::Repair | WarrantySourceType::ProductSale => perm::REPAIRS_WRITE,
    };
    user.require_permission(job_permission)?;
    let actor = actor(&state, &user).await?;
    let claim = service::open_rework(&state.db, &key, &actor, device_id).await?;
    Ok(Json(ApiResponse::success(claim, "Rework job opened")))
}

#[utoipa::path(get, path = "/conditions", tag = modules::WARRANTY_CLAIMS,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Active condition checklist options for the shop", body = ApiResponse<WarrantyConditionsResponse>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
/// Lists the active condition checklist templates for the shop.
pub(super) async fn list_conditions(
    State(state): State<AppState>,
    user: CurrentUser,
) -> AppResult<Json<ApiResponse<WarrantyConditionsResponse>>> {
    user.require_permission(perm::WARRANTIES_VIEW)?;
    let response = service::list_conditions(&state.db).await?;
    Ok(Json(ApiResponse::success(response, "Conditions retrieved")))
}

#[utoipa::path(post, path = "/conditions", tag = modules::WARRANTY_CLAIMS,
    request_body = CreateConditionRequest,
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Condition template created or activated", body = ApiResponse<WarrantyCondition>),
        (status = 400, description = "Invalid or empty name", body = ErrorResponse),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
    )
)]
/// Creates or activates a condition checklist option for the shop.
pub(super) async fn create_condition(
    State(state): State<AppState>,
    user: CurrentUser,
    Json(body): Json<CreateConditionRequest>,
) -> AppResult<Json<ApiResponse<WarrantyCondition>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let condition = service::create_condition(&state.db, &body.name).await?;
    Ok(Json(ApiResponse::success(condition, "Condition created")))
}

#[utoipa::path(delete, path = "/conditions/{key}", tag = modules::WARRANTY_CLAIMS,
    params(("key" = String, Path, description = "Condition key (`wcon_…`)")),
    security(("bearerAuth" = [])),
    responses(
        (status = 200, description = "Condition template deactivated", body = ApiResponse<WarrantyCondition>),
        (status = 401, description = "Missing or invalid token", body = ErrorResponse),
        (status = 403, description = "Permission denied", body = ErrorResponse),
        (status = 404, description = "Condition not found", body = ErrorResponse),
    )
)]
/// Deactivates a condition checklist option so it no longer appears in future claim intakes.
pub(super) async fn delete_condition(
    State(state): State<AppState>,
    user: CurrentUser,
    Path(key): Path<String>,
) -> AppResult<Json<ApiResponse<WarrantyCondition>>> {
    user.require_permission(perm::WARRANTY_CLAIMS_RECORD)?;
    let condition = service::delete_condition(&state.db, &key).await?;
    Ok(Json(ApiResponse::success(condition, "Condition deleted")))
}

/// Routes of `/api/warranty-claims`.
pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        // Condition checklist templates.
        .routes(routes!(list_conditions, create_condition))
        .routes(routes!(delete_condition))
        // Reads.
        .routes(routes!(open_claim, list_claims))
        .routes(routes!(get_claim))
        // Several claims of one invoice in one request.
        .routes(routes!(open_claims_batch))
        // The whole claim, up to its outcome, in one request.
        .routes(routes!(process_claim))
        // Steps, in lifecycle order.
        .routes(routes!(inspect_claim))
        .routes(routes!(decide_claim))
        .routes(routes!(send_to_supplier))
        .routes(routes!(supplier_return))
        .routes(routes!(resolve_claim))
        .routes(routes!(return_to_customer))
        .routes(routes!(convert_to_paid_repair))
        .routes(routes!(convert_to_paid_print_job))
        .routes(routes!(open_rework))
}
