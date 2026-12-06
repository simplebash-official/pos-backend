use super::domain_sessions::{CashDirection, CashMovementType};

#[test]
fn shop_supplies_is_a_cash_payout_like_a_small_expense() {
    let kind = CashMovementType::ShopSupplies;
    assert_eq!(kind.as_str(), "shop_supplies");
    assert_eq!(CashMovementType::parse("shop_supplies"), Some(kind));
    assert_eq!(kind.direction(), CashDirection::Out);
    assert_eq!(kind.drawer_delta_cents(500), -500);
    assert!(kind.is_over_drawer(600, 500));
    assert!(!kind.needs_manager_pin(500, None, None, false));
}

#[test]
fn every_kind_round_trips_through_its_wire_name() {
    for kind in CashMovementType::ALL {
        assert_eq!(CashMovementType::parse(kind.as_str()), Some(kind));
    }
}
