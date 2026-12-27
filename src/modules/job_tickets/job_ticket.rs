use crate::core::error::AppResult;
use crate::modules::employees::service::Assignment;
use mongodb::bson::Document;
use mongodb::bson::oid::ObjectId;
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;

/// A stored job of one kind (a repair or a print job).
pub(crate) trait JobTicket: Serialize + DeserializeOwned + Send + Sync + Unpin {
    /// The job as the API returns it.
    type Api: Serialize;

    /// The collection (cloud) and the table (desktop) the jobs are kept in.
    const TABLE: &'static str;
    /// What a message calls the job at the start of a sentence, such as "Print job".
    const NAME: &'static str;
    /// What a stock note calls the job, such as "print job".
    const NOUN: &'static str;
    /// The letters its ticket numbers start with, such as "REP".
    const NUMBER_PREFIX: &'static str;
    /// The error code for a job that does not exist.
    const NOT_FOUND: &'static str;
    /// The error code for a change to work that is billed or handed back.
    const WORK_LOCKED: &'static str;
    /// The error code for asking of a free rework what only a billed job has.
    const IS_REWORK: &'static str;

    /// Reads a row of `TABLE`.
    fn from_row(row: &SqliteRow) -> AppResult<Self>;

    /// The parts of the job every kind has.
    fn fields(&self) -> TicketFields<'_>;

    /// The job as the API returns it.
    fn into_api(self) -> Self::Api;

    /// What a search looks through besides the ticket number and the customer.
    fn also_searched(text: &str) -> Vec<Document>;
}

/// The parts of a job every kind has.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TicketFields<'a> {
    /// `None` only until the job is first saved.
    pub id: Option<ObjectId>,
    pub key: &'a str,
    pub ticket_number: &'a str,
    pub status: &'a str,
    pub is_rework: bool,
    pub assignment: Assignment<'a>,
    pub billed_invoice_key: Option<&'a str>,
    pub billed_invoice_number: Option<&'a str>,
    pub version: i64,
    pub updated_by_device: Option<&'a str>,
}
