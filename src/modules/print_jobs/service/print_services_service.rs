//! The shop's ready-made print services: a name (unique per shop, ignoring case and spaces;
//! the key is derived from it, see `print_service_key`), the usual price and cost of one unit
//! and the usual warranty. Never deleted: a job that used one keeps its own copy of the line, and
//! a service no longer offered is hidden (`active: false`).

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::cash_categories::normalize_name;
use crate::domain::print_jobs::{PrintService, SavePrintServiceRequest, print_service_key};
use crate::modules::print_jobs::model::PrintServiceDocument;
use crate::modules::print_jobs::repository::print_services_repository as print_services;
use mongodb::bson::DateTime as BsonDateTime;

const NAME_MAX: usize = 80;

/// The shop's services by name; hidden ones only when asked.
pub(crate) async fn list_services(db: &Db, include_hidden: bool) -> AppResult<Vec<PrintService>> {
    Ok(print_services::list(db)
        .await?
        .into_iter()
        .filter(|service| include_hidden || service.active)
        .map(PrintServiceDocument::into_print_service)
        .collect())
}

/// A checked request: name trimmed, price and cost not negative, warranty valid.
fn checked(body: SavePrintServiceRequest) -> AppResult<SavePrintServiceRequest> {
    let name = body.name.trim().to_string();
    if name.is_empty() {
        return Err(AppError::validation("Give the service a name."));
    }
    if name.chars().count() > NAME_MAX {
        return Err(AppError::validation(format!(
            "A service name can be at most {NAME_MAX} characters."
        )));
    }
    if body.unit_price_cents < 0 {
        return Err(AppError::validation("The price cannot be negative."));
    }
    if body.unit_cost_cents.is_some_and(|cents| cents < 0) {
        return Err(AppError::validation("The cost cannot be negative."));
    }
    Ok(SavePrintServiceRequest {
        name,
        unit_price_cents: body.unit_price_cents,
        unit_cost_cents: body.unit_cost_cents,
        warranty: body.warranty.validated()?,
        active: body.active,
    })
}

/// Refuses a name another service of the shop already has (spaces and case ignored), hidden
/// ones included. A new name is also refused when its derived key belongs to a service that was
/// since renamed, since the key is what makes two tills' copies one row; the refusal says which
/// service holds it now.
async fn ensure_name_free(db: &Db, name: &str, own_key: Option<&str>) -> AppResult<()> {
    let wanted = normalize_name(name);
    let services = print_services::list(db).await?;
    let mut others = services
        .iter()
        .filter(|service| Some(service.key.as_str()) != own_key);
    let refusal =
        |message: String| Err(AppError::conflict(codes::PRINT_SERVICE_NAME_TAKEN, message));
    if let Some(service) = others.find(|service| normalize_name(&service.name) == wanted) {
        return refusal(if service.active {
            format!("There is already a service called {}.", service.name)
        } else {
            format!(
                "There is already a hidden service called {}. Show it again instead.",
                service.name
            )
        });
    }
    let new_key = print_service_key(name);
    match services
        .iter()
        .find(|service| own_key.is_none() && service.key == new_key)
    {
        Some(service) => refusal(format!(
            "\"{name}\" was used by the service now called {}{}. Choose a different name, \
             or rename that service back.",
            service.name,
            if service.active { "" } else { " (hidden)" }
        )),
        None => Ok(()),
    }
}

/// Adds a service.
pub(crate) async fn create_service(
    db: &Db,
    body: SavePrintServiceRequest,
    device_id: Option<String>,
) -> AppResult<PrintService> {
    crate::core::logging::domain::tracked("print_jobs.service_created", async move {
        let body = checked(body)?;
        ensure_name_free(db, &body.name, None).await?;
        let now = BsonDateTime::now();
        let document = PrintServiceDocument {
            id: None,
            key: print_service_key(&body.name),
            name: body.name,
            unit_price_cents: body.unit_price_cents,
            unit_cost_cents: body.unit_cost_cents,
            warranty: body.warranty,
            active: body.active,
            version: 1,
            created_at: now,
            updated_at: now,
            updated_by_device: device_id,
        };
        Ok(print_services::insert(db, document)
            .await?
            .into_print_service())
    })
    .await
}

/// The refusal of a save made against an older copy than the stored one.
fn changed_meanwhile(expected: i64, current: PrintServiceDocument) -> AppError {
    let details = serde_json::json!({
        "expectedVersion": expected,
        "serverVersion": current.version,
        "updatedByDevice": current.updated_by_device,
        "server": current.into_print_service(),
    });
    AppError::conflict_with_details(
        codes::VERSION_CONFLICT,
        "This service was changed by someone else. Check the latest details and try again.",
        details,
    )
}

/// Replaces a service's name, price, cost, warranty and whether it is offered.
pub(crate) async fn update_service(
    db: &Db,
    key: &str,
    expected: i64,
    body: SavePrintServiceRequest,
    device_id: Option<String>,
) -> AppResult<PrintService> {
    crate::core::logging::domain::tracked("print_jobs.service_updated", async move {
        let body = checked(body)?;
        let mut document = print_services::find(db, key).await?.ok_or_else(|| {
            AppError::not_found_with_code("Print service not found", codes::PRINT_SERVICE_NOT_FOUND)
        })?;
        if document.version != expected {
            return Err(changed_meanwhile(expected, document));
        }
        ensure_name_free(db, &body.name, Some(key)).await?;
        document.name = body.name;
        document.unit_price_cents = body.unit_price_cents;
        document.unit_cost_cents = body.unit_cost_cents;
        document.warranty = body.warranty;
        document.active = body.active;
        document.version = expected + 1;
        document.updated_at = BsonDateTime::now();
        document.updated_by_device = device_id;
        if !print_services::replace(db, &document, expected).await? {
            let current = print_services::find(db, key).await?.ok_or_else(|| {
                AppError::not_found_with_code(
                    "Print service not found",
                    codes::PRINT_SERVICE_NOT_FOUND,
                )
            })?;
            return Err(changed_meanwhile(expected, current));
        }
        Ok(document.into_print_service())
    })
    .await
}

/// Converts a page of raw `print_service_templates` documents for the sync feed.
pub(crate) fn hydrate_sync_services(
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<PrintService>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(
                bson::deserialize_from_document::<PrintServiceDocument>(document)?
                    .into_print_service(),
            )
        })
        .collect()
}
