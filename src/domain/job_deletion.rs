//! Why a repair or print job was deleted, kept with the job.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Who deleted a job, when and why. Stored and synced as one value beside the job, in this shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobDeletion {
    /// The reason the person gave.
    pub reason: String,
    /// Name of the person who deleted the job, as it was then.
    pub deleted_by_name: String,
    pub deleted_at: DateTime<Utc>,
}

/// Body of `DELETE /repairs/{id}` and `DELETE /print-jobs/{id}`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteJobRequest {
    /// Why the job is being deleted. Required, at most 200 letters.
    pub reason: String,
    /// The advance money the person saw still held for the job, in cents; 0 when there is none.
    /// The job is not deleted when the held money is another amount by now.
    pub held_advance_cents: i64,
}
