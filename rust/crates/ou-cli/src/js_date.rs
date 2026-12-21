//! `new Date(text)` as Node's CLI read a date flag (`--starts-at`, `deploy --time`,
//! `logs --since`): ECMAScript's date-time format, where a date alone is UTC and a date and
//! time without an offset is the machine's own time zone; RFC 2822 dates; and the looser
//! forms V8 also reads (`2026/11/01 10:00`, `Nov 1 2026 10:00 GMT+0100`, `1 Nov 2026`,
//! `11/01/2026`), each in the machine's time zone unless it names one.

use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc,
};

/// The largest time value a JavaScript date holds, in milliseconds either side of 1970.
const MAX_TIME_MS: i64 = 8_640_000_000_000_000;

/// Where a date and time read without an instant's offset is placed.
enum Zone {
    /// At the offset given, in minutes east of UTC (`Z` is 0).
    Offset(i64),
    /// In the machine's own time zone.
    Local,
}

/// The instant `new Date(text)` is, or `None` where it is an invalid date.
pub fn parse(text: &str) -> Option<DateTime<Utc>> {
    let (wall, zone) = parse_iso(text)
        .or_else(|| parse_rfc2822(text))
        .or_else(|| parse_lenient(text))?;
    let instant = match zone {
        Zone::Offset(minutes) => wall
            .and_utc()
            .checked_sub_signed(Duration::try_minutes(minutes)?)?,
        Zone::Local => local_instant(wall)?,
    };
    (instant.timestamp_millis().abs() <= MAX_TIME_MS).then_some(instant)
}

/// `Date.prototype.toISOString`: `2026-11-01T09:00:00.000Z`, and a year past 9999 or before
/// 0 with a sign and six digits.
pub fn to_iso_string(instant: &DateTime<Utc>) -> String {
    let year = instant.year();
    let rest = instant.format("-%m-%dT%H:%M:%S%.3fZ");
    if (0..=9999).contains(&year) {
        format!("{year:04}{rest}")
    } else {
        let sign = if year < 0 { '-' } else { '+' };
        format!("{sign}{:06}{rest}", year.unsigned_abs())
    }
}

/// The instant a wall-clock time of the machine's own time zone is: the earlier one when the
/// clocks were turned back, and with the offset from before the change when they were
/// turned forward past it, as ECMAScript places it.
fn local_instant(wall: NaiveDateTime) -> Option<DateTime<Utc>> {
    match chrono::Local.from_local_datetime(&wall) {
        LocalResult::Single(instant) => Some(instant.with_timezone(&Utc)),
        LocalResult::Ambiguous(earlier, _) => Some(earlier.with_timezone(&Utc)),
        LocalResult::None => {
            let before = wall.checked_sub_signed(Duration::try_days(1)?)?;
            let offset = chrono::Local
                .from_local_datetime(&before)
                .earliest()?
                .offset()
                .fix()
                .local_minus_utc();
            wall.and_utc()
                .checked_sub_signed(Duration::try_seconds(i64::from(offset))?)
        }
    }
}

/// ECMAScript's date-time string format: `YYYY`, `YYYY-MM` or `YYYY-MM-DD` (UTC), followed
/// by `THH:mm`, `THH:mm:ss` or `THH:mm:ss.sss` and `Z` or `±HH:mm` (none: local time).
fn parse_iso(text: &str) -> Option<(NaiveDateTime, Zone)> {
    let mut rest = text;
    let year = match rest.strip_prefix(['+', '-']) {
        Some(after) => {
            let negative = rest.starts_with('-');
            rest = after;
            let digits = take_digits(&mut rest, 6)?;
            match (negative, digits) {
                // -000000 is no year.
                (true, 0) => return None,
                (true, digits) => -digits,
                (false, digits) => digits,
            }
        }
        None => take_digits(&mut rest, 4)?,
    };
    let mut field = |low: i64, high: i64| -> Option<Option<i64>> {
        match rest.strip_prefix('-') {
            Some(after) => {
                rest = after;
                let value = take_digits(&mut rest, 2)?;
                (low..=high).contains(&value).then_some(Some(value))
            }
            None => Some(None),
        }
    };
    let month = field(1, 12)?;
    let day = match month {
        Some(_) => field(1, 31)?,
        None => None,
    };
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(year).ok()?,
        u32::try_from(month.unwrap_or(1)).ok()?,
        u32::try_from(day.unwrap_or(1)).ok()?,
    )?;
    if rest.is_empty() {
        return Some((date.and_hms_opt(0, 0, 0)?, Zone::Offset(0)));
    }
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
    let wall = date
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(Duration::try_milliseconds(
            ((hours * 60 + minutes) * 60 + seconds) * 1_000 + ms,
        )?)?;
    let zone = match rest.as_bytes().first() {
        None => Zone::Local,
        Some(b'Z' | b'z') if rest.len() == 1 => Zone::Offset(0),
        Some(sign @ (b'+' | b'-')) => {
            let sign = if *sign == b'-' { -1 } else { 1 };
            rest = &rest[1..];
            let hours = take_digits(&mut rest, 2)?;
            rest = rest.strip_prefix(':').unwrap_or(rest);
            let minutes = take_digits(&mut rest, 2)?;
            if !rest.is_empty() || hours > 23 || minutes > 59 {
                return None;
            }
            Zone::Offset(sign * (hours * 60 + minutes))
        }
        Some(_) => return None,
    };
    Some((wall, zone))
}

/// RFC 2822's `Mon, 16 Nov 2026 10:00:00 +0100`, which always names its zone.
fn parse_rfc2822(text: &str) -> Option<(NaiveDateTime, Zone)> {
    let instant = DateTime::parse_from_rfc2822(text.trim()).ok()?;
    Some((instant.naive_utc(), Zone::Offset(0)))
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

/// The month a word names by its first three letters, 1 for January.
fn month_of(word: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let lower = word.to_ascii_lowercase();
    let prefix = lower.get(..3)?;
    MONTHS
        .iter()
        .position(|month| *month == prefix)
        .and_then(|at| i64::try_from(at + 1).ok())
}

fn is_weekday(word: &str) -> bool {
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let lower = word.to_ascii_lowercase();
    lower.get(..3).is_some_and(|prefix| DAYS.contains(&prefix))
}

/// The offset, in minutes east of UTC, a zone word names: `Z`, `UTC`, `GMT`, `UT`, North
/// America's `EST` to `PDT`, and `GMT+0100`, `UTC-05:00`, `+0100` or `-05:00`.
fn zone_of(word: &str) -> Option<i64> {
    let upper = word.to_ascii_uppercase();
    let named = match upper.as_str() {
        "Z" | "UTC" | "GMT" | "UT" => Some(0),
        "EST" => Some(-300),
        "EDT" => Some(-240),
        "CST" => Some(-360),
        "CDT" => Some(-300),
        "MST" => Some(-420),
        "MDT" => Some(-360),
        "PST" => Some(-480),
        "PDT" => Some(-420),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    let signed = upper
        .strip_prefix("GMT")
        .or_else(|| upper.strip_prefix("UTC"))
        .unwrap_or(&upper);
    let (sign, digits) = match signed.as_bytes().first()? {
        b'+' => (1, &signed[1..]),
        b'-' => (-1, &signed[1..]),
        _ => return None,
    };
    let digits: String = digits.chars().filter(|c| *c != ':').collect();
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (hours, minutes) = match digits.len() {
        1 | 2 => (digits.parse::<i64>().ok()?, 0),
        3 | 4 => {
            let split = digits.len() - 2;
            (
                digits[..split].parse::<i64>().ok()?,
                digits[split..].parse::<i64>().ok()?,
            )
        }
        _ => return None,
    };
    (hours <= 23 && minutes <= 59).then_some(sign * (hours * 60 + minutes))
}

/// A clock word: `10:00`, `10:00:30` or `10:00:30.250`, as milliseconds of the day.
fn clock_of(word: &str) -> Option<i64> {
    let mut parts = word.split(':');
    let hours: i64 = parts.next()?.parse().ok()?;
    let minutes: i64 = parts.next()?.parse().ok()?;
    let (seconds, ms) = match parts.next() {
        None => (0, 0),
        Some(rest) => match rest.split_once('.') {
            None => (rest.parse().ok()?, 0),
            Some((whole, fraction)) => {
                let kept = fraction.get(..fraction.len().min(3))?;
                let ms: i64 = if kept.is_empty() {
                    0
                } else {
                    kept.parse::<i64>().ok()? * 10_i64.pow(3 - kept.len() as u32)
                };
                (whole.parse().ok()?, ms)
            }
        },
    };
    if parts.next().is_some() || hours > 24 || minutes > 59 || seconds > 59 {
        return None;
    }
    Some(((hours * 60 + minutes) * 60 + seconds) * 1_000 + ms)
}

/// V8's looser dates: words of a date (a month's name, numbers, `2026/11/01`, `11/01/2026`,
/// `2026-11-1`), a clock, `AM`/`PM`, a zone, a weekday and `(comments)`, in any order.
fn parse_lenient(text: &str) -> Option<(NaiveDateTime, Zone)> {
    let mut cleaned = String::with_capacity(text.len());
    let mut depth = 0_u32;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            ',' => cleaned.push(' '),
            _ => cleaned.push(c),
        }
    }
    let mut month: Option<i64> = None;
    let mut numbers: Vec<i64> = Vec::new();
    let mut ymd: Option<(i64, i64, i64)> = None;
    let mut ms_of_day: Option<i64> = None;
    let mut zone: Option<i64> = None;
    let mut pm: Option<bool> = None;
    for word in cleaned.split_whitespace() {
        if word.contains(':') && word.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            // A clock, perhaps followed by its zone: `10:00+01:00`.
            let split = word.find(['+', '-', 'Z', 'z']).unwrap_or(word.len());
            ms_of_day = Some(clock_of(&word[..split])?);
            if split < word.len() {
                zone = Some(zone_of(&word[split..])?);
            }
        } else if let Some(minutes) = zone.is_none().then(|| zone_of(word)).flatten() {
            zone = Some(minutes);
        } else if word.eq_ignore_ascii_case("am") || word.eq_ignore_ascii_case("pm") {
            pm = Some(word.eq_ignore_ascii_case("pm"));
        } else if word.contains(['/', '-'])
            && word.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            let parts: Vec<i64> = word
                .split(['/', '-'])
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            ymd = Some(match parts.as_slice() {
                [first, second, third] if word.split(['/', '-']).next()?.len() >= 3 => {
                    (*first, *second, *third)
                }
                [first, second, third] => (*third, *first, *second),
                [first, second] if word.split(['/', '-']).next()?.len() >= 3 => {
                    (*first, *second, 1)
                }
                _ => return None,
            });
        } else if word.bytes().all(|b| b.is_ascii_digit()) {
            numbers.push(word.parse().ok()?);
        } else if let Some(named) = month_of(word).filter(|_| word.len() >= 3) {
            if month.replace(named).is_some() {
                return None;
            }
        } else if is_weekday(word) {
        } else {
            return None;
        }
    }
    let (year, month, day) = match (ymd, month) {
        (Some(found), None) if numbers.is_empty() => found,
        (None, Some(month)) => match numbers.as_slice() {
            // `Nov 1 2026` and `1 Nov 2026`; a year has three digits or more, or is past 31.
            [first, second] if *first > 31 => (*first, month, *second),
            [first, second] => (*second, month, *first),
            [day] => (2001, month, *day),
            _ => return None,
        },
        _ => return None,
    };
    let year = match year {
        0..=49 => year + 2000,
        50..=99 => year + 1900,
        _ => year,
    };
    let mut ms = ms_of_day.unwrap_or(0);
    if let Some(pm) = pm {
        let hours = ms / 3_600_000;
        if !(1..=12).contains(&hours) {
            return None;
        }
        ms = ms % 3_600_000 + (hours % 12 + if pm { 12 } else { 0 }) * 3_600_000;
    }
    let date = NaiveDate::from_ymd_opt(
        i32::try_from(year).ok()?,
        u32::try_from(month).ok()?,
        u32::try_from(day).ok()?,
    )?;
    let wall = date
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(Duration::try_milliseconds(ms)?)?;
    Some((wall, zone.map_or(Zone::Local, Zone::Offset)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(text: &str) -> Option<String> {
        parse(text).map(|instant| to_iso_string(&instant))
    }

    /// The machine's own offset at `wall`, in milliseconds, as a local time is placed.
    fn local_minus_utc(wall: &str) -> Result<i64, Box<dyn std::error::Error>> {
        let naive = NaiveDateTime::parse_from_str(wall, "%Y-%m-%dT%H:%M:%S")?;
        let instant = local_instant(naive).ok_or("no local instant")?;
        Ok(naive.and_utc().timestamp_millis() - instant.timestamp_millis())
    }

    #[test]
    fn a_date_alone_is_utc_and_an_offset_is_kept() {
        assert_eq!(
            iso("2026-12-10").as_deref(),
            Some("2026-12-10T00:00:00.000Z")
        );
        assert_eq!(iso("2026-12").as_deref(), Some("2026-12-01T00:00:00.000Z"));
        assert_eq!(
            iso("2026-11-01T10:00:00Z").as_deref(),
            Some("2026-11-01T10:00:00.000Z")
        );
        assert_eq!(
            iso("2026-11-01T10:00:00.1234+01:30").as_deref(),
            Some("2026-11-01T08:30:00.123Z")
        );
        assert_eq!(
            iso("Mon, 16 Nov 2026 10:00:00 +0100").as_deref(),
            Some("2026-11-16T09:00:00.000Z")
        );
        assert_eq!(
            iso("Nov 16 2026 10:00:00 GMT-0500").as_deref(),
            Some("2026-11-16T15:00:00.000Z")
        );
        assert_eq!(
            iso("Mon Nov 16 2026 10:00:00 GMT+0000 (Coordinated Universal Time)").as_deref(),
            Some("2026-11-16T10:00:00.000Z")
        );
        assert_eq!(
            iso("Wed Dec 16 11:00:00 UTC 2026").as_deref(),
            Some("2026-12-16T11:00:00.000Z")
        );
    }

    /// REGRESSION (#14472, finding 12): a date and time without an offset was read as UTC,
    /// so `--starts-at 2026-11-01T10:00` moved by the machine's offset.
    #[test]
    fn a_date_and_time_without_an_offset_is_the_machines_own_time(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (text, wall) in [
            ("2026-11-01T10:00", "2026-11-01T10:00:00"),
            ("2026-11-01 10:00:30", "2026-11-01T10:00:30"),
            ("2026/11/01 10:00:30", "2026-11-01T10:00:30"),
            ("11/01/2026 10:00:30", "2026-11-01T10:00:30"),
            ("Nov 1 2026 10:00:30", "2026-11-01T10:00:30"),
            ("1 Nov 2026 10:00:30 am", "2026-11-01T10:00:30"),
            ("November 1, 2026", "2026-11-01T00:00:00"),
        ] {
            let naive = NaiveDateTime::parse_from_str(wall, "%Y-%m-%dT%H:%M:%S")?;
            let expected = naive.and_utc().timestamp_millis() - local_minus_utc(wall)?;
            let instant = parse(text).ok_or(text)?;
            assert_eq!(instant.timestamp_millis(), expected, "{text}");
        }
        Ok(())
    }

    #[test]
    fn what_is_no_date_is_refused() {
        for text in [
            "",
            "soon",
            "2026-13-01",
            "2026-11-01T25:00",
            "2026-11-01T10:00:00+25:00",
            "-000000-01-01",
            "1h",
            "Nov Dec 2026",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn years_past_four_digits_are_written_with_a_sign() {
        assert_eq!(
            iso("+012026-01-01T00:00:00Z").as_deref(),
            Some("+012026-01-01T00:00:00.000Z")
        );
        assert_eq!(
            iso("-000100-01-01T00:00:00Z").as_deref(),
            Some("-000100-01-01T00:00:00.000Z")
        );
        assert_eq!(parse("+275761-01-01T00:00:00Z"), None);
    }

    #[test]
    fn lenient_zones_clocks_two_digit_years_and_malformed_iso_cases() {
        // Malformed ISO fractional & zone characters
        assert_eq!(parse("2026-11-01T10:00:00."), None);
        assert_eq!(parse("2026-11-01T10:00:00X"), None);

        // All North American named zones + short & invalid numeric offsets
        for (input, expected) in [
            ("Nov 1 2026 10:00 EST", "2026-11-01T15:00:00.000Z"),
            ("Nov 1 2026 10:00 EDT", "2026-11-01T14:00:00.000Z"),
            ("Nov 1 2026 10:00 CST", "2026-11-01T16:00:00.000Z"),
            ("Nov 1 2026 10:00 CDT", "2026-11-01T15:00:00.000Z"),
            ("Nov 1 2026 10:00 MST", "2026-11-01T17:00:00.000Z"),
            ("Nov 1 2026 10:00 MDT", "2026-11-01T16:00:00.000Z"),
            ("Nov 1 2026 10:00 PST", "2026-11-01T18:00:00.000Z"),
            ("Nov 1 2026 10:00 PDT", "2026-11-01T17:00:00.000Z"),
            ("Nov 1 2026 10:00 GMT+5", "2026-11-01T05:00:00.000Z"),
            ("Nov 1 2026 10:00:30.25+01:00", "2026-11-01T09:00:30.250Z"),
            ("Nov 1 2026 10:00:30. Z", "2026-11-01T10:00:30.000Z"),
            ("2026/11 00:00 UTC", "2026-11-01T00:00:00.000Z"),
            ("Nov 5 00:00 UTC", "2001-11-05T00:00:00.000Z"),
            ("Nov 1 26 00:00 UTC", "2026-11-01T00:00:00.000Z"),
            ("Nov 1 95 00:00 UTC", "1995-11-01T00:00:00.000Z"),
        ] {
            assert_eq!(iso(input).as_deref(), Some(expected), "{input}");
        }

        // Rejected lenient dates: bad zone digit length, extra clock parts, 4-part slash, invalid AM/PM hour
        for bad in [
            "Nov 1 2026 10:00 GMT+12345",
            "Nov 1 2026 10:00:30:00 UTC",
            "1/2/3/4",
            "Nov 1 2026 00:30 am",
            "Nov 1 2026 13:00 pm",
            "Nov 1 2 3",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }
}
