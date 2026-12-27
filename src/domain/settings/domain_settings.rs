use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// The design currently selected for a document type.
pub struct CurrentDocumentDesign {
    pub template_ref: String,
    pub title: String,
    pub version: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
/// One setting a document design offers.
pub struct DesignOption {
    /// Key inside the print payload's `options` object.
    pub key: String,
    pub r#type: DesignOptionType,
    pub label: String,
    /// A bool for `toggle`, a choice value for `select`, `#RRGGBB` for
    /// `color`, text for `text`. Declared by the design itself.
    pub default: serde_json::Value,
    /// Present (and non-empty) for `select` only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub choices: Option<Vec<DesignOptionChoice>>,
    /// Present for `text` only (1-200).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
/// One value a document design option can take.
pub struct DesignOptionChoice {
    pub value: String,
    pub label: String,
}

/// Control a design declares for the shop to adjust (`x-options` in its
/// schema), e.g. a signature-box toggle or an accent colour.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DesignOptionType {
    Toggle,
    Select,
    Color,
    Text,
}

/// `design` query parameter of the document endpoints.
#[derive(Debug, Clone, Copy, serde::Deserialize, utoipa::ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum DocumentDesignChoice {
    /// The stored PDF, exactly as first printed.
    Original,
    /// The design in force now (rendered if not yet stored for it).
    Current,
}

/// One design in a document kind's dropdown: the latest published version of
/// a design family.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDesignFamily {
    /// The design family's stable id — what a shop stores. For a bundled
    /// design it is the template's own `doc_temp_...` name.
    pub family: String,
    /// The label to show (the template's schema title).
    pub title: String,
    /// Latest published version of the family.
    pub version: i64,
    /// True for the kind's built-in "standard design".
    pub is_default: bool,
    /// Controls the design offers; empty when it has none.
    pub options: Vec<DesignOption>,
}

/// Answer of the design status endpoints: what a stored document was printed
/// with versus what would print now.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentDesignStatus {
    pub stored: Option<StoredDocumentDesign>,
    pub current: CurrentDocumentDesign,
    /// True when a stored document exists and was printed with another design.
    pub differs: bool,
}

/// A kind of printed document and the designs a shop can pick for it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentKindSettings {
    /// `a4-invoice`, `thermal-receipt`, `credit-note` or `quotation`.
    pub kind: String,
    pub label: String,
    /// The family the shop chose, or `null` for the standard design.
    pub selected: Option<String>,
    /// The family prints use right now. `null` when `selected` is no longer
    /// offered: printing this kind fails (422 `TEMPLATE_UNAVAILABLE`) until a
    /// design is chosen.
    pub effective: Option<String>,
    /// The standard design first, then the rest by title.
    pub families: Vec<DocumentDesignFamily>,
    /// The option values in force per family offered here that declares
    /// options (`family -> key -> value`): what the shop saved, else the
    /// design's declared defaults.
    pub option_values: HashMap<String, HashMap<String, serde_json::Value>>,
}

/// The shop's document designs, one entry per kind.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DocumentTemplatesResponse {
    pub kinds: Vec<DocumentKindSettings>,
}

/// The shop profile configuration returned to clients.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ShopProfileResponse {
    pub id: String,
    pub version: i64,
    pub legal_name: String,
    pub trading_name: String,
    pub address_lines: Vec<String>,
    pub primary_phone: String,
    pub secondary_phone: String,
    pub email: String,
    pub website: String,
    pub business_reg_no: String,
    pub logo_base64: String,
    pub bank_name: String,
    pub bank_branch: String,
    pub account_name: String,
    pub account_number: String,
    pub default_warranty_text: String,
    pub default_footer_text: String,
    pub receipt_footer_text: String,
    /// Terms printed on the receipt given when a repair or print job is received; empty prints none.
    pub job_receipt_terms_text: String,
    /// Days after which the shop is no longer responsible for an uncollected job; none prints no warning.
    pub uncollected_after_days: Option<i64>,
    /// The owner's daily sales target in cents, shown on the dashboard; none when not set.
    pub daily_sales_goal_cents: Option<i64>,
    #[serde(rename = "allowSharedUserSessions")]
    pub allow_shared_user_sessions: bool,
    #[serde(rename = "allowStaffMultiDeviceSessions")]
    pub allow_staff_multi_device_sessions: bool,
    /// Whether invoices and receipts list the customer's other unpaid bills.
    pub print_outstanding_bills: bool,
}

/// How active register sessions and cash drawers are scoped within a shop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftMode {
    /// Each staff/manager/admin opens their own shift and owns their own drawer balance.
    Personal,
    /// One shared shop shift and one `"shop"` drawer shared across all logged-in staff/devices.
    SharedShop,
}

impl ShiftMode {
    /// Converts the persisted `allow_shared_user_sessions` flag into an explicit [`ShiftMode`].
    #[must_use]
    pub const fn from_allow_shared(allow_shared_user_sessions: bool) -> Self {
        if allow_shared_user_sessions {
            Self::SharedShop
        } else {
            Self::Personal
        }
    }

    /// Converts this mode back into the persisted `allow_shared_user_sessions` flag.
    #[must_use]
    pub const fn as_allow_shared(self) -> bool {
        matches!(self, Self::SharedShop)
    }
}

/// Whether staff with an open Personal shift may sign in from multiple terminals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaffDevicePolicy {
    /// Staff with an open Personal shift are restricted to that shift's terminal.
    SingleDeviceWhileShiftOpen,
    /// Staff with an open Personal shift may log in and share that shift from multiple terminals.
    AllowMultipleDevices,
}

impl StaffDevicePolicy {
    /// Converts the persisted `allow_staff_multi_device_sessions` flag into [`StaffDevicePolicy`].
    #[must_use]
    pub const fn from_allow_multi_device(allow_staff_multi_device_sessions: bool) -> Self {
        if allow_staff_multi_device_sessions {
            Self::AllowMultipleDevices
        } else {
            Self::SingleDeviceWhileShiftOpen
        }
    }

    /// Converts this policy back into the persisted `allow_staff_multi_device_sessions` flag.
    #[must_use]
    pub const fn as_allow_multi_device(self) -> bool {
        matches!(self, Self::AllowMultipleDevices)
    }
}

/// Combined register shift and staff multi-device policy resolved from shop profile settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShiftPolicy {
    /// How register shifts and cash drawers are scoped.
    pub mode: ShiftMode,
    /// Whether staff can sign in on multiple devices while a Personal shift is open.
    pub staff_device: StaffDevicePolicy,
}

impl ShiftPolicy {
    /// Builds a [`ShiftPolicy`] from persisted shop profile flags.
    #[must_use]
    pub const fn from_persisted(
        allow_shared_user_sessions: bool,
        allow_staff_multi_device_sessions: bool,
    ) -> Self {
        Self {
            mode: ShiftMode::from_allow_shared(allow_shared_user_sessions),
            staff_device: StaffDevicePolicy::from_allow_multi_device(
                allow_staff_multi_device_sessions,
            ),
        }
    }

    /// Returns `true` when staff can access an active shift from multiple devices.
    #[must_use]
    pub const fn allows_staff_multi_device(self) -> bool {
        matches!(self.mode, ShiftMode::SharedShop)
            || matches!(self.staff_device, StaffDevicePolicy::AllowMultipleDevices)
    }
}

/// Which design printed a stored document.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StoredDocumentDesign {
    /// The template name it was rendered with; `null` for a document stored
    /// before designs were recorded.
    pub template_ref: Option<String>,
    pub title: Option<String>,
    pub version: Option<i64>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Request payload to change the shop's designs. Only what is present
/// changes: `selections` maps a kind to a family (`null` returns the kind to
/// the standard design); `options` replaces the given values of a family.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDocumentTemplatesRequest {
    pub selections: HashMap<String, Option<String>>,
    pub options: HashMap<String, HashMap<String, serde_json::Value>>,
}

/// Request payload to update the shop profile.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct UpdateShopProfileRequest {
    pub legal_name: Option<String>,
    pub trading_name: Option<String>,
    pub address_lines: Option<Vec<String>>,
    pub primary_phone: Option<String>,
    pub secondary_phone: Option<String>,
    pub email: Option<String>,
    pub website: Option<String>,
    pub business_reg_no: Option<String>,
    pub logo_base64: Option<String>,
    pub bank_name: Option<String>,
    pub bank_branch: Option<String>,
    pub account_name: Option<String>,
    pub account_number: Option<String>,
    pub default_warranty_text: Option<String>,
    pub default_footer_text: Option<String>,
    pub receipt_footer_text: Option<String>,
    /// Terms for the job receipt; an empty string removes them.
    pub job_receipt_terms_text: Option<String>,
    /// Days for the job receipt's pickup warning (1 to 365); 0 removes the warning.
    pub uncollected_after_days: Option<i64>,
    /// Daily sales goal in cents (1 to 10,000,000,000); 0 removes the goal.
    pub daily_sales_goal_cents: Option<i64>,
    #[serde(rename = "allowSharedUserSessions")]
    pub allow_shared_user_sessions: Option<bool>,
    #[serde(rename = "allowStaffMultiDeviceSessions")]
    pub allow_staff_multi_device_sessions: Option<bool>,
    /// Whether invoices and receipts list the customer's other unpaid bills.
    pub print_outstanding_bills: Option<bool>,
}
