//! The pure rule behind the one-time job cost history move: which billed job lines were saved
//! without their cost, and what that cost is.

use super::ticket_billing::{InvoiceLine, TicketKind};
use serde::Deserialize;
use std::collections::HashMap;

/// A stored invoice line, as far as this rule reads it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CostedLine {
    #[serde(flatten)]
    pub ticket: InvoiceLine,
    pub quantity: i64,
    pub unit_cost_cents: Option<i64>,
}

/// `(line index, unit cost)` for every repair or print job line of one invoice that carries no
/// cost although its job is known: the job's cost shared over the line's quantity, which is how a
/// sale writes it. `job_costs` holds each job's total cost.
#[must_use]
pub fn missing_line_costs(
    lines: &[CostedLine],
    job_costs: &HashMap<(TicketKind, String), i64>,
) -> Vec<(usize, i64)> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.unit_cost_cents.is_none() && line.quantity > 0)
        .filter_map(|(index, line)| {
            let ticket = line.ticket.ticket()?;
            let cost = job_costs.get(&(ticket.kind, ticket.key))?;
            Some((index, cost / line.quantity))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_job_lines_without_a_cost_and_with_a_known_job_are_filled() {
        let lines: Vec<CostedLine> = serde_json::from_value(json!([
            { "sourceType": "repair", "sourceTicketKey": "rep_a", "quantity": 1 },
            { "sourceType": "print", "sourceTicketKey": "prj_a", "quantity": 4 },
            { "sourceType": "repair", "sourceTicketKey": "rep_a", "quantity": 1, "unitCostCents": 0 },
            { "sourceType": "repair", "sourceTicketKey": "rep_gone", "quantity": 1 },
            { "sourceType": "retail", "quantity": 1 },
        ]))
        .expect("the lines read");
        let costs = HashMap::from([
            ((TicketKind::Repair, "rep_a".to_string()), 700),
            ((TicketKind::PrintJob, "prj_a".to_string()), 1_000),
        ]);
        assert_eq!(missing_line_costs(&lines, &costs), [(0, 700), (1, 250)]);
    }
}
