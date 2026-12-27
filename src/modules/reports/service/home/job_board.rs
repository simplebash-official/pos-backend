//! The repair and print jobs still in the shop, ready ones included (plus a bounded window of delivered ones) in one common shape,
//! for the Home pipeline, technician and urgent cards.
//!
//! Open jobs are read one status at a time through the repairs and print-jobs services, so the
//! read is bounded by what is open, never by the shop's whole job history. Delivered jobs are
//! read newest first and stop at the window's start.

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::jobs::is_job_in_progress;
use crate::domain::print_jobs::{PrintJob, PrintJobListQuery, print_job_title};
use crate::domain::repairs::{Repair, RepairListQuery};
use crate::domain::reports::{HomeJobKind, HomeOpenJob, HomeStageBoard, HomeStageCount};
use crate::modules::{print_jobs, repairs};
use chrono::{DateTime, NaiveDate, Utc};

/// Rows per read; the services cap a page at 200.
const PAGE: u64 = 200;

/// Stages a repair in the shop passes through, in order.
pub(super) const REPAIR_STAGES: [&str; 4] = ["received", "diagnosing", "in_repair", "ready"];

/// Stages a print job in the shop passes through, in order.
pub(super) const PRINT_STAGES: [&str; 3] = ["received", "in_repair", "ready"];

/// A repair or print job reduced to what the Home cards use.
#[derive(Debug, Clone)]
pub(super) struct Job {
    pub key: String,
    pub kind: HomeJobKind,
    pub ticket_number: String,
    pub title: String,
    pub customer_name: String,
    pub technician_id: Option<String>,
    pub technician_name: Option<String>,
    pub status: String,
    /// What the customer pays.
    pub price_cents: i64,
    /// The day the job was promised ready, in the shop's calendar.
    pub promised_on: Option<NaiveDate>,
    pub created_at: DateTime<Utc>,
    /// Present exactly while the job is delivered.
    pub delivered_at: Option<DateTime<Utc>>,
}

impl Job {
    /// The promised day while the shop is still working towards it; `None` once the job is ready.
    fn day_to_finish(&self) -> Option<NaiveDate> {
        self.promised_on
            .filter(|_| is_job_in_progress(&self.status))
    }

    /// Whole shop days past the promised day, `None` when the job is not late.
    pub(super) fn days_late(&self, today: NaiveDate) -> Option<i64> {
        let promised = self.day_to_finish()?;
        let late = (today - promised).num_days();
        (late > 0).then_some(late)
    }

    /// Whole shop days until the promised day when within `0..=within_days`; `None` otherwise.
    pub(super) fn days_until_due(&self, today: NaiveDate, within_days: i64) -> Option<i64> {
        let promised = self.day_to_finish()?;
        let days = (promised - today).num_days();
        (0..=within_days).contains(&days).then_some(days)
    }

    pub(super) fn is_overdue(&self, today: NaiveDate) -> bool {
        self.days_late(today).is_some()
    }
}

/// Every job still in the shop: the ones being worked on and the ones ready for pickup.
pub(super) async fn load_open(db: &Db) -> AppResult<Vec<Job>> {
    let mut open = Vec::new();
    for status in REPAIR_STAGES {
        for repair in repairs_with_status(db, status, None).await? {
            open.push(repair_job(repair)?);
        }
    }
    for status in PRINT_STAGES {
        for print_job in print_jobs_with_status(db, status, None).await? {
            open.push(print_job_job(print_job)?);
        }
    }
    Ok(open)
}

/// The jobs handed back since the cutoff.
pub(super) async fn load_delivered(db: &Db, delivered_since: DateTime<Utc>) -> AppResult<Vec<Job>> {
    let mut delivered = Vec::new();
    for repair in repairs_with_status(db, "delivered", Some(delivered_since)).await? {
        delivered.push(repair_job(repair)?);
    }
    for print_job in print_jobs_with_status(db, "delivered", Some(delivered_since)).await? {
        delivered.push(print_job_job(print_job)?);
    }
    for job in &delivered {
        if job.delivered_at.is_none() {
            return Err(AppError::internal(format!(
                "{} is delivered but has no delivery time",
                job.ticket_number
            )));
        }
    }
    delivered.retain(|job| job.delivered_at.is_some_and(|at| at >= delivered_since));
    Ok(delivered)
}

/// Pages one status. With `since`, stops once a page reaches jobs not touched since then (a job
/// delivered after `since` was updated after it, and the list is newest-updated first).
async fn repairs_with_status(
    db: &Db,
    status: &str,
    since: Option<DateTime<Utc>>,
) -> AppResult<Vec<Repair>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = repairs::service::list_repairs(
            db,
            RepairListQuery {
                status: Some(status.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let last_is_old = since
            .zip(list.repairs.last())
            .is_some_and(|(since, last)| last.updated_at < since);
        let full_page = list.repairs.len() == PAGE as usize;
        rows.extend(list.repairs);
        if !full_page || last_is_old {
            break;
        }
    }
    Ok(rows)
}

async fn print_jobs_with_status(
    db: &Db,
    status: &str,
    since: Option<DateTime<Utc>>,
) -> AppResult<Vec<PrintJob>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = print_jobs::service::list_print_jobs(
            db,
            PrintJobListQuery {
                status: Some(status.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let last_is_old = since
            .zip(list.print_jobs.last())
            .is_some_and(|(since, last)| last.updated_at < since);
        let full_page = list.print_jobs.len() == PAGE as usize;
        rows.extend(list.print_jobs);
        if !full_page || last_is_old {
            break;
        }
    }
    Ok(rows)
}

fn repair_job(repair: Repair) -> AppResult<Job> {
    Ok(Job {
        promised_on: promised_day(&repair.ticket_number, repair.promised_ready_at.as_deref())?,
        key: repair.key,
        kind: HomeJobKind::Repair,
        ticket_number: repair.ticket_number,
        title: repair.device_model,
        customer_name: repair.customer_name,
        technician_id: repair.assigned_employee_id,
        technician_name: repair.assigned_employee_name,
        status: repair.status.clone(),
        price_cents: repair.price_cents,
        created_at: repair.created_at,
        delivered_at: repair
            .delivered_at
            .or_else(|| (repair.status == "delivered").then_some(repair.updated_at)),
    })
}

fn print_job_job(print_job: PrintJob) -> AppResult<Job> {
    Ok(Job {
        promised_on: promised_day(
            &print_job.ticket_number,
            print_job.promised_ready_at.as_deref(),
        )?,
        title: print_job_title(&print_job.job_type)?.to_owned(),
        key: print_job.key,
        kind: HomeJobKind::PrintJob,
        ticket_number: print_job.ticket_number,
        customer_name: print_job.customer_name,
        technician_id: print_job.assigned_employee_id,
        technician_name: print_job.assigned_employee_name,
        status: print_job.status.clone(),
        price_cents: print_job.price_cents,
        created_at: print_job.created_at,
        delivered_at: print_job
            .delivered_at
            .or_else(|| (print_job.status == "delivered").then_some(print_job.updated_at)),
    })
}

fn promised_day(ticket: &str, stored: Option<&str>) -> AppResult<Option<NaiveDate>> {
    stored
        .map(|text| {
            NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| {
                AppError::internal(format!("{ticket} is stored with the promised day `{text}`"))
            })
        })
        .transpose()
}

/// Counts the jobs of `stages` (in that order) and totals them. Jobs in another stage are not
/// counted.
pub(super) fn stage_counts<'a>(
    jobs: impl Iterator<Item = &'a Job> + Clone,
    stages: &[&str],
    today: NaiveDate,
) -> (Vec<HomeStageCount>, u64, u64) {
    let counts: Vec<HomeStageCount> = stages
        .iter()
        .map(|stage| {
            let in_stage = jobs.clone().filter(|job| job.status == *stage);
            HomeStageCount {
                stage: (*stage).to_owned(),
                count: in_stage.clone().count() as u64,
                overdue: in_stage.filter(|job| job.is_overdue(today)).count() as u64,
            }
        })
        .collect();
    let open = counts.iter().map(|c| c.count).sum();
    let overdue = counts.iter().map(|c| c.overdue).sum();
    (counts, open, overdue)
}

/// The board of one kind of job.
pub(super) fn stage_board(
    open: &[Job],
    kind: HomeJobKind,
    stages: &[&str],
    today: NaiveDate,
) -> HomeStageBoard {
    let (stages, open, overdue) =
        stage_counts(open.iter().filter(|j| j.kind == kind), stages, today);
    HomeStageBoard {
        stages,
        open,
        overdue,
    }
}

/// A job as the pipeline lists it.
pub(super) fn open_job_row(job: &Job, today: NaiveDate) -> HomeOpenJob {
    HomeOpenJob {
        key: job.key.clone(),
        kind: job.kind,
        ticket_number: job.ticket_number.clone(),
        title: job.title.clone(),
        customer_name: job.customer_name.clone(),
        technician_name: job.technician_name.clone(),
        stage: job.status.clone(),
        promised_on: job.promised_on.map(|day| day.to_string()),
        days_late: job.days_late(today),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    pub(crate) fn job(kind: HomeJobKind, status: &str, promised: Option<&str>) -> Job {
        Job {
            key: format!("k_{status}"),
            kind,
            ticket_number: "T-1".to_owned(),
            title: "Phone".to_owned(),
            customer_name: "Ann".to_owned(),
            technician_id: None,
            technician_name: None,
            status: status.to_owned(),
            price_cents: 0,
            promised_on: promised.map(|d| d.parse().expect("a test date")),
            created_at: Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap(),
            delivered_at: None,
        }
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().expect("a test date")
    }

    #[test]
    fn a_job_is_late_only_after_its_promised_day() {
        let today = day("2026-05-10");
        assert_eq!(
            job(HomeJobKind::Repair, "received", Some("2026-05-10")).days_late(today),
            None
        );
        assert_eq!(
            job(HomeJobKind::Repair, "received", Some("2026-05-07")).days_late(today),
            Some(3)
        );
        assert_eq!(
            job(HomeJobKind::Repair, "received", None).days_late(today),
            None
        );
    }

    #[test]
    fn a_ready_job_is_neither_late_nor_due() {
        let today = day("2026-05-10");
        for kind in [HomeJobKind::Repair, HomeJobKind::PrintJob] {
            assert_eq!(
                job(kind, "ready", Some("2026-05-01")).days_late(today),
                None
            );
            let due = job(kind, "ready", Some("2026-05-10"));
            assert_eq!(due.days_until_due(today, 7), None);
        }
    }

    #[test]
    fn stages_are_counted_in_order_with_overdue_split_out() {
        let today = day("2026-05-10");
        let open = [
            job(HomeJobKind::Repair, "received", Some("2026-05-01")),
            job(HomeJobKind::Repair, "received", Some("2026-05-20")),
            job(HomeJobKind::Repair, "ready", Some("2026-05-01")),
            job(HomeJobKind::PrintJob, "ready", Some("2026-05-01")),
        ];
        let board = stage_board(&open, HomeJobKind::Repair, &REPAIR_STAGES, today);
        assert_eq!(board.open, 3);
        assert_eq!(board.overdue, 1);
        let names: Vec<_> = board.stages.iter().map(|s| s.stage.as_str()).collect();
        assert_eq!(names, REPAIR_STAGES);
        assert_eq!(board.stages[0].count, 2);
        assert_eq!(board.stages[0].overdue, 1);
        assert_eq!(board.stages[1].count, 0);
        assert_eq!((board.stages[3].count, board.stages[3].overdue), (1, 0));
    }

    #[test]
    fn a_garbled_promised_day_is_an_error_not_a_guess() {
        assert!(promised_day("T-1", Some("soon")).is_err());
        assert_eq!(promised_day("T-1", None).unwrap(), None);
    }
}
