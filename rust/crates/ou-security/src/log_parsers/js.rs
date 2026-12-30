//! What JavaScript does with text, numbers and dates, where Node's parsers rely on it.
//!
//! Node counts a text's length in UTF-16 code units, trims its own set of white space,
//! writes numbers its own way and reads dates with V8's parser. The parsers keep each of
//! those so a line reads the same: a limit of 255 is 255 of JavaScript's characters, a
//! number is written as `String(n)` writes it. Positions inside a line are byte offsets
//! here, which agree with JavaScript's wherever the markers a parser looks for are ASCII.

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};

/// `String.prototype.length`: the text's UTF-16 code units.
pub fn js_len(text: &str) -> usize {
    // A UTF-16 code unit is never more than a UTF-8 byte, so short texts need no count.
    if text.is_ascii() {
        return text.len();
    }

    text.chars().map(char::len_utf16).sum()
}

/// The byte offset where the first `units` UTF-16 code units end. A character that would
/// be split (an astral one, two units) is left out: Rust text cannot hold half of one.
pub(crate) fn byte_offset_of_units(text: &str, units: usize) -> usize {
    if text.len() <= units {
        return text.len();
    }

    let mut count: usize = 0;

    for (offset, character) in text.char_indices() {
        let next = count + character.len_utf16();

        if next > units {
            return offset;
        }

        count = next;
    }

    text.len()
}

/// `text.slice(0, units)`.
pub fn js_prefix(text: &str, units: usize) -> &str {
    let end = byte_offset_of_units(text, units);

    text.get(..end).unwrap_or(text)
}

/// `text.slice(-units)`: the last `units` UTF-16 code units.
pub(crate) fn js_suffix(text: &str, units: usize) -> &str {
    let total = js_len(text);

    if total <= units {
        return text;
    }

    let start = byte_offset_of_units(text, total - units);

    text.get(start..).unwrap_or("")
}

/// Whether JavaScript's `trim()` removes the character (`ou_config::js::is_whitespace`).
pub fn is_js_whitespace(character: char) -> bool {
    ou_config::js::is_whitespace(character)
}

/// `String.prototype.trim` (`ou_config::js::trim`).
pub fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// `String.prototype.trimStart` (`ou_config::js::trim_start`).
pub(crate) fn js_trim_start(text: &str) -> &str {
    ou_config::js::trim_start(text)
}

/// `String.prototype.trimEnd` (`ou_config::js::trim_end`).
pub(crate) fn js_trim_end(text: &str) -> &str {
    ou_config::js::trim_end(text)
}

/// `String.prototype.toLowerCase`.
pub fn js_lower(text: &str) -> String {
    text.to_lowercase()
}

/// `text.toLowerCase().indexOf(needle)`: where JavaScript finds `needle` in the lowered text,
/// in UTF-16 units - the position Node then reads the text itself at
/// ([`byte_offset_of_units`]). The two differ only where lowering lengthens a character
/// (`İ` lowers to two).
pub(crate) fn js_lower_index_of(text: &str, needle: &str) -> Option<usize> {
    let lower = js_lower(text);
    let at = lower.find(needle)?;

    Some(if lower.is_ascii() {
        at
    } else {
        js_len(lower.get(..at).unwrap_or(""))
    })
}

/// `String(n)` for a number (`ou_config::js::number_to_string`).
pub fn js_number_to_string(value: f64) -> String {
    ou_config::js::number_to_string(value)
}

/// Whether the text is one or more ASCII digits.
pub fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `Number(text)` for a text (`ou_config::js::number`).
pub fn js_string_to_number(text: &str) -> f64 {
    ou_config::js::number(text)
}

/// The largest time a JavaScript `Date` holds, in milliseconds either side of 1970.
const MAX_DATE_MS: f64 = 8.64e15;

/// `new Date(ms)` for a whole number of milliseconds, `None` for an Invalid Date.
pub(crate) fn date_from_millis(ms: f64) -> Option<DateTime<Utc>> {
    if !ms.is_finite() || ms.abs() > MAX_DATE_MS {
        return None;
    }

    DateTime::<Utc>::from_timestamp_millis(ms.trunc() as i64)
}

/// `new Date(text)`: the date-time forms V8 reads (ISO 8601 and its space-separated form,
/// RFC 2822 and its kin), `None` for an Invalid Date. A time without a zone is read as UTC,
/// the zone the server runs in.
pub fn js_date_parse(text: &str) -> Option<DateTime<Utc>> {
    let trimmed = js_trim(text);

    if trimmed.is_empty() {
        return None;
    }

    if let Some(date) = parse_iso_date_time(trimmed) {
        return Some(date);
    }

    parse_legacy_date(trimmed)
}

/// Reads `count` ASCII digits at `*index`, advancing past them.
fn read_number(bytes: &[u8], index: &mut usize, count: usize) -> Option<u32> {
    let digits = bytes.get(*index..*index + count)?;

    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }

    *index += count;

    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Parses an optional named timezone or GMT/UTC±offset after an ISO date-time, plus any
/// trailing parenthetical comment such as `(CET)` or `(Coordinated Universal Time)`.
fn parse_zone_name(text: &str) -> Option<i64> {
    match text {
        "gmt" | "utc" | "ut" | "z" => Some(0),
        "edt" => Some(-4 * 60),
        "est" | "cdt" => Some(-5 * 60),
        "cst" | "mdt" => Some(-6 * 60),
        "mst" | "pdt" => Some(-7 * 60),
        "pst" => Some(-8 * 60),
        _ => None,
    }
}

/// Parses a `±HH`, `±HHMM`, or `±HH:MM` numeric offset (with optional `gmt`/`utc` prefix).
fn parse_zone_offset(lower: &str) -> Option<i64> {
    let zone = lower
        .strip_prefix("gmt")
        .or_else(|| lower.strip_prefix("utc"))
        .unwrap_or(lower);
    let (negative, rest) = if let Some(rest) = zone.strip_prefix('-') {
        (true, rest)
    } else {
        (false, zone.strip_prefix('+')?)
    };
    let digits: String = rest.chars().filter(|c| *c != ':').collect();
    if digits.is_empty() || !is_ascii_digits(&digits) || digits.len() > 4 {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    let (hours, minutes) = if digits.len() <= 2 {
        (value, 0)
    } else {
        (value / 100, value % 100)
    };
    if hours > 23 || minutes > 59 {
        return None;
    }
    let total = hours * 60 + minutes;
    Some(if negative { -total } else { total })
}

/// Strips parenthetical timezone comments such as `(CET)` or `(Coordinated Universal Time)` that
/// V8's `Date.parse` ignores.
fn strip_parenthetical_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for ch in text.chars() {
        match ch {
            '(' => {
                if depth == 0 {
                    out.push(' ');
                }
                depth += 1;
            }
            ')' => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Parses fractional seconds (after `.` or `,`) into milliseconds (0..=999), matching V8's
/// truncation past the third digit.
fn parse_millis_fraction(fraction: &str) -> Option<u32> {
    if fraction.is_empty() || !is_ascii_digits(fraction) {
        return None;
    }
    let padded = format!("{fraction:0<3}");
    padded.get(..3)?.parse().ok()
}

/// `YYYY[-MM[-DD]][(T| )HH:mm[:ss[.fff...]]][Z|±HH[:mm]|±HHmm| UTC|GMT|EST|...]`
/// and the extended year `±YYYYYY`.
fn parse_iso_date_time(text: &str) -> Option<DateTime<Utc>> {
    let stripped = if text.contains('(') {
        let cleaned = strip_parenthetical_comments(text);
        cleaned.trim().to_string()
    } else {
        text.to_string()
    };
    let text = stripped.as_str();
    let bytes = text.as_bytes();
    let mut index = 0;

    let year: i32 = match bytes.first() {
        Some(b'+') | Some(b'-') => {
            let negative = bytes[0] == b'-';
            index = 1;
            let value = read_number(bytes, &mut index, 6)? as i32;

            if negative && value == 0 {
                return None;
            }

            if negative {
                -value
            } else {
                value
            }
        }
        _ => read_number(bytes, &mut index, 4)? as i32,
    };

    let mut month = 1;
    let mut day = 1;

    if bytes.get(index) == Some(&b'-') {
        index += 1;
        month = read_number(bytes, &mut index, 2)?;

        if bytes.get(index) == Some(&b'-') {
            index += 1;
            day = read_number(bytes, &mut index, 2)?;
        }
    }

    let date = NaiveDate::from_ymd_opt(year, month, day)?;

    if index == bytes.len() {
        return Some(Utc.from_utc_datetime(&date.and_hms_opt(0, 0, 0)?));
    }

    if !matches!(bytes.get(index), Some(b'T') | Some(b't') | Some(b' ')) {
        return None;
    }

    index += 1;
    let hour = read_number(bytes, &mut index, 2)?;

    if bytes.get(index) != Some(&b':') {
        return None;
    }

    index += 1;
    let minute = read_number(bytes, &mut index, 2)?;
    let mut second = 0;
    let mut millis = 0;

    if bytes.get(index) == Some(&b':') {
        index += 1;
        second = read_number(bytes, &mut index, 2)?;

        if bytes.get(index) == Some(&b'.') || bytes.get(index) == Some(&b',') {
            index += 1;
            let start = index;

            while index < bytes.len() && bytes[index].is_ascii_digit() {
                index += 1;
            }

            millis = parse_millis_fraction(&text[start..index])?;
        }
    }

    // Trailing timezone: Z, ±HH, ±HH:mm, ±HHmm, or after whitespace a named zone (UTC, GMT,
    // EST/EDT/CST/CDT/MST/MDT/PST/PDT, GMT+0100).
    let tail = text[index..].trim();
    let offset_minutes: i64 = if tail.is_empty() {
        0
    } else {
        let lower = tail.to_ascii_lowercase();
        parse_zone_name(&lower).or_else(|| parse_zone_offset(&lower))?
    };

    // 24:00 is the end of the day, as ECMAScript reads it.
    let (hour, day_offset) = if hour == 24 && minute == 0 && second == 0 && millis == 0 {
        (0, 1)
    } else {
        (hour, 0)
    };

    let naive = date
        .checked_add_days(chrono::Days::new(day_offset))?
        .and_hms_milli_opt(hour, minute, second, millis)?;

    Some(Utc.from_utc_datetime(&naive) - chrono::Duration::minutes(offset_minutes))
}

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];

fn parse_month_name(word: &str) -> Option<u32> {
    let lower = word.to_ascii_lowercase();
    MONTHS
        .iter()
        .position(|name| lower.starts_with(name))
        .map(|index| index as u32 + 1)
}

fn expand_two_digit_year(number: u32) -> i32 {
    if number < 50 {
        2000 + number as i32
    } else if number < 100 {
        1900 + number as i32
    } else {
        number as i32
    }
}

/// Parses a `HH:MM[:SS[.fff]][AM|PM]` time token, returning `(hour, minute, second, millis, meridiem)`.
fn parse_legacy_time(word: &str) -> Option<(u32, u32, u32, u32, Option<bool>)> {
    let lower = word.to_ascii_lowercase();
    let (core, meridiem) = if let Some(rest) = lower.strip_suffix("am") {
        (rest, Some(false))
    } else if let Some(rest) = lower.strip_suffix("pm") {
        (rest, Some(true))
    } else {
        (lower.as_str(), None)
    };
    let mut parts = core.split(':');
    let hour: u32 = parts.next()?.parse().ok()?;
    let minute: u32 = parts.next()?.parse().ok()?;
    let (second, millis) = match parts.next() {
        Some(value) => match value.split_once('.').or_else(|| value.split_once(',')) {
            Some((sec, frac)) => (sec.parse().ok()?, parse_millis_fraction(frac)?),
            None => (value.parse().ok()?, 0),
        },
        None => (0, 0),
    };
    if parts.next().is_some() {
        return None;
    }
    Some((hour, minute, second, millis, meridiem))
}

/// Parses a `/` or `-` delimited 3-part date token: numeric (`YYYY-M-D`, `M/D/YYYY`, `YYYY/M/D`)
/// or with a month name (`09-Nov-2026`, `09/Nov/2026`, `Nov-09-2026`, `2026-Nov-09`).
fn parse_delimited_date(word: &str, sep: char) -> Option<(i32, u32, u32)> {
    let parts: Vec<&str> = word.split(sep).collect();
    if parts.len() != 3 {
        return None;
    }
    if let Some(m) = parse_month_name(parts[1]) {
        let a: u32 = parts[0].parse().ok()?;
        let b: u32 = parts[2].parse().ok()?;
        return if parts[0].len() == 4 {
            Some((a as i32, m, b))
        } else {
            Some((expand_two_digit_year(b), m, a))
        };
    }
    if let Some(m) = parse_month_name(parts[0]) {
        let d: u32 = parts[1].parse().ok()?;
        let y: u32 = parts[2].parse().ok()?;
        return Some((expand_two_digit_year(y), m, d));
    }
    let values: Vec<u32> = parts
        .iter()
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    if parts[0].len() == 4 {
        Some((values[0] as i32, values[1], values[2]))
    } else {
        Some((expand_two_digit_year(values[2]), values[0], values[1]))
    }
}

/// V8's legacy forms: `Mon, 19 Oct 2026 10:00:00 GMT`, `Oct 19 2026 10:00:00`,
/// `2026/10/19 10:00:00`, `11/09/2026 1:10:14 PM`, `09-Nov-2026 13:10:14.250 GMT`,
/// `2026-9-26 18:37`, `Mon Nov 09 2026 13:10:14 GMT+0100 (CET)`.
fn parse_legacy_date(text: &str) -> Option<DateTime<Utc>> {
    let mut year: Option<i32> = None;
    let mut month: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut time: Option<(u32, u32, u32, u32)> = None;
    let mut meridiem: Option<bool> = None; // Some(false) = AM, Some(true) = PM
    let mut offset_minutes: i64 = 0;
    let mut numbers: Vec<u32> = Vec::new();

    let stripped = strip_parenthetical_comments(text);
    let normalized = stripped.replace(',', " ");
    let mut words: Vec<String> = Vec::new();
    for raw_word in normalized.split_whitespace() {
        // Split compact non-padded ISO-like `YYYY-M-DTHH:MM...` into date + time tokens.
        if let Some((left, right)) = raw_word
            .split_once('T')
            .or_else(|| raw_word.split_once('t'))
        {
            if (left.contains('-') || left.contains('/'))
                && right.contains(':')
                && left.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && right.as_bytes().first().is_some_and(u8::is_ascii_digit)
            {
                words.push(left.to_string());
                words.push(right.to_string());
                continue;
            }
        }
        words.push(raw_word.to_string());
    }

    for word in &words {
        let lower = word.to_ascii_lowercase();

        if lower == "am" || lower == "pm" {
            if meridiem.is_some() {
                return None;
            }
            meridiem = Some(lower == "pm");
            continue;
        }

        if word.contains(':')
            && time.is_none()
            && word.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            // Handle trailing Z / ±offset attached to a time token (e.g. `18:37:00Z`, `13:10:14+00`).
            let (time_part, attached_zone) = if let Some(stripped_z) =
                word.strip_suffix('Z').or_else(|| word.strip_suffix('z'))
            {
                (stripped_z, Some(0))
            } else if let Some(pos) = word.rfind(['+', '-']) {
                if pos > 0 {
                    let zone_str = word[pos..].to_ascii_lowercase();
                    if let Some(off) = parse_zone_offset(&zone_str) {
                        (&word[..pos], Some(off))
                    } else {
                        (word.as_str(), None)
                    }
                } else {
                    (word.as_str(), None)
                }
            } else {
                (word.as_str(), None)
            };

            let (hour, minute, second, millis, attached_meridiem) = parse_legacy_time(time_part)?;
            if let Some(m) = attached_meridiem {
                if meridiem.is_some() {
                    return None;
                }
                meridiem = Some(m);
            }
            if let Some(off) = attached_zone {
                offset_minutes = off;
            }
            time = Some((hour, minute, second, millis));
            continue;
        }

        if word.contains('/') {
            let (y, m, d) = parse_delimited_date(word, '/')?;
            year = Some(y);
            month = Some(m);
            day = Some(d);
            continue;
        }

        if word.contains('-')
            && !lower.starts_with("gmt")
            && !lower.starts_with("utc")
            && !word.starts_with('-')
        {
            let (y, m, d) = parse_delimited_date(word, '-')?;
            year = Some(y);
            month = Some(m);
            day = Some(d);
            continue;
        }

        if let Some(parsed_month) = parse_month_name(word) {
            month = Some(parsed_month);
            continue;
        }

        if ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
            .iter()
            .any(|name| lower.starts_with(name))
        {
            continue;
        }

        if let Some(zone) = parse_zone_name(&lower) {
            offset_minutes = zone;
            continue;
        }

        if let Some(offset) = parse_zone_offset(&lower) {
            offset_minutes = offset;
            continue;
        }

        if is_ascii_digits(word) {
            numbers.push(word.parse().ok()?);
            continue;
        }

        return None;
    }

    for number in numbers {
        if day.is_none() && number <= 31 && month.is_some() {
            day = Some(number);
        } else if year.is_none() {
            year = Some(expand_two_digit_year(number));
        } else {
            return None;
        }
    }

    let date = NaiveDate::from_ymd_opt(year?, month?, day?)?;
    let (mut hour, minute, second, millis) = time.unwrap_or((0, 0, 0, 0));
    if let Some(is_pm) = meridiem {
        if time.is_none() || hour == 0 || hour > 12 {
            return None;
        }
        hour = match (hour, is_pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
    }
    let naive = date.and_hms_milli_opt(hour, minute, second, millis)?;

    if naive.year() < -271_820 || naive.year() > 275_759 {
        return None;
    }

    Some(Utc.from_utc_datetime(&naive) - chrono::Duration::minutes(offset_minutes))
}

/// `decodeURIComponent(text)`, `None` where it throws (a `%` not followed by two hex digits,
/// or escapes that are no UTF-8).
pub(crate) fn js_decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut decoded: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;

    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3)?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }

    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        for (value, written) in [
            (1e21, "1e+21"),
            (0.000001, "0.000001"),
            (1e-7, "1e-7"),
            (123.456, "123.456"),
            (-0.0, "0"),
            (403.0, "403"),
            (1.5e300, "1.5e+300"),
            (100.0, "100"),
            (-2.5, "-2.5"),
            (0.1, "0.1"),
            (123456789012345680000.0, "123456789012345680000"),
        ] {
            assert_eq!(js_number_to_string(value), written, "{value}");
        }
    }

    #[test]
    fn texts_are_read_as_numbers_as_javascript_reads_them() {
        assert_eq!(js_string_to_number(" 12 "), 12.0);
        assert_eq!(js_string_to_number("0x1A"), 26.0);
        assert_eq!(js_string_to_number("1e3"), 1000.0);
        assert_eq!(js_string_to_number(".5"), 0.5);
        assert_eq!(js_string_to_number("-Infinity"), f64::NEG_INFINITY);
        assert!(js_string_to_number("inf").is_nan());
        assert!(js_string_to_number("1,5").is_nan());
        assert!(js_string_to_number("12px").is_nan());
    }

    #[test]
    fn dates_are_read_as_v8_reads_them() {
        let read = |text: &str| js_date_parse(text).map(|date| date.to_rfc3339());

        assert_eq!(
            read("2026-10-19T09:59:59.123456Z").as_deref(),
            Some("2026-10-19T09:59:59.123+00:00")
        );
        assert_eq!(
            read("2026-10-19 09:59:59").as_deref(),
            Some("2026-10-19T09:59:59+00:00")
        );
        assert_eq!(
            read("2026-10-19T10:00:00+02:00").as_deref(),
            Some("2026-10-19T08:00:00+00:00")
        );
        assert_eq!(
            read("2026-10-19").as_deref(),
            Some("2026-10-19T00:00:00+00:00")
        );
        assert_eq!(
            read("Oct 19 2026 10:00:00").as_deref(),
            Some("2026-10-19T10:00:00+00:00")
        );
        assert_eq!(
            read("Mon, 19 Oct 2026 10:00:00 GMT").as_deref(),
            Some("2026-10-19T10:00:00+00:00")
        );
        // Extended 6-digit years (negative zero rejected per ECMAScript) and 24:00 end-of-day.
        assert_eq!(
            read("+002026-10-19T00:00:00Z").as_deref(),
            Some("2026-10-19T00:00:00+00:00")
        );
        assert_eq!(read("-000000-01-01T00:00:00Z"), None);
        assert_eq!(
            read("-000001-01-01T00:00:00Z").as_deref(),
            Some("-0001-01-01T00:00:00+00:00")
        );
        assert_eq!(
            read("2026-10-19T24:00:00Z").as_deref(),
            Some("2026-10-20T00:00:00+00:00")
        );
        // Legacy slash dates (YYYY/MM/DD and MM/DD/YYYY), GMT/UTC offsets, and 2-digit years.
        assert_eq!(
            read("2026/10/19 10:00:00").as_deref(),
            Some("2026-10-19T10:00:00+00:00")
        );
        assert_eq!(
            read("10/19/2026 10:00:00 GMT+0200").as_deref(),
            Some("2026-10-19T08:00:00+00:00")
        );
        assert_eq!(
            read("Mon, 19 Oct 26 10:00:00 UTC-05:30").as_deref(),
            Some("2026-10-19T15:30:00+00:00")
        );
        assert_eq!(
            read("19 Oct 99 10:00:00 +01").as_deref(),
            Some("1999-10-19T09:00:00+00:00")
        );
        assert_eq!(read("2026/10"), None);
        assert_eq!(read("19 Oct 2026 +bad"), None);
        assert_eq!(read("not a date"), None);
        assert_eq!(read(""), None);
    }

    #[test]
    fn dates_with_named_zones_ampm_brackets_hyphens_and_millis_match_v8() {
        let iso = |text: &str| {
            js_date_parse(text).map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        };
        for (input, expected) in [
            ("2026-11-09 13:10:14.575 UTC", "2026-11-09T13:10:14.575Z"),
            ("2026-11-09 13:10:14.575 GMT", "2026-11-09T13:10:14.575Z"),
            ("2026-11-09 13:10:14+00", "2026-11-09T13:10:14.000Z"),
            ("2026-11-09 13:10:14.575+00", "2026-11-09T13:10:14.575Z"),
            ("2026-11-09 13:10:14-05", "2026-11-09T18:10:14.000Z"),
            ("2026-11-09 13:10:14 EST", "2026-11-09T18:10:14.000Z"),
            ("2026-11-09 13:10:14 EDT", "2026-11-09T17:10:14.000Z"),
            ("2026-11-09 13:10:14 CST", "2026-11-09T19:10:14.000Z"),
            ("2026-11-09 13:10:14 CDT", "2026-11-09T18:10:14.000Z"),
            ("2026-11-09 13:10:14 MST", "2026-11-09T20:10:14.000Z"),
            ("2026-11-09 13:10:14 MDT", "2026-11-09T19:10:14.000Z"),
            ("2026-11-09 13:10:14 PST", "2026-11-09T21:10:14.000Z"),
            ("2026-11-09 13:10:14 PDT", "2026-11-09T20:10:14.000Z"),
            ("11/09/2026 1:10:14 PM", "2026-11-09T13:10:14.000Z"),
            ("11/09/2026 12:10:14 AM", "2026-11-09T00:10:14.000Z"),
            ("11/09/2026 12:10:14 PM", "2026-11-09T12:10:14.000Z"),
            ("11/09/2026 1:10:14.575 PM", "2026-11-09T13:10:14.575Z"),
            ("Nov 9, 2026, 1:10:14 PM", "2026-11-09T13:10:14.000Z"),
            ("Nov 9, 2026 1:10:14.575 PM UTC", "2026-11-09T13:10:14.575Z"),
            (
                "Mon Nov 09 2026 13:10:14 GMT+0100 (CET)",
                "2026-11-09T12:10:14.000Z",
            ),
            (
                "Mon Nov 09 2026 13:10:14 GMT+0000 (Coordinated Universal Time)",
                "2026-11-09T13:10:14.000Z",
            ),
            ("09-Nov-2026 13:10:14", "2026-11-09T13:10:14.000Z"),
            ("09-Nov-2026 13:10:14.250 GMT", "2026-11-09T13:10:14.250Z"),
            ("09/Nov/2026 13:10:14", "2026-11-09T13:10:14.000Z"),
            ("Nov-09-2026 13:10:14", "2026-11-09T13:10:14.000Z"),
            ("2026-Nov-09 13:10:14", "2026-11-09T13:10:14.000Z"),
            ("2026-9-26 18:37", "2026-09-26T18:37:00.000Z"),
            ("2026-9-26 18:37:05.123", "2026-09-26T18:37:05.123Z"),
            ("2026-9-6 8:05:09 UTC", "2026-09-06T08:05:09.000Z"),
            (
                "Mon, 09 Nov 2026 13:10:14.575 GMT",
                "2026-11-09T13:10:14.575Z",
            ),
        ] {
            assert_eq!(iso(input).as_deref(), Some(expected), "input: {input}");
        }
        assert_eq!(iso("11/09/2026 13:10:14 PM"), None);
        assert_eq!(iso("11/09/2026 0:10:14 AM"), None);
        assert_eq!(iso("2026-11-09 13:10:14 BOGUS"), None);
    }

    #[test]
    fn lengths_are_counted_in_utf16_units() {
        assert_eq!(js_len("abc"), 3);
        assert_eq!(js_len("é"), 1);
        assert_eq!(js_len("😀"), 2);
        assert_eq!(js_prefix("a😀b", 2), "a");
        assert_eq!(js_prefix("a😀b", 3), "a😀");
        assert_eq!(js_suffix("abcdef", 2), "ef");
        assert_eq!(js_trim("\u{feff} x \u{3000}"), "x");
    }

    #[test]
    fn a_lowered_texts_index_is_counted_as_javascript_counts_it() {
        assert_eq!(js_lower_index_of("A FROM b", " from "), Some(1));
        // `İ` lowers to two characters, so JavaScript finds the word one further on.
        assert_eq!(js_lower_index_of("İ from x", " from "), Some(2));
        assert_eq!(js_lower_index_of("😀 from x", " from "), Some(2));
        assert_eq!(js_lower_index_of("nothing here", " from "), None);
    }
}
