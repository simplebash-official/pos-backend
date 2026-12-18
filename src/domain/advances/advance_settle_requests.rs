//! Request bodies for paying an advance back, keeping it, or taking back one entered by mistake.

use serde::Deserialize;
use utoipa::ToSchema;

/// Body of `POST /api/advances/{key}/refund`: pays part or all of what an advance still holds
/// back to the customer, by the way it was received.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefundAdvanceRequest {
    /// How much to pay back, in cents; more than zero and at most what the advance still holds.
    pub amount_cents: i64,
    /// Why it is paid back; required, at most 200 characters.
    pub reason: String,
    /// The card slip or transfer reference of the refund; required for a card or online
    /// advance, refused for cash.
    #[serde(default)]
    pub reference: Option<String>,
}

/// Body of `POST /api/advances/{key}/forfeit`: the shop keeps part or all of what an advance
/// still holds. No money moves; it becomes income from the day it is recorded.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForfeitAdvanceRequest {
    /// How much the shop keeps, in cents; more than zero and at most what the advance holds.
    pub amount_cents: i64,
    /// Why; required, at most 200 characters.
    pub reason: String,
}

/// Body of `POST /api/advances/{key}/reverse`: takes back an advance entered by mistake. Only
/// while nothing was applied or settled; the whole amount goes back the way it came in.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReverseAdvanceRequest {
    /// What was wrong with the entry; required, at most 200 characters.
    pub reason: String,
    /// The reference of a card or online refund; required for those, refused for cash.
    #[serde(default)]
    pub reference: Option<String>,
}
