use super::service_credit_notes::LineHint;
use super::service_credit_notes::line_match;
use crate::clients::db::Db;
use crate::clients::uow::retry_conflicts;
use crate::core::calculations;
use crate::core::config::Config;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;

use crate::domain::billing::{
    CreateCreditNoteItemRequest, CreateCreditNoteRequest, CreateSaleItemRequest, CreditNote,
    CreditNoteItem, CreditNoteStatus, InvoiceItem, InvoiceStatus, ItemCondition, ItemDisposition,
    RefundBreakdownLeg,
};
use crate::domain::inventory::{BatchAllocation, Product, StockMovementType};
use crate::domain::users::Role;
use crate::modules::billing::model::{CreditNoteDocument, PaymentDocument};
use crate::modules::billing::repository;
use crate::modules::billing::service::payments::{check_money_method, save_payment};
use crate::modules::billing::service::sale::hand_over_goods;
use crate::modules::sessions::service::till;
use crate::modules::{customers, inventory, sequences, warranties};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use std::collections::HashMap;

/// Enforces the `disposition` iff `condition == Damaged` rule from
/// `domain::billing::ItemDisposition`'s doc comment.
pub(super) fn validate_condition_disposition(
    condition: ItemCondition,
    disposition: Option<ItemDisposition>,
) -> AppResult<()> {
    match condition {
        ItemCondition::Damaged if disposition.is_none() => Err(AppError::validation(
            "A disposition (returnToSupplier, writeOffScrap, or repairPending) is required for a damaged item",
        )),
        ItemCondition::Damaged => Ok(()),
        _ if disposition.is_some() => Err(AppError::validation(
            "disposition must be omitted unless condition is 'damaged'",
        )),
        _ => Ok(()),
    }
}

/// A charge or service item has nothing physical to inspect or scrap: its return is only the
/// refund, so the line is "resalable" with no disposition and moves no stock.
fn require_refund_only(
    name: &str,
    condition: ItemCondition,
    disposition: Option<ItemDisposition>,
) -> AppResult<()> {
    if matches!(condition, ItemCondition::Resalable) && disposition.is_none() {
        return Ok(());
    }
    Err(AppError::validation(format!(
        "'{name}' is not a physical item: return it as resalable with no disposition"
    )))
}

/// Whether a sold line's product is a service item. A product deleted since the sale is not
/// found and counts as stock.
async fn is_service_item(db: &Db, product_key: Option<&String>) -> AppResult<bool> {
    let Some(product_key) = product_key else {
        return Ok(false);
    };
    let found =
        inventory::service::product::get_products_by_keys(db, std::slice::from_ref(product_key))
            .await?;
    Ok(found.iter().any(|product| product.is_service))
}

/// Resolves a no-receipt line. With no invoice line to read the original
/// price from, a product line is valued at the price the cashier picked
/// (`sellingPriceCents`) and its units belong back in the newest batch of the
/// product ever sold at that price; a price no batch has ever had is refused
/// (`PRICE_TIER_UNAVAILABLE`) rather than valued or costed by guesswork. A
/// line with no `productKey` at all takes a client-supplied name/price.
async fn resolve_no_receipt_item(
    db: &Db,
    item_req: &CreateCreditNoteItemRequest,
) -> AppResult<CreditNoteItem> {
    validate_condition_disposition(item_req.condition, item_req.disposition)?;

    let (product_key, name, sku, unit_price_cents, source_type, batch_allocations) = match &item_req
        .product_key
    {
        Some(product_key) => {
            let product = inventory::service::product::get_product_by_key(db, product_key).await?;
            if product.is_serialized {
                return Err(AppError::validation(format!(
                    "{} tracks serial numbers: return it from the bill it was sold on",
                    product.name
                )));
            }
            let price = item_req.selling_price_cents.ok_or_else(|| {
                AppError::validation(format!(
                    "Pick the price '{}' was sold at — sellingPriceCents is required",
                    product.name
                ))
            })?;
            let batch_allocations = if product.is_service {
                require_refund_only(&product.name, item_req.condition, item_req.disposition)?;
                if product.service_price_cents != Some(price) {
                    return Err(AppError::conflict_with_details(
                        codes::PRICE_TIER_UNAVAILABLE,
                        format!("{} is not sold at this price.", product.name),
                        serde_json::json!({ "sellingPriceCents": price }),
                    ));
                }
                Vec::new()
            } else {
                let batch =
                    inventory::service::stock_batch::newest_batch_at_price(db, &product.key, price)
                        .await?
                        .ok_or_else(|| {
                            AppError::conflict_with_details(
                                codes::PRICE_TIER_UNAVAILABLE,
                                format!("{} has never been sold at this price.", product.name),
                                serde_json::json!({ "sellingPriceCents": price }),
                            )
                        })?;
                vec![BatchAllocation {
                    batch_key: batch.key,
                    quantity: item_req.quantity,
                    unit_cost_cents: batch
                        .unit_cost_cents
                        .expect("a batch read from the store carries its cost"),
                }]
            };
            (
                Some(product.key.clone()),
                product.name.clone(),
                Some(product.sku.clone()),
                price,
                Some("retail".to_string()),
                batch_allocations,
            )
        }
        None => (
            None,
            item_req.name.clone().ok_or_else(|| {
                AppError::validation("A no-receipt item with no productKey must include a name")
            })?,
            None,
            item_req.unit_price_cents.ok_or_else(|| {
                AppError::validation(
                    "A no-receipt item with no productKey must include unitPriceCents",
                )
            })?,
            None,
            Vec::new(),
        ),
    };

    let total_cents = unit_price_cents * item_req.quantity;

    Ok(CreditNoteItem {
        product_key,
        name,
        sku,
        quantity: item_req.quantity,
        unit_price_cents,
        total_cents,
        reason: item_req.reason,
        condition: item_req.condition,
        disposition: item_req.disposition,
        serial_number: item_req.serial_number.clone(),
        within_warranty: None,
        notes: item_req.notes.clone(),
        source_type,
        source_ticket_key: None,
        source_ticket_number: None,
        batch_allocations,
    })
}

/// The refund/exchange computation shared by both `create_credit_note`
/// paths — pure computation over reads only (exchange-item/ticket
/// resolution, the invoice's existing payment legs for a proportional
/// split), no durable writes. Computed once per credit-note-creation
/// attempt so `refund_cash_cents`/`balance_reduction_cents` (which feed the
/// invoice's atomic quantity claim) are known *before* any stock movement,
/// payment, or credit-note document is written — see `create_credit_note`'s
/// doc comment for why that ordering matters.
#[derive(Debug)]
pub(super) struct RefundShape {
    resolved_exchange_items: Vec<InvoiceItem>,
    resolved_exchange_products: HashMap<String, Product>,
    exchange_subtotal_cents: i64,
    exchange_reference: Option<String>,
    net_refund_cents: i64,
    refund_cash_cents: i64,
    balance_reduction_cents: i64,
    refund_breakdown: Vec<RefundBreakdownLeg>,
}

#[allow(clippy::too_many_arguments)]
async fn compute_refund_shape(
    db: &Db,
    invoice_key: Option<&str>,
    return_subtotal_cents: i64,
    exchange_items_req: Option<&[CreateSaleItemRequest]>,
    payment_method: Option<&str>,
    explicit_refund_breakdown: Option<&[RefundBreakdownLeg]>,
    no_receipt: bool,
    already_paid_cents: i64,
) -> AppResult<RefundShape> {
    let (resolved_exchange_items, resolved_exchange_products) = if let Some(exchange_reqs) =
        exchange_items_req
    {
        if exchange_reqs.is_empty() {
            (Vec::new(), HashMap::new())
        } else if exchange_reqs
            .iter()
            .any(|item| matches!(item.source_type.as_str(), "repair" | "print"))
        {
            // A job is billed once, on a sale that marks it; in an exchange it would
            // stay unbilled and its cost would count twice.
            return Err(AppError::validation_with_code(
                "A repair or print job cannot be given in exchange. Bill it on a new sale.",
                codes::EXCHANGE_JOB_NOT_ALLOWED,
            ));
        } else if exchange_reqs
            .iter()
            .any(|item| item.source_type == "charge")
        {
            // An exchange has no step for paying a charge's cost.
            return Err(AppError::validation(
                "A one-time charge cannot be given in exchange. Bill it on a new sale.",
            ));
        } else if exchange_reqs
            .iter()
            .any(|item| item.warranty_override.is_some())
        {
            return Err(AppError::validation(
                "A replacement carries the product's own warranty. It cannot be changed in an exchange.",
            ));
        } else {
            // An exchange replacement is resolved exactly like a sale line:
            // priced from the picked tier, units planned from its batches.
            let resolved = super::super::sale::resolve_sale_items(db, exchange_reqs).await?;
            // A sold serial and a warranty both name the bill they belong to.
            if no_receipt
                && let Some(product) = resolved
                    .1
                    .values()
                    .find(|product| product.is_serialized || product.warranty.is_covered())
            {
                return Err(AppError::validation(format!(
                    "'{}' has a warranty or a serial number, so it needs a bill. Refund this return and sell it on a new sale.",
                    product.name
                )));
            }
            resolved
        }
    } else {
        (Vec::new(), HashMap::new())
    };
    let exchange_subtotal_cents: i64 = resolved_exchange_items
        .iter()
        .map(|item| item.total_cents)
        .sum();
    let exchange_reference = if resolved_exchange_items.is_empty() {
        None
    } else {
        Some(generate_id(prefixes::EXCHANGE))
    };

    let net_refund_cents = return_subtotal_cents - exchange_subtotal_cents;

    // The partial-payment cap only applies to a positive cashback against a
    // real invoice — a no-receipt return has no invoice to cap against, and
    // a negative net (customer pays extra) is never capped.
    let (refund_cash_cents, balance_reduction_cents) =
        calculations::refund_amounts(net_refund_cents, already_paid_cents, no_receipt);

    let refund_breakdown: Vec<RefundBreakdownLeg> = if refund_cash_cents == 0 {
        Vec::new()
    } else if let Some(explicit) = explicit_refund_breakdown {
        for leg in explicit {
            check_money_method(&leg.method)?;
            // Money all goes one way: back to the customer, or from them for dearer goods.
            if leg.amount_cents.signum() != refund_cash_cents.signum() {
                return Err(AppError::validation(
                    "Every refundBreakdown amount must have the same sign as the refund",
                ));
            }
        }
        let sum: i64 = explicit.iter().map(|leg| leg.amount_cents).sum();
        if sum > refund_cash_cents {
            return Err(AppError::conflict_with_details(
                codes::REFUND_EXCEEDS_PAID_AMOUNT,
                format!(
                    "refundBreakdown sums to {sum} cents, which exceeds the refundable amount of {refund_cash_cents} cents"
                ),
                serde_json::json!({ "refundCashCents": refund_cash_cents, "breakdownSumCents": sum }),
            ));
        }
        if sum != refund_cash_cents {
            return Err(AppError::validation(format!(
                "refundBreakdown must sum to exactly the refundable amount ({refund_cash_cents} cents), got {sum} cents"
            )));
        }
        explicit.to_vec()
    } else {
        let paid = match invoice_key {
            Some(key) if refund_cash_cents > 0 => {
                let legs = super::service_credit_notes::invoice_payment_legs(db, key).await?;
                calculations::default_refund_legs(refund_cash_cents, &legs)
            }
            // Nothing says how the customer pays more, or takes money back with no receipt.
            _ => Vec::new(),
        };
        // Money goes back the way it came in, in proportion when that was more than one way; the
        // request may name another method for a single payment.
        let legs = match payment_method {
            Some(method) if paid.len() < 2 => vec![(method.to_string(), refund_cash_cents)],
            _ => paid,
        };
        if legs.is_empty() {
            return Err(AppError::validation(
                "Say how the money changed hands: paymentMethod must be cash, card or online",
            ));
        }
        for (method, _) in &legs {
            check_money_method(method)?;
        }
        legs.into_iter()
            .map(|(method, amount_cents)| RefundBreakdownLeg {
                method,
                amount_cents,
            })
            .collect()
    };

    Ok(RefundShape {
        resolved_exchange_items,
        resolved_exchange_products,
        exchange_subtotal_cents,
        exchange_reference,
        net_refund_cents,
        refund_cash_cents,
        balance_reduction_cents,
        refund_breakdown,
    })
}

/// Applies the condition/disposition -> `StockMovementType` mapping for one
/// returned item. `Damaged`+`RepairPending` and `PendingInspection` write no
/// movement at all (a pending line waits for `resolve_credit_note`).
pub(super) async fn apply_return_stock_movement(
    db: &Db,
    item: &CreditNoteItem,
    credit_note_key: &str,
    credit_note_number: &str,
) {
    let Some(product_key) = &item.product_key else {
        return;
    };
    let movement_type = match (item.condition, item.disposition) {
        (ItemCondition::Resalable | ItemCondition::OpenBoxDiscount, _) => {
            Some((StockMovementType::ReturnRestock, item.quantity))
        }
        (ItemCondition::Damaged, Some(ItemDisposition::ReturnToSupplier)) => {
            Some((StockMovementType::ReturnSupplierRma, 0))
        }
        (ItemCondition::Damaged, Some(ItemDisposition::WriteOffScrap)) => {
            Some((StockMovementType::ReturnWriteOff, 0))
        }
        (ItemCondition::Damaged, Some(ItemDisposition::RepairPending)) => None,
        (ItemCondition::PendingInspection, _) => None,
        (ItemCondition::Damaged, None) => None, // unreachable — validated earlier
    };
    let Some((movement_type, delta)) = movement_type else {
        return;
    };
    let note = format!("Credit note {credit_note_number}");
    let result = if delta == 0 {
        // Audit-only: the unit leaves sellable stock for good (written off or
        // sent back to the supplier), so no batch is touched.
        match inventory::service::product::get_product_by_key(db, product_key).await {
            Ok(product) => match ObjectId::parse_str(&product.id) {
                Ok(product_object_id) => inventory::service::stock::apply_stock_delta(
                    db,
                    product_object_id,
                    None,
                    0,
                    movement_type,
                    Some(credit_note_key.to_string()),
                    Some(note),
                )
                .await
                .map(|_| ()),
                Err(_) => return,
            },
            Err(err) => Err(err),
        }
    } else {
        inventory::service::stock_batch::move_allocations(
            db,
            product_key,
            &item.batch_allocations,
            1,
            movement_type,
            credit_note_key,
            &note,
        )
        .await
    };
    if let Err(err) = result {
        tracing::warn!(product_key, error = %err, "could not apply credit note stock movement");
    }
}

/// Moves a returned serialized unit to what the return makes of it (`status_after_return`).
/// Best-effort, same as the stock movement it accompanies — never fails the whole credit note.
pub(super) async fn transition_returned_serial(
    db: &Db,
    item: &CreditNoteItem,
    credit_note_key: &str,
) {
    let (Some(product_key), Some(serial_number)) = (&item.product_key, &item.serial_number) else {
        return;
    };
    let new_status =
        inventory::service::product_serial::status_after_return(item.condition, item.disposition);

    let Ok(serial_id) =
        inventory::service::product_serial::find_serial_id(db, product_key, serial_number).await
    else {
        tracing::warn!(
            product_key,
            serial_number,
            "could not resolve returned serial"
        );
        return;
    };
    if let Err(err) = inventory::service::product_serial::transition_serial_on_return(
        db,
        serial_id,
        new_status,
        credit_note_key,
    )
    .await
    {
        tracing::warn!(product_key, serial_number, error = %err, "could not transition returned serial status");
    }
}

/// Cancels the warranties of what came back: each returned serial's, a non-serialized line's
/// once all of it has been returned, and every one of a returned repair or print job's. Best-effort like the stock movement it follows; a
/// failure is logged, never undoes the credit note.
async fn void_returned_warranties(
    db: &Db,
    created: &CreditNote,
    actor: &warranties::service::WarrantyActor,
) {
    let Some(invoice_key) = created.invoice_key.as_deref() else {
        return;
    };
    for item in &created.returned_items {
        if let Some(serial_number) = &item.serial_number
            && let Err(err) = warranties::service::void_for_returned_serial(
                db,
                invoice_key,
                serial_number,
                &created.credit_note_number,
                actor,
            )
            .await
        {
            tracing::warn!(invoice_key, serial_number, error = %err, "could not cancel a returned unit's warranty");
        }
    }
    let invoice = match repository::find_invoice_by_id_or_key(db, invoice_key).await {
        Ok(Some(invoice)) => invoice,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!(invoice_key, error = %err, "could not read the invoice to cancel returned warranties");
            return;
        }
    };
    for (line_index, line) in invoice.items.iter().enumerate() {
        if !line.serial_numbers.is_empty() || line.returned_quantity < line.quantity {
            continue;
        }
        let voided = if matches!(line.source_type.as_str(), "repair" | "print") {
            warranties::service::void_for_returned_job(
                db,
                invoice_key,
                line_index,
                &created.credit_note_number,
                actor,
            )
            .await
        } else {
            warranties::service::void_for_returned_line(
                db,
                invoice_key,
                line_index,
                &created.credit_note_number,
                actor,
            )
            .await
        };
        if let Err(err) = voided {
            tracing::warn!(invoice_key, line_index, error = %err, "could not cancel a returned line's warranty");
        }
    }
}

/// Creates a credit note, processes stock adjustments, calculates
/// cashback/extra-payment (capped by what was actually paid, allocated
/// across payment methods for a split-paid invoice), and updates the
/// original invoice's `returned_quantity`/`refunded_cents`/
/// `credit_note_count`. No-receipt and past-return-window requests require
/// the caller to hold `Role::Admin`.
///
/// The returned quantity is claimed on the invoice in the same transaction as the money and the
/// note, matching only the version it was checked against. Two returns moments apart can
/// therefore never both take the same units: the second matches nothing, reads the invoice again
/// and is checked afresh.
pub async fn create_credit_note(
    db: &Db,
    config: &Config,
    body: CreateCreditNoteRequest,
    cashier_id: String,
    cashier_name: String,
    caller_role: Option<Role>,
    device_id: Option<String>,
) -> AppResult<CreditNote> {
    crate::core::logging::domain::tracked("billing.credit_note_created", async move {
        if body.returned_items.is_empty() {
            return Err(AppError::validation("At least one item must be returned"));
        }
        for item_req in &body.returned_items {
            if item_req.quantity < 1 {
                return Err(AppError::validation(
                    "Return item quantity must be at least 1",
                ));
            }
            validate_condition_disposition(item_req.condition, item_req.disposition)?;
        }
        if body.no_receipt && body.warranty_claim_key.is_some() {
            return Err(AppError::validation(
                "A warranty refund is made against the invoice the item was sold on",
            ));
        }
        if body.no_receipt && body.invoice_key.is_some() {
            return Err(AppError::validation(
                "A no-receipt credit note cannot also reference an invoiceKey",
            ));
        }
        if !body.no_receipt && body.invoice_key.is_none() {
            return Err(AppError::validation(
                "invoiceKey is required unless noReceipt is true",
            ));
        }

        let is_admin = caller_role == Some(Role::Admin);
        let has_override_reason = body
            .override_reason
            .as_ref()
            .is_some_and(|r| !r.trim().is_empty());

        // ---- No-receipt path: no invoice to match against, current-price valuation ----
        if body.no_receipt {
            if !has_override_reason {
                return Err(AppError::validation(
                    "overrideReason is required for a no-receipt credit note",
                ));
            }
            if !is_admin {
                return Err(AppError::forbidden_with_code(
                    "A manager must approve a no-receipt return",
                    codes::MANAGER_OVERRIDE_REQUIRED,
                ));
            }

            let mut resolved_return_items = Vec::new();
            let mut return_subtotal_cents: i64 = 0;
            for item_req in &body.returned_items {
                let resolved = resolve_no_receipt_item(db, item_req).await?;
                return_subtotal_cents += resolved.total_cents;
                resolved_return_items.push(resolved);
            }

            let refund_shape = compute_refund_shape(
                db,
                None,
                return_subtotal_cents,
                body.exchange_items.as_deref(),
                body.payment_method.as_deref(),
                body.refund_breakdown.as_deref(),
                true,
                0,
            )
            .await?;

            let created = finish_create_credit_note(
                db,
                None,
                resolved_return_items,
                return_subtotal_cents,
                refund_shape,
                true,
                true,
                Some(cashier_id.clone()),
                body.override_reason,
                body.notes,
                body.session_key,
                cashier_id,
                cashier_name,
                device_id,
            )
            .await?;
            return created.ok_or_else(|| {
                AppError::internal("A return with no receipt has no bill to be changed meanwhile")
            });
        }

        // ---- Normal path: matched against an existing invoice ----
        // A bill someone else wrote to between reading and saving is read and checked again from
        // scratch, bounded to a few attempts.
        let invoice_key = body.invoice_key.as_ref().expect("checked above").clone();
        let warranty_claim_key = body.warranty_claim_key.clone();
        if let Some(claim_key) = &warranty_claim_key {
            warranties::service::check_claim_refund(
                db,
                claim_key,
                &invoice_key,
                &body.returned_items,
            )
            .await?;
        }
        const MAX_CLAIM_ATTEMPTS: u32 = 3;
        let mut attempt = 0;

        let warranty_actor = warranties::service::WarrantyActor {
            user_id: cashier_id.clone(),
            name: cashier_name.clone(),
        };
        let (created, is_credit) = loop {
            attempt += 1;

            let invoice = repository::find_invoice_by_id_or_key(db, &invoice_key)
                .await?
                .ok_or_else(|| {
                    AppError::not_found_with_code("Invoice not found", codes::INVOICE_NOT_FOUND)
                })?;

            if invoice.status == InvoiceStatus::Voided {
                return Err(AppError::conflict(
                    codes::INVOICE_NOT_ELIGIBLE_FOR_CREDIT_NOTE,
                    "A voided invoice cannot have a credit note created against it",
                ));
            }

            let days_since_sale = (chrono::Utc::now() - invoice.created_at.to_chrono()).num_days();
            let mut is_manager_override = false;
            if days_since_sale > config.return_window_days && warranty_claim_key.is_none() {
                if !has_override_reason {
                    return Err(AppError::conflict(
                        codes::RETURN_WINDOW_EXPIRED,
                        format!(
                            "This sale was made {days_since_sale} days ago, outside the {}-day return window",
                            config.return_window_days
                        ),
                    ));
                }
                if !is_admin {
                    return Err(AppError::forbidden_with_code(
                        "A manager must approve a return outside the normal return window",
                        codes::MANAGER_OVERRIDE_REQUIRED,
                    ));
                }
                is_manager_override = true;
            }

            let mut updated_invoice_items = invoice.items.clone();
            let mut resolved_return_items = Vec::new();
            let mut return_subtotal_cents: i64 = 0;

            for item_req in &body.returned_items {
                let matched_idx = line_match(
                    &updated_invoice_items,
                    item_req.product_key.as_deref(),
                    item_req.source_ticket_key.as_deref(),
                    item_req.name.as_deref(),
                    LineHint {
                        unit_price_cents: item_req.selling_price_cents,
                        batch_keys: &[],
                    },
                    updated_invoice_items.len() == 1 && body.returned_items.len() == 1,
                )
                    .ok_or_else(|| {
                        AppError::validation_with_code(
                            format!(
                                "Item '{}' was not found on invoice {}",
                                item_req.name.as_deref().unwrap_or("unknown"),
                                invoice.invoice_number
                            ),
                            codes::VALIDATION_ERROR,
                        )
                    })?;

                let inv_item = &mut updated_invoice_items[matched_idx];
                let available_qty = inv_item.quantity - inv_item.returned_quantity;

                if item_req.quantity > available_qty {
                    return Err(AppError::custom(
                        axum::http::StatusCode::BAD_REQUEST,
                        codes::CREDIT_NOTE_QUANTITY_EXCEEDED,
                        format!(
                            "Return quantity ({}) exceeds available returnable quantity ({}) for item '{}'",
                            item_req.quantity, available_qty, inv_item.name
                        ),
                    ));
                }

                if inv_item.source_type == "charge"
                    || is_service_item(db, inv_item.product_key.as_ref()).await?
                {
                    require_refund_only(&inv_item.name, item_req.condition, item_req.disposition)?;
                }

                let unit_price_cents = calculations::returned_unit_price_cents(
                    invoice.total_cents,
                    inv_item.total_cents,
                    inv_item.quantity,
                    inv_item.unit_price_cents,
                );
                let line_total_cents = unit_price_cents * item_req.quantity;
                return_subtotal_cents += line_total_cents;
                // Units go back into the batches this line sold them from,
                // continuing past what earlier returns already put back.
                let mut batch_allocations =
                    inventory::service::stock_batch::allocations_for_return(
                        &inv_item.batch_allocations,
                        inv_item.returned_quantity,
                        item_req.quantity,
                    );
                inv_item.returned_quantity += item_req.quantity;

                // A serialized invoice line must return a specific unit — resolve
                // it against the sold serial before this credit note is created
                // (fail before any write, same D4-style rule sale resolution uses)
                // and compute `withinWarranty` from it for the response/document.
                let within_warranty = if !inv_item.serial_numbers.is_empty() {
                    let serial_number = item_req.serial_number.as_deref().ok_or_else(|| {
                        AppError::validation(format!(
                            "'{}' is a serialized item — serialNumber is required",
                            inv_item.name
                        ))
                    })?;
                    let product_key = inv_item.product_key.as_deref().ok_or_else(|| {
                        AppError::validation(format!(
                            "'{}' has no productKey and cannot be resolved as a serialized item",
                            inv_item.name
                        ))
                    })?;
                    let serial = inventory::service::product_serial::resolve_sold_serial_for_invoice(
                        db,
                        product_key,
                        serial_number,
                        &invoice.key,
                    )
                    .await?;
                    // A specific unit goes back into its own batch.
                    let unit_cost_cents = inv_item
                        .batch_allocations
                        .iter()
                        .find(|a| a.batch_key == serial.batch_key)
                        .map(|a| a.unit_cost_cents)
                        .ok_or_else(|| {
                            AppError::validation(format!(
                                "Serial '{serial_number}' was not sold from this invoice line"
                            ))
                        })?;
                    batch_allocations = vec![BatchAllocation {
                        batch_key: serial.batch_key.clone(),
                        quantity: item_req.quantity,
                        unit_cost_cents,
                    }];
                    warranties::service::serial_within_warranty(db, &invoice.key, serial_number)
                        .await?
                } else {
                    None
                };

                resolved_return_items.push(CreditNoteItem {
                    product_key: inv_item.product_key.clone(),
                    name: inv_item.name.clone(),
                    sku: inv_item.sku.clone(),
                    quantity: item_req.quantity,
                    unit_price_cents,
                    total_cents: line_total_cents,
                    reason: item_req.reason,
                    condition: item_req.condition,
                    disposition: item_req.disposition,
                    serial_number: item_req.serial_number.clone(),
                    within_warranty,
                    notes: item_req.notes.clone(),
                    source_type: Some(inv_item.source_type.clone()),
                    source_ticket_key: inv_item.source_ticket_key.clone(),
                    source_ticket_number: inv_item.source_ticket_number.clone(),
                    batch_allocations,
                });
            }

            let already_paid_cents: i64 = repository::list_payments_for_invoice(db, &invoice.key)
                .await?
                .iter()
                .map(|p| p.amount_cents)
                .sum();

            // Pure computation, no durable writes — resolves exchange items,
            // the partial-payment refund cap, and the refund-method allocation,
            // so the exact `refunded_cents` delta to claim is known before the
            // atomic claim below.
            let refund_shape = compute_refund_shape(
                db,
                Some(&invoice.key),
                return_subtotal_cents,
                body.exchange_items.as_deref(),
                body.payment_method.as_deref(),
                body.refund_breakdown.as_deref(),
                false,
                already_paid_cents,
            )
            .await?;

            // Signed: goods worth more given in exchange add to the bill what the customer paid
            // for the difference.
            let refunded_cents_delta =
                refund_shape.refund_cash_cents + refund_shape.balance_reduction_cents;
            let status = invoice.status.after_progress(
                invoice.is_credit,
                invoice.total_cents,
                already_paid_cents - refund_shape.refund_cash_cents,
                invoice.refunded_cents + refunded_cents_delta,
            );
            let invoice_id = invoice
                .id
                .expect("persisted invoice document must have an _id");

            let claim = InvoiceClaim {
                id: invoice_id,
                version: invoice.version,
                items: updated_invoice_items,
                status,
                refunded_cents_delta,
                key: invoice.key,
                number: invoice.invoice_number,
                customer_key: invoice.customer_key,
                customer_name: invoice.customer_name_snapshot,
                customer_phone: invoice.customer_phone_snapshot,
            };
            let created = finish_create_credit_note(
                db,
                Some(claim),
                resolved_return_items,
                return_subtotal_cents,
                refund_shape,
                is_manager_override,
                false,
                is_manager_override.then(|| cashier_id.clone()),
                body.override_reason.clone(),
                body.notes.clone(),
                body.session_key.clone(),
                cashier_id.clone(),
                cashier_name.clone(),
                device_id.clone(),
            )
            .await?;
            if let Some(created) = created {
                break (created, invoice.is_credit);
            }
            if attempt >= MAX_CLAIM_ATTEMPTS {
                return Err(AppError::conflict(
                    codes::CREDIT_NOTE_CONTENTION,
                    "This invoice was updated by another request just now — please try again",
                ));
            }
        };

        void_returned_warranties(db, &created, &warranty_actor).await;
        if let Some(claim_key) = &warranty_claim_key
            && let Err(err) = warranties::service::finish_claim_refund(
                db,
                claim_key,
                &created.key,
                &created.credit_note_number,
                &warranty_actor,
            )
            .await
        {
            tracing::error!(claim_key, credit_note = %created.credit_note_number, error = %err, "credit note written but its warranty claim was not closed");
        }
        if let Some(customer_key) = &created.customer_key
            && let Err(err) = customers::service::apply_financial_delta(
                db,
                customer_key,
                -created.refund_cash_cents,
                // Money handed back leaves what is owed as it was: it undoes a payment.
                if is_credit {
                    -created.balance_reduction_cents
                } else {
                    0
                },
            )
            .await
        {
            tracing::warn!(customer_key, error = %err, "could not adjust customer balance on credit note");
        }
        Ok(created)
    })
    .await
}

/// The change a return makes to its invoice, and what the credit note copies from it.
struct InvoiceClaim {
    id: ObjectId,
    /// The version the return was checked against; the claim matches nothing at any other.
    version: i64,
    items: Vec<InvoiceItem>,
    status: InvoiceStatus,
    refunded_cents_delta: i64,
    key: String,
    number: String,
    customer_key: Option<String>,
    customer_name: Option<String>,
    customer_phone: Option<String>,
}

/// Starts the notes of the payment rows a customer pays for dearer goods in an exchange.
pub(crate) const EXCHANGE_DIFFERENCE_PREFIX: &str = "Payment for exchange/credit note difference ";

/// Saves a credit note that passed every check: the returned quantity on the invoice, the money
/// with its shift and drawer, and the note itself, in one transaction; then moves the stock.
/// `None`, with nothing written, when the invoice was changed since it was read.
#[allow(clippy::too_many_arguments)]
async fn finish_create_credit_note(
    db: &Db,
    claim: Option<InvoiceClaim>,
    resolved_return_items: Vec<CreditNoteItem>,
    return_subtotal_cents: i64,
    refund_shape: RefundShape,
    is_manager_override: bool,
    no_receipt: bool,
    override_approved_by: Option<String>,
    override_reason: Option<String>,
    notes: Option<String>,
    session_key: Option<String>,
    cashier_id: String,
    cashier_name: String,
    device_id: Option<String>,
) -> AppResult<Option<CreditNote>> {
    let RefundShape {
        resolved_exchange_items,
        resolved_exchange_products,
        exchange_subtotal_cents,
        exchange_reference,
        net_refund_cents,
        refund_cash_cents,
        balance_reduction_cents,
        refund_breakdown,
    } = refund_shape;

    let moves_cash = refund_breakdown.iter().any(|leg| leg.method == "cash");
    let till = till::open_till(db, session_key.as_deref(), &cashier_id, moves_cash).await?;

    let credit_note_number =
        sequences::service::next_number(db, "creditNote", device_id.clone()).await?;
    let credit_note_key = generate_id(prefixes::CREDIT_NOTE);

    let now = BsonDateTime::now();
    let payments: Vec<PaymentDocument> = refund_breakdown
        .iter()
        .map(|leg| PaymentDocument {
            id: None,
            key: generate_id(prefixes::PAYMENT),
            invoice_key: claim.as_ref().map(|invoice| invoice.key.clone()),
            amount_cents: -leg.amount_cents,
            payment_method: leg.method.clone(),
            notes: Some(if refund_cash_cents > 0 {
                format!("Refund for credit note {credit_note_number}")
            } else {
                format!("{EXCHANGE_DIFFERENCE_PREFIX}{credit_note_number}")
            }),
            session_key: till.as_ref().map(|till| till.session_key.clone()),
            recorded_by_user_id: cashier_id.clone(),
            recorded_by_name_snapshot: cashier_name.clone(),
            recorded_at: now,
            version: 1,
            created_at: now,
            updated_at: now,
            advance_key: None,
        })
        .collect();

    let status = if resolved_return_items
        .iter()
        .any(|item| item.condition == ItemCondition::PendingInspection)
    {
        CreditNoteStatus::AwaitingResolution
    } else {
        CreditNoteStatus::Resolved
    };

    let document = CreditNoteDocument {
        id: None,
        key: credit_note_key,
        credit_note_number,
        invoice_key: claim.as_ref().map(|invoice| invoice.key.clone()),
        invoice_number: claim.as_ref().map(|invoice| invoice.number.clone()),
        no_receipt,
        customer_key: claim
            .as_ref()
            .and_then(|invoice| invoice.customer_key.clone()),
        customer_name_snapshot: claim
            .as_ref()
            .and_then(|invoice| invoice.customer_name.clone()),
        cashier_id,
        cashier_name_snapshot: cashier_name,
        returned_items: resolved_return_items,
        exchange_items: resolved_exchange_items,
        exchange_reference,
        return_subtotal_cents,
        exchange_subtotal_cents,
        net_refund_cents,
        refund_cash_cents,
        balance_reduction_cents,
        refund_breakdown,
        refund_payment_keys: payments.iter().map(|payment| payment.key.clone()).collect(),
        status,
        is_manager_override,
        override_approved_by,
        override_reason,
        notes,
        session_key: till.as_ref().map(|till| till.session_key.clone()),
        voided_at: None,
        voided_by: None,
        voided_reason: None,
        resolution: None,
        version: 1,
        created_at: now,
        updated_at: now,
    };

    let note = retry_conflicts(|| async {
        let mut tx = db.begin().await?;
        if let Some(claim) = &claim
            && repository::invoice::update_invoice_credit_note_progress(
                &mut tx,
                claim.id,
                claim.items.clone(),
                claim.status,
                claim.refunded_cents_delta,
                1,
                claim.version,
            )
            .await?
            .is_none()
        {
            return Ok(None);
        }
        for payment in &payments {
            save_payment(&mut tx, till.as_ref(), payment.clone()).await?;
        }
        let note = repository::credit_notes::insert_credit_note(&mut tx, document.clone()).await?;
        tx.commit().await?;
        Ok(Some(note))
    })
    .await?;
    let Some(note) = note else {
        return Ok(None);
    };

    for ret_item in &note.returned_items {
        apply_return_stock_movement(db, ret_item, &note.key, &note.credit_note_number).await;
        transition_returned_serial(db, ret_item, &note.key).await;
    }
    give_exchange_goods(
        db,
        claim.as_ref(),
        &note,
        &resolved_exchange_products,
        device_id,
    )
    .await;

    Ok(Some(note.into_credit_note()))
}

/// Hands the replacements of a saved credit note to the customer, as a sale does with its lines.
/// Best-effort like the restock beside it: a failure is logged, never undoes the credit note.
async fn give_exchange_goods(
    db: &Db,
    invoice: Option<&InvoiceClaim>,
    note: &CreditNoteDocument,
    products: &HashMap<String, Product>,
    device_id: Option<String>,
) {
    let actor = warranties::service::WarrantyActor {
        user_id: note.cashier_id.clone(),
        name: note.cashier_name_snapshot.clone(),
    };
    let movement_note = format!(
        "Exchange replacement on credit note {}",
        note.credit_note_number
    );
    for (position, item) in note.exchange_items.iter().enumerate() {
        // An item typed in by hand has no stock and no warranty.
        let Some(product) = item.product_key.as_ref().and_then(|key| products.get(key)) else {
            continue;
        };
        let given = match invoice {
            Some(invoice) => {
                let cover = warranties::service::SaleLine {
                    invoice_key: &invoice.key,
                    invoice_number: &invoice.number,
                    sold_at: note.created_at.to_chrono(),
                    customer_key: invoice.customer_key.as_deref(),
                    customer_name: invoice.customer_name.as_deref(),
                    customer_phone: invoice.customer_phone.as_deref(),
                    // Not a line of the bill, so it counts on from the last one.
                    line_index: invoice.items.len() + position,
                    product_key: &product.key,
                    item_name: &item.name,
                    quantity: item.quantity,
                    unit_price_cents: item.unit_price_cents,
                    serial_numbers: &item.serial_numbers,
                    warranty: &product.warranty,
                    exchange: Some(warranties::service::ExchangeSource {
                        credit_note_key: &note.key,
                        credit_note_number: &note.credit_note_number,
                        position,
                    }),
                    actor: &actor,
                    device_id: device_id.clone(),
                };
                hand_over_goods(db, product, item, &note.key, &movement_note, cover).await
            }
            // With no bill, `compute_refund_shape` let through only goods that are plain stock.
            None => inventory::service::stock_batch::move_allocations(
                db,
                &product.key,
                &item.batch_allocations,
                -1,
                StockMovementType::Sale,
                &note.key,
                &movement_note,
            )
            .await
            .map_err(|err| err.to_string()),
        };
        if let Err(warning) = given {
            tracing::warn!(credit_note = %note.credit_note_number, warning, "exchange goods were not fully recorded");
        }
    }
}
