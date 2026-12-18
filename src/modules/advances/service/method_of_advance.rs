//! How each advance was paid, for refunding money by the way it came in.

use std::collections::HashMap;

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
