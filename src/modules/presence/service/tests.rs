use super::presence_service::group_by_shop;
use crate::domain::users::Role;
use crate::modules::presence::repository::{SeenDesktop, SeenTab};
use mongodb::bson::DateTime as BsonDateTime;

fn tab(tenant: &str, user: &str, visible: bool, seen_ms: i64) -> SeenTab {
    SeenTab {
        tenant_id: tenant.into(),
        user_key: user.into(),
        name: format!("Name of {user}"),
        username: user.into(),
        role: Role::Staff,
        visible,
        last_seen_at: BsonDateTime::from_millis(seen_ms),
    }
}

#[test]
fn a_person_is_on_screen_when_any_tab_is_visible() {
    for tabs in [
        vec![tab("t1", "ann", true, 1), tab("t1", "ann", false, 2)],
        vec![tab("t1", "ann", false, 1), tab("t1", "ann", true, 2)],
    ] {
        let shops = group_by_shop(tabs, Vec::new());
        let users = &shops["t1"].web_users;
        assert_eq!(users.len(), 1, "one entry per person");
        assert!(users[0].on_screen);
        assert_eq!(users[0].last_seen_at.timestamp_millis(), 2, "newest tab");
    }
}

#[test]
fn a_person_with_only_hidden_tabs_is_in_the_background() {
    let tabs = vec![tab("t1", "ann", false, 1), tab("t1", "ann", false, 2)];
    let shops = group_by_shop(tabs, Vec::new());
    assert!(!shops["t1"].web_users[0].on_screen);
}

#[test]
fn shops_are_kept_apart_and_a_desktop_alone_makes_a_shop_online() {
    let desktop = SeenDesktop {
        tenant_id: "t2".into(),
        device_id: "dev_1".into(),
        last_seen: BsonDateTime::from_millis(5),
    };
    let shops = group_by_shop(
        vec![tab("t1", "bob", true, 1), tab("t1", "ann", true, 1)],
        vec![desktop],
    );
    let names: Vec<&str> = shops["t1"]
        .web_users
        .iter()
        .map(|user| user.user_key.as_str())
        .collect();
    assert_eq!(names, ["ann", "bob"], "by name");
    assert!(shops["t1"].desktops.is_empty());
    assert!(shops["t2"].web_users.is_empty());
    assert_eq!(shops["t2"].desktops[0].device_id, "dev_1");
}
