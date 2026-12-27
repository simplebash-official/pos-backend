//! The shop's ready-made print services: a name (unique per shop, ignoring case and spaces;
//! the key is derived from it, see `print_service_key`), the usual price and cost of one unit
//! and the usual warranty. Never deleted: a job that used one keeps its own copy of the line, and
//! a service no longer offered is hidden (`active: false`).

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::print_jobs::{PrintService, SavePrintServiceRequest, print_service_key};
use crate::modules::job_tickets;
use crate::modules::job_tickets::service::{SERVICE_CHANGED, ServiceEntry};
use crate::modules::print_jobs::model::PrintServiceDocument;
use crate::modules::print_jobs::repository::print_services_repository as print_services;
use mongodb::bson::DateTime as BsonDateTime;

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
    if body.unit_price_cents < 0 {
        return Err(AppError::validation("The price cannot be negative."));
    }
    if body.unit_cost_cents.is_some_and(|cents| cents < 0) {
        return Err(AppError::validation("The cost cannot be negative."));
    }
    Ok(SavePrintServiceRequest {
        name: job_tickets::service::clean_service_name(&body.name)?,
        unit_price_cents: body.unit_price_cents,
        unit_cost_cents: body.unit_cost_cents,
        warranty: body.warranty.validated()?,
        active: body.active,
    })
}

fn entry(service: &PrintServiceDocument) -> ServiceEntry<'_> {
    ServiceEntry {
        key: &service.key,
        name: &service.name,
        active: service.active,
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
        let key = print_service_key(&body.name);
        let services = print_services::list(db).await?;
        let services: Vec<_> = services.iter().map(entry).collect();
        let code = codes::PRINT_SERVICE_NAME_TAKEN;
        job_tickets::service::ensure_service_name_free(&services, &body.name, None, code)?;
        job_tickets::service::ensure_service_key_free(&services, &body.name, &key, code)?;
        let now = BsonDateTime::now();
        let document = PrintServiceDocument {
            id: None,
            key,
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
    AppError::version_conflict(
        SERVICE_CHANGED,
        expected,
        current.version,
        current.updated_by_device.clone(),
        current.into_print_service(),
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
        let services = print_services::list(db).await?;
        let services: Vec<_> = services.iter().map(entry).collect();
        let code = codes::PRINT_SERVICE_NAME_TAKEN;
        job_tickets::service::ensure_service_name_free(&services, &body.name, Some(key), code)?;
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
