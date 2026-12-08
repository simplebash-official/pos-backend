//! The rule's own arithmetic, without a database.

use super::service_gross_profit::{
    EventKind, Stream, bill_event, return_events, totals, unbilled_job_event,
};
use crate::modules::reports::repository::profit_activity::{
    BillRow, ReturnRow, UnbilledJobKind, UnbilledJobRow,
};
use chrono::{DateTime, Utc};
use mongodb::bson::DateTime as BsonDateTime;
use serde_json::{Value, json};

fn at(text: &str) -> BsonDateTime {
    let time: DateTime<Utc> = text.parse().expect("a time");
    BsonDateTime::from_chrono(time)
}

fn sold(extra: Value) -> Value {
    let mut line = json!({
        "name": "Item", "unitPriceCents": 300, "quantity": 3, "discountCents": 0,
        "totalCents": 900, "sourceType": "retail", "returnedQuantity": 0,
        "serialNumbers": [], "batchAllocations": [],
    });
    for (key, value) in extra.as_object().expect("an object") {
        line[key] = value.clone();
    }
    line
}

fn returned(condition: &str) -> Value {
    json!({
        "productKey": "prod_a", "name": "Item", "quantity": 1, "unitPriceCents": 300,
        "totalCents": 300, "reason": "defective", "condition": condition,
        "sourceType": "retail",
        "batchAllocations": [{ "batchKey": "bat_a", "quantity": 1, "unitCostCents": 100 }],
    })
}

#[test]
fn a_stock_line_costs_what_its_batches_cost_not_the_rounded_average() {
    let bill: BillRow = serde_json::from_value(json!({
        "cashier_id": "usr_a", "cashier_name_snapshot": "Nimal", "total_cents": 900,
        "created_at": { "$date": { "$numberLong": "0" } },
        "items": [sold(json!({
            // 2 at 100 and 1 at 101: 301, which the truncated average of 100 would call 300.
            "productKey": "prod_a", "unitCostCents": 100,
            "batchAllocations": [
                { "batchKey": "bat_a", "quantity": 2, "unitCostCents": 100 },
                { "batchKey": "bat_b", "quantity": 1, "unitCostCents": 101 },
            ],
        })), sold(json!({ "sourceType": "charge" }))],
    }))
    .expect("the bill reads");
    let event = bill_event(bill);
    assert_eq!(event.cost_cents(), 301);
    assert!(event.lines[0].cost_known);
    assert!(!event.lines[1].cost_known);
}

#[test]
fn cost_comes_back_only_when_goods_go_back_to_the_shelf_and_on_that_day() {
    let note: ReturnRow = serde_json::from_value(json!({
        "cashier_id": "usr_a", "cashier_name_snapshot": "Nimal", "net_refund_cents": 900,
        "created_at": { "$date": { "$numberLong": "0" } },
        "returned_items": [
            returned("resalable"), returned("damaged"), returned("pending_inspection")
        ],
        "exchange_items": [],
        "resolution": {
            "resolvedAt": "2026-11-05T08:00:00Z",
            "resolvedByUserId": "usr_a", "resolvedByName": "Nimal",
            "approvedByUserId": "usr_a", "approvedByName": "Nimal",
            "lines": [{ "lineIndex": 2, "condition": "open_box_discount" }],
        },
    }))
    .expect("the note reads");
    let events = return_events(note);
    assert_eq!(events.len(), 2);
    assert_eq!(
        (events[0].refunds_cents, events[0].cost_cents()),
        (900, -100)
    );
    assert_eq!(events[1].kind, EventKind::Restock);
    assert_eq!(events[1].cost_cents(), -100);
    assert_eq!(events[1].at, at("2026-11-05T08:00:00Z").to_chrono());
    // 900 refunded, 200 of cost back: the shop is 700 down on these returns.
    assert_eq!(totals(&events).gross_profit_cents(), -700);
}

#[test]
fn an_unbilled_job_costs_on_the_day_it_was_handed_back_and_falls_back_to_updated_at() {
    let job = |delivered_at| UnbilledJobRow {
        key: "rep_a".to_string(),
        customer_key: "cus_a".to_string(),
        customer_name: "Kamal".to_string(),
        customer_phone: "077".to_string(),
        cost_cents: 250,
        delivered_at,
        updated_at: at("2026-11-03T00:00:00Z"),
    };
    let event = unbilled_job_event(
        UnbilledJobKind::Repair,
        job(Some(at("2026-11-02T00:00:00Z"))),
    )
    .expect("a dated job");
    assert_eq!(event.lines[0].stream, Stream::Repair);
    assert_eq!(totals([&event]).gross_profit_cents(), -250);
    let fallback = unbilled_job_event(UnbilledJobKind::Repair, job(None)).expect("fallback date");
    assert_eq!(fallback.at, at("2026-11-03T00:00:00Z").to_chrono());
}
