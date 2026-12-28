use super::compute::compute;

use super::service_pulse::PulseInput;

use crate::domain::employees::Employee;
use crate::domain::inventory::Product;

use crate::domain::print_jobs::PrintJob;
use crate::domain::quotations::Quotation;
use crate::domain::repairs::Repair;

use serde_json::{Value, json};

const NOW: &str = "2026-10-26T12:00:00Z";

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap_or_else(|e| panic!("{e}"))
}

fn repair(id: &str, status: &str, tech: Option<&str>, created: &str, cost: i64) -> Repair {
    from(json!({
        "id": id, "key": id, "ticketNumber": format!("REP-{id}"), "customerKey": "cus_asha", "customerName": "Asha",
        "customerPhone": "0771234567", "deviceModel": "Phone", "issueDescription": "x",
        "isOverdue": false, "status": status, "kind": { "kind": "standard" },
        "items": [{
            "key": format!("rit_{id}"), "description": "Fix", "laborCents": cost,
            "part": { "source": "outside", "name": "Glass" }, "partCents": 500,
            "partCostCents": 500, "warranty": { "coverage": { "kind": "none" } }
        }],
        // What the customer pays is the labour and the part's 500.
        "priceCents": cost + 500, "costCents": 500,
        "assignedEmployeeId": tech, "createdAt": created,
        "updatedAt": created, "version": 1
    }))
}

fn employee(id: &str, role: &str) -> Employee {
    from(json!({
        "id": id, "key": format!("emp_{id}"), "name": format!("Name {id}"), "phone": "0770000000", "role": role,
        "defaultSplitType": "percentage", "defaultSplitValue": 30.0, "status": "active",
        "createdAt": NOW, "updatedAt": NOW, "version": 1
    }))
}

fn input<'a>(repairs: &'a [Repair], employees: &'a [Employee]) -> PulseInput<'a> {
    PulseInput {
        now: NOW.parse().unwrap(),
        repairs,
        print_jobs: &[],
        products: &[],
        employees,
        today_invoices: &[],
        recent_invoices: &[],
        active_quotations: &[],
    }
}

#[test]
fn repairs_are_grouped_into_the_pipeline_with_rounded_shares() {
    let repairs = [
        repair("a", "received", None, NOW, 1_000),
        repair("b", "received", None, NOW, 1_000),
        repair("c", "in_repair", None, NOW, 1_000),
    ];
    let pulse = compute(&input(&repairs, &[]));
    let counts: Vec<(i64, i64)> = pulse
        .repair_pipeline
        .iter()
        .map(|s| (s.count, s.percent))
        .collect();
    assert_eq!(counts, [(2, 67), (0, 0), (1, 33), (0, 0)]);
    assert_eq!(pulse.active_repairs_count, 3);
}

#[test]
fn a_ready_repair_waiting_three_days_is_critical_and_counts_towards_the_waiting_value() {
    let repairs = [
        repair("a", "ready", None, "2026-10-23T11:00:00Z", 10_000),
        repair("b", "ready", None, "2026-10-26T08:00:00Z", 2_000),
    ];
    let pulse = compute(&input(&repairs, &[]));
    assert_eq!(pulse.uncollected_ready_value_cents, 10_500 + 2_500);
    assert_eq!(pulse.ready_repairs[0].severity, "critical");
    assert_eq!(pulse.ready_repairs[0].days_waiting, 3);
    assert_eq!(pulse.ready_repairs[1].severity, "warning");
}

#[test]
fn ready_print_jobs_are_listed_and_count_towards_the_waiting_value() {
    let mut waiting = print_job("a", "ready", "p1", "2026-10-23T11:00:00Z");
    waiting.job_type = "mug".to_string();
    waiting.quantity = 10;
    waiting.price_cents = 4_000;
    let print_jobs = [waiting, print_job("b", "in_repair", "p1", NOW)];
    let repairs = [repair("c", "ready", None, NOW, 2_000)];
    let mut inp = input(&repairs, &[]);
    inp.print_jobs = &print_jobs;

    let pulse = compute(&inp);
    assert_eq!(pulse.ready_repairs_count, 1);
    assert_eq!(pulse.ready_print_jobs_count, 1);
    assert_eq!(pulse.active_print_jobs_count, 1);
    assert_eq!(pulse.uncollected_ready_value_cents, 2_500 + 4_000);
    assert_eq!(pulse.ready_print_jobs.len(), 1);
    let listed = &pulse.ready_print_jobs[0];
    assert_eq!(
        (
            listed.job_type.as_str(),
            listed.quantity,
            listed.days_waiting
        ),
        ("mug", 10, 3)
    );
    assert_eq!(listed.severity, "critical");
    assert_eq!(listed.amount_cents, 4_000);
}

#[test]
fn a_technician_is_busy_from_two_jobs_and_overloaded_at_five() {
    let employees = [employee("t1", "technician"), employee("s1", "sales")];
    let mut repairs: Vec<Repair> = (0..5)
        .map(|i| repair(&format!("j{i}"), "in_repair", Some("t1"), NOW, 100))
        .collect();
    let busy = compute(&input(&repairs[..2], &employees));
    assert_eq!(busy.technicians.len(), 1);
    assert_eq!(busy.technicians[0].status, "busy");
    assert_eq!(busy.technicians[0].capacity_percent, 40);
    repairs.push(repair("done", "ready", Some("t1"), NOW, 100));
    let full = compute(&input(&repairs, &employees));
    assert_eq!(full.technicians[0].status, "overloaded");
    assert_eq!(full.technicians[0].capacity_percent, 100);
    assert_eq!(
        full.technicians[0].completed_today_count, 0,
        "not handed back"
    );
}

fn print_job(id: &str, status: &str, printer: &str, created: &str) -> PrintJob {
    from(json!({
        "id": id, "key": id, "ticketNumber": format!("PRT-{id}"), "customerKey": "cus_asha",
        "customerName": "Asha", "customerPhone": "0771234567", "jobType": "general",
        "quantity": 1, "kind": { "kind": "standard" }, "items": [], "frames": [], "priceCents": 0, "costCents": 0,
        "isOverdue": false, "status": status, "assignedEmployeeId": printer,
        "createdAt": created, "updatedAt": created, "version": 1
    }))
}

/// The same people and the same day as the mobile Home screen: a job counts on the day it is
/// handed back, whenever it came in, and a print job counts for the person who prints it.
#[test]
fn a_job_is_completed_on_the_day_it_is_handed_back() {
    let monday = "2026-10-23T06:00:00Z";
    let employees = [employee("t1", "technician"), employee("p1", "printer")];
    let mut handed_back = repair("a", "delivered", Some("t1"), monday, 1_000);
    handed_back.delivered_at = Some(NOW.parse().expect("a time"));
    let mut earlier = repair("b", "delivered", Some("t1"), NOW, 1_000);
    earlier.delivered_at = Some(monday.parse().expect("a time"));
    let repairs = [handed_back, earlier];
    let mut printed = print_job("c", "delivered", "p1", monday);
    printed.delivered_at = Some(NOW.parse().expect("a time"));
    let print_jobs = [printed, print_job("d", "in_repair", "p1", monday)];

    let mut inp = input(&repairs, &employees);
    inp.print_jobs = &print_jobs;
    let pulse = compute(&inp);
    let people: Vec<(i64, i64)> = pulse
        .technicians
        .iter()
        .map(|person| (person.active_jobs_count, person.completed_today_count))
        .collect();
    assert_eq!(people, [(0, 1), (1, 1)]);
    let delivered = pulse.print_pipeline.last().expect("a last stage");
    assert_eq!(
        (delivered.stage.as_str(), delivered.count),
        ("delivered", 1)
    );
}

#[test]
fn pending_stock_quotations_are_tracked_and_flagged_ready_when_replenished() {
    let quote: Quotation = from(json!({
        "id": "q1",
        "key": "quo_1",
        "quotationNumber": "QUO-0001",
        "customerName": "Kamal",
        "items": [{
            "productKey": "prod_1",
            "name": "Screen Protector",
            "quantity": 3,
            "unitPriceCents": 1500,
            "discountCents": 0,
            "totalCents": 4500
        }],
        "subtotalCents": 4500,
        "discountType": "fixed",
        "discountValue": 0.0,
        "discountCents": 0,
        "totalCents": 4500,
        "validUntil": "2026-11-26",
        "status": "active",
        "isExpired": false,
        "hasOutOfStockItems": true,
        "createdAt": NOW,
        "updatedAt": NOW
    }));

    let empty_stock_product: Product = from(json!({
        "id": "p1", "key": "prod_1", "sku": "SP-01", "name": "Screen Protector",
        "categoryKey": "cat_1", "category": "Accessories",
        "subcategoryKey": "sub_1", "subcategory": "Protectors",
        "stockQuantity": 0, "minStockThreshold": 5,
        "priceTiers": [], "isSerialized": false, "isService": false, "warranty": { "coverage": { "kind": "none" } },
        "createdAt": NOW, "updatedAt": NOW, "version": 1
    }));

    let mut inp = input(&[], &[]);
    inp.active_quotations = std::slice::from_ref(&quote);
    inp.products = std::slice::from_ref(&empty_stock_product);

    let pulse_waiting = compute(&inp);
    assert_eq!(pulse_waiting.pending_stock_quotations.len(), 1);
    assert!(!pulse_waiting.pending_stock_quotations[0].is_ready_to_fill);
    assert!(!pulse_waiting.pending_stock_quotations[0].items[0].has_sufficient_stock);

    // When stock is replenished to 5:
    let replenished_product: Product = from(json!({
        "id": "p1", "key": "prod_1", "sku": "SP-01", "name": "Screen Protector",
        "categoryKey": "cat_1", "category": "Accessories",
        "subcategoryKey": "sub_1", "subcategory": "Protectors",
        "stockQuantity": 5, "minStockThreshold": 5,
        "priceTiers": [], "isSerialized": false, "isService": false, "warranty": { "coverage": { "kind": "none" } },
        "createdAt": NOW, "updatedAt": NOW, "version": 1
    }));
    inp.products = std::slice::from_ref(&replenished_product);

    let pulse_ready = compute(&inp);
    assert_eq!(pulse_ready.pending_stock_quotations.len(), 1);
    assert!(pulse_ready.pending_stock_quotations[0].is_ready_to_fill);
    assert!(pulse_ready.pending_stock_quotations[0].items[0].has_sufficient_stock);
}

fn stocked_product(id: &str, stock: i64, alert_level: Option<i64>) -> Product {
    from(json!({
        "id": id, "key": format!("prod_{id}"), "sku": format!("SKU-{id}"), "name": format!("Item {id}"),
        "categoryKey": "cat_1", "category": "Accessories",
        "subcategoryKey": "sub_1", "subcategory": "Protectors",
        "stockQuantity": stock, "minStockThreshold": alert_level,
        "priceTiers": [], "isSerialized": false, "isService": false, "warranty": { "coverage": { "kind": "none" } },
        "createdAt": NOW, "updatedAt": NOW, "version": 1
    }))
}

#[test]
fn only_products_with_an_alert_level_can_be_low_on_stock() {
    let products = [
        stocked_product("a", 3, Some(5)),
        stocked_product("b", 3, None),
        stocked_product("c", 0, None),
        stocked_product("d", 0, Some(0)),
        stocked_product("e", 6, Some(5)),
        stocked_product("f", 1, Some(0)),
    ];
    let mut inp = input(&[], &[]);
    inp.products = &products;

    let low_stock = compute(&inp).low_stock;
    let listed: Vec<(&str, i64, bool)> = low_stock
        .iter()
        .map(|item| (item.name.as_str(), item.threshold, item.out_of_stock))
        .collect();
    assert_eq!(
        listed,
        [("Item a", 5, false), ("Item d", 0, true)],
        "a product with no level is never listed, not even when empty; no built-in line is applied"
    );
}
