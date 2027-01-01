use super::repair_alerts;
use super::repair_items::{plan_parts, price_items};
use crate::clients::db::Db;
use crate::clients::uow::{Unit, retry_conflicts};
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::calculate_pagination;
use crate::domain::advances::{AdvanceJob, AdvanceJobKind};
use crate::domain::billing::Handover;
use crate::domain::job_deletion::DeleteJobRequest;
use crate::domain::job_one_line::JobOneLine;
use crate::domain::jobs::{JobFilter, JobSort};
use crate::domain::repairs::{
    CreateRepairRequest, CreatedRepair, Repair, RepairAssignment, RepairItem, RepairKind,
    RepairListQuery, RepairListResponse, UpdateRepairRequest,
};
use crate::log_event;
use crate::modules::advances::service::{
    IntakeAdvance, PreparedAdvance, prepare_intake_advance, write_advance,
};
use crate::modules::employees::service::Assignment;
use crate::modules::job_tickets::JobTicket;
use crate::modules::job_tickets::service::{DayStats, HandBack, ListFilters, StatusMove, WorkLock};
use crate::modules::repairs::model::RepairDocument;
use crate::modules::repairs::repository;
use crate::modules::warranties::service::{PreparedWarranty, WarrantyActor};
use crate::modules::{customers, employees, job_tickets, sequences, warranties};
use chrono::{NaiveDate, Utc};
use mongodb::bson::{DateTime as BsonDateTime, doc};

/// A checked and numbered job, not saved yet.
#[derive(Debug)]
struct PreparedRepair {
    document: RepairDocument,
    /// Money taken with the job, already checked.
    advance: Option<PreparedAdvance>,
}

/// Checks a new job and gives it its number, without saving it.
async fn prepare_repair(
    db: &Db,
    body: CreateRepairRequest,
    device_id: Option<String>,
    intake: Option<IntakeAdvance>,
) -> AppResult<PreparedRepair> {
    let status = body.status.unwrap_or_else(|| "received".to_string());
    job_tickets::service::validate_status(&status, VALID_STATUSES)?;
    job_tickets::service::validate_promised_ready_at(body.promised_ready_at.as_deref())?;

    let customer = customers::service::get_customer_by_key(db, &body.customer.customer_key).await?;

    validate_required_fields(&body.device_model, &body.issue_description)?;
    let kind = RepairKind::Standard;
    let one_line = body.one_line.map(JobOneLine::validated).transpose()?;
    let priced = price_items(db, body.items, &[], &kind).await?;
    validate_price_required_for_status(&status, &kind, &priced.items)?;
    if status == "delivered" {
        // A new job has no bill yet.
        job_tickets::service::refuse_unbilled_hand_back(kind.is_rework(), None)?;
    }

    let assignment = body.assignment.unwrap_or_default();
    let RepairAssignment {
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

    // Every number is reserved before the transaction opens: inside it, SQLite would wait on
    // its own write lock.
    let advance = match intake {
        Some(intake) => Some(prepare_intake_advance(db, &customer, &status, intake).await?),
        None => None,
    };
    let ticket_number = sequences::service::next_number(db, "repair", device_id.clone()).await?;

    let now = BsonDateTime::now();
    let document = RepairDocument {
        id: None,
        key: generate_id(prefixes::REPAIR),
        ticket_number,
        customer_key: customer.key,
        customer_name: customer.name,
        customer_phone: customer.primary_phone,
        device_model: body.device_model,
        serial_number: body.serial_number,
        issue_description: body.issue_description,
        promised_ready_at: body.promised_ready_at,
        status,
        kind,
        items: priced.items,
        one_line,
        price_cents: priced.price_cents,
        cost_cents: priced.cost_cents,
        assigned_employee_id,
        assigned_employee_name,
        split_type,
        split_value,
        billed_invoice_key: None,
        billed_invoice_number: None,
        delivered_at: None,
        version: 1,
        created_at: now,
        updated_at: now,
        deleted_at: None,
        deletion: None,
        updated_by_device: device_id,
    };
    Ok(PreparedRepair { document, advance })
}

/// Creates the repair.
pub(crate) async fn create_repair(
    db: &Db,
    body: CreateRepairRequest,
    device_id: Option<String>,
    intake: Option<IntakeAdvance>,
) -> AppResult<CreatedRepair> {
    crate::core::logging::domain::tracked("repairs.created", async move {
        let PreparedRepair {
            document,
            advance: prepared,
        } = prepare_repair(db, body, device_id, intake).await?;
        let (repair, advance) = retry_conflicts(|| async {
            let mut tx = db.begin().await?;
            let repair = repository::insert(&mut tx, document.clone())
                .await?
                .into_repair();
            let advance = match prepared.clone() {
                Some(prepared) => {
                    let job = AdvanceJob {
                        kind: AdvanceJobKind::Repair,
                        key: repair.key.clone(),
                        ticket_number: repair.ticket_number.clone(),
                    };
                    Some(write_advance(&mut tx, prepared, Some(job)).await?)
                }
                None => None,
            };
            tx.commit().await?;
            Ok((repair, advance))
        })
        .await?;
        if let Some(advance) = &advance {
            log_event!("advances.received", key = %advance.key, "Advance received");
        }
        Ok(CreatedRepair { repair, advance })
    })
    .await
}

/// Checks and numbers a job that comes with no advance, for `insert_prepared` to save.
pub(crate) async fn prepare_job(
    db: &Db,
    body: CreateRepairRequest,
    device_id: Option<String>,
) -> AppResult<RepairDocument> {
    Ok(prepare_repair(db, body, device_id, None).await?.document)
}

/// Saves a prepared job inside the caller's transaction.
pub(crate) async fn insert_prepared(
    unit: impl Into<Unit<'_>>,
    document: RepairDocument,
) -> AppResult<()> {
    repository::insert(unit, document).await?;
    Ok(())
}

/// What a warranty claim on a repair needs to open its rework job.
#[derive(Debug)]
pub(crate) struct NewRework<'a> {
    pub claim_key: &'a str,
    pub claim_number: &'a str,
    pub original_repair_key: &'a str,
    /// What the customer says is wrong now.
    pub issue_description: &'a str,
    pub assigned_employee_key: Option<&'a str>,
    pub device_id: Option<String>,
}

/// The repair a warranty came from, even when it has since been deleted from the list.
pub(crate) async fn require_original(db: &Db, key: &str) -> AppResult<RepairDocument> {
    repository::find_by_keys(db, &[key.to_string()])
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            AppError::not_found_with_code("Repair ticket not found", codes::REPAIR_NOT_FOUND)
        })
}

/// Prepares, without saving it, a free warranty rework of an earlier job: same customer and device, no items yet (the
/// technician adds the work and any parts used), and a `WarrantyRework` kind that links back to
/// the claim and the original job.
pub(crate) async fn prepare_rework(db: &Db, rework: NewRework<'_>) -> AppResult<RepairDocument> {
    let original = require_original(db, rework.original_repair_key).await?;
    let assigned_employee_name = match rework.assigned_employee_key {
        Some(key) => Some(
            employees::service::resolve_assignment(db, key, None, None)
                .await?
                .name,
        ),
        None => None,
    };
    let ticket_number =
        sequences::service::next_number(db, "repair", rework.device_id.clone()).await?;
    let now = BsonDateTime::now();
    Ok(RepairDocument {
        id: None,
        key: generate_id(prefixes::REPAIR),
        ticket_number,
        customer_key: original.customer_key,
        customer_name: original.customer_name,
        customer_phone: original.customer_phone,
        device_model: original.device_model,
        serial_number: original.serial_number,
        issue_description: rework.issue_description.to_string(),
        promised_ready_at: None,
        status: "received".to_string(),
        kind: RepairKind::WarrantyRework {
            claim_key: rework.claim_key.to_string(),
            claim_number: rework.claim_number.to_string(),
            original_repair_key: original.key,
            original_ticket_number: original.ticket_number,
        },
        items: Vec::new(),
        one_line: None,
        price_cents: 0,
        cost_cents: 0,
        assigned_employee_id: rework.assigned_employee_key.map(str::to_string),
        assigned_employee_name,
        split_type: None,
        split_value: None,
        billed_invoice_key: None,
        billed_invoice_number: None,
        delivered_at: None,
        version: 1,
        created_at: now,
        updated_at: now,
        deleted_at: None,
        deletion: None,
        updated_by_device: rework.device_id,
    })
}

/// Deletes the repair.
pub(crate) async fn delete_repair(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
    request: DeleteJobRequest,
    actor: &WarrantyActor,
    device_id: Option<String>,
) -> AppResult<Repair> {
    crate::core::logging::domain::tracked("repairs.deleted", async move {
        job_tickets::service::delete::<RepairDocument>(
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

/// Returns the repair.
pub async fn get_repair(db: &Db, id_or_key: &str) -> AppResult<Repair> {
    let document: RepairDocument = job_tickets::service::find(db, id_or_key).await?;
    Ok(document.into_repair())
}

/// The repair, also when it is deleted: a link to it still opens and says why it is gone.
pub(crate) async fn get_repair_or_deleted(db: &Db, id_or_key: &str) -> AppResult<Repair> {
    job_tickets::service::find_or_deleted::<RepairDocument>(db, id_or_key).await
}

/// This kind's part of the job cards.
pub(crate) async fn day_stats(db: &Db) -> AppResult<DayStats> {
    job_tickets::service::day_stats::<RepairDocument>(db).await
}

/// Converts a page of raw `repairs` documents — as read by the sync
/// module's cursor scan — into the `Repair` shape the REST reads return.
/// See `suppliers::service::hydrate_sync_documents` for why the delta and
/// snapshot feeds must produce identical rows.
pub(crate) fn hydrate_sync_documents(
    documents: Vec<mongodb::bson::Document>,
) -> AppResult<Vec<Repair>> {
    documents
        .into_iter()
        .map(|document| {
            Ok(bson::deserialize_from_document::<RepairDocument>(document)?.into_repair())
        })
        .collect()
}

/// Lists the repairs.
pub async fn list_repairs(db: &Db, query: RepairListQuery) -> AppResult<RepairListResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 200);
    let filters = ListFilters {
        search: query.search,
        customer_key: query.customer_key,
        status: query.status,
        created_today: query.date_preset.as_deref() == Some("today"),
    };
    let (repairs, total) =
        job_tickets::service::list::<RepairDocument>(db, filters, skip, limit).await?;
    Ok(RepairListResponse {
        repairs,
        total,
        page,
        limit,
        total_pages: total.div_ceil(limit),
    })
}

/// The combined Jobs list's read of repairs: the first `take` repairs matching `filter` in the
/// order `sort` asks for, and how many match in all. `today` is the shop day
/// the "overdue" stage is judged against.
pub(crate) async fn list_for_jobs(
    db: &Db,
    filter: &JobFilter,
    sort: Option<JobSort>,
    today: NaiveDate,
    take: u64,
) -> AppResult<(Vec<Repair>, u64)> {
    job_tickets::service::list_for_jobs::<RepairDocument>(db, filter, sort, today, take).await
}

/// Cross-module hook, called by `billing::service::sale::complete_sale` when an invoice bills a
/// repair job. Narrow on purpose: only stamps the job with the invoice that billed it and, for a
/// `Handover::Now` line, sets `status` to `delivered`. It never touches items or assignment, since
/// a sale completing shouldn't silently rewrite details a technician entered. A job that is
/// already billed is a 409 (`TICKET_ALREADY_BILLED`), so of two sales racing for one job only one
/// wins. The caller then takes the parts out of stock (`use_parts`) and, for `Now`, issues the
/// items' warranties.
pub(crate) async fn mark_billed(
    db: &Db,
    key: &str,
    invoice_key: &str,
    invoice_number: &str,
    handover: Handover,
) -> AppResult<Repair> {
    crate::core::logging::domain::tracked("repairs.billed", async move {
        let job = job_tickets::service::mark_billed::<RepairDocument>(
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
            repair_alerts::announce_status_change(db, &job, "").await?;
        }
        Ok(job)
    })
    .await
}

/// Cross-module hook, called by `billing::service::sale::void_invoice`: takes back what the voided
/// invoice did to a repair job, while the job still names that invoice. The billing mark goes and a
/// handed-back job is ready for pickup again, so it can be billed again; any other status is kept.
/// A job deleted since is left alone. Its parts return with the invoice's stock movements.
pub(crate) async fn undo_billing(db: &Db, key: &str, invoice_key: &str) -> AppResult<()> {
    crate::core::logging::domain::tracked("repairs.unbilled", async move {
        job_tickets::service::undo_billing::<RepairDocument>(db, key, invoice_key).await
    })
    .await
}

/// Updates the repair.
pub(crate) async fn update_repair(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
    body: UpdateRepairRequest,
    device_id: Option<String>,
    actor: &WarrantyActor,
) -> AppResult<Repair> {
    crate::core::logging::domain::tracked("repairs.updated", async move {
        let existing: RepairDocument =
            job_tickets::service::find_for_edit(db, id_or_key, expected_version).await?;
        let saved = existing.fields();

        let customer_key = match &body.customer {
            Some(customer) => customer.customer_key.as_str(),
            None => existing.customer_key.as_str(),
        };
        let customer = customers::service::get_customer_by_key(db, customer_key).await?;
        let device_model = body.device_model.as_ref().unwrap_or(&existing.device_model);
        let issue_description = body
            .issue_description
            .as_ref()
            .unwrap_or(&existing.issue_description);
        let serial_number = body
            .serial_number
            .as_deref()
            .or(existing.serial_number.as_deref());
        let status = body.status.as_ref().unwrap_or(&existing.status);

        job_tickets::service::validate_status(status, VALID_STATUSES)?;
        job_tickets::service::validate_promised_ready_at(body.promised_ready_at.as_deref())?;
        validate_required_fields(device_model, issue_description)?;
        let priced = match (body.items, WorkLock::of(&saved)) {
            (Some(_), Some(lock)) => return Err(lock.refusal::<RepairDocument>("its work")),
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
            job_tickets::service::one_line_change::<RepairDocument>(&saved, body.one_line)?;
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
            "device_model": device_model,
            "issue_description": issue_description,
            "status": status,
        };
        if let Some(priced) = &priced {
            set_doc.insert("items", mongodb::bson::serialize_to_bson(&priced.items)?);
            set_doc.insert("price_cents", priced.price_cents);
            set_doc.insert("cost_cents", priced.cost_cents);
        }
        job_tickets::service::add_one_line(&mut set_doc, one_line_change.as_ref())?;
        if let Some(serial_number) = &body.serial_number {
            set_doc.insert("serial_number", serial_number);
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
                    repair_key: &existing.key,
                    ticket_number: &existing.ticket_number,
                    device_model,
                    serial_number,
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
        repair_alerts::announce_status_change(db, &updated, &existing.status).await?;
        Ok(updated)
    })
    .await
}

/// The job being handed back, as its warranties need it.
#[derive(Debug)]
struct HandedBack<'a> {
    customer: warranties::service::JobCustomer<'a>,
    repair_key: &'a str,
    ticket_number: &'a str,
    device_model: &'a str,
    serial_number: Option<&'a str>,
    items: &'a [RepairItem],
    one_line: Option<&'a JobOneLine>,
}

/// Prepares the warranties of the items of a job billed with the hand-over later, starting today, for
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
    if warranties::service::exist_for_repair_on_invoice(db, job.repair_key, invoice_key).await? {
        return Ok(Vec::new());
    }
    let (invoice, line_index) =
        job_tickets::service::billed_line(db, invoice_key, job.repair_key).await?;
    warranties::service::prepare_for_repair(
        db,
        warranties::service::RepairLine {
            invoice_key: &invoice.key,
            invoice_number: &invoice.invoice_number,
            delivered_at: Utc::now(),
            customer: job.customer,
            line_index,
            repair_key: job.repair_key,
            ticket_number: job.ticket_number,
            device_model: job.device_model,
            device_serial: job.serial_number,
            items: job.items,
            one_line: job.one_line,
            actor,
            device_id,
        },
    )
    .await
}

/// A ticket may sit with no items while `received`, `diagnosing`, `in_repair`
/// or `cancelled`; diagnosis-first repairs often can't be quoted before or
/// during repair work. Once it moves to `ready` or `delivered` it needs at
/// least one item, since those statuses mean the ticket is headed to
/// pickup/billing. A warranty rework charges nothing, so it needs none.
/// Called on the *effective* post-write status/items so a single PATCH that
/// sets both together is validated against the combined result.
pub(super) fn validate_price_required_for_status(
    status: &str,
    kind: &RepairKind,
    items: &[RepairItem],
) -> AppResult<()> {
    if job_tickets::service::lacks_work(status, kind.is_rework(), items.len()) {
        return Err(AppError::validation_with_code(
            format!(
                "Add the work done before moving a ticket to '{status}'. A job needs at least one item."
            ),
            codes::REPAIR_PRICE_REQUIRED,
        ));
    }
    Ok(())
}

pub(super) fn validate_required_fields(
    device_model: &str,
    issue_description: &str,
) -> AppResult<()> {
    if device_model.trim().is_empty() {
        return Err(AppError::validation("Device model is required"));
    }
    if issue_description.trim().is_empty() {
        return Err(AppError::validation("Issue description is required"));
    }
    Ok(())
}

const VALID_STATUSES: &[&str] = &[
    "received",
    "diagnosing",
    "in_repair",
    "ready",
    "delivered",
    "cancelled",
];
