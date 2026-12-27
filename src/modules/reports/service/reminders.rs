use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::calculate_pagination;
use crate::domain::reports::{RemindersQuery, RemindersResponse};
use crate::modules::billing;
use crate::modules::reports::repository;
use crate::modules::warranties;

const DEFAULT_DUE_WITHIN_DAYS: u32 = 7;
const DEFAULT_LIMIT: u64 = 20;

pub(crate) async fn get_reminders(db: &Db, query: RemindersQuery) -> AppResult<RemindersResponse> {
    let due_within_days = query
        .due_within_days
        .unwrap_or(DEFAULT_DUE_WITHIN_DAYS)
        .clamp(1, 30);
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, DEFAULT_LIMIT, 100);

    let late_claims = warranties::service::late_claim_reminders(db).await?;
    let credit_bills = billing::service::open_credit_bills(db).await?;
    let raw = repository::reminders::list_reminders(
        db,
        credit_bills,
        late_claims,
        due_within_days,
        page,
        limit,
        skip,
    )
    .await?;

    Ok(RemindersResponse {
        reminders: raw.entries,
        credit_overdue_count: raw.credit_overdue_count,
        credit_overdue_amount_cents: raw.credit_overdue_amount_cents,
        credit_due_soon_count: raw.credit_due_soon_count,
        credit_due_soon_amount_cents: raw.credit_due_soon_amount_cents,
        jobs_overdue_count: raw.jobs_overdue_count,
        jobs_due_soon_count: raw.jobs_due_soon_count,
        claims_late_count: raw.claims_late_count,
        due_within_days,
        total: raw.total,
        page: raw.page,
        limit: raw.limit,
        total_pages: raw.total_pages,
    })
}
