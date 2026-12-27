use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::calculate_pagination;
use crate::domain::auth::LoginSession;
use crate::domain::users::Role;
use crate::modules::auth::service as auth_service;
use crate::modules::users::service as users_service;
use chrono::{DateTime, Utc};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::{IntoParams, ToSchema};

/// The shop's accounts, oldest first, each with its most recent sign-in. A removed account is not
/// one of them.
pub(crate) async fn shop_users(db: &Db) -> AppResult<Vec<ShopUserResponse>> {
    let mut users = users_service::list_shop_users(db).await?;
    users.sort_by_key(|user| user.created_at);
    let last_logins = last_logins(db).await?;
    Ok(users
        .into_iter()
        .map(|user| ShopUserResponse {
            last_login_at: last_logins.get(&user.key).copied(),
            id: user.id,
            key: user.key,
            username: user.username,
            name: user.name,
            role: user.role,
            is_active: user.is_active,
            employee_key: user.employee_key,
            created_at: user.created_at,
            updated_at: user.updated_at,
        })
        .collect())
}

/// The newest sign-in of each account, by account key.
async fn last_logins(db: &Db) -> AppResult<HashMap<String, DateTime<Utc>>> {
    let mongo = db
        .as_mongo()
        .ok_or_else(|| AppError::internal("shop users requires MongoDB"))?;
    let mut rows = mongo
        .collection::<Document>("login_sessions")
        .aggregate(vec![
            doc! { "$group": { "_id": "$user_key", "last": { "$max": "$created_at" } } },
        ])
        .await?;
    let mut last_logins = HashMap::new();
    while let Some(row) = rows.try_next().await? {
        if let Ok(user_key) = row.get_str("_id")
            && let Ok(last) = row.get_datetime("last")
        {
            last_logins.insert(user_key.to_string(), last.to_chrono());
        }
    }
    Ok(last_logins)
}

/// One page of the shop's sign-ins, newest first.
pub(crate) async fn shop_logins(db: &Db, query: ShopLoginsQuery) -> AppResult<ShopLoginsResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 25, 100);
    let user_key = query
        .user_key
        .as_deref()
        .map(str::trim)
        .filter(|key| !key.is_empty());
    let (items, total) = auth_service::login_history(db, user_key, skip, limit).await?;
    Ok(ShopLoginsResponse {
        items,
        total,
        page,
        limit,
    })
}

/// A single POS staff account belonging to a shop tenant.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShopUserResponse {
    pub id: String,
    pub key: String,
    pub username: String,
    pub name: String,
    pub role: Role,
    pub is_active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub employee_key: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_login_at: Option<DateTime<Utc>>,
}

/// Query parameters for GET /tenants/{tenant_id}/logins.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ShopLoginsQuery {
    pub user_key: Option<String>,
    pub page: Option<u64>,
    pub limit: Option<u64>,
}

/// Paginated login sessions result.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ShopLoginsResponse {
    pub items: Vec<LoginSession>,
    pub total: u64,
    pub page: u64,
    pub limit: u64,
}
