use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::middleware::auth::CurrentUser;
use crate::modules::auth::service as auth_service;
use crate::modules::presence::model::{OnlineDesktop, OnlineShop, OnlineWebUser, PresenceSnapshot};
use crate::modules::presence::repository;
use crate::modules::presence::repository::{SeenDesktop, SeenTab};
use crate::modules::tenants::repository as tenants_repository;
use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::DateTime as BsonDateTime;
use std::collections::BTreeMap;
use uuid::Uuid;

/// How long after its last contact a browser or desktop still counts as online. Browsers beat
/// every 50 s, and a desktop's stamp can be just under 120 s old between two syncs, so this lets
/// either miss a moment without flickering offline.
pub const ONLINE_WINDOW: TimeDelta = TimeDelta::seconds(150);

/// Who is online in one shop, by tenant id.
#[derive(Debug, Default)]
pub(super) struct ShopPresence {
    pub(super) web_users: Vec<OnlineWebUser>,
    pub(super) desktops: Vec<OnlineDesktop>,
}

/// Records that the caller has the POS open in `tab_id`.
pub(in crate::modules::presence) async fn record_tab(
    db: &Db,
    caller: &CurrentUser,
    tab_id: Uuid,
    visible: bool,
) -> AppResult<()> {
    let user = auth_service::me(db, &caller.user_id, caller.name.as_deref()).await?;
    repository::upsert_tab(db, tab_id, &user, visible).await
}

/// Forgets a tab that closed or signed out.
pub(in crate::modules::presence) async fn forget_tab(db: &Db, tab_id: Uuid) -> AppResult<()> {
    repository::delete_tab(db, tab_id).await
}

/// Everyone heard from within [`ONLINE_WINDOW`] before `now`, in every shop.
pub async fn snapshot(db: &Db, now: DateTime<Utc>) -> AppResult<PresenceSnapshot> {
    let since = BsonDateTime::from_chrono(now - ONLINE_WINDOW);
    let tabs = repository::tabs_seen_since(db, since).await?;
    let desktops = repository::desktops_seen_since(db, since).await?;
    let mut online = group_by_shop(tabs, desktops);

    let tenant_ids: Vec<&str> = online.keys().map(String::as_str).collect();
    let tenants = tenants_repository::find_tenants_by_keys(db, &tenant_ids).await?;
    // A shop removed from the directory moments ago has no name to show and is left out.
    let mut shops: Vec<OnlineShop> = tenants
        .into_iter()
        .filter_map(|tenant| {
            let presence = online.remove(&tenant.key)?;
            Some(OnlineShop {
                tenant_id: tenant.key,
                shop_code: tenant.shop_code,
                name: tenant.name,
                web_users: presence.web_users,
                desktops: presence.desktops,
            })
        })
        .collect();
    shops.sort_by_cached_key(|shop| (shop.name.to_lowercase(), shop.tenant_id.clone()));
    Ok(PresenceSnapshot {
        generated_at: now,
        online_window_secs: ONLINE_WINDOW.num_seconds(),
        shops,
    })
}

/// Sorts tabs and desktops into their shops, one entry per person however many tabs they have.
pub(super) fn group_by_shop(
    mut tabs: Vec<SeenTab>,
    desktops: Vec<SeenDesktop>,
) -> BTreeMap<String, ShopPresence> {
    // Oldest first, so a person's entry ends up with what their newest tab says.
    tabs.sort_by_key(|tab| tab.last_seen_at);
    let mut users: BTreeMap<(String, String), OnlineWebUser> = BTreeMap::new();
    for tab in tabs {
        let person = (tab.tenant_id, tab.user_key.clone());
        let another_tab_visible = users.get(&person).is_some_and(|user| user.on_screen);
        users.insert(
            person,
            OnlineWebUser {
                user_key: tab.user_key,
                name: tab.name,
                username: tab.username,
                role: tab.role,
                on_screen: tab.visible || another_tab_visible,
                last_seen_at: tab.last_seen_at.to_chrono(),
            },
        );
    }

    let mut shops: BTreeMap<String, ShopPresence> = BTreeMap::new();
    for ((tenant_id, _), user) in users {
        shops.entry(tenant_id).or_default().web_users.push(user);
    }
    for desktop in desktops {
        let shop = shops.entry(desktop.tenant_id).or_default();
        shop.desktops.push(OnlineDesktop {
            device_id: desktop.device_id,
            last_seen_at: desktop.last_seen.to_chrono(),
        });
    }
    for shop in shops.values_mut() {
        shop.web_users
            .sort_by_cached_key(|user| (user.name.to_lowercase(), user.user_key.clone()));
        shop.desktops.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    }
    shops
}
