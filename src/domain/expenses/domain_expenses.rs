use crate::domain::cash_categories::ReportGroup;
use crate::domain::sessions::CashMovementType;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Body for `POST /expenses/{key}/payments`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateExpensePaymentRequest {
    pub amount_cents: i64,
    /// `cash`, `bank`, `card` or `online`.
    pub paid_from: PaidFrom,
    /// `YYYY-MM-DD`.
    pub paid_on: String,
    pub reference_no: Option<String>,
    pub note: Option<String>,
    /// Set to pay a rent or bill whose month another payment already covers.
    #[serde(default)]
    pub confirm_duplicate: bool,
}

/// Body for `PUT /expenses/{key}`: the whole of what an expense says, so a field left out is
/// cleared. What has been paid is changed on the payments, not here.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateExpenseRequest {
    /// `YYYY-MM-DD`.
    pub expense_date: String,
    pub category_key: String,
    /// Required under the same rule as when the expense is entered.
    pub item_description: Option<String>,
    pub payee_key: Option<String>,
    pub payee_name: Option<String>,
    /// Never less than what is already paid.
    pub amount_cents: i64,
    /// `YYYY-MM-DD`; only while something is still owed.
    pub due_date: Option<String>,
    pub reference_no: Option<String>,
    pub note: Option<String>,
    /// Set to move a rent or bill to a month another payment already covers.
    #[serde(default)]
    pub confirm_duplicate: bool,
}

/// Body for `PUT /expenses/{key}/payments/{paymentKey}`: the whole of what a payment says.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateExpensePaymentRequest {
    pub amount_cents: i64,
    /// `cash`, `bank`, `card` or `online`.
    pub paid_from: PaidFrom,
    /// `YYYY-MM-DD`.
    pub paid_on: String,
    pub reference_no: Option<String>,
    pub note: Option<String>,
}

/// Body for deleting an expense or a payment: why it is being removed.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemoveExpenseRequest {
    pub reason: String,
}

/// Answer to deleting an expense: which one is gone.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RemovedExpense {
    pub key: String,
    /// `EXP-000001`; the number is retired, never given to another expense.
    pub number: String,
}

/// Body for `POST /expenses`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateExpenseRequest {
    /// `YYYY-MM-DD`.
    pub expense_date: String,
    pub category_key: String,
    /// What the money was spent on, at most 100 letters. Required unless the category is a
    /// supplier payment or counts as stock purchases.
    pub item_description: Option<String>,
    pub payee_key: Option<String>,
    pub payee_name: Option<String>,
    pub amount_cents: i64,
    /// `cash`, `bank`, `card`, `online` (paid now, in full) or `unpaid` (a bill to pay later).
    pub paid_from: PaidFrom,
    /// `YYYY-MM-DD`; only for an unpaid bill.
    pub due_date: Option<String>,
    pub reference_no: Option<String>,
    pub note: Option<String>,
    /// For a supplier payment paid on entry: the supplier receipts (invoices) it pays, and how
    /// much of it each.
    #[serde(default)]
    pub settlements: Vec<crate::domain::purchase_receipts::ReceiptSettlementRequest>,
    /// Set to record a rent or bill cost for a month that is already paid.
    #[serde(default)]
    pub confirm_duplicate: bool,
}

/// A ledger expense with its payments.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseDetail {
    pub expense: ExpenseRow,
    pub payments: Vec<ExpensePayment>,
    /// Keys of the payments that paid supplier receipts: their amount cannot be changed and they
    /// cannot be deleted.
    pub settled_payment_keys: Vec<String>,
}

/// Query for `GET /expenses`.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct ExpenseListQuery {
    pub search: Option<String>,
    pub category_key: Option<String>,
    pub payee_key: Option<String>,
    /// `unpaid` (anything with a balance), `overdue` or `paid`.
    pub status: Option<String>,
    /// `ledger` or `drawer`.
    pub source: Option<String>,
    /// `YYYY-MM-DD`, inclusive.
    pub from: Option<String>,
    pub to: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
}

/// A page of the combined list.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseListResponse {
    pub expenses: Vec<ExpenseRow>,
    pub total: u64,
    pub page: u64,
    pub limit: u64,
    pub total_pages: u64,
}

/// One payment against an expense.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpensePayment {
    pub id: String,
    pub key: String,
    pub expense_key: String,
    pub amount_cents: i64,
    pub paid_from: PaidFrom,
    /// The day the money left (`YYYY-MM-DD`).
    pub paid_on: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub recorded_by_name_snapshot: String,
    /// The version to send back as `If-Match` when editing or deleting the payment.
    pub version: i64,
    pub created_at: DateTime<Utc>,
}

/// A cost, as one row of the list: either a ledger expense or a drawer payment.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseRow {
    /// The expense key, or the cash movement key for a drawer row.
    pub key: String,
    pub source: ExpenseSource,
    /// `EXP-000001` or the voucher number `CSH-000001`.
    pub number: String,
    /// `YYYY-MM-DD`; for a drawer row the day it was recorded (UTC).
    pub date: String,
    pub category_key: String,
    pub category_name: String,
    pub report_group: ReportGroup,
    /// What the money was spent on. Absent on drawer rows, and on ledger rows that never named it
    /// (stock and supplier payments, and expenses entered before it was asked).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item_description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payee_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payee_name: Option<String>,
    pub amount_cents: i64,
    pub paid_cents: i64,
    pub balance_cents: i64,
    pub status: ExpenseStatus,
    /// Where it was paid from; `unpaid` while nothing has been paid, and the last payment's
    /// account once part-paid or paid.
    pub paid_from: PaidFrom,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub due_date: Option<String>,
    /// First day of the period a drawer payment covers (rent, bills, pay), when it names one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_start: Option<String>,
    /// Not paid in full and past its due date.
    pub is_overdue: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// For a drawer row, the kind of cash movement it is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub movement_type: Option<CashMovementType>,
    pub recorded_by_name_snapshot: String,
    /// The version to send back as `If-Match` when editing or deleting a ledger expense; a drawer
    /// row is a cash movement and has none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<i64>,
    pub created_at: DateTime<Utc>,
}

/// Whether a row of the list came from the ledger or from the drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpenseSource {
    Ledger,
    Drawer,
}

/// Headline figures for the Expenses page.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExpenseStats {
    /// Everything spent this month (UTC), whatever it was paid from.
    pub this_month_cents: i64,
    /// Of that, paid from the drawer.
    pub this_month_drawer_cents: i64,
    /// Still owed on bills, all months.
    pub unpaid_cents: i64,
    pub unpaid_count: u64,
    /// Of the unpaid, past their due date.
    pub overdue_cents: i64,
    pub overdue_count: u64,
}

/// How much of an expense has been paid. Worked out from its payments, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ExpenseStatus {
    Unpaid,
    PartPaid,
    Paid,
}

impl ExpenseStatus {
    #[must_use]
    /// The status of an expense of `amount_cents` of which `paid_cents` is paid.
    pub fn of(amount_cents: i64, paid_cents: i64) -> Self {
        if paid_cents <= 0 {
            ExpenseStatus::Unpaid
        } else if paid_cents < amount_cents {
            ExpenseStatus::PartPaid
        } else {
            ExpenseStatus::Paid
        }
    }
}

/// Where the money for an expense or a payment comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PaidFrom {
    /// The cash drawer. Never entered here: a drawer payment is a cash movement.
    Drawer,
    /// Cash that did not come from the drawer. No account balance is kept for it.
    Cash,
    Bank,
    Card,
    Online,
    /// Entered as a bill still to be paid.
    Unpaid,
}

impl PaidFrom {
    #[must_use]
    /// The name this value has on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            PaidFrom::Drawer => "drawer",
            PaidFrom::Cash => "cash",
            PaidFrom::Bank => "bank",
            PaidFrom::Card => "card",
            PaidFrom::Online => "online",
            PaidFrom::Unpaid => "unpaid",
        }
    }

    #[must_use]
    /// Reads a wire name; `None` when it names no variant.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "drawer" => Some(PaidFrom::Drawer),
            "cash" => Some(PaidFrom::Cash),
            "bank" => Some(PaidFrom::Bank),
            "card" => Some(PaidFrom::Card),
            "online" => Some(PaidFrom::Online),
            "unpaid" => Some(PaidFrom::Unpaid),
            _ => None,
        }
    }

    /// Whether the expense ledger can record a payment made this way. Drawer cash is a cash
    /// movement instead, and `Unpaid` is no payment.
    #[must_use]
    pub fn pays_ledger(self) -> bool {
        match self {
            PaidFrom::Cash | PaidFrom::Bank | PaidFrom::Card | PaidFrom::Online => true,
            PaidFrom::Drawer | PaidFrom::Unpaid => false,
        }
    }
}
