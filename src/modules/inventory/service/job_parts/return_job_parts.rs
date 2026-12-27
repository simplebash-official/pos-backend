//! Putting back the stock parts a job took: when the bill that took them is voided, and when a
//! handed-back rework is reopened.

use crate::clients::uow::Unit;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::inventory::{SerialStatus, StockMovementType};
use crate::modules::inventory::repository;
use crate::modules::inventory::service::stock;
use mongodb::bson::oid::ObjectId;
use std::collections::{BTreeMap, BTreeSet};

/// Which parts to put back, and how the movements that bring them back are tagged.
#[derive(Debug)]
pub(crate) struct PartsReturn<'a> {
    /// The invoice or rework job the parts were taken for.
    pub reference: &'a str,
    /// The movement types that took them.
    pub taken_as: &'a [StockMovementType],
    pub returned_as: StockMovementType,
    pub note: &'a str,
}

/// Returns every stock part still out for `parts.reference` to the batch it came from, then puts
/// the units with serial numbers still sold against it back on the shelf. The movements say what
/// left stock, so a job edited or deleted since changes nothing.
///
/// When a bill is voided, call it once and after the bill's warranty replacements are undone:
/// those serials are theirs to release.
pub(crate) async fn return_job_parts(
    unit: impl Into<Unit<'_>>,
    parts: PartsReturn<'_>,
) -> AppResult<()> {
    let mut unit = unit.into();
    let movements =
        repository::stock::find_stock_movements_for_reference(&mut unit, parts.reference).await?;
    let mut still_out: BTreeMap<(ObjectId, String), i64> = BTreeMap::new();
    for movement in movements {
        if !parts.taken_as.contains(&movement.movement_type) {
            continue;
        }
        let batch_key = movement
            .batch_key
            .ok_or_else(|| AppError::internal("a movement that moved units names its batch"))?;
        *still_out
            .entry((movement.product_id, batch_key))
            .or_insert(0) -= movement.quantity_delta;
    }
    let mut products: BTreeSet<ObjectId> = BTreeSet::new();
    for ((product_id, batch_key), units) in still_out {
        if units <= 0 {
            continue;
        }
        stock::apply_stock_delta(
            &mut unit,
            product_id,
            Some(&batch_key),
            units,
            parts.returned_as,
            Some(parts.reference.to_string()),
            Some(parts.note.to_string()),
        )
        .await?;
        products.insert(product_id);
    }
    for product_id in products {
        let product = repository::product::find_product_by_id(&mut unit, product_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;
        let sold = repository::product_serial::find_serials_for_product(
            &mut unit,
            &product.key,
            Some(SerialStatus::Sold.as_str()),
        )
        .await?;
        for serial in sold {
            if serial.invoice_key.as_deref() != Some(parts.reference) {
                continue;
            }
            let serial_id = serial
                .id
                .ok_or_else(|| AppError::internal("persisted product serial has an id"))?;
            repository::product_serial::release_serial(&mut unit, serial_id, None).await?;
        }
    }
    Ok(())
}
