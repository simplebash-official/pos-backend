//! The shop's ready-made repair services: a name (unique per shop, ignoring case and spaces;
//! the key is derived from it, see `repair_service_key`), the usual
//! labour and cost and the usual warranty. Never deleted: a job that used one keeps its own copy
//! of the item, and a service no longer offered is hidden (`active: false`).

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::repairs::{RepairService, SaveRepairServiceRequest, repair_service_key};
use crate::modules::job_tickets;
use crate::modules::job_tickets::service::{SERVICE_CHANGED, ServiceEntry};
use crate::modules::repairs::model::RepairServiceDocument;
use crate::modules::repairs::repository::repair_services_repository as repair_services;
use mongodb::bson::DateTime as BsonDateTime;

/// The shop's services by name; hidden ones only when asked.
pub(crate) async fn list_services(db: &Db, include_hidden: bool) -> AppResult<Vec<RepairService>> {
    Ok(repair_services::list(db)
        .await?
        .into_iter()
        .filter(|service| include_hidden || service.active)
        .map(RepairServiceDocument::into_repair_service)
        .collect())
}

/// A checked request: name trimmed, labour and cost not negative, warranty valid.
fn checked(body: SaveRepairServiceRequest) -> AppResult<SaveRepairServiceRequest> {
    if body.labor_cents < 0 {
        return Err(AppError::validation("Fee cannot be negative."));
    }
    if body.labor_cost_cents.is_some_and(|cents| cents < 0) {
        return Err(AppError::validation("The cost cannot be negative."));
    }
    Ok(SaveRepairServiceRequest {
        name: job_tickets::service::clean_service_name(&body.name)?,
        labor_cents: body.labor_cents,
        labor_cost_cents: body.labor_cost_cents,
        warranty: body.warranty.validated()?,
        active: body.active,
    })
}

fn entry(service: &RepairServiceDocument) -> ServiceEntry<'_> {
    ServiceEntry {
        key: &service.key,
        name: &service.name,
        active: service.active,
    }
}

/// Adds a service.
pub(crate) async fn create_service(
    db: &Db,
    body: SaveRepairServiceRequest,
    device_id: Option<String>,
) -> AppResult<RepairService> {
    crate::core::logging::domain::tracked("repairs.service_created", async move {
        let body = checked(body)?;
        let key = repair_service_key(&body.name);
        let services = repair_services::list(db).await?;
        let services: Vec<_> = services.iter().map(entry).collect();
        let code = codes::REPAIR_SERVICE_NAME_TAKEN;
        job_tickets::service::ensure_service_name_free(&services, &body.name, None, code)?;
        job_tickets::service::ensure_service_key_free(&services, &body.name, &key, code)?;
        let now = BsonDateTime::now();
        let document = RepairServiceDocument {
            id: None,
            key,
            name: body.name,
            labor_cents: body.labor_cents,
            labor_cost_cents: body.labor_cost_cents,
            warranty: body.warranty,
            active: body.active,
            version: 1,
            created_at: now,
            updated_at: now,
            updated_by_device: device_id,
        };
        Ok(repair_services::insert(db, document)
            .await?
            .into_repair_service())
    })
    .await
}

/// The refusal of a save made against an older copy than the stored one.
fn changed_meanwhile(expected: i64, current: RepairServiceDocument) -> AppError {
    AppError::version_conflict(
        SERVICE_CHANGED,
        expected,
        current.version,
        current.updated_by_device.clone(),
        current.into_repair_service(),
    )
}

/// Replaces a service's name, labour, cost, warranty and whether it is offered.
pub(crate) async fn update_service(
    db: &Db,
    key: &str,
    expected: i64,
    body: SaveRepairServiceRequest,
    device_id: Option<String>,
) -> AppResult<RepairService> {
    crate::core::logging::domain::tracked("repairs.service_updated", async move {
        let body = checked(body)?;
        let mut document = repair_services::find(db, key).await?.ok_or_else(|| {
            AppError::not_found_with_code(
                "Repair service not found",
                codes::REPAIR_SERVICE_NOT_FOUND,
            )
        })?;
        if document.version != expected {
            return Err(changed_meanwhile(expected, document));
        }
        let services = repair_services::list(db).await?;
        let services: Vec<_> = services.iter().map(entry).collect();
        let code = codes::REPAIR_SERVICE_NAME_TAKEN;
        job_tickets::service::ensure_service_name_free(&services, &body.name, Some(key), code)?;
        document.name = body.name;
        document.labor_cents = body.labor_cents;
        document.labor_cost_cents = body.labor_cost_cents;
        document.warranty = body.warranty;
        document.active = body.active;
        document.version = expected + 1;
        document.updated_at = BsonDateTime::now();
        document.updated_by_device = device_id;
        if !repair_services::replace(db, &document, expected).await? {
            let current = repair_services::find(db, key).await?.ok_or_else(|| {
                AppError::not_found_with_code(
                    "Repair service not found",
                    codes::REPAIR_SERVICE_NOT_FOUND,
                )
            })?;
            return Err(changed_meanwhile(expected, current));
        }
        Ok(document.into_repair_service())
    })
    .await
}

/// Converts a page of raw `repair_service_templates` documents for the sync feed.
pub(crate) fn hydrate_sync_services(
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<RepairService>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(
                bson::deserialize_from_document::<RepairServiceDocument>(document)?
                    .into_repair_service(),
            )
        })
        .collect()
}
