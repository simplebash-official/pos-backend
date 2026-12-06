//! `GET /reports/home/urgent`: what needs the owner's attention today, with stable ids.

use super::job_board::{self, shop_today};
use super::warranty::claims_with;
use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::reports::{
    HomeUrgentItem, HomeUrgentKind, HomeUrgentResponse, HomeUrgentTotals, ReminderEntry,
    ReminderKind, RemindersQuery,
};
use crate::domain::warranties::ClaimListStatus;
use crate::modules::inventory;
use crate::modules::reports::service::reminders::get_reminders;
use chrono::{NaiveDate, Utc};

/// Rows listed of each kind; the totals still count them all.
const ROWS_PER_KIND: usize = 20;

/// Most reminders read in one page by the service.
const REMINDERS_PAGE: u64 = 100;

pub(crate) async fn get_home_urgent(db: &Db) -> AppResult<HomeUrgentResponse> {
    let today = shop_today();
    let (open, low_stock, credit, away) = tokio::try_join!(
        job_board::load_open(db),
        inventory::service::stock::low_stock(db),
        overdue_credit(db),
        claims_with(db, ClaimListStatus::AtSupplier),
    )?;

    let mut jobs: Vec<HomeUrgentItem> = open
        .iter()
        .filter_map(|job| {
            let days = job.days_late(today)?;
            Some(HomeUrgentItem {
                id: format!("job:{}", job.key),
                kind: HomeUrgentKind::JobOverdue,
                title: format!("{} · {}", job.ticket_number, job.title),
                target_key: job.key.clone(),
                job_kind: Some(job.kind),
                stock_quantity: None,
                alert_level: None,
                amount_cents: None,
                days_overdue: Some(days),
                party_name: Some(job.customer_name.clone()),
            })
        })
        .collect();
    jobs.sort_by(|a, b| {
        b.days_overdue
            .cmp(&a.days_overdue)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut balances: Vec<HomeUrgentItem> = credit.iter().map(balance_item).collect();
    balances.sort_by(|a, b| {
        b.days_overdue
            .cmp(&a.days_overdue)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut returns: Vec<HomeUrgentItem> = Vec::new();
    for claim in away
        .items
        .into_iter()
        .filter(|claim| claim.supplier_overdue)
    {
        let trip = claim.supplier.ok_or_else(|| {
            AppError::internal(format!(
                "{} is at a supplier but has no supplier trip",
                claim.claim_number
            ))
        })?;
        let expected = trip.expected_back_on.ok_or_else(|| {
            AppError::internal(format!(
                "{} is overdue at a supplier without an expected day",
                claim.claim_number
            ))
        })?;
        returns.push(HomeUrgentItem {
            id: format!("rma:{}", claim.key),
            kind: HomeUrgentKind::SupplierReturnOverdue,
            title: format!("{} · {}", claim.claim_number, claim.item_name),
            target_key: claim.key,
            job_kind: None,
            stock_quantity: None,
            alert_level: None,
            amount_cents: None,
            days_overdue: Some(days_since(&expected, today)?),
            party_name: Some(trip.supplier_name),
        });
    }
    returns.sort_by(|a, b| {
        b.days_overdue
            .cmp(&a.days_overdue)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut stock: Vec<HomeUrgentItem> = low_stock
        .items
        .iter()
        .map(|item| HomeUrgentItem {
            id: format!("low:{}", item.key),
            kind: HomeUrgentKind::LowStock,
            title: item.name.clone(),
            target_key: item.key.clone(),
            job_kind: None,
            stock_quantity: Some(item.stock_quantity),
            alert_level: Some(item.min_stock_threshold),
            amount_cents: None,
            days_overdue: None,
            party_name: None,
        })
        .collect();
    stock.sort_by(|a, b| {
        let deficit = |item: &HomeUrgentItem| {
            item.alert_level
                .zip(item.stock_quantity)
                .map(|(l, q)| l - q)
        };
        deficit(b).cmp(&deficit(a)).then_with(|| a.id.cmp(&b.id))
    });

    let totals = HomeUrgentTotals {
        low_stock: stock.len() as u64,
        jobs_overdue: jobs.len() as u64,
        balances_overdue: credit.len() as u64,
        supplier_returns_overdue: returns.len() as u64,
    };
    let mut items = Vec::new();
    for mut group in [jobs, balances, returns, stock] {
        group.truncate(ROWS_PER_KIND);
        items.extend(group);
    }
    Ok(HomeUrgentResponse {
        server_time: Utc::now(),
        items,
        totals,
        rows_per_kind: ROWS_PER_KIND as u64,
    })
}

/// Overdue credit sales, most overdue first, as the reminders feed works them out.
async fn overdue_credit(db: &Db) -> AppResult<Vec<ReminderEntry>> {
    let mut entries = Vec::new();
    for page in 1.. {
        let reminders = get_reminders(
            db,
            RemindersQuery {
                due_within_days: Some(1),
                limit: Some(REMINDERS_PAGE),
                page: Some(page),
            },
        )
        .await?;
        let wanted = reminders.credit_overdue_count;
        entries.extend(
            reminders
                .reminders
                .into_iter()
                .filter(|e| e.kind == ReminderKind::CreditOverdue),
        );
        if entries.len() as u64 >= wanted || page >= reminders.total_pages {
            break;
        }
    }
    Ok(entries)
}

fn balance_item(entry: &ReminderEntry) -> HomeUrgentItem {
    HomeUrgentItem {
        id: format!("bal:{}", entry.key),
        kind: HomeUrgentKind::BalanceOverdue,
        title: entry.reference_number.clone(),
        target_key: entry.key.clone(),
        job_kind: None,
        stock_quantity: None,
        alert_level: None,
        amount_cents: Some(entry.amount_cents),
        days_overdue: Some(entry.days_from_due),
        party_name: entry.customer_name.clone(),
    }
}

/// Whole days from `day` (`YYYY-MM-DD`) to `today`.
fn days_since(day: &str, today: NaiveDate) -> AppResult<i64> {
    let parsed = NaiveDate::parse_from_str(day, "%Y-%m-%d")
        .map_err(|_| AppError::internal(format!("a claim is stored with the day `{day}`")))?;
    Ok((today - parsed).num_days())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::reports::HomeJobKind;

    #[test]
    fn days_since_counts_whole_days_and_refuses_garbage() {
        let today: NaiveDate = "2026-05-10".parse().unwrap();
        assert_eq!(days_since("2026-05-07", today).unwrap(), 3);
        assert!(days_since("later", today).is_err());
    }

    #[test]
    fn job_kind_is_part_of_the_row_contract() {
        assert_eq!(
            serde_json::to_string(&HomeJobKind::PrintJob).unwrap(),
            "\"print_job\""
        );
    }
}
