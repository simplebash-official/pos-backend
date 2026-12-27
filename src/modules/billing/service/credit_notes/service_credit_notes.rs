use crate::clients::db::Db;
use crate::clients::uow::retry_conflicts;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{build_bson_regex, calculate_pagination, shop_today_range};
use crate::domain::billing::{
    CreditNote, CreditNoteListQuery, CreditNoteListResponse, CreditNoteStatus, InvoiceItem,
    InvoiceStatus, ItemCondition, VoidCreditNoteRequest, apply_resolution,
};
use crate::domain::inventory::{SerialStatus, StockMovementType};
use crate::modules::billing::model::{CreditNoteDocument, InvoiceDocument};
use crate::modules::billing::repository;
use crate::modules::billing::service::payments::{
    invoice_changed, reversal_of, save_payment, till_to_reverse,
};
use crate::modules::customers;
use crate::modules::inventory;
use crate::modules::inventory::service::product_serial::ReturnedSale;
use crate::modules::sessions::model::CREDIT_NOTE_REVERSAL_PREFIX;
use crate::modules::warranties;
use mongodb::bson::{DateTime as BsonDateTime, Document, doc};

/// Look up a single credit note by its hex ObjectId or unique model key (`cn_...`).
pub async fn get_credit_note(db: &Db, id_or_key: &str) -> AppResult<CreditNote> {
    let document = repository::credit_notes::find_credit_note_by_id_or_key(db, id_or_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Credit note not found", codes::CREDIT_NOTE_NOT_FOUND)
        })?;
    Ok(document.into_credit_note())
}

/// Converts a page of raw `credit_notes` documents — as read by the sync
/// module's cursor scan — into the `CreditNote` shape the REST reads return.
pub(crate) fn hydrate_sync_documents(documents: Vec<Document>) -> AppResult<Vec<CreditNote>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<CreditNoteDocument>(document)?.into_credit_note())
        })
        .collect()
}

/// What an invoice has been paid so far, one entry per payment (method, cents), refunds being
/// negative. The refund preview caps the cash refund at their sum and splits it across them.
/// What an advance paid is listed under the way that advance was received, because that is how
/// it is paid back.
pub async fn invoice_payment_legs(db: &Db, invoice_key: &str) -> AppResult<Vec<(String, i64)>> {
    let payments = repository::list_payments_for_invoice(db, invoice_key).await?;
    let advance_keys: Vec<String> = payments
        .iter()
        .filter_map(|p| p.advance_key.clone())
        .collect();
    let receipts =
        crate::modules::advances::service::receipts_of_advances(db, &advance_keys).await?;
    Ok(payments
        .into_iter()
        .map(|p| match &p.advance_key {
            Some(key) => (receipts[key].method.to_string(), p.amount_cents),
            None => (p.payment_method, p.amount_cents),
        })
        .collect())
}

/// Which of several lines of the same product a returned item means — a
/// product is on one line per price it was sold at.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct LineHint<'a> {
    /// The price the returned unit was sold at (what a new return names).
    pub unit_price_cents: Option<i64>,
    /// The batches the returned units went back into (what a stored credit
    /// note carries); always a subset of the sold line's own batches.
    pub batch_keys: &'a [&'a str],
}

/// Finds the invoice line a returned item refers to: product key (narrowed by
/// `hint` when the product is on more than one line), then source ticket key,
/// then case-insensitive name; a sole line with a sole returned item always
/// matches. Shared with sync's derived-field recompute so a replicated credit
/// note updates the same line a local one would.
pub(crate) fn line_match(
    items: &[InvoiceItem],
    product_key: Option<&str>,
    source_ticket_key: Option<&str>,
    name: Option<&str>,
    hint: LineHint,
    sole_line_and_sole_return: bool,
) -> Option<usize> {
    items.iter().position(|item| {
        if let (Some(req_pk), Some(item_pk)) = (product_key, item.product_key.as_deref())
            && req_pk == item_pk
        {
            let price_matches = hint
                .unit_price_cents
                .is_none_or(|price| price == item.unit_price_cents);
            let batches_match = hint.batch_keys.iter().all(|key| {
                item.batch_allocations
                    .iter()
                    .any(|allocation| allocation.batch_key == *key)
            });
            return price_matches && batches_match;
        }
        if let (Some(req_stk), Some(item_stk)) =
            (source_ticket_key, item.source_ticket_key.as_deref())
            && req_stk == item_stk
        {
            return true;
        }
        if let Some(req_name) = name
            && req_name.eq_ignore_ascii_case(&item.name)
        {
            return true;
        }
        sole_line_and_sole_return
    })
}

/// List credit notes matching query filters with pagination.
pub async fn list_credit_notes(
    db: &Db,
    query: CreditNoteListQuery,
) -> AppResult<CreditNoteListResponse> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(search) = query.search.filter(|s| !s.trim().is_empty()) {
        let pattern = build_bson_regex(search.trim());
        let mut or_clauses = vec![
            doc! { "credit_note_number": { "$regex": pattern.clone() } },
            doc! { "invoice_number": { "$regex": pattern.clone() } },
            doc! { "customer_name_snapshot": { "$regex": pattern } },
        ];

        let digits: String = search.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(num) = digits.parse::<u64>() {
            let padded_cn = format!("CN-{num:06}");
            let padded_inv = format!("INV-{num:06}");
            or_clauses.push(doc! { "credit_note_number": padded_cn });
            or_clauses.push(doc! { "invoice_number": padded_inv });
        }

        and_clauses.push(doc! { "$or": or_clauses });
    }
    if let Some(invoice_key) = query.invoice_key.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "invoice_key": invoice_key.trim() });
    }
    if let Some(customer_key) = query.customer_key.filter(|s| !s.trim().is_empty()) {
        and_clauses.push(doc! { "customer_key": customer_key.trim() });
    }
    if query.date_preset.as_deref() == Some("today") {
        let (today_start, today_end) = shop_today_range();
        and_clauses.push(doc! {
            "created_at": {
                "$gte": BsonDateTime::from_chrono(today_start),
                "$lt": BsonDateTime::from_chrono(today_end),
            }
        });
    }

    let filter = if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    };

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let (documents, total) =
        repository::credit_notes::list_credit_notes(db, filter, skip, limit).await?;
    let credit_notes = documents
        .into_iter()
        .map(|d| d.into_credit_note())
        .collect();
    let total_pages = total.div_ceil(limit);

    Ok(CreditNoteListResponse {
        credit_notes,
        total,
        page,
        limit,
        total_pages,
    })
}

/// Undoes a credit note: marks it `Voided` with a mandatory reason, takes its money back into the
/// shift and the drawer, gives the returned quantity back to the invoice and its serialized units
/// back to that sale, all in one transaction. Then it takes the restocked units out of stock
/// again, puts the exchange goods back in, puts the returned goods' warranties back in force and
/// restores the customer's totals. `ReturnWriteOff`/`ReturnSupplierRma` moved no quantity, so there is nothing to undo.
pub async fn void_credit_note(
    db: &Db,
    id_or_key: &str,
    body: VoidCreditNoteRequest,
    voided_by: String,
    voided_by_name: String,
) -> AppResult<CreditNote> {
    crate::core::logging::domain::tracked("billing.credit_note_voided", async move {
        if body.reason.trim().is_empty() {
            return Err(AppError::validation(
                "A reason is required to void a credit note",
            ));
        }

        let existing = repository::credit_notes::find_credit_note_by_id_or_key(db, id_or_key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Credit note not found", codes::CREDIT_NOTE_NOT_FOUND)
            })?;

        if existing.status == CreditNoteStatus::Voided {
            return Err(AppError::conflict(
                codes::CREDIT_NOTE_ALREADY_VOIDED,
                "This credit note has already been voided",
            ));
        }

        let mut money = Vec::with_capacity(existing.refund_payment_keys.len());
        for payment_key in &existing.refund_payment_keys {
            let payment = repository::find_payment_by_key(db, payment_key)
                .await?
                .ok_or_else(|| {
                    AppError::internal(format!(
                        "Payment {payment_key} of credit note {} is missing",
                        existing.credit_note_number
                    ))
                })?;
            money.push(payment);
        }
        let till = till_to_reverse(db, &money, &voided_by).await?;

        let invoice = match &existing.invoice_key {
            Some(key) => Some(
                repository::find_invoice_by_key(db, key)
                    .await?
                    .ok_or_else(|| {
                        AppError::not_found_with_code("Invoice not found", codes::INVOICE_NOT_FOUND)
                    })?,
            ),
            None => None,
        };
        let returned = apply_resolution(&existing.returned_items, existing.resolution.as_ref());
        let serialized: Vec<(&str, &str, SerialStatus)> = returned
            .iter()
            .filter_map(|item| {
                let status = inventory::service::product_serial::status_after_return(
                    item.condition,
                    item.disposition,
                );
                Some((
                    item.product_key.as_deref()?,
                    item.serial_number.as_deref()?,
                    status,
                ))
            })
            .collect();
        if invoice.is_none() && !serialized.is_empty() {
            return Err(AppError::validation(
                "This return names a serial number but no bill to give the unit back to, so it \
                 cannot be voided",
            ));
        }
        let undone = warranties::service::VoidedNote {
            key: &existing.key,
            number: &existing.credit_note_number,
            returned_items: &existing.returned_items,
            exchange_items: &existing.exchange_items,
        };
        warranties::service::refuse_void_after_replacement(db, undone).await?;
        let refunded_delta = -(existing.refund_cash_cents + existing.balance_reduction_cents);
        let restored = match &invoice {
            Some(invoice) => {
                // The refund rows are taken back below, so what they moved no longer counts.
                let given_back: i64 = money.iter().map(|payment| payment.amount_cents).sum();
                let paid_cents = repository::list_payments_for_invoice(db, &invoice.key)
                    .await?
                    .iter()
                    .map(|payment| payment.amount_cents)
                    .sum::<i64>()
                    - given_back;
                let status = invoice.status.after_progress(
                    invoice.is_credit,
                    invoice.total_cents,
                    paid_cents,
                    invoice.refunded_cents + refunded_delta,
                );
                Some((invoice, restored_items(invoice, &existing), status))
            }
            None => None,
        };

        let updated = retry_conflicts(|| async {
let mut tx = db.begin().await?;
        let updated = repository::credit_notes::void_credit_note(
            &mut tx,
            existing
                .id
                .expect("persisted credit note document must have an _id"),
            existing.version,
            &voided_by,
            &body.reason,
        )
        .await?
        .ok_or_else(|| {
            AppError::conflict(
                codes::VERSION_CONFLICT,
                "This credit note was changed by someone else just now. Please try again.",
            )
        })?;
        if let Some((invoice, items, status)) = &restored {
            repository::invoice::update_invoice_credit_note_progress(
                &mut tx,
                invoice.id.expect("persisted invoice document must have an _id"),
                items.clone(),
                *status,
                refunded_delta,
                -1,
                invoice.version,
            )
            .await?
            .ok_or_else(invoice_changed)?;
            for (product_key, serial_number, returned_as) in &serialized {
                inventory::service::product_serial::undo_serial_return(
                    &mut tx,
                    product_key,
                    serial_number,
                    *returned_as,
                    ReturnedSale {
                        credit_note_key: &existing.key,
                        invoice_key: &invoice.key,
                        sold_at: invoice.created_at,
                    },
                )
                .await?;
            }
        }
        for payment in &money {
            let reversal = reversal_of(
                payment,
                till.as_ref(),
                format!(
                    "{CREDIT_NOTE_REVERSAL_PREFIX}{} (voided)",
                    existing.credit_note_number
                ),
                &voided_by,
                &voided_by_name,
            );
            save_payment(&mut tx, till.as_ref(), reversal).await?;
        }
tx.commit().await?;
Ok(updated)
})
.await?;

        for item in &returned {
            if item.condition != ItemCondition::Resalable
                && item.condition != ItemCondition::OpenBoxDiscount
            {
                continue;
            }
            let Some(product_key) = &item.product_key else {
                continue;
            };
            if let Err(err) = inventory::service::stock_batch::move_allocations(
                db,
                product_key,
                &item.batch_allocations,
                -1,
                StockMovementType::ReturnRestock,
                &existing.key,
                &format!("Void of credit note {}", existing.credit_note_number),
            )
            .await
            {
                tracing::warn!(product_key, error = %err, "could not reverse credit note restock");
            }
        }

        for item in &existing.exchange_items {
            take_back_exchange_goods(db, item, &existing).await;
        }
        if let Some((invoice, items, _)) = &restored
            && invoice.status != InvoiceStatus::Voided
        {
            let actor = warranties::service::WarrantyActor {
                user_id: voided_by.clone(),
                name: voided_by_name.clone(),
            };
            if let Err(err) =
                warranties::service::undo_credit_note(db, &invoice.key, items, undone, &actor).await
            {
                tracing::error!(credit_note = %existing.credit_note_number, error = %err, "credit note voided but its warranties were not put back");
            }
        }

        if let Some(invoice) = &invoice
            && let Some(customer_key) = &invoice.customer_key
        {
            // A voided bill is owed by nobody, so only its refund is undone.
            let owed_again = if invoice.is_credit && invoice.status != InvoiceStatus::Voided {
                existing.balance_reduction_cents
            } else {
                0
            };
            if let Err(err) = customers::service::apply_financial_delta(
                db,
                customer_key,
                existing.refund_cash_cents,
                owed_again,
            )
            .await
            {
                tracing::warn!(customer_key, error = %err, "could not restore customer totals on credit note void");
            }
        }

        Ok(updated.into_credit_note())
    })
    .await
}

/// Puts a replacement given on a voided credit note back in stock. Best-effort like the restock
/// beside it: a failure is logged, never undoes the void.
async fn take_back_exchange_goods(db: &Db, item: &InvoiceItem, note: &CreditNoteDocument) {
    // An item typed in by hand came out of no stock.
    let Some(product_key) = &item.product_key else {
        return;
    };
    if let Err(err) = inventory::service::stock_batch::move_allocations(
        db,
        product_key,
        &item.batch_allocations,
        1,
        StockMovementType::InvoiceVoidReversal,
        &note.key,
        &format!("Void of credit note {}", note.credit_note_number),
    )
    .await
    {
        tracing::warn!(product_key, error = %err, "could not put exchange goods back in stock");
        return;
    }
    let Some(invoice_key) = &note.invoice_key else {
        return;
    };
    for serial_number in &item.serial_numbers {
        if let Err(err) = inventory::service::product_serial::release_sold_serial(
            db,
            product_key,
            serial_number,
            invoice_key,
        )
        .await
        {
            tracing::warn!(product_key, serial_number, error = %err, "could not put an exchanged unit's serial back in stock");
        }
    }
}

/// The invoice's lines with what `note` returned taken off again. Each returned line gives its
/// quantity back to the one invoice line it came from (a product sold at two prices is on two lines).
fn restored_items(invoice: &InvoiceDocument, note: &CreditNoteDocument) -> Vec<InvoiceItem> {
    let mut items = invoice.items.clone();
    let sole = items.len() == 1 && note.returned_items.len() == 1;
    for returned in &note.returned_items {
        let batch_keys: Vec<&str> = returned
            .batch_allocations
            .iter()
            .map(|a| a.batch_key.as_str())
            .collect();
        if let Some(idx) = line_match(
            &items,
            returned.product_key.as_deref(),
            returned.source_ticket_key.as_deref(),
            Some(&returned.name),
            LineHint {
                unit_price_cents: None,
                batch_keys: &batch_keys,
            },
            sole,
        ) {
            let line = &mut items[idx];
            line.returned_quantity = (line.returned_quantity - returned.quantity).max(0);
        }
    }
    items
}
