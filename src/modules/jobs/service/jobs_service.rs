//! Reads every kind of job through its own module and merges the answers into one list.
//!
//! Each kind returns its first `skip + limit` rows in `(updated_at, key)` descending order, so the
//! page is the slice of the merged order that starts at `skip`. Keys carry a per-kind prefix, so
//! two jobs never compare equal and the merged order is total.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{calculate_pagination, shop_day};
use crate::domain::jobs::{
    DEFAULT_PAGE_LIMIT, JobDatePreset, JobFilter, JobKind, JobListItem, JobListQuery,
    JobListResponse, JobStage, JobStats, JobStatsQuery, MAX_PAGE_LIMIT, MAX_WINDOW,
};
use crate::domain::print_jobs::PrintJob;
use crate::domain::repairs::Repair;
use crate::modules::{print_jobs, repairs};
use chrono::{DateTime, NaiveDate, Utc};

/// One page of the combined list.
pub(in crate::modules::jobs) async fn list_jobs(
    db: &Db,
    query: JobListQuery,
) -> AppResult<JobListResponse> {
    let (page, limit, skip) =
        calculate_pagination(query.page, query.limit, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT);
    let window = page * limit;
    if window > MAX_WINDOW {
        return Err(AppError::validation_with_code(
            format!(
                "The list only reaches the first {MAX_WINDOW} jobs. Search or choose a filter \
                 to find older ones."
            ),
            codes::JOBS_PAGE_TOO_DEEP,
        ));
    }
    let filter = check_filter(&query)?;
    let today = shop_day(Utc::now());

    let (repair_rows, print_rows) = match query.kind {
        Some(JobKind::Repair) => (read_repairs(db, &filter, today, window).await?, empty()),
        Some(JobKind::PrintJob) => (empty(), read_print_jobs(db, &filter, today, window).await?),
        None => tokio::try_join!(
            read_repairs(db, &filter, today, window),
            read_print_jobs(db, &filter, today, window)
        )?,
    };
    let total = repair_rows.1 + print_rows.1;
    let jobs = merge_page(
        repair_rows.0.into_iter().map(JobListItem::Repair).collect(),
        print_rows
            .0
            .into_iter()
            .map(JobListItem::PrintJob)
            .collect(),
        skip,
        limit,
        list_order,
    );

    Ok(JobListResponse {
        jobs,
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}

/// The cards and counts of the Jobs screen, for one kind or all of them.
pub(in crate::modules::jobs) async fn get_job_stats(
    db: &Db,
    query: JobStatsQuery,
) -> AppResult<JobStats> {
    let today = shop_day(Utc::now());
    let mut stats = JobStats {
        today_job_count: 0,
        today_revenue_cents: 0,
        open_job_count: 0,
        overdue_job_count: 0,
        ready_job_count: 0,
    };
    if query.kind != Some(JobKind::PrintJob) {
        let day = repairs::service::get_repair_stats(db).await?;
        stats.today_job_count += day.today_job_count;
        stats.today_revenue_cents += day.today_revenue_cents;
        stats.open_job_count += day.pending_job_count;
        stats.overdue_job_count += read_repairs(db, &stage_only(JobStage::Overdue), today, 1)
            .await?
            .1;
        stats.ready_job_count += read_repairs(db, &stage_only(JobStage::Ready), today, 1)
            .await?
            .1;
    }
    if query.kind != Some(JobKind::Repair) {
        let day = print_jobs::service::get_print_job_stats(db).await?;
        stats.today_job_count += day.today_job_count;
        stats.today_revenue_cents += day.today_revenue_cents;
        stats.open_job_count += day.pending_job_count;
        stats.overdue_job_count += read_print_jobs(db, &stage_only(JobStage::Overdue), today, 1)
            .await?
            .1;
        stats.ready_job_count += read_print_jobs(db, &stage_only(JobStage::Ready), today, 1)
            .await?
            .1;
    }
    Ok(stats)
}

fn empty<T>() -> (Vec<T>, u64) {
    (Vec::new(), 0)
}

fn stage_only(stage: JobStage) -> JobFilter {
    JobFilter {
        stage: Some(stage),
        search: None,
        assigned_employee_id: None,
        customer_key: None,
        created_today: false,
    }
}

async fn read_repairs(
    db: &Db,
    filter: &JobFilter,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<Repair>, u64)> {
    repairs::service::list_for_jobs(db, filter, today, take).await
}

async fn read_print_jobs(
    db: &Db,
    filter: &JobFilter,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<PrintJob>, u64)> {
    print_jobs::service::list_for_jobs(db, filter, today, take).await
}

/// Trims the text filters. A blank search means no search (the box was cleared); a blank key is
/// a mistake and is refused.
fn check_filter(query: &JobListQuery) -> AppResult<JobFilter> {
    let search = query
        .search
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string);
    Ok(JobFilter {
        stage: query.stage,
        search,
        assigned_employee_id: non_blank(
            "assignedEmployeeId",
            query.assigned_employee_id.as_deref(),
        )?,
        customer_key: non_blank("customerKey", query.customer_key.as_deref())?,
        created_today: query.date_preset == Some(JobDatePreset::Today),
    })
}

fn non_blank(name: &str, value: Option<&str>) -> AppResult<Option<String>> {
    value
        .map(|text| {
            let text = text.trim();
            if text.is_empty() {
                Err(AppError::validation(format!("{name} cannot be blank.")))
            } else {
                Ok(text.to_string())
            }
        })
        .transpose()
}

/// What the merge orders by: newest change first, then the larger key.
fn list_order(item: &JobListItem) -> (DateTime<Utc>, String) {
    match item {
        JobListItem::Repair(repair) => (repair.updated_at, repair.key.clone()),
        JobListItem::PrintJob(print_job) => (print_job.updated_at, print_job.key.clone()),
    }
}

/// Merges two lists that are each sorted newest first and returns `limit` rows after the first
/// `skip` of the merged order. `order` gives the sort key; larger comes first.
fn merge_page<T, K: Ord>(
    first: Vec<T>,
    second: Vec<T>,
    skip: u64,
    limit: u64,
    order: impl Fn(&T) -> K,
) -> Vec<T> {
    let mut first = first.into_iter().peekable();
    let mut second = second.into_iter().peekable();
    let wanted = usize::try_from(skip + limit).expect("a page position fits in usize");
    let mut merged = Vec::new();
    while merged.len() < wanted {
        let take_first = match (first.peek(), second.peek()) {
            (Some(a), Some(b)) => order(a) > order(b),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (None, None) => break,
        };
        let next = if take_first {
            first.next()
        } else {
            second.next()
        };
        merged.push(next.expect("the side that was peeked has a row"));
    }
    merged.drain(..merged.len().min(usize::try_from(skip).expect("fits")));
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(items: &[(i64, &str)]) -> Vec<(i64, String)> {
        items
            .iter()
            .map(|(time, key)| (*time, (*key).to_string()))
            .collect()
    }

    fn page(first: &[(i64, &str)], second: &[(i64, &str)], skip: u64, limit: u64) -> Vec<String> {
        merge_page(rows(first), rows(second), skip, limit, |row| row.clone())
            .into_iter()
            .map(|(_, key)| key)
            .collect()
    }

    #[test]
    fn interleaves_newest_first_and_breaks_ties_by_larger_key() {
        let repairs = [(9, "rep_b"), (5, "rep_a"), (5, "prn_z")];
        let prints = [(9, "prn_a"), (7, "prn_b")];
        assert_eq!(
            page(&repairs, &prints, 0, 10),
            ["rep_b", "prn_a", "prn_b", "rep_a", "prn_z"]
        );
    }

    #[test]
    fn a_page_skips_what_came_before_and_stops_at_its_limit() {
        let repairs = [(9, "rep_b"), (5, "rep_a")];
        let prints = [(8, "prn_a"), (7, "prn_b")];
        assert_eq!(page(&repairs, &prints, 1, 2), ["prn_a", "prn_b"]);
        assert_eq!(page(&repairs, &prints, 3, 5), ["rep_a"]);
        assert!(page(&repairs, &prints, 4, 5).is_empty());
    }

    #[test]
    fn one_empty_side_is_just_the_other() {
        assert_eq!(page(&[], &[(2, "a"), (1, "b")], 0, 5), ["a", "b"]);
        assert!(page(&[], &[], 0, 5).is_empty());
    }
}
