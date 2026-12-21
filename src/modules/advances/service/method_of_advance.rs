//! How each advance was paid and when, for refunding money by the way it came in and for
//! printing the advances a bill was paid with.

use std::collections::HashMap;

use chrono::{DateTime, Utc};

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::modules::advances::repository;

/// The payment method (`cash`, `card` or `online`) of each given advance; an advance that does
/// not exist is a 404.
pub(crate) async fn methods_of_advances(
    db: &Db,
    advance_keys: &[String],
) -> AppResult<HashMap<String, &'static str>> {
    let mut methods = HashMap::new();
    for key in advance_keys {
        let advance = repository::find_advance_by_key(db, key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code(
                    format!("Advance {key} was not found"),
                    codes::ADVANCE_NOT_FOUND,
                )
            })?;
        methods.insert(key.clone(), advance.payment_method.as_str());
    }
    Ok(methods)
}

/// When and how one advance was received, as a bill prints it.
#[derive(Debug, Clone)]
pub(crate) struct AdvanceReceipt {
    /// `ADV-000001`.
    pub advance_number: String,
    /// How the customer paid it.
    pub method: &'static str,
    /// The slip or transfer reference, when one was taken.
    pub reference: Option<String>,
    /// The moment the customer handed the money over.
    pub received_at: DateTime<Utc>,
}

/// The receipt facts of each given advance; an advance that does not exist is a 404.
pub(crate) async fn receipts_of_advances(
    db: &Db,
    advance_keys: &[String],
) -> AppResult<HashMap<String, AdvanceReceipt>> {
    let mut receipts = HashMap::new();
    for key in advance_keys {
        let advance = repository::find_advance_by_key(db, key)
            .await?
            .ok_or_else(|| {
                AppError::not_found_with_code(
                    format!("Advance {key} was not found"),
                    codes::ADVANCE_NOT_FOUND,
                )
            })?;
        receipts.insert(
            key.clone(),
            AdvanceReceipt {
                advance_number: advance.advance_number,
                method: advance.payment_method.as_str(),
                reference: advance.reference,
                received_at: advance.received_at.to_chrono(),
            },
        );
    }
    Ok(receipts)
}
