//! How each ledger row moves a shift's totals: the one copy, used by every live write
//! (`sessions::service::till`) and by both sync recomputes.

use crate::domain::sessions::CashMovementType;

/// Starts the notes of the payment rows that take back a voided credit note's money.
pub const CREDIT_NOTE_REVERSAL_PREFIX: &str = "Reversal of credit note ";

/// Ledger-derived counters and state for one `register_sessions` row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionLedger {
    pub total_cash_sales_cents: i64,
    pub total_card_sales_cents: i64,
    pub total_online_sales_cents: i64,
    pub total_credit_sales_cents: i64,
    pub total_cash_refunds_cents: i64,
    pub total_cash_advances_cents: i64,
    pub total_cash_advance_refunds_cents: i64,
    pub total_pay_in_cents: i64,
    pub total_pay_out_cents: i64,
    pub total_owner_withdrawals_cents: i64,
    pub total_cash_drops_cents: i64,
    pub has_late_movements: bool,
}

impl SessionLedger {
    /// Accumulates one non-deleted payment linked to the session.
    pub fn record_payment(&mut self, amount_cents: i64, payment_method: &str, notes: Option<&str>) {
        if amount_cents < 0 {
            if payment_method == "cash" {
                self.total_cash_refunds_cents += -amount_cents;
            }
        } else if notes.is_some_and(|text| text.starts_with(CREDIT_NOTE_REVERSAL_PREFIX)) {
            // Taking a refund back is no sale: it lowers the refunds it undoes.
            if payment_method == "cash" {
                self.total_cash_refunds_cents -= amount_cents;
            }
        } else {
            match payment_method {
                "cash" => self.total_cash_sales_cents += amount_cents,
                "card" => self.total_card_sales_cents += amount_cents,
                "online" => self.total_online_sales_cents += amount_cents,
                // An advance's money was counted when it was received.
                _ => {}
            }
        }
    }

    /// Accumulates one customer advance linked to the session; only cash is drawer money.
    pub fn record_advance(&mut self, payment_method: &str, amount_cents: i64) {
        if payment_method == "cash" {
            self.total_cash_advances_cents += amount_cents;
        }
    }

    /// Accumulates one advance settlement linked to the session; a refund or a reversal of a
    /// cash advance takes cash out of the drawer, a forfeit moves none.
    pub fn record_advance_settlement(
        &mut self,
        kind: &str,
        payment_method: Option<&str>,
        amount_cents: i64,
    ) {
        let pays_out = matches!(kind, "refunded" | "reversed");
        if pays_out && payment_method == Some("cash") {
            self.total_cash_advance_refunds_cents += amount_cents;
        }
    }

    /// Accumulates the unpaid balance booked at checkout on one credit invoice
    /// linked to the session: what is left after the advances and the deposit.
    pub fn record_credit_invoice(
        &mut self,
        total_cents: i64,
        advance_cents: i64,
        amount_received_cents: Option<i64>,
    ) {
        let unpaid = (total_cents - advance_cents - amount_received_cents.unwrap_or(0)).max(0);
        self.total_credit_sales_cents += unpaid;
    }

    /// Accumulates one non-deleted cash movement linked to the session.
    pub fn record_movement(
        &mut self,
        movement_type: CashMovementType,
        amount_cents: i64,
        reversed: bool,
        recorded_late: bool,
    ) {
        let signed = if reversed {
            -amount_cents
        } else {
            amount_cents
        };
        match movement_type {
            CashMovementType::AddCash => self.total_pay_in_cents += signed,
            CashMovementType::PettyExpense
            | CashMovementType::ShopSupplies
            | CashMovementType::RentAndBills
            | CashMovementType::StaffPayment
            | CashMovementType::SupplierPayment => self.total_pay_out_cents += signed,
            CashMovementType::OwnerWithdrawal => self.total_owner_withdrawals_cents += signed,
            CashMovementType::CashDrop => self.total_cash_drops_cents += signed,
            CashMovementType::NoSale => {}
        }
        if recorded_late {
            self.has_late_movements = true;
        }
    }

    /// The cash the drawer should hold: the opening float and everything the ledger took in, less
    /// everything it paid out. With no float, how much the ledger moves the drawer.
    #[must_use]
    pub fn expected_cash(&self, opening_float_cents: i64) -> i64 {
        opening_float_cents + self.total_cash_sales_cents + self.total_pay_in_cents
            - self.total_pay_out_cents
            - self.total_cash_refunds_cents
            + self.total_cash_advances_cents
            - self.total_cash_advance_refunds_cents
            - self.total_owner_withdrawals_cents
            - self.total_cash_drops_cents
    }

    /// Returns `(expected_cash_cents, cash_variance_cents)` matching the session status.
    /// Open and reopened shifts leave both `None`; closing/closed shifts persist both.
    #[must_use]
    pub fn closing_cash(
        &self,
        status: &str,
        opening_float_cents: i64,
        counted_cash_cents: Option<i64>,
    ) -> (Option<i64>, Option<i64>) {
        if matches!(status, "closing" | "closed") {
            let expected = self.expected_cash(opening_float_cents);
            let variance = counted_cash_cents.map(|counted| counted - expected);
            (Some(expected), variance)
        } else {
            (None, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SessionLedger;
    use crate::domain::sessions::CashMovementType;

    #[test]
    fn advances_count_only_in_cash_and_only_refunds_and_reversals_pay_back() {
        let mut ledger = SessionLedger::default();
        ledger.record_advance("cash", 5_000);
        ledger.record_advance("card", 9_000);
        ledger.record_advance("online", 4_000);
        ledger.record_advance_settlement("refunded", Some("cash"), 1_500);
        ledger.record_advance_settlement("reversed", Some("cash"), 500);
        ledger.record_advance_settlement("refunded", Some("card"), 700);
        ledger.record_advance_settlement("forfeited", None, 800);
        assert_eq!(ledger.total_cash_advances_cents, 5_000);
        assert_eq!(ledger.total_cash_advance_refunds_cents, 2_000);
        // Advance money is not a sale, and the drawer holds what came in less what went back.
        assert_eq!(ledger.total_cash_sales_cents, 0);
        assert_eq!(ledger.expected_cash(10_000), 10_000 + 5_000 - 2_000);
    }

    #[test]
    fn ledger_aggregates_sales_refunds_credit_movements_and_reversals() {
        let mut ledger = SessionLedger::default();
        ledger.record_payment(5_000, "cash", None);
        ledger.record_payment(3_000, "card", Some("Card ending 4242"));
        ledger.record_payment(2_000, "online", None);
        // Taking a refund back is no sale: it lowers the refunds.
        ledger.record_payment(
            1_200,
            "cash",
            Some("Reversal of credit note CN-000001 (voided)"),
        );
        // What a customer pays for dearer goods in an exchange is a sale like any other.
        ledger.record_payment(
            300,
            "cash",
            Some("Payment for exchange/credit note difference CN-000004"),
        );
        // Partial credit sale deposit (paid cash) + unpaid credit balance.
        ledger.record_payment(1_500, "cash", Some("Deposit at checkout"));
        ledger.record_credit_invoice(6_000, 0, Some(1_500));
        // Cash refund reduces cash expectation.
        ledger.record_payment(-800, "cash", Some("Refund for credit note CN-000002"));
        ledger.record_payment(-400, "card", Some("Refund for credit note CN-000003"));
        // Pay in, pay out + reversal cancelling out, late owner withdrawal, cash drop.
        ledger.record_movement(CashMovementType::AddCash, 1_000, false, false);
        ledger.record_movement(CashMovementType::PettyExpense, 600, false, false);
        ledger.record_movement(CashMovementType::PettyExpense, 600, true, false);
        ledger.record_movement(CashMovementType::StaffPayment, 400, false, false);
        ledger.record_movement(CashMovementType::OwnerWithdrawal, 500, false, true);
        ledger.record_movement(CashMovementType::CashDrop, 2_000, false, false);

        assert_eq!(ledger.total_cash_sales_cents, 6_800);
        assert_eq!(ledger.total_card_sales_cents, 3_000);
        assert_eq!(ledger.total_online_sales_cents, 2_000);
        assert_eq!(ledger.total_credit_sales_cents, 4_500);
        assert_eq!(ledger.total_cash_refunds_cents, -400);
        assert_eq!(ledger.total_pay_in_cents, 1_000);
        assert_eq!(ledger.total_pay_out_cents, 400);
        assert_eq!(ledger.total_owner_withdrawals_cents, 500);
        assert_eq!(ledger.total_cash_drops_cents, 2_000);
        assert!(ledger.has_late_movements);

        // 10_000 + 6_800 + 1_000 - 400 + 400 - 500 - 2_000 = 15_300
        assert_eq!(ledger.expected_cash(10_000), 15_300);
        assert_eq!(ledger.closing_cash("open", 10_000, None), (None, None));
        assert_eq!(
            ledger.closing_cash("closed", 10_000, Some(15_000)),
            (Some(15_300), Some(-300))
        );
    }
}
