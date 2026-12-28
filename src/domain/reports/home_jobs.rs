//! Response types of the Home screen's job endpoints: `/reports/home/pipeline` and
//! `/reports/home/technicians`. Both read only the open jobs (plus a bounded window of delivered
//! ones), never the whole job history.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::domain::employees::EmployeeRole;

/// Which kind of job a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HomeJobKind {
    Repair,
    PrintJob,
}

/// Jobs in the shop sitting in one stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeStageCount {
    /// `received`, `diagnosing` (repairs only), `in_repair` or `ready`.
    pub stage: String,
    pub count: u64,
    /// Of `count`, the jobs whose promised day is before the shop's today; always 0 for `ready`,
    /// whose work is done.
    pub overdue: u64,
}

/// The jobs of one kind still in the shop, by stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeStageBoard {
    pub stages: Vec<HomeStageCount>,
    /// Every job in the shop, ready for pickup included.
    pub open: u64,
    pub overdue: u64,
}

/// One job in the shop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeOpenJob {
    pub key: String,
    pub kind: HomeJobKind,
    pub ticket_number: String,
    /// The device model of a repair, the job type of a print job.
    pub title: String,
    pub customer_name: String,
    /// Absent while no one is assigned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub technician_name: Option<String>,
    pub stage: String,
    /// Shop-local day the job was promised (`YYYY-MM-DD`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub promised_on: Option<String>,
    /// Whole shop days past the promised day; present only when overdue.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_late: Option<i64>,
}

/// `GET /reports/home/pipeline` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomePipelineResponse {
    pub server_time: DateTime<Utc>,
    pub repairs: HomeStageBoard,
    pub print_jobs: HomeStageBoard,
    /// The most urgent open jobs (overdue first, then soonest promised), at most `jobsLimit`.
    pub jobs: Vec<HomeOpenJob>,
    pub jobs_limit: u64,
    /// Mean hours from creation to hand-back over jobs delivered in the last 30 days; absent when
    /// none were.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub average_turnaround_hours: Option<i64>,
}

/// One technician's workload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeTechnician {
    pub employee_key: String,
    pub name: String,
    pub role: EmployeeRole,
    /// Jobs in the shop per stage (repairs and print jobs together), every stage present.
    pub stages: Vec<HomeStageCount>,
    /// Every job of theirs in the shop, ready for pickup included.
    pub open: u64,
    pub overdue: u64,
    /// Jobs handed back during the shop's today.
    pub delivered_today: u64,
}

/// `GET /reports/home/technicians` response.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct HomeTechniciansResponse {
    pub server_time: DateTime<Utc>,
    /// Active employees who do job work (not sales or general staff), busiest first.
    pub technicians: Vec<HomeTechnician>,
    /// Jobs in the shop nobody is assigned to, ready for pickup included.
    pub unassigned_open: u64,
}
