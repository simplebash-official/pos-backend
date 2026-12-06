//! Reads of what was created during the shop's current day, shared by the activity and movers
//! cards. Each read is bounded by one day's records.

use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::billing::{
    CreditNote, CreditNoteListQuery, CreditNoteStatus, Invoice, InvoiceListQuery, InvoiceStatus,
};
use crate::domain::print_jobs::{PrintJob, PrintJobListQuery};
use crate::domain::repairs::{Repair, RepairListQuery};
use crate::modules::{billing, print_jobs, repairs};

/// Rows per read; the services cap a page at 200.
const PAGE: u64 = 200;

const TODAY: &str = "today";

/// Today's bills that have not been voided.
pub(super) async fn invoices(db: &Db) -> AppResult<Vec<Invoice>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = billing::service::list_invoices(
            db,
            InvoiceListQuery {
                date_preset: Some(TODAY.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let full_page = list.invoices.len() == PAGE as usize;
        rows.extend(list.invoices);
        if !full_page {
            break;
        }
    }
    rows.retain(|invoice| invoice.status != InvoiceStatus::Voided);
    Ok(rows)
}

/// Today's credit notes that have not been voided.
pub(super) async fn credit_notes(db: &Db) -> AppResult<Vec<CreditNote>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = billing::service::credit_notes::list_credit_notes(
            db,
            CreditNoteListQuery {
                date_preset: Some(TODAY.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let full_page = list.credit_notes.len() == PAGE as usize;
        rows.extend(list.credit_notes);
        if !full_page {
            break;
        }
    }
    rows.retain(|note| note.status != CreditNoteStatus::Voided);
    Ok(rows)
}

/// Repair jobs created today.
pub(super) async fn repairs_created(db: &Db) -> AppResult<Vec<Repair>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = repairs::service::list_repairs(
            db,
            RepairListQuery {
                date_preset: Some(TODAY.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let full_page = list.repairs.len() == PAGE as usize;
        rows.extend(list.repairs);
        if !full_page {
            break;
        }
    }
    Ok(rows)
}

/// Print jobs created today.
pub(super) async fn print_jobs_created(db: &Db) -> AppResult<Vec<PrintJob>> {
    let mut rows = Vec::new();
    for page in 1.. {
        let list = print_jobs::service::list_print_jobs(
            db,
            PrintJobListQuery {
                date_preset: Some(TODAY.to_owned()),
                page: Some(page),
                limit: Some(PAGE),
                ..Default::default()
            },
        )
        .await?;
        let full_page = list.print_jobs.len() == PAGE as usize;
        rows.extend(list.print_jobs);
        if !full_page {
            break;
        }
    }
    Ok(rows)
}
