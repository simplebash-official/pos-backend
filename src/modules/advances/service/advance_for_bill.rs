//! An advance as a bill sees it: the stored row and what it still holds right now.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::advances::{AdvanceBalance, SettlementKind, balance_of};
use crate::modules::advances::model::AdvanceDocument;
use crate::modules::advances::repository;
use crate::modules::billing;

/// What one advance holds: its amounts, worked out from the bills that used it and its
/// settlements, never stored.
pub(crate) async fn balance_of_advance(
    db: &Db,
    advance: &AdvanceDocument,
) -> AppResult<AdvanceBalance> {
    let keys = [advance.key.clone()];
    let applied = billing::service::payments::applied_by_advance(db, &keys).await?;
    let settlements = repository::list_settlements_for_advances(db, &keys).await?;
    let settled: Vec<(SettlementKind, i64)> = settlements
        .iter()
        .map(|settlement| (settlement.kind, settlement.amount_cents))
        .collect();
    Ok(balance_of(
        advance.amount_cents,
        applied.get(&advance.key).copied().unwrap_or(0),
        &settled,
    ))
}

/// The advance a bill wants to use, with what it holds now; 404 when there is none.
pub(crate) async fn advance_for_bill(
    db: &Db,
    advance_key: &str,
) -> AppResult<(AdvanceDocument, AdvanceBalance)> {
    let advance = repository::find_advance_by_key(db, advance_key)
        .await?
        .ok_or_else(|| {
            AppError::not_found_with_code(
                format!("Advance {advance_key} was not found"),
                codes::ADVANCE_NOT_FOUND,
            )
        })?;
    let balance = balance_of_advance(db, &advance).await?;
    Ok((advance, balance))
}
