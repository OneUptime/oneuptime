//! JavaScript's dates: a time value, milliseconds since 1970 UTC (NaN for an
//! invalid date), and its readings, mutations, and writings as ECMAScript and V8 define them.
//!
//! The sandbox's local time is UTC, as it is on the servers `VMRunner` runs
//! on: a date-time read without an offset is UTC, and `toString` writes UTC.

use super::date_text;

const MS_PER_DAY: f64 = 86_400_000.0;
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
pub(super) const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// ECMAScript's TimeClip: the time value `time` makes, or NaN beyond
/// 100,000,000 days either side of 1970.
pub fn time_clip(time: f64) -> f64 {
    if time.is_finite() && time.abs() <= 8.64e15 {
        // `+ 0.0` turns -0 into +0, as ToIntegerOrInfinity does.
        time.trunc() + 0.0
    } else {
        f64::NAN
    }
}

/// The time value `Date.parse(text)` gives.
pub fn parse(text: &str) -> f64 {
    date_text::read(text).map_or(f64::NAN, time_clip)
}

// ============================================================================
// Date Component Getters & Setters (UTC == local in sandbox)
// ============================================================================

// ============================================================================
// String Formatters
// ============================================================================

/// `date.toISOString()`: `2024-01-15T10:20:30.123Z`, with a sign and six
/// digits for years before 0 or after 9999; `None` for an invalid date.
pub fn iso_string(time: f64) -> Option<String> {
    let (year, month, day, ms_of_day) = civil(time)?;
    let year = if (0..=9999).contains(&year) {
        format!("{year:04}")
    } else if year < 0 {
        format!("-{:06}", -year)
    } else {
        format!("+{year:06}")
    };
    Some(format!(
        "{year}-{month:02}-{day:02}T{}Z",
        clock(ms_of_day, true)
    ))
}

/// `String(date)`: `Mon Jan 15 2024 10:20:30 GMT+0000 (Coordinated
/// Universal Time)`, or `Invalid Date`.
pub fn display_string(time: f64) -> String {
    let Some((year, month, day, ms_of_day)) = civil(time) else {
        return "Invalid Date".to_string();
    };
    let weekday = ((time / MS_PER_DAY).floor() as i64 + 4).rem_euclid(7) as usize;
    let year = format_display_year(year);
    format!(
        "{} {} {day:02} {year} {} GMT+0000 (Coordinated Universal Time)",
        WEEKDAYS[weekday],
        MONTHS[month as usize - 1],
        clock(ms_of_day, false)
    )
}

/// `date.toUTCString()` / `date.toGMTString()`: `Mon, 15 Jan 2024 10:20:30 GMT`, or `Invalid Date`.
pub fn utc_string(time: f64) -> String {
    let Some((year, month, day, ms_of_day)) = civil(time) else {
        return "Invalid Date".to_string();
    };
    let weekday = ((time / MS_PER_DAY).floor() as i64 + 4).rem_euclid(7) as usize;
    let year = format_display_year(year);
    format!(
        "{}, {day:02} {} {year} {} GMT",
        WEEKDAYS[weekday],
        MONTHS[month as usize - 1],
        clock(ms_of_day, false)
    )
}

fn format_display_year(year: i64) -> String {
    if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{year:04}")
    }
}

/// `HH:mm:ss`, and `.sss` if `with_ms`, of `ms_of_day`.
fn clock(ms_of_day: i64, with_ms: bool) -> String {
    let (hours, minutes) = (ms_of_day / 3_600_000, ms_of_day / 60_000 % 60);
    let (seconds, ms) = (ms_of_day / 1_000 % 60, ms_of_day % 1_000);
    if with_ms {
        format!("{hours:02}:{minutes:02}:{seconds:02}.{ms:03}")
    } else {
        format!("{hours:02}:{minutes:02}:{seconds:02}")
    }
}

/// The year, month (1 to 12), day and milliseconds into the day of a
/// valid time value.
fn civil(time: f64) -> Option<(i64, i64, i64, i64)> {
    if time.is_nan() {
        return None;
    }
    let days = (time / MS_PER_DAY).floor();
    let ms_of_day = (time - days * MS_PER_DAY) as i64;
    let (year, month, day) = civil_from_days(days as i64);
    Some((year, month, day, ms_of_day))
}

/// Days from 1970-01-01 to `year-month-day` in the proleptic Gregorian
/// calendar (Howard Hinnant's algorithm).
pub(super) fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The year, month and day `days` after 1970-01-01.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = (shifted_month + 2) % 12 + 1;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}
