//! Phone numbers as people read them. Shops type a number in many ways and it is stored as typed;
//! screens and printed papers show it through [`format_phone`], which only changes the spacing:
//! no digit, and no `+`, is ever added or removed.

use rlibphonenumber::PHONE_NUMBER_UTIL;
use rlibphonenumber::PhoneNumberFormat;

/// Sri Lanka's country code.
const HOME_COUNTRY_CODE: &str = "94";

/// How many digits, counted from the end, tell one phone from another: a Sri Lankan number without
/// its `0` or `94`.
const IDENTITY_DIGITS: usize = 9;

/// `text` with its phone number spaced for reading (`0766665142` is `076 666 5142`). Several numbers
/// separated by `/` or `,` are each spaced. Anything that is not a phone number of a known shape
/// is returned as typed, so a mistake stays visible.
#[must_use]
pub fn format_phone(text: &str) -> String {
    let mut formatted = String::with_capacity(text.len() + 4);
    for piece in text.split_inclusive(['/', ',']) {
        let number = piece.trim_end_matches(['/', ',']).trim();
        match format_one(number) {
            Some(spaced) => formatted.push_str(&piece.replacen(number, &spaced, 1)),
            None => formatted.push_str(piece),
        }
    }
    formatted
}

/// `text` without the spaces, dashes, dots and brackets people put inside a phone number, ready to
/// paste into a dialler.
#[must_use]
pub fn plain_phone(text: &str) -> String {
    text.chars().filter(|c| !is_separator(*c)).collect()
}

/// The digits a phone search compares: all of a part of a number, or the last nine of a whole one,
/// so `076 666 5142` also finds `+94766665142`. `None` when `text` cannot be a phone number.
#[must_use]
pub fn phone_search_digits(text: &str) -> Option<String> {
    let plain = plain_phone(text);
    let digits = plain.strip_prefix('+').unwrap_or(&plain);
    if !is_digits(digits) {
        return None;
    }
    let start = digits.len().saturating_sub(IDENTITY_DIGITS);
    Some(digits[start..].to_string())
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '.' | '(' | ')')
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn format_one(text: &str) -> Option<String> {
    let plain = plain_phone(text);
    for prefix in ["+", "00"] {
        if let Some(number) = plain.strip_prefix(prefix) {
            if !is_digits(number) {
                return None;
            }
            let spaced = match number.strip_prefix(HOME_COUNTRY_CODE) {
                Some(national) => format!("{HOME_COUNTRY_CODE} {}", format_national(national)?),
                None => format_foreign(number)?,
            };
            return Some(format!("{prefix}{spaced}"));
        }
    }
    if !is_digits(&plain) {
        return None;
    }
    if let Some(spaced) = format_national(&plain) {
        return Some(spaced);
    }
    if let Some(national) = plain.strip_prefix(HOME_COUNTRY_CODE) {
        return Some(format!(
            "{HOME_COUNTRY_CODE} {}",
            format_national(national)?
        ));
    }
    // A landline typed without its area code.
    (plain.len() == 7 && !plain.starts_with('0'))
        .then(|| format!("{} {}", &plain[..3], &plain[3..]))
}

/// A Sri Lankan number without its country code, with or without the leading `0`.
fn format_national(digits: &str) -> Option<String> {
    let area_end = match digits.strip_prefix('0') {
        Some(rest) if rest.len() == 9 && !rest.starts_with('0') => 3,
        None if digits.len() == 9 => 2,
        _ => return None,
    };
    let (area, rest) = digits.split_at(area_end);
    Some(format!("{area} {} {}", &rest[..3], &rest[3..]))
}

/// A number of another country, `digits` starting with its country code, grouped by that country's
/// own rules.
fn format_foreign(digits: &str) -> Option<String> {
    let number = PHONE_NUMBER_UTIL.parse(format!("+{digits}"), None).ok()?;
    if !number.is_valid() {
        return None;
    }
    let grouped = number
        .format_as(PhoneNumberFormat::International)
        .to_string();
    let groups: Vec<&str> = grouped
        .split(|c: char| !c.is_ascii_digit())
        .filter(|group| !group.is_empty())
        .collect();
    // The rules drop a digit that is not dialled from abroad (`+44 (0)20 …`); such a number is left
    // as typed.
    (groups.concat() == digits).then(|| groups.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is typed, and what is shown.
    const SHOWN: &[(&str, &str)] = &[
        ("0766665142", "076 666 5142"),
        ("766665142", "76 666 5142"),
        ("+94766665142", "+94 76 666 5142"),
        ("+940766665142", "+94 076 666 5142"),
        ("94766665142", "94 76 666 5142"),
        ("940766665142", "94 076 666 5142"),
        ("0094766665142", "0094 76 666 5142"),
        ("00940766665142", "0094 076 666 5142"),
        ("076-666-5142", "076 666 5142"),
        ("076.666.5142", "076 666 5142"),
        ("(076) 6665142", "076 666 5142"),
        ("0 76 66 65 142", "076 666 5142"),
        ("77 123 4567", "77 123 4567"),
        ("+94 (0)76 666 5142", "+94 076 666 5142"),
        ("+94-76-666-5142", "+94 76 666 5142"),
        ("0112345678", "011 234 5678"),
        ("112345678", "11 234 5678"),
        ("+94112345678", "+94 11 234 5678"),
        ("0912345678", "091 234 5678"),
        ("912345678", "91 234 5678"),
        ("2345678", "234 5678"),
        ("0763500804 / 0773150804", "076 350 0804 / 077 315 0804"),
        ("0763500804,0773150804", "076 350 0804,077 315 0804"),
        ("0763500804 / shop", "076 350 0804 / shop"),
        ("+14155552671", "+1 415 555 2671"),
        ("0014155552671", "001 415 555 2671"),
        ("+1 (415) 555-2671", "+1 415 555 2671"),
        ("+442079460958", "+44 20 7946 0958"),
        ("+919876543210", "+91 98765 43210"),
        ("+61412345678", "+61 412 345 678"),
        ("+971501234567", "+971 50 123 4567"),
        ("+9607712345", "+960 771 2345"),
        ("+393123456789", "+39 312 345 6789"),
    ];

    /// Not a phone number of a known shape: shown exactly as typed.
    const AS_TYPED: &[&str] = &[
        "",
        "119",
        "1990",
        "1300",
        "---",
        "07666",
        "076666514",
        "07666651421",
        "0066665142",
        "+94",
        "+9476666514",
        "+947666651421",
        "00",
        "+",
        "+15555",
        "+999123456789",
        "14155552671",
        "+44 (0)20 7946 0958",
        "Call 0766665142",
        "0766665142 ext 5",
        "076+6665142",
        "/",
        "\u{0967}\u{0968}\u{0969}",
    ];

    fn digits_and_plus(text: &str) -> String {
        text.chars()
            .filter(|c| c.is_ascii_digit() || *c == '+')
            .collect()
    }

    #[test]
    fn every_typed_shape_is_spaced() {
        for (typed, shown) in SHOWN {
            assert_eq!(format_phone(typed), *shown, "typed {typed:?}");
        }
    }

    #[test]
    fn anything_else_is_shown_as_typed() {
        for typed in AS_TYPED {
            assert_eq!(format_phone(typed), *typed);
        }
    }

    #[test]
    fn no_digit_is_added_or_removed_and_formatting_twice_changes_nothing() {
        let shown = SHOWN.iter().map(|(typed, _)| typed);
        for typed in shown.chain(AS_TYPED) {
            let once = format_phone(typed);
            assert_eq!(digits_and_plus(&once), digits_and_plus(typed));
            assert_eq!(format_phone(&once), once);
        }
    }

    #[test]
    fn a_copied_number_has_no_separators() {
        assert_eq!(plain_phone("076 666 5142"), "0766665142");
        assert_eq!(plain_phone("+94 (0)76-666.5142"), "+940766665142");
    }

    #[test]
    fn a_whole_number_is_searched_by_its_last_nine_digits() {
        for typed in ["076 666 5142", "0766665142", "+94 76 666 5142", "766665142"] {
            assert_eq!(phone_search_digits(typed).as_deref(), Some("766665142"));
        }
    }

    #[test]
    fn a_part_of_a_number_is_searched_whole() {
        assert_eq!(phone_search_digits("076 666").as_deref(), Some("076666"));
        assert_eq!(phone_search_digits("5142").as_deref(), Some("5142"));
    }

    #[test]
    fn other_text_is_no_phone_search() {
        for text in ["", "  ", "Asha", "iPhone 14", "REP-000014", "+", "-", "1/2"] {
            assert_eq!(phone_search_digits(text), None, "typed {text:?}");
        }
    }
}
