//! Persistence model for mobile refresh tokens.
//!
//! The raw token is never stored: only its SHA-256 hash, so a leaked database cannot be used to
//! sign in. A token is single use. Exchanging it marks it `rotated_at` and creates its child in the
//! same family, so presenting a rotated token again proves it was copied and ends the family.

use crate::domain::users::Role;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Serialize};

/// Stored representation of one refresh token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RefreshTokenDocument {
    /// MongoDB internal document identifier.
    #[serde(rename = "_id", skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    /// Unique business key of this token (`rtk_...`).
    pub key: String,
    /// The account this sign-in belongs to: the hex id the access token carries as `sub`.
    pub user_id: String,
    /// Key shared by every token that descends from one mobile login (`rtf_...`).
    pub family_key: String,
    /// SHA-256 hash of the raw token string.
    pub token_hash: String,
    /// Stable id the app generated for this installation.
    pub install_id: String,
    /// Human name of the device, as the app reported it at login.
    pub device_name: String,
    /// `android` or `ios`.
    pub platform: String,
    /// The account's role when the sign-in began; a refresh after a role change is refused.
    pub role_at_issue: Role,
    /// The account's password fingerprint when this token was issued; a refresh after a
    /// password change is refused.
    pub password_fingerprint_at_issue: String,
    /// When this token was issued.
    pub created_at: BsonDateTime,
    /// When this token stops being exchangeable.
    pub expires_at: BsonDateTime,
    /// When the whole sign-in ends, however often it was refreshed.
    pub family_expires_at: BsonDateTime,
    /// When this token was exchanged for its child; absent while it is still unused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rotated_at: Option<BsonDateTime>,
    /// When the family was revoked; absent while it is live.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<BsonDateTime>,
    /// Why the family was revoked (`logout`, `reuse_detected`, `account_changed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revoked_reason: Option<String>,
    /// Tenant identifier in multi-tenant mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tenant_id: Option<String>,
}
