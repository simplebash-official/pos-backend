//! What one register shift took in and paid back as advances, for its Z-report.

use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::advances::{AdvanceMethod, AdvanceMethodTotals};
use crate::modules::advances::repository;

/// The shift's advance money by payment method, in the fixed order cash, card, online. A method
/// with nothing taken or paid back is left out. Forfeits move no money and are not counted.
pub(crate) async fn session_totals(
    db: &Db,
    session_key: &str,
) -> AppResult<Vec<AdvanceMethodTotals>> {
    let advances = repository::list_advances_for_session(db, session_key).await?;
    let settlements = repository::list_settlements_for_session(db, session_key).await?;
    let mut totals = Vec::new();
    for method in [
        AdvanceMethod::Cash,
        AdvanceMethod::Card,
        AdvanceMethod::Online,
    ] {
        let taken: Vec<_> = advances
            .iter()
            .filter(|a| a.payment_method == method)
            .collect();
        let refunded_cents: i64 = settlements
            .iter()
            .filter(|s| s.kind.pays_money_out() && s.payment_method == Some(method))
            .map(|s| s.amount_cents)
            .sum();
        if taken.is_empty() && refunded_cents == 0 {
            continue;
        }
        totals.push(AdvanceMethodTotals {
            method,
            count: taken.len() as u64,
            received_cents: taken.iter().map(|a| a.amount_cents).sum(),
            refunded_cents,
        });
    }
    Ok(totals)
}
