//! Turns stored sessions into what the API returns.

use crate::clients::db::Db;
use crate::core::error::AppResult;
use crate::domain::sessions::RegisterSession;
use crate::modules::billing;
use crate::modules::sessions::model::RegisterSessionDocument;

/// The sessions as the API returns them, each with its repayments worked out.
pub async fn present_all(
    db: &Db,
    documents: Vec<RegisterSessionDocument>,
) -> AppResult<Vec<RegisterSession>> {
    let keys: Vec<String> = documents.iter().map(|d| d.key.clone()).collect();
    let repayments = billing::service::session_repayments(db, &keys).await?;
    Ok(documents
        .into_iter()
        .map(|document| {
            // Absent means the session took no repayment: the sum over no rows.
            let cents = repayments.get(&document.key).copied().unwrap_or(0);
            document.into_register_session(cents)
        })
        .collect())
}

/// One session as the API returns it.
pub async fn present(db: &Db, document: RegisterSessionDocument) -> AppResult<RegisterSession> {
    let mut sessions = present_all(db, vec![document]).await?;
    Ok(sessions.pop().expect("one document gives one session"))
}
