use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// How the customer handed the money over. An advance is always real money, so there is no
/// credit or split here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdvanceMethod {
    Cash,
    Card,
    Online,
}

impl AdvanceMethod {
    /// The value stored in the database and sent over the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cash => "cash",
            Self::Card => "card",
            Self::Online => "online",
        }
    }

    /// The method named by a stored or wire value, or `None` for anything else.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "cash" => Some(Self::Cash),
            "card" => Some(Self::Card),
            "online" => Some(Self::Online),
            _ => None,
        }
    }
}

/// The kind of job an advance was taken for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdvanceJobKind {
    Repair,
    PrintJob,
}

impl AdvanceJobKind {
    /// The value stored in the database and sent over the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Repair => "repair",
            Self::PrintJob => "print_job",
        }
    }

    /// The kind named by a stored or wire value, or `None` for anything else.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "repair" => Some(Self::Repair),
            "print_job" => Some(Self::PrintJob),
            _ => None,
        }
    }
}

/// What happened to part of an advance after it was received. Applying an advance to a bill is
/// not a settlement: that is a payment row on the invoice (see `modules::advances`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SettlementKind {
    /// Paid back to the customer.
    Refunded,
    /// Kept by the shop as income.
    Forfeited,
    /// The whole advance was entered by mistake and taken back out.
    Reversed,
}

impl SettlementKind {
    /// The value stored in the database and sent over the wire.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Refunded => "refunded",
            Self::Forfeited => "forfeited",
            Self::Reversed => "reversed",
        }
    }

    /// The kind named by a stored or wire value, or `None` for anything else.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "refunded" => Some(Self::Refunded),
            "forfeited" => Some(Self::Forfeited),
            "reversed" => Some(Self::Reversed),
            _ => None,
        }
    }

    /// Whether money leaves the shop (drawer, card or online account) with this settlement.
    #[must_use]
    pub fn pays_money_out(self) -> bool {
        matches!(self, Self::Refunded | Self::Reversed)
    }
}

/// Where an advance stands, worked out on every read from the amounts, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AdvanceStatus {
    /// Nothing has been used or settled yet.
    Held,
    /// Part of it is used or settled; the rest is still held.
    PartlyUsed,
    /// Fully applied to bills (possibly with a refund or forfeit of a rest).
    Used,
    /// Fully paid back to the customer.
    Refunded,
    /// Fully kept by the shop.
    Forfeited,
    /// Entered by mistake and taken back out.
    Reversed,
    /// More was applied than was received. Two offline tills applied it at once; needs a person.
    OverApplied,
}

/// The job an advance was taken for. An advance is for a customer first; the job only tells the
/// counter which advance to offer when that job is billed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceJob {
    /// Repair or print job.
    pub kind: AdvanceJobKind,
    /// The job's key (`rep_...` or `prn_...`).
    pub key: String,
    /// The job's ticket number at the time, for printing.
    pub ticket_number: String,
}

/// An advance as returned to API clients, with its amounts worked out from the payments applied
/// to bills and the settlements made against it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Advance {
    /// The document id (ObjectId hex).
    pub id: String,
    /// The advance's key (`adv_...`).
    pub key: String,
    /// Human-friendly number (`ADV-000001`).
    pub advance_number: String,
    /// The customer who paid.
    pub customer_key: String,
    /// The customer's name when the money was taken.
    pub customer_name_snapshot: String,
    /// The job it was taken for, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job: Option<AdvanceJob>,
    /// What was received, in cents.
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
    /// Who took it.
    pub received_by_name_snapshot: String,
    /// When the customer paid; this is the time printed on bills.
    pub received_at: DateTime<Utc>,
    /// Applied to bills that are not voided, in cents.
    pub applied_cents: i64,
    /// Paid back to the customer, in cents.
    pub refunded_cents: i64,
    /// Kept by the shop, in cents.
    pub forfeited_cents: i64,
    /// Taken back out as an entry made by mistake, in cents.
    pub reversed_cents: i64,
    /// Still held, in cents. Negative only when `status` is `over_applied`.
    pub remaining_cents: i64,
    /// Where it stands.
    pub status: AdvanceStatus,
    /// Concurrency version.
    pub version: i64,
    /// When the row was created.
    pub created_at: DateTime<Utc>,
}

/// A refund, forfeit or reversal of part of an advance, as returned to API clients.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceSettlement {
    /// The document id (ObjectId hex).
    pub id: String,
    /// The settlement's key (`ads_...`).
    pub key: String,
    /// The advance it settles.
    pub advance_key: String,
    /// Refunded, forfeited or reversed.
    pub kind: SettlementKind,
    /// How much, in cents.
    pub amount_cents: i64,
    /// How the money went back; absent for a forfeit, which moves none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<AdvanceMethod>,
    /// The reference of a card or online refund.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    /// Why; always present.
    pub reason: String,
    /// The register shift it was made in, when there was one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
    /// Who made it.
    pub recorded_by_name_snapshot: String,
    /// Who approved it, when it needed approval.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by_name_snapshot: Option<String>,
    /// When it was made.
    pub recorded_at: DateTime<Utc>,
}

/// What one shift took in and paid back as advances by one payment method, for the Z-report.
/// A forfeit moves no money and is not counted.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceMethodTotals {
    /// How the money was paid.
    pub method: AdvanceMethod,
    /// How many advances were taken by this method.
    pub count: u64,
    /// Money taken in, in cents.
    pub received_cents: i64,
    /// Money paid back (refunds and reversals), in cents.
    pub refunded_cents: i64,
}
