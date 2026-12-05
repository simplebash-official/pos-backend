use crate::domain::users::{Role, User};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

/// Body for `POST /auth/login`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginRequest {
    /// User's login username (unique within the shop).
    pub username: String,
    /// User's plain text password.
    pub password: String,
    /// Shop (tenant) the account belongs to. Required on multi-tenant
    /// deployments (`TENANT_MODE=multi`), ignored on single-shop ones.
    #[serde(alias = "shop_code")]
    pub shop_code: Option<String>,
}

/// Response for `POST /auth/login`. `expires_in` (seconds) lets the
/// frontend proactively warn before the token expires, since there is no
/// refresh-token flow to silently extend the session.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginResponse {
    /// Signed JWT access token for authenticating subsequent requests.
    pub token: String,
    /// Number of seconds until the access token expires.
    pub expires_in: i64,
    /// Profile details of the logged-in user.
    pub user: User,
    /// Display name of the shop (in multi-tenant deployments).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shop_name: Option<String>,
}

/// The platform of a mobile device; stored with its refresh token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MobilePlatform {
    Android,
    Ios,
}

impl MobilePlatform {
    /// The name this platform has on the wire and in storage.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            MobilePlatform::Android => "android",
            MobilePlatform::Ios => "ios",
        }
    }
}

/// Body for `POST /auth/mobile/login`: the web login plus a description of the device.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MobileLoginRequest {
    /// Login username (the shop owner's is always `admin`).
    pub username: String,
    /// Plain text password.
    pub password: String,
    /// Shop (tenant) the account belongs to. Required when `TENANT_MODE=multi`.
    #[serde(alias = "shop_code")]
    pub shop_code: Option<String>,
    /// Stable id the app generated for this installation (1 to 128 characters).
    pub install_id: String,
    /// Human name of the device, such as "Pixel 8" (1 to 120 characters).
    pub device_name: String,
    /// The device's platform.
    pub platform: MobilePlatform,
}

/// Response for `POST /auth/mobile/login`. The short-lived access token and the refresh token
/// that renews it.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MobileLoginResponse {
    /// Signed JWT access token for authenticating subsequent requests.
    pub token: String,
    /// Number of seconds until the access token expires.
    pub expires_in: i64,
    /// Single-use token that `POST /auth/refresh` exchanges for a new pair.
    pub refresh_token: String,
    /// When the refresh token stops being exchangeable.
    pub refresh_expires_at: DateTime<Utc>,
    /// Profile details of the logged-in user.
    pub user: User,
    /// Display name of the shop (in multi-tenant deployments).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shop_name: Option<String>,
}

/// Body for `POST /auth/refresh`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefreshRequest {
    /// Shop (tenant) the sign-in belongs to. Required when `TENANT_MODE=multi`.
    #[serde(alias = "shop_code")]
    pub shop_code: Option<String>,
    /// The refresh token received at login or at the previous refresh.
    pub refresh_token: String,
}

/// Response for `POST /auth/refresh`: a new access token and the refresh token that replaces the
/// one just used (which no longer works).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefreshResponse {
    /// Signed JWT access token for authenticating subsequent requests.
    pub token: String,
    /// Number of seconds until the access token expires.
    pub expires_in: i64,
    /// Single-use token for the next refresh.
    pub refresh_token: String,
    /// When the new refresh token stops being exchangeable.
    pub refresh_expires_at: DateTime<Utc>,
}

/// Body for `POST /auth/logout`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LogoutRequest {
    /// Shop (tenant) the sign-in belongs to. Required when `TENANT_MODE=multi`.
    #[serde(alias = "shop_code")]
    pub shop_code: Option<String>,
    /// The refresh token of the sign-in to end.
    pub refresh_token: String,
}

/// A single login event, as returned by `GET /auth/sessions`. `name`/
/// `username`/`role` are a snapshot of the account *at the moment of login*,
/// not a live join against the current account — see
/// `modules::auth::model::LoginSessionDocument` for why. `ip_address`/
/// `user_agent` are best-effort (absent when no proxy header was set).
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginSession {
    /// Unique database ID of the login session.
    pub id: String,
    /// Unique business key of the login session.
    pub key: String,
    /// Unique key of the user who logged in.
    pub user_key: String,
    /// User's name at the time of login.
    pub name: String,
    /// User's username at the time of login.
    pub username: String,
    /// User's role at the time of login.
    pub role: Role,
    /// Originating IP address of the login request, if available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    /// Client browser or app info used for logging in, if available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_agent: Option<String>,
    /// Date and time when the user logged in.
    pub logged_in_at: DateTime<Utc>,
}

/// Query params for `GET /auth/sessions`. `user_id` filters to one
/// account's login history; omitted returns every account's history
/// (subject to `SESSIONS_VIEW` gating). Paginated (unlike `suppliers`'
/// unpaginated lists) since this is an append-only log that grows without
/// bound, unlike a shop's small, roughly-static staff/supplier roster.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct LoginSessionListQuery {
    /// Optional user ID or key to filter sessions for a specific user.
    pub user_id: Option<String>,
    /// Page number for pagination (defaults to 1).
    pub page: Option<u64>,
    /// Number of session records to return per page.
    pub limit: Option<u64>,
}

/// Response for `GET /auth/sessions`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoginSessionsResponse {
    /// List of login sessions for the current page.
    pub sessions: Vec<LoginSession>,
    /// Total count of matching login sessions across all pages.
    pub total: u64,
    /// Current page number.
    pub page: u64,
    /// Maximum number of items returned per page.
    pub limit: u64,
}

/// Response for `GET /auth/shop/{code}`.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShopLookupResponse {
    /// Unique shop code.
    pub shop_code: String,
    /// Display name of the shop.
    pub name: String,
}

/// Body for `POST /auth/forgot-password`. Initiates an Admin password reset.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ForgotPasswordRequest {
    /// Admin username or email address.
    pub identifier: String,
    /// Shop (tenant) the account belongs to in multi-tenant deployments.
    #[serde(alias = "shop_code")]
    pub shop_code: Option<String>,
}

/// Query params for `GET /auth/verify-reset-token`.
#[derive(Debug, Clone, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query)]
pub struct VerifyResetTokenQuery {
    /// Raw password reset token to verify.
    pub token: String,
}

/// Body for `POST /auth/reset-password`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ResetPasswordRequest {
    /// Raw reset token received via email.
    pub token: String,
    /// New password for the Admin account.
    pub new_password: String,
}
