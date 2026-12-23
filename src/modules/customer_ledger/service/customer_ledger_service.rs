//! Loads the customer's records, hands them to `ledger`, and pages the answer.
// shortcut: every list reads all bills of the one customer and pages in memory, because a running
// balance needs them all. Store the balance per row if a customer ever has tens of thousands.

use super::ledger;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::calculate_pagination;
use crate::domain::customer_ledger::{
    LedgerActivity, LedgerBill, LedgerBillsQuery, LedgerItem, LedgerPage, LedgerPageQuery,
    LedgerPayment, LedgerSummary,
};
use crate::modules::customer_ledger::repository::{self, CustomerRecords};
use crate::modules::customers;
use utoipa::ToSchema;

const DEFAULT_PAGE_LIMIT: u64 = 20;
const MAX_PAGE_LIMIT: u64 = 200;

fn paged<T: ToSchema>(all: Vec<T>, page: Option<u64>, limit: Option<u64>) -> LedgerPage<T> {
    let (page, limit, skip) = calculate_pagination(page, limit, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT);
    LedgerPage {
        total: all.len() as u64,
        items: all
            .into_iter()
            .skip(skip as usize)
            .take(limit as usize)
            .collect(),
        page,
        limit,
    }
}

async fn records(db: &Db, id_or_key: &str) -> AppResult<CustomerRecords> {
    let customer = customers::service::get_customer(db, id_or_key).await?;
    repository::load_records(db, &customer.key).await
}

pub(in crate::modules::customer_ledger) async fn summary(
    db: &Db,
    id_or_key: &str,
) -> AppResult<LedgerSummary> {
    Ok(ledger::summary(&records(db, id_or_key).await?))
}

pub(in crate::modules::customer_ledger) async fn bills(
    db: &Db,
    id_or_key: &str,
    query: LedgerBillsQuery,
) -> AppResult<LedgerPage<LedgerBill>> {
    let bills = ledger::bills(&records(db, id_or_key).await?, query.view);
    Ok(paged(bills, query.page, query.limit))
}

pub(in crate::modules::customer_ledger) async fn activity(
    db: &Db,
    id_or_key: &str,
    query: LedgerPageQuery,
) -> AppResult<LedgerPage<LedgerActivity>> {
    let activity = ledger::activity(&records(db, id_or_key).await?);
    Ok(paged(activity, query.page, query.limit))
}

pub(in crate::modules::customer_ledger) async fn payments(
    db: &Db,
    id_or_key: &str,
    query: LedgerPageQuery,
) -> AppResult<LedgerPage<LedgerPayment>> {
    let payments = ledger::payments(records(db, id_or_key).await?);
    Ok(paged(payments, query.page, query.limit))
}

pub(in crate::modules::customer_ledger) async fn items(
    db: &Db,
    id_or_key: &str,
    query: LedgerPageQuery,
) -> AppResult<LedgerPage<LedgerItem>> {
    let customer = customers::service::get_customer(db, id_or_key).await?;
    let sold = repository::load_sold_lines(db, &customer.key).await?;
    Ok(paged(ledger::items(sold), query.page, query.limit))
}
