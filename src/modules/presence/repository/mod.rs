//! Storage of `web_presence`, and the cross-shop reads behind the operator snapshot.

mod presence_repository;

pub(super) use presence_repository::SeenDesktop;
pub(super) use presence_repository::SeenTab;
pub(super) use presence_repository::delete_tab;
pub(super) use presence_repository::desktops_seen_since;
pub(super) use presence_repository::tabs_seen_since;
pub(super) use presence_repository::upsert_tab;
