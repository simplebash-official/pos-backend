//! Reads every kind of job through its own module and merges the answers into one list.
//!
//! Each kind returns its first `skip + limit` rows in the order asked for, so the page is the slice
//! of the merged order that starts at `skip`. Every order ends in `(updated_at, key)` descending;
//! keys carry a per-kind prefix, so two jobs never compare equal and the merged order is total.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{calculate_pagination, parse_day, shop_today};
use crate::domain::jobs::{
    DEFAULT_PAGE_LIMIT, DayRange, JobFilter, JobKind, JobListItem, JobListQuery, JobListResponse,
    JobSort, JobSortDirection, JobSortField, JobStage, JobStats, JobStatsQuery, MAX_PAGE_LIMIT,
    MAX_WINDOW,
};
use crate::domain::print_jobs::PrintJob;
use crate::domain::repairs::Repair;
use crate::modules::{print_jobs, repairs};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use std::cmp::Ordering;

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
    let sort = check_sort(&query)?;
    let today = shop_today();

    let (repair_rows, print_rows) = match query.kind {
        Some(JobKind::Repair) => (
            read_repairs(db, &filter, sort, today, window).await?,
            empty(),
        ),
        Some(JobKind::PrintJob) => (
            empty(),
            read_print_jobs(db, &filter, sort, today, window).await?,
        ),
        None => tokio::try_join!(
            read_repairs(db, &filter, sort, today, window),
            read_print_jobs(db, &filter, sort, today, window)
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
        |a, b| list_order(sort, a, b),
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
    let today = shop_today();
    let mut stats = JobStats {
        today_job_count: 0,
        today_revenue_cents: 0,
        open_job_count: 0,
        overdue_job_count: 0,
        ready_job_count: 0,
    };
    if query.kind != Some(JobKind::PrintJob) {
        let day = repairs::service::day_stats(db).await?;
        stats.today_job_count += day.today_job_count;
        stats.today_revenue_cents += day.today_revenue_cents;
        stats.open_job_count += day.open_job_count;
        stats.overdue_job_count += read_repairs(db, &stage_only(JobStage::Overdue), None, today, 1)
            .await?
            .1;
        stats.ready_job_count += read_repairs(db, &stage_only(JobStage::Ready), None, today, 1)
            .await?
            .1;
    }
    if query.kind != Some(JobKind::Repair) {
        let day = print_jobs::service::day_stats(db).await?;
        stats.today_job_count += day.today_job_count;
        stats.today_revenue_cents += day.today_revenue_cents;
        stats.open_job_count += day.open_job_count;
        stats.overdue_job_count +=
            read_print_jobs(db, &stage_only(JobStage::Overdue), None, today, 1)
                .await?
                .1;
        stats.ready_job_count += read_print_jobs(db, &stage_only(JobStage::Ready), None, today, 1)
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
        ..JobFilter::default()
    }
}

async fn read_repairs(
    db: &Db,
    filter: &JobFilter,
    sort: Option<JobSort>,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<Repair>, u64)> {
    repairs::service::list_for_jobs(db, filter, sort, today, take).await
}

async fn read_print_jobs(
    db: &Db,
    filter: &JobFilter,
    sort: Option<JobSort>,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<PrintJob>, u64)> {
    print_jobs::service::list_for_jobs(db, filter, sort, today, take).await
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
        created: day_range(
            "created date",
            query.created_from.as_deref(),
            query.created_to.as_deref(),
        )?,
        due: day_range(
            "due date",
            query.due_from.as_deref(),
            query.due_to.as_deref(),
        )?,
    })
}

/// The days a pair of date filters names; `label` says which pair in a refusal.
fn day_range(label: &str, from: Option<&str>, to: Option<&str>) -> AppResult<DayRange> {
    let day = |value: &str| {
        let day = parse_day(label, value)?;
        // Days are also compared as `YYYY-MM-DD` text, which only sorts right with four digits.
        if (1000..=9999).contains(&day.year()) {
            Ok(day)
        } else {
            Err(AppError::validation(format!(
                "Please pick a valid {label}."
            )))
        }
    };
    let range = DayRange {
        from: from.map(day).transpose()?,
        to: to.map(day).transpose()?,
    };
    if let (Some(from), Some(to)) = (range.from, range.to)
        && from > to
    {
        return Err(AppError::validation(format!(
            "The first {label} cannot be after the last one."
        )));
    }
    Ok(range)
}

fn check_sort(query: &JobListQuery) -> AppResult<Option<JobSort>> {
    match (query.sort_by, query.sort_direction) {
        (Some(field), Some(direction)) => Ok(Some(JobSort { field, direction })),
        (None, None) => Ok(None),
        _ => Err(AppError::validation(
            "sortBy and sortDirection must be sent together.",
        )),
    }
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

/// The values of one row that an order can look at.
struct OrderFields<'row> {
    ticket_number: &'row str,
    customer_name: &'row str,
    created_at: DateTime<Utc>,
    promised_ready_at: Option<&'row str>,
    updated_at: DateTime<Utc>,
    key: &'row str,
}

fn order_fields(item: &JobListItem) -> OrderFields<'_> {
    match item {
        JobListItem::Repair(job) => OrderFields {
            ticket_number: &job.ticket_number,
            customer_name: &job.customer_name,
            created_at: job.created_at,
            promised_ready_at: job.promised_ready_at.as_deref(),
            updated_at: job.updated_at,
            key: &job.key,
        },
        JobListItem::PrintJob(job) => OrderFields {
            ticket_number: &job.ticket_number,
            customer_name: &job.customer_name,
            created_at: job.created_at,
            promised_ready_at: job.promised_ready_at.as_deref(),
            updated_at: job.updated_at,
            key: &job.key,
        },
    }
}

/// Which of two rows comes first (`Less`): the same rules as `job_tickets`' stored-data order.
fn list_order(sort: Option<JobSort>, a: &JobListItem, b: &JobListItem) -> Ordering {
    let (a, b) = (order_fields(a), order_fields(b));
    sort.map_or(Ordering::Equal, |sort| chosen_order(sort, &a, &b))
        .then_with(|| b.updated_at.cmp(&a.updated_at))
        .then_with(|| b.key.cmp(a.key))
}

fn chosen_order(sort: JobSort, a: &OrderFields<'_>, b: &OrderFields<'_>) -> Ordering {
    let ascending = match sort.field {
        JobSortField::Ticket => a.ticket_number.cmp(b.ticket_number),
        JobSortField::Customer => {
            let name = |row: &OrderFields<'_>| row.customer_name.to_ascii_lowercase();
            name(a).cmp(&name(b))
        }
        JobSortField::Created => a.created_at.cmp(&b.created_at),
        JobSortField::Due => match (a.promised_ready_at, b.promised_ready_at) {
            (Some(a), Some(b)) => a.cmp(b),
            // A job without a due date is last whichever way the list runs.
            (a, b) => return a.is_none().cmp(&b.is_none()),
        },
    };
    match sort.direction {
        JobSortDirection::Asc => ascending,
        JobSortDirection::Desc => ascending.reverse(),
    }
}

/// Merges two lists that are each sorted by `order` and returns `limit` rows after the first
/// `skip` of the merged order.
fn merge_page<T>(
    first: Vec<T>,
    second: Vec<T>,
    skip: u64,
    limit: u64,
    order: impl Fn(&T, &T) -> Ordering,
) -> Vec<T> {
    let mut first = first.into_iter().peekable();
    let mut second = second.into_iter().peekable();
    let wanted = usize::try_from(skip + limit).expect("a page position fits in usize");
    let mut merged = Vec::new();
    while merged.len() < wanted {
        let take_first = match (first.peek(), second.peek()) {
            (Some(a), Some(b)) => order(a, b).is_lt(),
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
        merge_page(rows(first), rows(second), skip, limit, |a, b| b.cmp(a))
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
