use crate::clients::db::Db;
use crate::modules::refresh_tokens::service;
use std::time::Duration;

/// How often ended mobile sign-ins are removed.
const PURGE_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

/// Removes refresh tokens whose sign-in ended or was revoked a while ago, once at start and then
/// daily, forever. A failed run is logged and retried at the next turn: nothing depends on it.
pub async fn run_refresh_token_purge(db: Db) -> ! {
    let mut ticks = tokio::time::interval(PURGE_EVERY);
    loop {
        ticks.tick().await;
        match service::purge_ended(&db).await {
            Ok(0) => {}
            Ok(removed) => tracing::info!(removed, "ended refresh tokens removed"),
            Err(err) => tracing::warn!(%err, "refresh token purge failed"),
        }
    }
}
