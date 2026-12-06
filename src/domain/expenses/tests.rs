use super::PaidFrom;

const ALL: [PaidFrom; 6] = [
    PaidFrom::Drawer,
    PaidFrom::Cash,
    PaidFrom::Bank,
    PaidFrom::Card,
    PaidFrom::Online,
    PaidFrom::Unpaid,
];

#[test]
fn every_way_of_paying_reads_back_from_its_stored_name() {
    for paid_from in ALL {
        assert_eq!(PaidFrom::parse(paid_from.as_str()), Some(paid_from));
        let wire = serde_json::to_value(paid_from).expect("the value serializes to JSON");
        assert_eq!(wire, paid_from.as_str());
    }
    assert_eq!(PaidFrom::parse("cheque"), None);
}

#[test]
fn the_ledger_records_every_payment_but_drawer_cash_and_none_at_all() {
    let ledger: Vec<PaidFrom> = ALL.into_iter().filter(|p| p.pays_ledger()).collect();
    assert_eq!(
        ledger,
        [
            PaidFrom::Cash,
            PaidFrom::Bank,
            PaidFrom::Card,
            PaidFrom::Online
        ]
    );
}
