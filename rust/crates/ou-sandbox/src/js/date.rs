//! JavaScript's dates: a time value, milliseconds since 1970 UTC (NaN for an
//! invalid date), and its readings and writings as ECMAScript defines them.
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
/// ms)` given its (two or more) numbers, each defaulting as JavaScript's
/// do: day to 1, the rest to 0. Years 0 to 99 are 1900 to 1999; months,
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

/// The time value `Date.parse(text)` gives for ECMAScript's date-time
/// format (`2024-01-15`, `2024-01-15T10:20:30.123Z`, `+002024-01`, ...),
/// with a space allowed for the `T`, and for RFC 2822 dates as HTTP
/// headers carry them (`Mon, 15 Jan 2024 10:00:00 GMT`); NaN for anything
/// else. V8 reads still other forms by a lenient parser of its own
/// (`Jan 15 2024`, `2024-1-5`), which is not ported: they are invalid here.
pub fn parse(text: &str) -> f64 {
    parse_iso(text)
        .or_else(|| {
            chrono::DateTime::parse_from_rfc2822(text)
                .ok()
                .map(|date| date.timestamp_millis() as f64)
        })
        .map_or(f64::NAN, time_clip)
}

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
    let year = if year < 0 {
        format!("-{:04}", -year)
    } else {
        format!("{year:04}")
    };
    format!(
        "{} {} {day:02} {year} {} GMT+0000 (Coordinated Universal Time)",
        WEEKDAYS[weekday],
        MONTHS[month as usize - 1],
        clock(ms_of_day, false)
    )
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

/// ECMAScript's date-time string format, in milliseconds.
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
