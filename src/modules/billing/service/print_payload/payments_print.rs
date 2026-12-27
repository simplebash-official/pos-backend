//! The dated list of payments a bill prints ("Payments received"): every payment row of the
//! invoice with the day and time the customer paid, oldest first. Checkout payments, later
//! instalments, advances applied to the bill and money paid back all appear. A till sale paid in
//! full by one payment lists nothing: its totals already say it.
//!
//! An advance prints the moment the customer handed the money over (its own receipt time), not
//! the moment the bill used it. Only builds data; reading the rows is the caller's job.

use std::collections::HashMap;

use crate::clients::db::Db;
use crate::core::calculations::invoice_paid_and_balance;
use crate::core::error::AppResult;
use crate::core::utils::shop_local;
use crate::domain::billing::{CreditNoteStatus, Invoice, PaymentRecord};
use crate::modules::advances::service::{self as advances, AdvanceReceipt};
use crate::modules::billing::repository::credit_notes;
use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use serde_json::{Value, json};

/// One row of the printed list, before it becomes JSON.
struct PrintedPayment {
    kind: &'static str,
    at: DateTime<Utc>,
    key: String,
    method_label: String,
    amount_cents: i64,
    reference: Option<String>,
}

/// A return on the bill that was not voided: when, and how much it took off (signed).
struct StandingReturn {
    at: DateTime<Utc>,
    cents: i64,
}

/// More returns than one bill can have.
const RETURNS_MAX: u64 = 200;

async fn standing_returns(db: &Db, invoice_key: &str) -> AppResult<Vec<StandingReturn>> {
    let filter = doc! { "$and": [{ "invoice_key": invoice_key }] };
    let (notes, _) = credit_notes::list_credit_notes(db, filter, 0, RETURNS_MAX).await?;
    Ok(notes
        .into_iter()
        .filter(|note| note.status != CreditNoteStatus::Voided)
        .map(|note| StandingReturn {
            at: note.created_at.to_chrono(),
            cents: note.refund_cash_cents + note.balance_reduction_cents,
        })
        .collect())
}

fn method_name(method: &str) -> String {
    let mut chars = method.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn printed_payment(
    payment: &PaymentRecord,
    receipts: &HashMap<String, AdvanceReceipt>,
) -> PrintedPayment {
    if let Some(advance_key) = &payment.advance_key {
        let receipt = receipts
            .get(advance_key)
            .expect("every applied advance was looked up");
        return PrintedPayment {
            kind: "advance",
            at: receipt.received_at,
            key: payment.key.clone(),
            method_label: format!(
                "Advance {} ({})",
                receipt.advance_number,
                method_name(receipt.method)
            ),
            amount_cents: payment.amount_cents,
            reference: receipt.reference.clone(),
        };
    }
    let reference = payment
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|note| !note.is_empty())
        .map(str::to_owned);
    PrintedPayment {
        kind: if payment.amount_cents < 0 {
            "refund"
        } else {
            "payment"
        },
        at: payment.recorded_at,
        key: payment.key.clone(),
        method_label: method_name(&payment.payment_method),
        amount_cents: payment.amount_cents.abs(),
        reference,
    }
}

/// The printed rows, oldest first. `balanceAfterCents` is what the bill still needed after
/// that row and the returns made by then (never below zero), and is `null` on a refund row, which
/// says nothing about it.
fn payment_lines(
    total_cents: i64,
    returns: &[StandingReturn],
    payments: &[PaymentRecord],
    receipts: &HashMap<String, AdvanceReceipt>,
) -> Vec<Value> {
    let mut rows: Vec<PrintedPayment> = payments
        .iter()
        .map(|p| printed_payment(p, receipts))
        .collect();
    rows.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.key.cmp(&b.key)));
    let mut paid_cents = 0;
    rows.iter()
        .map(|row| {
            let balance_after = if row.kind == "refund" {
                paid_cents -= row.amount_cents;
                Value::Null
            } else {
                paid_cents += row.amount_cents;
                let returned_cents: i64 = returns
                    .iter()
                    .filter(|r| r.at <= row.at)
                    .map(|r| r.cents)
                    .sum();
                let (_, balance) =
                    invoice_paid_and_balance(true, total_cents, paid_cents, returned_cents);
                json!(balance)
            };
            let moment = shop_local(row.at);
            json!({
                "kind": row.kind,
                "date": moment.format("%d %b %Y").to_string(),
                "time": moment.format("%H:%M").to_string(),
                "methodLabel": row.method_label,
                "amountCents": row.amount_cents,
                "reference": row.reference,
                "balanceAfterCents": balance_after,
            })
        })
        .collect()
}

/// A till sale paid in full by one payment: the totals already say all the list would.
fn paid_at_once(invoice: &Invoice, payments: &[PaymentRecord]) -> bool {
    !invoice.is_credit
        && matches!(payments, [only] if only.advance_key.is_none()
            && only.amount_cents == invoice.total_cents)
}

/// Adds `payments` (the dated list above) to an invoice's A4 or receipt payload.
pub(crate) async fn add_payments(
    db: &Db,
    data: &mut Value,
    invoice: &Invoice,
    payments: &[PaymentRecord],
) -> AppResult<()> {
    if paid_at_once(invoice, payments) {
        data["payments"] = json!([]);
        return Ok(());
    }
    let advance_keys: Vec<String> = payments
        .iter()
        .filter_map(|p| p.advance_key.clone())
        .collect();
    let receipts = advances::receipts_of_advances(db, &advance_keys).await?;
    let returns = standing_returns(db, &invoice.key).await?;
    data["payments"] = Value::Array(payment_lines(
        invoice.total_cents,
        &returns,
        payments,
        &receipts,
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::schema_drift_tests::{cash_sale_invoice, load_schemas_of_kind};
    use super::*;
    use chrono::TimeZone;

    fn row(key: &str, at: DateTime<Utc>, cents: i64, advance: Option<&str>) -> PaymentRecord {
        PaymentRecord {
            id: key.into(),
            key: key.into(),
            invoice_key: Some("inv_1".into()),
            amount_cents: cents,
            payment_method: if advance.is_some() { "advance" } else { "cash" }.into(),
            notes: None,
            session_key: None,
            recorded_by_user_id: "u".into(),
            recorded_by_name_snapshot: "U".into(),
            recorded_at: at,
            created_at: at,
            updated_at: at,
            version: 1,
            advance_key: advance.map(str::to_owned),
        }
    }

    #[test]
    fn only_a_till_sale_paid_in_full_by_one_payment_is_paid_at_once() {
        let at = Utc.with_ymd_and_hms(2026, 12, 2, 4, 30, 0).unwrap();
        let till_sale = cash_sale_invoice();
        let total = till_sale.total_cents;
        let whole = || row("pay_a", at, total, None);
        assert!(paid_at_once(&till_sale, &[whole()]));

        let split = [
            row("pay_a", at, 4_500, None),
            row("pay_b", at, total - 4_500, None),
        ];
        assert!(!paid_at_once(&till_sale, &split));
        let refunded = [whole(), row("pay_r", at, -1_500, None)];
        assert!(!paid_at_once(&till_sale, &refunded));
        let by_advance = [row("pay_a", at, total, Some("adv_1"))];
        assert!(!paid_at_once(&till_sale, &by_advance));
        let another_amount = [row("pay_a", at, total - 1, None)];
        assert!(!paid_at_once(&till_sale, &another_amount));
        assert!(!paid_at_once(&till_sale, &[]));

        let credit_bill = Invoice {
            is_credit: true,
            ..till_sale
        };
        assert!(!paid_at_once(&credit_bill, &[whole()]));
    }

    #[test]
    fn rows_print_oldest_first_with_the_advance_at_its_own_time() {
        let day1 = Utc.with_ymd_and_hms(2026, 12, 1, 4, 30, 0).unwrap();
        let day9 = Utc.with_ymd_and_hms(2026, 12, 9, 8, 0, 0).unwrap();
        let receipts = HashMap::from([(
            "adv_1".to_owned(),
            AdvanceReceipt {
                advance_number: "ADV-000007".into(),
                method: "online",
                reference: Some("TRF-9".into()),
                received_at: day1,
            },
        )]);
        let lines = payment_lines(
            10_000,
            &[],
            &[
                row("pay_b", day9, 6_000, None),
                row("pay_a", day9, 4_000, Some("adv_1")),
            ],
            &receipts,
        );
        assert_eq!(lines[0]["kind"], "advance");
        assert_eq!(lines[0]["date"], "01 Dec 2026");
        assert_eq!(lines[0]["time"], "10:00");
        assert_eq!(lines[0]["methodLabel"], "Advance ADV-000007 (Online)");
        assert_eq!(lines[0]["reference"], "TRF-9");
        assert_eq!(lines[0]["balanceAfterCents"], 6_000);
        assert_eq!(lines[1]["kind"], "payment");
        assert_eq!(lines[1]["methodLabel"], "Cash");
        assert_eq!(lines[1]["balanceAfterCents"], 0);
    }

    #[test]
    fn a_refund_prints_positive_with_no_balance() {
        let at = Utc.with_ymd_and_hms(2026, 12, 2, 4, 30, 0).unwrap();
        let lines = payment_lines(
            5_000,
            &[],
            &[row("pay_r", at, -1_500, None)],
            &HashMap::new(),
        );
        assert_eq!(lines[0]["kind"], "refund");
        assert_eq!(lines[0]["amountCents"], 1_500);
        assert!(lines[0]["balanceAfterCents"].is_null());
    }

    #[test]
    fn a_return_lowers_what_the_later_payments_leave_to_pay() {
        let day1 = Utc.with_ymd_and_hms(2026, 12, 1, 4, 30, 0).unwrap();
        let day2 = Utc.with_ymd_and_hms(2026, 12, 2, 4, 30, 0).unwrap();
        let day3 = Utc.with_ymd_and_hms(2026, 12, 3, 4, 30, 0).unwrap();
        let lines = payment_lines(
            10_000,
            &[StandingReturn {
                at: day2,
                cents: 3_000,
            }],
            &[
                row("pay_a", day1, 2_000, None),
                row("pay_r", day2, -2_000, None),
                row("pay_b", day3, 7_000, None),
            ],
            &HashMap::new(),
        );
        assert_eq!(lines[0]["balanceAfterCents"], 8_000);
        assert!(lines[1]["balanceAfterCents"].is_null());
        assert_eq!(lines[2]["balanceAfterCents"], 0);
    }

    #[test]
    fn the_printed_rows_fit_every_published_invoice_design() {
        let at = Utc.with_ymd_and_hms(2026, 12, 2, 4, 30, 0).unwrap();
        let receipts = HashMap::from([(
            "adv_1".to_owned(),
            AdvanceReceipt {
                advance_number: "ADV-000007".into(),
                method: "cash",
                reference: None,
                received_at: at,
            },
        )]);
        let lines = payment_lines(
            9_000,
            &[],
            &[
                row("pay_a", at, 4_000, Some("adv_1")),
                row("pay_b", at, 3_000, None),
                row("pay_c", at, -500, None),
            ],
            &receipts,
        );
        for kind in ["a4-invoice", "thermal-receipt"] {
            for (title, schema) in load_schemas_of_kind(kind) {
                let Some(rows_schema) = schema["properties"].get("payments") else {
                    continue;
                };
                let validator = jsonschema::validator_for(rows_schema).expect("schema compiles");
                let violations: Vec<String> = validator
                    .iter_errors(&Value::Array(lines.clone()))
                    .map(|e| e.to_string())
                    .collect();
                assert!(violations.is_empty(), "{title}: {violations:?}");
            }
        }
    }
}
