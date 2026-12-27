use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::modules::job_tickets::{JobTicket, TicketFields};
use chrono::NaiveDate;

/// Why a job's work can no longer be changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkLock {
    Billed,
    HandedBack,
}

impl WorkLock {
    /// The lock on a saved job; `None` while its work is still open.
    pub(crate) fn of(job: &TicketFields<'_>) -> Option<Self> {
        if job.billed_invoice_key.is_some() {
            Some(Self::Billed)
        } else if job.status == "delivered" {
            Some(Self::HandedBack)
        } else {
            None
        }
    }

    /// The refusal to change `what` ("its frames") of a locked job.
    pub(crate) fn refusal<T: JobTicket>(self, what: &str) -> AppError {
        let message = match self {
            Self::Billed => format!(
                "This job has been billed; {what} can no longer be changed. Void the invoice first."
            ),
            Self::HandedBack => {
                format!("This job has been handed back; {what} can no longer be changed.")
            }
        };
        AppError::conflict(T::WORK_LOCKED, message)
    }
}

/// What a change of status does with the device or the goods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StatusMove {
    /// The job goes back to the customer.
    HandedBack,
    /// A job that was handed back is open again.
    Reopened,
    /// Neither.
    Stays,
}

impl StatusMove {
    /// The move from the saved job to `status`; refused when it would hand back unbilled work.
    pub(crate) fn decide(job: &TicketFields<'_>, status: &str) -> AppResult<Self> {
        match (job.status == "delivered", status == "delivered") {
            (false, true) => {
                refuse_unbilled_hand_back(job.is_rework, job.billed_invoice_key)?;
                Ok(Self::HandedBack)
            }
            (true, false) => Ok(Self::Reopened),
            (true, true) | (false, false) => Ok(Self::Stays),
        }
    }
}

/// Every job that costs the customer something leaves the shop on a bill, so it is handed back
/// only once it is billed (or by billing it with the hand-over now). A warranty rework is free and
/// is never billed.
pub(crate) fn refuse_unbilled_hand_back(
    is_rework: bool,
    billed_invoice_key: Option<&str>,
) -> AppResult<()> {
    if !is_rework && billed_invoice_key.is_none() {
        return Err(AppError::validation_with_code(
            "Bill this job to hand it back.",
            codes::TICKET_NOT_BILLED,
        ));
    }
    Ok(())
}

/// Refuses a status that is not one of the kind's own.
pub(crate) fn validate_status(status: &str, valid: &[&str]) -> AppResult<()> {
    if valid.contains(&status) {
        return Ok(());
    }
    Err(AppError::validation_with_code(
        format!(
            "Invalid status '{status}'. Must be one of: {}",
            valid.join(", ")
        ),
        codes::INVALID_JOB_STATUS,
    ))
}

/// A promised-ready date, when given, must be a real `YYYY-MM-DD` date.
pub(crate) fn validate_promised_ready_at(promised_ready_at: Option<&str>) -> AppResult<()> {
    match promised_ready_at {
        None => Ok(()),
        Some(value) if NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok() => Ok(()),
        Some(_) => Err(AppError::validation(
            "Promised ready date must be a valid date (YYYY-MM-DD)",
        )),
    }
}

/// Whether a job is headed to pickup and billing with nothing on it. A rework charges nothing, so
/// it needs no items.
pub(crate) fn lacks_work(status: &str, is_rework: bool, items: usize) -> bool {
    matches!(status, "ready" | "delivered") && !is_rework && items == 0
}
