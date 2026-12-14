//! The rows an itemised repair or print job shows under its bill line. Information only: the job
//! stays one line, and totals, returns, stock and profit are read from the line itself.

use crate::domain::print_jobs::PrintJobItem;
use crate::domain::repairs::RepairItem;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// One service or item of a billed job, as the customer reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct BilledJobItem {
    /// The job item's own key (`rit_…` or `pit_…`); a warranty points at it.
    pub key: String,
    /// What was done or sold.
    pub description: String,
    /// Always 1 for repair work.
    pub quantity: i64,
    /// What one costs before its discount. For repair work, the labour and the part together.
    pub unit_price_cents: i64,
    /// What was taken off this row; 0 for none.
    pub discount_cents: i64,
}

impl From<&RepairItem> for BilledJobItem {
    fn from(item: &RepairItem) -> Self {
        Self {
            key: item.key.clone(),
            description: item.description.clone(),
            quantity: 1,
            unit_price_cents: item.labor_cents + item.part_cents,
            discount_cents: item.discount_cents(),
        }
    }
}

impl From<&PrintJobItem> for BilledJobItem {
    fn from(item: &PrintJobItem) -> Self {
        Self {
            key: item.key.clone(),
            description: item.description.clone(),
            quantity: item.quantity,
            unit_price_cents: item.unit_price_cents,
            discount_cents: item.discount_cents(),
        }
    }
}
