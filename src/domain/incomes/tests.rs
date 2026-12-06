use super::ReceivedInto;

const ALL: [ReceivedInto; 5] = [
    ReceivedInto::Drawer,
    ReceivedInto::Cash,
    ReceivedInto::Bank,
    ReceivedInto::Card,
    ReceivedInto::Online,
];

#[test]
fn every_way_of_receiving_reads_back_from_its_stored_name() {
    for received_into in ALL {
        assert_eq!(
            ReceivedInto::parse(received_into.as_str()),
            Some(received_into)
        );
        let wire = serde_json::to_value(received_into).expect("the value serializes to JSON");
        assert_eq!(wire, received_into.as_str());
    }
    assert_eq!(ReceivedInto::parse("cheque"), None);
}

#[test]
fn the_ledger_records_every_way_but_drawer_cash() {
    let ledger: Vec<ReceivedInto> = ALL.into_iter().filter(|r| r.records_in_ledger()).collect();
    assert_eq!(
        ledger,
        [
            ReceivedInto::Cash,
            ReceivedInto::Bank,
            ReceivedInto::Card,
            ReceivedInto::Online
        ]
    );
}
