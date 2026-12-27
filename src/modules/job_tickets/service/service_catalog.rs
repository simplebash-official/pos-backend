use crate::core::error::{AppError, AppResult};
use crate::domain::cash_categories::normalize_name;

const NAME_MAX: usize = 80;

/// The refusal of a save made on an older copy of a ready-made service.
pub(crate) const SERVICE_CHANGED: &str =
    "This service was changed by someone else. Check the latest details and try again.";

/// A shop's ready-made service, as the name rule needs it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ServiceEntry<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub active: bool,
}

/// A service's name as typed: trimmed, present and not too long.
pub(crate) fn clean_service_name(typed: &str) -> AppResult<String> {
    let name = typed.trim();
    if name.is_empty() {
        return Err(AppError::validation("Give the service a name."));
    }
    if name.chars().count() > NAME_MAX {
        return Err(AppError::validation(format!(
            "A service name can be at most {NAME_MAX} characters."
        )));
    }
    Ok(name.to_string())
}

/// Refuses, with `code`, a name another service of the shop already has (spaces and case ignored),
/// hidden ones included. `own_key` is the service being renamed, `None` for a new one.
pub(crate) fn ensure_service_name_free(
    services: &[ServiceEntry<'_>],
    name: &str,
    own_key: Option<&str>,
    code: &'static str,
) -> AppResult<()> {
    let wanted = normalize_name(name);
    let holder = services
        .iter()
        .find(|service| Some(service.key) != own_key && normalize_name(service.name) == wanted);
    match holder {
        None => Ok(()),
        Some(ServiceEntry {
            name, active: true, ..
        }) => Err(AppError::conflict(
            code,
            format!("There is already a service called {name}."),
        )),
        Some(ServiceEntry { name, .. }) => Err(AppError::conflict(
            code,
            format!("There is already a hidden service called {name}. Show it again instead."),
        )),
    }
}

/// Refuses, with `code`, a new service whose derived `key` belongs to one that was since renamed:
/// the key is what makes two tills' copies one row. The refusal says which service holds it now.
pub(crate) fn ensure_service_key_free(
    services: &[ServiceEntry<'_>],
    name: &str,
    key: &str,
    code: &'static str,
) -> AppResult<()> {
    let Some(holder) = services.iter().find(|service| service.key == key) else {
        return Ok(());
    };
    Err(AppError::conflict(
        code,
        format!(
            "\"{name}\" was used by the service now called {}{}. Choose a different name, or \
             rename that service back.",
            holder.name,
            if holder.active { "" } else { " (hidden)" }
        ),
    ))
}
