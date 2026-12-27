use super::service_movement::NOTE_MAX;
use super::service_movement::cash_in_drawer;
use crate::clients::db::Db;

use crate::core::constants::{codes, prefixes};
use crate::core::error::{AppError, AppResult};
use crate::core::id::generate_id;
use crate::core::utils::{clean_text, money};

use crate::domain::sessions::{CashMovementType, CreateCashMovementRequest};
use crate::domain::users::ApprovalCaller;

use crate::modules::sessions::model::CashMovementDocument;

use crate::modules::{
    cash_categories, cash_settings, payees, recurring_expenses, sequences, users,
};
use chrono::NaiveDate;
use mongodb::bson::DateTime as BsonDateTime;

const LABEL_MAX: usize = 60;

const REFERENCE_MAX: usize = 60;

fn parse_period(start: Option<&str>, end: Option<&str>) -> AppResult<Option<(String, String)>> {
    match (start.map(str::trim), end.map(str::trim)) {
        (None, None) => Ok(None),
        (Some(s), Some(e)) => {
            let parse = |v: &str| {
                NaiveDate::parse_from_str(v, "%Y-%m-%d")
                    .map_err(|_| AppError::validation("Please pick a valid period."))
            };
            if parse(s)? > parse(e)? {
                return Err(AppError::validation("The period must end after it starts."));
            }
            Ok(Some((s.to_string(), e.to_string())))
        }
        _ => Err(AppError::validation(
            "Please give both the start and the end of the period.",
        )),
    }
}

/// Refuses a field that does not belong to the movement type, so a stale form cannot save data nothing will read.
fn forbid(applies: bool, present: bool, what: &str) -> AppResult<()> {
    if !applies && present {
        return Err(AppError::validation(format!(
            "{what} does not apply to this kind of payment."
        )));
    }
    Ok(())
}

/// Everything `record_movement` checks, with nothing written: the shift, the amount, the
/// category, the fields this type needs, the payee, the drawer limit and any manager PIN, and
/// the movement number taken. Returns the row ready to insert. `receipt_key` marks a movement
/// recorded together with a supplier receipt; `cash_added_cents` is cash that goes into the
/// drawer earlier in the same save (the owner's own money), counted when checking the drawer limit.
pub(crate) async fn prepare_movement(
    db: &Db,
    caller: &ApprovalCaller,
    body: CreateCashMovementRequest,
    device_id: Option<String>,
    receipt_key: Option<String>,
    cash_added_cents: i64,
) -> AppResult<CashMovementDocument> {
    {
        let movement_type = body.movement_type;
        if body.terminal_id.trim().is_empty() {
            return Err(AppError::validation("terminalId is required"));
        }

        let drawer = cash_in_drawer(db, body.session_key.as_deref(), &caller.user_id).await?;
        let cash_in_drawer = drawer.cents + cash_added_cents;

        if movement_type == CashMovementType::NoSale {
            if body.amount_cents != 0 {
                return Err(AppError::validation("A no-sale open has no amount."));
            }
        } else if body.amount_cents <= 0 {
            return Err(AppError::validation(
                "Movement amount must be greater than zero",
            ));
        }

        let category =
            cash_categories::service::category_for_movement(db, &body.category_key, movement_type)
                .await?;
        let custom_label = clean_text("The label", body.custom_label.as_deref(), LABEL_MAX)?;
        if custom_label.is_some()
            && category.key != cash_categories::service::other_category_key(movement_type)
        {
            return Err(AppError::validation(
                "A one-off label can only be used with the Other category.",
            ));
        }
        let reference_no =
            clean_text("The reference", body.reference_no.as_deref(), REFERENCE_MAX)?;
        let note = clean_text("The note", body.note.as_deref(), NOTE_MAX)?;
        let period = parse_period(body.period_start.as_deref(), body.period_end.as_deref())?;
        let typed_payee = clean_text("The name", body.payee_name.as_deref(), 60)?;

        use CashMovementType as T;
        let has_payee = body.payee_key.is_some() || typed_payee.is_some();
        forbid(
            !matches!(movement_type, T::CashDrop | T::NoSale),
            has_payee,
            "A name",
        )?;
        forbid(
            matches!(movement_type, T::RentAndBills | T::StaffPayment),
            period.is_some(),
            "A period",
        )?;
        forbid(
            matches!(
                movement_type,
                T::PettyExpense
                    | T::ShopSupplies
                    | T::RentAndBills
                    | T::SupplierPayment
                    | T::AddCash
            ),
            reference_no.is_some(),
            "A reference",
        )?;

        let paid_to =
            payees::service::paid_to(db, movement_type, body.payee_key.as_deref(), typed_payee)
                .await?;
        if movement_type == T::OwnerWithdrawal && paid_to.name.is_none() {
            return Err(AppError::validation("Please enter who took the cash."));
        }
        if movement_type == T::RentAndBills {
            let Some((start, _)) = &period else {
                return Err(AppError::validation(
                    "Please pick the period this payment covers.",
                ));
            };
            if !body.confirm_duplicate {
                recurring_expenses::service::refuse_paid_month(
                    db,
                    recurring_expenses::service::MonthPayment {
                        category_key: &category.key,
                        category_name: &category.name,
                        payee_key: paid_to.key.as_deref(),
                        month: &start[..7],
                        own_number: None,
                    },
                )
                .await?;
            }
        }

        // A payout bigger than the cash in the drawer is allowed only with a manager's approval:
        // a Staff member sends a manager's PIN and says why; a signed-in manager or owner approves
        // it themselves and sends neither.
        let takes_cash_out = movement_type.takes_cash_out();
        let over_drawer = movement_type.is_over_drawer(body.amount_cents, cash_in_drawer);
        let override_reason = clean_text("The reason", body.override_reason.as_deref(), NOTE_MAX)?;
        if caller.self_approves() {
            if override_reason.is_some() {
                return Err(AppError::validation(
                    "A signed-in manager or owner approves this themselves, so no reason is sent.",
                ));
            }
        } else if over_drawer {
            if body.manager_pin.is_none() || override_reason.is_none() {
                return Err(AppError::conflict(
                    codes::DRAWER_CASH_EXCEEDED,
                    format!(
                        "The drawer only holds {}. To pay out more, a manager or owner needs to enter their PIN and say why.",
                        money(cash_in_drawer)
                    ),
                ));
            }
        } else {
            // One approval can cover several payments of a supplier receipt, so its reason may
            // ride along on a payment that does not go over the drawer; it is not stored there.
            forbid(
                receipt_key.is_some(),
                override_reason.is_some(),
                "A reason for going over the drawer",
            )?;
        }

        // A manager PIN: always for owner drawings and staff pay, above the category's own limit or the
        // shop-wide one, and to go over the drawer.
        // The shop-wide limit is about cash leaving the drawer; cash put in never needs it.
        let shop_limit = if takes_cash_out {
            cash_settings::service::approval_threshold_cents(db).await?
        } else {
            None
        };
        let pin_needed = movement_type.needs_manager_pin(
            body.amount_cents,
            category.requires_approval_over_cents,
            shop_limit,
            over_drawer,
        );
        let mut approved_by_id = None;
        let mut approved_by_name = None;
        if pin_needed {
            let approver = users::service::pin_approver(db, caller, body.manager_pin.as_deref())
                .await?
                .ok_or_else(|| {
                    AppError::forbidden_with_code(
                        "A manager or owner PIN is required for this payment",
                        codes::PIN_NOT_SET,
                    )
                })?;
            approved_by_id = Some(approver.user_id);
            approved_by_name = Some(approver.name);
        }

        let movement_number =
            sequences::service::next_number(db, "cash_movement", device_id).await?;

        let now = BsonDateTime::now();
        Ok(CashMovementDocument {
            id: None,
            key: generate_id(prefixes::CASH_MOVEMENT),
            movement_number,
            movement_type,
            direction: movement_type.direction(),
            amount_cents: body.amount_cents,
            session_key: drawer.session_key,
            terminal_id: body.terminal_id.clone(),
            category_key: category.key.clone(),
            custom_label,
            payee_key: paid_to.key,
            payee_name: paid_to.name,
            period_start: period.as_ref().map(|p| p.0.clone()),
            period_end: period.map(|p| p.1),
            reference_no,
            note,
            recorded_by_user_id: caller.user_id.clone(),
            recorded_by_name_snapshot: caller.name.clone(),
            approved_by_user_id: approved_by_id,
            approved_by_name_snapshot: approved_by_name,
            approval_reason: if over_drawer { override_reason } else { None },
            reverses_key: None,
            recorded_late: false,
            original_variance_session_key: None,
            receipt_key,
            version: 1,
            created_at: now,
            updated_at: now,
        })
    }
}
