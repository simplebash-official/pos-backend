//! The request body for taking money from a customer before a bill exists.

use crate::domain::advances::{AdvanceJobKind, AdvancePaymentRequest};
use serde::Deserialize;
use utoipa::ToSchema;

/// The job an advance is taken for.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceJobRef {
    /// Whether the job is a repair or a print job.
    pub kind: AdvanceJobKind,
    /// The job's key (`rep_...` or `prn_...`).
    pub key: String,
}

/// Body of `POST /api/advances`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReceiveAdvanceRequest {
    /// The customer who pays; the advance can only be applied to this customer's bills.
    pub customer_key: String,
    /// The job it is taken for. Absent for money taken with no job (a deposit on an order).
    #[serde(default)]
    pub job: Option<AdvanceJobRef>,
    /// What is paid and how.
    #[serde(flatten)]
    pub payment: AdvancePaymentRequest,
    /// The shift to record it in; the caller's own open shift when absent.
    #[serde(default)]
    pub session_key: Option<String>,
}
