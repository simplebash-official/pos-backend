//! The money part of taking an advance, shared by every request that can take one.

use crate::domain::advances::AdvanceMethod;
use serde::Deserialize;
use utoipa::ToSchema;

/// What the customer hands over and how.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvancePaymentRequest {
    /// What was received, in cents; more than zero.
    pub amount_cents: i64,
    /// How the customer paid.
    pub payment_method: AdvanceMethod,
    /// Last four digits of the card; required for a card payment, refused otherwise.
    pub card_last4: Option<String>,
    /// The card slip or transfer reference; required for an online payment, optional for a card,
    /// refused for cash.
    pub reference: Option<String>,
    /// A note for staff, at most 200 characters.
    pub note: Option<String>,
}
