//! The till: the shift and the drawer that money taken or paid back at the counter lands on.

use crate::clients::db::Db;
use crate::clients::uow::Tx;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::modules::sessions::model::SessionLedger;
use crate::modules::sessions::repository::{drawer, sessions};

/// An open shift and the drawer its cash goes into.
#[derive(Debug, Clone)]
pub(crate) struct Till {
    pub session_key: String,
    drawer_key: String,
}

impl Till {
    /// Books one or more ledger rows on the shift and its drawer, in the transaction that writes
    /// the rows.
    pub(crate) async fn book(&self, tx: &mut Tx, ledger: &SessionLedger) -> AppResult<()> {
        book(tx, Some(&self.session_key), &self.drawer_key, ledger).await
    }
}

/// Finds the shift this person's money goes on: the one named, otherwise their open one. Without
/// a shift the money is on nobody's count, so `needs_shift` (always so for cash) refuses it.
pub(crate) async fn open_till(
    db: &Db,
    session_key: Option<&str>,
    user_id: &str,
    needs_shift: bool,
) -> AppResult<Option<Till>> {
    let Some(session) = super::resolve_writable_session(db, session_key, user_id).await? else {
        if needs_shift {
            return Err(AppError::conflict(
                codes::NO_ACTIVE_SESSION,
                "Open a register shift before taking this money or paying it back",
            ));
        }
        return Ok(None);
    };
    let drawer_key = super::active_drawer_key(db, Some(&session), user_id).await?;
    Ok(Some(Till {
        session_key: session.key,
        drawer_key,
    }))
}

/// Adds a ledger to the shift, when there is one, and moves the drawer by the cash in it.
pub(crate) async fn book(
    tx: &mut Tx,
    session_key: Option<&str>,
    drawer_key: &str,
    ledger: &SessionLedger,
) -> AppResult<()> {
    if *ledger == SessionLedger::default() {
        return Ok(());
    }
    if let Some(session_key) = session_key {
        sessions::add_to_session(&mut *tx, session_key, ledger)
            .await?
            .ok_or_else(|| {
                AppError::conflict(
                    codes::VERSION_CONFLICT,
                    "The shift was closed or is being counted; please try again",
                )
            })?;
    }
    let cash_cents = ledger.expected_cash(0);
    if cash_cents != 0 {
        drawer::update_drawer_balance(&mut *tx, drawer_key, cash_cents).await?;
    }
    Ok(())
}
