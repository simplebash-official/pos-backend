//! `GET /reports/home/activity`: the shop's day as one feed, newest first.

use super::job_board::{self, Job};
use super::today;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::shop_today_range;
use crate::domain::reports::{
    HomeActivityEvent, HomeActivityKind, HomeActivityResponse, HomeJobKind,
};
use chrono::Utc;

/// Events returned.
const EVENTS_LIMIT: usize = 30;

pub(crate) async fn get_home_activity(db: &Db) -> AppResult<HomeActivityResponse> {
    let (start, end) = shop_today_range();
    let (invoices, credit_notes, repairs, print_jobs, delivered) = tokio::try_join!(
        today::invoices(db),
        today::credit_notes(db),
        today::repairs_created(db),
        today::print_jobs_created(db),
        job_board::load_delivered(db, start),
    )?;

    let mut events: Vec<HomeActivityEvent> = Vec::new();
    for invoice in &invoices {
        events.push(HomeActivityEvent {
            id: format!("sale:{}", invoice.key),
            kind: HomeActivityKind::Sale,
            at: invoice.created_at,
            title: invoice.invoice_number.clone(),
            customer_name: invoice.customer_name_snapshot.clone(),
            amount_cents: Some(invoice.total_cents),
        });
    }
    for note in &credit_notes {
        events.push(HomeActivityEvent {
            id: format!("refund:{}", note.key),
            kind: HomeActivityKind::Refund,
            at: note.created_at,
            title: note.credit_note_number.clone(),
            customer_name: note.customer_name_snapshot.clone(),
            amount_cents: Some(-note.net_refund_cents),
        });
    }
    for repair in &repairs {
        events.push(HomeActivityEvent {
            id: format!("repair_received:{}", repair.key),
            kind: HomeActivityKind::RepairReceived,
            at: repair.created_at,
            title: format!("{} · {}", repair.ticket_number, repair.device_model),
            customer_name: Some(repair.customer_name.clone()),
            amount_cents: None,
        });
    }
    for print_job in &print_jobs {
        events.push(HomeActivityEvent {
            id: format!("print_received:{}", print_job.key),
            kind: HomeActivityKind::PrintReceived,
            at: print_job.created_at,
            title: format!(
                "{} · {}",
                print_job.ticket_number,
                crate::domain::print_jobs::print_job_title(&print_job.job_type)?
            ),
            customer_name: Some(print_job.customer_name.clone()),
            amount_cents: None,
        });
    }
    for job in delivered.iter().filter(|job| is_within(job, start, end)) {
        events.push(delivered_event(job)?);
    }

    events.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| a.id.cmp(&b.id)));
    events.truncate(EVENTS_LIMIT);
    Ok(HomeActivityResponse {
        server_time: Utc::now(),
        events,
        events_limit: EVENTS_LIMIT as u64,
        repairs_today: repairs.len() as u64,
        refunds_today: credit_notes.len() as u64,
    })
}

fn is_within(job: &Job, start: chrono::DateTime<Utc>, end: chrono::DateTime<Utc>) -> bool {
    job.delivered_at.is_some_and(|at| at >= start && at < end)
}

fn delivered_event(job: &Job) -> AppResult<HomeActivityEvent> {
    let at = job.delivered_at.ok_or_else(|| {
        crate::core::error::AppError::internal(format!(
            "{} is delivered but has no delivery time",
            job.ticket_number
        ))
    })?;
    let kind = match job.kind {
        HomeJobKind::Repair => HomeActivityKind::RepairDelivered,
        HomeJobKind::PrintJob => HomeActivityKind::PrintDelivered,
    };
    Ok(HomeActivityEvent {
        id: format!("{}:{}", delivered_prefix(job.kind), job.key),
        kind,
        at,
        title: format!("{} · {}", job.ticket_number, job.title),
        customer_name: Some(job.customer_name.clone()),
        amount_cents: None,
    })
}

fn delivered_prefix(kind: HomeJobKind) -> &'static str {
    match kind {
        HomeJobKind::Repair => "repair_delivered",
        HomeJobKind::PrintJob => "print_delivered",
    }
}
