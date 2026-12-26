//! The answers and queries of `/customers/{id}/ledger`.

use crate::domain::billing::InvoiceStatus;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// What the customer owes at a glance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerSummary {
    /// Left to pay on every unpaid bill together.
    pub balance_due_cents: i64,
    /// The part of `balanceDueCents` whose due date has passed.
    pub overdue_cents: i64,
    pub unpaid_bill_count: u64,
    /// The earliest due date (`YYYY-MM-DD`) still to come on an unpaid bill; absent when none is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_due_date: Option<String>,
}

/// One bill and where it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerBill {
    pub invoice_key: String,
    pub invoice_number: String,
    pub created_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    pub status: InvoiceStatus,
    pub is_credit: bool,
    pub is_overdue: bool,
    /// What was sold on it, line by line.
    pub item_names: Vec<String>,
    pub total_cents: i64,
    pub paid_cents: i64,
    /// Taken off by returns; negative when goods worth more were given in exchange.
    pub returned_cents: i64,
    /// Left to pay; 0 for a till sale and a voided bill.
    pub balance_due_cents: i64,
}

/// What happened in one row of the activity list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LedgerActivityKind {
    Bill,
    /// Money taken on a credit bill, or handed back when negative.
    Payment,
    Return,
}

/// One thing that happened, and what the customer owed after it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerActivity {
    pub kind: LedgerActivityKind,
    /// Key of the bill, payment or credit note.
    pub key: String,
    pub invoice_key: String,
    pub invoice_number: String,
    /// Set on a return.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit_note_number: Option<String>,
    /// Set on a payment.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_method: Option<String>,
    pub at: DateTime<Utc>,
    /// The bill or its return was voided, so the row changes nothing.
    pub is_voided: bool,
    /// The bill was sold on credit; a till sale changes nothing either.
    pub is_credit: bool,
    /// What was sold on the bill, or brought back and then given in exchange on the return;
    /// empty on a payment.
    pub item_names: Vec<String>,
    /// The bill's total, the money taken, or the value returned.
    pub amount_cents: i64,
    /// On a return: money handed back, or taken when negative (an exchange for something dearer).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cash_back_cents: Option<i64>,
    /// How much this changed what the customer owes.
    pub effect_cents: i64,
    /// What the customer owed after it. The newest row's equals `balanceDueCents`.
    pub balance_after_cents: i64,
}

/// One payment on any of the customer's bills; negative when money was handed back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerPayment {
    pub key: String,
    pub invoice_key: String,
    pub invoice_number: String,
    pub at: DateTime<Utc>,
    pub payment_method: String,
    pub amount_cents: i64,
    pub recorded_by: String,
}

/// One product or service the customer has kept, over all their bills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerItem {
    /// Absent for a line that is not a catalog product; those are grouped by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub product_key: Option<String>,
    /// As written on the newest bill.
    pub name: String,
    /// Bought less returned.
    pub quantity: i64,
    pub last_unit_price_cents: i64,
    pub last_bought_at: DateTime<Utc>,
    pub last_invoice_key: String,
    pub last_invoice_number: String,
}

/// One page of a ledger list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LedgerPage<T: ToSchema> {
    pub items: Vec<T>,
    pub total: u64,
    pub page: u64,
    pub limit: u64,
}

/// Which bills to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BillView {
    /// Bills with something left to pay, the earliest due first.
    Unpaid,
    /// Every bill, newest first.
    All,
}

/// Query of `GET /customers/{id}/ledger/bills`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LedgerBillsQuery {
    #[param(inline)]
    pub view: BillView,
    /// 1 when left out.
    pub page: Option<u64>,
    /// 20 when left out, at most 200.
    pub limit: Option<u64>,
}

/// Query of the other ledger lists.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LedgerPageQuery {
    /// 1 when left out.
    pub page: Option<u64>,
    /// 20 when left out, at most 200.
    pub limit: Option<u64>,
}
