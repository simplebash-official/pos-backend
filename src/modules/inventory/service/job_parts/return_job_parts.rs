//! Putting back what a voided bill took out of stock for repair and print jobs.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::inventory::{SerialStatus, StockMovementType};
use crate::modules::inventory::repository;
use crate::modules::inventory::service::{product_serial, stock};
use mongodb::bson::oid::ObjectId;
use std::collections::BTreeSet;

/// Returns every stock part `invoice_key` took for repair and print jobs: one movement back into
/// the same batch for each movement out, then the units with serial numbers still sold on that
/// invoice. The movements say what left stock, so a job edited or deleted since changes nothing.
///
/// Call it once per void, after the bill's warranty replacements are undone: those serials are
/// theirs to release.
pub(crate) async fn return_job_parts(
    db: &Db,
    invoice_key: &str,
    invoice_number: &str,
) -> AppResult<()> {
    let note = format!("Void of invoice {invoice_number}");
    let mut products: BTreeSet<ObjectId> = BTreeSet::new();
    for movement in repository::stock::find_stock_movements_for_reference(db, invoice_key).await? {
        if !matches!(
            movement.movement_type,
            StockMovementType::RepairPartConsumption | StockMovementType::PrintPartConsumption
        ) {
            continue;
        }
        let batch_key = movement
            .batch_key
            .ok_or_else(|| AppError::internal("a movement that moved units names its batch"))?;
        stock::apply_stock_delta(
            db,
            movement.product_id,
            Some(&batch_key),
            -movement.quantity_delta,
            StockMovementType::InvoiceVoidReversal,
            Some(invoice_key.to_string()),
            Some(note.clone()),
        )
        .await?;
        products.insert(movement.product_id);
    }
    for product_id in products {
        let product = repository::product::find_product_by_id(db, product_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Product not found", codes::PRODUCT_NOT_FOUND)
            })?;
        let sold = repository::product_serial::find_serials_for_product(
            db,
            &product.key,
            Some(SerialStatus::Sold.as_str()),
        )
        .await?;
        for serial in sold {
            if serial.invoice_key.as_deref() != Some(invoice_key) {
                continue;
            }
            product_serial::release_sold_serial(
                db,
                &product.key,
                &serial.serial_number,
                invoice_key,
            )
            .await?;
        }
    }
    Ok(())
}
