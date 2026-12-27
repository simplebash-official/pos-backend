use crate::core::error::{AppError, AppResult};
use crate::domain::reports::Granularity;
use chrono::{DateTime, Datelike, Duration, FixedOffset, NaiveDate, Utc};

/// The `[start, end)` window of a preset or custom period, as UTC instants. Presets and
/// `YYYY-MM-DD` bounds are days in the shop's own time; an RFC3339 `from`/`to` is already
/// absolute and passes through unchanged. No period at all means today.
pub(crate) fn parse_date_range_tz(
    preset: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
) -> AppResult<(DateTime<Utc>, DateTime<Utc>)> {
    let tz = report_tz();
    let now_local = Utc::now().with_timezone(&tz);
    let today = now_local.date_naive();

    // Local midnight of `date`, as an absolute UTC instant.
    let local_midnight = |date: NaiveDate| -> DateTime<Utc> {
        date.and_hms_opt(0, 0, 0)
            .expect("00:00:00 is valid")
            .and_local_timezone(tz)
            .single()
            .expect("fixed offset has no ambiguous local times")
            .with_timezone(&Utc)
    };

    let first_of_month = |year: i32, month: u32| -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, 1).expect("valid 1st of month")
    };

    match preset.map(|p| p.to_lowercase()).as_deref() {
        Some("today") => Ok((
            local_midnight(today),
            local_midnight(today + Duration::days(1)),
        )),
        Some("yesterday") => Ok((
            local_midnight(today - Duration::days(1)),
            local_midnight(today),
        )),
        Some("this_week") => {
            let days_since_monday = today.weekday().num_days_from_monday() as i64;
            let start_date = today - Duration::days(days_since_monday);
            Ok((
                local_midnight(start_date),
                local_midnight(start_date + Duration::days(7)),
            ))
        }
        Some("this_month") => {
            let (y, m) = (today.year(), today.month());
            let next = if m == 12 {
                first_of_month(y + 1, 1)
            } else {
                first_of_month(y, m + 1)
            };
            Ok((local_midnight(first_of_month(y, m)), local_midnight(next)))
        }
        Some("last_month") => {
            let (y, m) = (today.year(), today.month());
            let (ly, lm) = if m == 1 { (y - 1, 12) } else { (y, m - 1) };
            Ok((
                local_midnight(first_of_month(ly, lm)),
                local_midnight(first_of_month(y, m)),
            ))
        }
        Some("this_year") => {
            let y = today.year();
            Ok((
                local_midnight(first_of_month(y, 1)),
                local_midnight(first_of_month(y + 1, 1)),
            ))
        }
        Some("all_time") => {
            let y = today.year();
            let start = first_of_month(y - 1, 1);
            Ok((
                local_midnight(start),
                local_midnight(today + Duration::days(1)),
            ))
        }
        Some("custom") | None => {
            let end = match to.filter(|s| !s.trim().is_empty()) {
                Some(t) => parse_local_or_rfc3339(t.trim(), true, &local_midnight)?,
                None => local_midnight(today + Duration::days(1)),
            };
            let start = match from.filter(|s| !s.trim().is_empty()) {
                Some(f) => parse_local_or_rfc3339(f.trim(), false, &local_midnight)?,
                None => {
                    let default_start = local_midnight(today);
                    if end < default_start {
                        end - Duration::days(30)
                    } else {
                        default_start
                    }
                }
            };
            if start > end {
                return Err(AppError::validation("Start date cannot be after end date"));
            }
            Ok((start, end))
        }
        Some(unknown) => Err(AppError::validation(format!(
            "Unknown date preset '{unknown}'. Supported presets: today, yesterday, this_week, this_month, last_month, this_year, all_time, custom"
        ))),
    }
}

fn parse_local_or_rfc3339(
    s: &str,
    is_end_bound: bool,
    local_midnight: &dyn Fn(NaiveDate) -> DateTime<Utc>,
) -> AppResult<DateTime<Utc>> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(d) = NaiveDate::parse_from_str(s, "%Y-%m-%d") {
        let date = if is_end_bound {
            d + Duration::days(1)
        } else {
            d
        };
        return Ok(local_midnight(date));
    }
    Err(AppError::validation(format!(
        "Invalid date format '{s}'. Expected YYYY-MM-DD or RFC3339 timestamp."
    )))
}

pub(crate) fn report_tz() -> FixedOffset {
    FixedOffset::east_opt(REPORT_TZ_OFFSET_SECS).expect("valid fixed offset")
}

/// The same offset as a string MongoDB's date operators accept in their
/// `timezone` field.
pub(crate) const REPORT_TZ_MONGO: &str = "+05:30";

/// Shop-local timezone for reporting. Sri Lanka is permanently UTC+05:30 — no
/// DST since 2006 — so a fixed offset is exact and needs no `chrono-tz`
/// dependency. The new analytics pipelines bucket and label by this local
/// time (via `parse_date_range_tz` for the `$match` bounds and the
/// `REPORT_TZ_MONGO` string passed to `$dateTrunc` / `$hour` / `$isoDayOfWeek`)
/// so "Tuesday", "August", and "9am" mean what the shop owner expects; a
/// bare-UTC bucket pushes the local 00:00–05:29 slice into the previous day.
pub(crate) const REPORT_TZ_OFFSET_SECS: i32 = crate::core::utils::SHOP_TZ_OFFSET_SECS;

/// Aligns an instant down to the start of its bucket, in shop-local time.
pub(crate) fn align_bucket(instant: DateTime<Utc>, gran: Granularity) -> DateTime<Utc> {
    let tz = report_tz();
    let local = instant.with_timezone(&tz);
    let date = local.date_naive();
    let aligned_date = match gran {
        Granularity::Day => date,
        Granularity::Week => date - Duration::days(date.weekday().num_days_from_monday() as i64),
        Granularity::Month => NaiveDate::from_ymd_opt(date.year(), date.month(), 1)
            .expect("the first of a month is a valid date"),
        Granularity::Year => NaiveDate::from_ymd_opt(date.year(), 1, 1)
            .expect("the first of a month is a valid date"),
    };
    aligned_date
        .and_hms_opt(0, 0, 0)
        .expect("midnight is a valid time")
        .and_local_timezone(tz)
        .single()
        .expect("a fixed offset has no ambiguous local time")
        .with_timezone(&Utc)
}
