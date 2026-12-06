//! Upgrades a backup taken while receipt photos could still be saved on an expense.

use crate::modules::attachments::migration::REMOVED_KIND;
use serde_json::Value;
use std::collections::HashMap;

/// Removes, in memory, every photo saved on an expense, exactly the way
/// `attachments::migration::migrate_sqlite` deletes them from a live database. Every other row,
/// and every other table, is left as it is.
pub(super) fn upgrade_pre_expense_photos_backup(tables: &mut HashMap<String, Vec<Value>>) {
    if let Some(rows) = tables.get_mut("attachments") {
        rows.retain(|row| row.get("owner_kind").and_then(Value::as_str) != Some(REMOVED_KIND));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn photos_on_an_expense_are_removed_and_nothing_else_changes() {
        let mut tables = HashMap::from([
            (
                "attachments".to_string(),
                vec![
                    json!({"key": "att_a", "owner_kind": "expense", "owner_key": "exp_1"}),
                    json!({"key": "att_b", "owner_kind": "income", "owner_key": "inc_1"}),
                    json!({"key": "att_c", "owner_kind": "cash_movement", "owner_key": "cshm_1"}),
                ],
            ),
            ("expenses".to_string(), vec![json!({"key": "exp_1"})]),
        ]);

        upgrade_pre_expense_photos_backup(&mut tables);

        let kept: Vec<&str> = tables["attachments"]
            .iter()
            .map(|row| row["key"].as_str().expect("a key"))
            .collect();
        assert_eq!(kept, ["att_b", "att_c"]);
        assert_eq!(tables["expenses"], vec![json!({"key": "exp_1"})]);
    }

    #[test]
    fn a_backup_with_no_photos_is_left_alone() {
        let mut tables = HashMap::from([("products".to_string(), vec![json!({"key": "prod_a"})])]);
        upgrade_pre_expense_photos_backup(&mut tables);
        assert_eq!(tables["products"], vec![json!({"key": "prod_a"})]);
        assert!(!tables.contains_key("attachments"));
    }
}
