//! Applying customer advances to a bill: checked before anything is written, then turned into
//! the payment rows that sit beside the invoice.

use std::collections::HashSet;

use mongodb::bson::DateTime as BsonDateTime;

use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::billing::AppliedAdvanceRequest;
use crate::modules::advances::model::AdvanceDocument;
use crate::modules::advances::service::advance_for_bill;
use crate::modules::billing::model::PaymentDocument;

/// One advance a bill uses, as it was when the bill was checked.
#[derive(Debug)]
pub(super) struct AppliedAdvance {
    pub(super) advance: AdvanceDocument,
    pub(super) amount_cents: i64,
}

/// Who took the bill and when, for the payment rows.
pub(super) struct Cashier<'a> {
    pub(super) user_id: &'a str,
    pub(super) name: &'a str,
    pub(super) session_key: Option<&'a str>,
    pub(super) at: BsonDateTime,
}

/// Checks every advance the sale wants to use: it exists, belongs to the bill's customer, is
/// listed once, holds the amount asked for, and together they do not exceed the bill.
pub(super) async fn resolve(
    db: &Db,
    requested: &[AppliedAdvanceRequest],
    customer_key: Option<&str>,
    total_cents: i64,
) -> AppResult<Vec<AppliedAdvance>> {
    if requested.is_empty() {
        return Ok(Vec::new());
    }
    let Some(customer_key) = customer_key else {
        return Err(AppError::validation_with_code(
            "An advance can only be applied to a bill for the customer who paid it",
            codes::ADVANCE_NEEDS_CUSTOMER,
        ));
    };
    let mut seen = HashSet::new();
    let mut applied = Vec::with_capacity(requested.len());
    let mut sum_cents = 0_i64;
    for request in requested {
        if !seen.insert(request.advance_key.as_str()) {
            return Err(AppError::validation_with_code(
                "The same advance is listed twice",
                codes::ADVANCE_LISTED_TWICE,
            ));
        }
        if request.amount_cents <= 0 {
            return Err(AppError::validation(
                "An advance applied to a bill must be more than zero",
            ));
        }
        let (advance, balance) = advance_for_bill(db, &request.advance_key).await?;
        if advance.customer_key != customer_key {
            return Err(AppError::conflict(
                codes::ADVANCE_OTHER_CUSTOMER,
                format!(
                    "Advance {} was paid by another customer",
                    advance.advance_number
                ),
            ));
        }
        if request.amount_cents > balance.remaining_cents {
            return Err(AppError::conflict(
                codes::ADVANCE_EXCEEDS_REMAINING,
                format!(
                    "Advance {} holds only {} cents",
                    advance.advance_number, balance.remaining_cents
                ),
            ));
        }
        sum_cents += request.amount_cents;
        applied.push(AppliedAdvance {
            advance,
            amount_cents: request.amount_cents,
        });
    }
    if sum_cents > total_cents {
        return Err(AppError::conflict(
            codes::ADVANCE_EXCEEDS_TOTAL,
            "The advances applied are more than the bill total",
        ));
    }
    Ok(applied)
}

/// What the advances cover of the bill, in cents.
#[must_use]
pub(super) fn covered_cents(applied: &[AppliedAdvance]) -> i64 {
    applied.iter().map(|a| a.amount_cents).sum()
}

/// One `advance` payment row per advance, which is what pays that part of the bill.
#[must_use]
pub(super) fn payment_documents(
    applied: &[AppliedAdvance],
    invoice_key: &str,
    cashier: &Cashier<'_>,
) -> Vec<PaymentDocument> {
    applied
        .iter()
        .map(|a| PaymentDocument {
            id: None,
            key: generate_id(prefixes::PAYMENT),
            invoice_key: Some(invoice_key.to_string()),
            amount_cents: a.amount_cents,
            payment_method: "advance".to_string(),
            notes: Some(format!("Advance {}", a.advance.advance_number)),
            session_key: cashier.session_key.map(str::to_string),
            recorded_by_user_id: cashier.user_id.to_string(),
            recorded_by_name_snapshot: cashier.name.to_string(),
            recorded_at: cashier.at,
            version: 1,
            created_at: cashier.at,
            updated_at: cashier.at,
            advance_key: Some(a.advance.key.clone()),
        })
        .collect()
}
