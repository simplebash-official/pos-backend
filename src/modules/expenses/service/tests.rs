use crate::domain::expenses::ExpenseStatus;

#[test]
fn status_follows_what_is_paid() {
    assert_eq!(ExpenseStatus::of(1000, 0), ExpenseStatus::Unpaid);
    assert_eq!(ExpenseStatus::of(1000, 400), ExpenseStatus::PartPaid);
    assert_eq!(ExpenseStatus::of(1000, 1000), ExpenseStatus::Paid);
}
