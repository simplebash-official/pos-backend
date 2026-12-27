//! `GET /reports/home/movers`: what sold best today, with what is left on the shelf.

use super::today;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::reports::{HomeMover, HomeMoversResponse};
use crate::modules::inventory;
use crate::modules::reports::service::best_sellers::best_sellers;
use chrono::Utc;
use std::collections::HashMap;

/// Products listed.
const LIMIT: usize = 10;

pub(crate) async fn get_home_movers(db: &Db) -> AppResult<HomeMoversResponse> {
    let invoices = today::invoices(db).await?;
    // Jobs, charges and ad-hoc lines have no catalogue product. Bills come newest first.
    let lines = invoices
        .iter()
        .rev()
        .flat_map(|invoice| &invoice.items)
        .filter(|item| item.product_key.is_some());
    let mut sold = best_sellers(lines);
    sold.truncate(LIMIT);
    let keys: Vec<String> = sold.iter().filter_map(|s| s.product_key.clone()).collect();
    let products = inventory::service::product::get_products_by_keys(db, &keys).await?;
    let by_key: HashMap<&str, _> = products.iter().map(|p| (p.key.as_str(), p)).collect();

    let movers = sold
        .into_iter()
        .filter_map(|s| {
            let product_key = s.product_key?;
            let product = by_key.get(product_key.as_str());
            Some(HomeMover {
                category: product.map(|p| p.category.clone()),
                stock_quantity: product.filter(|p| !p.is_service).map(|p| p.stock_quantity),
                alert_level: product.and_then(|p| p.min_stock_threshold),
                product_key,
                name: s.name,
                units_sold: s.units,
                revenue_cents: s.revenue_cents,
            })
        })
        .collect();
    Ok(HomeMoversResponse {
        server_time: Utc::now(),
        movers,
        limit: LIMIT as u64,
    })
}
