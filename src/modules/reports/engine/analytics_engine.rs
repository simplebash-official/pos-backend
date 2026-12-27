use super::cache::{ReportsCache, build_scoped_cache_key, tenant_tag};
use super::feed::build_engine_feed;
use super::indexes::ensure_analytics_indexes;
use super::singleflight::SingleFlightGroup;
use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::core::tenancy::{DENY_TENANT, Tenant};
use crate::core::utils::shop_today;
use crate::domain::reports::{EngineFeedQuery, EngineFeedResponse, EngineMetadata};
use chrono::{Duration, Utc};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone)]
/// Serves analytics feeds from a tagged in-memory cache, coalescing concurrent identical queries.
pub struct AnalyticsEngine {
    pub(super) db: Db,
    pub(super) cache: Arc<ReportsCache>,
    pub(super) singleflight: Arc<SingleFlightGroup<Value>>,
}

impl AnalyticsEngine {
    #[must_use]
    /// An engine reading from `db` with an empty cache.
    pub fn new(db: Db) -> Self {
        Self {
            db,
            cache: Arc::new(ReportsCache::new()),
            singleflight: Arc::new(SingleFlightGroup::new()),
        }
    }

    /// Run background index verification on MongoDB collections.
    pub async fn init(&self) {
        if let Some(mongo_db) = self.db.as_mongo() {
            ensure_analytics_indexes(mongo_db.unscoped()).await;
        }
    }

    /// Tenant the calling request is confined to (`None` on single-shop
    /// deployments). Read at call time from the ambient request tenant, so it is
    /// part of every cache/singleflight key and of every invalidation.
    pub(super) fn tenant_scope(&self) -> Option<String> {
        match self.db.as_mongo().map(|m| m.effective_tenant()) {
            Some(Tenant::Id(id)) => Some(id.to_string()),
            Some(Tenant::Deny) => Some(DENY_TENANT.to_string()),
            _ => None,
        }
    }

    /// Access database handle.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// Fetches a section feed through the high-performance cache and singleflight engine.
    pub async fn get_feed(&self, query: EngineFeedQuery) -> AppResult<EngineFeedResponse> {
        let start_time = Instant::now();
        let bypass_cache = query.bypass_cache.unwrap_or(false);

        let section = query.section.as_deref().unwrap_or("overview");
        let preset = query.preset.as_deref().unwrap_or("");
        // "Yesterday" and "last month" are other days tomorrow.
        let today = shop_today();
        let from = query.from.as_deref().unwrap_or("");
        let to = query.to.as_deref().unwrap_or("");
        let gran = query.granularity.as_deref().unwrap_or("");
        let cmp = query.compare_previous.unwrap_or(false);
        let limit = query
            .limit
            .map(|limit| limit.to_string())
            .unwrap_or_default();
        let sort_by = query.sort_by.as_deref().unwrap_or("");
        let group_by = query.group_by.as_deref().unwrap_or("");

        let scope = self.tenant_scope();
        let cache_key = build_scoped_cache_key(
            scope.as_deref(),
            "feed",
            &format!(
                "{section}:{today}:{preset}:{from}:{to}:{gran}:{cmp}:{limit}:{sort_by}:{group_by}"
            ),
        );

        // 1. Check in-memory cache unless bypassed
        if !bypass_cache
            && let Some(hit) = self.cache.get(&cache_key)
            && let Ok(mut feed) = serde_json::from_value::<EngineFeedResponse>(hit.value)
        {
            feed.meta = EngineMetadata {
                execution_time_ms: start_time.elapsed().as_millis() as u64,
                cache_hit: true,
                cached_at: hit.cached_at,
                cache_status: format!("HIT (TTL: {}s remaining)", hit.ttl_remaining_secs),
            };
            return Ok(feed);
        }

        // 2. Cache miss: execute via singleflight coalescer. A calculation started before a write
        // cleared the cache is not shared with a request made after it.
        let clearings = self.cache.clearings();
        let flight_key = format!("{cache_key}:{clearings}");
        let db = self.db.clone();
        let query_clone = query.clone();

        let computed_val = self
            .singleflight
            .work(&flight_key, move || async move {
                let initial_meta = EngineMetadata {
                    execution_time_ms: 0,
                    cache_hit: false,
                    cached_at: Utc::now(),
                    cache_status: "MISS".to_string(),
                };

                let feed = build_engine_feed(&db, &query_clone, initial_meta).await?;
                serde_json::to_value(feed).map_err(|e| AppError::internal(e.to_string()))
            })
            .await?;

        let mut feed: EngineFeedResponse = serde_json::from_value(computed_val.clone())
            .map_err(|e| AppError::internal(e.to_string()))?;

        // 3. A period that is over changes only through a write, which clears the cache. An open one
        // also changes as time passes, and so do the ages of the debts in these two sections.
        let ages_debts = matches!(section, "customers" | "all");
        let ttl = if ages_debts || feed.period_end > Utc::now() {
            Duration::seconds(60)
        } else {
            Duration::hours(24)
        };

        let mut tags = vec!["reports".to_string(), section.to_string()];
        if let Some(t) = &scope {
            tags.push(tenant_tag(t));
        }

        self.cache
            .set(cache_key, computed_val, ttl, tags, clearings);

        // Update timing metadata
        feed.meta.execution_time_ms = start_time.elapsed().as_millis() as u64;
        feed.meta.cache_status = "MISS (Calculated & Cached)".to_string();

        Ok(feed)
    }

    /// Invalidate entries by tag.
    pub fn invalidate_tag(&self, tag: &str) -> usize {
        match self.tenant_scope() {
            None => self.cache.invalidate_tag(tag),
            Some(t) => self.cache.invalidate_matching(&[tag, &tenant_tag(&t)]),
        }
    }

    /// Drops every cached report of the shop. A write can change a period that is over (voiding
    /// last month's bill), so every write that moves a figure calls this.
    pub fn invalidate_all(&self) -> usize {
        match self.tenant_scope() {
            None => self.cache.invalidate_all(),
            Some(t) => self.cache.invalidate_matching(&[&tenant_tag(&t)]),
        }
    }
}
