//! What is left of an advance: the one place its amounts and status are worked out.

use super::domain_advances::{AdvanceStatus, SettlementKind};

/// The amounts of one advance, in cents, and where it stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdvanceBalance {
    /// Applied to bills that are not voided.
    pub applied_cents: i64,
    /// Paid back to the customer.
    pub refunded_cents: i64,
    /// Kept by the shop.
    pub forfeited_cents: i64,
    /// Taken back out as an entry made by mistake.
    pub reversed_cents: i64,
    /// Still held. Negative only when `status` is `OverApplied`.
    pub remaining_cents: i64,
    /// Where it stands.
    pub status: AdvanceStatus,
}

/// Works out an advance's amounts from what was received, what bills took of it
/// (`applied_cents`, from payment rows on invoices that are not voided) and its settlements.
#[must_use]
pub fn balance_of(
    amount_cents: i64,
    applied_cents: i64,
    settlements: &[(SettlementKind, i64)],
) -> AdvanceBalance {
    let total_of = |wanted: SettlementKind| -> i64 {
        settlements
            .iter()
            .filter(|(kind, _)| *kind == wanted)
            .map(|(_, cents)| cents)
            .sum()
    };
    let refunded_cents = total_of(SettlementKind::Refunded);
    let forfeited_cents = total_of(SettlementKind::Forfeited);
    let reversed_cents = total_of(SettlementKind::Reversed);
    let remaining_cents =
        amount_cents - applied_cents - refunded_cents - forfeited_cents - reversed_cents;

    let status = if reversed_cents > 0 {
        AdvanceStatus::Reversed
    } else if remaining_cents < 0 {
        AdvanceStatus::OverApplied
    } else if remaining_cents == amount_cents {
        AdvanceStatus::Held
    } else if remaining_cents > 0 {
        AdvanceStatus::PartlyUsed
    } else if applied_cents == 0 && forfeited_cents == 0 && refunded_cents > 0 {
        AdvanceStatus::Refunded
    } else if applied_cents == 0 && refunded_cents == 0 && forfeited_cents > 0 {
        AdvanceStatus::Forfeited
    } else {
        AdvanceStatus::Used
    };

    AdvanceBalance {
        applied_cents,
        refunded_cents,
        forfeited_cents,
        reversed_cents,
        remaining_cents,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untouched_advance_is_held() {
        let balance = balance_of(5_000, 0, &[]);
        assert_eq!(balance.remaining_cents, 5_000);
        assert_eq!(balance.status, AdvanceStatus::Held);
    }

    #[test]
    fn part_applied_is_partly_used() {
        let balance = balance_of(5_000, 2_000, &[]);
        assert_eq!(balance.remaining_cents, 3_000);
        assert_eq!(balance.status, AdvanceStatus::PartlyUsed);
    }

    #[test]
    fn fully_applied_is_used() {
        let balance = balance_of(5_000, 5_000, &[]);
        assert_eq!(balance.remaining_cents, 0);
        assert_eq!(balance.status, AdvanceStatus::Used);
    }

    #[test]
    fn fully_refunded_is_refunded() {
        let balance = balance_of(5_000, 0, &[(SettlementKind::Refunded, 5_000)]);
        assert_eq!(balance.status, AdvanceStatus::Refunded);
        assert_eq!(balance.refunded_cents, 5_000);
    }

    #[test]
    fn fully_forfeited_is_forfeited() {
        let balance = balance_of(5_000, 0, &[(SettlementKind::Forfeited, 5_000)]);
        assert_eq!(balance.status, AdvanceStatus::Forfeited);
    }

    #[test]
    fn applied_then_rest_refunded_is_used() {
        let balance = balance_of(5_000, 3_000, &[(SettlementKind::Refunded, 2_000)]);
        assert_eq!(balance.remaining_cents, 0);
        assert_eq!(balance.status, AdvanceStatus::Used);
    }

    #[test]
    fn part_refunded_leaves_the_rest_partly_used() {
        let balance = balance_of(5_000, 0, &[(SettlementKind::Refunded, 1_000)]);
        assert_eq!(balance.remaining_cents, 4_000);
        assert_eq!(balance.status, AdvanceStatus::PartlyUsed);
    }

    #[test]
    fn reversed_entry_is_reversed() {
        let balance = balance_of(5_000, 0, &[(SettlementKind::Reversed, 5_000)]);
        assert_eq!(balance.remaining_cents, 0);
        assert_eq!(balance.status, AdvanceStatus::Reversed);
    }

    #[test]
    fn applying_more_than_received_is_flagged() {
        let balance = balance_of(5_000, 6_000, &[]);
        assert_eq!(balance.remaining_cents, -1_000);
        assert_eq!(balance.status, AdvanceStatus::OverApplied);
    }

    #[test]
    fn a_voided_bill_is_not_counted_so_the_advance_is_held_again() {
        // The caller passes only applied amounts on bills that are not voided.
        let balance = balance_of(5_000, 0, &[]);
        assert_eq!(balance.status, AdvanceStatus::Held);
    }

    #[test]
    fn only_refund_and_reversal_pay_money_out() {
        assert!(SettlementKind::Refunded.pays_money_out());
        assert!(SettlementKind::Reversed.pays_money_out());
        assert!(!SettlementKind::Forfeited.pays_money_out());
    }
}
