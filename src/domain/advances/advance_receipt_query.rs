//! The query of the printed advance receipt.

use crate::domain::job_receipts::JobReceiptPaper;
use serde::Deserialize;
use utoipa::IntoParams;

/// `GET /advances/{key}/documents/advance-receipt`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct AdvanceReceiptQuery {
    /// `a5`, `thermal-58` or `thermal-80` (the papers every shop slip uses).
    pub paper: JobReceiptPaper,
    /// A design family for this print only; defaults to the shop's choice for advance receipts.
    pub template: Option<String>,
}
