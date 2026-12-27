use crate::clients::db::Db;
use crate::clients::uow::{Unit, retry_conflicts};
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::calculate_pagination;
use crate::domain::inventory::{
    BatchSource, LowStockItem, LowStockResponse, StockAdjustmentRequest, StockAdjustmentResponse,
    StockMovementListQuery, StockMovementListResponse, StockMovementType, StockMovementsResponse,
};
use crate::modules::inventory::model::{ProductDocument, StockMovementDocument};
use crate::modules::inventory::repository;
use crate::modules::inventory::service::product_serial;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, doc};

/// Manual stock adjustment via `PATCH /products/{id}/stock`. A negative
/// delta takes units out of the named batch; a positive delta brings units
/// in as a new `adjustment` batch with its own cost and selling price (stock
/// never exists outside a batch). A serialized product's units go in and out by serial number, in
/// the same transaction as the quantity. Echoes back the pre-adjustment quantity so
/// a client can display the change without a second request.
pub(crate) async fn adjust_stock(
    db: &Db,
    id: ObjectId,
    body: StockAdjustmentRequest,
) -> AppResult<StockAdjustmentResponse> {
    crate::core::logging::domain::tracked("inventory.stock_adjusted", async move {
        let product = repository::product::find_product_by_id(db, id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;
        if product.is_service {
            return Err(AppError::validation(format!(
                "{} is a service item: it has no stock",
                product.name
            )));
        }

        let serials = body.serial_numbers.unwrap_or_default();
        let (previous_stock_quantity, updated) = match body.delta {
            0 => return Err(AppError::validation("Adjustment delta cannot be 0")),
            delta if delta < 0 => {
                let batch_key = body.batch_key.as_deref().ok_or_else(|| {
                    AppError::validation("Taking stock out needs the batchKey it comes from")
                })?;
                let batch = repository::stock_batch::find_batch_by_key(db, batch_key)
                    .await?
                    .filter(|batch| batch.product_key == product.key)
                    .ok_or_else(|| super::super::stock_batch::batch_not_found(batch_key))?;
                if !product.is_serialized && !serials.is_empty() {
                    return Err(AppError::validation(format!(
                        "{} is not serialized — remove its serial numbers",
                        product.name
                    )));
                }
                if serials.len() as i64 > -delta {
                    return Err(AppError::validation(
                        "More serial numbers were given than units taken out",
                    ));
                }
                retry_conflicts(|| async {
                    let mut tx = db.begin().await?;
                    let adjusted = apply_stock_delta(
                        &mut tx,
                        id,
                        Some(&batch.key),
                        delta,
                        StockMovementType::ManualAdjustment,
                        None,
                        body.reason.clone(),
                    )
                    .await?;
                    for serial_number in &serials {
                        product_serial::write_off_serial(
                            &mut tx,
                            &product.key,
                            &batch.key,
                            serial_number,
                        )
                        .await?;
                    }
                    if product.is_serialized && (serials.len() as i64) < -delta {
                        require_unit_per_serial(&mut tx, &batch.key).await?;
                    }
                    tx.commit().await?;
                    Ok(adjusted)
                })
                .await?
            }
            delta => {
                let (Some(unit_cost_cents), Some(selling_price_cents)) =
                    (body.unit_cost_cents, body.selling_price_cents)
                else {
                    return Err(AppError::validation(
                        "Adding stock needs the unitCostCents and sellingPriceCents of the new units",
                    ));
                };
                let previous = product.stock_quantity;
                product_serial::check_incoming_serials(
                    db,
                    &product.name,
                    product.is_serialized,
                    delta,
                    &serials,
                )
                .await?;
                let batch = super::super::stock_batch::NewBatch {
                    product_id: id,
                    product_key: product.key.clone(),
                    source: BatchSource::Adjustment,
                    purchase_key: None,
                    supplier_key: None,
                    quantity: delta,
                    unit_cost_cents,
                    selling_price_cents,
                    received_at: BsonDateTime::now(),
                    movement_type: StockMovementType::ManualAdjustment,
                    reference_id: None,
                    note: body.reason,
                    serial_numbers: serials,
                };
                retry_conflicts(|| async {
                    let mut tx = db.begin().await?;
                    super::super::stock_batch::create_batch(&mut tx, batch.clone()).await?;
                    tx.commit().await?;
                    Ok(())
                })
                .await?;
                let updated = repository::product::find_product_by_id(db, id)
                    .await?
                    .expect("product was just adjusted and must exist");
                (previous, updated)
            }
        };

        Ok(StockAdjustmentResponse {
            id: updated
                .id
                .expect("persisted product document must have an id")
                .to_hex(),
            key: updated.key,
            sku: updated.sku,
            name: updated.name,
            stock_quantity: updated.stock_quantity,
            previous_stock_quantity,
            delta: body.delta,
            updated_at: updated.updated_at.to_chrono(),
        })
    })
    .await
}

/// Refuses to leave a batch with more serial numbers in stock than units: some of the units just
/// taken out were not named. Units that never had a serial can still be taken out unnamed.
async fn require_unit_per_serial(unit: impl Into<Unit<'_>>, batch_key: &str) -> AppResult<()> {
    let mut unit = unit.into();
    let batch = repository::stock_batch::find_batch_by_key(&mut unit, batch_key)
        .await?
        .ok_or_else(|| super::super::stock_batch::batch_not_found(batch_key))?;
    let tracked = repository::product_serial::count_in_stock_serials(&mut unit, batch_key).await?;
    if tracked > batch.remaining_quantity {
        return Err(AppError::validation(
            "Name the serial number of each unit taken out",
        ));
    }
    Ok(())
}

/// Applies a signed `delta` to one batch of a product and to the product's
/// total, and records the change as a `StockMovement` carrying the batch key
/// — the three are always written together, never independently (see the
/// module banner). Every unit of stock lives in a batch, so a quantity change
/// always names one; only the audit-only return movements (`delta == 0`)
/// carry no batch. Rejects with `INSUFFICIENT_STOCK` rather than clamping to
/// zero, since a delta larger than what the batch holds is almost always a
/// bug (e.g. a double-submitted sale) that should surface as an error. The
/// batch is moved first because its guard is the stricter one; if the
/// product write then fails, the batch move is undone so the two never
/// disagree. This is the one place stock is ever mutated, so every caller
/// gets the same guard and audit trail for free.
pub(crate) async fn apply_stock_delta(
    unit: impl Into<Unit<'_>>,
    id: ObjectId,
    batch_key: Option<&str>,
    delta: i64,
    movement_type: StockMovementType,
    reference_id: Option<String>,
    note: Option<String>,
) -> AppResult<(i64, ProductDocument)> {
    let mut unit = unit.into();
    if delta != 0 && batch_key.is_none() {
        return Err(AppError::internal(
            "A stock quantity change must name the batch it moves",
        ));
    }

    if let Some(batch_key) = batch_key
        && delta != 0
        && repository::stock_batch::adjust_batch_remaining(&mut unit, batch_key, delta)
            .await?
            .is_none()
    {
        let batch = repository::stock_batch::find_batch_by_key(&mut unit, batch_key)
            .await?
            .ok_or_else(|| super::super::stock_batch::batch_not_found(batch_key))?;
        let name = repository::product::find_product_by_id(&mut unit, id)
            .await?
            .map(|product| product.name)
            .unwrap_or_default();
        return Err(insufficient_stock(
            batch.remaining_quantity,
            -delta,
            &name,
            serde_json::json!({
                "available": batch.remaining_quantity,
                "requested": -delta,
                "productId": id.to_hex(),
                "batchKey": batch_key,
                "sellingPriceCents": batch.selling_price_cents,
            }),
        ));
    }

    let adjusted = repository::product::adjust_product_stock_pipeline(&mut unit, id, delta).await;
    let (previous_stock_quantity, updated) = match adjusted {
        Ok(Some(result)) => result,
        failed => {
            if let Some(batch_key) = batch_key
                && delta != 0
            {
                repository::stock_batch::adjust_batch_remaining(&mut unit, batch_key, -delta)
                    .await?;
            }
            failed?;
            let existing = repository::product::find_product_by_id(&mut unit, id)
                .await?
                .ok_or_else(|| {
                    AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
                })?;
            return Err(insufficient_stock(
                existing.stock_quantity,
                -delta,
                &existing.name,
                serde_json::json!({
                    "available": existing.stock_quantity,
                    "requested": -delta,
                    "productId": id.to_hex(),
                }),
            ));
        }
    };

    let now = BsonDateTime::now();
    let movement_key = generate_id(prefixes::STOCK_MOVEMENT);
    repository::stock::insert_stock_movement(
        &mut unit,
        StockMovementDocument {
            id: None,
            key: movement_key.clone(),
            product_id: id,
            batch_key: batch_key.map(str::to_string),
            quantity_delta: delta,
            movement_type,
            reference_id,
            note,
            version: 1,
            created_at: now,
            updated_at: now,
            deleted_at: None,
            updated_by_device: None,
        },
    )
    .await?;

    if let Some(alert_level) = updated.min_stock_threshold
        && crossed_into_low_stock(previous_stock_quantity, updated.stock_quantity, alert_level)
    {
        super::low_stock_alert::announce(&mut unit, &updated, alert_level, &movement_key).await?;
    }

    Ok((previous_stock_quantity, updated))
}

/// True only for the movement that takes stock from above the product's alert level to at or
/// below it, or that empties it: a product already low does not raise again on every sale, but
/// running out always does. Only called for a product that has an alert level; one without
/// never raises.
#[must_use]
fn crossed_into_low_stock(previous: i64, current: i64, alert_level: i64) -> bool {
    (previous > alert_level && current <= alert_level) || (previous > 0 && current <= 0)
}

fn insufficient_stock(
    available: i64,
    requested: i64,
    name: &str,
    details: serde_json::Value,
) -> AppError {
    let message = format!(
        "Only {available} unit{} of {name} {} left in stock (asked for {requested}).",
        if available == 1 { "" } else { "s" },
        if available == 1 { "is" } else { "are" },
    );
    AppError::conflict_with_details(codes::INSUFFICIENT_STOCK, message, details)
}

/// Converts a page of raw `stock_movements` documents — as read by the sync
/// module's cursor scan — into the `StockMovement` shape the REST reads
/// return. Needs no lookups: a movement carries everything it exposes.
/// See `service::product::hydrate_sync_documents` for why the two feeds
/// must agree.
pub(crate) fn hydrate_sync_documents(
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<crate::domain::inventory::StockMovement>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(
                bson::deserialize_from_document::<StockMovementDocument>(document)?
                    .into_stock_movement(),
            )
        })
        .collect()
}

/// Unfiltered, paginated listing of all stock movements for delta/offline sync.
pub(crate) async fn list_stock_movements(
    db: &Db,
    query: StockMovementListQuery,
) -> AppResult<StockMovementListResponse> {
    let mut filter = doc! { "deleted_at": { "$exists": false } };

    if let Some(ref pid_str) = query.product_id
        && !pid_str.is_empty()
    {
        let pid =
            ObjectId::parse_str(pid_str).map_err(|_| AppError::validation("Invalid product ID"))?;
        filter.insert("product_id", pid);
    }

    if let Some(mtype) = query.movement_type {
        let mtype_str = mtype.as_str();
        filter.insert("movement_type", mtype_str);
    }

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 500);

    let (documents, total) =
        repository::stock::list_stock_movements_paginated(db, filter, skip, limit as i64).await?;

    let total_pages = if total == 0 {
        1
    } else {
        (total as f64 / limit as f64).ceil() as u64
    };

    let items = documents
        .into_iter()
        .map(StockMovementDocument::into_stock_movement)
        .collect();

    Ok(StockMovementListResponse {
        items,
        pagination: crate::domain::inventory::PaginationMeta {
            page,
            limit,
            total,
            total_pages,
        },
    })
}

/// Products with an alert level that are at or below it.
pub(crate) async fn low_stock(db: &Db) -> AppResult<LowStockResponse> {
    let documents = repository::product::find_low_stock_products(db).await?;

    // A product without an alert level is never low, so it has no place on this list.
    let items: Vec<LowStockItem> = documents
        .into_iter()
        .filter_map(|document| {
            let alert_level = document.min_stock_threshold?;
            Some(LowStockItem {
                id: document
                    .id
                    .expect("persisted product document must have an id")
                    .to_hex(),
                key: document.key,
                sku: document.sku,
                name: document.name,
                stock_quantity: document.stock_quantity,
                min_stock_threshold: alert_level,
                deficit: alert_level - document.stock_quantity,
            })
        })
        .collect();

    let total = items.len() as u64;

    Ok(LowStockResponse { items, total })
}

/// The audit-trail history for one product. 404s if the product itself
/// doesn't exist (rather than just returning an empty list), so a typo'd
/// id is distinguishable from a real product with no movements yet.
pub(crate) async fn product_movements(db: &Db, id: ObjectId) -> AppResult<StockMovementsResponse> {
    if repository::product::find_product_by_id(db, id)
        .await?
        .is_none()
    {
        return Err(AppError::not_found_with_code(
            "Product not found",
            codes::PRODUCT_NOT_FOUND,
        ));
    }

    let documents = repository::stock::find_stock_movements_for_product(db, id).await?;
    let movements = documents
        .into_iter()
        .map(StockMovementDocument::into_stock_movement)
        .collect();

    Ok(StockMovementsResponse { movements })
}

#[cfg(test)]
mod low_stock_tests {
    use super::crossed_into_low_stock;

    #[test]
    fn only_the_crossing_movement_raises() {
        assert!(crossed_into_low_stock(6, 5, 5), "reaching the level counts");
        assert!(crossed_into_low_stock(3, 0, 1));
        assert!(!crossed_into_low_stock(5, 4, 5), "already low before");
        assert!(crossed_into_low_stock(1, 0, 2), "running out always raises");
        assert!(
            !crossed_into_low_stock(0, 0, 2),
            "an empty product stays quiet"
        );
        assert!(!crossed_into_low_stock(9, 7, 5), "still above");
        assert!(!crossed_into_low_stock(4, 9, 5), "a restock never raises");
    }
}
