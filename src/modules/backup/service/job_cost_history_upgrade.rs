//! Upgrades a backup taken before delivered jobs recorded their hand-back time and before every
//! billed job line carried its cost.

use crate::modules::billing::migration::{CostedLine, TicketKind, missing_line_costs};
use serde_json::{Value, json};
use std::collections::HashMap;

/// Rewrites such a backup in memory exactly the way
/// `billing::migration::migrate_job_cost_history_sqlite` rewrites a live database. An invoice row
/// that cannot be read keeps its lines as they are.
pub(super) fn upgrade_pre_job_cost_history_backup(tables: &mut HashMap<String, Vec<Value>>) {
    let mut job_costs = HashMap::new();
    for (table, kind) in [
        ("repairs", TicketKind::Repair),
        ("print_jobs", TicketKind::PrintJob),
    ] {
        for row in tables.get_mut(table).into_iter().flatten() {
            if let (Some(key), Some(cost)) = (
                row.get("key").and_then(Value::as_str),
                row.get("cost_cents").and_then(Value::as_i64),
            ) {
                job_costs.insert((kind, key.to_string()), cost);
            }
            let delivered = row.get("status").and_then(Value::as_str) == Some("delivered");
            let undated = row.get("delivered_at").is_none_or(Value::is_null);
            if delivered
                && undated
                && let Some(changed) = row.get("updated_at").cloned()
                && let Some(row) = row.as_object_mut()
            {
                row.insert("delivered_at".into(), changed);
            }
        }
    }
    for invoice in tables.get_mut("invoices").into_iter().flatten() {
        let Some(items) = invoice.get("items").and_then(Value::as_str) else {
            continue;
        };
        let (Ok(lines), Ok(mut stored)) = (
            serde_json::from_str::<Vec<CostedLine>>(items),
            serde_json::from_str::<Vec<Value>>(items),
        ) else {
            continue;
        };
        let costs = missing_line_costs(&lines, &job_costs);
        if costs.is_empty() {
            continue;
        }
        for (index, cost) in costs {
            stored[index]["unitCostCents"] = json!(cost);
        }
        invoice["items"] = json!(Value::Array(stored).to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivered_jobs_are_dated_and_their_billed_lines_costed() {
        let line = json!([{ "sourceType": "repair", "sourceTicketKey": "rep_a", "quantity": 1 }]);
        let mut tables = HashMap::from([
            (
                "repairs".to_string(),
                vec![
                    json!({ "key": "rep_a", "status": "delivered", "cost_cents": 500,
                            "updated_at": "2026-10-01T10:00:00Z" }),
                    json!({ "key": "rep_b", "status": "ready", "cost_cents": 0,
                            "updated_at": "2026-10-02T10:00:00Z" }),
                ],
            ),
            (
                "invoices".to_string(),
                vec![json!({ "key": "inv_a", "items": line.to_string() })],
            ),
        ]);

        upgrade_pre_job_cost_history_backup(&mut tables);

        assert_eq!(tables["repairs"][0]["delivered_at"], "2026-10-01T10:00:00Z");
        assert!(tables["repairs"][1].get("delivered_at").is_none());
        let items: Value = serde_json::from_str(
            tables["invoices"][0]["items"]
                .as_str()
                .expect("the lines stay text"),
        )
        .expect("the lines read");
        assert_eq!(items[0]["unitCostCents"], 500);
    }
}
