//! JSON as JavaScript reads and writes it, for [`crate::redact_error_body`]: `JSON.parse`'s
//! grammar, an object's members in the order JavaScript keeps them (array indexes first, in
//! numeric order, then the other keys as they came, a repeated key keeping its first place and
//! its last value), numbers as doubles, and `JSON.stringify`'s text.
//!
//! An unpaired surrogate (`"\ud800"`) cannot be held in a Rust string: it is held as two
//! characters of plane 16 ([`MARK`], then one of the private use area), which every rule reads
//! as it reads the surrogate, a character that is no letter, digit, space or quote, and it is
//! written back as the escape it came as. A [`MARK`] the text holds is held doubled.
//!
//! The reader keeps its own stack, so a body nested a million deep is read as JavaScript reads
//! it; what lies deeper than [`crate::MAX_DEPTH`] is checked and dropped, as the walk replaces
//! it with [`crate::TRUNCATED`] anyway.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use crate::{is_sensitive_key_for, redact_log_string, CodeValue, MAX_DEPTH, REDACTED, TRUNCATED};

/// The key an object assigned to drops (`__proto__` sets its prototype instead).
pub(crate) const PROTO_KEY: &str = "__proto__";

/// What an unpaired surrogate `0xD800 + n` is held as, after [`MARK`]: `U+10F000 + n`.
const SURROGATE_BASE: u32 = 0x10_F000;

/// What a held surrogate starts with (a noncharacter); the character itself is held doubled.
const MARK: char = '\u{10FFFF}';

/// A JSON value as JavaScript holds one.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum JsValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsValue>),
    /// The members, in JavaScript's order.
    Object(Vec<(String, JsValue)>),
    /// An object or array deeper than the walk reads: [`TRUNCATED`].
    Truncated,
}

/// An object's members as they are read.
#[derive(Debug, Default)]
struct Members {
    /// Array-index keys, in numeric order.
    indexed: BTreeMap<u32, (String, JsValue)>,
    /// The other keys, in the order they came.
    named: Vec<(String, JsValue)>,
    /// Where each of the other keys is in `named`.
    positions: HashMap<String, usize>,
}

impl Members {
    fn insert(&mut self, key: String, value: JsValue) {
        if let Some(index) = array_index(&key) {
            match self.indexed.entry(index) {
                Entry::Occupied(mut member) => member.get_mut().1 = value,
                Entry::Vacant(slot) => {
                    slot.insert((key, value));
                }
            }
        } else if let Some(&position) = self.positions.get(&key) {
            self.named[position].1 = value;
        } else {
            self.positions.insert(key.clone(), self.named.len());
            self.named.push((key, value));
        }
    }

    fn into_value(self) -> JsValue {
        let mut members: Vec<(String, JsValue)> = self.indexed.into_values().collect();
        members.extend(self.named);
        JsValue::Object(members)
    }
}

/// The number a key names when it is an array index: `0`, or digits without a leading zero,
/// below 2^32 - 1.
fn array_index(key: &str) -> Option<u32> {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 || !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|n| *n < u64::from(u32::MAX))
        .and_then(|n| u32::try_from(n).ok())
}

/// A container being read.
#[derive(Debug)]
enum Frame {
    /// An array: its items, or `None` when it lies deeper than the walk reads.
    Array(Option<Vec<JsValue>>),
    /// An object: its members and the key whose value comes next, or `None` when deep.
    Object(Option<Members>, Option<String>),
}

/// The reader of one text.
struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn skip_space(&mut self) {
        while let Some(b' ' | b'\t' | b'\n' | b'\r') = self.bytes.get(self.at) {
            self.at += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        if self.peek() == Some(byte) {
            self.at += 1;
            true
        } else {
            false
        }
    }

    fn literal(&mut self, word: &str) -> Option<()> {
        if self.text[self.at..].starts_with(word) {
            self.at += word.len();
            Some(())
        } else {
            None
        }
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.at += 1;
        }
        self.at - start
    }

    fn number(&mut self) -> Option<f64> {
        let start = self.at;
        self.eat(b'-');
        match self.peek() {
            Some(b'0') => self.at += 1,
            Some(b'1'..=b'9') => {
                self.digits();
            }
            _ => return None,
        }
        if self.eat(b'.') && self.digits() == 0 {
            return None;
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if self.digits() == 0 {
                return None;
            }
        }
        self.text[start..self.at].parse::<f64>().ok()
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.at..self.at + 4)?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        self.at += 4;
        u32::from_str_radix(digits, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        // The opening quote is read.
        let mut text = String::new();
        loop {
            let rest = &self.text[self.at..];
            let plain = rest
                .find(|c: char| c == '"' || c == '\\' || u32::from(c) < 0x20)
                .unwrap_or(rest.len());
            let run = &rest[..plain];
            if run.contains(MARK) {
                run.chars().for_each(|c| push_char(&mut text, c));
            } else {
                text.push_str(run);
            }
            self.at += plain;
            match self.peek()? {
                b'"' => {
                    self.at += 1;
                    return Some(text);
                }
                b'\\' => {
                    self.at += 1;
                    let escape = self.peek()?;
                    self.at += 1;
                    match escape {
                        b'"' => text.push('"'),
                        b'\\' => text.push('\\'),
                        b'/' => text.push('/'),
                        b'b' => text.push('\u{8}'),
                        b'f' => text.push('\u{c}'),
                        b'n' => text.push('\n'),
                        b'r' => text.push('\r'),
                        b't' => text.push('\t'),
                        b'u' => self.unicode_escape(&mut text)?,
                        _ => return None,
                    }
                }
                // A control character JSON.parse refuses.
                _ => return None,
            }
        }
    }

    /// `\uXXXX`, and the low half after it when it is a high surrogate.
    fn unicode_escape(&mut self, text: &mut String) -> Option<()> {
        let unit = self.hex4()?;
        if (0xD800..0xDC00).contains(&unit) && self.text[self.at..].starts_with("\\u") {
            let save = self.at;
            self.at += 2;
            match self.hex4() {
                Some(low) if (0xDC00..0xE000).contains(&low) => {
                    let code = 0x1_0000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                    push_char(text, char::from_u32(code)?);
                    return Some(());
                }
                _ => self.at = save,
            }
        }
        if (0xD800..0xE000).contains(&unit) {
            text.push(MARK);
            text.push(char::from_u32(SURROGATE_BASE + (unit - 0xD800))?);
        } else {
            push_char(text, char::from_u32(unit)?);
        }
        Some(())
    }
}

/// A character of the text as it is held: [`MARK`] doubled.
fn push_char(text: &mut String, c: char) {
    if c == MARK {
        text.push(MARK);
    }
    text.push(c);
}

/// Whether `c` is what a held surrogate is held as, after [`MARK`].
fn is_held_surrogate(c: char) -> bool {
    (SURROGATE_BASE..SURROGATE_BASE + 0x800).contains(&u32::from(c))
}

/// What a scalar or a container's opening reads as.
enum Read {
    Value(JsValue),
    Open(Frame),
}

/// `JSON.parse(text)`, or `None` where it throws.
pub(crate) fn parse(text: &str) -> Option<JsValue> {
    let mut reader = Reader {
        text,
        bytes: text.as_bytes(),
        at: 0,
    };
    let mut stack: Vec<Frame> = Vec::new();

    let done = 'value: loop {
        reader.skip_space();
        let keep = stack.len() < MAX_DEPTH;
        let read = match reader.peek()? {
            b'{' => {
                reader.at += 1;
                Read::Open(Frame::Object(keep.then(Members::default), None))
            }
            b'[' => {
                reader.at += 1;
                Read::Open(Frame::Array(keep.then(Vec::new)))
            }
            b'"' => {
                reader.at += 1;
                Read::Value(JsValue::String(reader.string()?))
            }
            b't' => reader
                .literal("true")
                .map(|()| Read::Value(JsValue::Bool(true)))?,
            b'f' => reader
                .literal("false")
                .map(|()| Read::Value(JsValue::Bool(false)))?,
            b'n' => reader
                .literal("null")
                .map(|()| Read::Value(JsValue::Null))?,
            _ => Read::Value(JsValue::Number(reader.number()?)),
        };

        let mut value = match read {
            Read::Open(frame) => {
                reader.skip_space();
                let empty = match frame {
                    Frame::Array(_) => reader.eat(b']'),
                    Frame::Object(..) => reader.eat(b'}'),
                };
                if !empty {
                    let mut frame = frame;
                    if let Frame::Object(_, ref mut pending) = frame {
                        *pending = Some(read_key(&mut reader)?);
                    }
                    stack.push(frame);
                    continue 'value;
                }
                close(frame)
            }
            Read::Value(value) => value,
        };

        // Hand the value to the containers it closes, one after another.
        loop {
            let Some(frame) = stack.last_mut() else {
                break 'value value;
            };
            match frame {
                Frame::Array(items) => {
                    if let Some(items) = items {
                        items.push(value);
                    }
                }
                Frame::Object(members, pending) => {
                    let key = pending.take().unwrap_or_default();
                    if let Some(members) = members {
                        members.insert(key, value);
                    }
                }
            }
            reader.skip_space();
            if reader.eat(b',') {
                if let Some(Frame::Object(_, pending)) = stack.last_mut() {
                    *pending = Some(read_key(&mut reader)?);
                }
                continue 'value;
            }
            let closed = match stack.last() {
                Some(Frame::Array(_)) => reader.eat(b']'),
                _ => reader.eat(b'}'),
            };
            if !closed {
                return None;
            }
            value = close(stack.pop()?);
        }
    };

    reader.skip_space();
    if reader.at != reader.bytes.len() {
        return None;
    }
    Some(done)
}

/// An object's next key and the colon after it.
fn read_key(reader: &mut Reader<'_>) -> Option<String> {
    reader.skip_space();
    if !reader.eat(b'"') {
        return None;
    }
    let key = reader.string()?;
    reader.skip_space();
    reader.eat(b':').then_some(key)
}

/// The value a container read whole is.
fn close(frame: Frame) -> JsValue {
    match frame {
        Frame::Array(Some(items)) => JsValue::Array(items),
        Frame::Object(Some(members), _) => members.into_value(),
        Frame::Array(None) | Frame::Object(None, _) => JsValue::Truncated,
    }
}

/// `redactLogValue`'s walk of a value `JSON.parse` gave.
pub(crate) fn redact(value: &JsValue, depth: usize) -> JsValue {
    match value {
        JsValue::Null | JsValue::Bool(_) | JsValue::Number(_) => value.clone(),
        JsValue::String(text) => JsValue::String(redact_log_string(text)),
        _ if depth >= MAX_DEPTH => JsValue::String(TRUNCATED.to_string()),
        JsValue::Truncated => JsValue::String(TRUNCATED.to_string()),
        JsValue::Array(items) => {
            JsValue::Array(items.iter().map(|item| redact(item, depth + 1)).collect())
        }
        JsValue::Object(members) => JsValue::Object(
            members
                .iter()
                .filter(|(key, _)| key != PROTO_KEY)
                .map(|(key, member)| {
                    let kept = if is_sensitive_key_for(key, code_value(member)) {
                        JsValue::String(REDACTED.to_string())
                    } else {
                        redact(member, depth + 1)
                    };
                    (key.clone(), kept)
                })
                .collect(),
        ),
    }
}

/// A member's value as the key rules read it. `1e400` reads as Infinity, a number.
fn code_value(value: &JsValue) -> CodeValue<'_> {
    match value {
        JsValue::Number(n) => CodeValue::Number(*n),
        JsValue::String(text) => CodeValue::Text(text),
        _ => CodeValue::Other,
    }
}

/// `JSON.stringify(value)`.
pub(crate) fn stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &JsValue) {
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsValue::Number(n) if n.is_finite() => out.push_str(&number_text(*n)),
        JsValue::Number(_) => out.push_str("null"),
        JsValue::String(text) => write_string(out, text),
        JsValue::Truncated => write_string(out, TRUNCATED),
        JsValue::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_value(out, item);
            }
            out.push(']');
        }
        JsValue::Object(members) => {
            out.push('{');
            for (index, (key, member)) in members.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_string(out, key);
                out.push(':');
                write_value(out, member);
            }
            out.push('}');
        }
    }
}

/// A string as `JSON.stringify` quotes it.
fn write_string(out: &mut String, text: &str) {
    out.push('"');
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            MARK => {
                if let Some(held) = chars.next_if(|next| is_held_surrogate(*next)) {
                    let unit = u32::from(held) - SURROGATE_BASE + 0xD800;
                    let _ = write!(out, "\\u{unit:04x}");
                } else {
                    // The character itself, held doubled.
                    chars.next_if_eq(&MARK);
                    out.push(MARK);
                }
            }
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// JavaScript's `Number::toString(n)` of a finite `n`: the shortest digits that read back as
/// `n`, written out in full from 1e-7 up to 1e21 and with an exponent beyond.
pub(crate) fn number_text(n: f64) -> String {
    if n == 0.0 {
        // -0 too.
        return "0".to_string();
    }
    let sign = if n < 0.0 { "-" } else { "" };
    let scientific = format!("{:e}", n.abs());
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    let mut digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let exponent = exponent.parse::<i64>().unwrap_or(0);
    // Halfway between the two shortest forms, JavaScript takes the even one.
    if let Some((exact, exact_exponent)) = exact_decimal(n.abs()) {
        if exact_exponent == exponent && exact.len() == digits.len() + 1 && exact.ends_with('5') {
            let below = &exact[..digits.len()];
            let even = below
                .bytes()
                .last()
                .is_some_and(|digit| (digit - b'0').is_multiple_of(2));
            digits = if even {
                below.to_string()
            } else {
                // The digit below is odd, so not 9: adding one carries nowhere.
                let mut above = below.as_bytes().to_vec();
                above.iter_mut().rev().take(1).for_each(|last| *last += 1);
                String::from_utf8_lossy(&above).into_owned()
            };
        }
    }
    let k = digits.len() as i64;
    let point = exponent + 1;
    let written = if k <= point && point <= 21 {
        format!("{digits}{}", "0".repeat((point - k) as usize))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(point as usize);
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", "0".repeat((-point) as usize))
    } else {
        let exponent_sign = if point > 0 { '+' } else { '-' };
        let power = (point - 1).abs();
        match digits.split_at(1) {
            (first, "") => format!("{first}e{exponent_sign}{power}"),
            (first, rest) => format!("{first}.{rest}e{exponent_sign}{power}"),
        }
    };
    format!("{sign}{written}")
}

/// The exact decimal value of a positive finite `n`, as its significant digits and the
/// exponent of the first, when they fit in 128 bits. Only such a double can lie halfway
/// between two shortest forms.
fn exact_decimal(n: f64) -> Option<(String, i64)> {
    let bits = n.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i64;
    let fraction = bits & ((1 << 52) - 1);
    let (mantissa, power) = if biased == 0 {
        (fraction, -1074)
    } else {
        (fraction | (1 << 52), biased - 1075)
    };
    let (value, fraction_digits) = if power >= 0 {
        let shift = u32::try_from(power).ok().filter(|shift| *shift <= 74)?;
        (u128::from(mantissa) << shift, 0)
    } else {
        let places = u32::try_from(-power).ok().filter(|places| *places <= 20)?;
        (u128::from(mantissa) * 5u128.pow(places), i64::from(places))
    };
    let all = value.to_string();
    let exponent = all.len() as i64 - 1 - fraction_digits;
    Some((all.trim_end_matches('0').to_string(), exponent))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        for (n, text) in [
            (0.0, "0"),
            (-0.0, "0"),
            (1.0, "1"),
            (-12.5e3, "-12500"),
            (1e21, "1e+21"),
            (1.5e21, "1.5e+21"),
            (1e-7, "1e-7"),
            (1.5e-7, "1.5e-7"),
            (0.000_001, "0.000001"),
            (123e-20, "1.23e-18"),
            (12_345_678_901_234_567_890.0, "12345678901234567000"),
            (5e-324, "5e-324"),
            (1_114_584_122_027_411.0 + 0.25, "1114584122027411.2"),
            (1_114_584_122_027_411.0 + 0.75, "1114584122027411.8"),
            (0.1, "0.1"),
        ] {
            assert_eq!(number_text(n), text, "{n}");
        }
    }

    #[test]
    fn array_indexes_stop_below_two_to_the_thirty_second() {
        assert_eq!(array_index("0"), Some(0));
        assert_eq!(array_index("4294967294"), Some(4_294_967_294));
        assert_eq!(array_index("4294967295"), None);
        assert_eq!(array_index("01"), None);
        assert_eq!(array_index(""), None);
        assert_eq!(array_index("12345678901"), None);
        assert_eq!(array_index("1a"), None);
    }

    #[test]
    fn unpaired_surrogates_are_written_back_as_they_came() -> Result<(), String> {
        let parsed =
            parse(r#"["\ud800x","\udc00","\ud83d\ude00","\ud83d\u0041"]"#).ok_or("not read")?;
        assert_eq!(
            stringify(&parsed),
            "[\"\\ud800x\",\"\\udc00\",\"\u{1f600}\",\"\\ud83dA\"]"
        );
        Ok(())
    }

    #[test]
    fn what_json_parse_refuses_is_not_read() {
        for text in [
            "tru",
            "[nul]",
            "{\"a\":fals}",
            "{\"a\":1,}",
            "[1 2]",
            "\"\\u12\"",
            "-",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }

    #[test]
    fn a_lone_mark_is_written_as_itself() {
        // Never held: the text's own is held doubled, a surrogate's is followed by its unit.
        let mut out = String::new();
        write_string(&mut out, "\u{10ffff}x");
        assert_eq!(out, "\"\u{10ffff}x\"");
    }

    #[test]
    fn a_body_deeper_than_the_walk_is_read_and_dropped() -> Result<(), String> {
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let parsed = parse(&deep).ok_or("not read")?;
        let redacted = redact(&parsed, 0);
        let expected = format!(
            "{}\"{TRUNCATED}\"{}",
            "[".repeat(MAX_DEPTH),
            "]".repeat(MAX_DEPTH)
        );
        assert_eq!(stringify(&redacted), expected);
        assert_eq!(parse(&deep[..deep.len() - 1]), None);
        Ok(())
    }

    #[test]
    fn truncated_value_redacts_and_stringifies_as_placeholder() {
        assert_eq!(
            redact(&JsValue::Truncated, 0),
            JsValue::String(TRUNCATED.to_string())
        );
        assert_eq!(stringify(&JsValue::Truncated), format!("\"{TRUNCATED}\""));
    }
}
