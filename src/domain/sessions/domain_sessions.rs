use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Direction of a movement as far as the drawer's expected cash is concerned.
/// A cash drop is `Neutral` for profit reports but still lowers the drawer, which
/// the session totals track in their own `total_cash_drops_cents` bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CashDirection {
    Out,
    In,
    Neutral,
}

impl CashDirection {
    #[must_use]
    /// The name this value has on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            CashDirection::Out => "out",
            CashDirection::In => "in",
            CashDirection::Neutral => "neutral",
        }
    }

    #[must_use]
    /// Reads a wire name; `None` when it names no variant.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "out" => Some(CashDirection::Out),
            "in" => Some(CashDirection::In),
            "neutral" => Some(CashDirection::Neutral),
            _ => None,
        }
    }
}

/// A recorded movement of cash into or out of the drawer.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CashMovement {
    pub id: String,
    pub key: String,
    pub movement_number: String,
    pub movement_type: CashMovementType,
    pub direction: CashDirection,
    pub amount_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_key: Option<String>,
    pub terminal_id: String,
    pub category_key: String,
    /// Live name of the category, so a rename shows on old movements.
    pub category_name: String,
    /// A one-off label typed instead of saving a new category; the row then points at the type's "Other".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_label: Option<String>,
    /// `sup_…`, `emp_…` or `pye_…` key from the payee directory, when the payee is a saved one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payee_key: Option<String>,
    /// Who was paid, withdrew or handed over the cash, as written on the voucher.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payee_name: Option<String>,
    /// First day of the period a rent, bill or salary covers (`YYYY-MM-DD`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_start: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub period_end: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_no: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub recorded_by_user_id: String,
    pub recorded_by_name_snapshot: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by_user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approved_by_name_snapshot: Option<String>,
    /// Why a manager let a payout go over the cash in the drawer, or why a movement was reversed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub approval_reason: Option<String>,
    /// Set on a reversal: the movement it cancels. A reversal moves the drawer the opposite way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverses_key: Option<String>,
    /// Set when a reversal of this movement exists. Worked out when read, never stored on this row.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reversed_by_key: Option<String>,
    /// Until when the person who recorded this can undo it without a manager. Absent for a reversal,
    /// a no-sale open, or a movement that is already reversed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_until: Option<DateTime<Utc>>,
    pub recorded_late: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub original_variance_session_key: Option<String>,
    /// The supplier receipt this movement was recorded with, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub version: i64,
}

/// Query parameters for listing cash movements.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct CashMovementListQuery {
    pub session_key: Option<String>,
    pub terminal_id: Option<String>,
    pub movement_type: Option<String>,
    pub category_key: Option<String>,
    /// The category plus everything merged into it; filled in by the service from `category_key`.
    #[serde(skip)]
    #[param(ignore)]
    pub category_keys: Option<Vec<String>>,
    pub payee_key: Option<String>,
    pub recorded_late: Option<bool>,
    /// First shop day (`YYYY-MM-DD`).
    pub from: Option<String>,
    /// Last shop day (`YYYY-MM-DD`), included.
    pub to: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
}

/// Paginated list of cash movements.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CashMovementListResponse {
    pub movements: Vec<CashMovement>,
    pub total: u64,
    pub page: u64,
    pub limit: u64,
    pub total_pages: u64,
}

/// What a drawer cash event is. The type decides which fields the form asks for
/// and which way the cash moves (`direction`); the category refines the purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CashMovementType {
    /// Small daily spends (tea, fuel, stationery).
    PettyExpense,
    /// Things the shop uses up (printer cartridges, paper, ink, packing and cleaning items).
    ShopSupplies,
    /// Shop rent, utilities, licences and instalments.
    RentAndBills,
    /// Salary, advances, bonus and statutory remittances.
    StaffPayment,
    /// Stock and supplier dues paid in cash.
    SupplierPayment,
    /// Owner drawings: equity, never an expense.
    OwnerWithdrawal,
    /// Float, capital or a bank withdrawal put into the drawer.
    AddCash,
    /// Excess cash moved to the safe or the bank.
    CashDrop,
    /// Drawer opened without a sale (audit trail only, no amount).
    NoSale,
}

impl CashMovementType {
    /// Every kind, in the order the drawer's picker shows them.
    pub const ALL: [CashMovementType; 9] = [
        CashMovementType::PettyExpense,
        CashMovementType::ShopSupplies,
        CashMovementType::RentAndBills,
        CashMovementType::StaffPayment,
        CashMovementType::SupplierPayment,
        CashMovementType::OwnerWithdrawal,
        CashMovementType::AddCash,
        CashMovementType::CashDrop,
        CashMovementType::NoSale,
    ];

    #[must_use]
    /// The name this value has on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            CashMovementType::PettyExpense => "petty_expense",
            CashMovementType::ShopSupplies => "shop_supplies",
            CashMovementType::RentAndBills => "rent_and_bills",
            CashMovementType::StaffPayment => "staff_payment",
            CashMovementType::SupplierPayment => "supplier_payment",
            CashMovementType::OwnerWithdrawal => "owner_withdrawal",
            CashMovementType::AddCash => "add_cash",
            CashMovementType::CashDrop => "cash_drop",
            CashMovementType::NoSale => "no_sale",
        }
    }

    #[must_use]
    /// Reads a wire name; `None` when it names no variant.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "petty_expense" => Some(CashMovementType::PettyExpense),
            "shop_supplies" => Some(CashMovementType::ShopSupplies),
            "rent_and_bills" => Some(CashMovementType::RentAndBills),
            "staff_payment" => Some(CashMovementType::StaffPayment),
            "supplier_payment" => Some(CashMovementType::SupplierPayment),
            "owner_withdrawal" => Some(CashMovementType::OwnerWithdrawal),
            "add_cash" => Some(CashMovementType::AddCash),
            "cash_drop" => Some(CashMovementType::CashDrop),
            "no_sale" => Some(CashMovementType::NoSale),
            _ => None,
        }
    }

    /// Which way cash moves, stored on every row so reports total cash in and
    /// out without parsing type names.
    #[must_use]
    pub fn direction(&self) -> CashDirection {
        match self {
            CashMovementType::PettyExpense
            | CashMovementType::ShopSupplies
            | CashMovementType::RentAndBills
            | CashMovementType::StaffPayment
            | CashMovementType::SupplierPayment
            | CashMovementType::OwnerWithdrawal => CashDirection::Out,
            CashMovementType::AddCash => CashDirection::In,
            CashMovementType::CashDrop | CashMovementType::NoSale => CashDirection::Neutral,
        }
    }
}

impl CashMovementType {
    /// Whether the payment takes cash out of the drawer: every payout and a cash drop.
    #[must_use]
    pub fn takes_cash_out(&self) -> bool {
        self.direction() == CashDirection::Out || *self == CashMovementType::CashDrop
    }

    /// How the movement changes the cash in the drawer: added cash raises it, a payout or drop lowers it.
    #[must_use]
    pub fn drawer_delta_cents(&self, amount_cents: i64) -> i64 {
        match self {
            CashMovementType::AddCash => amount_cents,
            _ if self.takes_cash_out() => -amount_cents,
            _ => 0,
        }
    }

    /// A payout bigger than the cash the drawer holds.
    #[must_use]
    pub fn is_over_drawer(&self, amount_cents: i64, cash_in_drawer_cents: i64) -> bool {
        self.takes_cash_out() && amount_cents > cash_in_drawer_cents
    }

    /// Whether a manager or owner PIN is needed: always for owner drawings and staff pay, above the
    /// category's own limit or the shop-wide one (cash leaving the drawer only), and to go over the drawer.
    #[must_use]
    pub fn needs_manager_pin(
        &self,
        amount_cents: i64,
        category_limit_cents: Option<i64>,
        shop_limit_cents: Option<i64>,
        over_drawer: bool,
    ) -> bool {
        let shop_limit = if self.takes_cash_out() {
            shop_limit_cents
        } else {
            None
        };
        over_drawer
            || matches!(
                self,
                CashMovementType::OwnerWithdrawal | CashMovementType::StaffPayment
            )
            || [category_limit_cents, shop_limit]
                .into_iter()
                .flatten()
                .any(|limit| amount_cents > limit)
    }
}

/// Body for `POST /billing/sessions/{key}/close`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CloseSessionRequest {
    pub counted_cash_cents: i64,
    pub closing_denominations: Option<serde_json::Value>,
    pub closing_float_cents: i64,
    pub cash_drop_to_safe_cents: Option<i64>,
    pub closing_note: Option<String>,
    pub variance_reason: Option<String>,
    pub manager_pin: Option<String>,
}

/// Body for `POST /billing/sessions/{key}/convert-variance`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConvertVarianceRequest {
    pub reason: String,
    pub recipient: String,
    pub manager_pin: Option<String>,
}

/// Body for `POST /billing/cash-movements`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct CreateCashMovementRequest {
    pub movement_type: CashMovementType,
    /// Zero for `no_sale`, greater than zero for every other type.
    pub amount_cents: i64,
    /// The open shift this belongs to. Absent only for cash taken out between shifts, which the
    /// drawer ledger carries into the next shift's opening count.
    pub session_key: Option<String>,
    pub terminal_id: String,
    pub category_key: String,
    pub custom_label: Option<String>,
    pub payee_key: Option<String>,
    pub payee_name: Option<String>,
    pub period_start: Option<String>,
    pub period_end: Option<String>,
    pub reference_no: Option<String>,
    pub note: Option<String>,
    pub manager_pin: Option<String>,
    /// Why a payout bigger than the cash in the drawer is allowed; required together with a manager PIN in that case.
    pub override_reason: Option<String>,
    /// Set to record a rent or bill payment for a month that is already paid.
    #[serde(default)]
    pub confirm_duplicate: bool,
    /// For a supplier payment: the supplier receipts (invoices) this payment pays, and how much
    /// of it each. What is not allocated stays on the supplier's account.
    #[serde(default)]
    pub settlements: Vec<crate::domain::purchase_receipts::ReceiptSettlementRequest>,
}

/// The notes and coins the drawer is counted in, largest first. `id` is the rupee value, which is
/// also the key of a stored denomination count.
pub const DENOMINATION_RUPEES: [i64; 10] = [5000, 1000, 500, 100, 50, 20, 10, 5, 2, 1];

/// Persistent ledger of cash surviving across shifts, one per user (the shift owner).
/// Current balance of a cash drawer (`drawer_state`).
///
/// Keyed by `user_key`: `"shop"` in [`crate::domain::settings::ShiftMode::SharedShop`] mode, or
/// the user's id in [`crate::domain::settings::ShiftMode::Personal`] mode.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DrawerState {
    pub user_key: String,
    pub current_balance_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_session_key: Option<String>,
    pub last_closing_float_cents: i64,
    pub updated_at: DateTime<Utc>,
}

// Request and Response DTOs

/// Body for `POST /billing/sessions/open`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct OpenSessionRequest {
    pub terminal_id: String,
    pub opening_float_cents: i64,
    pub opening_denominations: Option<serde_json::Value>,
    pub opening_note: Option<String>,
    pub discrepancy_reason: Option<String>,
    pub manager_pin: Option<String>,
}

/// A register shift session record.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RegisterSession {
    pub id: String,
    pub key: String,
    pub session_number: String,
    pub terminal_id: String,
    pub cashier_id: String,
    pub cashier_name_snapshot: String,
    pub status: SessionStatus,
    pub opened_at: DateTime<Utc>,
    pub opening_float_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_denominations: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_note: Option<String>,
    pub opening_discrepancy_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_discrepancy_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_approved_by_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_approved_by_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closing_cashier_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closing_cashier_name_snapshot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_cash_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counted_cash_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cash_variance_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closing_denominations: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closing_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closing_float_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cash_drop_to_safe_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variance_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variance_approved_by_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variance_approved_by_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reopened_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reopened_by_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reopened_by_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reopened_reason: Option<String>,
    pub total_cash_sales_cents: i64,
    pub total_card_sales_cents: i64,
    pub total_online_sales_cents: i64,
    pub total_credit_sales_cents: i64,
    /// Money taken this shift against bills already made. It is inside the cash, card and online
    /// totals, and the bill was counted as a sale when it was made, so sales are those totals plus
    /// credit, less this. Worked out on every read, never stored.
    pub credit_repayments_cents: i64,
    pub total_cash_refunds_cents: i64,
    pub total_cash_advances_cents: i64,
    pub total_cash_advance_refunds_cents: i64,
    pub total_pay_in_cents: i64,
    pub total_pay_out_cents: i64,
    pub total_owner_withdrawals_cents: i64,
    pub total_cash_drops_cents: i64,
    pub has_late_movements: bool,
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Body for `POST /billing/sessions/{key}/reopen`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReopenSessionRequest {
    pub reason: String,
}

/// Body for `POST /sessions/movements/{key}/reverse`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReverseCashMovementRequest {
    /// Required once the undo window has passed; optional inside it.
    pub reason: Option<String>,
}

/// Query parameters for listing sessions.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct SessionListQuery {
    pub search: Option<String>,
    pub terminal_id: Option<String>,
    pub cashier_id: Option<String>,
    pub status: Option<String>,
    /// First shop day (`YYYY-MM-DD`).
    pub from: Option<String>,
    /// Last shop day (`YYYY-MM-DD`), included.
    pub to: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
}

/// Paginated list of register sessions.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SessionListResponse {
    pub sessions: Vec<RegisterSession>,
    pub total: u64,
    pub page: u64,
    pub limit: u64,
    pub total_pages: u64,
}

/// Active register shifts across all open statuses plus the shop's total drawer balance.
/// Used by Settings before switching between Personal and Shared Shop shift modes.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ActiveSessionsSummaryResponse {
    pub active_sessions: Vec<RegisterSession>,
    pub drawer_balance_total_cents: i64,
}

/// Status of a cash register session / shift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Open,
    Closing,
    Closed,
    Reopened,
}

impl SessionStatus {
    #[must_use]
    /// The name this value has on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            SessionStatus::Open => "open",
            SessionStatus::Closing => "closing",
            SessionStatus::Closed => "closed",
            SessionStatus::Reopened => "reopened",
        }
    }

    #[must_use]
    /// Reads a wire name; `None` when it names no variant.
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "open" => Some(SessionStatus::Open),
            "closing" => Some(SessionStatus::Closing),
            "closed" => Some(SessionStatus::Closed),
            "reopened" => Some(SessionStatus::Reopened),
            _ => None,
        }
    }
}

/// Body for `POST /auth/set-pin`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetPinRequest {
    pub pin: String,
    pub target_user_id: Option<String>,
}

/// Body for `POST /billing/sessions/{key}/blind-count`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SubmitBlindCountRequest {
    pub counted_cash_cents: i64,
    pub closing_denominations: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// Drawer rules: the one copy, used by the cash movement save, the shift open/close save and the
// live calculations (`modules::calc::cash`). Integer cents, no I/O.
// ---------------------------------------------------------------------------
/// Small variance (Rs 5.00) a cashier can close a shift with on a note alone.
pub const VARIANCE_TOLERANCE_CENTS: i64 = 500;

/// Body for `POST /auth/verify-pin`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifyPinRequest {
    pub pin: String,
    pub required_role: Option<String>,
}

/// Response for `POST /auth/verify-pin`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct VerifyPinResponse {
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

/// Cash reconciliation summary for Z-Report.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ZReportCashReconciliation {
    pub opening_float_cents: i64,
    pub cash_sales_cents: i64,
    pub pay_in_cents: i64,
    pub pay_out_cents: i64,
    pub cash_refunds_cents: i64,
    /// Cash taken in as customer advances.
    pub cash_advances_cents: i64,
    /// Cash paid back out as refunded advances.
    pub cash_advance_refunds_cents: i64,
    pub owner_withdrawals_cents: i64,
    pub cash_drops_cents: i64,
    pub expected_cash_cents: i64,
    pub counted_cash_cents: i64,
    pub variance_cents: i64,
    pub closing_float_cents: i64,
    pub safe_deposit_cents: i64,
}

/// What one shift took in or paid out under one category, for the Z-report. A reversed movement and its
/// reversal cancel out and are not counted.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ZReportMovementGroup {
    pub movement_type: CashMovementType,
    pub direction: CashDirection,
    pub category_name: String,
    pub count: u64,
    pub total_cents: i64,
}

/// One payment method breakdown row in the Z-Report.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ZReportPaymentMethodSummary {
    pub method: String,
    pub count: u64,
    pub total_cents: i64,
}

/// Full Z-Report (End-of-Session Summary).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ZReportResponse {
    pub session: RegisterSession,
    pub gross_sales_cents: i64,
    pub returns_cents: i64,
    pub net_sales_cents: i64,
    pub discount_cents: i64,
    pub total_invoices_count: u64,
    pub payment_methods: Vec<ZReportPaymentMethodSummary>,
    pub cash_movements: Vec<CashMovement>,
    /// The shift's drawer movements totalled by kind and category, in the order the kinds are picked.
    pub movement_summary: Vec<ZReportMovementGroup>,
    /// The shift's customer advances by payment method; advance money is not sales.
    pub advances: Vec<crate::domain::advances::AdvanceMethodTotals>,
    pub cash_reconciliation: ZReportCashReconciliation,
    pub generated_at: DateTime<Utc>,
}
