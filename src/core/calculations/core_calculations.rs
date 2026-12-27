use crate::core::error::{AppError, AppResult};
use crate::domain::billing::{InvoiceItem, MONEY_METHODS, PricingAdjustments, SplitPayment};
use pos_calc_core::calculations::order_discount_cents;

/// The order discount as it is stored: its type, its value and what it comes to in cents.
#[must_use]
pub fn compute_order_discount(
    subtotal_cents: i64,
    adjustments: Option<&PricingAdjustments>,
) -> (String, f64, i64) {
    match adjustments {
        Some(PricingAdjustments {
            discount_type,
            discount_value,
        }) => (
            discount_type.clone(),
            *discount_value,
            order_discount_cents(subtotal_cents, discount_type, *discount_value),
        ),
        None => ("fixed".to_string(), 0.0, 0),
    }
}

/// Refuses an order discount that is no discount: an unknown type, a negative value or more than
/// the whole bill.
pub(crate) fn validate_order_discount(adjustments: &PricingAdjustments) -> AppResult<()> {
    let PricingAdjustments {
        discount_type,
        discount_value,
    } = adjustments;
    if discount_type != "percentage" && discount_type != "fixed" {
        return Err(AppError::validation(
            "Discount type must be 'percentage' or 'fixed'",
        ));
    }
    if !discount_value.is_finite() || *discount_value < 0.0 {
        return Err(AppError::validation("Discount cannot be negative"));
    }
    if discount_type == "percentage" && *discount_value > 100.0 {
        return Err(AppError::validation("Discount cannot be more than 100%"));
    }
    Ok(())
}

/// Computes all sale totals: (subtotal_cents, discount_type, discount_value, discount_cents, total_cents).
#[must_use]
pub fn compute_sale_totals(
    items: &[InvoiceItem],
    adjustments: Option<&PricingAdjustments>,
) -> (i64, String, f64, i64, i64) {
    let subtotal_cents: i64 = items.iter().map(|item| item.total_cents).sum();
    let (discount_type, discount_value, discount_cents) =
        compute_order_discount(subtotal_cents, adjustments);
    let total_cents = (subtotal_cents - discount_cents).max(0);
    (
        subtotal_cents,
        discount_type,
        discount_value,
        discount_cents,
        total_cents,
    )
}

/// Validates split payment legs against total due.
pub fn validate_split_payments(total_cents: i64, legs: &[SplitPayment]) -> AppResult<()> {
    if legs.is_empty() {
        return Err(AppError::validation(
            "A split payment must include at least one split leg",
        ));
    }

    for leg in legs {
        if leg.amount_cents < 0 {
            return Err(AppError::validation(
                "Split payment leg amount cannot be negative",
            ));
        }
        if !MONEY_METHODS.contains(&leg.method.as_str()) {
            return Err(AppError::validation(format!(
                "Invalid split payment method '{}'. Must be one of: {}",
                leg.method,
                MONEY_METHODS.join(", ")
            )));
        }
    }

    let legs_total: i64 = legs.iter().map(|leg| leg.amount_cents).sum();
    if legs_total != total_cents {
        return Err(AppError::validation(
            "Split payment legs must add up to the amount to pay",
        ));
    }

    Ok(())
}
