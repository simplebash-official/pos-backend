use crate::domain::print_jobs::PrintJob;
use crate::domain::repairs::Repair;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Rows on a page when the caller names no limit.
pub const DEFAULT_PAGE_LIMIT: u64 = 25;

/// Most rows one page may ask for.
pub const MAX_PAGE_LIMIT: u64 = 100;

/// Deepest position (`page * limit`) the list can reach. Each kind is read up to this position
/// and the kinds are merged, so the cost of a page grows with its depth; a person who needs older
/// jobs narrows the list with search or a filter instead.
pub const MAX_WINDOW: u64 = 1000;

/// Which kind of job a request or a row is about. The wire names match `HomeJobKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Repair,
    PrintJob,
}

/// The stored statuses of a job the shop is still working on. From `ready` on the work is done, so
/// the job is neither open nor late: it waits for the customer. This is the only such list; every
/// count, filter and reminder uses it.
pub const IN_PROGRESS_JOB_STATUSES: [&str; 3] = ["received", "diagnosing", "in_repair"];

/// Whether the shop is still working on a job with this stored status.
#[must_use]
pub fn is_job_in_progress(status: &str) -> bool {
    IN_PROGRESS_JOB_STATUSES.contains(&status)
}

/// The part of the shop's work a job is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobStage {
    /// Still being worked on (`IN_PROGRESS_JOB_STATUSES`): not ready, handed back or cancelled.
    Open,
    /// Open, with a promised day before the shop's today (the shop's calendar day, not UTC).
    Overdue,
    Received,
    /// Repairs only: a print job never has this status, so it never matches.
    Diagnosing,
    /// "In repair" for a repair and "in production" for a print job: both store `in_repair`.
    InRepair,
    Ready,
    Delivered,
    Cancelled,
}

impl JobStage {
    /// The stored status a stage names exactly, `None` for the two stages that span statuses.
    #[must_use]
    pub fn exact_status(self) -> Option<&'static str> {
        match self {
            Self::Open | Self::Overdue => None,
            Self::Received => Some("received"),
            Self::Diagnosing => Some("diagnosing"),
            Self::InRepair => Some("in_repair"),
            Self::Ready => Some("ready"),
            Self::Delivered => Some("delivered"),
            Self::Cancelled => Some("cancelled"),
        }
    }
}

/// The only date filter the list knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum JobDatePreset {
    /// Created today, in the shop's calendar.
    Today,
}

/// Query for `GET /jobs`. Every filter is optional; none given lists every job.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct JobListQuery {
    /// Only this kind of job.
    pub kind: Option<JobKind>,
    /// Only jobs in this stage.
    pub stage: Option<JobStage>,
    /// Ticket number, customer name or phone, a repair's device model or a print job's type.
    pub search: Option<String>,
    /// Only the jobs assigned to this employee. A blank key is refused.
    pub assigned_employee_id: Option<String>,
    /// Only the jobs of this registered customer. A blank key is refused.
    pub customer_key: Option<String>,
    /// Only jobs created in this period.
    pub date_preset: Option<JobDatePreset>,
    /// Page number, from 1.
    pub page: Option<u64>,
    /// Rows per page, 1 to 100 (25 when absent).
    pub limit: Option<u64>,
}

/// A job list request's filters after checking: text is trimmed and never blank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFilter {
    pub stage: Option<JobStage>,
    pub search: Option<String>,
    pub assigned_employee_id: Option<String>,
    pub customer_key: Option<String>,
    pub created_today: bool,
}

/// One row of the combined list: the whole job, so the screen can open it without another read.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(tag = "kind", content = "job", rename_all = "snake_case")]
pub enum JobListItem {
    Repair(Repair),
    PrintJob(PrintJob),
}

/// Response of `GET /jobs`: one page of jobs, newest change first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobListResponse {
    pub jobs: Vec<JobListItem>,
    /// Every job matching the filters, on all pages.
    pub total: u64,
    pub page: u64,
    pub limit: u64,
    pub total_pages: u64,
}

/// Query for `GET /jobs/stats`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct JobStatsQuery {
    /// Count only this kind of job; absent counts them all.
    pub kind: Option<JobKind>,
}

/// Response of `GET /jobs/stats`: the Jobs screen's KPI cards and stage counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct JobStats {
    /// Jobs created today (shop calendar).
    pub today_job_count: u64,
    /// Sum of `priceCents` of the jobs created today.
    pub today_revenue_cents: i64,
    /// Jobs still being worked on; a job ready for pickup is counted in `readyJobCount` only.
    pub open_job_count: u64,
    /// Open jobs whose promised day is before the shop's today.
    pub overdue_job_count: u64,
    /// Jobs ready for pickup.
    pub ready_job_count: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_received_diagnosing_and_in_repair_jobs_are_in_progress() {
        for status in ["received", "diagnosing", "in_repair"] {
            assert!(is_job_in_progress(status), "{status}");
        }
        for status in ["ready", "delivered", "cancelled"] {
            assert!(!is_job_in_progress(status), "{status}");
        }
    }
}
