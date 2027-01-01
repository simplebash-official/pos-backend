//! Small helpers shared across modules: pagination, id parsing, regex escaping, the shop's calendar day and the
//! checks shared by typed fields.

mod core_utils;
mod field_checks;

pub use core_utils::SHOP_TZ_OFFSET_SECS;
pub use core_utils::build_bson_regex;
pub use core_utils::build_phone_regex;
pub use core_utils::calculate_pagination;
pub use core_utils::module_status_response;
pub use core_utils::money;
pub use core_utils::parse_object_id;
pub use core_utils::regex_escape;
pub use core_utils::shop_day;
pub use core_utils::shop_local;
pub use core_utils::shop_midnight;
pub use core_utils::shop_today;
pub use core_utils::shop_today_range;
pub use field_checks::clean_text;
pub use field_checks::parse_day;
pub use field_checks::parse_opening_day;
pub use field_checks::validate_email;
pub use field_checks::validate_phone;
