use crate::clients::db::Db;
use crate::core::config::{Config, MobileAuth, MobileAuthSettings, TenantMode};
use crate::core::constants::{codes, prefixes, roles};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::middleware::auth::Claims;
use crate::core::utils::calculate_pagination;
use crate::domain::auth::{
    ForgotPasswordRequest, LoginRequest, LoginResponse, LoginSessionListQuery,
    LoginSessionsResponse, LogoutRequest, MobileLoginRequest, MobileLoginResponse, RefreshRequest,
    RefreshResponse, ShopLookupResponse,
};
use crate::domain::users::{Role, UpdateMyPreferencesRequest, User};
use crate::modules::auth::model::LoginSessionDocument;
use crate::modules::auth::repository;
use crate::modules::refresh_tokens;
use crate::modules::refresh_tokens::service::Device;
use crate::modules::sessions;
use crate::modules::tenants::service as tenants_service;
use crate::modules::users::service as users_service;
use chrono::{Duration, Utc};
use jsonwebtoken::{EncodingKey, Header, encode};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{Document, doc};
use std::future::Future;

/// Longest `installId` the app may send.
const MAX_INSTALL_ID_CHARS: usize = 128;

/// Longest `deviceName` the app may send.
const MAX_DEVICE_NAME_CHARS: usize = 120;

/// Backs `GET /auth/sessions` — paginated (unlike `suppliers`' unpaginated
/// lists) since this is an append-only log with unbounded growth. `user_id`
/// filters to one account's `key` when the caller supplies it.
pub(crate) async fn list_sessions(
    db: &Db,
    query: LoginSessionListQuery,
) -> AppResult<LoginSessionsResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 20, 100);

    let filter: Document = match query.user_id {
        Some(user_id) => {
            let object_id = ObjectId::parse_str(&user_id)
                .map_err(|_| AppError::validation("Invalid userId"))?;
            let user = users_service::get_user(db, object_id).await?;
            doc! { "user_key": user.key }
        }
        None => Document::new(),
    };

    let total = repository::count_login_sessions(db, filter.clone()).await?;
    let documents = repository::list_login_sessions(db, filter, skip, limit).await?;
    let sessions = documents
        .into_iter()
        .map(LoginSessionDocument::into_login_session)
        .collect();

    Ok(LoginSessionsResponse {
        sessions,
        total,
        page,
        limit,
    })
}

/// Verifies credentials via `users::service::verify_credentials`, mints a
/// JWT carrying the account's role and its role's default permission set
/// (see `core::constants::roles::default_permissions`), and records the
/// login in the audit log. The audit-log insert is not best-effort — it
/// propagates errors via `?` like everything else in this codebase, so a
/// broken `login_sessions` write blocks login rather than silently losing
/// the record.
pub(crate) async fn login(
    db: &Db,
    config: &Config,
    body: LoginRequest,
    ip_address: Option<String>,
    user_agent: Option<String>,
    device_id: Option<String>,
) -> AppResult<LoginResponse> {
    let limit_key = login_limit_key(body.shop_code.as_deref(), &body.username);
    throttled(
        limit_key,
        login_unthrottled(db, config, body, ip_address, user_agent, device_id),
    )
    .await
}

/// The brute-force counter's key: one per shop + account.
fn login_limit_key(shop_code: Option<&str>, username: &str) -> String {
    format!(
        "{}|{}",
        shop_code.unwrap_or_default().trim().to_lowercase(),
        username.trim().to_lowercase()
    )
}

/// Runs a sign-in `attempt` under the brute-force guard, per shop + account (see
/// `core::rate_limit`). The guard is checked before the password hash is touched, so a blocked
/// account also stops costing an Argon2 verification per attempt.
async fn throttled<T>(
    limit_key: String,
    attempt: impl Future<Output = AppResult<T>>,
) -> AppResult<T> {
    let limiter = &*crate::core::rate_limit::LOGIN_FAILURES;
    if let Err(retry_after) = limiter.check(&limit_key) {
        let minutes = retry_after.as_secs().div_ceil(60).max(1);
        return Err(AppError::custom(
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            crate::core::constants::codes::TOO_MANY_LOGIN_ATTEMPTS,
            format!("Too many failed sign-in attempts. Please try again in {minutes} minute(s)."),
        ));
    }

    let result = attempt.await;
    match &result {
        Ok(_) => limiter.reset(&limit_key),
        Err(err) if err.wire_parts().status == axum::http::StatusCode::UNAUTHORIZED => {
            limiter.record_failure(&limit_key)
        }
        Err(_) => {}
    }
    result
}

/// Runs `work` inside the shop `shop_code` names. Single-shop deployments ignore the code and run
/// it as it is; a multi-tenant one requires it and runs everything inside that tenant, so the
/// credential check, the session record and the token's `tid` all belong to it. `unknown_shop` is
/// the error for a code no shop has: sign-in makes it look exactly like a wrong password, so the
/// endpoint cannot be used to enumerate shops.
async fn in_shop_scope<T, F, Fut>(
    db: &Db,
    config: &Config,
    shop_code: Option<&str>,
    unknown_shop: impl FnOnce() -> AppError,
    work: F,
) -> AppResult<T>
where
    F: FnOnce(Option<String>) -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    if config.tenant_mode != TenantMode::Multi {
        return work(None).await;
    }

    let Some(code) = shop_code.map(str::trim).filter(|code| !code.is_empty()) else {
        return Err(AppError::validation("Shop code is required"));
    };
    let (tenant, shop_name) = tenants_service::lookup_shop_details(db, code)
        .await?
        .ok_or_else(unknown_shop)?;
    crate::core::tenancy::with_tenant(tenant, work(Some(shop_name))).await
}

fn unknown_shop_at_sign_in() -> AppError {
    AppError::unauthorized("Invalid shop code, username or password")
}

async fn login_unthrottled(
    db: &Db,
    config: &Config,
    body: LoginRequest,
    ip_address: Option<String>,
    user_agent: Option<String>,
    device_id: Option<String>,
) -> AppResult<LoginResponse> {
    let shop_code = body.shop_code.clone();
    in_shop_scope(
        db,
        config,
        shop_code.as_deref(),
        unknown_shop_at_sign_in,
        |shop_name| {
            login_in_scope(
                db, config, body, ip_address, user_agent, device_id, shop_name,
            )
        },
    )
    .await
}

async fn login_in_scope(
    db: &Db,
    config: &Config,
    body: LoginRequest,
    ip_address: Option<String>,
    user_agent: Option<String>,
    device_id: Option<String>,
    shop_name: Option<String>,
) -> AppResult<LoginResponse> {
    crate::core::logging::domain::tracked("auth.login", async move {
        if body.username.trim().is_empty() || body.password.is_empty() {
            return Err(AppError::validation("Username and password are required"));
        }

        let user = verify_account(db, &body.username, &body.password, shop_name.is_some()).await?;

        // In Personal mode with `allowStaffMultiDeviceSessions = false`, staff work from one
        // machine: while their shift is open, no other machine may sign in.
        if user.role == Role::Staff
            && !sessions::service::current_shift_policy(db)
                .await?
                .allows_staff_multi_device()
            && let Some(shift) = sessions::service::resolve_active_session(db, &user.id).await?
            && device_id.as_deref() != Some(shift.terminal_id.as_str())
        {
            return Err(AppError::conflict(
                codes::SESSION_OPEN_ON_OTHER_DEVICE,
                "Your shift is open on another machine. Close it there first.",
            ));
        }

        let fingerprint = users_service::fingerprint_for_login(db, &user).await?;
        let token = mint_access_token(
            config,
            &user,
            fingerprint,
            Duration::hours(config.jwt_expiry_hours),
        )?;

        record_login_session(db, &user, ip_address, user_agent).await?;

        Ok(LoginResponse {
            token,
            expires_in: config.jwt_expiry_hours * 3600,
            user,
            shop_name,
        })
    })
    .await
}

/// Checks the password and, in a multi-tenant deployment, that the shop is not suspended. Only
/// someone who proved the password learns the shop is suspended (shop codes are semi-public, so
/// this must not reveal it to a stranger).
async fn verify_account(db: &Db, username: &str, password: &str, in_shop: bool) -> AppResult<User> {
    let user = users_service::verify_credentials(db, username, password).await?;
    if in_shop
        && let Some(tenant_id) = crate::core::tenancy::current_tenant_id()
        && let Some(info) = tenants_service::suspension_of(db, &tenant_id).await?
    {
        return Err(tenants_service::suspended_error(&info));
    }
    Ok(user)
}

/// Signs an access token for `user`, carrying the role, its default permissions and the password
/// fingerprint that stops the token working once the password changes. The tenant comes from the
/// scope the caller is running in.
fn mint_access_token(
    config: &Config,
    user: &User,
    password_fingerprint: String,
    lifetime: Duration,
) -> AppResult<String> {
    let permissions: Vec<String> = roles::default_permissions(user.role)
        .iter()
        .map(|p| p.to_string())
        .collect();
    let exp = (Utc::now() + lifetime).timestamp() as usize;
    let claims = Claims {
        sub: user.id.clone(),
        exp,
        role: Some(user.role),
        permissions,
        tid: crate::core::tenancy::current_tenant_id(),
        scope: None,
        did: None,
        name: Some(user.name.clone()),
        pwv: Some(password_fingerprint),
    };
    Ok(encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(config.jwt_secret.as_bytes()),
    )?)
}

/// The mobile settings, or 404 while `MOBILE_AUTH=disabled`.
fn mobile_settings(config: &Config) -> AppResult<MobileAuthSettings> {
    match config.mobile_auth {
        MobileAuth::Enabled(settings) => Ok(settings),
        MobileAuth::Disabled => Err(AppError::not_found_with_code(
            "Mobile sign-in is not enabled on this server",
            codes::MOBILE_AUTH_DISABLED,
        )),
    }
}

/// The device description the app sent, checked for the sizes the table holds.
fn validated_device(body: &MobileLoginRequest) -> AppResult<Device> {
    let install_id = body.install_id.trim();
    if install_id.is_empty() || install_id.chars().count() > MAX_INSTALL_ID_CHARS {
        return Err(AppError::validation(format!(
            "installId must be 1 to {MAX_INSTALL_ID_CHARS} characters"
        )));
    }
    let device_name = body.device_name.trim();
    if device_name.is_empty() || device_name.chars().count() > MAX_DEVICE_NAME_CHARS {
        return Err(AppError::validation(format!(
            "deviceName must be 1 to {MAX_DEVICE_NAME_CHARS} characters"
        )));
    }
    Ok(Device {
        install_id: install_id.to_string(),
        device_name: device_name.to_string(),
        platform: body.platform,
    })
}

/// `POST /auth/mobile/login`: the web login for the shop owner's phone. Same credential check,
/// brute-force guard and audit row as `login`, but only an Admin may sign in, the access token is
/// short-lived, and a refresh token starts a new sign-in family.
pub(crate) async fn mobile_login(
    db: &Db,
    config: &Config,
    body: MobileLoginRequest,
    ip_address: Option<String>,
    user_agent: Option<String>,
) -> AppResult<MobileLoginResponse> {
    let settings = mobile_settings(config)?;
    let device = validated_device(&body)?;
    let limit_key = login_limit_key(body.shop_code.as_deref(), &body.username);
    let shop_code = body.shop_code.clone();
    throttled(
        limit_key,
        in_shop_scope(
            db,
            config,
            shop_code.as_deref(),
            unknown_shop_at_sign_in,
            |shop_name| {
                mobile_login_in_scope(
                    db, config, settings, body, device, ip_address, user_agent, shop_name,
                )
            },
        ),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn mobile_login_in_scope(
    db: &Db,
    config: &Config,
    settings: MobileAuthSettings,
    body: MobileLoginRequest,
    device: Device,
    ip_address: Option<String>,
    user_agent: Option<String>,
    shop_name: Option<String>,
) -> AppResult<MobileLoginResponse> {
    crate::core::logging::domain::tracked("auth.mobile_login", async move {
        if body.username.trim().is_empty() || body.password.is_empty() {
            return Err(AppError::validation("Username and password are required"));
        }

        let user = verify_account(db, &body.username, &body.password, shop_name.is_some()).await?;
        if user.role != Role::Admin {
            return Err(AppError::forbidden_with_code(
                "This app is for shop owners. Sign in with the owner (admin) account.",
                codes::ADMIN_REQUIRED,
            ));
        }

        let fingerprint = users_service::fingerprint_for_login(db, &user).await?;
        let token = mint_access_token(
            config,
            &user,
            fingerprint.clone(),
            Duration::minutes(settings.access_token_minutes),
        )?;
        let refresh = refresh_tokens::service::issue_family(
            db,
            &settings,
            &user.id,
            user.role,
            &fingerprint,
            &device,
        )
        .await?;

        record_login_session(db, &user, ip_address, user_agent).await?;

        Ok(MobileLoginResponse {
            token,
            expires_in: settings.access_token_minutes * 60,
            refresh_token: refresh.token,
            refresh_expires_at: refresh.expires_at,
            user,
            shop_name,
        })
    })
    .await
}

/// `POST /auth/refresh`: exchanges a refresh token for a new access token and a new refresh
/// token. The account is checked again every time, so a password change, a role change or a
/// deactivation ends the sign-in at its next refresh at the latest.
pub(crate) async fn refresh(
    db: &Db,
    config: &Config,
    request: RefreshRequest,
) -> AppResult<RefreshResponse> {
    let settings = mobile_settings(config)?;
    let shop_code = request.shop_code.clone();
    in_shop_scope(
        db,
        config,
        shop_code.as_deref(),
        unknown_shop_for_refresh,
        |_| refresh_in_scope(db, config, settings, request),
    )
    .await
}

fn unknown_shop_for_refresh() -> AppError {
    AppError::unauthorized_with_code(
        "The refresh token is not valid. Please sign in again.",
        codes::REFRESH_TOKEN_INVALID,
    )
}

async fn refresh_in_scope(
    db: &Db,
    config: &Config,
    settings: MobileAuthSettings,
    request: RefreshRequest,
) -> AppResult<RefreshResponse> {
    crate::core::logging::domain::tracked("auth.refresh", async move {
        // The token proves possession, so a suspended shop is refused straight away.
        if let Some(tenant_id) = crate::core::tenancy::current_tenant_id()
            && let Some(info) = tenants_service::suspension_of(db, &tenant_id).await?
        {
            return Err(tenants_service::suspended_error(&info));
        }

        let parent = refresh_tokens::service::redeem(db, &request.refresh_token).await?;
        let user_id = ObjectId::parse_str(&parent.user_id).map_err(|err| {
            AppError::internal(format!(
                "a stored refresh token has an invalid user id: {err}"
            ))
        })?;

        // Anything that changed about the account since the sign-in began ends it for good.
        let Some(account) = users_service::account_status(db, user_id).await? else {
            return Err(end_sign_in(
                db,
                &parent.family_key,
                codes::SESSION_REVOKED,
                "Account no longer exists",
            )
            .await);
        };
        if !account.is_active {
            return Err(end_sign_in(
                db,
                &parent.family_key,
                codes::USER_INACTIVE,
                "Account is deactivated",
            )
            .await);
        }
        if account.role != parent.role_at_issue
            || account.password_fingerprint != parent.password_fingerprint_at_issue
        {
            return Err(end_sign_in(
                db,
                &parent.family_key,
                codes::SESSION_REVOKED,
                "Your account changed. Please sign in again.",
            )
            .await);
        }

        let user = users_service::get_user(db, user_id).await?;
        let token = mint_access_token(
            config,
            &user,
            account.password_fingerprint,
            Duration::minutes(settings.access_token_minutes),
        )?;
        let next = refresh_tokens::service::rotate(db, &settings, &parent).await?;

        Ok(RefreshResponse {
            token,
            expires_in: settings.access_token_minutes * 60,
            refresh_token: next.token,
            refresh_expires_at: next.expires_at,
        })
    })
    .await
}

/// Revokes the sign-in and returns the 401 that tells the app to sign in again. If the revocation
/// itself fails, that failure is returned instead, so a sign-in is never left half ended.
async fn end_sign_in(
    db: &Db,
    family_key: &str,
    code: &'static str,
    message: &'static str,
) -> AppError {
    match refresh_tokens::service::revoke_family(
        db,
        family_key,
        refresh_tokens::service::Revocation::AccountChanged,
    )
    .await
    {
        Ok(()) => AppError::unauthorized_with_code(message, code),
        Err(err) => err,
    }
}

/// `POST /auth/logout`: ends the sign-in the refresh token belongs to. Authenticated by the
/// refresh token itself, so it still works after the access token expired. Succeeds for a token
/// that is unknown or already ended.
pub(crate) async fn logout(db: &Db, config: &Config, request: LogoutRequest) -> AppResult<()> {
    mobile_settings(config)?;
    let shop_code = request.shop_code.clone();
    in_shop_scope(
        db,
        config,
        shop_code.as_deref(),
        unknown_shop_for_refresh,
        |_| async move {
            crate::core::logging::domain::tracked("auth.logout", async move {
                refresh_tokens::service::logout(db, &request.refresh_token).await?;
                Ok::<(), AppError>(())
            })
            .await
        },
    )
    .await
}

async fn record_login_session(
    db: &Db,
    user: &User,
    ip_address: Option<String>,
    user_agent: Option<String>,
) -> AppResult<()> {
    let now = mongodb::bson::DateTime::now();
    repository::insert_login_session(
        db,
        LoginSessionDocument {
            id: None,
            key: generate_id(prefixes::LOGIN_SESSION),
            user_key: user.key.clone(),
            name_at_login: user.name.clone(),
            username_at_login: user.username.clone(),
            role_at_login: user.role,
            ip_address,
            user_agent,
            created_at: now,
            updated_at: now,
        },
    )
    .await?;
    Ok(())
}

/// Looks up a shop by its code and returns its display name (for branding the login screen).
pub(crate) async fn lookup_shop(db: &Db, code: &str) -> AppResult<ShopLookupResponse> {
    let (_, name) = tenants_service::lookup_shop_details(db, code)
        .await?
        .ok_or_else(|| AppError::not_found(format!("No shop found with code '{}'", code.trim())))?;
    Ok(ShopLookupResponse {
        shop_code: code.trim().to_ascii_lowercase(),
        name,
    })
}

/// Re-reads the account from Mongo rather than only decoding the JWT — the
/// one place a caller can discover mid-session that their account was
/// deactivated (or deleted) *since* their token was issued, since there is
/// no revocation/blacklist infra to push that information any other way.
pub(crate) async fn me(db: &Db, user_id: &str, identity_name: Option<&str>) -> AppResult<User> {
    let gone =
        || AppError::unauthorized_with_code("Account no longer exists", codes::USER_NOT_FOUND);
    let user = match ObjectId::parse_str(user_id) {
        Ok(object_id) => users_service::get_user(db, object_id)
            .await
            .map_err(|err| match err {
                AppError::NotFound { .. } => gone(),
                other => other,
            })?,
        // An identity-server token's subject is an `acc_...` id, not a local
        // ObjectId: an owner-scope identity token maps to the shop's Admin.
        Err(_) => users_service::find_user_for_identity(db, identity_name)
            .await?
            .ok_or_else(gone)?,
    };

    if !user.is_active {
        return Err(AppError::unauthorized_with_code(
            "This account has been deactivated",
            codes::USER_INACTIVE,
        ));
    }

    Ok(user)
}

/// Backs `PATCH /auth/me/preferences`: resolves the caller exactly like `me`
/// (so identity-server tokens work too), then updates only their own record.
pub(crate) async fn update_my_preferences(
    db: &Db,
    user_id: &str,
    identity_name: Option<&str>,
    changes: UpdateMyPreferencesRequest,
) -> AppResult<User> {
    let current = me(db, user_id, identity_name).await?;
    let object_id = ObjectId::parse_str(&current.id)
        .map_err(|_| AppError::unauthorized("Invalid token subject"))?;
    users_service::update_own_preferences(db, object_id, changes).await
}

fn hash_token(raw_token: &str) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(raw_token.as_bytes());
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

fn execute_dummy_hash() {
    use sha2::{Digest, Sha256};
    let _ = Sha256::digest(b"dummy_entropy_for_constant_time_forgot_password_defense");
}

fn generate_reset_token() -> String {
    use argon2::password_hash::rand_core::{OsRng, RngCore};
    let mut bytes = [0u8; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Initiates an Admin password reset request.
pub(crate) async fn forgot_password(
    db: &Db,
    config: &Config,
    req: ForgotPasswordRequest,
) -> AppResult<()> {
    if config.tenant_mode != crate::core::config::TenantMode::Multi {
        return forgot_password_in_scope(db, config, req, None).await;
    }

    let code = req
        .shop_code
        .clone()
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if code.is_empty() {
        return Err(AppError::validation("Shop code is required"));
    }

    let details = tenants_service::lookup_shop_details(db, &code).await?;
    let Some((tenant, _)) = details else {
        execute_dummy_hash();
        return Ok(());
    };

    crate::core::tenancy::with_tenant(
        tenant,
        forgot_password_in_scope(db, config, req, Some(code)),
    )
    .await
}

async fn forgot_password_in_scope(
    db: &Db,
    config: &Config,
    req: ForgotPasswordRequest,
    shop_code: Option<String>,
) -> AppResult<()> {
    let trimmed_id = req.identifier.trim();
    if trimmed_id.is_empty() {
        execute_dummy_hash();
        return Ok(());
    }

    let admin_opt = users_service::find_admin_document(db).await?;
    let Some(admin) = admin_opt else {
        execute_dummy_hash();
        return Ok(());
    };

    let username_matches = admin.username.eq_ignore_ascii_case(trimmed_id);
    let admin_email_matches = admin
        .email
        .as_deref()
        .map(str::trim)
        .is_some_and(|e| !e.is_empty() && e.eq_ignore_ascii_case(trimmed_id));

    let tenant_id_str = crate::core::tenancy::current_tenant().and_then(|t| match t {
        crate::core::tenancy::Tenant::Id(id) => Some(id.to_string()),
        _ => None,
    });
    let shop_profile = crate::modules::settings::service::get_shop_profile(db).await?;
    let shop_email_matches = !shop_profile.email.trim().is_empty()
        && shop_profile.email.trim().eq_ignore_ascii_case(trimmed_id);

    if !username_matches && !admin_email_matches && !shop_email_matches {
        execute_dummy_hash();
        return Ok(());
    }

    let recipient_email = admin
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .or_else(|| {
            let e = shop_profile.email.trim();
            if !e.is_empty() { Some(e) } else { None }
        })
        .map(str::to_string);

    let raw_token = generate_reset_token();
    let token_hash = hash_token(&raw_token);

    repository::invalidate_active_tokens_for_user(db, &admin.key).await?;

    let now = mongodb::bson::DateTime::now();
    let expires_at = mongodb::bson::DateTime::from_millis(now.timestamp_millis() + 15 * 60 * 1000);
    let token_key = crate::core::id::generate_id(prefixes::PASSWORD_RESET_TOKEN);

    let doc = crate::modules::auth::model::PasswordResetTokenDocument {
        id: None,
        key: token_key,
        user_key: admin.key.clone(),
        token_hash,
        expires_at,
        used_at: None,
        created_at: now,
        tenant_id: tenant_id_str,
    };
    repository::insert_token(db, doc).await?;

    if let (
        crate::core::config::EmailService::Brevo {
            api_key,
            base_url,
            reset_template_id,
            reset_link_base_url,
        },
        Some(to_email),
    ) = (&config.email_service, recipient_email)
    {
        let reset_link = if let Some(code) = &shop_code {
            format!("{reset_link_base_url}?token={raw_token}&shopCode={code}")
        } else {
            format!("{reset_link_base_url}?token={raw_token}")
        };
        let brevo = crate::clients::brevo::BrevoClient::new(
            base_url.clone(),
            api_key.clone(),
            *reset_template_id,
        );
        let to_name = admin.name.clone();
        let shop_code_clone = shop_code.clone();
        tokio::spawn(async move {
            if let Err(err) = brevo
                .send_password_reset(&to_email, &to_name, &reset_link, shop_code_clone.as_deref())
                .await
            {
                tracing::error!(%err, "failed to send password reset email via Brevo");
            }
        });
    }

    Ok(())
}

async fn find_and_validate_token(
    db: &Db,
    raw_token: &str,
) -> AppResult<crate::modules::auth::model::PasswordResetTokenDocument> {
    if raw_token.trim().is_empty() {
        return Err(AppError::custom(
            axum::http::StatusCode::BAD_REQUEST,
            codes::INVALID_OR_EXPIRED_RESET_TOKEN,
            "Password reset token is invalid or has expired",
        ));
    }
    let token_hash = hash_token(raw_token);
    let token = repository::find_token_by_hash(db, &token_hash)
        .await?
        .ok_or_else(|| {
            AppError::custom(
                axum::http::StatusCode::BAD_REQUEST,
                codes::INVALID_OR_EXPIRED_RESET_TOKEN,
                "Password reset token is invalid or has expired",
            )
        })?;

    if token.used_at.is_some() || token.expires_at.to_chrono() <= Utc::now() {
        return Err(AppError::custom(
            axum::http::StatusCode::BAD_REQUEST,
            codes::INVALID_OR_EXPIRED_RESET_TOKEN,
            "Password reset token is invalid or has expired",
        ));
    }

    Ok(token)
}

/// Verifies that a password reset token exists, has not expired, and has not been used.
pub(crate) async fn verify_reset_token(db: &Db, raw_token: &str) -> AppResult<()> {
    let token = find_and_validate_token(db, raw_token).await?;
    let _ = token;
    Ok(())
}

/// Consumes a valid password reset token and updates the Admin account's password.
pub(crate) async fn reset_password(db: &Db, raw_token: &str, new_password: &str) -> AppResult<()> {
    let token = find_and_validate_token(db, raw_token).await?;

    users_service::validate_password_strength(new_password)?;
    let password_hash = users_service::hash_password(new_password)?;

    repository::mark_token_used(db, &token.key).await?;

    if let Some(tenant_id) = &token.tenant_id {
        let tenant = crate::core::tenancy::Tenant::id(tenant_id)
            .map_err(|e| AppError::internal(format!("invalid tenant id on token: {e}")))?;
        crate::core::tenancy::with_tenant(tenant, async {
            let admin = users_service::find_admin_document(db)
                .await?
                .ok_or_else(|| {
                    AppError::not_found_with_code("User not found", codes::USER_NOT_FOUND)
                })?;
            let admin_id = admin.id.expect("persisted admin document must have an id");
            users_service::update_admin_password_and_bump_version(db, admin_id, &password_hash)
                .await
        })
        .await?;
    } else {
        let admin = users_service::find_admin_document(db)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code("User not found", codes::USER_NOT_FOUND)
            })?;
        let admin_id = admin.id.expect("persisted admin document must have an id");
        users_service::update_admin_password_and_bump_version(db, admin_id, &password_hash).await?;
    }

    Ok(())
}
