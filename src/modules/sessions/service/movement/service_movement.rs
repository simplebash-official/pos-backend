use super::prepare_movement::prepare_movement;
use crate::clients::db::Db;
use crate::clients::uow::{Tx, retry_conflicts};
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::core::logging::domain::tracked;
use crate::core::utils::shop_day;
use crate::core::utils::{calculate_pagination, clean_text};
use crate::domain::purchase_receipts::PaymentKind;
use crate::domain::sessions::{
    CashDirection, CashMovement, CashMovementListQuery, CashMovementListResponse, CashMovementType,
    CreateCashMovementRequest, ReverseCashMovementRequest, SessionStatus,
};
use crate::domain::users::ApprovalCaller;
use crate::modules::purchases::service::settlement;
use crate::modules::sessions::model::{CashMovementDocument, SessionLedger};
use crate::modules::sessions::repository::{drawer, movements, sessions};
use crate::modules::sessions::service::till;
use crate::modules::{cash_categories, cash_settings, sequences};
use mongodb::bson::DateTime as BsonDateTime;
use std::collections::HashMap;

/// Cash taken to the bank or brought back from it, from `since` (`YYYY-MM-DD`) on, as
/// `(deposited, withdrawn)`. A deposit is a cash drop under any of `deposit_categories`, a withdrawal an
/// add-cash under any of `withdrawal_categories`; reversed movements and their reversals cancel out.
pub(crate) async fn bank_cash_moves(
    db: &Db,
    since: &str,
    deposit_categories: &[String],
    withdrawal_categories: &[String],
) -> AppResult<(i64, i64)> {
    let movements = movements::list_movements_of_types(
        db,
        &[CashMovementType::CashDrop, CashMovementType::AddCash],
        Some(since),
        None,
    )
    .await?;
    let keys: Vec<String> = movements.iter().map(|m| m.key.clone()).collect();
    let reversed = reversed_keys(db, &keys).await?;
    let (mut deposited, mut withdrawn) = (0, 0);
    for m in movements
        .iter()
        .filter(|m| m.reverses_key.is_none() && !reversed.contains(&m.key))
    {
        match m.movement_type {
            CashMovementType::CashDrop if deposit_categories.contains(&m.category_key) => {
                deposited += m.amount_cents
            }
            CashMovementType::AddCash if withdrawal_categories.contains(&m.category_key) => {
                withdrawn += m.amount_cents;
            }
            _ => {}
        }
    }
    Ok((deposited, withdrawn))
}

/// Where a drawer payment lands: the shift it belongs to, when one is open, and the cash its
/// drawer should hold right now.
#[derive(Debug)]
pub(crate) struct DrawerCash {
    pub session_key: Option<String>,
    pub cents: i64,
}

/// Finds the shift named, otherwise the one this person has open; between shifts, the drawer's
/// running balance.
pub(crate) async fn cash_in_drawer(
    db: &Db,
    session_key: Option<&str>,
    user_key: &str,
) -> AppResult<DrawerCash> {
    if let Some(session) =
        super::super::session::resolve_writable_session(db, session_key, user_key).await?
    {
        return Ok(DrawerCash {
            cents: session.calculate_expected_cash(),
            session_key: Some(session.key),
        });
    }
    let drawer_key = super::super::session::active_drawer_key(db, None, user_key).await?;
    let state = drawer::get_drawer_state(db, &drawer_key).await?;
    Ok(DrawerCash {
        session_key: None,
        // A drawer nobody has used yet has no row and no cash.
        cents: state.map_or(0, |state| state.current_balance_cents),
    })
}

/// Live category names for a batch of movement rows.
pub(crate) async fn category_names(
    db: &Db,
    docs: &[CashMovementDocument],
) -> AppResult<HashMap<String, String>> {
    let mut keys: Vec<String> = docs.iter().map(|d| d.category_key.clone()).collect();
    keys.sort_unstable();
    keys.dedup();
    cash_categories::service::display_names(db, &keys).await
}

/// Cash the shop holds in all its drawers right now (the sum of every terminal's running balance).
pub(crate) async fn drawer_cash_total(db: &Db) -> AppResult<i64> {
    Ok(drawer::list_drawer_states(db)
        .await?
        .iter()
        .map(|s| s.current_balance_cents)
        .sum())
}

/// Drawer payments that can be business costs (every outgoing kind but owner drawings), between
/// two days, for the expense ledger to read. The ledger keeps only those whose category counts as a cost.
pub(crate) async fn expense_movements(
    db: &Db,
    from: Option<&str>,
    to: Option<&str>,
) -> AppResult<Vec<CashMovementDocument>> {
    movements::list_movements_of_types(
        db,
        &[
            CashMovementType::PettyExpense,
            CashMovementType::ShopSupplies,
            CashMovementType::RentAndBills,
            CashMovementType::StaffPayment,
            CashMovementType::SupplierPayment,
        ],
        from,
        to,
    )
    .await
}

/// Returns the movement.
pub async fn get_movement(db: &Db, key: &str) -> AppResult<CashMovement> {
    let doc = movements::find_cash_movement_by_key(db, key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code("Cash movement not found", codes::CASH_MOVEMENT_NOT_FOUND)
        })?;
    one_movement(db, doc).await
}

/// Cash put into the drawer between two days, for the income ledger to read. The ledger keeps
/// only those whose category counts as income (not a float, capital or a loan).
pub(crate) async fn income_movements(
    db: &Db,
    from: Option<&str>,
    to: Option<&str>,
) -> AppResult<Vec<CashMovementDocument>> {
    movements::list_movements_of_types(db, &[CashMovementType::AddCash], from, to).await
}

/// A page of movements, newest first. Filtering by a category includes everything merged into it.
pub async fn list_movements(
    db: &Db,
    mut query: CashMovementListQuery,
) -> AppResult<CashMovementListResponse> {
    let (page, limit, skip) = calculate_pagination(query.page, query.limit, 50, 200);
    if let Some(key) = query.category_key.take() {
        query.category_keys =
            Some(cash_categories::service::keys_including_merged(db, &key).await?);
    }
    let (docs, total) = movements::list_cash_movements(db, &query, skip, limit).await?;
    let total_pages = total.div_ceil(limit);

    Ok(CashMovementListResponse {
        movements: to_movements(db, docs).await?,
        total,
        page,
        limit,
        total_pages,
    })
}

/// Movements per category key (including none merged), for ranking the category picker.
pub(crate) async fn movement_counts_by_category(db: &Db) -> AppResult<Vec<(String, i64)>> {
    movements::count_movements_by_category(db).await
}

/// Movements per saved payee key, for ranking the payee list.
pub(crate) async fn movement_counts_by_payee(db: &Db) -> AppResult<Vec<(String, i64)>> {
    movements::count_movements_by_payee(db).await
}

/// Every drawer movement recorded between two days (`YYYY-MM-DD`, UTC, inclusive), reversed ones and their
/// reversals left out, for the cash flow report.
pub(crate) async fn movements_between(
    db: &Db,
    from: &str,
    to: &str,
) -> AppResult<Vec<CashMovementDocument>> {
    let all = [
        CashMovementType::PettyExpense,
        CashMovementType::ShopSupplies,
        CashMovementType::RentAndBills,
        CashMovementType::StaffPayment,
        CashMovementType::SupplierPayment,
        CashMovementType::OwnerWithdrawal,
        CashMovementType::AddCash,
        CashMovementType::CashDrop,
    ];
    let movements = movements::list_movements_of_types(db, &all, Some(from), Some(to)).await?;
    let keys: Vec<String> = movements.iter().map(|m| m.key.clone()).collect();
    let reversed = reversed_keys(db, &keys).await?;
    Ok(movements
        .into_iter()
        .filter(|m| m.reverses_key.is_none() && !reversed.contains(&m.key))
        .collect())
}

pub(super) const NOTE_MAX: usize = 200;

/// One stored row as the API shape.
pub(super) async fn one_movement(db: &Db, doc: CashMovementDocument) -> AppResult<CashMovement> {
    Ok(to_movements(db, vec![doc]).await?.remove(0))
}

/// One drawer payout, as the balances need it.
#[derive(Debug)]
pub(crate) struct Payout {
    pub payee_key: Option<String>,
    pub category_key: String,
    /// `YYYY-MM-DD` (UTC) the cash was handed over.
    pub day: String,
    pub number: String,
    pub amount_cents: i64,
}

/// Every drawer movement of one type, reversed ones and their reversals left out.
pub(crate) async fn payouts_of_type(
    db: &Db,
    movement_type: CashMovementType,
) -> AppResult<Vec<Payout>> {
    let movements = movements::list_movements_of_types(db, &[movement_type], None, None).await?;
    let keys: Vec<String> = movements.iter().map(|m| m.key.clone()).collect();
    let reversed = reversed_keys(db, &keys).await?;
    Ok(movements
        .into_iter()
        .filter(|m| m.reverses_key.is_none() && !reversed.contains(&m.key))
        .map(|m| Payout {
            day: shop_day(m.created_at.to_chrono())
                .format("%Y-%m-%d")
                .to_string(),
            payee_key: m.payee_key,
            category_key: m.category_key,
            number: m.movement_number,
            amount_cents: m.amount_cents,
        })
        .collect())
}

/// Records one drawer cash event. Validates the shift, the amount, the category, the fields
/// this type needs and (where required) a manager PIN, then books it on the shift and the drawer.
pub async fn record_movement(
    db: &Db,
    caller: &ApprovalCaller,
    body: CreateCashMovementRequest,
    device_id: Option<String>,
) -> AppResult<CashMovement> {
    tracked("cash_movement.recorded", async move {
        let requested = body.settlements.clone();
        if !requested.is_empty() && body.movement_type != CashMovementType::SupplierPayment {
            return Err(AppError::validation(
                "Receipts can only be paid by a supplier payment.",
            ));
        }
        let document = prepare_movement(db, caller, body, device_id, None, 0).await?;
        // The payee is a resolved supplier by now; its receipts are checked before anything is written.
        let settlements = if requested.is_empty() {
            None
        } else {
            let supplier_key = document
                .payee_key
                .as_deref()
                .ok_or_else(|| AppError::internal("A supplier payment must have a supplier"))?;
            Some(
                settlement::prepare_settlements(
                    db,
                    supplier_key,
                    document.amount_cents,
                    &requested,
                )
                .await?,
            )
        };
        let owner = drawer_owner(
            db,
            document.session_key.as_deref(),
            &document.recorded_by_user_id,
        )
        .await?;
        let inserted = retry_conflicts(|| async {
            let mut tx = db.begin().await?;
            let inserted = write_movement(&mut tx, document.clone(), &owner).await?;
            if let Some(prepared) = &settlements {
                settlement::write_settlements(
                    &mut tx,
                    prepared.clone(),
                    PaymentKind::CashMovement,
                    &inserted.key,
                )
                .await?;
            }
            tx.commit().await?;
            Ok(inserted)
        })
        .await?;
        one_movement(db, inserted).await
    })
    .await
}

/// Types that move accountable money and need the managed-payout permission on top of the basic one.
#[must_use]
pub fn requires_managed_permission(movement_type: CashMovementType) -> bool {
    matches!(
        movement_type,
        CashMovementType::RentAndBills
            | CashMovementType::StaffPayment
            | CashMovementType::SupplierPayment
    )
}

/// Cancels a movement by recording its opposite; the original row is never edited or deleted. The person
/// who recorded it can undo it inside the shop's undo window (`cash_settings`); after that only someone allowed to reverse
/// (`can_reverse`) can, and must say why. Reversing twice is refused: the reversal's key is derived from
/// the original's, so two devices undoing the same movement offline are the same row.
pub async fn reverse_movement(
    db: &Db,
    key: &str,
    user_id: String,
    user_name: String,
    can_reverse: bool,
    body: ReverseCashMovementRequest,
    device_id: Option<String>,
) -> AppResult<CashMovement> {
    tracked("cash_movement.reversed", async move {
        let original = movements::find_cash_movement_by_key(db, key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code(
                    "Cash movement not found",
                    codes::CASH_MOVEMENT_NOT_FOUND,
                )
            })?;
        if original.reverses_key.is_some() || original.movement_type == CashMovementType::NoSale {
            return Err(AppError::validation_with_code(
                "This entry cannot be reversed.",
                codes::MOVEMENT_NOT_REVERSIBLE,
            ));
        }

        // Money the owner put in to pay a supplier receipt is undone together with the payment it
        // was put in for, so the drawer is never left half-undone. The receipt's other payments stay.
        let mut members = vec![original.clone()];
        if let Some(receipt_key) = &original.receipt_key {
            let recorded = movements::list_movements_by_receipt_key(db, receipt_key).await?;
            members.extend(own_pocket_partner(&original, recorded));
        }

        let mut reversals = Vec::with_capacity(members.len());
        let mut original_reversal_key = None;
        for member in &members {
            let is_original = member.key == original.key;
            if !is_original
                && movements::find_cash_movement_by_key(db, &format!("{}_rev", member.key))
                    .await?
                    .is_some()
            {
                continue; // that part was already undone on its own
            }
            let reversal = prepare_reversal(
                db,
                member,
                user_id.clone(),
                user_name.clone(),
                can_reverse,
                body.reason.as_deref(),
                device_id.clone(),
            )
            .await?;
            if is_original {
                original_reversal_key = Some(reversal.key.clone());
            }
            // Undo the original's drawer, not the drawer of whoever is undoing it.
            let owner = drawer_owner(
                db,
                reversal.session_key.as_deref(),
                &member.recorded_by_user_id,
            )
            .await?;
            reversals.push((reversal, owner));
        }

        let requested = retry_conflicts(|| async {
            let mut tx = db.begin().await?;
            let mut requested = None;
            for (reversal, owner) in &reversals {
                let is_requested = original_reversal_key.as_deref() == Some(reversal.key.as_str());
                let inserted = write_movement(&mut tx, reversal.clone(), owner).await?;
                if is_requested {
                    requested = Some(inserted);
                }
            }
            tx.commit().await?;
            Ok(requested)
        })
        .await?;
        let requested = requested
            .ok_or_else(|| AppError::internal("The reversal that was asked for was not written"))?;
        one_movement(db, requested).await
    })
    .await
}

/// The other half of an owner's-money payment on a supplier receipt: the cash put in for a payment,
/// or the payment made with that cash. The two are recorded one straight after the other, so among
/// the receipt's movements in number order the payment follows its `add_cash`. `None` for a payment
/// made with the drawer's own money.
fn own_pocket_partner(
    original: &CashMovementDocument,
    mut recorded: Vec<CashMovementDocument>,
) -> Option<CashMovementDocument> {
    let is_capital = |m: &CashMovementDocument| m.movement_type == CashMovementType::AddCash;
    recorded.retain(|m| m.reverses_key.is_none());
    // Zero-padded numbers with one prefix: the longer one is later, then the text decides.
    recorded.sort_by_cached_key(|m| (m.movement_number.len(), m.movement_number.clone()));
    let position = recorded.iter().position(|m| m.key == original.key)?;
    let partner = if is_capital(original) {
        recorded.get(position + 1).filter(|m| !is_capital(m))
    } else {
        recorded[..position].last().filter(|m| is_capital(m))
    };
    partner
        .filter(|m| m.amount_cents == original.amount_cents)
        .cloned()
}

/// Checks that one movement can be reversed by this person now and builds its opposite.
async fn prepare_reversal(
    db: &Db,
    original: &CashMovementDocument,
    user_id: String,
    user_name: String,
    can_reverse: bool,
    reason: Option<&str>,
    device_id: Option<String>,
) -> AppResult<CashMovementDocument> {
    let reversal_key = format!("{}_rev", original.key);
    if movements::find_cash_movement_by_key(db, &reversal_key)
        .await?
        .is_some()
    {
        return Err(AppError::conflict(
            codes::MOVEMENT_ALREADY_REVERSED,
            "This movement was already reversed.",
        ));
    }
    // Between shifts the money is in the recorder's drawer; once they have a shift open, that shift
    // counts it, so it takes the reversal too.
    let session = match &original.session_key {
        Some(session_key) => Some(
            sessions::find_session_by_key(db, session_key)
                .await?
                .ok_or_else(|| {
                    AppError::not_found_with_code(
                        "Register session not found",
                        codes::SESSION_NOT_FOUND,
                    )
                })?,
        ),
        None => {
            super::super::session::resolve_active_session(db, &original.recorded_by_user_id).await?
        }
    };
    match session.as_ref().map(|session| session.status) {
        None | Some(SessionStatus::Open | SessionStatus::Reopened) => {}
        Some(SessionStatus::Closing) => {
            return Err(AppError::conflict(
                codes::SESSION_CLOSING,
                "Cash count is in progress for this register session",
            ));
        }
        Some(SessionStatus::Closed) => {
            return Err(AppError::validation_with_code(
                "That shift is closed. Reopen it first to reverse this movement.",
                codes::NO_ACTIVE_SESSION,
            ));
        }
    }

    let age = chrono::Utc::now() - original.created_at.to_chrono();
    let own_undo = original.recorded_by_user_id == user_id
        && age.num_seconds() <= cash_settings::service::undo_window_seconds(db).await?;
    let reason = clean_text("The reason", reason, NOTE_MAX)?;
    if !own_undo {
        if !can_reverse {
            return Err(AppError::forbidden_with_code(
                "Only a manager can reverse this now.",
                codes::PERMISSION_DENIED,
            ));
        }
        if reason.is_none() {
            return Err(AppError::validation(
                "Please say why this is being reversed.",
            ));
        }
    }

    let movement_number = sequences::service::next_number(db, "cash_movement", device_id).await?;
    let now = BsonDateTime::now();
    Ok(CashMovementDocument {
        id: None,
        key: reversal_key,
        movement_number,
        movement_type: original.movement_type,
        // The opposite way round, so totals by direction cancel out.
        direction: match original.direction {
            CashDirection::Out => CashDirection::In,
            CashDirection::In => CashDirection::Out,
            CashDirection::Neutral => CashDirection::Neutral,
        },
        amount_cents: original.amount_cents,
        session_key: session.map(|session| session.key),
        terminal_id: original.terminal_id.clone(),
        category_key: original.category_key.clone(),
        custom_label: original.custom_label.clone(),
        payee_key: original.payee_key.clone(),
        payee_name: original.payee_name.clone(),
        period_start: None,
        period_end: None,
        reference_no: None,
        note: Some(format!("Reversal of {}", original.movement_number)),
        recorded_by_user_id: user_id,
        recorded_by_name_snapshot: user_name,
        approved_by_user_id: None,
        approved_by_name_snapshot: None,
        approval_reason: reason,
        reverses_key: Some(original.key.clone()),
        recorded_late: false,
        original_variance_session_key: None,
        receipt_key: None,
        version: 1,
        created_at: now,
        updated_at: now,
    })
}

/// Which of these movement keys have been reversed.
pub(crate) async fn reversed_keys(
    db: &Db,
    keys: &[String],
) -> AppResult<std::collections::HashSet<String>> {
    Ok(movements::find_reversals_of(db, keys)
        .await?
        .into_iter()
        .map(|(original, _)| original)
        .collect())
}

/// Converts stored rows to the API shape: the live category name, and the reversal of each if one exists.
pub(crate) async fn to_movements(
    db: &Db,
    docs: Vec<CashMovementDocument>,
) -> AppResult<Vec<CashMovement>> {
    // Nothing to convert, nothing to look up (a shop with no movements yet need not have its rules row).
    if docs.is_empty() {
        return Ok(Vec::new());
    }
    let names = category_names(db, &docs).await?;
    let undo_window_seconds = cash_settings::service::undo_window_seconds(db).await?;
    let keys: Vec<String> = docs.iter().map(|d| d.key.clone()).collect();
    let reversals: HashMap<String, String> = movements::find_reversals_of(db, &keys)
        .await?
        .into_iter()
        .collect();
    Ok(docs
        .into_iter()
        .map(|doc| {
            let name = names
                .get(&doc.category_key)
                .cloned()
                .expect("category_names resolves the category of every row it is given");
            let reversed_by = reversals.get(&doc.key).cloned();
            doc.into_cash_movement(name, reversed_by, undo_window_seconds)
        })
        .collect())
}

/// Whose drawer a movement moves: `"shop"` in `SharedShop` mode; otherwise the shift owner's
/// when tied to a shift, or the person who recorded it between shifts.
pub(crate) async fn drawer_owner(
    db: &Db,
    session_key: Option<&str>,
    recorded_by_user_id: &str,
) -> AppResult<String> {
    let session = match session_key {
        Some(key) => Some(
            sessions::find_session_by_key(db, key)
                .await?
                .ok_or_else(|| {
                    AppError::not_found_with_code(
                        "Register session not found",
                        codes::SESSION_NOT_FOUND,
                    )
                })?,
        ),
        None => None,
    };
    super::super::session::active_drawer_key(db, session.as_ref(), recorded_by_user_id).await
}

/// Books a validated movement, or the reversal of one, on the shift and the drawer, in the caller's transaction, so the
/// row, the shift's totals and the drawer's cash move together or not at all.
pub(crate) async fn write_movement(
    tx: &mut Tx,
    document: CashMovementDocument,
    drawer_owner: &str,
) -> AppResult<CashMovementDocument> {
    let mut ledger = SessionLedger::default();
    ledger.record_movement(
        document.movement_type,
        document.amount_cents,
        document.reverses_key.is_some(),
        document.recorded_late,
    );
    let inserted = movements::insert_cash_movement(&mut *tx, document).await?;
    till::book(tx, inserted.session_key.as_deref(), drawer_owner, &ledger).await?;
    Ok(inserted)
}
