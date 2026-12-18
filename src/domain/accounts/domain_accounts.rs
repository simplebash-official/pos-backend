use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// What moved through an account since its opening day. A line that cannot happen to this kind of
/// account (card sales into the bank) is zero.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountActivity {
    /// Customer payments received by card or online.
    pub sales_cents: i64,
    /// Customer refunds paid back by card or online.
    pub refunds_cents: i64,
    /// Customer advances taken in by card or online.
    pub advances_cents: i64,
    /// Customer advances paid back by card or online.
    pub advance_refunds_cents: i64,
    /// Other income received here (not a sale).
    pub income_cents: i64,
    /// Costs paid from here.
    pub expenses_cents: i64,
    /// Cash taken from the drawer to the bank.
    pub deposits_cents: i64,
    /// Cash brought from the bank to the drawer.
    pub withdrawals_cents: i64,
}

/// One of the shop's money accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AccountKind {
    Drawer,
    Bank,
    Card,
    Online,
}

impl AccountKind {
    #[must_use]
    /// The name this value has on the wire and in storage.
    pub fn as_str(&self) -> &'static str {
        match self {
            AccountKind::Drawer => "drawer",
            AccountKind::Bank => "bank",
            AccountKind::Card => "card",
            AccountKind::Online => "online",
        }
    }

    #[must_use]
    /// Reads a wire name; `None` when it names no variant.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "drawer" => Some(AccountKind::Drawer),
            "bank" => Some(AccountKind::Bank),
            "card" => Some(AccountKind::Card),
            "online" => Some(AccountKind::Online),
            _ => None,
        }
    }
}

/// One account with its balance. The bank, card and online accounts have no balance until an opening balance is set.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountSummary {
    pub kind: AccountKind,
    /// Where the account started; absent for the drawer and for an account not set up yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_balance_cents: Option<i64>,
    /// `YYYY-MM-DD`: activity from this day on counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub as_of_date: Option<String>,
    /// What the account holds now; absent until an opening balance is set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_cents: Option<i64>,
    /// Absent for the drawer and for an account not set up yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<AccountActivity>,
}

/// Every account, drawer first.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccountsResponse {
    pub accounts: Vec<AccountSummary>,
}

/// Body for `PUT /accounts/{kind}/opening`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SetAccountOpeningRequest {
    /// What the account held on `asOfDate`; may be negative for an overdraft.
    pub opening_balance_cents: i64,
    /// `YYYY-MM-DD`, today or earlier.
    pub as_of_date: String,
}
