use super::compute::compute;

use chrono::NaiveDate;

use super::*;

fn today() -> NaiveDate {
    NaiveDate::from_ymd_opt(2026, 10, 26).unwrap()
}

fn line(
    key: &str,
    unit: i64,
    quantity: i64,
    discount: Option<CalcQuotationLineDiscount>,
) -> CalcQuotationLine {
    CalcQuotationLine {
        key: key.into(),
        name: format!("Item {key}"),
        unit_price_cents: Some(unit),
        quantity,
        discount,
    }
}

fn discount(
    kind: QuotationDiscountType,
    scope: QuotationDiscountScope,
    value: f64,
) -> Option<CalcQuotationLineDiscount> {
    Some(CalcQuotationLineDiscount { kind, scope, value })
}

fn request(lines: Vec<CalcQuotationLine>) -> CalcQuotationRequest {
    CalcQuotationRequest {
        customer_key: Some("cus_1".into()),
        customer_name: String::new(),
        lines,
        order_discount: None,
        valid_until: "2026-11-25".into(),
    }
}

#[test]
fn a_percentage_a_per_unit_and_a_whole_line_discount() {
    use QuotationDiscountScope::{PerUnit, Total};
    use QuotationDiscountType::{Fixed, Percentage};
    let reply = compute(
        &request(vec![
            line("a", 650, 1, discount(Percentage, Total, 10.0)),
            line("b", 1000, 3, discount(Fixed, PerUnit, 150.0)),
            line("c", 1000, 3, discount(Fixed, Total, 150.0)),
            line("d", 500, 1, discount(Fixed, Total, 800.0)),
        ]),
        today(),
    )
    .unwrap();
    let discounts: Vec<i64> = reply.lines.iter().map(|l| l.discount_cents).collect();
    assert_eq!(discounts, vec![65, 450, 150, 500]);
    let totals: Vec<i64> = reply.lines.iter().map(|l| l.total_cents).collect();
    assert_eq!(totals, vec![585, 2550, 2850, 0]);
    assert_eq!(reply.subtotal_cents, 585 + 2550 + 2850);
    assert_eq!(reply.gross_subtotal_cents, 650 + 3000 + 3000 + 500);
    assert_eq!(reply.line_discounts_cents, 65 + 450 + 150 + 500);
    assert!(reply.blockers.is_empty(), "{:?}", reply.blockers);
}

#[test]
fn a_per_unit_discount_on_one_unit_is_the_whole_line_and_the_order_discount_applies_after() {
    use QuotationDiscountScope::PerUnit;
    use QuotationDiscountType::{Fixed, Percentage};
    let mut req = request(vec![line("a", 1000, 1, discount(Fixed, PerUnit, 200.0))]);
    req.order_discount = Some(CalcQuotationOrderDiscount {
        kind: Percentage,
        value: 10.0,
    });
    let reply = compute(&req, today()).unwrap();
    assert_eq!(reply.lines[0].discount_cents, 200);
    assert_eq!(
        (
            reply.subtotal_cents,
            reply.discount_cents,
            reply.total_cents
        ),
        (800, 80, 720)
    );
}

#[test]
fn blockers_say_what_is_missing_in_order() {
    let mut req = request(vec![line("a", 100, 0, None)]);
    req.customer_key = None;
    req.lines[0].name = "  ".into();
    req.valid_until = "2026-10-01".into();
    req.order_discount = Some(CalcQuotationOrderDiscount {
        kind: QuotationDiscountType::Percentage,
        value: 150.0,
    });
    let codes: Vec<_> = compute(&req, today())
        .unwrap()
        .blockers
        .iter()
        .map(|b| b.code)
        .collect();
    assert_eq!(
        codes,
        vec![
            QuotationBlockerCode::CustomerMissing,
            QuotationBlockerCode::NameMissing,
            QuotationBlockerCode::OrderDiscountOver100,
            QuotationBlockerCode::ValidUntilInPast,
        ]
    );
    let mut empty = request(vec![]);
    empty.valid_until = "2026-02-30".into();
    let codes: Vec<_> = compute(&empty, today())
        .unwrap()
        .blockers
        .iter()
        .map(|b| b.code)
        .collect();
    assert_eq!(
        codes,
        vec![
            QuotationBlockerCode::NoLines,
            QuotationBlockerCode::ValidUntilInvalid
        ]
    );
}

#[test]
fn today_is_still_valid_and_out_of_range_input_is_refused() {
    let mut req = request(vec![line("a", 100, 1, None)]);
    req.valid_until = "2026-10-26".into();
    assert!(compute(&req, today()).unwrap().blockers.is_empty());
    req.lines[0].unit_price_cents = Some(-1);
    assert!(compute(&req, today()).is_err());
}

#[test]
fn an_empty_price_blocks_and_a_price_of_zero_does_not() {
    let mut req = request(vec![line("a", 500, 1, None), line("b", 0, 1, None)]);
    let free = compute(&req, today()).expect("computes");
    assert_eq!(free.total_cents, 500);
    assert_eq!(free.lines.len(), 2);
    assert!(
        free.blockers
            .iter()
            .all(|b| b.code != QuotationBlockerCode::PriceMissing)
    );

    req.lines[0].unit_price_cents = None;
    let empty = compute(&req, today()).expect("computes");
    assert_eq!(empty.total_cents, 0);
    let priced: Vec<&str> = empty.lines.iter().map(|l| l.key.as_str()).collect();
    assert_eq!(priced, ["b"]);
    assert!(
        empty
            .blockers
            .iter()
            .any(|b| b.code == QuotationBlockerCode::PriceMissing && b.line == Some(0))
    );
}
