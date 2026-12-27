use super::super::dates;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::reports::{
    InventoryValuationResponse, TopProductEntry, TopProductsQuery, TopProductsResponse,
};
use crate::modules::reports::repository;
use crate::modules::reports::service::best_sellers::best_sellers;
use std::cmp::Reverse;

/// Computes inventory stock valuation at cost vs retail price, potential profit, and low-stock alerts.
pub(crate) async fn get_inventory_valuation(db: &Db) -> AppResult<InventoryValuationResponse> {
    repository::inventory_valuation::aggregate_inventory_valuation(db).await
}

/// Generates a list of top-selling products ranked by revenue or volume sold.
pub(crate) async fn get_top_products(
    db: &Db,
    query: TopProductsQuery,
) -> AppResult<TopProductsResponse> {
    let (start, end) = dates::parse_date_range_tz(
        query.preset.as_deref(),
        query.from.as_deref(),
        query.to.as_deref(),
    )?;

    let limit = query.limit.unwrap_or(10).clamp(1, 100);

    let lines = repository::sales::sold_lines(db, start, end).await?;
    let mut sold = best_sellers(lines.iter());
    if query.sort_by.as_deref() != Some("quantity") {
        sold.sort_by_key(|entry| Reverse(entry.revenue_cents));
    }
    let products: Vec<TopProductEntry> = sold
        .into_iter()
        .take(limit as usize)
        .map(|entry| TopProductEntry {
            product_key: entry.product_key,
            name: entry.name,
            sku: entry.sku,
            source_type: entry.source_type,
            units_sold: entry.units,
            total_revenue_cents: entry.revenue_cents,
            total_discount_cents: entry.discount_cents,
        })
        .collect();

    let mut total_units_sold = 0;
    let mut total_revenue_cents = 0;

    for p in &products {
        total_units_sold += p.units_sold;
        total_revenue_cents += p.total_revenue_cents;
    }

    Ok(TopProductsResponse {
        products,
        total_units_sold,
        total_revenue_cents,
    })
}
