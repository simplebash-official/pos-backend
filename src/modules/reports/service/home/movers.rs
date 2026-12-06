//! `GET /reports/home/movers`: what sold best today, with what is left on the shelf.

use super::today;
use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::billing::Invoice;
use crate::domain::reports::{HomeMover, HomeMoversResponse};
use crate::modules::inventory;
use chrono::Utc;
use std::collections::HashMap;

/// Products listed.
const LIMIT: usize = 10;

/// One bill line of a catalogue product, before grouping.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SoldLine {
    product_key: String,
    name: String,
    quantity: i64,
    returned_quantity: i64,
    total_cents: i64,
}

/// What one product sold in all.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Sold {
    product_key: String,
    name: String,
    units: i64,
    revenue_cents: i64,
}

pub(crate) async fn get_home_movers(db: &Db) -> AppResult<HomeMoversResponse> {
    let invoices = today::invoices(db).await?;
    let mut sold = group(&lines_of(&invoices));
    sold.truncate(LIMIT);
    let keys: Vec<String> = sold.iter().map(|s| s.product_key.clone()).collect();
    let products = inventory::service::product::get_products_by_keys(db, &keys).await?;
    let by_key: HashMap<&str, _> = products.iter().map(|p| (p.key.as_str(), p)).collect();

    let movers = sold
        .into_iter()
        .map(|s| {
            let product = by_key.get(s.product_key.as_str());
            HomeMover {
                category: product.map(|p| p.category.clone()),
                stock_quantity: product.filter(|p| !p.is_service).map(|p| p.stock_quantity),
                alert_level: product.and_then(|p| p.min_stock_threshold),
                product_key: s.product_key,
                name: s.name,
                units_sold: s.units,
                revenue_cents: s.revenue_cents,
            }
        })
        .collect();
    Ok(HomeMoversResponse {
        server_time: Utc::now(),
        movers,
        limit: LIMIT as u64,
    })
}

/// The catalogue-product lines of the bills; jobs, charges and ad-hoc lines have no product.
fn lines_of(invoices: &[Invoice]) -> Vec<SoldLine> {
    invoices
        .iter()
        .flat_map(|invoice| &invoice.items)
        .filter_map(|item| {
            Some(SoldLine {
                product_key: item.product_key.clone()?,
                name: item.name.clone(),
                quantity: item.quantity,
                returned_quantity: item.returned_quantity,
                total_cents: item.total_cents,
            })
        })
        .collect()
}

/// Adds the lines up per product, net of returns, best sellers first (units, then revenue, then
/// name). A product whose units were all returned is left out.
fn group(lines: &[SoldLine]) -> Vec<Sold> {
    let mut by_key: HashMap<&str, Sold> = HashMap::new();
    for line in lines {
        let net = line.quantity - line.returned_quantity;
        if net <= 0 || line.quantity == 0 {
            continue;
        }
        // The line's amount for the units that were kept, rounded half up.
        let kept = (i128::from(line.total_cents) * i128::from(net) * 2 + i128::from(line.quantity))
            / (i128::from(line.quantity) * 2);
        let entry = by_key
            .entry(line.product_key.as_str())
            .or_insert_with(|| Sold {
                product_key: line.product_key.clone(),
                name: line.name.clone(),
                units: 0,
                revenue_cents: 0,
            });
        entry.units += net;
        entry.revenue_cents +=
            i64::try_from(kept).expect("a line amount fits i64 after pro-rating");
    }
    let mut sold: Vec<Sold> = by_key.into_values().collect();
    sold.sort_by(|a, b| {
        b.units
            .cmp(&a.units)
            .then_with(|| b.revenue_cents.cmp(&a.revenue_cents))
            .then_with(|| a.name.cmp(&b.name))
    });
    sold
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(key: &str, quantity: i64, returned: i64, total: i64) -> SoldLine {
        SoldLine {
            product_key: key.to_owned(),
            name: key.to_uppercase(),
            quantity,
            returned_quantity: returned,
            total_cents: total,
        }
    }

    #[test]
    fn lines_of_one_product_add_up_and_the_best_seller_is_first() {
        let sold = group(&[
            line("a", 2, 0, 1000),
            line("b", 5, 0, 500),
            line("a", 1, 0, 500),
        ]);
        assert_eq!(sold[0].product_key, "b");
        assert_eq!(sold[1].units, 3);
        assert_eq!(sold[1].revenue_cents, 1500);
    }

    #[test]
    fn returned_units_leave_with_their_share_of_the_money() {
        let sold = group(&[line("a", 4, 1, 1000)]);
        assert_eq!(sold[0].units, 3);
        assert_eq!(sold[0].revenue_cents, 750);
    }

    #[test]
    fn a_fully_returned_product_is_left_out() {
        assert!(group(&[line("a", 2, 2, 1000)]).is_empty());
    }

    #[test]
    fn ties_on_units_go_to_the_higher_revenue() {
        let sold = group(&[line("a", 1, 0, 100), line("b", 1, 0, 900)]);
        assert_eq!(sold[0].product_key, "b");
    }
}
