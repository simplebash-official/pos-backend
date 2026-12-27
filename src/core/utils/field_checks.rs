use crate::core::error::{AppError, AppResult};
use crate::core::utils::shop_today;
use chrono::NaiveDate;

/// Trims an optional text field; blank means absent, too long is refused.
pub fn clean_text(label: &str, value: Option<&str>, max: usize) -> AppResult<Option<String>> {
    let Some(text) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > max {
        return Err(AppError::validation(format!(
            "{label} can have up to {max} letters."
        )));
    }
    Ok(Some(text.to_string()))
}

/// The day a `YYYY-MM-DD` field names; `label` says which field in the refusal.
pub fn parse_day(label: &str, value: &str) -> AppResult<NaiveDate> {
    NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
        .map_err(|_| AppError::validation(format!("Please pick a valid {label}.")))
}

/// The day an opening balance starts from, which cannot be after the shop's today.
pub fn parse_opening_day(value: &str) -> AppResult<NaiveDate> {
    let day = parse_day("date", value)?;
    if day > shop_today() {
        return Err(AppError::validation("The date cannot be in the future."));
    }
    Ok(day)
}

/// A light check of the shape (one `@`, a local part, a dotted domain), not RFC 5322.
pub fn validate_email(email: &str) -> AppResult<()> {
    let is_valid = email.matches('@').count() == 1
        && !email.contains(' ')
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        });
    if !is_valid {
        return Err(AppError::validation("Email is not a valid email address"));
    }
    Ok(())
}

/// Refuses a phone number that is blank or holds anything but digits, spaces, dashes and plus
/// signs.
pub fn validate_phone(label: &str, phone: &str) -> AppResult<()> {
    if phone.trim().is_empty() {
        return Err(AppError::validation(format!("{label} cannot be empty")));
    }
    if !phone
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, ' ' | '-' | '+'))
    {
        return Err(AppError::validation(format!(
            "{label} may only contain digits, spaces, dashes, and a plus sign"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_trimmed_and_limited() {
        let clean = |text| clean_text("Note", Some(text), 10);
        assert_eq!(clean("  hi ").expect("it fits").as_deref(), Some("hi"));
        assert_eq!(clean("   ").expect("blank is absent"), None);
        assert!(clean("abcdefghijk").is_err());
    }

    #[test]
    fn days_must_be_real_dates() {
        assert!(parse_day("date", "2026-10-23").is_ok());
        assert!(parse_day("date", "2026-02-30").is_err());
        assert!(parse_day("date", "23/10/2026").is_err());
        assert!(parse_opening_day("2999-01-01").is_err());
    }

    #[test]
    fn phones_hold_only_number_characters() {
        assert!(validate_phone("Phone", "+94 77-123 4567").is_ok());
        assert!(validate_phone("Phone", "  ").is_err());
        assert!(validate_phone("Phone", "ask Nimal").is_err());
    }
}
