//! What a database driver hands the diagnostics, read the way Node's agent read it: the plain
//! JavaScript values pg, mysql2, ioredis and the mongodb driver (through relaxed Extended JSON)
//! answered with. Numbers are JavaScript numbers, an object keeps its keys in JavaScript's order,
//! and text is measured and cut in UTF-16 code units, as `String.prototype.length` and `slice`
//! measure it - so a table is padded, a cell cut and a document printed exactly as Node did.

use std::cmp::Ordering;
use std::fmt::Write as _;

/// One value: what `typeof` and `Array.isArray` would tell apart.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    /// `null` (an absent value reads as one too).
    Null,
    Bool(bool),
    /// A JavaScript number.
    Num(f64),
    Str(String),
    Arr(Vec<Val>),
    Obj(Obj),
}

/// A plain object: its own keys, in JavaScript's order - integer keys first, ascending, then
/// the others in the order they were added.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Obj {
    entries: Vec<(String, Val)>,
}

/// Whether `key` is an array index, which JavaScript lists before every other key.
fn is_array_index(key: &str) -> Option<u32> {
    if key == "0" {
        return Some(0);
    }
    if key.is_empty() || key.starts_with('0') || !key.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

impl Obj {
    pub fn new() -> Self {
        Self::default()
    }

    /// The value under `key`, or `None` (JavaScript's `undefined`).
    pub fn get(&self, key: &str) -> Option<&Val> {
        self.entries
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The value under `key`, `null` when there is none (`row[key]` read for a cell).
    pub fn at(&self, key: &str) -> Val {
        self.get(key).cloned().unwrap_or(Val::Null)
    }

    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// `object[key] = value`: an existing key keeps its place.
    pub fn insert(&mut self, key: impl Into<String>, value: Val) {
        let key = key.into();
        if let Some(entry) = self.entries.iter_mut().find(|(name, _)| *name == key) {
            entry.1 = value;
            return;
        }
        match is_array_index(&key) {
            Some(index) => {
                let at = self
                    .entries
                    .iter()
                    .position(|(name, _)| is_array_index(name).is_none_or(|other| other > index))
                    .unwrap_or(self.entries.len());
                self.entries.insert(at, (key, value));
            }
            None => self.entries.push((key, value)),
        }
    }

    /// The object with `key` set: `{ ...row, key: value }`.
    pub fn with(mut self, key: impl Into<String>, value: Val) -> Self {
        self.insert(key, value);
        self
    }

    /// `Object.entries`.
    pub fn entries(&self) -> &[(String, Val)] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The object at `key`, or an empty one (`objectAt`).
    pub fn object_at(&self, key: &str) -> Obj {
        match self.get(key) {
            Some(Val::Obj(object)) => object.clone(),
            _ => Obj::new(),
        }
    }
}

impl FromIterator<(String, Val)> for Obj {
    fn from_iter<T: IntoIterator<Item = (String, Val)>>(iter: T) -> Self {
        let mut object = Obj::new();
        for (key, value) in iter {
            object.insert(key, value);
        }
        object
    }
}

impl From<&str> for Val {
    fn from(text: &str) -> Self {
        Val::Str(text.to_string())
    }
}

impl From<String> for Val {
    fn from(text: String) -> Self {
        Val::Str(text)
    }
}

impl From<bool> for Val {
    fn from(flag: bool) -> Self {
        Val::Bool(flag)
    }
}

impl From<f64> for Val {
    fn from(number: f64) -> Self {
        Val::Num(number)
    }
}

impl From<u64> for Val {
    fn from(number: u64) -> Self {
        Val::Num(number as f64)
    }
}

impl From<i64> for Val {
    fn from(number: i64) -> Self {
        Val::Num(number as f64)
    }
}

impl From<Option<String>> for Val {
    fn from(text: Option<String>) -> Self {
        text.map_or(Val::Null, Val::Str)
    }
}

impl From<Obj> for Val {
    fn from(object: Obj) -> Self {
        Val::Obj(object)
    }
}

impl Val {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Val::Str(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Obj> {
        match self {
            Val::Obj(object) => Some(object),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Val]> {
        match self {
            Val::Arr(items) => Some(items),
            _ => None,
        }
    }

    /// `value === true`.
    pub fn is_true(&self) -> bool {
        matches!(self, Val::Bool(true))
    }

    /// JavaScript's truthiness.
    pub fn is_truthy(&self) -> bool {
        match self {
            Val::Null => false,
            Val::Bool(flag) => *flag,
            Val::Num(number) => *number != 0.0 && !number.is_nan(),
            Val::Str(text) => !text.is_empty(),
            Val::Arr(_) | Val::Obj(_) => true,
        }
    }

    /// `valueToText`: text as it is, numbers as JavaScript writes them, objects as compact JSON.
    pub fn text(&self) -> String {
        match self {
            Val::Null => String::new(),
            Val::Str(text) => text.clone(),
            Val::Num(number) => js_number_text(*number),
            Val::Bool(flag) => flag.to_string(),
            Val::Arr(_) | Val::Obj(_) => js_json(self, None),
        }
    }

    /// `String(value)`, as a message quotes a value: `null` for null.
    pub fn js_string(&self) -> String {
        match self {
            Val::Null => "null".to_string(),
            Val::Arr(items) => items
                .iter()
                .map(|item| match item {
                    Val::Null => String::new(),
                    other => other.js_string(),
                })
                .collect::<Vec<_>>()
                .join(","),
            Val::Obj(_) => "[object Object]".to_string(),
            other => other.text(),
        }
    }
}

/// `toNumber`: a number from a driver value (numbers and numeric text), or `None`.
pub fn to_number(value: &Val) -> Option<f64> {
    match value {
        Val::Num(number) => number.is_finite().then_some(*number),
        Val::Str(text) if !ou_database_agent::js::js_trim(text).is_empty() => {
            let parsed = ou_database_agent::js::js_string_to_number(text);
            parsed.is_finite().then_some(parsed)
        }
        _ => None,
    }
}

/// `toNumber` of an optional value (`undefined` is no number).
pub fn to_number_of(value: Option<&Val>) -> Option<f64> {
    value.and_then(to_number)
}

/// `String(number)`: the shortest digits that read back as `value`, in decimal from 1e-6 up
/// to 1e21, else with an exponent (`1e+21`, `1.5e-7`).
pub fn js_number_text(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if value == 0.0 {
        return "0".to_string();
    }
    if value < 0.0 {
        return format!("-{}", js_number_text(-value));
    }
    // Rust's `{:e}` writes the same shortest digits: "1.5e-7", "1e21".
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(usize::try_from(n).unwrap_or(0));
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let sign = if n - 1 < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{rest}e{sign}{}", (n - 1).abs())
    }
}

/// `number.toFixed(digits)` for a number below 1e21: the exact value rounded to `digits`
/// places, a tie going up (`(0.25).toFixed(1)` is `0.3`).
pub fn js_to_fixed(value: f64, digits: usize) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return js_number_text(value);
    }
    let negative = value < 0.0;
    // Every double this sees has an exact decimal expansion well within 80 places.
    let exact = format!("{:.80}", value.abs());
    let (whole, fraction) = exact.split_once('.').unwrap_or((&exact, ""));
    let mut kept: Vec<u8> = whole
        .bytes()
        .chain(fraction.bytes().take(digits))
        .map(|b| b - b'0')
        .collect();
    let rest = fraction.as_bytes().get(digits..).unwrap_or_default();
    if rest.first().is_some_and(|first| *first >= b'5') {
        let mut at = kept.len();
        loop {
            if at == 0 {
                kept.insert(0, 1);
                break;
            }
            at -= 1;
            if let Some(digit) = kept.get_mut(at) {
                if *digit == 9 {
                    *digit = 0;
                } else {
                    *digit += 1;
                    break;
                }
            }
        }
    }
    let whole_len = kept.len() - digits;
    let mut text: String = kept[..whole_len]
        .iter()
        .map(|d| char::from(b'0' + d))
        .collect();
    if digits > 0 {
        text.push('.');
        text.extend(kept[whole_len..].iter().map(|d| char::from(b'0' + d)));
    }
    let is_zero = kept.iter().all(|digit| *digit == 0);
    if negative && !is_zero {
        format!("-{text}")
    } else {
        text
    }
}

/// `Math.round`: half up, toward positive infinity.
pub fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `JSON.stringify(value, null, indent)`.
pub fn js_json(value: &Val, indent: Option<usize>) -> String {
    let mut out = String::new();
    write_json(&mut out, value, indent, 0);
    out
}

fn write_json_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c < '\u{20}' => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_json(out: &mut String, value: &Val, indent: Option<usize>, depth: usize) {
    let newline = |out: &mut String, depth: usize| {
        if let Some(width) = indent.filter(|width| *width > 0) {
            out.push('\n');
            out.push_str(&" ".repeat(width * depth));
        }
    };
    match value {
        Val::Null => out.push_str("null"),
        Val::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        Val::Num(number) => {
            if number.is_finite() {
                out.push_str(&js_number_text(*number));
            } else {
                out.push_str("null");
            }
        }
        Val::Str(text) => write_json_string(out, text),
        Val::Arr(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_json(out, item, indent, depth + 1);
            }
            newline(out, depth);
            out.push(']');
        }
        Val::Obj(object) => {
            if object.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (index, (key, item)) in object.entries().iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                newline(out, depth + 1);
                write_json_string(out, key);
                out.push(':');
                if indent.is_some_and(|width| width > 0) {
                    out.push(' ');
                }
                write_json(out, item, indent, depth + 1);
            }
            newline(out, depth);
            out.push('}');
        }
    }
}

/// `text.length`.
pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// `text.slice(0, max)`, never splitting a character.
pub fn utf16_prefix(text: &str, max: usize) -> &str {
    ou_database_agent::js::utf16_prefix(text, max)
}

/// `text.padEnd(width)`.
pub fn pad_end(text: &str, width: usize) -> String {
    let length = utf16_len(text);
    if length >= width {
        return text.to_string();
    }
    format!("{text}{}", " ".repeat(width - length))
}

/// Whitespace as JavaScript's `\s` and `trim` know it.
pub fn is_js_space(c: char) -> bool {
    ou_database_agent::js::is_js_white_space(c)
}

/// `text.trimEnd()`.
pub fn js_trim_end(text: &str) -> &str {
    text.trim_end_matches(is_js_space)
}

/// `text.trim()`.
pub fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// `a < b` for two strings, as JavaScript compares them: by UTF-16 code unit (`Array.sort`).
pub fn js_string_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `a.localeCompare(b)`.
pub fn locale_compare(a: &str, b: &str) -> Ordering {
    ou_database_agent::js::locale_compare(a, b)
}

/// `new Date(ms).toISOString()`, or `None` past what a JavaScript date holds.
pub fn iso_from_millis(ms: f64) -> Option<String> {
    if !ms.is_finite() || ms.abs() > 8.64e15 {
        return None;
    }
    let whole = ms.trunc() as i64;
    let at = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(whole)?;
    Some(iso_text(&at))
}

/// A UTC time as `Date.prototype.toISOString` writes it.
pub fn iso_text(at: &chrono::DateTime<chrono::Utc>) -> String {
    use chrono::Datelike;
    let year = at.year();
    let formatted = at.format("%m-%dT%H:%M:%S%.3fZ").to_string();
    if (0..=9999).contains(&year) {
        format!("{year:04}-{formatted}")
    } else if year < 0 {
        format!("-{:06}-{formatted}", -i64::from(year))
    } else {
        format!("+{year:06}-{formatted}")
    }
}

/// `Date.parse` of an ISO 8601 text, in milliseconds.
pub fn millis_from_iso(text: &str) -> Option<f64> {
    ou_database_agent::rows::js_date_parse(text).map(|ms| ms as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_and_text_read_as_javascript_writes_them() {
        assert_eq!(js_number_text(0.1), "0.1");
        assert_eq!(js_number_text(100.0), "100");
        assert_eq!(js_number_text(1e21), "1e+21");
        assert_eq!(js_number_text(1.5e-7), "1.5e-7");
        assert_eq!(js_number_text(-0.0), "0");
        assert_eq!(js_number_text(123456789012.0), "123456789012");
        // A tie goes up, as Number.prototype.toFixed rounds.
        assert_eq!(js_to_fixed(1.25, 1), "1.3");
        assert_eq!(js_to_fixed(1.24, 1), "1.2");
        assert_eq!(js_to_fixed(0.0005, 3), "0.001");
        assert_eq!(js_to_fixed(9.96, 1), "10.0");
        assert_eq!(js_to_fixed(2.0, 3), "2.000");
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
    }

    #[test]
    fn an_object_keeps_its_keys_in_javascripts_order() {
        let mut object = Obj::new();
        object.insert("b", Val::Num(1.0));
        object.insert("10", Val::Num(2.0));
        object.insert("a", Val::Num(3.0));
        object.insert("2", Val::Num(4.0));
        object.insert("b", Val::Num(5.0));
        let keys: Vec<&str> = object.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["2", "10", "b", "a"]);
        assert_eq!(object.get("b"), Some(&Val::Num(5.0)));
        assert_eq!(
            js_json(&Val::Obj(object.clone()), None),
            r#"{"2":4,"10":2,"b":5,"a":3}"#
        );
        assert_eq!(
            js_json(
                &Val::Obj(Obj::new().with("x", Val::Arr(vec![Val::Num(1.0), Val::Null]))),
                Some(2)
            ),
            "{\n  \"x\": [\n    1,\n    null\n  ]\n}"
        );
        assert_eq!(
            js_json(&Val::Str("a\"\u{1}\n".into()), None),
            r#""a\"\u0001\n""#
        );
    }

    #[test]
    fn dates_are_written_as_to_iso_string_writes_them() {
        assert_eq!(
            iso_from_millis(1_700_000_000_123.0).as_deref(),
            Some("2023-11-14T22:13:20.123Z")
        );
        assert_eq!(
            millis_from_iso("2023-11-14T22:13:20.123Z"),
            Some(1_700_000_000_123.0)
        );
        assert_eq!(utf16_len("a\u{1f600}"), 3);
        assert_eq!(pad_end("ab", 4), "ab  ");
        assert_eq!(js_trim_end("a \u{feff}\n"), "a");
        assert_eq!(to_number(&Val::Str(" 12 ".into())), Some(12.0));
        assert_eq!(to_number(&Val::Str("".into())), None);
        assert_eq!(to_number(&Val::Bool(true)), None);
    }
}
