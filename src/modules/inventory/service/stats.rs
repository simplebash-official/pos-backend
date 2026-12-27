//! The Inventory & Stock header figures (`GET /inventory/stats`).

use crate::clients::db::Db;

use crate::core::error::AppResult;

use crate::domain::inventory::InventoryMetrics;

use crate::modules::inventory::repository;

/// Counts the products, categories and subcategories, and the products at or below their alert level.
pub async fn get_inventory_stats(db: &Db) -> AppResult<InventoryMetrics> {
    let (total_items, low_stock_alerts) = repository::product::count_stats(db).await?;
    let total_categories = repository::category::count_categories(db).await?;
    let total_subcategories = repository::subcategory::count_subcategories(db).await?;

    Ok(InventoryMetrics {
        total_items,
        total_categories,
        total_subcategories,
        low_stock_alerts,
    })
}
