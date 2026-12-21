//! The stored settlement: one row or document per refund, forfeit or reversal of an advance.

use crate::domain::advances::{AdvanceMethod, AdvanceSettlement, SettlementKind};
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// A settlement as stored; never edited or deleted. A reversal's key is `<advance key>_rev`, so
/// two devices reversing the same advance write one row.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdvanceSettlementDocument {
    /// MongoDB internal document identifier.
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// Unique business key (`ads_...`, or `<advance key>_rev` for a reversal).
    pub key: String,
    /// The advance it settles.
    pub advance_key: String,
    /// Refunded, forfeited or reversed.
    pub kind: SettlementKind,
    /// How much, in cents; always more than zero.
    pub amount_cents: i64,
    /// How the money went back; absent for a forfeit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<AdvanceMethod>,
    /// The reference of a card or online refund.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Why it was made.
    pub reason: String,
    /// The register shift it was made in, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
    /// The user who made it.
    pub recorded_by_user_id: String,
    /// That user's name when it was made.
    pub recorded_by_name_snapshot: String,
    /// The user who approved it, when it needed approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by_user_id: Option<String>,
    /// That user's name when they approved it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by_name_snapshot: Option<String>,
    /// When it was made.
    pub recorded_at: BsonDateTime,
    /// Concurrency counter; a settlement is never edited, so it stays 1.
    pub version: i64,
    /// When the row was created.
    pub created_at: BsonDateTime,
    /// When the row last changed.
    pub updated_at: BsonDateTime,
    /// The device that wrote it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_by_device: Option<String>,
}

impl AdvanceSettlementDocument {
    /// The API shape of a stored settlement.
    #[must_use]
    pub fn into_settlement(self) -> AdvanceSettlement {
        AdvanceSettlement {
            id: self
                .id
                .expect("persisted settlement document must have an _id")
                .to_hex(),
            key: self.key,
            advance_key: self.advance_key,
            kind: self.kind,
            amount_cents: self.amount_cents,
            payment_method: self.payment_method,
            reference: self.reference,
            reason: self.reason,
            session_key: self.session_key,
            recorded_by_name_snapshot: self.recorded_by_name_snapshot,
            approved_by_name_snapshot: self.approved_by_name_snapshot,
            recorded_at: self.recorded_at.to_chrono(),
        }
    }
}
