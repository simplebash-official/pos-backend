use crate::clients::db::Db;
use crate::domain::billing::InvoiceItem;
use crate::domain::inventory::{Product, StockMovementType};
use crate::modules::{inventory, warranties};

/// What happens when a line's goods leave with the customer, on a sale or in an exchange: the
/// units leave their batches, each serial is marked sold and the line's warranty starts.
/// `reference_key` is the document that moved the stock: the invoice, or the credit note.
///
/// `Err` is a sentence for the cashier. What was done before it stays done: the money is already
/// saved.
pub(crate) async fn hand_over_goods(
    db: &Db,
    product: &Product,
    item: &InvoiceItem,
    reference_key: &str,
    movement_note: &str,
    cover: warranties::service::SaleLine<'_>,
) -> Result<(), String> {
    inventory::service::stock_batch::move_allocations(
        db,
        &product.key,
        &item.batch_allocations,
        -1,
        StockMovementType::Sale,
        reference_key,
        movement_note,
    )
    .await
    .map_err(|err| format!("Stock for '{}' could not be adjusted: {err}", item.name))?;

    if product.is_serialized {
        for serial_number in &item.serial_numbers {
            let not_marked = |err| {
                format!(
                    "Serial {serial_number} of '{}' could not be marked sold: {err}",
                    item.name
                )
            };
            let serial = inventory::service::product_serial::resolve_in_stock_serial(
                db,
                &product.key,
                serial_number,
            )
            .await
            .map_err(not_marked)?;
            let serial_id = serial.id.ok_or_else(|| {
                format!(
                    "Serial {serial_number} of '{}' has no stored id and was not marked sold",
                    item.name
                )
            })?;
            inventory::service::product_serial::mark_serial_sold(db, serial_id, cover.invoice_key)
                .await
                .map_err(not_marked)?;
        }
    }

    warranties::service::issue_for_sale_line(db, cover)
        .await
        .map_err(|err| {
            format!(
                "The warranty for '{}' could not be recorded: {err}",
                item.name
            )
        })?;
    Ok(())
}
