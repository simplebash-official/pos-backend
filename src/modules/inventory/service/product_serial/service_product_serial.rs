use crate::clients::db::Db;
use crate::clients::uow::Unit;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::billing::{ItemCondition, ItemDisposition};
use crate::domain::inventory::{ProductSerial, SerialLookup, SerialStatus};
use crate::modules::inventory::model::ProductSerialDocument;
use crate::modules::inventory::repository;
use chrono::Utc;
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};
use std::collections::HashSet;

/// Refuses stock coming in without the serial number of each unit (or, for a product that does
/// not track them, with any).
pub(crate) fn require_serial_per_unit(
    product_name: &str,
    is_serialized: bool,
    quantity: i64,
    serial_numbers: &[String],
) -> AppResult<()> {
    if !is_serialized && !serial_numbers.is_empty() {
        return Err(AppError::validation(format!(
            "{product_name} is not serialized — remove its serial numbers"
        )));
    }
    if is_serialized && serial_numbers.len() as i64 != quantity {
        return Err(AppError::validation(format!(
            "{product_name} is serialized — provide exactly {quantity} serial number(s), got {}",
            serial_numbers.len()
        )));
    }
    Ok(())
}

/// Everything that must hold for the serial numbers of units about to come in: one per unit, none
/// twice, none tracked already. Checked before anything is written, so a refusal is clean.
pub(crate) async fn check_incoming_serials(
    db: &Db,
    product_name: &str,
    is_serialized: bool,
    quantity: i64,
    serial_numbers: &[String],
) -> AppResult<()> {
    require_serial_per_unit(product_name, is_serialized, quantity, serial_numbers)?;
    let mut seen = HashSet::new();
    for serial_number in serial_numbers {
        if !seen.insert(serial_number) {
            return Err(AppError::custom(
                axum::http::StatusCode::CONFLICT,
                codes::SERIAL_ALREADY_EXISTS,
                format!("Serial number '{serial_number}' is given more than once"),
            ));
        }
    }
    ensure_serials_untracked(db, serial_numbers).await
}

/// Mints the serial units of a new stock batch (a unit sells at its batch's price). Only
/// `stock_batch::create_batch` calls this, so units and their serials come in together. Callers of
/// that check uniqueness first (`check_incoming_serials`); inside a transaction the unique index on
/// the serial number is the backstop and a duplicate rolls everything back.
pub(crate) async fn create_serials(
    unit: impl Into<Unit<'_>>,
    product_key: &str,
    batch_key: &str,
    serial_numbers: &[String],
) -> AppResult<()> {
    let mut unit = unit.into();

    let now = BsonDateTime::now();
    for serial_number in serial_numbers {
        let document = ProductSerialDocument {
            id: None,
            key: generate_id(prefixes::PRODUCT_SERIAL),
            product_key: product_key.to_string(),
            serial_number: serial_number.clone(),
            batch_key: batch_key.to_string(),
            status: SerialStatus::InStock,
            invoice_key: None,
            sold_at: None,
            credit_note_key: None,
            version: 1,
            created_at: now,
            updated_at: now,
        };
        repository::product_serial::insert_product_serial(&mut unit, document).await?;
    }
    Ok(())
}

/// Fails with `SERIAL_ALREADY_EXISTS` if any of `serial_numbers` is already
/// tracked (across ANY product — serials are globally unique).
async fn ensure_serials_untracked(db: &Db, serial_numbers: &[String]) -> AppResult<()> {
    for serial_number in serial_numbers {
        if repository::product_serial::find_serial_by_number(db, serial_number)
            .await?
            .is_some()
        {
            return Err(AppError::custom(
                axum::http::StatusCode::CONFLICT,
                codes::SERIAL_ALREADY_EXISTS,
                format!("Serial number '{serial_number}' is already tracked"),
            ));
        }
    }
    Ok(())
}

/// Resolves a serial number + product to its Mongo `ObjectId`, regardless of
/// current lifecycle status — used by a credit-note return, which needs to
/// transition a unit that's currently `Sold` (not `InStock`).
pub(crate) async fn find_serial_id(
    db: &Db,
    product_key: &str,
    serial_number: &str,
) -> AppResult<ObjectId> {
    find_serial(db, product_key, serial_number)
        .await?
        .id
        .ok_or_else(|| AppError::internal("persisted product serial document must have an id"))
}

/// The stock batch a unit came in with, whatever its status now (a faulty unit taken back
/// under a warranty claim still names the delivery it came from).
pub(crate) async fn serial_batch_key(
    db: &Db,
    product_key: &str,
    serial_number: &str,
) -> AppResult<String> {
    Ok(find_serial(db, product_key, serial_number).await?.batch_key)
}

fn serial_not_found(serial_number: &str) -> AppError {
    AppError::not_found_with_code(
        format!("Serial number '{serial_number}' not found for this product"),
        codes::SERIAL_NOT_FOUND,
    )
}

async fn find_serial(
    unit: impl Into<Unit<'_>>,
    product_key: &str,
    serial_number: &str,
) -> AppResult<ProductSerialDocument> {
    repository::product_serial::find_serial_by_number_and_product(unit, serial_number, product_key)
        .await?
        .ok_or_else(|| serial_not_found(serial_number))
}

/// Converts a page of raw `product_serials` documents — as read by the sync
/// module's cursor scan — into the `ProductSerial` shape the REST read
/// returns. Read-only mirror: the server is the sole writer of this
/// resource, mirroring `stock_movements`'s sync treatment.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<ProductSerial>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(
                bson::deserialize_from_document::<ProductSerialDocument>(document)?
                    .into_product_serial(),
            )
        })
        .collect()
}

/// Lists a product's serial units, optionally filtered by lifecycle status.
/// Backs `GET /products/{key}/serials`, used both by a sale-time "pick a
/// unit to sell" picker (`status=in_stock`) and a return-time lookup.
pub(crate) async fn list_serials_for_product(
    db: &Db,
    product_key: &str,
    status: Option<SerialStatus>,
) -> AppResult<Vec<ProductSerial>> {
    let status_str = status.map(|s| {
        serde_json::to_value(s)
            .expect("a serial status serializes to JSON")
            .as_str()
            .expect("a serial status serializes to a string")
            .to_string()
    });
    let documents = repository::product_serial::find_serials_for_product(
        db,
        product_key,
        status_str.as_deref(),
    )
    .await?;
    Ok(documents
        .into_iter()
        .map(ProductSerialDocument::into_product_serial)
        .collect())
}

/// Resolves a scanned serial number (across all products) to its `InStock`
/// unit, its product and the price of its own batch — what a till needs to add
/// that exact unit to a sale. 404 `SERIAL_NOT_FOUND` for an unknown number, 409
/// `SERIAL_ALREADY_SOLD` when the unit is not in stock.
pub(crate) async fn lookup_in_stock_serial(
    db: &Db,
    serial_number: &str,
) -> AppResult<SerialLookup> {
    let serial = repository::product_serial::find_serial_by_number(db, serial_number)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code(
                format!("Serial number '{serial_number}' not found"),
                codes::SERIAL_NOT_FOUND,
            )
        })?;
    if serial.status != SerialStatus::InStock {
        return Err(AppError::custom(
            axum::http::StatusCode::CONFLICT,
            codes::SERIAL_ALREADY_SOLD,
            format!("Serial number '{serial_number}' is not available to sell"),
        ));
    }
    let product = super::super::product::get_product_by_key(db, &serial.product_key).await?;
    let batch = super::super::stock_batch::get_batch_for_product(
        db,
        &serial.batch_key,
        &serial.product_key,
    )
    .await?;
    Ok(SerialLookup {
        serial: serial.into_product_serial(),
        product,
        selling_price_cents: batch.selling_price_cents,
    })
}

/// Flips a resolved serial to `Sold`, stamping the invoice it was sold on.
/// Called post-commit, mirroring how `apply_stock_delta` runs after the
/// invoice itself is already inserted. Its warranty is a separate record
/// (`warranties::service::issue_for_sale_line`).
pub(crate) async fn mark_serial_sold(
    unit: impl Into<Unit<'_>>,
    serial_id: ObjectId,
    invoice_key: &str,
) -> AppResult<()> {
    let set_doc = doc! {
        "status": "sold",
        "invoice_key": invoice_key,
        "sold_at": BsonDateTime::from_chrono(Utc::now()),
    };
    repository::product_serial::update_serial(unit, serial_id, set_doc).await?;
    Ok(())
}

/// Puts a unit sold on `invoice_key` back in stock when that invoice is
/// voided, so the serial can be sold again. One sold on another invoice is an
/// error (the invoice line and the serial disagree).
pub(crate) async fn release_sold_serial(
    db: &Db,
    product_key: &str,
    serial_number: &str,
    invoice_key: &str,
) -> AppResult<()> {
    let serial = find_serial(db, product_key, serial_number).await?;
    if serial.invoice_key.as_deref() != Some(invoice_key) {
        return Err(AppError::not_found_with_code(
            format!("Serial number '{serial_number}' was not sold on this invoice"),
            codes::SERIAL_NOT_FOUND,
        ));
    }
    if serial.status != SerialStatus::Sold {
        return Ok(());
    }
    let serial_id = serial
        .id
        .ok_or_else(|| AppError::internal("persisted product serial document must have an id"))?;
    repository::product_serial::release_serial(db, serial_id, None)
        .await?
        .ok_or_else(|| serial_not_found(serial_number))?;
    Ok(())
}

/// Resolves one serial number to an `InStock` unit of the given product for
/// a sale line — 404 `SERIAL_NOT_FOUND` if unknown/wrong product, 409
/// `SERIAL_ALREADY_SOLD` if it exists but isn't `InStock`.
pub(crate) async fn resolve_in_stock_serial(
    db: &Db,
    product_key: &str,
    serial_number: &str,
) -> AppResult<ProductSerialDocument> {
    let serial = find_serial(db, product_key, serial_number).await?;

    if serial.status != SerialStatus::InStock {
        return Err(AppError::custom(
            axum::http::StatusCode::CONFLICT,
            codes::SERIAL_ALREADY_SOLD,
            format!("Serial number '{serial_number}' is not available to sell"),
        ));
    }
    Ok(serial)
}

/// Resolves a serial number to the specific `Sold` unit that was sold on
/// `invoice_key` — used when a credit-note line references a serialized
/// invoice line, to confirm the returned unit really was part of that sale.
pub(crate) async fn resolve_sold_serial_for_invoice(
    db: &Db,
    product_key: &str,
    serial_number: &str,
    invoice_key: &str,
) -> AppResult<ProductSerialDocument> {
    let serial = find_serial(db, product_key, serial_number).await?;

    if serial.status != SerialStatus::Sold || serial.invoice_key.as_deref() != Some(invoice_key) {
        return Err(AppError::not_found_with_code(
            format!("Serial number '{serial_number}' was not sold on this invoice"),
            codes::SERIAL_NOT_FOUND,
        ));
    }
    Ok(serial)
}

/// What a return leaves its serialized unit as: back in stock when it can be sold again, faulty
/// while it waits for inspection or repair, otherwise where its disposition sends it.
#[must_use]
pub(crate) fn status_after_return(
    condition: ItemCondition,
    disposition: Option<ItemDisposition>,
) -> SerialStatus {
    match (condition, disposition) {
        (ItemCondition::Resalable | ItemCondition::OpenBoxDiscount, _) => SerialStatus::InStock,
        (ItemCondition::Damaged, Some(ItemDisposition::ReturnToSupplier)) => {
            SerialStatus::UnderWarrantyClaim
        }
        (ItemCondition::Damaged, Some(ItemDisposition::WriteOffScrap)) => SerialStatus::WrittenOff,
        (ItemCondition::Damaged, Some(ItemDisposition::RepairPending) | None)
        | (ItemCondition::PendingInspection, _) => SerialStatus::ReturnedFaulty,
    }
}

/// Moves a unit that came back on `credit_note_key` to `new_status` (`status_after_return`).
pub(crate) async fn transition_serial_on_return(
    db: &Db,
    serial_id: ObjectId,
    new_status: SerialStatus,
    credit_note_key: &str,
) -> AppResult<()> {
    if new_status == SerialStatus::InStock {
        repository::product_serial::release_serial(db, serial_id, Some(credit_note_key)).await?;
        return Ok(());
    }
    let set_doc = doc! {
        "status": new_status.as_str(),
        "credit_note_key": credit_note_key,
    };
    repository::product_serial::update_serial(db, serial_id, set_doc).await?;
    Ok(())
}

/// The sale a voided return gives its unit back to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReturnedSale<'a> {
    pub credit_note_key: &'a str,
    pub invoice_key: &'a str,
    pub sold_at: BsonDateTime,
}

/// Undoes a return of one serialized unit: it is sold on the original invoice again. Refused with
/// 409 `SERIAL_ALREADY_SOLD` unless the unit is still exactly as this return left it
/// (`returned_as`), because the shop may have sold it or taken it back again since.
pub(crate) async fn undo_serial_return(
    unit: impl Into<Unit<'_>>,
    product_key: &str,
    serial_number: &str,
    returned_as: SerialStatus,
    sale: ReturnedSale<'_>,
) -> AppResult<()> {
    let mut unit = unit.into();
    let serial = find_serial(&mut unit, product_key, serial_number).await?;
    if serial.status != returned_as
        || serial.credit_note_key.as_deref() != Some(sale.credit_note_key)
    {
        return Err(AppError::custom(
            axum::http::StatusCode::CONFLICT,
            codes::SERIAL_ALREADY_SOLD,
            format!(
                "Serial number '{serial_number}' has been sold, returned or written off since, \
                 so this return cannot be voided"
            ),
        ));
    }
    let serial_id = serial
        .id
        .ok_or_else(|| AppError::internal("persisted product serial document must have an id"))?;
    let set_doc = doc! {
        "status": SerialStatus::Sold.as_str(),
        "invoice_key": sale.invoice_key,
        "sold_at": sale.sold_at,
    };
    repository::product_serial::update_serial(unit, serial_id, set_doc).await?;
    Ok(())
}

/// Takes one named unit of a stock batch off the books: a manual adjustment that takes serialized
/// stock out.
pub(crate) async fn write_off_serial(
    unit: impl Into<Unit<'_>>,
    product_key: &str,
    batch_key: &str,
    serial_number: &str,
) -> AppResult<()> {
    let mut unit = unit.into();
    let serial = find_serial(&mut unit, product_key, serial_number).await?;
    if serial.status != SerialStatus::InStock {
        return Err(AppError::custom(
            axum::http::StatusCode::CONFLICT,
            codes::SERIAL_ALREADY_SOLD,
            format!("Serial number '{serial_number}' is not in stock"),
        ));
    }
    if serial.batch_key != batch_key {
        return Err(AppError::validation(format!(
            "Serial number '{serial_number}' came in with another delivery"
        )));
    }
    let serial_id = serial
        .id
        .ok_or_else(|| AppError::internal("persisted product serial document must have an id"))?;
    repository::product_serial::update_serial(
        unit,
        serial_id,
        doc! { "status": SerialStatus::WrittenOff.as_str() },
    )
    .await?;
    Ok(())
}

/// Marks a unit the shop took back under a warranty claim (a faulty unit swapped for a new
/// one) as `ReturnedFaulty`.
pub(crate) async fn mark_serial_returned_faulty(db: &Db, serial_id: ObjectId) -> AppResult<()> {
    repository::product_serial::update_serial(
        db,
        serial_id,
        doc! { "status": SerialStatus::ReturnedFaulty.as_str() },
    )
    .await?;
    Ok(())
}
