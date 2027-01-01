//! Deleting a job that should not be on the books. It is hidden from every other read and keeps
//! who deleted it and why.

use super::change_rules::WorkLock;
use super::read_tickets::{CHANGED_MEANWHILE, find_deleted, find_for_edit};
use crate::clients::db::Db;
use crate::clients::uow::retry_conflicts;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::clean_text;
use crate::domain::job_deletion::{DeleteJobRequest, JobDeletion};
use crate::modules::job_tickets::{JobTicket, TicketFields, repository};
use crate::modules::warranties::service::WarrantyActor;
use crate::modules::{advances, warranties};
use mongodb::bson::{DateTime as BsonDateTime, doc, serialize_to_bson};

/// Most letters a reason can have.
const REASON_MAX: usize = 200;

/// Deletes a job and frees the warranty claim it was opened for, in one transaction. Refused while
/// the job is billed or handed back, because its money and parts are already on the books, and when
/// it holds another amount of advance money than the person saw.
pub(crate) async fn delete<T: JobTicket>(
    db: &Db,
    id_or_key: &str,
    expected_version: i64,
    request: DeleteJobRequest,
    actor: &WarrantyActor,
    device_id: Option<String>,
) -> AppResult<T::Api> {
    let reason = clean_text("The reason", Some(&request.reason), REASON_MAX)?
        .ok_or_else(|| AppError::validation("Please say why this is being deleted."))?;
    let job: T = find_for_edit(db, id_or_key, expected_version).await?;
    let saved = job.fields();
    refuse_locked::<T>(&saved)?;
    let held_cents = advances::service::held_cents_of_job(db, saved.key).await?;
    if held_cents != request.held_advance_cents {
        return Err(AppError::conflict(
            codes::JOB_ADVANCE_CHANGED,
            "The advance on this job changed just now. Check it and try again.",
        ));
    }

    let id = saved.id.expect("a saved job has an id");
    let now = BsonDateTime::now();
    let deletion = JobDeletion {
        reason,
        deleted_by_name: actor.name.clone(),
        deleted_at: now.to_chrono(),
    };
    let mut set_doc = doc! {
        "deleted_at": now,
        "updated_at": now,
        "deletion": serialize_to_bson(&deletion)?,
    };
    if let Some(device) = device_id {
        set_doc.insert("updated_by_device", device);
    }
    let claim = warranties::service::claim_of_job(db, saved.key).await?;

    retry_conflicts(|| async {
        let mut tx = db.begin().await?;
        // Billing a job moves its version on, so a sale that got in first is refused here.
        repository::update::<T>(&mut tx, id, saved.version, set_doc.clone())
            .await?
            .ok_or_else(|| AppError::conflict(codes::VERSION_CONFLICT, CHANGED_MEANWHILE))?;
        if let Some(claim) = &claim {
            warranties::service::release_job(&mut tx, claim, saved.key, actor).await?;
        }
        tx.commit().await
    })
    .await?;
    find_deleted::<T>(db, saved.key).await
}

fn refuse_locked<T: JobTicket>(job: &TicketFields<'_>) -> AppResult<()> {
    let message = match WorkLock::of(job) {
        None => return Ok(()),
        Some(WorkLock::Billed) => format!(
            "{} is billed on {}. Void that bill first, then delete the job.",
            job.ticket_number,
            job.billed_invoice_number
                .expect("a billed job names its invoice"),
        ),
        Some(WorkLock::HandedBack) => format!(
            "{} was handed back. Move it back to Ready first, then delete it.",
            job.ticket_number
        ),
    };
    Err(AppError::conflict(T::WORK_LOCKED, message))
}
