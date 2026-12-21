//! The stored advance: one row or document per receipt of money, never edited or deleted.

use crate::domain::advances::{Advance, AdvanceBalance, AdvanceJob, AdvanceJobKind, AdvanceMethod};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// An advance as stored. The job tag is three flat fields so SQLite columns and the sync wire
/// shape are the same; they are all present or all absent.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvanceDocument {
    /// MongoDB internal document identifier.
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// Unique business key (`adv_...`).
    pub key: String,
    /// Human-friendly number (`ADV-000001`).
    pub advance_number: String,
    /// The customer who paid.
    pub customer_key: String,
    /// The customer's name when the money was taken.
    pub customer_name_snapshot: String,
    /// Kind of the job it was taken for, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_kind: Option<AdvanceJobKind>,
    /// Key of the job it was taken for, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_key: Option<String>,
    /// Ticket number of that job when the money was taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_ticket_number: Option<String>,
    /// What was received, in cents; always more than zero.
    pub amount_cents: i64,
    /// How it was paid.
    pub payment_method: AdvanceMethod,
    /// Last four digits of the card, for a card advance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_last4: Option<String>,
    /// The card slip or online transfer reference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// A note typed when it was taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The register shift it was taken in, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
    /// The user who took it.
    pub received_by_user_id: String,
    /// That user's name when it was taken.
    pub received_by_name_snapshot: String,
    /// When the customer paid.
    pub received_at: BsonDateTime,
    /// Concurrency counter; an advance row is never edited, so it stays 1.
    pub version: i64,
    /// When the row was created.
    pub created_at: BsonDateTime,
    /// When the row last changed.
    pub updated_at: BsonDateTime,
    /// The device that wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_by_device: Option<String>,
}

impl AdvanceDocument {
    /// The job tag, or an error message when the three stored fields do not agree.
    pub fn job(&self) -> Result<Option<AdvanceJob>, String> {
        match (&self.job_kind, &self.job_key, &self.job_ticket_number) {
            (None, None, None) => Ok(None),
            (Some(kind), Some(key), Some(ticket_number)) => Ok(Some(AdvanceJob {
                kind: *kind,
                key: key.clone(),
                ticket_number: ticket_number.clone(),
            })),
            _ => Err(format!("advance {} has a partly filled job tag", self.key)),
        }
    }

    /// The API shape of a stored advance with its worked-out amounts.
    pub fn into_advance(self, balance: AdvanceBalance) -> Result<Advance, String> {
        let job = self.job()?;
        Ok(Advance {
            id: self
                .id
                .expect("persisted advance document must have an _id")
                .to_hex(),
            key: self.key,
            advance_number: self.advance_number,
            customer_key: self.customer_key,
            customer_name_snapshot: self.customer_name_snapshot,
            job,
            amount_cents: self.amount_cents,
            payment_method: self.payment_method,
            card_last4: self.card_last4,
            reference: self.reference,
            note: self.note,
            session_key: self.session_key,
            received_by_name_snapshot: self.received_by_name_snapshot,
            received_at: self.received_at.to_chrono(),
            applied_cents: balance.applied_cents,
            refunded_cents: balance.refunded_cents,
            forfeited_cents: balance.forfeited_cents,
            reversed_cents: balance.reversed_cents,
            remaining_cents: balance.remaining_cents,
            status: balance.status,
            version: self.version,
            created_at: self.created_at.to_chrono(),
        })
    }
}
