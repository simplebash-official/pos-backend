//! What the cost of a sale's one-time charges writes to the drawer or the expense ledger.
//! Everything is checked before the sale is written; the rows go in the invoice's transaction.

use crate::clients::db::Db;
use crate::clients::uow::Tx;
use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_day;
use crate::domain::billing::{ChargeCostPayment, CostApproval, CreateSaleItemRequest};
use crate::domain::cash_categories::category_key;
use crate::domain::expenses::{CreateExpenseRequest, PaidFrom};
use crate::domain::sessions::{CashMovementType, CreateCashMovementRequest};
use crate::domain::users::ApprovalCaller;
use crate::modules::expenses::service as expense_service;
use crate::modules::expenses::service::PreparedExpense;
use crate::modules::sessions::model::CashMovementDocument;
use crate::modules::sessions::service::movement as movement_service;
use chrono::Utc;

/// The system category the money is filed under: the sale line already counts it as cost.
const CHARGE_COST_CATEGORY: &str = "One-time charge costs";

/// The longest note a drawer movement takes.
const MOVEMENT_NOTE_MAX: usize = 200;

/// The sale the costs belong to.
pub(super) struct CostContext<'a> {
    pub(super) caller: &'a ApprovalCaller,
    pub(super) session_key: Option<&'a str>,
    /// Cash this sale puts in the drawer, counted before the drawer limit is checked.
    pub(super) cash_in_cents: i64,
    pub(super) approval: Option<&'a CostApproval>,
    pub(super) device_id: Option<&'a str>,
}

#[derive(Debug, Default)]
pub(super) struct ChargeCosts {
    /// One drawer movement for every charge paid from the drawer, and whose drawer it moves.
    drawer: Option<(CashMovementDocument, String)>,
    ledger: Vec<PreparedExpense>,
}

impl ChargeCosts {
    pub(super) fn is_empty(&self) -> bool {
        self.drawer.is_none() && self.ledger.is_empty()
    }

    /// Points every payment at the invoice, once it is numbered.
    pub(super) fn set_invoice_number(&mut self, invoice_number: &str) {
        if let Some((movement, _)) = &mut self.drawer {
            movement.reference_no = Some(invoice_number.to_string());
        }
        for expense in &mut self.ledger {
            expense.set_reference_no(invoice_number);
        }
    }

    pub(super) async fn write(self, tx: &mut Tx) -> AppResult<()> {
        if let Some((movement, drawer_owner)) = self.drawer {
            movement_service::write_movement(tx, movement, &drawer_owner).await?;
        }
        for expense in self.ledger {
            expense_service::write_expense(tx, expense).await?;
        }
        Ok(())
    }
}

/// What the line's units cost in all.
fn line_cost_cents(item: &CreateSaleItemRequest) -> AppResult<i64> {
    let Some(unit_cost_cents) = item.unit_cost_cents else {
        return Err(AppError::validation("A charge must include unitCostCents"));
    };
    unit_cost_cents
        .checked_mul(item.quantity)
        .ok_or_else(|| AppError::validation("The charge's cost is too large"))
}

/// Checks and numbers every payment the charges call for, writing nothing. The drawer goes first:
/// its limit and PIN are what usually refuse a sale, before any expense number is used up.
pub(super) async fn prepare_charge_costs(
    db: &Db,
    items: &[CreateSaleItemRequest],
    sale: CostContext<'_>,
) -> AppResult<ChargeCosts> {
    let mut costs = ChargeCosts::default();
    let mut expenses = Vec::new();
    let mut drawer_cents = 0_i64;
    let mut drawer_names = Vec::new();
    let mut terminal = None;
    let category = category_key(CashMovementType::PettyExpense, CHARGE_COST_CATEGORY);
    for item in items {
        let Some(payment) = &item.cost_payment else {
            continue;
        };
        let amount_cents = line_cost_cents(item)?;
        let name = item.name.as_deref().map(str::trim).map(str::to_string);
        let (paid_from, due_date) = match payment {
            ChargeCostPayment::Drawer { terminal_id } => {
                drawer_cents = drawer_cents
                    .checked_add(amount_cents)
                    .ok_or_else(|| AppError::validation("The charges' cost is too large"))?;
                drawer_names.extend(name);
                terminal = Some(terminal_id);
                continue;
            }
            ChargeCostPayment::Cash => (PaidFrom::Cash, None),
            ChargeCostPayment::Bank => (PaidFrom::Bank, None),
            ChargeCostPayment::Card => (PaidFrom::Card, None),
            ChargeCostPayment::Online => (PaidFrom::Online, None),
            ChargeCostPayment::Unpaid { due_date } => (PaidFrom::Unpaid, due_date.clone()),
            ChargeCostPayment::AlreadyPaid => continue,
        };
        expenses.push(CreateExpenseRequest {
            expense_date: shop_day(Utc::now()).format("%Y-%m-%d").to_string(),
            category_key: category.clone(),
            item_description: name,
            payee_key: None,
            payee_name: None,
            amount_cents,
            paid_from,
            due_date,
            reference_no: None,
            note: None,
            settlements: Vec::new(),
        });
    }

    if let Some(terminal_id) = terminal {
        let note: String = drawer_names
            .join(", ")
            .chars()
            .take(MOVEMENT_NOTE_MAX)
            .collect();
        let movement = movement_service::prepare_movement(
            db,
            sale.caller,
            CreateCashMovementRequest {
                movement_type: CashMovementType::PettyExpense,
                amount_cents: drawer_cents,
                session_key: sale.session_key.map(str::to_string),
                terminal_id: terminal_id.clone(),
                category_key: category,
                custom_label: None,
                payee_key: None,
                payee_name: None,
                period_start: None,
                period_end: None,
                reference_no: None,
                note: Some(note),
                manager_pin: sale.approval.map(|approval| approval.manager_pin.clone()),
                override_reason: sale
                    .approval
                    .and_then(|approval| approval.override_reason.clone()),
                confirm_duplicate: false,
                settlements: Vec::new(),
            },
            sale.device_id.map(str::to_string),
            None,
            sale.cash_in_cents,
        )
        .await?;
        let drawer_owner = movement_service::drawer_owner(
            db,
            movement.session_key.as_deref(),
            &sale.caller.user_id,
        )
        .await?;
        costs.drawer = Some((movement, drawer_owner));
    }
    for request in expenses {
        let expense = expense_service::prepare_expense(
            db,
            sale.caller.user_id.clone(),
            sale.caller.name.clone(),
            request,
            sale.device_id.map(str::to_string),
        )
        .await?;
        costs.ledger.push(expense);
    }
    Ok(costs)
}
