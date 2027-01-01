use super::print_job_alerts;
use super::print_job_frames::{check_frames, ensure_framing_job};
use super::print_job_items::{plan_parts, price_items};
use crate::clients::db::Db;
use crate::clients::uow::{Unit, retry_conflicts};
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::calculate_pagination;
use crate::domain::advances::{AdvanceJob, AdvanceJobKind};
use crate::domain::billing::Handover;
use crate::domain::customers::Customer;
use crate::domain::job_deletion::DeleteJobRequest;
use crate::domain::job_one_line::JobOneLine;
use crate::domain::jobs::{JobFilter, JobSort};
use crate::domain::print_jobs::{
    CreatePrintJobRequest, CreatedPrintJob, PrintJob, PrintJobAssignment, PrintJobFrame,
    PrintJobItem, PrintJobKind, PrintJobListQuery, PrintJobListResponse, PrintJobType,
    UnknownPrintJobType, UpdatePrintJobRequest,
};
use crate::log_event;
use crate::modules::advances::service::{
    IntakeAdvance, PreparedAdvance, prepare_intake_advance, write_advance,
};
use crate::modules::employees::service::Assignment;
use crate::modules::job_tickets::JobTicket;
use crate::modules::job_tickets::service::{DayStats, HandBack, ListFilters, StatusMove, WorkLock};
use crate::modules::print_jobs::model::PrintJobDocument;
use crate::modules::print_jobs::repository;
use crate::modules::warranties::service::{PreparedWarranty, WarrantyActor};
use crate::modules::{customers, employees, job_tickets, sequences, warranties};
use chrono::{NaiveDate, Utc};
use mongodb::bson::{Bson, DateTime as BsonDateTime, doc};

/// The most characters a staff note can have.
const NOTE_MAX: usize = 1000;

/// Creates the print job.
pub(crate) async fn create_print_job(
    db: &Db,
    body: CreatePrintJobRequest,
    device_id: Option<String>,
    intake: Option<IntakeAdvance>,
) -> AppResult<CreatedPrintJob> {
    crate::core::logging::domain::tracked("print_jobs.created", async move {
        let status = body.status.unwrap_or_else(|| "received".to_string());
        job_tickets::service::validate_status(&status, VALID_STATUSES)?;
        validate_job_type(&body.job_type)?;
        job_tickets::service::validate_promised_ready_at(body.promised_ready_at.as_deref())?;
        let note = match &body.note {
            Some(typed) => clean_note(typed)?,
            None => None,
        };

        let customer =
            customers::service::get_customer_by_key(db, &body.customer.customer_key).await?;

        validate_required_fields(&body.job_type, body.quantity)?;
        let frames = match body.frames {
            Some(inputs) => check_frames(db, inputs, &[]).await?,
            None => Vec::new(),
        };
        ensure_framing_job(&body.job_type, &frames)?;
        let kind = PrintJobKind::Standard;
        let one_line = body.one_line.map(JobOneLine::validated).transpose()?;
        let priced = price_items(db, body.items, &[], &kind).await?;
        validate_price_required_for_status(&status, &kind, &priced.items)?;
        if status == "delivered" {
            // A new job has no bill yet.
            job_tickets::service::refuse_unbilled_hand_back(kind.is_rework(), None)?;
        }

        let assignment = body.assignment.unwrap_or_default();
        let PrintJobAssignment {
            assigned_employee_id,
            split_type,
            split_value,
            ..
        } = assignment;
        let assigned_employee_name = match assigned_employee_id.as_deref() {
            Some(key) => Some(
                employees::service::resolve_assignment(db, key, split_type.as_deref(), split_value)
                    .await?
                    .name,
            ),
            None => None,
        };

        let advance = match intake {
            Some(intake) => Some(prepare_intake_advance(db, &customer, &status, intake).await?),
            None => None,
        };

        insert_job(
            db,
            NewJob {
                customer: customer.into(),
                job_type: body.job_type,
                quantity: body.quantity,
                promised_ready_at: body.promised_ready_at,
                status,
                note,
                kind,
                items: priced.items,
                one_line,
                frames,
                price_cents: priced.price_cents,
                cost_cents: priced.cost_cents,
                assigned_employee_id,
                assigned_employee_name,
                split_type,
                split_value,
                device_id,
            },
            advance,
        )
        .await
    })
    .await
}

/// Whom a job is for, as it is copied onto the job.
#[derive(Debug)]
struct JobCustomer {
    key: String,
    name: String,
    phone: String,
}

impl From<Customer> for JobCustomer {
    fn from(customer: Customer) -> Self {
        JobCustomer {
            key: customer.key,
            name: customer.name,
            phone: customer.primary_phone,
        }
    }
}

/// A job whose every field is already checked, ready to be numbered and saved.
#[derive(Debug)]
struct NewJob {
    customer: JobCustomer,
    job_type: String,
    quantity: i32,
    promised_ready_at: Option<String>,
    status: String,
    note: Option<String>,
    kind: PrintJobKind,
    items: Vec<PrintJobItem>,
    one_line: Option<JobOneLine>,
    frames: Vec<PrintJobFrame>,
    price_cents: i64,
    cost_cents: i64,
    assigned_employee_id: Option<String>,
    assigned_employee_name: Option<String>,
    split_type: Option<String>,
    split_value: Option<f64>,
    device_id: Option<String>,
}

/// Reserves the next `PRN-000001` number and puts the job under it, without saving it.
async fn number_job(db: &Db, job: NewJob) -> AppResult<PrintJobDocument> {
    let ticket_number =
        sequences::service::next_number(db, "printjob", job.device_id.clone()).await?;

    let now = BsonDateTime::now();
    Ok(PrintJobDocument {
        id: None,
        key: generate_id(prefixes::PRINT_JOB),
        ticket_number,
        customer_key: job.customer.key,
        customer_name: job.customer.name,
        customer_phone: job.customer.phone,
        job_type: job.job_type,
        quantity: job.quantity,
        promised_ready_at: job.promised_ready_at,
        status: job.status,
        note: job.note,
        kind: job.kind,
        items: job.items,
        one_line: job.one_line,
        frames: (!job.frames.is_empty()).then_some(job.frames),
        price_cents: job.price_cents,
        cost_cents: job.cost_cents,
        assigned_employee_id: job.assigned_employee_id,
        assigned_employee_name: job.assigned_employee_name,
        split_type: job.split_type,
        split_value: job.split_value,
        billed_invoice_key: None,
        billed_invoice_number: None,
        delivered_at: None,
        version: 1,
        created_at: now,
        updated_at: now,
        deleted_at: None,
        deletion: None,
        updated_by_device: job.device_id,
    })
}

/// Numbers the job and saves it, with the money taken with it.
async fn insert_job(
    db: &Db,
    job: NewJob,
    advance: Option<PreparedAdvance>,
) -> AppResult<CreatedPrintJob> {
    let document = number_job(db, job).await?;
    let (print_job, advance) = retry_conflicts(|| async {
        let mut tx = db.begin().await?;
        let print_job = repository::insert(&mut tx, document.clone())
            .await?
            .into_print_job();
        let advance = match advance.clone() {
            Some(prepared) => {
                let advance_job = AdvanceJob {
                    kind: AdvanceJobKind::PrintJob,
                    key: print_job.key.clone(),
                    ticket_number: print_job.ticket_number.clone(),
                };
                Some(write_advance(&mut tx, prepared, Some(advance_job)).await?)
            }
            None => None,
        };
        tx.commit().await?;
        Ok((print_job, advance))
    })
    .await?;
    if let Some(advance) = &advance {
        log_event!("advances.received", key = %advance.key, "Advance received");
    }
    Ok(CreatedPrintJob { print_job, advance })
}

/// Saves a prepared job inside the caller's transaction.
pub(crate) async fn insert_prepared(
    unit: impl Into<Unit<'_>>,
    document: PrintJobDocument,
) -> AppResult<()> {
    repository::insert(unit, document).await?;
    Ok(())
}

/// What a warranty claim on print work needs to open its rework job.
#[derive(Debug)]
pub(crate) struct NewPrintRework<'a> {
    pub claim_key: &'a str,
    pub claim_number: &'a str,
    pub original_print_job_key: &'a str,
    /// What the customer says is wrong now.
    pub issue_description: &'a str,
    pub assigned_employee_key: Option<&'a str>,
    pub device_id: Option<String>,
}

/// The job a warranty came from, even when it has since been deleted from the list.
async fn require_original(db: &Db, key: &str) -> AppResult<PrintJobDocument> {
    repository::find_by_keys(db, &[key.to_string()])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
        })
}

/// Prepares, without saving it, a free warranty rework of an earlier job: same customer, type, order quantity and wanted
/// frames, the customer's complaint as its note, no lines yet (the person adds the work and any
/// parts used), and a `WarrantyRework` kind that links back to the claim and the original job.
pub(crate) async fn prepare_rework(
    db: &Db,
    rework: NewPrintRework<'_>,
) -> AppResult<PrintJobDocument> {
    let original = require_original(db, rework.original_print_job_key).await?;
    let assigned_employee_name = match rework.assigned_employee_key {
        Some(key) => Some(
            employees::service::resolve_assignment(db, key, None, None)
                .await?
                .name,
        ),
        None => None,
    };
    number_job(
        db,
        NewJob {
            one_line: None,
            customer: JobCustomer {
                key: original.customer_key,
                name: original.customer_name,
                phone: original.customer_phone,
            },
            job_type: original.job_type,
            quantity: original.quantity,
            promised_ready_at: None,
            status: "received".to_string(),
            note: Some(rework.issue_description.to_string()),
            kind: PrintJobKind::WarrantyRework {
                claim_key: rework.claim_key.to_string(),
                claim_number: rework.claim_number.to_string(),
                original_print_job_key: original.key,
                original_ticket_number: original.ticket_number,
            },
            items: Vec::new(),
            frames: original.frames.into_iter().flatten().collect(),
            price_cents: 0,
            cost_cents: 0,
            assigned_employee_id: rework.assigned_employee_key.map(str::to_string),
            assigned_employee_name,
            split_type: None,
            split_value: None,
            device_id: rework.device_id,
        },
    )
    .await
}

/// What a rejected warranty claim on print work needs to open a paid job for the same work.
#[derive(Debug)]
pub(crate) struct NewPaidJob<'a> {
    pub customer_key: &'a str,
    pub original_print_job_key: &'a str,
    /// What the customer says is wrong, and why the claim was not covered.
    pub note: String,
    pub device_id: Option<String>,
}

/// Prepares, without saving it, an ordinary and still unpriced print job of the same type, order
/// quantity and wanted frames as the one a rejected claim was about.
pub(crate) async fn prepare_paid_job(db: &Db, paid: NewPaidJob<'_>) -> AppResult<PrintJobDocument> {
    let original = require_original(db, paid.original_print_job_key).await?;
    let customer = customers::service::get_customer_by_key(db, paid.customer_key).await?;
    number_job(
        db,
        NewJob {
            one_line: None,
            customer: customer.into(),
            job_type: original.job_type,
            quantity: original.quantity,
            promised_ready_at: None,
            status: "received".to_string(),
            note: Some(paid.note),
            kind: PrintJobKind::Standard,
            items: Vec::new(),
            frames: original.frames.into_iter().flatten().collect(),
            price_cents: 0,
            cost_cents: 0,
            assigned_employee_id: None,
            assigned_employee_name: None,
            split_type: None,
            split_value: None,
            device_id: paid.device_id,
        },
    )
    .await
}

/// Deletes the print job.
pub(crate) async fn delete_print_job(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
    request: DeleteJobRequest,
    actor: &WarrantyActor,
    device_id: Option<String>,
) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.deleted", async move {
        job_tickets::service::delete::<PrintJobDocument>(
            db,
            id_or_key,
            expected_version,
            request,
            actor,
            device_id,
        )
        .await
    })
    .await
}

/// Returns the print job.
pub async fn get_print_job(db: &Db, id_or_key: &str) -> AppResult<PrintJob> {
    let document: PrintJobDocument = job_tickets::service::find(db, id_or_key).await?;
    Ok(document.into_print_job())
}

/// The print job, also when it is deleted: a link to it still opens and says why it is gone.
pub(crate) async fn get_print_job_or_deleted(db: &Db, id_or_key: &str) -> AppResult<PrintJob> {
    job_tickets::service::find_or_deleted::<PrintJobDocument>(db, id_or_key).await
}

/// This kind's part of the job cards.
pub(crate) async fn day_stats(db: &Db) -> AppResult<DayStats> {
    job_tickets::service::day_stats::<PrintJobDocument>(db).await
}

/// Converts a page of raw `print_jobs` documents — as read by the sync
/// module's cursor scan — into the `PrintJob` shape the REST reads return.
pub(crate) fn hydrate_sync_documents(
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<PrintJob>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<PrintJobDocument>(document)?.into_print_job())
        })
        .collect()
}

/// Lists the print jobs.
pub async fn list_print_jobs(db: &Db, query: PrintJobListQuery) -> AppResult<PrintJobListResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let filters = ListFilters {
        search: query.search,
        customer_key: query.customer_key,
        status: query.status,
        created_today: query.date_preset.as_deref() == Some("today"),
    };
    let (print_jobs, total) =
        job_tickets::service::list::<PrintJobDocument>(db, filters, skip, limit).await?;
    Ok(PrintJobListResponse {
        print_jobs,
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}

/// The combined Jobs list's read of print jobs: the first `take` print jobs matching `filter` in the
/// order `sort` asks for, and how many match in all. `today` is the shop day
/// the "overdue" stage is judged against.
pub(crate) async fn list_for_jobs(
    db: &Db,
    filter: &JobFilter,
    sort: Option<JobSort>,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<PrintJob>, u64)> {
    job_tickets::service::list_for_jobs::<PrintJobDocument>(db, filter, sort, today, take).await
}

/// Cross-module hook, called by `billing::service::sale::complete_sale` when an invoice bills a
/// print job. Same contract as `repairs::service::mark_billed`: stamps the job with the invoice
/// and, for `Handover::Now`, sets `status` to `delivered`; a job already billed is a 409
/// (`TICKET_ALREADY_BILLED`).
pub(crate) async fn mark_billed(
    db: &Db,
    key: &str,
    invoice_key: &str,
    invoice_number: &str,
    handover: Handover,
) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.billed", async move {
        let job = job_tickets::service::mark_billed::<PrintJobDocument>(
            db,
            key,
            invoice_key,
            invoice_number,
            handover,
        )
        .await?;
        if handover == Handover::Now {
            // The status before the write is gone, so only "delivered" is compared: a job billed
            // twice raises one notice (the dedupe key holds the status).
            print_job_alerts::announce_status_change(db, &job, "").await?;
        }
        Ok(job)
    })
    .await
}

/// Cross-module hook, called by `billing::service::sale::void_invoice`. Same contract as
/// `repairs::service::undo_billing`.
pub(crate) async fn undo_billing(db: &Db, key: &str, invoice_key: &str) -> AppResult<()> {
    crate::core::logging::domain::tracked("print_jobs.unbilled", async move {
        job_tickets::service::undo_billing::<PrintJobDocument>(db, key, invoice_key).await
    })
    .await
}

/// Updates the print job.
pub(crate) async fn update_print_job(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
    body: UpdatePrintJobRequest,
    device_id: Option<String>,
    actor: &WarrantyActor,
) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.updated", async move {
        let existing: PrintJobDocument =
            job_tickets::service::find_for_edit(db, id_or_key, expected_version).await?;
        let saved = existing.fields();

        let customer_key = match &body.customer {
            Some(customer) => customer.customer_key.as_str(),
            None => existing.customer_key.as_str(),
        };
        let customer = customers::service::get_customer_by_key(db, customer_key).await?;
        let job_type = body.job_type.as_ref().unwrap_or(&existing.job_type);
        let quantity = body.quantity.unwrap_or(existing.quantity);
        let status = body.status.as_ref().unwrap_or(&existing.status);

        job_tickets::service::validate_status(status, VALID_STATUSES)?;
        validate_job_type(job_type)?;
        job_tickets::service::validate_promised_ready_at(body.promised_ready_at.as_deref())?;
        validate_required_fields(job_type, quantity)?;
        let saved_frames: Vec<PrintJobFrame> = existing.frames.iter().flatten().cloned().collect();
        let new_frames = match (body.frames, WorkLock::of(&saved)) {
            (Some(_), Some(lock)) => {
                return Err(lock.refusal::<PrintJobDocument>("its frames"));
            }
            (Some(inputs), None) => Some(check_frames(db, inputs, &saved_frames).await?),
            (None, _) => None,
        };
        let frames = match &new_frames {
            Some(frames) => frames,
            None => &saved_frames,
        };
        ensure_framing_job(job_type, frames)?;
        let priced = match (body.items, WorkLock::of(&saved)) {
            (Some(_), Some(lock)) => return Err(lock.refusal::<PrintJobDocument>("its items")),
            (Some(inputs), None) => {
                Some(price_items(db, inputs, &existing.items, &existing.kind).await?)
            }
            (None, _) => None,
        };
        let items = match &priced {
            Some(priced) => &priced.items,
            None => &existing.items,
        };
        let one_line_change =
            job_tickets::service::one_line_change::<PrintJobDocument>(&saved, body.one_line)?;
        let one_line = match &one_line_change {
            Some(change) => change.as_ref(),
            None => existing.one_line.as_ref(),
        };
        validate_price_required_for_status(status, &existing.kind, items)?;
        let status_move = StatusMove::decide(&saved, status)?;

        let mut set_doc = doc! {
            "customer_key": &customer.key,
            "customer_name": &customer.name,
            "customer_phone": &customer.primary_phone,
            "job_type": job_type,
            "quantity": quantity,
            "status": status,
        };
        if let Some(priced) = &priced {
            set_doc.insert("items", mongodb::bson::serialize_to_bson(&priced.items)?);
            set_doc.insert("price_cents", priced.price_cents);
            set_doc.insert("cost_cents", priced.cost_cents);
        }
        job_tickets::service::add_one_line(&mut set_doc, one_line_change.as_ref())?;
        if let Some(frames) = &new_frames {
            if frames.is_empty() {
                set_doc.insert("frames", Bson::Null);
            } else {
                set_doc.insert("frames", mongodb::bson::serialize_to_bson(frames)?);
            }
        }
        if let Some(typed) = &body.note {
            match clean_note(typed)? {
                Some(note) => set_doc.insert("note", note),
                None => set_doc.insert("note", Bson::Null),
            };
        }
        if let Some(promised) = body.promised_ready_at {
            set_doc.insert("promised_ready_at", promised);
        }
        let sent_assignment = body.assignment.as_ref().map(|sent| Assignment {
            employee_key: sent.assigned_employee_id.as_deref(),
            split_type: sent.split_type.as_deref(),
            split_value: sent.split_value,
        });
        job_tickets::service::add_assignment(db, &mut set_doc, saved.assignment, sent_assignment)
            .await?;
        // Found in stock before anything is saved, so a part sold meanwhile leaves the job open.
        let mut hand_back = HandBack::default();
        if saved.is_rework && status_move == StatusMove::HandedBack {
            hand_back.rework_parts = plan_parts(db, &existing.ticket_number, items).await?;
        }
        if let (StatusMove::HandedBack, Some(invoice_key)) = (status_move, saved.billed_invoice_key)
        {
            // Billed with the hand-over later: the warranties start today.
            hand_back.warranties = handback_warranties(
                db,
                HandedBack {
                    // The customer the job names after this change, as the write below stores.
                    customer: warranties::service::JobCustomer {
                        key: &customer.key,
                        name: &customer.name,
                        phone: &customer.primary_phone,
                    },
                    print_job_key: &existing.key,
                    ticket_number: &existing.ticket_number,
                    items,
                    one_line,
                },
                invoice_key,
                actor,
                device_id.clone(),
            )
            .await?;
        }
        let updated = job_tickets::service::save_change(
            db,
            &existing,
            set_doc,
            status_move,
            hand_back,
            device_id,
        )
        .await?;
        print_job_alerts::announce_status_change(db, &updated, &existing.status).await?;
        Ok(updated)
    })
    .await
}

/// The job being handed back, as its warranties need it.
#[derive(Debug)]
struct HandedBack<'a> {
    customer: warranties::service::JobCustomer<'a>,
    print_job_key: &'a str,
    ticket_number: &'a str,
    items: &'a [PrintJobItem],
    one_line: Option<&'a JobOneLine>,
}

/// Prepares the warranties of the lines of a job billed with the hand-over later, starting today, for
/// the job's own customer, on the invoice that billed it (its number and line). There are none when
/// that invoice already gave the job warranties: a job reopened and handed back again keeps its
/// first ones. A rework is never billed, so it never gets here.
async fn handback_warranties(
    db: &Db,
    job: HandedBack<'_>,
    invoice_key: &str,
    actor: &WarrantyActor,
    device_id: Option<String>,
) -> AppResult<Vec<PreparedWarranty>> {
    if warranties::service::exist_for_print_job_on_invoice(db, job.print_job_key, invoice_key)
        .await?
    {
        return Ok(Vec::new());
    }
    let (invoice, line_index) =
        job_tickets::service::billed_line(db, invoice_key, job.print_job_key).await?;
    warranties::service::prepare_for_print_job(
        db,
        warranties::service::PrintJobLine {
            invoice_key: &invoice.key,
            invoice_number: &invoice.invoice_number,
            delivered_at: Utc::now(),
            customer: job.customer,
            line_index,
            print_job_key: job.print_job_key,
            ticket_number: job.ticket_number,
            items: job.items,
            one_line: job.one_line,
            actor,
            device_id,
        },
    )
    .await
}

/// A job may sit with no lines while `received`, `in_repair` (in production) or `cancelled`.
/// Once it moves to `ready` or `delivered` it needs at least one line, since those statuses mean
/// it is headed to pickup and billing. A warranty rework charges nothing, so it needs none.
/// Called on the *effective* post-write status and lines, so one change that sets both together
/// is checked against the combined result.
fn validate_price_required_for_status(
    status: &str,
    kind: &PrintJobKind,
    items: &[PrintJobItem],
) -> AppResult<()> {
    if job_tickets::service::lacks_work(status, kind.is_rework(), items.len()) {
        return Err(AppError::validation_with_code(
            format!(
                "Add the items before moving a print job to '{status}'. A job needs at least one item."
            ),
            codes::PRINT_JOB_PRICE_REQUIRED,
        ));
    }
    Ok(())
}

/// A staff note as typed: trimmed, and `None` when it is blank.
fn clean_note(typed: &str) -> AppResult<Option<String>> {
    let note = typed.trim();
    if note.chars().count() > NOTE_MAX {
        return Err(AppError::validation(format!(
            "A note can be at most {NOTE_MAX} characters."
        )));
    }
    Ok((!note.is_empty()).then(|| note.to_string()))
}

pub(super) fn validate_job_type(job_type: &str) -> AppResult<()> {
    match job_type.parse::<PrintJobType>() {
        Ok(_) => Ok(()),
        Err(UnknownPrintJobType) => Err(AppError::validation_with_code(
            format!(
                "Invalid job type '{job_type}'. Must be one of: {}",
                PrintJobType::ALL.map(PrintJobType::code).join(", ")
            ),
            codes::INVALID_JOB_TYPE,
        )),
    }
}

pub(super) fn validate_required_fields(job_type: &str, quantity: i32) -> AppResult<()> {
    if job_type.trim().is_empty() {
        return Err(AppError::validation("Job type is required"));
    }
    if quantity < 1 {
        return Err(AppError::validation("Quantity must be at least 1"));
    }
    Ok(())
}

const VALID_STATUSES: &[&str] = &["received", "in_repair", "ready", "delivered", "cancelled"];
