//! `GET /reports/home/pipeline`: the jobs in the shop by stage, the most urgent ones, and turnaround.

use super::job_board::{self, Job, PRINT_STAGES, REPAIR_STAGES, open_job_row, stage_board};
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::shop_today;
use crate::domain::jobs::is_job_in_progress;
use crate::domain::reports::{HomeJobKind, HomePipelineResponse};
use chrono::{Duration, NaiveDate, Utc};

/// Rows in the urgent list.
const JOBS_LIMIT: usize = 50;

/// Days of hand-backs the turnaround average covers.
const TURNAROUND_DAYS: i64 = 30;

pub(crate) async fn get_home_pipeline(db: &Db) -> AppResult<HomePipelineResponse> {
    let now = Utc::now();
    let (open, delivered) = tokio::try_join!(
        job_board::load_open(db),
        job_board::load_delivered(db, now - Duration::days(TURNAROUND_DAYS)),
    )?;
    let today = shop_today();

    let mut urgent: Vec<&Job> = open.iter().collect();
    urgent.sort_by_key(|job| urgency(job, today));
    urgent.truncate(JOBS_LIMIT);

    Ok(HomePipelineResponse {
        server_time: now,
        repairs: stage_board(&open, HomeJobKind::Repair, &REPAIR_STAGES, today),
        print_jobs: stage_board(&open, HomeJobKind::PrintJob, &PRINT_STAGES, today),
        jobs: urgent
            .into_iter()
            .map(|job| open_job_row(job, today))
            .collect(),
        jobs_limit: JOBS_LIMIT as u64,
        average_turnaround_hours: average_turnaround_hours(&delivered),
    })
}

/// Sort key: jobs still being worked on before the ones ready for pickup, then most days late
/// first, then the soonest promised, jobs with no promise last, then the oldest.
fn urgency(
    job: &Job,
    today: NaiveDate,
) -> (bool, std::cmp::Reverse<i64>, bool, Option<NaiveDate>, i64) {
    (
        !is_job_in_progress(&job.status),
        std::cmp::Reverse(job.days_late(today).unwrap_or(0)),
        job.promised_on.is_none(),
        job.promised_on,
        job.created_at.timestamp(),
    )
}

/// Mean whole hours from creation to hand-back, `None` over no jobs.
fn average_turnaround_hours(delivered: &[Job]) -> Option<i64> {
    let hours: Vec<i64> = delivered
        .iter()
        .filter_map(|job| job.delivered_at.map(|at| (at - job.created_at).num_hours()))
        .collect();
    let count = i64::try_from(hours.len()).expect("a job count fits i64");
    (count > 0).then(|| hours.iter().sum::<i64>() / count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn delivered(hours: i64) -> Job {
        let created = Utc.with_ymd_and_hms(2026, 5, 1, 0, 0, 0).unwrap();
        Job {
            key: "k".to_owned(),
            kind: HomeJobKind::Repair,
            ticket_number: "T".to_owned(),
            title: "Phone".to_owned(),
            customer_name: "Ann".to_owned(),
            technician_id: None,
            technician_name: None,
            status: "delivered".to_owned(),
            price_cents: 0,
            promised_on: None,
            created_at: created,
            delivered_at: Some(created + Duration::hours(hours)),
        }
    }

    #[test]
    fn turnaround_is_the_mean_in_whole_hours_or_none() {
        assert_eq!(average_turnaround_hours(&[]), None);
        assert_eq!(
            average_turnaround_hours(&[delivered(10), delivered(31)]),
            Some(20)
        );
    }

    #[test]
    fn the_latest_job_sorts_first_then_unpromised_then_ready_jobs() {
        let today: NaiveDate = "2026-05-10".parse().unwrap();
        let job = |status: &str, promised: Option<&str>| {
            let mut job = delivered(1);
            job.status = status.to_owned();
            job.promised_on = promised.map(|day| day.parse().unwrap());
            job
        };
        let late = job("in_repair", Some("2026-05-01"));
        let soon = job("in_repair", Some("2026-05-12"));
        let none = job("in_repair", None);
        let ready = job("ready", Some("2026-04-01"));
        let mut rows = [&ready, &none, &soon, &late];
        rows.sort_by_key(|job| urgency(job, today));
        assert_eq!(rows[0].promised_on, late.promised_on);
        assert_eq!(rows[1].promised_on, soon.promised_on);
        assert_eq!(rows[2].promised_on, None);
        assert_eq!(rows[3].status, "ready");
    }
}
