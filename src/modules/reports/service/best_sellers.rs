//! What sold best: the one fold behind the dashboard, the mobile Home screen and the top products
//! report, so all three count returns and renamed products the same way.

use std::cmp::Reverse;
use std::collections::HashMap;

use crate::domain::billing::InvoiceItem;

/// What one product, or one line without a product, sold in all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BestSeller {
    pub product_key: Option<String>,
    pub name: String,
    pub sku: Option<String>,
    pub source_type: String,
    pub unit_price_cents: i64,
    /// Units sold and not returned.
    pub units: i64,
    /// What the kept units sold for.
    pub revenue_cents: i64,
    /// The discount on the kept units.
    pub discount_cents: i64,
}

/// A product is itself whatever it is called; any other line is known by its kind and name.
#[derive(Debug, PartialEq, Eq, Hash)]
enum SoldKey<'a> {
    Product(&'a str),
    Other { source_type: &'a str, name: &'a str },
}

/// Adds sold lines up, net of returns, best sellers first (units, then revenue, then name).
/// `lines` come oldest first, so a renamed product shows its latest name and price. A product
/// whose units were all returned is left out.
pub(crate) fn best_sellers<'a>(lines: impl Iterator<Item = &'a InvoiceItem>) -> Vec<BestSeller> {
    let mut by_key: HashMap<SoldKey, BestSeller> = HashMap::new();
    for line in lines {
        let kept = line.quantity - line.returned_quantity;
        if kept <= 0 {
            continue;
        }
        let key = match line.product_key.as_deref() {
            Some(product_key) => SoldKey::Product(product_key),
            None => SoldKey::Other {
                source_type: &line.source_type,
                name: &line.name,
            },
        };
        let (units, revenue_cents, discount_cents) = by_key.get(&key).map_or((0, 0, 0), |sold| {
            (sold.units, sold.revenue_cents, sold.discount_cents)
        });
        by_key.insert(
            key,
            BestSeller {
                product_key: line.product_key.clone(),
                name: line.name.clone(),
                sku: line.sku.clone(),
                source_type: line.source_type.clone(),
                unit_price_cents: line.unit_price_cents,
                units: units + kept,
                revenue_cents: revenue_cents + share(line.total_cents, kept, line.quantity),
                discount_cents: discount_cents + share(line.discount_cents, kept, line.quantity),
            },
        );
    }
    let mut sold: Vec<BestSeller> = by_key.into_values().collect();
    sold.sort_by(|a, b| {
        (Reverse(a.units), Reverse(a.revenue_cents), &a.name).cmp(&(
            Reverse(b.units),
            Reverse(b.revenue_cents),
            &b.name,
        ))
    });
    sold
}

/// `amount_cents` for `kept` of `quantity` units, rounded half up. `quantity` is more than zero.
fn share(amount_cents: i64, kept: i64, quantity: i64) -> i64 {
    let (amount, kept, quantity) = (
        i128::from(amount_cents),
        i128::from(kept),
        i128::from(quantity),
    );
    i64::try_from((amount * kept * 2 + quantity) / (quantity * 2))
        .expect("a share of an amount is no larger than the amount")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn line(key: Option<&str>, name: &str, sold: (i64, i64), total: i64) -> InvoiceItem {
        serde_json::from_value(json!({
            "productKey": key, "name": name, "unitPriceCents": 500, "quantity": sold.0,
            "returnedQuantity": sold.1, "discountCents": 40, "totalCents": total,
            "sourceType": if key.is_some() { "retail" } else { "charge" },
            "serialNumbers": [], "batchAllocations": []
        }))
        .expect("the line is valid")
    }

    #[test]
    fn lines_of_one_product_add_up_and_the_best_seller_is_first() {
        let lines = [
            line(Some("a"), "Cable", (2, 0), 1000),
            line(Some("b"), "Cover", (5, 0), 500),
            line(Some("a"), "Cable 1m", (1, 0), 500),
        ];
        let sold = best_sellers(lines.iter());
        assert_eq!(sold[0].name, "Cover");
        assert_eq!(
            (sold[1].name.as_str(), sold[1].units, sold[1].revenue_cents),
            ("Cable 1m", 3, 1500)
        );
    }

    #[test]
    fn returned_units_leave_with_their_share_of_the_money() {
        let sold = best_sellers([line(Some("a"), "Cable", (4, 1), 1000)].iter());
        assert_eq!(
            (sold[0].units, sold[0].revenue_cents, sold[0].discount_cents),
            (3, 750, 30)
        );
    }

    #[test]
    fn a_fully_returned_product_is_left_out() {
        assert!(best_sellers([line(Some("a"), "Cable", (2, 2), 1000)].iter()).is_empty());
    }

    #[test]
    fn ties_on_units_go_to_the_higher_revenue() {
        let lines = [
            line(Some("a"), "Cable", (1, 0), 100),
            line(Some("b"), "Cover", (1, 0), 900),
        ];
        assert_eq!(best_sellers(lines.iter())[0].name, "Cover");
    }

    #[test]
    fn lines_without_a_product_are_told_apart_by_name() {
        let lines = [
            line(None, "Delivery", (1, 0), 100),
            line(None, "Delivery", (1, 0), 100),
            line(None, "Setup", (1, 0), 100),
        ];
        let units: Vec<i64> = best_sellers(lines.iter()).iter().map(|s| s.units).collect();
        assert_eq!(units, [2, 1]);
    }
}
