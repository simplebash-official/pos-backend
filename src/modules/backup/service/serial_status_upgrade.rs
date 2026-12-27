//! Upgrades a backup taken while a unit returned in sellable condition was saved as
//! `returned_resalable`.

use crate::domain::inventory::SerialStatus;
use crate::modules::inventory::migration::LEGACY_STATUS;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Rewrites, in memory, every serial number holding the legacy status exactly the way
/// `inventory::migration::migrate_sqlite` rewrites a live database: sold again when its return was
/// voided, back in stock otherwise. Must run after the warranty upgrade, which reads the old
/// status.
pub(super) fn upgrade_pre_serial_status_backup(tables: &mut HashMap<String, Vec<Value>>) {
    let voided: HashSet<String> = tables
        .get("credit_notes")
        .into_iter()
        .flatten()
        .filter(|note| note["status"] == "voided")
        .filter_map(|note| note["key"].as_str().map(str::to_string))
        .collect();
    for serial in tables.get_mut("product_serials").into_iter().flatten() {
        if serial["status"] != LEGACY_STATUS {
            continue;
        }
        let return_voided = serial["credit_note_key"]
            .as_str()
            .is_some_and(|note| voided.contains(note));
        if return_voided {
            serial["status"] = Value::from(SerialStatus::Sold.as_str());
        } else {
            serial["status"] = Value::from(SerialStatus::InStock.as_str());
            serial["invoice_key"] = Value::Null;
            serial["sold_at"] = Value::Null;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_returned_unit_is_in_stock_or_sold_again_when_the_return_was_voided() {
        let serial = |key: &str, status: &str, note: Value| {
            json!({"key": key, "status": status, "credit_note_key": note,
                   "invoice_key": "inv_1", "sold_at": "2026-11-01T05:00:00Z"})
        };
        let mut tables = HashMap::from([
            (
                "credit_notes".to_string(),
                vec![
                    json!({"key": "cn_kept", "status": "resolved"}),
                    json!({"key": "cn_voided", "status": "voided"}),
                ],
            ),
            (
                "product_serials".to_string(),
                vec![
                    serial("a", "returned_resalable", json!("cn_kept")),
                    serial("b", "returned_resalable", json!("cn_voided")),
                    serial("c", "sold", Value::Null),
                ],
            ),
        ]);

        upgrade_pre_serial_status_backup(&mut tables);

        let units = &tables["product_serials"];
        assert_eq!(units[0]["status"], "in_stock");
        assert_eq!(units[0]["invoice_key"], Value::Null);
        assert_eq!(units[0]["sold_at"], Value::Null);
        assert_eq!(units[0]["credit_note_key"], "cn_kept");
        assert_eq!(units[1]["status"], "sold");
        assert_eq!(units[1]["invoice_key"], "inv_1");
        assert_eq!(units[2]["status"], "sold");
    }
}
