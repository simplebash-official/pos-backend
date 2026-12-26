//! The arithmetic of the ledger, on records already read. What a bill still needs always comes
//! from `invoice_paid_and_balance`, the rule used everywhere else.

use crate::core::calculations::invoice_paid_and_balance;
use crate::domain::billing::{CreditNoteStatus, InvoiceStatus, compute_is_overdue};
use crate::domain::customer_ledger::{
    BillView, LedgerActivity, LedgerActivityKind, LedgerBill, LedgerItem, LedgerPayment,
    LedgerSummary,
};
use crate::modules::customer_ledger::repository::{
    BillRecord, CustomerRecords, NamedItem, PaymentRow, ReturnRecord, SoldLines,
};
use chrono::{DateTime, Utc};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

fn returned_cents(note: &ReturnRecord) -> i64 {
    note.refund_cash_cents + note.balance_reduction_cents
}

fn names<'a>(items: impl IntoIterator<Item = &'a NamedItem>) -> Vec<String> {
    items.into_iter().map(|item| item.name.clone()).collect()
}

/// What was paid on and returned to one bill so far.
#[derive(Debug, Clone, Copy, Default)]
struct Progress {
    paid_cents: i64,
    returned_cents: i64,
}

impl Progress {
    fn owed_on(self, bill: &BillRecord) -> i64 {
        invoice_paid_and_balance(
            bill.is_credit && bill.status != InvoiceStatus::Voided,
            bill.total_cents,
            self.paid_cents,
            self.returned_cents,
        )
        .1
    }
}

/// Every bill and where it stands.
fn standing(records: &CustomerRecords) -> Vec<LedgerBill> {
    let mut progress: HashMap<&str, Progress> = HashMap::new();
    for payment in &records.payments {
        progress.entry(&payment.invoice_key).or_default().paid_cents += payment.amount_cents;
    }
    for note in &records.returns {
        if note.status != CreditNoteStatus::Voided {
            progress
                .entry(&note.invoice_key)
                .or_default()
                .returned_cents += returned_cents(note);
        }
    }
    records
        .bills
        .iter()
        .map(|bill| {
            // A bill nobody paid or returned anything on has no entry.
            let progress = progress.get(bill.key.as_str()).copied().unwrap_or_default();
            LedgerBill {
                invoice_key: bill.key.clone(),
                invoice_number: bill.invoice_number.clone(),
                created_at: bill.created_at.to_chrono(),
                due_date: bill.due_date.clone(),
                status: bill.status,
                is_credit: bill.is_credit,
                is_overdue: compute_is_overdue(bill.status, bill.due_date.as_deref()),
                item_names: names(&bill.items),
                total_cents: bill.total_cents,
                paid_cents: progress.paid_cents,
                returned_cents: progress.returned_cents,
                balance_due_cents: progress.owed_on(bill),
            }
        })
        .collect()
}

pub(super) fn summary(records: &CustomerRecords) -> LedgerSummary {
    let unpaid = bills(records, BillView::Unpaid);
    LedgerSummary {
        balance_due_cents: unpaid.iter().map(|bill| bill.balance_due_cents).sum(),
        overdue_cents: unpaid
            .iter()
            .filter(|bill| bill.is_overdue)
            .map(|bill| bill.balance_due_cents)
            .sum(),
        unpaid_bill_count: unpaid.len() as u64,
        next_due_date: unpaid
            .into_iter()
            .filter(|bill| !bill.is_overdue)
            .find_map(|bill| bill.due_date),
    }
}

pub(super) fn bills(records: &CustomerRecords, view: BillView) -> Vec<LedgerBill> {
    let mut bills = standing(records);
    bills.sort_by_key(|bill| (Reverse(bill.created_at), bill.invoice_key.clone()));
    if view == BillView::Unpaid {
        bills.retain(|bill| bill.balance_due_cents > 0);
        // Bills without a due date come last.
        bills.sort_by_key(|bill| (bill.due_date.is_none(), bill.due_date.clone()));
    }
    bills
}

/// One row of the activity list before the balances are known.
enum Event<'a> {
    Bill,
    Payment(&'a PaymentRow),
    /// A return, with the money that changed hands for it.
    Return(&'a ReturnRecord, i64),
}

/// Bills, payments on credit bills, and returns, newest first. The money of a standing return is
/// part of its row; a voided one's shows as the payments that were made and taken back.
pub(super) fn activity(records: &CustomerRecords) -> Vec<LedgerActivity> {
    let bills: HashMap<&str, &BillRecord> = records
        .bills
        .iter()
        .map(|bill| (bill.key.as_str(), bill))
        .collect();
    let part_of_a_return: HashSet<&str> = records
        .returns
        .iter()
        .filter(|note| note.status != CreditNoteStatus::Voided)
        .flat_map(|note| note.refund_payment_keys.iter().map(String::as_str))
        .collect();

    let mut events: Vec<(DateTime<Utc>, u8, &str, &BillRecord, Event<'_>)> = Vec::new();
    for bill in &records.bills {
        events.push((bill.created_at.to_chrono(), 0, &bill.key, bill, Event::Bill));
    }
    for payment in &records.payments {
        let bill = bills[payment.invoice_key.as_str()];
        // A till sale is paid as it is made: its bill says it all.
        if bill.is_credit && !part_of_a_return.contains(payment.key.as_str()) {
            // A deposit can be recorded a moment before its bill.
            let at = payment.recorded_at.max(bill.created_at).to_chrono();
            events.push((at, 1, &payment.key, bill, Event::Payment(payment)));
        }
    }
    for note in &records.returns {
        let bill = bills[note.invoice_key.as_str()];
        let paid_cents = records
            .payments
            .iter()
            .filter(|payment| note.refund_payment_keys.contains(&payment.key))
            .map(|payment| payment.amount_cents)
            .sum();
        let at = note.created_at.max(bill.created_at).to_chrono();
        events.push((at, 2, &note.key, bill, Event::Return(note, paid_cents)));
    }
    events.sort_by_key(|(at, order, key, ..)| (*at, *order, *key));

    let mut progress: HashMap<&str, Progress> = HashMap::new();
    let mut balance_cents = 0;
    let mut rows: Vec<LedgerActivity> = events
        .into_iter()
        .map(|(at, _, key, bill, event)| {
            let so_far = progress.entry(bill.key.as_str()).or_default();
            let mut row = LedgerActivity {
                kind: LedgerActivityKind::Bill,
                key: key.to_string(),
                invoice_key: bill.key.clone(),
                invoice_number: bill.invoice_number.clone(),
                credit_note_number: None,
                payment_method: None,
                at,
                is_voided: bill.status == InvoiceStatus::Voided,
                is_credit: bill.is_credit,
                item_names: Vec::new(),
                amount_cents: bill.total_cents,
                cash_back_cents: None,
                effect_cents: 0,
                balance_after_cents: 0,
            };
            let owed_before = match event {
                Event::Bill => 0,
                Event::Payment(_) | Event::Return(..) => so_far.owed_on(bill),
            };
            match event {
                Event::Bill => row.item_names = names(&bill.items),
                Event::Payment(payment) => {
                    row.kind = LedgerActivityKind::Payment;
                    row.payment_method = Some(payment.payment_method.clone());
                    row.amount_cents = payment.amount_cents;
                    so_far.paid_cents += payment.amount_cents;
                }
                Event::Return(note, paid_cents) => {
                    row.kind = LedgerActivityKind::Return;
                    row.credit_note_number = Some(note.credit_note_number.clone());
                    row.item_names = names(note.returned_items.iter().chain(&note.exchange_items));
                    row.amount_cents = returned_cents(note);
                    row.cash_back_cents = Some(note.refund_cash_cents);
                    if note.status == CreditNoteStatus::Voided {
                        row.is_voided = true;
                    } else {
                        so_far.paid_cents += paid_cents;
                        so_far.returned_cents += returned_cents(note);
                    }
                }
            }
            row.effect_cents = so_far.owed_on(bill) - owed_before;
            balance_cents += row.effect_cents;
            row.balance_after_cents = balance_cents;
            row
        })
        .collect();
    rows.reverse();
    rows
}

/// Every payment, newest first.
pub(super) fn payments(records: CustomerRecords) -> Vec<LedgerPayment> {
    let numbers: HashMap<String, String> = records
        .bills
        .into_iter()
        .map(|bill| (bill.key, bill.invoice_number))
        .collect();
    let mut payments: Vec<LedgerPayment> = records
        .payments
        .into_iter()
        .map(|payment| LedgerPayment {
            invoice_number: numbers[&payment.invoice_key].clone(),
            key: payment.key,
            invoice_key: payment.invoice_key,
            at: payment.recorded_at.to_chrono(),
            payment_method: payment.payment_method,
            amount_cents: payment.amount_cents,
            recorded_by: payment.recorded_by_name_snapshot,
        })
        .collect();
    payments.sort_by_key(|payment| (Reverse(payment.at), payment.key.clone()));
    payments
}

/// What the customer has kept, the latest bought first.
pub(super) fn items(mut sold: Vec<SoldLines>) -> Vec<LedgerItem> {
    sold.sort_by_key(|lines| Reverse(lines.created_at));
    let mut items: Vec<LedgerItem> = Vec::new();
    let mut places: HashMap<(Option<String>, String), usize> = HashMap::new();
    for lines in sold {
        for line in lines.items {
            // A catalog product is one item even when it was renamed since.
            let grouped_by = match &line.product_key {
                Some(key) => (Some(key.clone()), String::new()),
                None => (None, line.name.clone()),
            };
            let place = *places.entry(grouped_by).or_insert(items.len());
            if place == items.len() {
                items.push(LedgerItem {
                    product_key: line.product_key,
                    name: line.name,
                    quantity: 0,
                    last_unit_price_cents: line.unit_price_cents,
                    last_bought_at: lines.created_at.to_chrono(),
                    last_invoice_key: lines.invoice_key.clone(),
                    last_invoice_number: lines.invoice_number.clone(),
                });
            }
            items[place].quantity += line.quantity - line.returned_quantity;
        }
    }
    items.retain(|item| item.quantity > 0);
    items
}
