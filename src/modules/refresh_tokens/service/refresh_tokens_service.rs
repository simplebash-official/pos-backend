//! Business rules for mobile refresh tokens.
//!
//! A mobile login creates a *family* of tokens. Each token can be exchanged exactly once: the
//! exchange marks it rotated and creates its child, so a token that shows up again after being
//! exchanged was copied, and the whole family is revoked (`REFRESH_TOKEN_REUSED`). A family also
//! ends at its absolute cap, however often it was refreshed. This module never reads the account:
//! whether the account may still sign in is decided by `auth`, which calls `rotate` only after
//! checking it. Everything here runs inside the caller's tenant scope.

use crate::clients::db::Db;
use crate::core::config::MobileAuthSettings;
use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::auth::MobilePlatform;
use crate::domain::users::Role;
use crate::modules::refresh_tokens::model::RefreshTokenDocument;
use crate::modules::refresh_tokens::repository;
use chrono::{DateTime, Duration, Utc};
use mongodb::bson::DateTime as BsonDateTime;

/// How long a revoked token, or one whose sign-in ended, is kept before the purge removes it.
/// The slack keeps the evidence of a reuse around for a while after the family was revoked.
const PURGE_AFTER_DAYS: i64 = 7;

/// What the app reported about the device at login.
#[derive(Debug, Clone)]
pub(crate) struct Device {
    pub install_id: String,
    pub device_name: String,
    pub platform: MobilePlatform,
}

/// Why a family was revoked; stored with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Revocation {
    /// The user signed out of the app.
    Logout,
    /// A token that had already been exchanged was presented again.
    ReuseDetected,
    /// The account was deleted, deactivated, changed role or changed password.
    AccountChanged,
}

impl Revocation {
    fn as_str(self) -> &'static str {
        match self {
            Revocation::Logout => "logout",
            Revocation::ReuseDetected => "reuse_detected",
            Revocation::AccountChanged => "account_changed",
        }
    }
}

/// A freshly issued refresh token. The raw value exists only here and in the response.
#[derive(Debug, Clone)]
pub(crate) struct IssuedToken {
    pub token: String,
    pub expires_at: DateTime<Utc>,
}

fn invalid() -> AppError {
    AppError::unauthorized_with_code(
        "The refresh token is not valid. Please sign in again.",
        codes::REFRESH_TOKEN_INVALID,
    )
}

fn expired() -> AppError {
    AppError::unauthorized_with_code(
        "The refresh token has expired. Please sign in again.",
        codes::REFRESH_TOKEN_EXPIRED,
    )
}

fn reused() -> AppError {
    AppError::unauthorized_with_code(
        "The refresh token was already used. Please sign in again.",
        codes::REFRESH_TOKEN_REUSED,
    )
}

fn hash_token(raw_token: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(raw_token.as_bytes());
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn generate_token() -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// When a token issued at `now` stops being exchangeable: its own lifetime, but never past the end
/// of its sign-in.
fn token_expiry(
    now: DateTime<Utc>,
    settings: &MobileAuthSettings,
    family_expires_at: DateTime<Utc>,
) -> DateTime<Utc> {
    (now + Duration::days(settings.refresh_token_ttl_days)).min(family_expires_at)
}

/// Stores `document` with a new random token and returns the raw value.
async fn store_new_token(
    db: &Db,
    mut document: RefreshTokenDocument,
    expires_at: DateTime<Utc>,
) -> AppResult<IssuedToken> {
    let token = generate_token();
    document.key = generate_id(prefixes::REFRESH_TOKEN);
    document.token_hash = hash_token(&token);
    document.expires_at = BsonDateTime::from_chrono(expires_at);
    repository::insert(db, &document).await?;
    Ok(IssuedToken { token, expires_at })
}

/// Starts a new sign-in: the first token of a new family.
pub(crate) async fn issue_family(
    db: &Db,
    settings: &MobileAuthSettings,
    user_id: &str,
    role: Role,
    password_fingerprint: &str,
    device: &Device,
) -> AppResult<IssuedToken> {
    let now = Utc::now();
    let family_expires_at = now + Duration::days(settings.refresh_family_max_days);
    let document = RefreshTokenDocument {
        id: None,
        key: String::new(),
        user_id: user_id.to_string(),
        family_key: generate_id(prefixes::REFRESH_TOKEN_FAMILY),
        token_hash: String::new(),
        install_id: device.install_id.clone(),
        device_name: device.device_name.clone(),
        platform: device.platform.as_str().to_string(),
        role_at_issue: role,
        password_fingerprint_at_issue: password_fingerprint.to_string(),
        created_at: BsonDateTime::from_chrono(now),
        expires_at: BsonDateTime::from_chrono(now),
        family_expires_at: BsonDateTime::from_chrono(family_expires_at),
        rotated_at: None,
        revoked_at: None,
        revoked_reason: None,
        tenant_id: None,
    };
    store_new_token(db, document, token_expiry(now, settings, family_expires_at)).await
}

/// Looks up the raw token and checks that it can still be exchanged. A token that was already
/// exchanged revokes its whole family, because only a copy of it can be presented a second time.
pub(crate) async fn redeem(db: &Db, raw_token: &str) -> AppResult<RefreshTokenDocument> {
    if raw_token.trim().is_empty() {
        return Err(invalid());
    }
    let token = repository::find_by_hash(db, &hash_token(raw_token))
        .await?
        .ok_or_else(invalid)?;
    if token.revoked_at.is_some() {
        return Err(invalid());
    }
    if token.rotated_at.is_some() {
        revoke_family(db, &token.family_key, Revocation::ReuseDetected).await?;
        return Err(reused());
    }
    let now = Utc::now();
    if token.expires_at.to_chrono() <= now || token.family_expires_at.to_chrono() <= now {
        return Err(expired());
    }
    Ok(token)
}

/// Exchanges `parent` for its child. Of two requests presenting the same token only one gets to
/// mark it rotated; the other is treated as a reuse and ends the family.
pub(crate) async fn rotate(
    db: &Db,
    settings: &MobileAuthSettings,
    parent: &RefreshTokenDocument,
) -> AppResult<IssuedToken> {
    let now = Utc::now();
    if !repository::mark_rotated(db, &parent.key, BsonDateTime::from_chrono(now)).await? {
        revoke_family(db, &parent.family_key, Revocation::ReuseDetected).await?;
        return Err(reused());
    }
    let child = RefreshTokenDocument {
        id: None,
        key: String::new(),
        token_hash: String::new(),
        created_at: BsonDateTime::from_chrono(now),
        rotated_at: None,
        revoked_at: None,
        revoked_reason: None,
        ..parent.clone()
    };
    let family_expires_at = parent.family_expires_at.to_chrono();
    store_new_token(db, child, token_expiry(now, settings, family_expires_at)).await
}

/// Revokes every token of one sign-in.
pub(crate) async fn revoke_family(db: &Db, family_key: &str, reason: Revocation) -> AppResult<()> {
    repository::revoke_family(
        db,
        family_key,
        reason.as_str(),
        BsonDateTime::from_chrono(Utc::now()),
    )
    .await
}

/// Revokes every sign-in of one account, for example after its password changed.
pub(crate) async fn revoke_all_for_user(
    db: &Db,
    user_id: &str,
    reason: Revocation,
) -> AppResult<()> {
    repository::revoke_for_user(
        db,
        user_id,
        reason.as_str(),
        BsonDateTime::from_chrono(Utc::now()),
    )
    .await
}

/// Ends the sign-in the raw token belongs to. A token that is unknown, already revoked or already
/// exchanged is not an error: logging out twice, or after the session ended, is a success, and the
/// answer reveals nothing about which tokens exist.
pub(crate) async fn logout(db: &Db, raw_token: &str) -> AppResult<()> {
    if raw_token.trim().is_empty() {
        return Ok(());
    }
    if let Some(token) = repository::find_by_hash(db, &hash_token(raw_token)).await? {
        revoke_family(db, &token.family_key, Revocation::Logout).await?;
    }
    Ok(())
}

/// Removes the tokens whose sign-in ended, or that were revoked, more than `PURGE_AFTER_DAYS` ago,
/// in every shop. Each replica runs it itself, so nothing is sent through sync.
pub(crate) async fn purge_ended(db: &Db) -> AppResult<u64> {
    let cutoff = Utc::now() - Duration::days(PURGE_AFTER_DAYS);
    repository::purge_ended_before(db, BsonDateTime::from_chrono(cutoff)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> MobileAuthSettings {
        MobileAuthSettings {
            access_token_minutes: 15,
            refresh_token_ttl_days: 30,
            refresh_family_max_days: 90,
        }
    }

    #[test]
    fn a_token_lives_for_its_ttl_inside_a_long_family() {
        let now = Utc::now();
        let family_end = now + Duration::days(90);
        assert_eq!(
            token_expiry(now, &settings(), family_end),
            now + Duration::days(30)
        );
    }

    #[test]
    fn a_token_never_outlives_its_family() {
        let now = Utc::now();
        let family_end = now + Duration::days(10);
        assert_eq!(token_expiry(now, &settings(), family_end), family_end);
    }

    #[test]
    fn generated_tokens_are_64_hex_characters_and_never_repeat() {
        let first = generate_token();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(first, generate_token());
    }

    #[test]
    fn the_stored_hash_is_not_the_token() {
        let token = generate_token();
        let hash = hash_token(&token);
        assert_eq!(hash.len(), 64);
        assert_ne!(hash, token);
        assert_eq!(hash, hash_token(&token));
    }
}
