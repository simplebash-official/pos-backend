//! What the operator console (`cloud/admin-backend`) reads of one shop: its accounts, its sign-ins
//! and its recent activity. Every function runs inside the shop's tenant scope, which the caller
//! enters with `service::in_shop`; MongoDB only, like the directory itself.

mod shop_accounts;
mod shop_activities;
#[cfg(test)]
mod tests;

pub use shop_accounts::ShopLoginsQuery;
pub use shop_accounts::ShopLoginsResponse;
pub use shop_accounts::ShopUserResponse;
pub(crate) use shop_accounts::shop_logins;
pub(crate) use shop_accounts::shop_users;
pub use shop_activities::ShopActivitiesQuery;
pub use shop_activities::ShopActivitiesResponse;
pub use shop_activities::ShopActivityItem;
pub(crate) use shop_activities::shop_activities;
