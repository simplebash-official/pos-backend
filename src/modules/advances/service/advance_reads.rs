//! Reading advances: the filtered list, one advance with its history, and what the shop holds.
//!
//! Where an advance stands is never stored, so every read works its amounts out from the
//! payments that used it and its settlements, for the whole set at once.

use std::collections::HashMap;

use chrono::{DateTime, Utc};

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::{calculate_pagination, parse_day, shop_midnight};
use crate::domain::advances::{
    Advance, AdvanceAgeingBucket, AdvanceApplication, AdvanceBalance, AdvanceDetail,
    AdvanceListQuery, AdvanceListResponse, AdvanceStatus, HeldAdvanceCustomer, HeldAdvanceSummary,
    SettlementKind, balance_of,
};
use crate::modules::advances::model::AdvanceDocument;
use crate::modules::advances::repository;
use crate::modules::billing;

const DEFAULT_PAGE_LIMIT: u64 = 50;
const MAX_PAGE_LIMIT: u64 = 200;

/// The held-money ageing buckets in days: 0-7, 8-30, 31-90, and 91 or more.
const AGEING_BOUNDS: [(i64, Option<i64>); 4] =
    [(0, Some(7)), (8, Some(30)), (31, Some(90)), (91, None)];

/// The amounts of every given advance, in the same order.
async fn balances_of(db: &Db, documents: &[AdvanceDocument]) -> AppResult<Vec<AdvanceBalance>> {
    let keys: Vec<String> = documents.iter().map(|d| d.key.clone()).collect();
    let applied = billing::service::payments::applied_by_advance(db, &keys).await?;
    let mut settled: HashMap<&str, Vec<(SettlementKind, i64)>> = HashMap::new();
    let settlements = repository::list_settlements_for_advances(db, &keys).await?;
    for settlement in &settlements {
        settled
            .entry(settlement.advance_key.as_str())
            .or_default()
            .push((settlement.kind, settlement.amount_cents));
    }
    Ok(documents
        .iter()
        .map(|d| {
            balance_of(
                d.amount_cents,
                applied.get(&d.key).copied().unwrap_or(0),
                settled.get(d.key.as_str()).map_or(&[][..], Vec::as_slice),
            )
        })
        .collect())
}

/// Pairs each advance with its amounts and turns it into the API shape.
async fn into_advances(db: &Db, documents: Vec<AdvanceDocument>) -> AppResult<Vec<Advance>> {
    let balances = balances_of(db, &documents).await?;
    documents
        .into_iter()
        .zip(balances)
        .map(|(document, balance)| document.into_advance(balance).map_err(AppError::internal))
        .collect()
}

/// Advances, newest first, filtered and paged.
// shortcut: reads every advance of the customer, job or shop and filters and pages in memory,
// because the status is worked out from payments and settlements. Move the filters into the
// queries if a shop ever holds tens of thousands of advances.
pub(crate) async fn list_advances(
    db: &Db,
    query: AdvanceListQuery,
) -> AppResult<AdvanceListResponse> {
    let from = query
        .from
        .as_deref()
        .map(|d| parse_day("start date", d))
        .transpose()?
        .map(shop_midnight);
    let to = query
        .to
        .as_deref()
        .map(|d| parse_day("end date", d))
        .transpose()?
        .map(|day| shop_midnight(day.succ_opt().expect("a day has a next day")));

    let mut documents = match (&query.customer_key, &query.job_key) {
        (Some(customer), _) => repository::list_advances_for_customer(db, customer).await?,
        (None, Some(job)) => repository::list_advances_for_job(db, job).await?,
        (None, None) => repository::list_advances(db).await?,
    };
    if let (Some(_), Some(job)) = (&query.customer_key, &query.job_key) {
        documents.retain(|d| d.job_key.as_deref() == Some(job.as_str()));
    }
    documents.retain(|d| {
        let at: DateTime<Utc> = d.received_at.to_chrono();
        from.is_none_or(|start| at >= start) && to.is_none_or(|end| at < end)
    });
    if let Some(needle) = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase)
    {
        documents.retain(|d| {
            [
                Some(d.advance_number.as_str()),
                Some(d.customer_name_snapshot.as_str()),
                d.job_ticket_number.as_deref(),
                d.reference.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|text| text.to_lowercase().contains(&needle))
        });
    }

    let mut advances = into_advances(db, documents).await?;
    if let Some(status) = query.status {
        advances.retain(|a| a.status == status);
    }
    advances.sort_by(|a, b| {
        b.received_at
            .cmp(&a.received_at)
            .then_with(|| b.key.cmp(&a.key))
    });

    let (page, limit, skip) =
        calculate_pagination(query.page, query.limit, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT);
    let total = advances.len() as u64;
    Ok(AdvanceListResponse {
        advances: advances
            .into_iter()
            .skip(skip as usize)
            .take(limit as usize)
            .collect(),
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}

/// One advance with its settlements and the bills it was applied to; 404 when there is none.
pub(crate) async fn get_advance(db: &Db, key: &str) -> AppResult<AdvanceDetail> {
    let document = repository::find_advance_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Advance was not found", codes::ADVANCE_NOT_FOUND)
        })?;
    let advance = into_advances(db, vec![document])
        .await?
        .pop()
        .expect("one advance in, one advance out");
    let settlements = repository::list_settlements_for_advances(db, &[key.to_owned()])
        .await?
        .into_iter()
        .map(|s| s.into_settlement())
        .collect();
    let applications = billing::service::payments::payments_applying_advance(db, key)
        .await?
        .into_iter()
        .map(|p| {
            Ok(AdvanceApplication {
                invoice_key: p.invoice_key.ok_or_else(|| {
                    AppError::internal(format!("Advance payment {} names no bill", p.key))
                })?,
                amount_cents: p.amount_cents,
                recorded_at: p.recorded_at,
            })
        })
        .collect::<AppResult<_>>()?;
    Ok(AdvanceDetail {
        advance,
        settlements,
        applications,
    })
}

/// Every advance of one customer with its amounts, oldest first.
pub(crate) async fn advances_of_customer(db: &Db, customer_key: &str) -> AppResult<Vec<Advance>> {
    let documents = repository::list_advances_for_customer(db, customer_key).await?;
    let mut advances = into_advances(db, documents).await?;
    advances.sort_by(|a, b| {
        a.received_at
            .cmp(&b.received_at)
            .then_with(|| a.key.cmp(&b.key))
    });
    Ok(advances)
}

/// What is held for one customer right now, in cents; zero when nothing is.
pub(crate) async fn held_cents_of_customer(db: &Db, customer_key: &str) -> AppResult<i64> {
    let documents = repository::list_advances_for_customer(db, customer_key).await?;
    held_cents(db, &documents).await
}

/// What is held for one job right now, in cents; zero when nothing is.
pub(crate) async fn held_cents_of_job(db: &Db, job_key: &str) -> AppResult<i64> {
    let documents = repository::list_advances_for_job(db, job_key).await?;
    held_cents(db, &documents).await
}

async fn held_cents(db: &Db, documents: &[AdvanceDocument]) -> AppResult<i64> {
    let balances = balances_of(db, documents).await?;
    Ok(balances
        .iter()
        .map(|b| b.remaining_cents)
        .filter(|cents| *cents > 0)
        .sum())
}

/// Everything the shop holds for customers, by customer and by age, plus the advances applied
/// for more than they held.
pub(crate) async fn held_summary(db: &Db) -> AppResult<HeldAdvanceSummary> {
    let documents = repository::list_advances(db).await?;
    let balances = balances_of(db, &documents).await?;
    let today = Utc::now();

    let mut customers: HashMap<String, HeldAdvanceCustomer> = HashMap::new();
    let mut ageing: Vec<AdvanceAgeingBucket> = AGEING_BOUNDS
        .iter()
        .map(|(from_days, to_days)| AdvanceAgeingBucket {
            from_days: *from_days,
            to_days: *to_days,
            held_cents: 0,
            advance_count: 0,
        })
        .collect();
    let mut total_held_cents = 0;
    let mut advance_count = 0;
    let mut over_applied_documents = Vec::new();

    for (document, balance) in documents.into_iter().zip(&balances) {
        if balance.status == AdvanceStatus::OverApplied {
            over_applied_documents.push(document);
            continue;
        }
        if balance.remaining_cents <= 0 {
            continue;
        }
        let received_at = document.received_at.to_chrono();
        let age_days = (today - received_at).num_days();
        let bucket = ageing
            .iter_mut()
            .find(|b| age_days >= b.from_days && b.to_days.is_none_or(|to| age_days <= to))
            .expect("the last bucket has no upper bound");
        bucket.held_cents += balance.remaining_cents;
        bucket.advance_count += 1;
        total_held_cents += balance.remaining_cents;
        advance_count += 1;
        let entry = customers
            .entry(document.customer_key.clone())
            .or_insert_with(|| HeldAdvanceCustomer {
                customer_key: document.customer_key.clone(),
                customer_name: document.customer_name_snapshot.clone(),
                held_cents: 0,
                advance_count: 0,
                oldest_received_at: received_at,
            });
        entry.held_cents += balance.remaining_cents;
        entry.advance_count += 1;
        entry.oldest_received_at = entry.oldest_received_at.min(received_at);
    }

    let mut customers: Vec<HeldAdvanceCustomer> = customers.into_values().collect();
    customers.sort_by(|a, b| {
        b.held_cents
            .cmp(&a.held_cents)
            .then_with(|| a.customer_key.cmp(&b.customer_key))
    });
    Ok(HeldAdvanceSummary {
        total_held_cents,
        advance_count,
        customers,
        ageing,
        over_applied: into_advances(db, over_applied_documents).await?,
    })
}
