use crate::app::AppState;
use crate::core::config::{Config, IdentityAuth, TenantMode};
use crate::core::error::{AppError, AppResult};
use crate::core::middleware::platform_jwt;
use crate::core::tenancy::Tenant;
use crate::domain::users::Role;
use crate::modules::users::service::AccountStatus;
use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::request::Parts;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde::{Deserialize, Serialize};

/// `(tenant|user_id) -> (the account's status | None if deleted, read at)`.
pub(super) type AccountStatusCache =
    std::collections::HashMap<String, (Option<AccountStatus>, std::time::Instant)>;

pub(super) static ACCOUNT_STATUS: std::sync::LazyLock<std::sync::Mutex<AccountStatusCache>> =
    std::sync::LazyLock::new(Default::default);

/// Identifies a caller whose JWT carries `role: Role::Admin`. This is the
/// pattern to reach for any "must literally be Admin" endpoint (not just
/// inventory's category management) — add `AdminUser` as a handler
/// argument the same way `CurrentUser` gates a route to "any authenticated
/// user", and it rejects with 403 before the handler body runs. For
/// finer-grained gating (e.g. "any role with a specific permission"),
/// prefer `CurrentUser::require_permission` instead.
#[derive(Debug, Clone)]
pub struct AdminUser(pub CurrentUser);

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let current_user = CurrentUser::from_request_parts(parts, state).await?;

        current_user.require_admin()?;
        Ok(AdminUser(current_user))
    }
}

/// Claims embedded in the JWT issued at login (`modules::auth::service::login`)
/// and verified on every authenticated request. `role` is optional, `permissions`
/// is required: a token without it is rejected, never read as "no permissions".
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,
    pub exp: usize,
    pub role: Option<Role>,
    pub permissions: Vec<String>,
    /// Tenant the token was issued for. Absent on single-shop deployments;
    /// required by `CurrentUser` when `TENANT_MODE=multi`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tid: Option<String>,
    /// Space-separated scopes (`device`, `owner`, ...). Set only on tokens
    /// minted for a registered sync device; ordinary logins carry none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Registered device id, present on device tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub did: Option<String>,
    /// Display name of the user. Present on local login tokens and identity tokens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Fingerprint of the password the token was issued for (`users::service::
    /// password_fingerprint`); the token is refused once the account's password changes. Absent
    /// only on tokens issued before this claim existed, which run out within `JWT_EXPIRY_HOURS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pwv: Option<String>,
}

/// Identifies the caller. Extracting `CurrentUser` from a handler's
/// arguments is what enforces "this route requires auth" — routes that
/// don't take it stay public.
#[derive(Debug, Clone)]
pub struct CurrentUser {
    pub user_id: String,
    pub role: Option<Role>,
    pub permissions: Vec<String>,
    pub tenant_id: Option<String>,
    /// Space-separated scope claim of a platform token (`owner`, `device`,
    /// `staff`); `None` for local HS256 tokens.
    pub scope: Option<String>,
    /// Registered device id (`did`) of a device token.
    pub device_id: Option<String>,
    /// Profile claims of an identity token (`None` for local tokens).
    pub email: Option<String>,
    pub name: Option<String>,
}

impl CurrentUser {
    /// Resolves the human-readable display name for this user.
    ///
    /// Checks the token's `name` claim first, then the stored user. A user with
    /// neither is an error: the name is stamped on financial records.
    pub async fn resolve_name(&self, db: &crate::clients::db::Db) -> AppResult<String> {
        if let Some(ref name) = self.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
        let object_id = mongodb::bson::oid::ObjectId::parse_str(&self.user_id).map_err(|err| {
            AppError::internal(format!(
                "the token has no name and its user id is invalid: {err}"
            ))
        })?;
        let user = crate::modules::users::service::get_user(db, object_id).await?;
        let trimmed = user.name.trim();
        if trimmed.is_empty() {
            return Err(AppError::internal("the signed-in user has no name"));
        }
        Ok(trimmed.to_string())
    }

    /// This caller as the person an approval is resolved for: their id, display name and the
    /// role in their token.
    pub async fn approval_caller(
        &self,
        db: &crate::clients::db::Db,
    ) -> AppResult<crate::domain::users::ApprovalCaller> {
        Ok(crate::domain::users::ApprovalCaller {
            user_id: self.user_id.clone(),
            name: self.resolve_name(db).await?,
            role: self.role,
        })
    }

    /// The caller's device id, or 403 `DEVICE_TOKEN_REQUIRED` unless the
    /// token is a device token (`scope` contains `device` and it carries a
    /// `did`). Guards the sync push/pull routes, which only registered
    /// devices - never a web owner session - may call.
    pub fn require_device(&self) -> AppResult<String> {
        let is_device = self
            .scope
            .as_deref()
            .is_some_and(|s| s.split_whitespace().any(|v| v == "device"));
        match (&self.device_id, is_device) {
            (Some(did), true) if !did.is_empty() => Ok(did.clone()),
            _ => Err(AppError::forbidden_with_code(
                "A registered device token is required",
                "DEVICE_TOKEN_REQUIRED",
            )),
        }
    }

    /// The rule behind `AdminUser`, for a route where only some requests are Admin-only.
    pub fn require_admin(&self) -> AppResult<()> {
        if self.role != Some(Role::Admin) {
            return Err(AppError::forbidden_with_code(
                "Admin access required",
                crate::core::constants::codes::ADMIN_REQUIRED,
            ));
        }
        Ok(())
    }

    /// 403 `PERMISSION_DENIED` unless `permission` is in this caller's
    /// JWT-embedded permission list. Called as the first line of a
    /// handler body rather than via a dedicated extractor type — Axum's
    /// `FromRequestParts` can't take a runtime constructor argument
    /// without unstable const generics over `&'static str` (only
    /// structural types are stable const generic params), and this
    /// codebase has no existing precedent for parameterized extractors.
    /// This is the pattern to reach for any future permission-gated route.
    pub fn require_permission(&self, permission: &str) -> AppResult<()> {
        if self.has_permission(permission) {
            Ok(())
        } else {
            Err(AppError::forbidden_with_code(
                format!("Missing required permission: {permission}"),
                crate::core::constants::codes::PERMISSION_DENIED,
            ))
        }
    }

    /// Whether the caller holds `permission`, for handlers whose behaviour (not
    /// access) depends on it, e.g. which movement types a category may be made for.
    #[must_use]
    pub fn has_permission(&self, permission: &str) -> bool {
        self.permissions.iter().any(|p| p == permission)
    }

    /// Same as `require_permission`, but passes if the caller holds *any*
    /// one of `permissions` — for routes reachable by more than one role
    /// whose access differs only in scope (e.g. `modules::users`, where
    /// `users:manage` and `users:manage:staff` both get past the gate, and
    /// the caller's actual role then determines which accounts they may
    /// touch).
    pub fn require_any_permission(&self, permissions: &[&str]) -> AppResult<()> {
        if permissions
            .iter()
            .any(|wanted| self.permissions.iter().any(|mine| mine == wanted))
        {
            Ok(())
        } else {
            Err(AppError::forbidden_with_code(
                format!("Missing required permission: one of {permissions:?}"),
                crate::core::constants::codes::PERMISSION_DENIED,
            ))
        }
    }
}

impl FromRequestParts<AppState> for CurrentUser {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let verified = verify_bearer(&parts.headers, &state.config).await?;

        if state.config.tenant_mode == TenantMode::Multi && verified.tenant.is_none() {
            return Err(AppError::unauthorized("token has no tenant"));
        }

        ensure_account_still_valid(state, &verified).await?;

        let tenant_id = verified.tenant_id();
        Ok(CurrentUser {
            user_id: verified.user_id,
            tenant_id,
            role: verified.role,
            permissions: verified.permissions,
            scope: verified.scope,
            device_id: verified.device_id,
            email: verified.email,
            name: verified.name,
        })
    }
}

/// How long a looked-up account status is trusted before the next request
/// re-reads it. Changes made through this API invalidate it immediately
/// (`invalidate_account_status`); anything else (a sync push, a restore) is
/// picked up within this window.
const ACCOUNT_STATUS_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// A JWT stays valid until it expires, so without this a deactivated,
/// deleted or demoted user, or whoever holds a token from before a password
/// change, would keep the old access for up to `JWT_EXPIRY_HOURS`. Applies to ordinary local logins (HS256 tokens whose
/// subject is a user id). Device and identity-service tokens carry a `scope`
/// and are governed by the device registry / identity service instead.
async fn ensure_account_still_valid(state: &AppState, verified: &VerifiedToken) -> AppResult<()> {
    if verified.scope.is_some() || verified.device_id.is_some() {
        return Ok(());
    }
    let Ok(oid) = mongodb::bson::oid::ObjectId::parse_str(&verified.user_id) else {
        // Not a user-account subject (e.g. a service identity).
        return Ok(());
    };
    let cache_key = format!("{:?}|{}", verified.tenant_id(), verified.user_id);

    let cached = ACCOUNT_STATUS
        .lock()
        .expect("account status cache mutex poisoned")
        .get(&cache_key)
        .filter(|(_, read_at)| read_at.elapsed() < ACCOUNT_STATUS_TTL)
        .map(|(status, _)| status.clone());
    let status = match cached {
        Some(status) => status,
        None => {
            let status = crate::modules::users::service::account_status(&state.db, oid).await?;
            ACCOUNT_STATUS
                .lock()
                .expect("account status cache mutex poisoned")
                .insert(cache_key, (status.clone(), std::time::Instant::now()));
            status
        }
    };

    match status {
        None => Err(AppError::unauthorized_with_code(
            "This account no longer exists. Please sign in again.",
            crate::core::constants::codes::SESSION_REVOKED,
        )),
        Some(account) if !account.is_active => Err(AppError::unauthorized_with_code(
            "This account has been deactivated",
            crate::core::constants::codes::USER_INACTIVE,
        )),
        Some(account) if verified.role.is_some_and(|role| role != account.role) => {
            Err(AppError::unauthorized_with_code(
                "Your access has changed. Please sign in again.",
                crate::core::constants::codes::SESSION_REVOKED,
            ))
        }
        Some(account)
            if verified
                .password_fingerprint
                .as_ref()
                .is_some_and(|issued_for| *issued_for != account.password_fingerprint) =>
        {
            Err(AppError::unauthorized_with_code(
                "Your password has changed. Please sign in again.",
                crate::core::constants::codes::SESSION_REVOKED,
            ))
        }
        Some(_) => Ok(()),
    }
}

/// Drops the cached status for `user_id` (in every tenant), so the next
/// request with that user's token re-reads the account. Called by the users
/// service after it deactivates, deletes or re-roles an account.
pub fn invalidate_account_status(user_id: &str) {
    let suffix = format!("|{user_id}");
    ACCOUNT_STATUS
        .lock()
        .expect("account status cache mutex poisoned")
        .retain(|key, _| !key.ends_with(&suffix));
}

/// Claims of the short-lived service token the desktop shell mints to call the
/// device-local sync API (`/api/sync/state|outbox|apply|blocks|conflicts`).
#[derive(Debug, Clone, Deserialize)]
pub(super) struct SyncAgentClaims {
    pub(super) sub: String,
    pub(super) scope: String,
}

/// The desktop shell's sync agent, authenticated by an HS256 service token
/// (`sub = "sync-agent"`, `scope = "sync"`, minutes-long expiry) signed with the
/// backend's own `JWT_SECRET`. Ordinary user tokens - and platform tokens - are
/// refused, so only the local shell, which owns that secret, can drive the
/// device's sync state.
#[derive(Debug, Clone)]
pub struct SyncAgent;

impl FromRequestParts<AppState> for SyncAgent {
    type Rejection = AppError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let token = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|header| header.strip_prefix("Bearer "))
            .ok_or_else(|| AppError::unauthorized("missing or malformed authorization header"))?;

        let decoded = decode::<SyncAgentClaims>(
            token,
            &DecodingKey::from_secret(state.config.jwt_secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        )?;
        if decoded.claims.scope != "sync" || decoded.claims.sub != "sync-agent" {
            return Err(AppError::forbidden_with_code(
                "A sync service token is required",
                "SYNC_SCOPE_REQUIRED",
            ));
        }
        Ok(SyncAgent)
    }
}

/// A bearer token that passed signature and expiry checks, from either issuer.
/// It is the ONE place the tenant of a request is derived (`tenant`), used by
/// both the `CurrentUser` extractor and the tenant middleware, so the tenant a
/// handler is authorised as and the tenant its queries are scoped to cannot
/// disagree.
#[derive(Debug, Clone)]
pub struct VerifiedToken {
    pub user_id: String,
    pub role: Option<Role>,
    pub permissions: Vec<String>,
    /// `None` when the token names no (or an empty) tenant.
    pub tenant: Option<Tenant>,
    pub scope: Option<String>,
    pub device_id: Option<String>,
    /// Profile claims of an identity token (`None` for local tokens).
    pub email: Option<String>,
    pub name: Option<String>,
    /// The `pwv` claim of a local login token (see [`Claims::pwv`]).
    pub password_fingerprint: Option<String>,
}

impl VerifiedToken {
    pub(super) fn new(
        user_id: String,
        role: Option<Role>,
        permissions: Vec<String>,
        tid: Option<String>,
    ) -> AppResult<Self> {
        let tenant = match tid {
            Some(tid) => Some(Tenant::id(tid)?),
            None => None,
        };
        Ok(Self {
            user_id,
            role,
            permissions,
            tenant,
            scope: None,
            device_id: None,
            email: None,
            name: None,
            password_fingerprint: None,
        })
    }

    #[must_use]
    /// The tenant id carried by the token, when it names a concrete tenant.
    pub fn tenant_id(&self) -> Option<String> {
        match &self.tenant {
            Some(Tenant::Id(id)) => Some(id.to_string()),
            _ => None,
        }
    }
}

/// Verifies the `Authorization: Bearer` token. Dispatches on the token's `alg`
/// header: EdDSA is a platform token (checked against the identity service's
/// JWKS, only when `IDENTITY_JWKS_URL` is configured); anything else takes the
/// local HS256 path unchanged.
pub async fn verify_bearer(headers: &HeaderMap, config: &Config) -> AppResult<VerifiedToken> {
    let header = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| AppError::unauthorized("missing authorization header"))?;

    let token = header
        .strip_prefix("Bearer ")
        .ok_or_else(|| AppError::unauthorized("expected Bearer token"))?;

    if decode_header(token)?.alg == Algorithm::EdDSA {
        let IdentityAuth::Enabled {
            jwks_url,
            issuer,
            tenant_id,
        } = &config.identity_auth
        else {
            return Err(AppError::unauthorized("platform tokens are not enabled"));
        };
        let cache = platform_jwt::cache_for(jwks_url);
        let identity = platform_jwt::verify_platform_token(&cache, token, Some(issuer)).await?;
        ensure_platform_token_is_for_this_shop(
            config.tenant_mode,
            tenant_id.as_deref(),
            identity.tid.as_deref(),
        )?;
        let mut verified = VerifiedToken::new(
            identity.sub,
            Some(identity.role),
            identity.permissions,
            identity.tid,
        )?;
        verified.scope = Some(identity.scope);
        verified.email = identity.email;
        verified.name = identity.name;
        verified.device_id = identity.device_id;
        return Ok(verified);
    }

    let decoded = decode::<Claims>(
        token,
        &DecodingKey::from_secret(config.jwt_secret.as_bytes()),
        &Validation::default(),
    )?;
    let mut verified = VerifiedToken::new(
        decoded.claims.sub,
        decoded.claims.role,
        decoded.claims.permissions,
        decoded.claims.tid,
    )?;
    verified.scope = decoded.claims.scope;
    verified.device_id = decoded.claims.did;
    verified.name = decoded.claims.name;
    verified.password_fingerprint = decoded.claims.pwv;
    Ok(verified)
}

/// A single-shop deployment serves exactly one shop, but the identity service
/// signs tokens for every shop it knows. Without this check any account
/// registered there (scopes `owner`/`account`/`device` map to Admin) would be
/// Admin here. Multi-tenant deployments are covered instead by the tenant
/// scoping every query gets from the token's `tid`.
fn ensure_platform_token_is_for_this_shop(
    tenant_mode: TenantMode,
    expected: Option<&str>,
    actual: Option<&str>,
) -> AppResult<()> {
    if tenant_mode == TenantMode::Multi {
        return Ok(());
    }
    match (expected, actual) {
        (Some(expected), Some(actual)) if expected == actual => Ok(()),
        _ => Err(AppError::unauthorized("token is not for this shop")),
    }
}
