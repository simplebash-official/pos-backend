use super::print_job_alerts;
use super::print_job_frames::{check_frames, ensure_framing_job};
use super::print_job_items::{price_items, use_parts};
use crate::clients::db::Db;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::{build_bson_regex, calculate_pagination, shop_today_range};
use crate::domain::advances::{AdvanceJob, AdvanceJobKind};
use crate::domain::billing::Handover;
use crate::domain::customers::Customer;
use crate::domain::inventory::StockMovementType;
use crate::domain::job_one_line::JobOneLine;
use crate::domain::jobs::{JobFilter, JobStage};
use crate::domain::print_jobs::{
    CreatePrintJobRequest, CreatedPrintJob, PrintJob, PrintJobAssignment, PrintJobFrame,
    PrintJobItem, PrintJobKind, PrintJobListQuery, PrintJobListResponse, PrintJobStats,
    PrintJobType, UnknownPrintJobType, UpdatePrintJobRequest,
};
use crate::domain::sequences::ReserveSequenceRequest;
use crate::log_event;
use crate::modules::advances::service::{
    IntakeAdvance, PreparedAdvance, prepare_intake_advance, write_advance,
};
use crate::modules::employees::service::Assignment;
use crate::modules::print_jobs::model::PrintJobDocument;
use crate::modules::print_jobs::repository;
use crate::modules::warranties::service::WarrantyActor;
use crate::modules::{billing, customers, employees, sequences, warranties};
use chrono::{NaiveDate, Utc};
use mongodb::bson::{Bson, DateTime as BsonDateTime, Document, doc};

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
        validate_status(&status)?;
        validate_job_type(&body.job_type)?;
        validate_promised_ready_at(body.promised_ready_at.as_deref())?;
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
            refuse_handing_back_unbilled(&kind, None)?;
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
                advance,
            },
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
    /// Money taken with the job, already checked.
    advance: Option<PreparedAdvance>,
}

/// Reserves the next `PRN-000001` number and saves the job, with its advance, under it.
async fn insert_job(db: &Db, job: NewJob) -> AppResult<CreatedPrintJob> {
    let reservation = sequences::service::reserve_sequence(
        db,
        "printjob".to_string(),
        ReserveSequenceRequest {
            block_size: Some(1),
            device_id: job.device_id.clone(),
        },
    )
    .await?;
    let ticket_number = format!(
        "{}{:0width$}",
        reservation.prefix,
        reservation.start,
        width = reservation.padding
    );

    let now = BsonDateTime::now();
    let document = PrintJobDocument {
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
        updated_by_device: job.device_id,
    };

    let mut tx = db.begin().await?;
    let print_job = repository::insert(&mut tx, document)
        .await?
        .into_print_job();
    let advance = match job.advance {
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
    if let Some(advance) = &advance {
        log_event!("advances.received", key = %advance.key, "Advance received");
    }
    Ok(CreatedPrintJob { print_job, advance })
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

/// Opens a free warranty rework of an earlier job: same customer, type, order quantity and wanted
/// frames, the customer's complaint as its note, no lines yet (the person adds the work and any
/// parts used), and a `WarrantyRework` kind that links back to the claim and the original job.
pub(crate) async fn create_rework(db: &Db, rework: NewPrintRework<'_>) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.rework_created", async move {
        let original = require_original(db, rework.original_print_job_key).await?;
        let assigned_employee_name = match rework.assigned_employee_key {
            Some(key) => Some(
                employees::service::resolve_assignment(db, key, None, None)
                    .await?
                    .name,
            ),
            None => None,
        };
        insert_job(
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
                advance: None,
            },
        )
        .await
        .map(|created| created.print_job)
    })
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

/// Opens an ordinary, still unpriced print job of the same type, order quantity and wanted frames
/// as the one a rejected claim was about.
pub(crate) async fn create_paid_job(db: &Db, paid: NewPaidJob<'_>) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.created", async move {
        let original = require_original(db, paid.original_print_job_key).await?;
        let customer = customers::service::get_customer_by_key(db, paid.customer_key).await?;
        insert_job(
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
                advance: None,
            },
        )
        .await
        .map(|created| created.print_job)
    })
    .await
}

/// Deletes the print job.
pub async fn delete_print_job(
    db: &Db,
    id_or_key: &str,
    device_id: Option<String>,
) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.deleted", async move {
        let existing = repository::find_by_id_or_key(db, id_or_key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
            })?;
        let object_id = existing
            .id
            .expect("persisted print job document must have an _id");

        let deleted = repository::delete(db, object_id, device_id)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
            })?;
        Ok(deleted.into_print_job())
    })
    .await
}

/// Returns the print job.
pub async fn get_print_job(db: &Db, id_or_key: &str) -> AppResult<PrintJob> {
    let document = repository::find_by_id_or_key(db, id_or_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
        })?;
    Ok(document.into_print_job())
}

/// Computes the KPI cards for the Print Jobs screen. See `shop_today_range`
/// for how "today" is bounded.
pub async fn get_print_job_stats(db: &Db) -> AppResult<PrintJobStats> {
    let (today_start, today_end) = shop_today_range();
    let agg = repository::aggregate_stats(db, today_start, today_end).await?;

    let avg_job_value_cents = if agg.today_job_count > 0 {
        (agg.today_revenue_cents as f64 / agg.today_job_count as f64).round() as i64
    } else {
        0
    };

    Ok(PrintJobStats {
        today_job_count: agg.today_job_count,
        today_revenue_cents: agg.today_revenue_cents,
        pending_job_count: agg.pending_job_count,
        avg_job_value_cents,
    })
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

/// Everything `GET /print-jobs` and the combined jobs list can narrow the print jobs by.
struct ListConditions {
    search: Option<String>,
    customer_key: Option<String>,
    status: Option<Bson>,
    created_today: bool,
    assigned_employee_id: Option<String>,
    /// Only print jobs promised before this shop day (`YYYY-MM-DD`; compared as text, in both
    /// stores).
    promised_before: Option<String>,
}

/// The one place the print job list's stored-field filter is built, so both lists agree.
fn list_filter(conditions: ListConditions) -> AppResult<Document> {
    let mut and_clauses: Vec<Document> = Vec::new();

    if let Some(search) = conditions.search.filter(|s| !s.trim().is_empty()) {
        let pattern = build_bson_regex(search.trim());
        let mut or_clauses = vec![
            doc! { "ticket_number": { "$regex": pattern.clone() } },
            doc! { "customer_name": { "$regex": pattern.clone() } },
            doc! { "customer_phone": { "$regex": pattern } },
        ];
        // A job type is searched by the name the shop reads, not by its stored code.
        or_clauses.extend(
            PrintJobType::matching(search.trim()).map(|kind| doc! { "job_type": kind.code() }),
        );

        let digits: String = search.chars().filter(|c| c.is_ascii_digit()).collect();
        if let Ok(num) = digits.parse::<u64>() {
            let padded_ticket = format!("PRN-{num:06}");
            or_clauses.push(doc! { "ticket_number": padded_ticket });
        }

        and_clauses.push(doc! { "$or": or_clauses });
    }
    if let Some(customer_key) = conditions.customer_key {
        if customer_key.trim().is_empty() {
            return Err(AppError::validation("customerKey cannot be blank."));
        }
        and_clauses.push(doc! { "customer_key": customer_key.trim() });
    }
    if let Some(status) = conditions.status {
        and_clauses.push(doc! { "status": status });
    }
    if conditions.created_today {
        let (today_start, today_end) = shop_today_range();
        and_clauses.push(doc! {
            "created_at": {
                "$gte": BsonDateTime::from_chrono(today_start),
                "$lt": BsonDateTime::from_chrono(today_end),
            }
        });
    }
    if let Some(employee_id) = conditions.assigned_employee_id {
        and_clauses.push(doc! { "assigned_employee_id": employee_id });
    }
    if let Some(day) = conditions.promised_before {
        and_clauses.push(doc! { "promised_ready_at": { "$lt": day } });
    }

    Ok(if and_clauses.is_empty() {
        Document::new()
    } else {
        doc! { "$and": and_clauses }
    })
}

/// Lists the print jobs.
pub async fn list_print_jobs(db: &Db, query: PrintJobListQuery) -> AppResult<PrintJobListResponse> {
    let filter = list_filter(ListConditions {
        search: query.search,
        customer_key: query.customer_key,
        status: query
            .status
            .filter(|s| !s.trim().is_empty())
            .map(|s| Bson::String(s.trim().to_string())),
        created_today: query.date_preset.as_deref() == Some("today"),
        assigned_employee_id: None,
        promised_before: None,
    })?;

    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let (documents, total) = repository::list(db, filter, skip, limit).await?;
    let print_jobs = documents.into_iter().map(|d| d.into_print_job()).collect();
    let total_pages = total.div_ceil(limit);

    Ok(PrintJobListResponse {
        print_jobs,
        total,
        page,
        limit,
        total_pages,
    })
}

/// The combined Jobs list's read of print jobs: the newest `take` print jobs matching `filter`
/// (`updated_at` then `key`, newest first) and how many match in all. `today` is the shop day
/// the "overdue" stage is judged against.
pub(crate) async fn list_for_jobs(
    db: &Db,
    filter: &JobFilter,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<PrintJob>, u64)> {
    let list_filter = list_filter(ListConditions {
        search: filter.search.clone(),
        customer_key: filter.customer_key.clone(),
        status: stage_status(filter.stage),
        created_today: filter.created_today,
        assigned_employee_id: filter.assigned_employee_id.clone(),
        promised_before: (filter.stage == Some(JobStage::Overdue))
            .then(|| today.format("%Y-%m-%d").to_string()),
    })?;
    let (documents, total) = repository::list(db, list_filter, 0, take).await?;
    Ok((
        documents.into_iter().map(|d| d.into_print_job()).collect(),
        total,
    ))
}

/// The status condition a stage stands for: one status, or "not delivered or cancelled".
/// A print job has no `diagnosing` status, so that stage matches none.
fn stage_status(stage: Option<JobStage>) -> Option<Bson> {
    let stage = stage?;
    Some(match stage.exact_status() {
        Some(status) => Bson::String(status.to_string()),
        None => Bson::Document(doc! { "$nin": ["delivered", "cancelled"] }),
    })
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
        let handed_back = match handover {
            Handover::Now => Some(BsonDateTime::now()),
            Handover::Later => None,
        };
        if let Some(updated) =
            repository::stamp_billed(db, key, invoice_key, invoice_number, handed_back).await?
        {
            let job = updated.into_print_job();
            if handover == Handover::Now {
                // The status before the write is gone, so only "delivered" is compared: a job
                // billed twice raises one notice (the dedupe key holds the status).
                print_job_alerts::announce_status_change(db, &job, "").await?;
            }
            return Ok(job);
        }
        let existing = repository::find_by_id_or_key(db, key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
            })?;
        Err(AppError::conflict(
            codes::TICKET_ALREADY_BILLED,
            format!(
                "Print job {} was already billed on {}",
                existing.ticket_number,
                existing
                    .billed_invoice_number
                    .as_deref()
                    .expect("a job that refused to be billed again carries its billing mark"),
            ),
        ))
    })
    .await
}

/// Cross-module hook, called by `billing::service::sale::void_invoice`. Same contract as
/// `repairs::service::undo_billing`.
pub(crate) async fn undo_billing(db: &Db, key: &str, invoice_key: &str) -> AppResult<()> {
    crate::core::logging::domain::tracked("print_jobs.unbilled", async move {
        repository::undo_billing(db, key, invoice_key).await
    })
    .await
}

/// Updates the print job.
pub(crate) async fn update_print_job(
    db: &Db,
    id_or_key: &str,
    body: UpdatePrintJobRequest,
    device_id: Option<String>,
    actor: &WarrantyActor,
) -> AppResult<PrintJob> {
    crate::core::logging::domain::tracked("print_jobs.updated", async move {
        let existing = repository::find_by_id_or_key(db, id_or_key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
            })?;
        let object_id = existing
            .id
            .expect("persisted print job document must have an _id");

        let customer_key = match &body.customer {
            Some(customer) => customer.customer_key.as_str(),
            None => existing.customer_key.as_str(),
        };
        let customer = customers::service::get_customer_by_key(db, customer_key).await?;
        let job_type = body.job_type.unwrap_or(existing.job_type);
        let quantity = body.quantity.unwrap_or(existing.quantity);
        let was_delivered = existing.status == "delivered";
        let previous_status = existing.status.clone();
        let status = body.status.unwrap_or(existing.status);
        let billed_invoice_key = existing.billed_invoice_key.as_deref();

        validate_status(&status)?;
        validate_job_type(&job_type)?;
        validate_promised_ready_at(body.promised_ready_at.as_deref())?;
        validate_required_fields(&job_type, quantity)?;
        if body.frames.is_some() && (billed_invoice_key.is_some() || was_delivered) {
            return Err(AppError::conflict(
                codes::PRINT_JOB_ITEMS_LOCKED,
                "This job has been billed or handed back; its frames can no longer be changed.",
            ));
        }
        let saved_frames: Vec<PrintJobFrame> = existing.frames.iter().flatten().cloned().collect();
        let new_frames = match body.frames {
            Some(inputs) => Some(check_frames(db, inputs, &saved_frames).await?),
            None => None,
        };
        let frames = match &new_frames {
            Some(frames) => frames,
            None => &saved_frames,
        };
        ensure_framing_job(&job_type, frames)?;
        let priced = match body.items {
            Some(_) if billed_invoice_key.is_some() => {
                return Err(AppError::conflict(
                    codes::PRINT_JOB_ITEMS_LOCKED,
                    "This job has been billed; its items can no longer be changed. Void the \
                     invoice to change them.",
                ));
            }
            Some(_) if was_delivered => {
                return Err(AppError::conflict(
                    codes::PRINT_JOB_ITEMS_LOCKED,
                    "This job has been handed back; its items can no longer be changed.",
                ));
            }
            Some(inputs) => Some(price_items(db, inputs, &existing.items, &existing.kind).await?),
            None => None,
        };
        let items = match &priced {
            Some(priced) => &priced.items,
            None => &existing.items,
        };
        let one_line_change = match body.one_line {
            None => None,
            Some(_) if billed_invoice_key.is_some() || was_delivered => {
                return Err(AppError::conflict(
                    codes::PRINT_JOB_ITEMS_LOCKED,
                    "This job has been billed or handed back; how it prints can no longer be \
                     changed.",
                ));
            }
            Some(Some(_)) if existing.kind.is_rework() => {
                return Err(AppError::conflict(
                    codes::PRINT_JOB_IS_REWORK,
                    "A free warranty rework is never billed, so it has no line to name.",
                ));
            }
            Some(change) => Some(change.map(JobOneLine::validated).transpose()?),
        };
        let one_line = match &one_line_change {
            Some(change) => change.as_ref(),
            None => existing.one_line.as_ref(),
        };
        validate_price_required_for_status(&status, &existing.kind, items)?;
        let handing_back = status == "delivered" && !was_delivered;
        let taken_back = was_delivered && status != "delivered";
        if handing_back {
            refuse_handing_back_unbilled(&existing.kind, billed_invoice_key)?;
        }

        let mut set_doc = doc! {
            "customer_key": &customer.key,
            "customer_name": &customer.name,
            "customer_phone": &customer.primary_phone,
            "job_type": &job_type,
            "quantity": quantity,
            "status": &status,
            "updated_at": BsonDateTime::now(),
        };
        if let Some(priced) = &priced {
            set_doc.insert("items", mongodb::bson::serialize_to_bson(&priced.items)?);
            set_doc.insert("price_cents", priced.price_cents);
            set_doc.insert("cost_cents", priced.cost_cents);
        }
        match &one_line_change {
            Some(Some(one_line)) => {
                set_doc.insert("one_line", mongodb::bson::serialize_to_bson(one_line)?);
            }
            Some(None) => {
                set_doc.insert("one_line", Bson::Null);
            }
            None => {}
        }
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
        let mut changed_assignment = body.assignment;
        if let Some(sent) = &changed_assignment
            && employees::service::repeats_deleted_assignment(
                db,
                Assignment {
                    employee_key: existing.assigned_employee_id.as_deref(),
                    split_type: existing.split_type.as_deref(),
                    split_value: existing.split_value,
                },
                Assignment {
                    employee_key: sent.assigned_employee_id.as_deref(),
                    split_type: sent.split_type.as_deref(),
                    split_value: sent.split_value,
                },
            )
            .await?
        {
            changed_assignment = None;
        }
        if let Some(assignment) = changed_assignment {
            // A split sent with no employee still has to be checked against who the job is
            // already assigned to.
            let employee_key = assignment
                .assigned_employee_id
                .as_deref()
                .or(existing.assigned_employee_id.as_deref());
            if let Some(key) = employee_key {
                let assignee = employees::service::resolve_assignment(
                    db,
                    key,
                    assignment.split_type.as_deref(),
                    assignment.split_value,
                )
                .await?;
                if let Some(eid) = &assignment.assigned_employee_id {
                    set_doc.insert("assigned_employee_id", eid);
                    set_doc.insert("assigned_employee_name", assignee.name);
                    if assignee.is_owner {
                        // Moving a job to the owner drops any commission it carried.
                        set_doc.insert("split_type", Bson::Null);
                        set_doc.insert("split_value", Bson::Null);
                    }
                }
            }
            if let Some(st) = assignment.split_type {
                set_doc.insert("split_type", st);
            }
            if let Some(sv) = assignment.split_value {
                set_doc.insert("split_value", sv);
            }
        }
        if let (true, Some(invoice_key)) = (handing_back, billed_invoice_key) {
            // Billed with the hand-over later: the warranties start today, before the status
            // moves, so a failure here leaves the job open and the hand-back can be retried.
            issue_handback_warranties(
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
        if let Some(device) = &device_id {
            set_doc.insert("updated_by_device", device.clone());
        }

        if handing_back {
            set_doc.insert("delivered_at", BsonDateTime::now());
        } else if taken_back {
            set_doc.insert("delivered_at", Bson::Null);
        }

        let updated = repository::update(db, object_id, set_doc)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("Print job not found", codes::PRINT_JOB_NOT_FOUND)
            })?
            .into_print_job();
        print_job_alerts::announce_status_change(db, &updated, &previous_status).await?;
        if handing_back && updated.kind.is_rework() {
            // A rework is never billed, so its parts leave stock here, against the job itself.
            use_parts(
                db,
                &updated,
                StockMovementType::WarrantyReworkPartConsumption,
                &updated.key,
            )
            .await?;
        }
        Ok(updated)
    })
    .await
}

/// Every job that costs the customer something leaves the shop on a bill, so it is handed back only
/// once it is billed (or by billing it with the hand-over now). A warranty rework is free and is
/// never billed.
fn refuse_handing_back_unbilled(
    kind: &PrintJobKind,
    billed_invoice_key: Option<&str>,
) -> AppResult<()> {
    if !kind.is_rework() && billed_invoice_key.is_none() {
        return Err(AppError::validation_with_code(
            "Bill this job to hand it back.",
            codes::TICKET_NOT_BILLED,
        ));
    }
    Ok(())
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

/// Gives the lines of a job billed with the hand-over later their warranties, starting today, for
/// the job's own customer, on the invoice that billed it (its number and line). Does nothing when
/// that invoice already gave the job warranties: a job reopened and handed back again keeps its
/// first ones. A rework is never billed, so it never gets here.
async fn issue_handback_warranties(
    db: &Db,
    job: HandedBack<'_>,
    invoice_key: &str,
    actor: &WarrantyActor,
    device_id: Option<String>,
) -> AppResult<()> {
    if warranties::service::exist_for_print_job_on_invoice(db, job.print_job_key, invoice_key)
        .await?
    {
        return Ok(());
    }
    let invoice = billing::service::get_invoice(db, invoice_key).await?;
    let line_index = invoice
        .items
        .iter()
        .position(|line| line.source_ticket_key.as_deref() == Some(job.print_job_key))
        .ok_or_else(|| {
            AppError::internal(format!(
                "invoice {} does not bill print job {}, which names it as its invoice",
                invoice.invoice_number, job.ticket_number
            ))
        })?;
    warranties::service::issue_for_print_job(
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
    .await?;
    Ok(())
}

/// A job may sit with no lines while `received`, `in_repair` (in production) or `cancelled`.
/// Once it moves to `ready` or `delivered` it needs at least one line, since those statuses mean
/// it is headed to pickup and billing. A warranty rework charges nothing, so it needs none.
/// Called on the *effective* post-write status and lines, so one change that sets both together
/// is checked against the combined result.
const STATUSES_REQUIRING_PRICE: &[&str] = &["ready", "delivered"];

fn validate_price_required_for_status(
    status: &str,
    kind: &PrintJobKind,
    items: &[PrintJobItem],
) -> AppResult<()> {
    if STATUSES_REQUIRING_PRICE.contains(&status) && !kind.is_rework() && items.is_empty() {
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

/// A promised-ready date, when given, must be a real `YYYY-MM-DD` date.
pub(super) fn validate_promised_ready_at(promised_ready_at: Option<&str>) -> AppResult<()> {
    match promised_ready_at {
        None => Ok(()),
        Some(value) if chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok() => Ok(()),
        Some(_) => Err(AppError::validation(
            "Promised ready date must be a valid date (YYYY-MM-DD)",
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

pub(super) fn validate_status(status: &str) -> AppResult<()> {
    if VALID_STATUSES.contains(&status) {
        Ok(())
    } else {
        Err(AppError::validation_with_code(
            format!(
                "Invalid status '{status}'. Must be one of: {}",
                VALID_STATUSES.join(", ")
            ),
            codes::INVALID_JOB_STATUS,
        ))
    }
}
