//! JavaScript's dates: a time value, milliseconds since 1970 UTC (NaN for an
//! invalid date), and its readings, mutations, and writings as ECMAScript and V8 define them.
//!
//! The sandbox's local time is UTC, as it is on the servers `VMRunner` runs
//! on: a date-time read without an offset is UTC, and `toString` writes UTC.

const MS_PER_DAY: f64 = 86_400_000.0;
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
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

/// The time value of `new Date(year, month, day, hours, minutes, seconds,
/// ms)` or `Date.UTC(...)` given its numbers, each defaulting as JavaScript's
/// do: month to 0, day to 1, the rest to 0. Years 0 to 99 are 1900 to 1999; months,
/// days and times past their range carry over.
pub fn from_components(numbers: &[f64]) -> f64 {
    let get = |index: usize, default: f64| numbers.get(index).copied().unwrap_or(default);
    let parts = [
        get(0, f64::NAN),
        get(1, 0.0),
        get(2, 1.0),
        get(3, 0.0),
        get(4, 0.0),
        get(5, 0.0),
        get(6, 0.0),
    ];
    if parts.iter().any(|part| !part.is_finite()) {
        return f64::NAN;
    }
    let [year, month, day, hours, minutes, seconds, ms] = parts.map(f64::trunc);
    let year = if (0.0..=99.0).contains(&year) {
        1900.0 + year
    } else {
        year
    };
    make_date_time(year, month, day, hours, minutes, seconds, ms)
}

fn make_date_time(
    year: f64,
    month: f64,
    day: f64,
    hours: f64,
    minutes: f64,
    seconds: f64,
    ms: f64,
) -> f64 {
    if ![year, month, day, hours, minutes, seconds, ms]
        .iter()
        .all(|v| v.is_finite())
    {
        return f64::NAN;
    }
    let [year, month, day, hours, minutes, seconds, ms] =
        [year, month, day, hours, minutes, seconds, ms].map(f64::trunc);
    let year = year + (month / 12.0).floor();
    // Beyond some 300,000 years TimeClip refuses the date anyway.
    if year.abs() > 400_000.0 {
        return f64::NAN;
    }
    let days =
        days_from_civil(year as i64, month.rem_euclid(12.0) as i64 + 1, 1) as f64 + day - 1.0;
    let time = hours * 3_600_000.0 + minutes * 60_000.0 + seconds * 1_000.0 + ms;
    time_clip(days * MS_PER_DAY + time)
}

/// The time value `Date.parse(text)` gives for ECMAScript's ISO date-time format,
/// RFC 2822 dates, and V8's lenient date strings (`'2024-01-15 10:20:30 UTC'`,
/// `'2024/01/15'`, `'2024-1-5'`, `'Jan 15, 2024'`, `'Jan 15 10:20:30 2024 GMT'`,
/// `'15 Jan 2024'`, `'Monday, 15-Jan-24 10:00:00 GMT'`, `'01/15/2024'`, etc., `#14459` F6).
pub fn parse(text: &str) -> f64 {
    parse_iso(text)
        .or_else(|| {
            chrono::DateTime::parse_from_rfc2822(text)
                .ok()
                .map(|date| date.timestamp_millis() as f64)
        })
        .or_else(|| parse_v8_lenient(text))
        .map_or(f64::NAN, time_clip)
}

// ============================================================================
// Date Component Getters & Setters (UTC == local in sandbox)
// ============================================================================

/// Decomposed UTC/local components of a valid Date time value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateParts {
    pub year: i64,
    /// 0-based month (`0..=11`), matching JS `getMonth()`.
    pub month: i64,
    /// 1-based day of month (`1..=31`), matching JS `getDate()`.
    pub day: i64,
    /// Day of week (`0 = Sunday ..= 6 = Saturday`), matching JS `getDay()`.
    pub weekday: i64,
    pub hours: i64,
    pub minutes: i64,
    pub seconds: i64,
    pub ms: i64,
}

/// Extracts all calendar & clock fields of `time`, or `None` for `NaN`.
pub fn parts(time: f64) -> Option<DateParts> {
    let (year, month_1, day, ms_of_day) = civil(time)?;
    let weekday = ((time / MS_PER_DAY).floor() as i64 + 4).rem_euclid(7);
    Some(DateParts {
        year,
        month: month_1 - 1,
        day,
        weekday,
        hours: ms_of_day / 3_600_000,
        minutes: (ms_of_day / 60_000) % 60,
        seconds: (ms_of_day / 1_000) % 60,
        ms: ms_of_day % 1_000,
    })
}

pub fn set_full_year(time: f64, year: f64, month: Option<f64>, day: Option<f64>) -> f64 {
    let base = if time.is_nan() { 0.0 } else { time };
    let Some(p) = parts(base) else {
        return f64::NAN;
    };
    make_date_time(
        year,
        month.unwrap_or(p.month as f64),
        day.unwrap_or(p.day as f64),
        p.hours as f64,
        p.minutes as f64,
        p.seconds as f64,
        p.ms as f64,
    )
}

pub fn set_month(time: f64, month: f64, day: Option<f64>) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        month,
        day.unwrap_or(p.day as f64),
        p.hours as f64,
        p.minutes as f64,
        p.seconds as f64,
        p.ms as f64,
    )
}

pub fn set_date(time: f64, day: f64) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        p.month as f64,
        day,
        p.hours as f64,
        p.minutes as f64,
        p.seconds as f64,
        p.ms as f64,
    )
}

pub fn set_hours(
    time: f64,
    hours: f64,
    minutes: Option<f64>,
    seconds: Option<f64>,
    ms: Option<f64>,
) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        p.month as f64,
        p.day as f64,
        hours,
        minutes.unwrap_or(p.minutes as f64),
        seconds.unwrap_or(p.seconds as f64),
        ms.unwrap_or(p.ms as f64),
    )
}

pub fn set_minutes(time: f64, minutes: f64, seconds: Option<f64>, ms: Option<f64>) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        p.month as f64,
        p.day as f64,
        p.hours as f64,
        minutes,
        seconds.unwrap_or(p.seconds as f64),
        ms.unwrap_or(p.ms as f64),
    )
}

pub fn set_seconds(time: f64, seconds: f64, ms: Option<f64>) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        p.month as f64,
        p.day as f64,
        p.hours as f64,
        p.minutes as f64,
        seconds,
        ms.unwrap_or(p.ms as f64),
    )
}

pub fn set_milliseconds(time: f64, ms: f64) -> f64 {
    let Some(p) = parts(time) else {
        return f64::NAN;
    };
    make_date_time(
        p.year as f64,
        p.month as f64,
        p.day as f64,
        p.hours as f64,
        p.minutes as f64,
        p.seconds as f64,
        ms,
    )
}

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

/// `date.toDateString()`: `Mon Jan 15 2024`, or `Invalid Date`.
pub fn date_string(time: f64) -> String {
    let Some((year, month, day, _)) = civil(time) else {
        return "Invalid Date".to_string();
    };
    let weekday = ((time / MS_PER_DAY).floor() as i64 + 4).rem_euclid(7) as usize;
    let year = format_display_year(year);
    format!(
        "{} {} {day:02} {year}",
        WEEKDAYS[weekday],
        MONTHS[month as usize - 1]
    )
}

/// `date.toTimeString()`: `10:20:30 GMT+0000 (Coordinated Universal Time)`, or `Invalid Date`.
pub fn time_string(time: f64) -> String {
    let Some((_, _, _, ms_of_day)) = civil(time) else {
        return "Invalid Date".to_string();
    };
    format!(
        "{} GMT+0000 (Coordinated Universal Time)",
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

/// `date.toLocaleDateString()` in default `en-US` UTC (`M/D/YYYY`).
pub fn locale_date_string(time: f64) -> String {
    let Some(p) = parts(time) else {
        return "Invalid Date".to_string();
    };
    format!("{}/{}/{}", p.month + 1, p.day, p.year)
}

/// `date.toLocaleTimeString()` in default `en-US` UTC (`h:mm:ss AM/PM`).
pub fn locale_time_string(time: f64) -> String {
    let Some(p) = parts(time) else {
        return "Invalid Date".to_string();
    };
    let (h12, ampm) = match p.hours {
        0 => (12, "AM"),
        1..=11 => (p.hours, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    format!("{h12}:{:02}:{:02} {ampm}", p.minutes, p.seconds)
}

/// `date.toLocaleString()` in default `en-US` UTC (`M/D/YYYY, h:mm:ss AM/PM`).
pub fn locale_string(time: f64) -> String {
    if time.is_nan() {
        return "Invalid Date".to_string();
    }
    format!("{}, {}", locale_date_string(time), locale_time_string(time))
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
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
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

/// ECMAScript's strict date-time string format, in milliseconds.
fn parse_iso(text: &str) -> Option<f64> {
    let mut rest = text;
    let year = match rest.strip_prefix(['+', '-']) {
        Some(after) => {
            let negative = rest.starts_with('-');
            rest = after;
            let digits = take_digits(&mut rest, 6)?;
            // -000000 is no year.
            match (negative, digits) {
                (true, 0) => return None,
                (true, digits) => -digits,
                (false, digits) => digits,
            }
        }
        None => take_digits(&mut rest, 4)?,
    };
    let mut field = |separator: u8, low: i64, high: i64| -> Option<Option<i64>> {
        match rest.strip_prefix(char::from(separator)) {
            Some(after) => {
                rest = after;
                let value = take_digits(&mut rest, 2)?;
                (low..=high).contains(&value).then_some(Some(value))
            }
            None => Some(None),
        }
    };
    let month = field(b'-', 1, 12)?;
    let day = match month {
        Some(_) => field(b'-', 1, 31)?,
        None => None,
    };
    let date_only = rest.is_empty();
    let mut ms_of_day = 0;
    if !date_only {
        rest = rest.strip_prefix(['T', 't', ' '])?;
        let hours = take_digits(&mut rest, 2)?;
        rest = rest.strip_prefix(':')?;
        let minutes = take_digits(&mut rest, 2)?;
        let mut seconds = 0;
        let mut ms = 0;
        if let Some(after) = rest.strip_prefix(':') {
            rest = after;
            seconds = take_digits(&mut rest, 2)?;
            if let Some(after) = rest.strip_prefix('.') {
                let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                if digits == 0 {
                    return None;
                }
                // Digits past the milliseconds are dropped.
                let kept = &after[..digits.min(3)];
                ms = kept.parse::<i64>().ok()? * 10_i64.pow(3 - kept.len() as u32);
                rest = &after[digits..];
            }
        }
        let midnight_next = hours == 24 && minutes == 0 && seconds == 0 && ms == 0;
        if (hours > 23 && !midnight_next) || minutes > 59 || seconds > 59 {
            return None;
        }
        ms_of_day = ((hours * 60 + minutes) * 60 + seconds) * 1_000 + ms;
    }
    let offset_minutes = match rest.as_bytes().first() {
        None => 0,
        Some(b'Z' | b'z') if rest.len() == 1 && !date_only => 0,
        Some(sign @ (b'+' | b'-')) if !date_only => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            rest = &rest[1..];
            let hours = take_digits(&mut rest, 2)?;
            rest = rest.strip_prefix(':').unwrap_or(rest);
            let minutes = take_digits(&mut rest, 2)?;
            if !rest.is_empty() || hours > 23 || minutes > 59 {
                return None;
            }
            sign * (hours * 60 + minutes)
        }
        Some(_) => return None,
    };
    let days = days_from_civil(year, month.unwrap_or(1), 1) + day.unwrap_or(1) - 1;
    Some((days * 86_400_000 + ms_of_day - offset_minutes * 60_000) as f64)
}

/// The number the next `count` ASCII digits of `text` make, taking them.
fn take_digits(text: &mut &str, count: usize) -> Option<i64> {
    let digits = text.get(..count)?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    *text = &text[count..];
    digits.parse().ok()
}

// ============================================================================
// V8 Lenient Date Parser (`#14459` Finding 6)
// ============================================================================

fn parse_month_name(word: &str) -> Option<i64> {
    let lower = word.to_ascii_lowercase();
    let prefix = lower.get(..3)?;
    match prefix {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn is_weekday_name(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "sun"
            | "sunday"
            | "mon"
            | "monday"
            | "tue"
            | "tues"
            | "tuesday"
            | "wed"
            | "wednesday"
            | "thu"
            | "thur"
            | "thurs"
            | "thursday"
            | "fri"
            | "friday"
            | "sat"
            | "saturday"
    )
}

fn parse_tz_token(tok: &str) -> Option<i64> {
    let upper = tok.to_ascii_uppercase();
    match upper.as_str() {
        "Z" | "UTC" | "GMT" | "UT" => return Some(0),
        "EST" => return Some(-5 * 60),
        "EDT" => return Some(-4 * 60),
        "CST" => return Some(-6 * 60),
        "CDT" => return Some(-5 * 60),
        "MST" => return Some(-7 * 60),
        "MDT" => return Some(-6 * 60),
        "PST" => return Some(-8 * 60),
        "PDT" => return Some(-7 * 60),
        _ => {}
    }
    let rest = upper
        .strip_prefix("GMT")
        .or_else(|| upper.strip_prefix("UTC"))
        .unwrap_or(&upper);
    parse_signed_offset(rest)
}

fn parse_signed_offset(raw: &str) -> Option<i64> {
    let (sign, rest) = if let Some(r) = raw.strip_prefix('+') {
        (1i64, r)
    } else {
        let r = raw.strip_prefix('-')?;
        (-1i64, r)
    };
    let (h_str, m_str) = if let Some((h, m)) = rest.split_once(':') {
        (h, m)
    } else if rest.len() == 4 && rest.bytes().all(|b| b.is_ascii_digit()) {
        (&rest[..2], &rest[2..])
    } else if rest.len() == 2 && rest.bytes().all(|b| b.is_ascii_digit()) {
        (rest, "00")
    } else {
        return None;
    };
    if h_str.len() != 2 || m_str.len() != 2 {
        return None;
    }
    let h: i64 = h_str.parse().ok()?;
    let m: i64 = m_str.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some(sign * (h * 60 + m))
}

fn parse_clock_token(tok: &str) -> Option<(i64, i64, i64, i64)> {
    if !tok.contains(':') {
        return None;
    }
    let parts: Vec<&str> = tok.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let mut s = 0i64;
    let mut ms = 0i64;
    if parts.len() == 3 {
        if let Some((sec_part, frac)) = parts[2].split_once('.') {
            if frac.is_empty() || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            s = sec_part.parse().ok()?;
            let kept = &frac[..frac.len().min(3)];
            ms = kept.parse::<i64>().ok()? * 10_i64.pow(3 - kept.len() as u32);
        } else {
            s = parts[2].parse().ok()?;
        }
    }
    let midnight_next = h == 24 && m == 0 && s == 0 && ms == 0;
    if !(0..=23).contains(&h) && !midnight_next {
        return None;
    }
    if !(0..=59).contains(&m) || !(0..=59).contains(&s) {
        return None;
    }
    Some((h, m, s, ms))
}

fn expand_two_digit_year(y: i64) -> i64 {
    if (0..50).contains(&y) {
        2000 + y
    } else if (50..100).contains(&y) {
        1900 + y
    } else {
        y
    }
}

fn strip_parenthesized_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Parses V8-accepted non-strict date strings such as:
/// - `'2024-01-15 10:20:30 UTC'` / `'2024-01-15 10:20:30 GMT+0200'`
/// - `'2024/01/15'` / `'2024/1/5'` / `'2024-1-5'` / `'01/15/2024'`
/// - `'Jan 15, 2024'` / `'Jan 15 2024'` / `'January 15, 2024 10:20:30'`
/// - `'Jan 15 10:20:30 2024 GMT'` / `'15 Jan 2024'` / `'Monday, 15-Jan-24 10:00:00 GMT'`
fn parse_v8_lenient(raw: &str) -> Option<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Reject strings that have an ISO `T` with invalid syntax (already rejected by parse_iso).
    if raw != trimmed && raw.contains('T') {
        return None;
    }
    let cleaned = strip_parenthesized_comments(trimmed);
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }

    // 1. Numeric Y-M-D or Y/M/D or M/D/Y prefix, optionally followed by time and timezone.
    if let Some(first_space) = cleaned.find(char::is_whitespace).or(Some(cleaned.len())) {
        let date_tok = &cleaned[..first_space];
        let tail = cleaned[first_space..].trim();
        if let Some((y, m, d)) = parse_numeric_date_token(date_tok) {
            if !tail.is_empty() {
                let (ms_of_day, offset_mins) = parse_tail_time_and_tz(tail)?;
                let days = days_from_civil(y, m, 1) + d - 1;
                return Some((days * 86_400_000 + ms_of_day - offset_mins * 60_000) as f64);
            }
            let days = days_from_civil(y, m, 1) + d - 1;
            return Some((days * 86_400_000) as f64);
        }
    }

    // 2. Named-month date strings (`Jan 15, 2024`, `15 Jan 2024`, `Monday, 15-Jan-24 10:00:00 GMT`,
    //    `Jan 15 10:20:30 2024 GMT`, `Mon Jan 15 2024 10:20:30 GMT+0000`).
    let mut tokens: Vec<&str> = Vec::new();
    for raw_tok in cleaned.split(|c: char| c.is_whitespace() || c == ',') {
        let t = raw_tok.trim();
        if t.is_empty() {
            continue;
        }
        // Split `15-Jan-24` into `15`, `Jan`, `24` (but keep `+02:00`, `-0500`, `GMT-0500` intact).
        if t.contains('-')
            && !t.starts_with('-')
            && !t.starts_with('+')
            && !t.to_ascii_uppercase().starts_with("GMT")
            && !t.to_ascii_uppercase().starts_with("UTC")
        {
            for sub in t.split('-') {
                if !sub.is_empty() {
                    tokens.push(sub);
                }
            }
        } else {
            tokens.push(t);
        }
    }

    let mut month: Option<i64> = None;
    let mut nums: Vec<(i64, usize)> = Vec::new();
    let mut clock_hms: Option<(i64, i64, i64, i64)> = None;
    let mut tz_offset: Option<i64> = None;
    let mut am_pm: Option<&str> = None;

    for tok in tokens {
        if is_weekday_name(tok) {
            continue;
        }
        if month.is_none() {
            if let Some(m) = parse_month_name(tok) {
                month = Some(m);
                continue;
            }
        }
        if clock_hms.is_none() {
            if let Some(c) = parse_clock_token(tok) {
                clock_hms = Some(c);
                continue;
            }
        }
        if tok.eq_ignore_ascii_case("am") || tok.eq_ignore_ascii_case("pm") {
            am_pm = Some(tok);
            continue;
        }
        if tz_offset.is_none() {
            if let Some(off) = parse_tz_token(tok) {
                tz_offset = Some(off);
                continue;
            }
        }
        // Strip ordinal suffixes like `15th`, `1st`, `2nd`, `3rd`.
        let num_str = tok
            .strip_suffix("st")
            .or_else(|| tok.strip_suffix("nd"))
            .or_else(|| tok.strip_suffix("rd"))
            .or_else(|| tok.strip_suffix("th"))
            .unwrap_or(tok);
        if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
            if let Ok(v) = num_str.parse::<i64>() {
                nums.push((v, num_str.len()));
                continue;
            }
        }
        return None;
    }

    let month = month?;
    let (day, year) = match nums.as_slice() {
        [(a, a_len), (b, b_len)] => {
            if *a_len >= 4 || *a > 31 {
                (*b, *a)
            } else if *b_len >= 4 || *b > 31 {
                (*a, *b)
            } else {
                // `15-Jan-24`: first is day, second is 2-digit year
                (*a, expand_two_digit_year(*b))
            }
        }
        [(only, len)] if *len >= 4 => (1, *only),
        _ => return None,
    };
    if !(1..=31).contains(&day) {
        return None;
    }

    let (mut h, min, sec, ms) = clock_hms.unwrap_or((0, 0, 0, 0));
    if let Some(ap) = am_pm {
        if ap.eq_ignore_ascii_case("pm") && h < 12 {
            h += 12;
        } else if ap.eq_ignore_ascii_case("am") && h == 12 {
            h = 0;
        }
    }
    let ms_of_day = ((h * 60 + min) * 60 + sec) * 1_000 + ms;
    let offset = tz_offset.unwrap_or(0);
    let days = days_from_civil(year, month, 1) + day - 1;
    Some((days * 86_400_000 + ms_of_day - offset * 60_000) as f64)
}

fn parse_numeric_date_token(tok: &str) -> Option<(i64, i64, i64)> {
    let sep = if tok.contains('/') {
        '/'
    } else if tok.contains('-') {
        '-'
    } else {
        return None;
    };
    let parts: Vec<&str> = tok.split(sep).collect();
    if parts.len() != 3
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let a: i64 = parts[0].parse().ok()?;
    let b: i64 = parts[1].parse().ok()?;
    let c: i64 = parts[2].parse().ok()?;
    if parts[0].len() == 4 {
        // YYYY-M-D or YYYY/M/D (reject 2-digit leading year like `24-01-15` per strict V8 test!)
        if !(1..=12).contains(&b) || !(1..=31).contains(&c) {
            return None;
        }
        Some((a, b, c))
    } else if sep == '/' && parts[2].len() == 4 {
        // MM/DD/YYYY
        if !(1..=12).contains(&a) || !(1..=31).contains(&b) {
            return None;
        }
        Some((c, a, b))
    } else {
        None
    }
}

fn parse_tail_time_and_tz(tail: &str) -> Option<(i64, i64)> {
    let tokens: Vec<&str> = tail.split_whitespace().collect();
    if tokens.is_empty() || tokens.len() > 3 {
        return None;
    }
    let (h, m, s, ms) = parse_clock_token(tokens[0])?;
    let mut offset = 0i64;
    if tokens.len() >= 2 {
        offset = parse_tz_token(tokens[1])?;
    }
    if tokens.len() == 3 {
        // Optional second timezone token like `GMT +0200`
        offset = parse_signed_offset(tokens[2])?;
    }
    let ms_of_day = ((h * 60 + m) * 60 + s) * 1_000 + ms;
    Some((ms_of_day, offset))
}
