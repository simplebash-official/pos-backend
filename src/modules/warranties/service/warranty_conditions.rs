//! Managing shop warranty condition checklist templates.

use crate::clients::db::Db;
use crate::core::constants::codes;
use crate::core::error::{AppError, AppResult};
use crate::domain::warranties::{
    DEFAULT_CONDITIONS, WarrantyCondition, WarrantyConditionsResponse, condition_template_key,
};
use crate::modules::warranties::model::WarrantyConditionDocument;
use crate::modules::warranties::repository;
use mongodb::bson::DateTime as BsonDateTime;

/// The most characters a condition's name can have.
const NAME_MAX: usize = 100;

/// The shop's conditions: the built-in ones it has not removed, then its own by name.
pub(crate) async fn list_conditions(db: &Db) -> AppResult<WarrantyConditionsResponse> {
    let mut stored = repository::list_conditions(db).await?;
    let mut conditions = Vec::new();
    for name in DEFAULT_CONDITIONS {
        let key = condition_template_key(name);
        match stored.iter().position(|document| document.key == key) {
            Some(position) => conditions.push(stored.remove(position).into_condition()),
            None => conditions.push(new_condition(name, true).into_condition()),
        }
    }
    conditions.extend(
        stored
            .into_iter()
            .map(WarrantyConditionDocument::into_condition),
    );
    conditions.retain(|condition| condition.active);
    Ok(WarrantyConditionsResponse { conditions })
}

/// A condition that is not stored yet.
fn new_condition(name: &str, active: bool) -> WarrantyConditionDocument {
    let now = BsonDateTime::now();
    WarrantyConditionDocument {
        id: None,
        key: condition_template_key(name),
        name: name.to_string(),
        active,
        version: 1,
        created_at: now,
        updated_at: now,
    }
}

/// Writes a changed condition if nobody changed it since it was read, bumping its version.
async fn save(
    db: &Db,
    mut document: WarrantyConditionDocument,
) -> AppResult<WarrantyConditionDocument> {
    let expected = document.version;
    document.version = expected + 1;
    document.updated_at = BsonDateTime::now();
    if !repository::replace_condition(db, &document, expected).await? {
        return Err(AppError::conflict(
            codes::VERSION_CONFLICT,
            "Someone else changed this condition just now. Please try again.",
        ));
    }
    Ok(document)
}

/// Creates or activates a condition template for the shop.
pub(crate) async fn create_condition(db: &Db, raw_name: &str) -> AppResult<WarrantyCondition> {
    let name = raw_name.trim();
    if name.is_empty() {
        return Err(AppError::validation("Write the condition name."));
    }
    if name.chars().count() > NAME_MAX {
        return Err(AppError::validation(format!(
            "Condition name is too long (at most {NAME_MAX} characters)."
        )));
    }
    let saved = match repository::find_condition_by_key(db, &condition_template_key(name)).await? {
        Some(existing) if existing.active => existing,
        Some(mut existing) => {
            existing.active = true;
            existing.name = name.to_string();
            save(db, existing).await?
        }
        None => repository::insert_condition(db, new_condition(name, true)).await?,
    };
    Ok(saved.into_condition())
}

/// Deactivates a condition template by key so it no longer appears in future intake options.
pub(crate) async fn delete_condition(db: &Db, key: &str) -> AppResult<WarrantyCondition> {
    let removed = match repository::find_condition_by_key(db, key).await? {
        Some(existing) if !existing.active => existing,
        Some(mut existing) => {
            existing.active = false;
            save(db, existing).await?
        }
        None => {
            // A built-in condition is stored only once the shop changes it.
            let built_in = DEFAULT_CONDITIONS
                .iter()
                .find(|name| condition_template_key(name) == key)
                .ok_or_else(|| AppError::not_found("Condition not found."))?;
            repository::insert_condition(db, new_condition(built_in, false)).await?
        }
    };
    Ok(removed.into_condition())
}
