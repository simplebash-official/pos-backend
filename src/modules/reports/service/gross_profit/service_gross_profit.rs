//! Turns stored bills, returns and unbilled jobs into dated profit events, and adds them up.

use crate::clients::db::Db;
use crate::core::error::{AppError, AppResult};
use crate::domain::billing::{CreditNoteItem, InvoiceItem, ItemCondition, apply_resolution};
use crate::modules::reports::repository::profit_activity::{
    self, BillRow, ReturnRow, UnbilledJobKind, UnbilledJobRow,
};
use chrono::{DateTime, Utc};

/// The kind of work or goods a line's money belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stream {
    Retail,
    Repair,
    Print,
    /// One-time charges, and returned lines that name no product and no kind.
    Other,
}

impl Stream {
    /// A line naming a product is retail; otherwise its source type says.
    fn of(source_type: Option<&str>, product_key: Option<&str>) -> Stream {
        match (product_key, source_type) {
            (Some(_), _) | (None, Some("retail")) => Stream::Retail,
            (None, Some("repair")) => Stream::Repair,
            (None, Some("print")) => Stream::Print,
            _ => Stream::Other,
        }
    }
}

/// What happened at the moment of an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EventKind {
    Bill,
    /// A credit note: the refund, any exchange, and goods put straight back.
    Return,
    /// Goods held for inspection going back to the shelf.
    Restock,
    /// A job handed back that no bill charges for.
    UnbilledJob,
}

/// One line's money at an event. A returned line has negative revenue and cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfitLine {
    pub stream: Stream,
    pub product_key: Option<String>,
    /// Units sold; zero on anything but a bill line.
    pub units: i64,
    /// The line's amount before any bill-wide discount.
    pub revenue_cents: i64,
    /// The line's own discount; zero on anything but a bill line.
    pub discount_cents: i64,
    pub cost_cents: i64,
    /// Whether a cost is recorded for a sold line.
    pub cost_known: bool,
}

/// Who made a bill or return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cashier {
    pub id: String,
    pub name: String,
}

/// Whom an event concerns; no key means a walk-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Customer {
    pub key: Option<String>,
    pub name: Option<String>,
    pub phone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProfitEvent {
    pub at: DateTime<Utc>,
    pub kind: EventKind,
    /// Absent for an unbilled job, which nobody rang up.
    pub cashier: Option<Cashier>,
    pub customer: Customer,
    /// What a bill charged, after every discount.
    pub sales_cents: i64,
    /// What a return gave back, net of its exchange (negative when the customer paid more).
    pub refunds_cents: i64,
    pub lines: Vec<ProfitLine>,
}

impl ProfitEvent {
    pub(crate) fn cost_cents(&self) -> i64 {
        self.lines.iter().map(|line| line.cost_cents).sum()
    }
}

/// Sales, refunds and cost added up over any set of events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct ProfitTotals {
    pub sales_cents: i64,
    pub refunds_cents: i64,
    pub cost_cents: i64,
}

impl ProfitTotals {
    pub(crate) fn add(&mut self, event: &ProfitEvent) {
        self.sales_cents += event.sales_cents;
        self.refunds_cents += event.refunds_cents;
        self.cost_cents += event.cost_cents();
    }

    /// Sales less refunds.
    pub(crate) fn net_sales_cents(self) -> i64 {
        self.sales_cents - self.refunds_cents
    }

    /// What was earned over cost; negative when the shop sold at a loss.
    pub(crate) fn gross_profit_cents(self) -> i64 {
        self.net_sales_cents() - self.cost_cents
    }
}

pub(crate) fn totals<'a>(events: impl IntoIterator<Item = &'a ProfitEvent>) -> ProfitTotals {
    let mut sum = ProfitTotals::default();
    for event in events {
        sum.add(event);
    }
    sum
}

/// Everything that counts toward profit in `[start, end)`.
pub(crate) async fn events_between(
    db: &Db,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> AppResult<Vec<ProfitEvent>> {
    let (bills, returns, jobs) = tokio::try_join!(
        profit_activity::list_bills(db, start, end),
        profit_activity::list_returns(db, start, end),
        profit_activity::list_unbilled_jobs(db, start, end),
    )?;
    let mut events: Vec<ProfitEvent> = bills.into_iter().map(bill_event).collect();
    for note in returns {
        events.extend(
            return_events(note)
                .into_iter()
                .filter(|event| event.at >= start && event.at < end),
        );
    }
    for (kind, job) in jobs {
        events.push(unbilled_job_event(kind, job)?);
    }
    Ok(events)
}

pub(super) fn bill_event(bill: BillRow) -> ProfitEvent {
    ProfitEvent {
        at: bill.created_at.to_chrono(),
        kind: EventKind::Bill,
        cashier: Some(Cashier {
            id: bill.cashier_id,
            name: bill.cashier_name_snapshot,
        })
        .filter(|cashier| !cashier.id.is_empty()),
        customer: Customer {
            // The tables count a blank key as a walk-in, so profit does too.
            key: bill.customer_key.filter(|key| !key.is_empty()),
            name: bill.customer_name_snapshot,
            phone: bill.customer_phone_snapshot,
        },
        sales_cents: bill.total_cents,
        refunds_cents: 0,
        lines: bill.items.into_iter().map(sold_line).collect(),
    }
}

fn sold_line(item: InvoiceItem) -> ProfitLine {
    let cost = item.cost_cents();
    ProfitLine {
        stream: Stream::of(Some(&item.source_type), item.product_key.as_deref()),
        units: item.quantity,
        revenue_cents: item.total_cents,
        discount_cents: item.discount_cents,
        cost_cents: cost.unwrap_or(0),
        cost_known: cost.is_some(),
        product_key: item.product_key,
    }
}

/// A line that moves money or goods outside a sale: no units, no discount.
fn movement_line(
    source_type: Option<&str>,
    product_key: Option<String>,
    revenue_cents: i64,
    cost_cents: i64,
) -> ProfitLine {
    ProfitLine {
        stream: Stream::of(source_type, product_key.as_deref()),
        product_key,
        units: 0,
        revenue_cents,
        discount_cents: 0,
        cost_cents,
        cost_known: true,
    }
}

fn returned_line(item: &CreditNoteItem, revenue_cents: i64, restocked: i64) -> ProfitLine {
    movement_line(
        item.source_type.as_deref(),
        item.product_key.clone(),
        revenue_cents,
        -restocked,
    )
}

/// A credit note's own event, and a second one when goods it held for inspection went back later.
pub(super) fn return_events(note: ReturnRow) -> Vec<ProfitEvent> {
    let cashier = Cashier {
        id: note.cashier_id,
        name: note.cashier_name_snapshot,
    };
    let customer = Customer {
        key: note.customer_key,
        name: note.customer_name_snapshot,
        phone: None,
    };

    let mut lines: Vec<ProfitLine> = note
        .returned_items
        .iter()
        .map(|item| returned_line(item, -item.total_cents, item.restocked_cost_cents()))
        .collect();
    lines.extend(note.exchange_items.into_iter().map(|item| {
        let cost = item.cost_cents().unwrap_or(0);
        movement_line(
            Some(&item.source_type),
            item.product_key,
            item.total_cents,
            cost,
        )
    }));
    let mut events = vec![ProfitEvent {
        at: note.created_at.to_chrono(),
        kind: EventKind::Return,
        cashier: Some(cashier.clone()),
        customer: customer.clone(),
        sales_cents: 0,
        refunds_cents: note.net_refund_cents,
        lines,
    }];

    if let Some(resolution) = &note.resolution {
        let restocked: Vec<ProfitLine> = apply_resolution(&note.returned_items, Some(resolution))
            .iter()
            .zip(&note.returned_items)
            .filter(|(_, held)| held.condition == ItemCondition::PendingInspection)
            .map(|(decided, _)| returned_line(decided, 0, decided.restocked_cost_cents()))
            .filter(|line| line.cost_cents != 0)
            .collect();
        if !restocked.is_empty() {
            events.push(ProfitEvent {
                at: resolution.resolved_at,
                kind: EventKind::Restock,
                cashier: Some(cashier),
                customer,
                sales_cents: 0,
                refunds_cents: 0,
                lines: restocked,
            });
        }
    }
    events
}

pub(super) fn unbilled_job_event(
    kind: UnbilledJobKind,
    job: UnbilledJobRow,
) -> AppResult<ProfitEvent> {
    let delivered_at = job.delivered_at.ok_or_else(|| {
        AppError::internal(format!("delivered job {} has no hand-back time", job.key))
    })?;
    let source_type = match kind {
        UnbilledJobKind::Repair => "repair",
        UnbilledJobKind::Print => "print",
    };
    Ok(ProfitEvent {
        at: delivered_at.to_chrono(),
        kind: EventKind::UnbilledJob,
        cashier: None,
        customer: Customer {
            key: Some(job.customer_key),
            name: Some(job.customer_name),
            phone: Some(job.customer_phone),
        },
        sales_cents: 0,
        refunds_cents: 0,
        lines: vec![movement_line(Some(source_type), None, 0, job.cost_cents)],
    })
}
