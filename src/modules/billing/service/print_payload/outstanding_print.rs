//! The customer's other unpaid bills an invoice or receipt prints ("Other unpaid bills"): the
//! oldest ones with their date, time and amounts, what is left on the rest, and what the customer
//! owes in all. The amounts are the customer ledger's; nothing is worked out again here.

use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::core::utils::shop_local;
use crate::domain::billing::{Invoice, InvoiceStatus};
use crate::domain::customer_ledger::LedgerBill;
use crate::modules::customer_ledger;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};

/// How many bills are listed one by one; the rest print as one line.
const LISTED_BILLS_MAX: usize = 5;

fn balance_of(bills: &[LedgerBill]) -> i64 {
    bills.iter().map(|bill| bill.balance_due_cents).sum()
}

fn printed_bill(bill: &LedgerBill) -> Value {
    let moment = shop_local(bill.created_at);
    json!({
        "invoiceNumber": bill.invoice_number,
        "date": moment.format("%d %b %Y").to_string(),
        "time": moment.format("%H:%M").to_string(),
        "totalCents": bill.total_cents,
        "paidCents": bill.paid_cents,
        "returnedCents": bill.returned_cents,
        "balanceDueCents": bill.balance_due_cents,
        "isOverdue": bill.is_overdue,
    })
}

/// The printed block for the bill `invoice_key`, or `None` when the customer owes on no other
/// bill. `unpaid` is every bill they owe on, oldest first.
fn outstanding_block(
    invoice_key: &str,
    unpaid: Vec<LedgerBill>,
    as_of: DateTime<Utc>,
) -> Option<Value> {
    let (this_bill, others): (Vec<_>, Vec<_>) = unpaid
        .into_iter()
        .partition(|bill| bill.invoice_key == invoice_key);
    if others.is_empty() {
        return None;
    }
    let (listed, more) = others.split_at(others.len().min(LISTED_BILLS_MAX));
    let other_cents = balance_of(&others);
    let this_cents = balance_of(&this_bill);
    Some(json!({
        "asOf": shop_local(as_of).format("%d %b %Y").to_string(),
        "bills": listed.iter().map(printed_bill).collect::<Vec<_>>(),
        "moreBillCount": more.len(),
        "moreBalanceDueCents": balance_of(more),
        "otherBalanceDueCents": other_cents,
        "thisBalanceDueCents": this_cents,
        "totalOutstandingCents": other_cents + this_cents,
    }))
}

/// Adds `outstanding` (the block above) to an invoice's A4 or receipt payload. A walk-in's bill, a
/// voided bill and a customer who owes on nothing else get none.
pub(crate) async fn add_outstanding_bills(
    db: &Db,
    data: &mut Value,
    invoice: &Invoice,
) -> AppResult<()> {
    let Some(customer_key) = &invoice.customer_key else {
        return Ok(());
    };
    if invoice.status == InvoiceStatus::Voided {
        return Ok(());
    }
    let unpaid = customer_ledger::service::unpaid_bills_of(db, customer_key).await?;
    if let Some(block) = outstanding_block(&invoice.key, unpaid, Utc::now()) {
        data["outstanding"] = block;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::schema_drift_tests::load_schemas_of_kind;
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, 5, 12, 0).unwrap()
    }

    fn bill(number: u32, total_cents: i64, paid_cents: i64, returned_cents: i64) -> LedgerBill {
        LedgerBill {
            invoice_key: format!("inv_{number}"),
            invoice_number: format!("INV-{number:06}"),
            created_at: at(number),
            due_date: None,
            status: InvoiceStatus::Pending,
            is_credit: true,
            is_overdue: number == 1,
            item_names: vec!["Screen".to_string()],
            total_cents,
            paid_cents,
            returned_cents,
            balance_due_cents: total_cents - paid_cents - returned_cents,
        }
    }

    #[test]
    fn each_bill_prints_its_date_time_and_amounts_and_this_bill_only_counts_in_the_total() {
        let block = outstanding_block(
            "inv_2",
            vec![
                bill(1, 8_000, 4_000, 500),
                bill(2, 1_000, 0, 0),
                bill(3, 2_000, 0, 0),
            ],
            at(27),
        )
        .expect("two other bills are owed on");
        assert_eq!(
            block,
            json!({
                "asOf": "27 Dec 2026",
                "bills": [
                    { "invoiceNumber": "INV-000001", "date": "01 Dec 2026", "time": "10:42",
                      "totalCents": 8_000, "paidCents": 4_000, "returnedCents": 500,
                      "balanceDueCents": 3_500, "isOverdue": true },
                    { "invoiceNumber": "INV-000003", "date": "03 Dec 2026", "time": "10:42",
                      "totalCents": 2_000, "paidCents": 0, "returnedCents": 0,
                      "balanceDueCents": 2_000, "isOverdue": false },
                ],
                "moreBillCount": 0,
                "moreBalanceDueCents": 0,
                "otherBalanceDueCents": 5_500,
                "thisBalanceDueCents": 1_000,
                "totalOutstandingCents": 6_500,
            })
        );
    }

    #[test]
    fn nothing_prints_when_only_this_bill_is_owed_on() {
        assert_eq!(
            outstanding_block("inv_1", vec![bill(1, 10, 0, 0)], at(27)),
            None
        );
        assert_eq!(outstanding_block("inv_1", Vec::new(), at(27)), None);
    }

    #[test]
    fn the_five_oldest_are_listed_and_the_rest_are_one_line() {
        let unpaid = |count: u32| {
            (1..=count)
                .map(|n| bill(n, 1_000, 0, 0))
                .collect::<Vec<_>>()
        };
        let five = outstanding_block("inv_paid", unpaid(5), at(27)).expect("bills are owed on");
        assert_eq!(five["bills"].as_array().map(Vec::len), Some(5));
        assert_eq!(five["moreBillCount"], 0);

        let eight = outstanding_block("inv_paid", unpaid(8), at(27)).expect("bills are owed on");
        assert_eq!(eight["bills"].as_array().map(Vec::len), Some(5));
        assert_eq!(eight["bills"][0]["invoiceNumber"], "INV-000001");
        assert_eq!(eight["moreBillCount"], 3);
        assert_eq!(eight["moreBalanceDueCents"], 3_000);
        assert_eq!(eight["otherBalanceDueCents"], 8_000);
        assert_eq!(eight["thisBalanceDueCents"], 0);
        assert_eq!(eight["totalOutstandingCents"], 8_000);
    }

    #[test]
    fn the_block_fits_every_published_invoice_design() {
        let block = outstanding_block(
            "inv_2",
            (1..=8).map(|n| bill(n, 1_000, 100, 50)).collect(),
            at(27),
        )
        .expect("bills are owed on");
        for kind in ["a4-invoice", "thermal-receipt"] {
            for (title, schema) in load_schemas_of_kind(kind) {
                let block_schema = &schema["properties"]["outstanding"];
                assert!(block_schema.is_object(), "{title} prints no unpaid bills");
                let validator = jsonschema::validator_for(block_schema).expect("schema compiles");
                let violations: Vec<String> = validator
                    .iter_errors(&block)
                    .map(|e| e.to_string())
                    .collect();
                assert!(violations.is_empty(), "{title}: {violations:?}");
            }
        }
    }
}
