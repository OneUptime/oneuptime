//! The JavaScript built-ins the health rules lean on, kept so their verdicts and
//! words are Node's: `String.prototype.trim`, `Number(value)`, `new Date(text)`,
//! `String(number)`, `Number.prototype.toFixed`, `Math.round`, and
//! `localeCompare` as the rules sort names with it. (`js` holds the parser's.)

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, Serializer};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;

/// Whether JavaScript's `trim` drops `c`: TAB, VT, FF, SP, U+00A0, U+FEFF, the
/// Unicode space separators, LF, CR, U+2028 and U+2029. Unlike Rust's `trim`, it
/// drops U+FEFF and keeps U+0085.
pub fn is_js_white_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// `text.trim()`, as JavaScript trims it.
pub fn trim(text: &str) -> &str {
    text.trim_matches(is_js_white_space)
}

/// JavaScript's `Number(text)`: a decimal (`" 12 "`, `"1e3"`, `".5"`), a `0x`,
/// `0o` or `0b` integer, `Infinity`, 0 for blank text, and NaN for anything else.
pub fn string_to_number(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        return 0.0;
    }
    let bytes = text.as_bytes();
    if bytes.len() > 2 && bytes[0] == b'0' {
        let radix = match bytes[1] {
            b'x' | b'X' => Some(16),
            b'o' | b'O' => Some(8),
            b'b' | b'B' => Some(2),
            _ => None,
        };
        if let Some(radix) = radix {
            return radix_integer(&text[2..], radix);
        }
    }
    match text {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if !is_decimal_literal(text) {
        return f64::NAN;
    }
    text.parse::<f64>().unwrap_or(f64::NAN)
}

/// The digits of a `0x`/`0o`/`0b` literal as a number, NaN when one is not a digit.
fn radix_integer(digits: &str, radix: u32) -> f64 {
    let mut exact: Option<u128> = Some(0);
    let mut approximate = 0.0_f64;
    for c in digits.chars() {
        let Some(digit) = c.to_digit(radix) else {
            return f64::NAN;
        };
        exact = exact
            .and_then(|value| value.checked_mul(u128::from(radix)))
            .and_then(|value| value.checked_add(u128::from(digit)));
        approximate = approximate * f64::from(radix) + f64::from(digit);
    }
    // Exact below 2^128, then rounded once, as JavaScript rounds it.
    exact.map_or(approximate, |value| value as f64)
}

/// ECMAScript's `StrDecimalLiteral` without its `Infinity`: a sign, digits with
/// a point among or before them, and an exponent.
fn is_decimal_literal(text: &str) -> bool {
    let unsigned = text
        .strip_prefix('+')
        .or_else(|| text.strip_prefix('-'))
        .unwrap_or(text);
    let (mantissa, exponent) = match unsigned.find(['e', 'E']) {
        Some(index) => (&unsigned[..index], Some(&unsigned[index + 1..])),
        None => (unsigned, None),
    };
    let (whole, fraction) = match mantissa.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (mantissa, None),
    };
    let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let mantissa_ok = all_digits(whole)
        && fraction.is_none_or(all_digits)
        && (!whole.is_empty() || fraction.is_some_and(|fraction| !fraction.is_empty()));
    let exponent_ok = exponent.is_none_or(|exponent| {
        let digits = exponent
            .strip_prefix('+')
            .or_else(|| exponent.strip_prefix('-'))
            .unwrap_or(exponent);
        !digits.is_empty() && all_digits(digits)
    });
    mantissa_ok && exponent_ok
}

/// `Number(value)` of a JSON value: `null` is 0, a boolean 1 or 0, a text as
/// [`string_to_number`] reads it, a list as the text it joins to, an object NaN.
pub fn value_to_number(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => string_to_number(text),
        Value::Array(_) => string_to_number(&crate::js::to_js_string(value)),
        Value::Object(_) => f64::NAN,
    }
}

/// ECMAScript's TimeClip bound: 100,000,000 days either side of 1970.
const MAX_TIME_MS: i64 = 8_640_000_000_000_000;

/// `new Date(text).getTime()`, in milliseconds; `None` where JavaScript says NaN.
/// Reads ECMAScript's date-time format (`2026-11-01T12:00:00.000Z`, a date alone,
/// an offset, a space for the `T`, digits past the millisecond dropped) and RFC 2822
/// dates; a time with no offset is UTC, as the servers run. V8's other lenient
/// forms (`"Nov 1 2026"`, `"2026/11/01"`) read as no time: Kubernetes writes none.
pub fn date_parse(text: &str) -> Option<i64> {
    parse_iso_date(text)
        .or_else(|| {
            chrono::DateTime::parse_from_rfc2822(text)
                .ok()
                .map(|time| time.timestamp_millis())
        })
        .filter(|time| time.abs() <= MAX_TIME_MS)
}

/// ECMAScript's date-time string format, in milliseconds.
fn parse_iso_date(text: &str) -> Option<i64> {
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
    let field = |rest: &mut &str, low: i64, high: i64| -> Option<Option<i64>> {
        match rest.strip_prefix('-') {
            Some(after) => {
                *rest = after;
                let value = take_digits(rest, 2)?;
                (low..=high).contains(&value).then_some(Some(value))
            }
            None => Some(None),
        }
    };
    let month = field(&mut rest, 1, 12)?;
    let day = match month {
        Some(_) => field(&mut rest, 1, 31)?,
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
                let scale = match kept.len() {
                    1 => 100,
                    2 => 10,
                    _ => 1,
                };
                ms = kept.parse::<i64>().ok()? * scale;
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
    Some(days * 86_400_000 + ms_of_day - offset_minutes * 60_000)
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

/// Days from 1970-01-01 to `year-month-day` in the proleptic Gregorian calendar
/// (Howard Hinnant's algorithm); a day past its month's end carries over.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// The rules' `toTime` of a JSON value: `null`, a missing value and `""` are no
/// time; anything else is `new Date(String(value)).getTime()`, `None` when NaN.
pub fn value_to_time(value: Option<&Value>) -> Option<i64> {
    match value? {
        Value::Null => None,
        Value::String(text) if text.is_empty() => None,
        Value::String(text) => date_parse(text),
        other => date_parse(&crate::js::to_js_string(other)),
    }
}

/// JavaScript's `String(number)` (`Number::toString`, radix 10): the shortest
/// digits that read back as `value` - of two that do, the closer to it, and of two as
/// close the even one (`964595762081444.2`, where Rust's `{:e}` writes `...4.3`) -
/// in full from 1e-6 up to 1e21 and with an exponent (`1e+21`, `1.5e-7`) beyond.
pub fn number_to_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value == 0.0 {
        // Negative zero too.
        return "0".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let sign = if value < 0.0 { "-" } else { "" };
    let magnitude = value.abs();
    // `{:e}` finds how few digits read back as the value; written to that many, the
    // exact value rounds to the nearest, a tie to the even digit.
    let shortest = format!("{magnitude:e}");
    let length = shortest
        .split_once('e')
        .map_or(shortest.len(), |(mantissa, _)| {
            mantissa.chars().filter(char::is_ascii_digit).count()
        });
    let closest = format!("{magnitude:.*e}", length.saturating_sub(1));
    let scientific = if closest.parse::<f64>() == Ok(magnitude) {
        closest
    } else {
        shortest
    };
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let point = exponent.parse::<i64>().unwrap_or(0) + 1;
    let written = if k <= point && point <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(point - k).unwrap_or(0))
        )
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or(0));
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!(
            "0.{}{digits}",
            "0".repeat(usize::try_from(-point).unwrap_or(0))
        )
    } else {
        let exponent_sign = if point > 0 { '+' } else { '-' };
        let exponent = (point - 1).abs();
        match digits.split_at(1) {
            (first, "") => format!("{first}e{exponent_sign}{exponent}"),
            (first, rest) => format!("{first}.{rest}e{exponent_sign}{exponent}"),
        }
    };
    format!("{sign}{written}")
}

/// JavaScript's `value.toFixed(digits)` (`digits` up to 15): rounded on the
/// double's exact value, a half away from zero (`(1.25).toFixed(1)` is `"1.3"`,
/// where Rust's formatting writes `1.2`); `String(value)` from 1e21 up.
pub fn to_fixed(value: f64, digits: u32) -> String {
    let digits = digits.min(15);
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.abs() >= 1e21 {
        return number_to_string(value);
    }
    let magnitude = value.abs();
    let bits = magnitude.to_bits();
    let biased = i64::try_from((bits >> 52) & 0x7ff).unwrap_or(0);
    let fraction = bits & ((1_u64 << 52) - 1);
    let (mantissa, exponent) = if biased == 0 {
        (fraction, -1074_i64)
    } else {
        (fraction | (1_u64 << 52), biased - 1075)
    };
    let scale = 10_u128.pow(digits);
    // n with n / 10^digits closest to the value, the larger of two.
    let n: u128 = if exponent >= 0 {
        // A whole number below 1e21: below 2^70, so times 10^15 still fits.
        (u128::from(mantissa) << exponent) * scale
    } else if exponent <= -104 {
        // Below 2^53 * 10^15 / 2^104 < 1/4: rounds to 0.
        0
    } else {
        let shift = u32::try_from(-exponent).unwrap_or(0);
        let numerator = u128::from(mantissa) * scale;
        let denominator = 1_u128 << shift;
        (2 * numerator + denominator) >> (shift + 1)
    };
    let mut text = n.to_string();
    if digits > 0 {
        let width = usize::try_from(digits).unwrap_or(0) + 1;
        if text.len() < width {
            text = format!("{}{text}", "0".repeat(width - text.len()));
        }
        let point = text.len() - usize::try_from(digits).unwrap_or(0);
        text.insert(point, '.');
    }
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

/// JavaScript's `Math.round`: to the nearest whole number, a half up
/// (`Math.round(-2.5)` is -2), and from -0.5 up to 0 to -0.
pub fn math_round(value: f64) -> f64 {
    let floor = value.floor();
    let rounded = if value - floor >= 0.5 {
        floor + 1.0
    } else {
        floor
    };
    if rounded == 0.0 && value.is_sign_negative() {
        -0.0
    } else {
        rounded
    }
}

/// A number as `JSON.stringify` writes it: `null` when it is not finite, and
/// without a fraction when it has none.
pub fn serialize_number<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    if !value.is_finite() {
        serializer.serialize_none()
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // Exact: within the safe-integer range a whole double is an exact i64.
        serializer.serialize_i64(*value as i64)
    } else {
        serializer.serialize_f64(*value)
    }
}

/// [`serialize_number`] of a number that may be missing (`null`).
pub fn serialize_optional_number<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(value) => serialize_number(value, serializer),
        None => serializer.serialize_none(),
    }
}

/// How `Array.prototype.sort()` orders two strings with no comparer: by their UTF-16
/// code units, which differs from Rust's byte order only past U+FFFF.
pub fn compare_code_units(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `[...texts].sort()`: strings in JavaScript's default order.
pub fn sort_code_units(texts: &mut [String]) {
    texts.sort_by(|a, b| compare_code_units(a, b));
}

/// A key JavaScript lists before an object's other keys: an array index, the canonical
/// decimal of a whole number below 2^32 - 1 ("0", "7", "10"; not "07" or "-1").
pub fn array_index(key: &str) -> Option<u32> {
    let canonical = key == "0" || !key.starts_with('0');
    if !canonical
        || key.is_empty()
        || key.len() > 10
        || !key.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index < 4_294_967_295)
        .and_then(|index| u32::try_from(index).ok())
}

/// A JavaScript object built key by key (`Record<string, V>`): setting a key again keeps
/// its place, and `JSON.stringify` writes the keys in JavaScript's order - the array
/// indices first, by their number, then the others in the order they were first set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsRecord<V> {
    entries: Vec<(String, V)>,
    positions: HashMap<String, usize>,
}

impl<V> Default for JsRecord<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
        }
    }
}

impl<V> JsRecord<V> {
    /// `{}`.
    pub fn new() -> Self {
        Self::default()
    }

    /// `record[key] = value`.
    pub fn set(&mut self, key: &str, value: V) {
        if let Some(entry) = self
            .positions
            .get(key)
            .and_then(|at| self.entries.get_mut(*at))
        {
            entry.1 = value;
            return;
        }
        self.positions.insert(key.to_string(), self.entries.len());
        self.entries.push((key.to_string(), value));
    }

    /// `record[key]`.
    pub fn get(&self, key: &str) -> Option<&V> {
        self.positions
            .get(key)
            .and_then(|at| self.entries.get(*at))
            .map(|(_, value)| value)
    }

    /// How many keys it has.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether it has no key.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// `Object.entries(record)`: its entries in JavaScript's order.
    pub fn entries(&self) -> Vec<(&str, &V)> {
        let mut indexed: Vec<(u32, &str, &V)> = Vec::new();
        let mut named: Vec<(&str, &V)> = Vec::new();
        for (key, value) in &self.entries {
            match array_index(key) {
                Some(index) => indexed.push((index, key.as_str(), value)),
                None => named.push((key.as_str(), value)),
            }
        }
        indexed.sort_by_key(|(index, _, _)| *index);
        indexed
            .into_iter()
            .map(|(_, key, value)| (key, value))
            .chain(named)
            .collect()
    }
}

impl<V> FromIterator<(String, V)> for JsRecord<V> {
    fn from_iter<I: IntoIterator<Item = (String, V)>>(entries: I) -> Self {
        let mut record = Self::new();
        for (key, value) in entries {
            record.set(&key, value);
        }
        record
    }
}

impl<V: Serialize> Serialize for JsRecord<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let entries = self.entries();
        let mut map = serializer.serialize_map(Some(entries.len()))?;
        for (key, value) in entries {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for JsRecord<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecordVisitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for RecordVisitor<V> {
            type Value = JsRecord<V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                // As `JSON.parse` reads one: a key written twice keeps its first place.
                let mut record = JsRecord::new();
                while let Some((key, value)) = access.next_entry::<String, V>()? {
                    record.set(&key, value);
                }
                Ok(record)
            }
        }

        deserializer.deserialize_map(RecordVisitor(PhantomData))
    }
}

/// The ASCII spaces, punctuation and symbols, in the order ICU's root collation
/// sorts them: all of them before the digits, which come before the letters.
const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// One unit of a text as ICU's root collation weighs it at its first strength,
/// with numeric ordering: the variants in the order they sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CollationUnit<'a> {
    /// A space, punctuation mark or symbol of ASCII, by ICU's order of them.
    Variable(usize),
    /// Any other character that is no letter, by code point.
    Symbol(u32),
    /// A run of digits, by its value: fewer digits (leading zeros aside) first,
    /// then digit by digit.
    Number(usize, &'a str),
    /// A letter, its case aside.
    Letter(u32),
}

fn collation_units(text: &str, numeric: bool) -> Vec<CollationUnit<'_>> {
    let mut units = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c.is_ascii_digit() && !numeric {
            // One digit at a time, by its value.
            units.push(CollationUnit::Number(1, &rest[..1]));
            rest = &rest[1..];
            continue;
        }
        if c.is_ascii_digit() {
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let digits = rest[..end].trim_start_matches('0');
            units.push(CollationUnit::Number(digits.len(), digits));
            rest = &rest[end..];
            continue;
        }
        rest = &rest[c.len_utf8()..];
        let variable = u8::try_from(c)
            .ok()
            .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte));
        if let Some(rank) = variable {
            units.push(CollationUnit::Variable(rank));
        } else if c.is_ascii_control() {
            // Control characters weigh nothing.
        } else if c.is_alphabetic() {
            let lower = c.to_lowercase().next().unwrap_or(c);
            units.push(CollationUnit::Letter(u32::from(lower)));
        } else {
            units.push(CollationUnit::Symbol(u32::from(c)));
        }
    }
    units
}

/// `a.localeCompare(b, undefined, { numeric: true, sensitivity: "base" })`, as
/// ICU's root collation orders the names the rules sort: spaces, punctuation and
/// symbols in ICU's order, then numbers by their value (`node-2` before
/// `node-10`), then letters, case aside; `Equal` for texts that differ only in
/// case or in a number's leading zeros. Letters beyond ASCII sort after `z`, by
/// code point, where ICU would sort an accented one with its base letter: object
/// names are ASCII.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    collation_units(a, true).cmp(&collation_units(b, true))
}

/// The case of each letter of a text, uppercase as `true`: ICU's third strength for
/// the letters of ASCII.
fn letter_cases(text: &str) -> Vec<bool> {
    text.chars()
        .filter(|c| c.is_alphabetic())
        .map(char::is_uppercase)
        .collect()
}

/// `a.localeCompare(b)` with no options, as ICU's root collation orders the names the
/// rules sort: spaces, punctuation and symbols in ICU's order, then digits one by one
/// (`ns-10` before `ns-9`), then letters, case aside; of texts equal so, the one whose
/// first letter of another case is lowercase first (`web` before `Web`). Letters beyond
/// ASCII sort after `z`, by code point, where ICU would sort an accented one with its
/// base letter: object names are ASCII.
pub fn locale_compare_default(a: &str, b: &str) -> Ordering {
    collation_units(a, false)
        .cmp(&collation_units(b, false))
        .then_with(|| letter_cases(a).cmp(&letter_cases(b)))
}

/// `a.localeCompare(b, undefined, { numeric: true })`, as ICU's root collation orders the
/// names the rules sort: as [`locale_compare`] (`node-2` before `node-10`, a number's
/// leading zeros aside), then, of texts equal so, the one whose first letter of another
/// case is lowercase first (`web` before `Web`), as [`locale_compare_default`] breaks them.
pub fn locale_compare_numeric(a: &str, b: &str) -> Ordering {
    collation_units(a, true)
        .cmp(&collation_units(b, true))
        .then_with(|| letter_cases(a).cmp(&letter_cases(b)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn trims_as_javascript_trims() {
        assert_eq!(trim("\u{feff} a \u{a0}\n"), "a");
        assert_eq!(trim("\u{85}a"), "\u{85}a");
        assert_eq!(trim("   "), "");
    }

    #[test]
    fn reads_numbers_as_number_does() {
        assert_eq!(string_to_number(" 12 "), 12.0);
        assert_eq!(string_to_number("1e3"), 1000.0);
        assert_eq!(string_to_number(".5"), 0.5);
        assert_eq!(string_to_number("5."), 5.0);
        assert_eq!(string_to_number("+.5"), 0.5);
        assert_eq!(string_to_number("-7"), -7.0);
        assert_eq!(string_to_number("0x1A"), 26.0);
        assert_eq!(string_to_number("0b101"), 5.0);
        assert_eq!(string_to_number("0o17"), 15.0);
        assert_eq!(string_to_number("00012"), 12.0);
        assert_eq!(string_to_number(""), 0.0);
        assert_eq!(string_to_number("  "), 0.0);
        assert_eq!(string_to_number("Infinity"), f64::INFINITY);
        assert_eq!(string_to_number("-Infinity"), f64::NEG_INFINITY);
        for not_a_number in [
            "infinity", "inf", "NaN", "nan", "1e", "e5", ".", "-0x10", "0x", "1_000", "12px",
            "five", "1.2.3", "--1",
        ] {
            assert!(string_to_number(not_a_number).is_nan(), "{not_a_number}");
        }
        assert_eq!(value_to_number(&json!(true)), 1.0);
        assert_eq!(value_to_number(&json!(false)), 0.0);
        assert_eq!(value_to_number(&json!([5])), 5.0);
        assert_eq!(value_to_number(&json!(["7"])), 7.0);
        assert_eq!(value_to_number(&json!([])), 0.0);
        assert!(value_to_number(&json!([1, 2])).is_nan());
        assert!(value_to_number(&json!({})).is_nan());
        assert_eq!(value_to_number(&json!(2.5)), 2.5);
    }

    #[test]
    fn reads_dates_as_new_date_does() {
        let at = |text: &str| date_parse(text);
        assert_eq!(at("2026-11-01T12:00:00.000Z"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01T12:00:00Z"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01T12:00:00.1239Z"), Some(1_793_534_400_123));
        assert_eq!(at("2026-11-01T12:00:00.5Z"), Some(1_793_534_400_500));
        assert_eq!(at("2026-11-01T14:00:00+02:00"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01T14:00:00+0200"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01 12:00:00Z"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01T12:00"), Some(1_793_534_400_000));
        assert_eq!(at("2026-11-01"), Some(1_793_491_200_000));
        assert_eq!(at("2026"), Some(1_767_225_600_000));
        assert_eq!(at("Sun, 01 Nov 2026 12:00:00 GMT"), Some(1_793_534_400_000));
        assert_eq!(at("1970-01-01T00:00:00Z"), Some(0));
        for invalid in [
            "",
            "not a date",
            "2026-13-01",
            "2026-11-01T25:00:00Z",
            "2026-11-01T12:00:00.Z",
            "1700000000000",
        ] {
            assert_eq!(at(invalid), None, "{invalid}");
        }
        assert_eq!(value_to_time(None), None);
        assert_eq!(value_to_time(Some(&json!(null))), None);
        assert_eq!(value_to_time(Some(&json!(""))), None);
        assert_eq!(value_to_time(Some(&json!(true))), None);
        assert_eq!(value_to_time(Some(&json!({}))), None);
        assert_eq!(
            value_to_time(Some(&json!(["2026-11-01T12:00:00Z"]))),
            Some(1_793_534_400_000)
        );
    }

    #[test]
    fn writes_numbers_as_string_does() {
        assert_eq!(number_to_string(3.0), "3");
        assert_eq!(number_to_string(-0.0), "0");
        assert_eq!(number_to_string(2.5), "2.5");
        assert_eq!(number_to_string(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(number_to_string(1e21), "1e+21");
        assert_eq!(
            number_to_string(123_456_789_012_345_680_000.0),
            "123456789012345680000"
        );
        assert_eq!(number_to_string(1e-7), "1e-7");
        assert_eq!(number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(number_to_string(0.000_001), "0.000001");
        assert_eq!(number_to_string(-42.0), "-42");
        assert_eq!(number_to_string(f64::NAN), "NaN");
        assert_eq!(number_to_string(f64::INFINITY), "Infinity");
        // Two shortest spellings as close to the value (each sum is exact): the even
        // one, as V8 writes it.
        assert_eq!(
            number_to_string(964_595_762_081_444.0 + 0.25),
            "964595762081444.2"
        );
        assert_eq!(
            number_to_string(-(1_791_199_423_665.0 + 0.531_25)),
            "-1791199423665.5312"
        );
        assert_eq!(
            number_to_string(-(2.0_f64.powi(-25))),
            "-2.9802322387695312e-8"
        );
        assert_eq!(number_to_string(123_456.789), "123456.789");
    }

    #[test]
    fn fixes_decimals_as_to_fixed_does() {
        assert_eq!(to_fixed(1.25, 1), "1.3");
        assert_eq!(to_fixed(0.5, 0), "1");
        assert_eq!(to_fixed(2.5, 0), "3");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(1.45, 1), "1.4");
        assert_eq!(to_fixed(36.2, 1), "36.2");
        assert_eq!(to_fixed(4.882_812_5, 1), "4.9");
        assert_eq!(to_fixed(1_023.990_234_375, 1), "1024.0");
        assert_eq!(to_fixed(50.0, 1), "50.0");
        assert_eq!(to_fixed(0.04, 1), "0.0");
        assert_eq!(to_fixed(-0.04, 1), "-0.0");
        assert_eq!(to_fixed(-0.0, 1), "0.0");
        assert_eq!(to_fixed(-1.25, 1), "-1.3");
        assert_eq!(to_fixed(5e-324, 1), "0.0");
        assert_eq!(to_fixed(1e21, 1), "1e+21");
        assert_eq!(to_fixed(123_456.0, 0), "123456");
        assert_eq!(to_fixed(f64::NAN, 1), "NaN");
    }

    #[test]
    fn rounds_as_math_round_does() {
        assert_eq!(math_round(2.5), 3.0);
        assert_eq!(math_round(-2.5), -2.0);
        assert_eq!(math_round(0.499_999_999_999_999_94), 0.0);
        assert_eq!(math_round(7.4), 7.0);
        assert!(math_round(f64::NAN).is_nan());
        // -0.5 up to 0 rounds to -0, as V8's does.
        for negative in [-0.5, -0.4, -1e-300, -0.0] {
            assert!(math_round(negative).is_sign_negative(), "{negative}");
            assert_eq!(math_round(negative), 0.0);
        }
        assert!(math_round(0.4).is_sign_positive());
        assert_eq!(math_round(-0.500_000_000_000_000_1), -1.0);
    }

    #[test]
    fn writes_numbers_into_json_as_json_stringify_does() {
        #[derive(serde::Serialize)]
        struct Numbers {
            #[serde(serialize_with = "serialize_number")]
            whole: f64,
            #[serde(serialize_with = "serialize_number")]
            half: f64,
            #[serde(serialize_with = "serialize_number")]
            nan: f64,
            #[serde(serialize_with = "serialize_optional_number")]
            none: Option<f64>,
        }
        let numbers = Numbers {
            whole: 3.0,
            half: 2.5,
            nan: f64::NAN,
            none: None,
        };
        assert_eq!(
            serde_json::to_value(&numbers).unwrap_or_default(),
            json!({ "whole": 3, "half": 2.5, "nan": null, "none": null })
        );
    }

    #[test]
    fn sorts_names_as_locale_compare_numeric_base_does() {
        assert_eq!(locale_compare("node-2", "node-10"), Ordering::Less);
        assert_eq!(locale_compare("node-10", "node-9"), Ordering::Greater);
        assert_eq!(locale_compare("web-01", "web-1"), Ordering::Equal);
        assert_eq!(locale_compare("Web", "web"), Ordering::Equal);
        assert_eq!(locale_compare("a", "a-"), Ordering::Less);
        assert_eq!(locale_compare("a-b", "a.b"), Ordering::Less);
        assert_eq!(locale_compare("a_b", "a-b"), Ordering::Less);
        assert_eq!(locale_compare("a.b", "a0"), Ordering::Less);
        assert_eq!(locale_compare("a9", "ab"), Ordering::Less);
        assert_eq!(locale_compare("a1b", "a10"), Ordering::Less);
        assert_eq!(locale_compare("", "a"), Ordering::Less);
        assert_eq!(
            locale_compare("invoice-run-28845600", "invoice-run-28844160"),
            Ordering::Greater
        );
        assert_eq!(locale_compare("a\u{1}b", "ab"), Ordering::Equal);
    }

    #[test]
    fn sorts_names_as_locale_compare_with_no_options_does() {
        // As V8 sorted them with `(a, b) => a.localeCompare(b)`.
        let mut names = vec![
            "ns-10",
            "ns-9",
            "Web",
            "web",
            "a-b",
            "a.b",
            "a_b",
            "a1",
            "ab",
            "aB",
            "Ab",
            "a",
            "A",
            "a b",
            "kube-system",
            "kube_system",
            "default",
        ];
        names.sort_by(|a, b| locale_compare_default(a, b));
        assert_eq!(
            names,
            [
                "a",
                "A",
                "a b",
                "a_b",
                "a-b",
                "a.b",
                "a1",
                "ab",
                "aB",
                "Ab",
                "default",
                "kube_system",
                "kube-system",
                "ns-10",
                "ns-9",
                "web",
                "Web",
            ]
        );
        assert_eq!(locale_compare_default("web", "web"), Ordering::Equal);
        assert_eq!(
            locale_compare_default("2026-11-19T12:00:00.000Z", "2026-11-19T11:59:59.999Z"),
            Ordering::Greater
        );
    }

    #[test]
    fn sorts_names_as_locale_compare_numeric_does() {
        // As Node 26 (ICU, en-US) answered `a.localeCompare(b, undefined, { numeric: true })`.
        for (a, b, node) in [
            ("a01", "a1", Ordering::Equal),
            ("a1", "A1", Ordering::Less),
            ("A1", "a1", Ordering::Greater),
            ("m1.small", "m1.large", Ordering::Greater),
            ("m1.10", "m1.9", Ordering::Greater),
            ("az10", "az9", Ordering::Greater),
            ("a-b", "a_b", Ordering::Greater),
            ("a_b", "ab", Ordering::Less),
            ("a b", "a-b", Ordering::Less),
            ("", "", Ordering::Equal),
            ("", "a", Ordering::Less),
            ("a", "a ", Ordering::Less),
            ("a2b", "a02b", Ordering::Equal),
            ("web", "Web", Ordering::Less),
            ("a.b", "a,b", Ordering::Greater),
            ("1a", "a1", Ordering::Less),
            ("E", "e", Ordering::Greater),
            ("10", "9", Ordering::Greater),
            ("010", "10", Ordering::Equal),
            ("Z", "a", Ordering::Greater),
            ("1.5", "1.10", Ordering::Less),
        ] {
            assert_eq!(locale_compare_numeric(a, b), node, "{a:?} {b:?}");
        }
    }

    #[test]
    fn sorts_as_the_default_sort_does_by_utf16_code_units() {
        // U+FF5E is one unit, U+1F600 two starting 0xD83D: JavaScript puts the emoji first.
        assert_eq!(compare_code_units("\u{1F600}", "\u{FF5E}"), Ordering::Less);
        assert_eq!(compare_code_units("b", "a"), Ordering::Greater);
        let mut texts = vec!["web".to_string(), "Web".to_string(), "api".to_string()];
        sort_code_units(&mut texts);
        assert_eq!(texts, ["Web", "api", "web"]);
    }
}
