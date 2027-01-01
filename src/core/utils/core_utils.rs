use crate::core::error::{AppError, AppResult};
use chrono::{DateTime, Duration, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::raw::CString as BsonCString;
use pos_calc_core::phone::phone_search_digits;

/// What may stand between two digits of a stored phone number.
const PHONE_SEPARATORS: &str = "[ ().-]*";

/// The regex for the phone columns of a search. A phone number is found however it is spaced, and
/// a whole one with or without its `0`, `94` or `+94`. Any other text is searched as it is.
#[must_use]
pub fn build_phone_regex(search_term: &str) -> mongodb::bson::Regex {
    let Some(digits) = phone_search_digits(search_term) else {
        return build_bson_regex(search_term);
    };
    let digits: Vec<String> = digits.chars().map(String::from).collect();
    mongodb::bson::Regex {
        pattern: BsonCString::try_from(digits.join(PHONE_SEPARATORS))
            .expect("digits and separators hold no NUL byte"),
        options: BsonCString::try_from("").expect("static ASCII options string"),
    }
}

/// Builds a case-insensitive `mongodb::bson::Regex` from a user search string,
/// safely handling regex character escaping and NUL bytes.
#[must_use]
pub fn build_bson_regex(search_term: &str) -> mongodb::bson::Regex {
    let escaped = regex_escape(search_term);
    mongodb::bson::Regex {
        pattern: BsonCString::try_from(escaped).expect("NUL bytes were stripped in regex_escape"),
        options: BsonCString::try_from("i").expect("static ASCII options string"),
    }
}

/// Computes pagination parameters `(page, limit, skip)` with default bounds.
#[must_use]
pub fn calculate_pagination(
    page: Option<u64>,
    limit: Option<u64>,
    default_limit: u64,
    max_limit: u64,
) -> (u64, u64, u64) {
    let page = page.unwrap_or(1).max(1);
    let limit = limit.unwrap_or(default_limit).clamp(1, max_limit);
    let skip = (page - 1) * limit;
    (page, limit, skip)
}

/// Creates a standard success response for a feature module's status endpoint.
pub fn module_status_response(
    module_name: &str,
) -> axum::Json<crate::core::response::ApiResponse<crate::domain::ModuleStatusResponse>> {
    axum::Json(crate::core::response::ApiResponse::success(
        crate::domain::ModuleStatusResponse {
            module: module_name.to_string(),
            status: "ok".to_string(),
        },
        format!("{module_name} module status retrieved successfully"),
    ))
}

/// Parses a string into a MongoDB `ObjectId`, returning a `NOT_FOUND` error if invalid.
pub fn parse_object_id(id: &str, entity_name: &str) -> AppResult<ObjectId> {
    ObjectId::parse_str(id).map_err(|_| {
        let code = format!("{}_NOT_FOUND", entity_name.to_uppercase().replace(' ', "_"));
        AppError::not_found_with_code(format!("{entity_name} not found"), code)
    })
}

/// Escapes special regex characters in a search term and strips NUL bytes
/// so it can be safely used in a MongoDB regex query.
#[must_use]
pub fn regex_escape(input: &str) -> String {
    let sanitized = input.replace('\0', "");
    let mut escaped = String::with_capacity(sanitized.len());
    for c in sanitized.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// `at` as the shop's wall clock reads it.
#[must_use]
pub fn shop_local(at: DateTime<Utc>) -> DateTime<chrono::FixedOffset> {
    at.with_timezone(
        &chrono::FixedOffset::east_opt(SHOP_TZ_OFFSET_SECS).expect("valid fixed offset"),
    )
}

/// The shop-local calendar day that `at` falls on.
#[must_use]
pub fn shop_day(at: DateTime<Utc>) -> chrono::NaiveDate {
    shop_local(at).date_naive()
}

/// The shop-local calendar day right now.
#[must_use]
pub fn shop_today() -> chrono::NaiveDate {
    shop_day(Utc::now())
}

/// The UTC instant at which the shop-local `day` begins.
#[must_use]
pub fn shop_midnight(day: chrono::NaiveDate) -> DateTime<Utc> {
    day.and_hms_opt(0, 0, 0)
        .expect("00:00:00 is always a valid time")
        .and_utc()
        - Duration::seconds(i64::from(SHOP_TZ_OFFSET_SECS))
}

/// Returns the `[start, end)` bounds, as UTC instants, of the shop-local "today" (midnight to
/// midnight in `SHOP_TZ_OFFSET_SECS`), for the "today's X" stats and list filters.
#[must_use]
pub fn shop_today_range() -> (DateTime<Utc>, DateTime<Utc>) {
    let start = shop_midnight(shop_today());
    (start, start + Duration::days(1))
}

/// The shop's local time zone. Sri Lanka is permanently UTC+05:30 (no DST since 2006), so a fixed
/// offset is exact. Everything is stored in UTC; this only decides where a day starts and ends.
pub const SHOP_TZ_OFFSET_SECS: i32 = 5 * 3600 + 30 * 60;

/// `12345` -> `"Rs. 123.45"`, `-500000` -> `"-Rs. 5,000.00"`.
#[must_use]
pub fn money(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let rupees = abs / 100;
    let paisa = abs % 100;
    // Group the integer part with thousands separators.
    let digits = rupees.to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!("{}Rs. {}.{:02}", if neg { "-" } else { "" }, grouped, paisa)
}
