//! What voiding a credit note does to warranties: the claim it refunded is open to be refunded
//! again, the warranties its return cancelled are back in force, and the ones it gave with
//! exchange goods are cancelled.

use super::claim_outcomes::refunded_reason;
use super::claim_steps::{log_step, save_claim, save_warranty};
use super::warranty_events::{self, NewEvent, WarrantyActor};
use super::warranty_issue::{
    RETURNED_PREFIX, exchange_warranty_key, invoice_warranties, returned_reason, void_one,
};
use super::warranty_lookup::require;
use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::billing::{CreditNoteItem, InvoiceItem};
use crate::domain::warranties::{ClaimStatus, WarrantyEventKind, WarrantyStatus};
use crate::modules::warranties::model::WarrantyDocument;
use crate::modules::warranties::repository::{self, ClaimFilter};

/// A credit note being voided, as its warranties need it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct VoidedNote<'a> {
    pub key: &'a str,
    pub number: &'a str,
    pub returned_items: &'a [CreditNoteItem],
    pub exchange_items: &'a [InvoiceItem],
}

/// The warranties given with the note's exchange goods. Goods that carry none are not in it.
async fn exchange_warranties(db: &Db, note: VoidedNote<'_>) -> AppResult<Vec<WarrantyDocument>> {
    let mut found = Vec::new();
    for (position, item) in note.exchange_items.iter().enumerate() {
        for unit in 0..item.serial_numbers.len().max(1) {
            let key = exchange_warranty_key(note.key, position, unit);
            found.extend(repository::find_by_key(db, &key).await?);
        }
    }
    Ok(found)
}

/// Refuses to void a note whose exchange goods were already swapped under their own warranty: the
/// customer holds another unit by now, so the goods the note gave cannot be taken back.
pub(crate) async fn refuse_void_after_replacement(db: &Db, note: VoidedNote<'_>) -> AppResult<()> {
    let given = exchange_warranties(db, note).await?;
    if given
        .iter()
        .any(|warranty| warranty.replaced_by_warranty_key.is_some())
    {
        return Err(AppError::conflict(
            codes::CREDIT_NOTE_EXCHANGE_REPLACED,
            "An item given in this exchange was already replaced under warranty, so this credit note cannot be voided.",
        ));
    }
    Ok(())
}

/// Undoes what the note did to warranties and claims. `items_after_void` are the invoice's lines
/// with the note's returns taken off again.
pub(crate) async fn undo_credit_note(
    db: &Db,
    invoice_key: &str,
    items_after_void: &[InvoiceItem],
    note: VoidedNote<'_>,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let voided = format!("Credit note {} was voided", note.number);
    reopen_refunded_claim(db, invoice_key, note, &voided, actor).await?;

    let reason = returned_reason(note.number);
    for mut warranty in invoice_warranties(db, invoice_key).await? {
        if warranty.status != WarrantyStatus::Void {
            continue;
        }
        let line = usize::try_from(warranty.line_index)
            .ok()
            .and_then(|index| items_after_void.get(index));
        // Goods given in exchange are not a line of the bill and were not returned here.
        let Some(line) = line else { continue };
        let back_in_force = if line.serial_numbers.is_empty() {
            // Several notes can return one line between them, and only the last one is named.
            // The customer holds part of it again, whichever note is voided.
            line.returned_quantity < line.quantity
                && warranty
                    .void_reason
                    .as_deref()
                    .is_some_and(|text| text.starts_with(RETURNED_PREFIX))
        } else {
            warranty.void_reason.as_deref() == Some(reason.as_str())
                && note
                    .returned_items
                    .iter()
                    .any(|item| item.serial_number == warranty.serial_number)
        };
        if back_in_force {
            reinstate(db, &mut warranty, None, &voided, actor).await?;
        }
    }

    for warranty in exchange_warranties(db, note).await? {
        void_one(db, warranty, &voided, actor).await?;
    }
    Ok(())
}

/// Opens the claim this note refunded for another refund, and gives its warranty the units that
/// the refund took off.
async fn reopen_refunded_claim(
    db: &Db,
    invoice_key: &str,
    note: VoidedNote<'_>,
    voided: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let filter = ClaimFilter {
        invoice_key: Some(invoice_key),
        ..ClaimFilter::default()
    };
    let claims = repository::all_claims(db, &filter).await?;
    let refunded = claims
        .into_iter()
        .find(|claim| claim.credit_note_key.as_deref() == Some(note.key));
    let Some(mut claim) = refunded else {
        return Ok(());
    };
    let from = claim.status;
    let expected = claim.version;
    claim.status = ClaimStatus::Decided;
    claim.credit_note_key = None;
    claim.resolved_on = None;
    save_claim(db, &mut claim, expected).await?;
    log_step(
        db,
        &claim,
        WarrantyEventKind::ClaimAdvanced,
        Some(from),
        Some(voided.to_string()),
        actor,
        None,
    )
    .await?;

    // A warranty that was already cancelled when the refund was given lost no units to it; the
    // log says whether it did.
    let reason = refunded_reason(note.number);
    let took_units = repository::list_events(db, &claim.warranty_key)
        .await?
        .iter()
        .any(|event| {
            event.kind == WarrantyEventKind::Voided
                && event.claim_key.as_deref() == Some(claim.key.as_str())
                && event.note.as_deref() == Some(reason.as_str())
        });
    if !took_units {
        return Ok(());
    }
    let mut warranty = require(db, &claim.warranty_key).await?;
    let claimed = warranty.claimed_quantity.ok_or_else(|| {
        AppError::internal(format!(
            "warranty {} was refunded without a claimed quantity",
            warranty.warranty_number
        ))
    })?;
    warranty.quantity += claim.units();
    warranty.claimed_quantity = Some(claimed + claim.units());
    if warranty.status == WarrantyStatus::Void
        && warranty.void_reason.as_deref() != Some(reason.as_str())
    {
        // Cancelled for another reason since: it gets its units back but stays cancelled.
        let expected = warranty.version;
        return save_warranty(db, &mut warranty, expected).await;
    }
    reinstate(db, &mut warranty, Some(&claim.key), voided, actor).await
}

/// Puts a warranty back in force, or back under its claim when every unit is held by one, and
/// logs why.
async fn reinstate(
    db: &Db,
    warranty: &mut WarrantyDocument,
    claim_key: Option<&str>,
    note: &str,
    actor: &WarrantyActor,
) -> AppResult<()> {
    let from = warranty.status;
    let expected = warranty.version;
    warranty.void_reason = None;
    warranty.status = if warranty.claimed_quantity >= Some(warranty.quantity) {
        WarrantyStatus::UnderClaim
    } else {
        WarrantyStatus::Active
    };
    save_warranty(db, warranty, expected).await?;
    warranty_events::record(
        db,
        NewEvent {
            warranty_key: &warranty.key,
            claim_key,
            kind: WarrantyEventKind::Reinstated,
            from_status: Some(from.as_str()),
            to_status: Some(warranty.status.as_str()),
            note: Some(note.to_string()),
            actor,
            approved_by: None,
        },
    )
    .await
}
