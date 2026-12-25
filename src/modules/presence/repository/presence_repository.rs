use crate::clients::db::Db;
use crate::clients::tenant_db::TenantDatabase;
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::domain::users::{Role, User};
use crate::modules::presence::model::WebPresenceDocument;
use crate::modules::sync::cloud_store;
use futures_util::TryStreamExt;
use mongodb::bson::DateTime as BsonDateTime;
use mongodb::bson::doc;
use serde::Deserialize;
use uuid::Uuid;

const WEB_PRESENCE: &str = "web_presence";

/// What the snapshot reads of a tab, with the shop it belongs to.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::presence) struct SeenTab {
    pub tenant_id: String,
    pub user_key: String,
    pub name: String,
    pub username: String,
    pub role: Role,
    pub visible: bool,
    pub last_seen_at: BsonDateTime,
}

/// What the snapshot reads of a registered desktop, with the shop it belongs to.
#[derive(Debug, Clone, Deserialize)]
pub(in crate::modules::presence) struct SeenDesktop {
    pub tenant_id: String,
    pub device_id: String,
    pub last_seen: BsonDateTime,
}

fn mongo(db: &Db) -> AppResult<&TenantDatabase> {
    db.as_mongo()
        .ok_or_else(|| AppError::internal("presence requires MongoDB (TENANT_MODE=multi)"))
}

/// Records that `user` has the POS open in `tab_id` of the caller's shop.
pub(in crate::modules::presence) async fn upsert_tab(
    db: &Db,
    tab_id: Uuid,
    user: &User,
    visible: bool,
) -> AppResult<()> {
    let now = BsonDateTime::now();
    mongo(db)?
        .collection::<WebPresenceDocument>(WEB_PRESENCE)
        .update_one(
            doc! { "tab_id": tab_id.to_string() },
            doc! {
                "$set": {
                    "user_key": &user.key,
                    "name": &user.name,
                    "username": &user.username,
                    "role": user.role.as_str(),
                    "visible": visible,
                    "last_seen_at": now,
                    "updated_at": now,
                },
                "$setOnInsert": { "key": generate_id("wpr"), "created_at": now },
            },
        )
        .upsert(true)
        .await?;
    Ok(())
}

/// Forgets a tab of the caller's shop. A tab that is already gone is not an error.
pub(in crate::modules::presence) async fn delete_tab(db: &Db, tab_id: Uuid) -> AppResult<()> {
    mongo(db)?
        .collection::<WebPresenceDocument>(WEB_PRESENCE)
        .delete_one(doc! { "tab_id": tab_id.to_string() })
        .await?;
    Ok(())
}

/// Every shop's tabs heard from at or after `since`.
pub(in crate::modules::presence) async fn tabs_seen_since(
    db: &Db,
    since: BsonDateTime,
) -> AppResult<Vec<SeenTab>> {
    let cursor = mongo(db)?
        .unscoped()
        .collection::<SeenTab>(WEB_PRESENCE)
        .find(doc! { "last_seen_at": { "$gte": since } })
        .await?;
    Ok(cursor.try_collect().await?)
}

/// Every shop's desktops that synced at or after `since` and were not revoked.
pub(in crate::modules::presence) async fn desktops_seen_since(
    db: &Db,
    since: BsonDateTime,
) -> AppResult<Vec<SeenDesktop>> {
    let cursor = mongo(db)?
        .unscoped()
        .collection::<SeenDesktop>(cloud_store::DEVICES)
        .find(doc! { "last_seen": { "$gte": since }, "revoked": { "$ne": true } })
        .await?;
    Ok(cursor.try_collect().await?)
}
