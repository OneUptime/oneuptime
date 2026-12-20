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

/// Whether JavaScript's `trim()` removes the character.
pub fn is_js_whitespace(character: char) -> bool {
    matches!(
        character,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `String.prototype.trim`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `String.prototype.trimStart`.
pub(crate) fn js_trim_start(text: &str) -> &str {
    text.trim_start_matches(is_js_whitespace)
}

/// `String.prototype.trimEnd`.
pub(crate) fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_whitespace)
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

/// `String(n)` for a number: JavaScript's shortest round-trip form (`1e+21`, `0.000001`,
/// `1e-7`, `123.456`, `-0` as `0`).
pub fn js_number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }

    if value == 0.0 {
        return "0".to_owned();
    }

    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }

    if value < 0.0 {
        return format!("-{}", js_number_to_string(-value));
    }

    // Rust writes the shortest digits that read back as the same number, as JavaScript does.
    let written = format!("{value:e}");
    let (mantissa, exponent) = written.split_once('e').unwrap_or((written.as_str(), "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i64;
    let n = exponent + 1;

    if k <= n && n <= 21 {
        return format!("{digits}{}", "0".repeat((n - k) as usize));
    }

    if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(n as usize);

        return format!("{whole}.{fraction}");
    }

    if -6 < n && n <= 0 {
        return format!("0.{}{digits}", "0".repeat((-n) as usize));
    }

    let sign = if n > 0 { "+" } else { "-" };
    let power = (n - 1).abs();

    if k == 1 {
        return format!("{digits}e{sign}{power}");
    }

    let (first, rest) = digits.split_at(1);

    format!("{first}.{rest}e{sign}{power}")
}

/// Whether the text is one or more ASCII digits.
pub fn is_ascii_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `Number(text)` for a text: JavaScript's ToNumber, `NaN` for anything it is not.
pub fn js_string_to_number(text: &str) -> f64 {
    let trimmed = js_trim(text);

    if trimmed.is_empty() {
        return 0.0;
    }

    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = trimmed.strip_prefix(prefix) {
            if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }

            let mut value: f64 = 0.0;

            for character in digits.chars() {
                value =
                    value * f64::from(radix) + f64::from(character.to_digit(radix).unwrap_or(0));
            }

            return value;
        }
    }

    let (sign, unsigned) = match trimmed.as_bytes().first() {
        Some(b'-') => (-1.0, &trimmed[1..]),
        Some(b'+') => (1.0, &trimmed[1..]),
        _ => (1.0, trimmed),
    };

    if unsigned == "Infinity" {
        return sign * f64::INFINITY;
    }

    if !is_decimal_literal(unsigned) {
        return f64::NAN;
    }

    unsigned
        .parse::<f64>()
        .map(|value| sign * value)
        .unwrap_or(f64::NAN)
}

/// `digits [. digits] [e [+-] digits]` or `. digits [e ...]`, the decimal literal ToNumber reads.
fn is_decimal_literal(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut whole = 0;

    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        whole += 1;
    }

    let mut fraction = 0;

    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;

        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            fraction += 1;
        }
    }

    if whole == 0 && fraction == 0 {
        return false;
    }

    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        index += 1;

        if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
            index += 1;
        }

        let start = index;

        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
        }

        if index == start {
            return false;
        }
    }

    index == bytes.len()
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

/// `YYYY[-MM[-DD]][(T| )HH:mm[:ss[.fff...]]][Z|±HH:mm|±HHmm]`, and the extended year `±YYYYYY`.
fn parse_iso_date_time(text: &str) -> Option<DateTime<Utc>> {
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

            if index == start {
                return None;
            }

            // Milliseconds: the first three digits, the rest dropped as V8 drops them.
            let fraction = &text[start..index];
            let padded = format!("{fraction:0<3}");
            millis = padded.get(..3)?.parse().ok()?;
        }
    }

    // V8 also accepts a single space before the zone offset (e.g. Fluent Bit's
    // `"2026-10-30 10:00:00 +0000"`).
    if bytes.get(index) == Some(&b' ')
        && matches!(bytes.get(index + 1), Some(b'Z' | b'z' | b'+' | b'-'))
    {
        index += 1;
    }

    let offset_minutes: i64 = match bytes.get(index) {
        None => 0,
        Some(b'Z') | Some(b'z') => {
            index += 1;
            0
        }
        Some(b'+') | Some(b'-') => {
            let negative = bytes[index] == b'-';
            index += 1;
            let hours = read_number(bytes, &mut index, 2)? as i64;

            if bytes.get(index) == Some(&b':') {
                index += 1;
            }

            let minutes = read_number(bytes, &mut index, 2)? as i64;
            let total = hours * 60 + minutes;

            if negative {
                -total
            } else {
                total
            }
        }
        _ => return None,
    };

    if index != bytes.len() {
        return None;
    }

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

/// V8's legacy forms: `Mon, 19 Oct 2026 10:00:00 GMT`, `Oct 19 2026 10:00:00`,
/// `2026/10/19 10:00:00`: words for the month, day and year in either order, a time, and a
/// zone (`GMT`, `UTC`, `Z`, `+0000`, `GMT+0100`).
fn parse_legacy_date(text: &str) -> Option<DateTime<Utc>> {
    let mut year: Option<i32> = None;
    let mut month: Option<u32> = None;
    let mut day: Option<u32> = None;
    let mut time: Option<(u32, u32, u32)> = None;
    let mut offset_minutes: i64 = 0;
    let mut numbers: Vec<u32> = Vec::new();

    let normalized = text.replace(',', " ");

    for word in normalized.split_whitespace() {
        let lower = word.to_ascii_lowercase();

        if word.contains(':')
            && time.is_none()
            && word.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            let mut parts = word.split(':');
            let hour: u32 = parts.next()?.parse().ok()?;
            let minute: u32 = parts.next()?.parse().ok()?;
            let second: u32 = match parts.next() {
                Some(value) => value.split('.').next()?.parse().ok()?,
                None => 0,
            };

            if parts.next().is_some() {
                return None;
            }

            time = Some((hour, minute, second));
            continue;
        }

        if word.contains('/') {
            let parts: Vec<&str> = word.split('/').collect();

            if parts.len() != 3 {
                return None;
            }

            let values: Vec<u32> = parts
                .iter()
                .map(|part| part.parse().ok())
                .collect::<Option<_>>()?;

            if parts[0].len() == 4 {
                year = Some(values[0] as i32);
                month = Some(values[1]);
                day = Some(values[2]);
            } else {
                month = Some(values[0]);
                day = Some(values[1]);
                year = Some(values[2] as i32);
            }

            continue;
        }

        if let Some(index) = MONTHS.iter().position(|name| lower.starts_with(name)) {
            month = Some(index as u32 + 1);
            continue;
        }

        if ["mon", "tue", "wed", "thu", "fri", "sat", "sun"]
            .iter()
            .any(|name| lower.starts_with(name))
        {
            continue;
        }

        if lower == "gmt" || lower == "utc" || lower == "ut" || lower == "z" {
            continue;
        }

        let zone = lower
            .strip_prefix("gmt")
            .or_else(|| lower.strip_prefix("utc"))
            .unwrap_or(&lower);

        if zone.starts_with('+') || zone.starts_with('-') {
            let negative = zone.starts_with('-');
            let digits: String = zone[1..].chars().filter(|c| *c != ':').collect();

            if !is_ascii_digits(&digits) || digits.len() > 4 {
                return None;
            }

            let value: i64 = digits.parse().ok()?;
            let total = if digits.len() <= 2 {
                value * 60
            } else {
                (value / 100) * 60 + value % 100
            };

            offset_minutes = if negative { -total } else { total };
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
            year = Some(if number < 50 {
                2000 + number as i32
            } else if number < 100 {
                1900 + number as i32
            } else {
                number as i32
            });
        } else {
            return None;
        }
    }

    let date = NaiveDate::from_ymd_opt(year?, month?, day?)?;
    let (hour, minute, second) = time.unwrap_or((0, 0, 0));
    let naive = date.and_hms_opt(hour, minute, second)?;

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
        assert_eq!(read("not a date"), None);
        assert_eq!(read(""), None);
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
