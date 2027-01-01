use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{
    build_bson_regex, build_phone_regex, shop_midnight, shop_today, shop_today_range,
};
use crate::domain::jobs::{DayRange, IN_PROGRESS_JOB_STATUSES, JobFilter, JobSort, JobStage};
use crate::modules::job_tickets::repository::Shown;
use crate::modules::job_tickets::{JobTicket, repository};
use chrono::{Duration, NaiveDate};
use mongodb::bson::{Bson, DateTime as BsonDateTime, Document, doc};

/// Tells the person their save was made on an older copy of the job.
pub(super) const CHANGED_MEANWHILE: &str =
    "Someone else changed this job just now. Open it again and retry.";

/// The job with this id or key; a 404 when there is none.
pub(crate) async fn find<T: JobTicket>(db: &Db, id_or_key: &str) -> AppResult<T> {
    repository::find_by_id_or_key(db, id_or_key)
        .await?
        .ok_or_else(not_found::<T>)
}

/// The job a change is made to, refused when it is no longer at the version the change was made
/// on: a change sends whole lists, so saving over a newer copy would drop someone else's lines.
pub(crate) async fn find_for_edit<T: JobTicket>(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
) -> AppResult<T> {
    let job: T = find(db, id_or_key).await?;
    let saved = job.fields();
    if saved.version != expected_version {
        return Err(AppError::version_conflict(
            CHANGED_MEANWHILE,
            expected_version,
            saved.version,
            saved.updated_by_device.map(str::to_string),
            job.into_api(),
        ));
    }
    Ok(job)
}

/// The deleted job with this id or key; a 404 when there is none.
pub(super) async fn find_deleted<T: JobTicket>(db: &Db, id_or_key: &str) -> AppResult<T::Api> {
    let job: Option<T> = repository::find_deleted_by_id_or_key(db, id_or_key).await?;
    job.map(T::into_api).ok_or_else(not_found::<T>)
}

/// The job with this id or key, deleted or not; a 404 when there is none.
pub(crate) async fn find_or_deleted<T: JobTicket>(db: &Db, id_or_key: &str) -> AppResult<T::Api> {
    let live: Option<T> = repository::find_by_id_or_key(db, id_or_key).await?;
    match live {
        Some(job) => Ok(job.into_api()),
        None => find_deleted::<T>(db, id_or_key).await,
    }
}

fn not_found<T: JobTicket>() -> AppError {
    AppError::not_found_with_code(format!("{} not found", T::NAME), T::NOT_FOUND)
}

/// One kind's figures on the job cards.
#[derive(Debug)]
pub(crate) struct DayStats {
    pub today_job_count: u64,
    pub today_revenue_cents: i64,
    /// Every job, of any day, still being worked on.
    pub open_job_count: u64,
}

/// Counts the jobs of the shop's day (see `shop_today_range`) and the ones still open.
pub(crate) async fn day_stats<T: JobTicket>(db: &Db) -> AppResult<DayStats> {
    let (today_start, today_end) = shop_today_range();
    let counts = repository::count_jobs::<T>(db, today_start, today_end).await?;
    Ok(DayStats {
        today_job_count: counts.today_job_count,
        today_revenue_cents: counts.today_revenue_cents,
        open_job_count: counts.open_job_count,
    })
}

/// What a kind's own list can be narrowed by.
#[derive(Debug)]
pub(crate) struct ListFilters {
    pub search: Option<String>,
    pub customer_key: Option<String>,
    pub status: Option<String>,
    pub created_today: bool,
}

/// One page of a kind's own list, newest change first, and how many match in all.
pub(crate) async fn list<T: JobTicket>(
    db: &Db,
    filters: ListFilters,
    skip: u64,
    limit: u64,
) -> AppResult<(Vec<T::Api>, u64)> {
    let conditions = ListConditions {
        search: filters.search,
        customer_key: filters.customer_key,
        status: filters
            .status
            .filter(|status| !status.trim().is_empty())
            .map(|status| Bson::String(status.trim().to_string())),
        created: if filters.created_today {
            let today = Some(shop_today());
            DayRange {
                from: today,
                to: today,
            }
        } else {
            DayRange::default()
        },
        due: DayRange::default(),
        assigned_employee_id: None,
        promised_before: None,
    };
    read_page::<T>(db, Shown::Live, conditions, None, skip, limit).await
}

/// The combined Jobs list's read of one kind: the first `take` jobs matching `filter` in the order
/// `sort` asks for (newest change first when `None`) and how many match in all. `today` is the shop day the
/// "overdue" stage is judged against.
pub(crate) async fn list_for_jobs<T: JobTicket>(
    db: &Db,
    filter: &JobFilter,
    sort: Option<JobSort>,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<T::Api>, u64)> {
    let conditions = ListConditions {
        search: filter.search.clone(),
        customer_key: filter.customer_key.clone(),
        status: filter.stage.and_then(stage_status),
        created: filter.created,
        due: filter.due,
        assigned_employee_id: filter.assigned_employee_id.clone(),
        promised_before: (filter.stage == Some(JobStage::Overdue))
            .then(|| today.format("%Y-%m-%d").to_string()),
    };
    let shown = if filter.stage == Some(JobStage::Deleted) {
        Shown::Deleted
    } else {
        Shown::Live
    };
    read_page::<T>(db, shown, conditions, sort, 0, take).await
}

async fn read_page<T: JobTicket>(
    db: &Db,
    shown: Shown,
    conditions: ListConditions,
    sort: Option<JobSort>,
    skip: u64,
    limit: u64,
) -> AppResult<(Vec<T::Api>, u64)> {
    let filter = list_filter::<T>(conditions)?;
    let (jobs, total) = repository::list::<T>(db, shown, filter, sort, skip, limit).await?;
    Ok((jobs.into_iter().map(T::into_api).collect(), total))
}

/// The status condition a stage stands for: one status, or any of the ones still being worked on.
/// `None` for the deleted jobs, which keep whatever status they had.
fn stage_status(stage: JobStage) -> Option<Bson> {
    match stage {
        JobStage::Deleted => None,
        JobStage::Open | JobStage::Overdue => Some(Bson::Document(
            doc! { "$in": IN_PROGRESS_JOB_STATUSES.to_vec() },
        )),
        JobStage::Received
        | JobStage::Diagnosing
        | JobStage::InRepair
        | JobStage::Ready
        | JobStage::Delivered
        | JobStage::Cancelled => stage
            .exact_status()
            .map(|status| Bson::String(status.into())),
    }
}

/// Everything a kind's own list and the combined list can narrow the jobs by.
struct ListConditions {
    search: Option<String>,
    customer_key: Option<String>,
    status: Option<Bson>,
    /// Shop days the job was created on.
    created: DayRange,
    /// Promised days (compared as `YYYY-MM-DD` text, in both stores).
    due: DayRange,
    assigned_employee_id: Option<String>,
    /// Only jobs promised before this shop day (`YYYY-MM-DD`; compared as text, in both stores).
    promised_before: Option<String>,
}

/// The job number a search names: the whole text is a number (`14`) or this kind's ticket number
/// (`rep-14`). Digits inside other words ("iPhone 14") name no job.
fn typed_job_number(search: &str, prefix: &str) -> Option<u64> {
    let number = match search.split_once('-') {
        Some((typed, number)) if typed.eq_ignore_ascii_case(prefix) => number,
        Some(_) => return None,
        None => search,
    };
    if !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    // What is left to fail is a blank number or one too long to be a job's: neither names a job.
    number.parse().ok()
}

/// The one place a job list's stored-field filter is built, so every list agrees.
fn list_filter<T: JobTicket>(conditions: ListConditions) -> AppResult<Document> {
    let mut clauses: Vec<Document> = Vec::new();

    if let Some(search) = conditions.search.filter(|text| !text.trim().is_empty()) {
        let search = search.trim();
        let pattern = build_bson_regex(search);
        let mut matches = vec![
            doc! { "ticket_number": { "$regex": pattern.clone() } },
            doc! { "customer_name": { "$regex": pattern } },
            doc! { "customer_phone": { "$regex": build_phone_regex(search) } },
        ];
        matches.extend(T::also_searched(search));

        if let Some(number) = typed_job_number(search, T::NUMBER_PREFIX) {
            matches.push(doc! { "ticket_number": format!("{}-{number:06}", T::NUMBER_PREFIX) });
        }
        clauses.push(doc! { "$or": matches });
    }
    if let Some(customer_key) = conditions.customer_key {
        if customer_key.trim().is_empty() {
            return Err(AppError::validation("customerKey cannot be blank."));
        }
        clauses.push(doc! { "customer_key": customer_key.trim() });
    }
    if let Some(status) = conditions.status {
        clauses.push(doc! { "status": status });
    }
    if let Some(day) = conditions.created.from {
        let start = BsonDateTime::from_chrono(shop_midnight(day));
        clauses.push(doc! { "created_at": { "$gte": start } });
    }
    if let Some(day) = conditions.created.to {
        let end = BsonDateTime::from_chrono(shop_midnight(day) + Duration::days(1));
        clauses.push(doc! { "created_at": { "$lt": end } });
    }
    if let Some(day) = conditions.due.from {
        clauses.push(doc! { "promised_ready_at": { "$gte": day.to_string() } });
    }
    if let Some(day) = conditions.due.to {
        clauses.push(doc! { "promised_ready_at": { "$lte": day.to_string() } });
    }
    if let Some(employee_id) = conditions.assigned_employee_id {
        clauses.push(doc! { "assigned_employee_id": employee_id });
    }
    if let Some(day) = conditions.promised_before {
        clauses.push(doc! { "promised_ready_at": { "$lt": day } });
    }

    Ok(if clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": clauses }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_number_or_this_kinds_ticket_number_names_a_job() {
        for search in ["14", "000014", "REP-14", "rep-000014"] {
            assert_eq!(typed_job_number(search, "REP"), Some(14), "{search}");
        }
        for search in [
            "iPhone 14",
            "A6",
            "PRN-14",
            "REP-",
            "REP-14b",
            "+14",
            "077-1234567",
            "99999999999999999999999",
        ] {
            assert_eq!(typed_job_number(search, "REP"), None, "{search}");
        }
    }
}
