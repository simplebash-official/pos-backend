use super::service_pulse::ACTIVITY_PER_KIND;
use super::service_pulse::PulseInput;
use super::service_pulse::percent;

use crate::core::utils::shop_day;
use crate::domain::billing::{Invoice, InvoiceStatus};
use crate::domain::employees::{EmployeeRole, EmployeeStatus};
use crate::domain::inventory::Product;
use crate::domain::jobs::is_job_in_progress;
use crate::domain::print_jobs::PrintJob;
use crate::domain::quotations::Quotation;
use crate::domain::repairs::Repair;
use crate::domain::reports::{
    DashboardPulse, PulseActivity, PulseFastMover, PulseLowStock, PulseQuotation,
    PulseQuotationItem, PulseReadyPrintJob, PulseReadyRepair, PulseStage, PulseTechnician,
};
use crate::modules::reports::service::best_sellers::best_sellers;

use chrono::{DateTime, Utc};
use std::collections::HashMap;

/// Active jobs that mean a technician is full.
const FULL_LOAD_JOBS: i64 = 5;

/// Days a finished job can wait before it is flagged as critical.
const CRITICAL_WAIT_DAYS: i64 = 3;

const FAST_MOVERS_SHOWN: usize = 5;

const ACTIVITY_SHOWN: usize = 25;

fn stages(counts: &[(&str, i64)]) -> Vec<PulseStage> {
    let total: i64 = counts.iter().map(|(_, c)| c).sum();
    counts
        .iter()
        .map(|(stage, count)| PulseStage {
            stage: (*stage).to_string(),
            count: *count,
            percent: percent(*count, total),
        })
        .collect()
}

/// Active quotations with out-of-stock items or replenished items ready to fill.
pub(crate) fn pending_stock_quotations(
    active_quotations: &[Quotation],
    products: &HashMap<&str, &Product>,
) -> Vec<PulseQuotation> {
    active_quotations
        .iter()
        .filter_map(|q| {
            let mut items = Vec::new();
            let mut has_out_of_stock = q.has_out_of_stock_items;
            for item in &q.items {
                let product = item.product_key.as_deref().and_then(|k| products.get(k));
                let stock_qty = product.map_or(0, |p| p.stock_quantity);
                let sufficient =
                    product.is_some_and(|p| p.is_service) || stock_qty >= item.quantity;
                if !sufficient {
                    has_out_of_stock = true;
                }
                items.push(PulseQuotationItem {
                    product_key: item.product_key.clone(),
                    name: item.name.clone(),
                    sku: product.and_then(|p| {
                        if p.sku.is_empty() {
                            None
                        } else {
                            Some(p.sku.clone())
                        }
                    }),
                    quoted_quantity: item.quantity,
                    current_stock_quantity: stock_qty,
                    unit_price_cents: item.unit_price_cents,
                    has_sufficient_stock: sufficient,
                });
            }
            if !has_out_of_stock {
                return None;
            }
            let is_ready_to_fill = items.iter().all(|i| i.has_sufficient_stock);
            Some(PulseQuotation {
                key: q.key.clone(),
                quotation_number: q.quotation_number.clone(),
                customer_name: q.customer_name.clone(),
                customer_phone: q.customer_phone.clone(),
                total_cents: q.total_cents,
                created_at: q.created_at,
                valid_until: q.valid_until.clone(),
                items,
                is_ready_to_fill,
            })
        })
        .collect()
}

/// Whole days a finished job has waited, and how urgent that makes it.
fn waiting(created_at: DateTime<Utc>, now: DateTime<Utc>) -> (i64, String) {
    let days = (now - created_at).num_days();
    let severity = if days >= CRITICAL_WAIT_DAYS {
        "critical"
    } else {
        "warning"
    };
    (days, severity.to_string())
}

/// A repair in the `ready` stage, waiting for customer pickup.
fn ready_repair(repair: &Repair, now: DateTime<Utc>) -> PulseReadyRepair {
    let (days_waiting, severity) = waiting(repair.created_at, now);
    PulseReadyRepair {
        id: repair.id.clone(),
        ticket_number: repair.ticket_number.clone(),
        device_model: repair.device_model.clone(),
        customer_name: repair.customer_name.clone(),
        customer_phone: repair.customer_phone.clone(),
        created_at: repair.created_at,
        days_waiting,
        severity,
        amount_cents: repair.price_cents,
    }
}

/// A print job in the `ready` stage, waiting for customer pickup.
fn ready_print_job(print_job: &PrintJob, now: DateTime<Utc>) -> PulseReadyPrintJob {
    let (days_waiting, severity) = waiting(print_job.created_at, now);
    PulseReadyPrintJob {
        id: print_job.id.clone(),
        ticket_number: print_job.ticket_number.clone(),
        job_type: print_job.job_type.clone(),
        quantity: i64::from(print_job.quantity),
        customer_name: print_job.customer_name.clone(),
        customer_phone: print_job.customer_phone.clone(),
        created_at: print_job.created_at,
        days_waiting,
        severity,
        amount_cents: print_job.price_cents,
    }
}

pub fn compute(input: &PulseInput) -> DashboardPulse {
    let today = |at: DateTime<Utc>| shop_day(at) == shop_day(input.now);
    let count = |status: &str, jobs: &mut dyn Iterator<Item = &str>| {
        jobs.filter(|s| *s == status).count() as i64
    };
    let repair_count =
        |status: &str| count(status, &mut input.repairs.iter().map(|r| r.status.as_str()));
    let print_count = |status: &str| {
        count(
            status,
            &mut input.print_jobs.iter().map(|p| p.status.as_str()),
        )
    };

    let ready_repairs: Vec<PulseReadyRepair> = input
        .repairs
        .iter()
        .filter(|r| r.status == "ready")
        .map(|r| ready_repair(r, input.now))
        .collect();
    let ready_print_jobs: Vec<PulseReadyPrintJob> = input
        .print_jobs
        .iter()
        .filter(|p| p.status == "ready")
        .map(|p| ready_print_job(p, input.now))
        .collect();
    let waiting_repairs_cents: i64 = ready_repairs.iter().map(|r| r.amount_cents).sum();
    let waiting_print_jobs_cents: i64 = ready_print_jobs.iter().map(|p| p.amount_cents).sum();

    let print_delivered_today = input
        .print_jobs
        .iter()
        .filter(|p| p.delivered_at.is_some_and(today))
        .count() as i64;

    let technicians = input
        .employees
        .iter()
        .filter(|e| {
            e.status == EmployeeStatus::Active
                && matches!(
                    e.role,
                    EmployeeRole::Owner | EmployeeRole::Technician | EmployeeRole::Printer
                )
        })
        .map(|tech| {
            let is_theirs = |assigned: &Option<String>| assigned.as_ref() == Some(&tech.id);
            let repairs = input
                .repairs
                .iter()
                .filter(|r| is_theirs(&r.assigned_employee_id));
            let print_jobs = input
                .print_jobs
                .iter()
                .filter(|p| is_theirs(&p.assigned_employee_id));
            let active: Vec<&Repair> = repairs
                .clone()
                .filter(|r| is_job_in_progress(&r.status))
                .collect();
            let active_prints = print_jobs
                .clone()
                .filter(|p| is_job_in_progress(&p.status))
                .count();
            let completed_today = repairs
                .map(|r| r.delivered_at)
                .chain(print_jobs.map(|p| p.delivered_at))
                .flatten()
                .filter(|at| today(*at))
                .count() as i64;
            let active_jobs = (active.len() + active_prints) as i64;
            PulseTechnician {
                employee_key: tech.key.clone(),
                name: tech.name.clone(),
                role: tech.role.as_str().to_string(),
                active_jobs_count: active_jobs,
                completed_today_count: completed_today,
                capacity_percent: (active_jobs * 100 / FULL_LOAD_JOBS).min(100),
                status: if active_jobs >= FULL_LOAD_JOBS {
                    "overloaded"
                } else if active_jobs >= 2 {
                    "busy"
                } else {
                    "available"
                }
                .to_string(),
                current_device_model: active.first().map(|r| r.device_model.clone()),
                current_ticket_number: active.first().map(|r| r.ticket_number.clone()),
            }
        })
        .collect();

    let products: HashMap<&str, &Product> =
        input.products.iter().map(|p| (p.key.as_str(), p)).collect();
    // Bills come newest first.
    let sold_today = input
        .today_invoices
        .iter()
        .rev()
        .filter(|invoice| invoice.status != InvoiceStatus::Voided)
        .flat_map(|invoice| &invoice.items)
        .filter(|item| item.source_type == "retail");
    let fast_movers = best_sellers(sold_today)
        .into_iter()
        .take(FAST_MOVERS_SHOWN)
        .map(|sold| {
            let product = sold.product_key.as_deref().and_then(|k| products.get(k));
            PulseFastMover {
                name: product.map_or(sold.name, |p| p.name.clone()),
                sold_today_units: sold.units,
                selling_price_cents: sold.unit_price_cents,
                category: product.map(|p| p.category.clone()),
                remaining_stock: product.filter(|p| !p.is_service).map(|p| p.stock_quantity),
                min_threshold: product.and_then(|p| p.min_stock_threshold),
                product_key: sold.product_key,
            }
        })
        .collect();

    let low_stock = input
        .products
        .iter()
        .filter_map(|p| {
            let line = p.min_stock_threshold?;
            (p.stock_quantity <= line).then(|| PulseLowStock {
                product_id: p.id.clone(),
                reference: if p.sku.is_empty() {
                    p.key.clone()
                } else {
                    p.sku.clone()
                },
                name: p.name.clone(),
                stock_quantity: p.stock_quantity,
                threshold: line,
                out_of_stock: p.stock_quantity <= 0,
                updated_at: p.updated_at,
                days_since_update: (input.now - p.updated_at).num_days().max(0),
            })
        })
        .collect();

    let mut sales: Vec<&Invoice> = input.recent_invoices.iter().collect();
    sales.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    let mut repairs_latest: Vec<&Repair> = input.repairs.iter().collect();
    repairs_latest.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    let mut prints_latest: Vec<&PrintJob> = input.print_jobs.iter().collect();
    prints_latest.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    let blank =
        |kind: &str, id: &str, reference: &str, amount_cents: i64, created_at| PulseActivity {
            kind: kind.to_string(),
            id: id.to_string(),
            reference: reference.to_string(),
            amount_cents,
            created_at,
            payment_method: None,
            cashier_name: None,
            status: None,
            device_model: None,
            customer_name: None,
            job_type: None,
            quantity: None,
        };
    let mut recent_activity: Vec<PulseActivity> = Vec::new();
    recent_activity.extend(sales.iter().take(ACTIVITY_PER_KIND).map(|i| PulseActivity {
        payment_method: Some(i.payment_method.clone()),
        cashier_name: Some(i.cashier_name_snapshot.clone()),
        ..blank(
            "sale",
            &i.id,
            &i.invoice_number,
            i.total_cents,
            i.created_at,
        )
    }));
    recent_activity.extend(
        repairs_latest
            .iter()
            .take(ACTIVITY_PER_KIND)
            .map(|r| PulseActivity {
                status: Some(r.status.clone()),
                device_model: Some(r.device_model.clone()),
                customer_name: Some(r.customer_name.clone()),
                ..blank(
                    "repair",
                    &r.id,
                    &r.ticket_number,
                    r.price_cents,
                    r.created_at,
                )
            }),
    );
    recent_activity.extend(
        prints_latest
            .iter()
            .take(ACTIVITY_PER_KIND)
            .map(|p| PulseActivity {
                job_type: Some(p.job_type.clone()),
                quantity: Some(i64::from(p.quantity)),
                customer_name: Some(p.customer_name.clone()),
                ..blank(
                    "print",
                    &p.id,
                    &p.ticket_number,
                    p.price_cents,
                    p.created_at,
                )
            }),
    );
    recent_activity.sort_by_key(|a| std::cmp::Reverse(a.created_at));
    recent_activity.truncate(ACTIVITY_SHOWN);

    let pending_stock_quotations = pending_stock_quotations(input.active_quotations, &products);

    DashboardPulse {
        active_repairs_count: input
            .repairs
            .iter()
            .filter(|r| is_job_in_progress(&r.status))
            .count() as i64,
        ready_repairs_count: ready_repairs.len() as i64,
        ready_print_jobs_count: ready_print_jobs.len() as i64,
        uncollected_ready_value_cents: waiting_repairs_cents + waiting_print_jobs_cents,
        active_print_jobs_count: input
            .print_jobs
            .iter()
            .filter(|p| is_job_in_progress(&p.status))
            .count() as i64,
        repair_pipeline: stages(&[
            ("received", repair_count("received")),
            ("diagnosing", repair_count("diagnosing")),
            ("in_repair", repair_count("in_repair")),
            ("ready", ready_repairs.len() as i64),
        ]),
        print_pipeline: stages(&[
            ("received", print_count("received")),
            ("in_repair", print_count("in_repair")),
            ("ready", ready_print_jobs.len() as i64),
            ("delivered", print_delivered_today),
        ]),
        technicians,
        fast_movers,
        low_stock,
        ready_repairs,
        ready_print_jobs,
        recent_activity,
        pending_stock_quotations,
    }
}
