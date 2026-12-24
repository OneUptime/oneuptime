//! `JSON.parse` as Node's kubectl policy reads a patch body
//! (`KubectlPolicy.ts`, `findPatchBodyProblem`): the same text is JSON or
//! not, and an object's keys come in JavaScript's order — array-index keys
//! first, in numeric order, then the rest as written, a repeated key keeping
//! its first place and its last value. The policy reads a body no deeper
//! than a set depth: a value below it is kept as [`JsJson::Deep`], its text
//! checked and its contents dropped, so no input nests the reader's own
//! stack or its drop.

use serde_json::Value;
use std::collections::HashMap;

/// A parsed JSON value.
#[derive(Debug, Clone, PartialEq)]
pub enum JsJson {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsJson>),
    Object(Vec<(String, JsJson)>),
    /// A value at or below the depth the reader keeps.
    Deep,
}

/// A container the reader is inside of.
enum Frame {
    Array(Vec<JsJson>),
    Object {
        entries: Vec<(String, JsJson)>,
        places: HashMap<String, usize>,
        key: String,
    },
}

struct Reader<'a> {
    text: &'a str,
    at: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn eat(&mut self, byte: u8) -> bool {
        let found = self.peek() == Some(byte);
        self.at += usize::from(found);
        found
    }

    /// JSON's white space: space, tab, line feed and carriage return.
    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn literal(&mut self, word: &str, value: JsJson) -> Option<JsJson> {
        self.text[self.at..].starts_with(word).then(|| {
            self.at += word.len();
            value
        })
    }

    fn digits(&mut self) -> bool {
        let start = self.at;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at > start
    }

    /// `-? (0 | [1-9][0-9]*) (. [0-9]+)? ([eE] [+-]? [0-9]+)?`
    fn number(&mut self) -> Option<JsJson> {
        let start = self.at;
        self.eat(b'-');
        if !self.eat(b'0') && !(matches!(self.peek(), Some(b'1'..=b'9')) && self.digits()) {
            return None;
        }
        if self.eat(b'.') && !self.digits() {
            return None;
        }
        if self.eat(b'e') || self.eat(b'E') {
            if !self.eat(b'+') {
                self.eat(b'-');
            }
            if !self.digits() {
                return None;
            }
        }
        self.text[start..self.at].parse().ok().map(JsJson::Number)
    }

    /// A string, read as JavaScript keeps it: in UTF-16, so an escaped
    /// surrogate pair is one character. A lone surrogate, which a Rust
    /// string cannot hold, reads as U+FFFD.
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = self.text[self.at..].chars().next()?;
            self.at += c.len_utf8();
            match c {
                '"' => return Some(String::from_utf16_lossy(&units)),
                '\\' => units.push(self.escape()?),
                c if c < '\u{20}' => return None,
                c => units.extend(c.encode_utf16(&mut [0; 2]).iter()),
            }
        }
    }

    fn escape(&mut self) -> Option<u16> {
        let byte = self.peek()?;
        self.at += 1;
        Some(match byte {
            b'"' | b'\\' | b'/' => u16::from(byte),
            b'b' => 0x08,
            b'f' => 0x0C,
            b'n' => 0x0A,
            b'r' => 0x0D,
            b't' => 0x09,
            b'u' => {
                let hex = self.text.get(self.at..self.at + 4)?;
                if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                self.at += 4;
                u16::from_str_radix(hex, 16).ok()?
            }
            _ => return None,
        })
    }

    /// An object's key and the colon after it.
    fn key(&mut self) -> Option<String> {
        let key = self.string()?;
        self.skip_space();
        if !self.eat(b':') {
            return None;
        }
        self.skip_space();
        Some(key)
    }
}

/// The index an array-index key stands for: a canonical decimal below
/// 2^32 - 1, which JavaScript lists before every other key.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

/// `JSON.parse(text)`, or `None` where it throws; values at depth
/// `keep_depth` or deeper (the root is at depth 0) are [`JsJson::Deep`].
pub fn parse(text: &str, keep_depth: usize) -> Option<JsJson> {
    let mut reader = Reader { text, at: 0 };
    let mut stack: Vec<Frame> = Vec::new();
    reader.skip_space();
    loop {
        // A value starts here, at depth `stack.len()`.
        let mut value = match reader.peek()? {
            b'{' => {
                reader.at += 1;
                reader.skip_space();
                if reader.eat(b'}') {
                    JsJson::Object(Vec::new())
                } else {
                    let key = reader.key()?;
                    stack.push(Frame::Object {
                        entries: Vec::new(),
                        places: HashMap::new(),
                        key,
                    });
                    continue;
                }
            }
            b'[' => {
                reader.at += 1;
                reader.skip_space();
                if reader.eat(b']') {
                    JsJson::Array(Vec::new())
                } else {
                    stack.push(Frame::Array(Vec::new()));
                    continue;
                }
            }
            b'"' => JsJson::String(reader.string()?),
            b't' => reader.literal("true", JsJson::Bool(true))?,
            b'f' => reader.literal("false", JsJson::Bool(false))?,
            b'n' => reader.literal("null", JsJson::Null)?,
            _ => reader.number()?,
        };
        // Hand the value to the container it is in, closing each container
        // it finishes.
        loop {
            if stack.len() >= keep_depth {
                value = JsJson::Deep;
            }
            reader.skip_space();
            let Some(frame) = stack.pop() else {
                return (reader.at == text.len()).then_some(value);
            };
            match frame {
                Frame::Array(mut items) => {
                    items.push(value);
                    if reader.eat(b',') {
                        reader.skip_space();
                        stack.push(Frame::Array(items));
                        break;
                    }
                    if !reader.eat(b']') {
                        return None;
                    }
                    value = JsJson::Array(items);
                }
                Frame::Object {
                    mut entries,
                    mut places,
                    key,
                } => {
                    match places.get(&key) {
                        Some(&place) => entries[place].1 = value,
                        None => {
                            places.insert(key.clone(), entries.len());
                            entries.push((key, value));
                        }
                    }
                    if reader.eat(b',') {
                        reader.skip_space();
                        let key = reader.key()?;
                        stack.push(Frame::Object {
                            entries,
                            places,
                            key,
                        });
                        break;
                    }
                    if !reader.eat(b'}') {
                        return None;
                    }
                    entries.sort_by_key(|(key, _)| {
                        array_index(key).map_or((1, 0), |index| (0, index))
                    });
                    value = JsJson::Object(entries);
                }
            }
        }
    }
}

/// A string's `length` in JavaScript: its UTF-16 code units.
pub fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// `text.slice(0, units)`: its first `units` UTF-16 code units. A character
/// the cut would halve is left out whole, as a Rust string holds no half of
/// one.
pub fn js_slice(text: &str, units: usize) -> &str {
    let mut taken = 0;
    for (at, character) in text.char_indices() {
        taken += character.len_utf16();
        if taken > units {
            return &text[..at];
        }
    }
    text
}

/// `String(value)`: how JavaScript prints a parsed JSON value.
pub fn js_string(value: &JsJson) -> String {
    match value {
        JsJson::Null => "null".to_string(),
        JsJson::Bool(flag) => flag.to_string(),
        JsJson::Number(number) => js_number_text(*number),
        JsJson::String(text) => text.clone(),
        // `Array.prototype.join`: a null element prints as nothing.
        JsJson::Array(items) => items
            .iter()
            .map(|item| match item {
                JsJson::Null => String::new(),
                item => js_string(item),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsJson::Object(_) | JsJson::Deep => "[object Object]".to_string(),
    }
}

/// `String(value || "")` of a stored JSON value: nothing for a missing or
/// falsy one (null, false, 0, ""), else how JavaScript prints it.
pub fn js_text_or_empty(value: Option<&serde_json::Value>) -> String {
    match value.map(from_value) {
        // 0.0 matches -0.0 too, as both are falsy.
        None | Some(JsJson::Null | JsJson::Bool(false) | JsJson::Number(0.0)) => String::new(),
        Some(value) => js_string(&value),
    }
}

/// `Boolean(value)` of a stored JSON value: false for a missing one, null, false, 0 and "".
pub fn js_truthy(value: Option<&serde_json::Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// `String(value)` of a stored JSON value; `undefined` for a missing one.
pub fn js_value_string(value: Option<&serde_json::Value>) -> String {
    value.map_or_else(
        || "undefined".to_string(),
        |value| js_string(&from_value(value)),
    )
}

/// A stored JSON value as JavaScript holds it: an object's array-index keys
/// first, in numeric order, then the rest in the order they are stored in.
pub fn from_value(value: &Value) -> JsJson {
    match value {
        Value::Null => JsJson::Null,
        Value::Bool(flag) => JsJson::Bool(*flag),
        Value::Number(number) => JsJson::Number(number.as_f64().unwrap_or_default()),
        Value::String(text) => JsJson::String(text.clone()),
        Value::Array(items) => JsJson::Array(items.iter().map(from_value).collect()),
        Value::Object(entries) => {
            let mut entries: Vec<(String, JsJson)> = entries
                .iter()
                .map(|(key, value)| (key.clone(), from_value(value)))
                .collect();
            entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |index| (0, index)));
            JsJson::Object(entries)
        }
    }
}

/// `JSON.stringify(value)`. A number JSON cannot spell (one too large to
/// read, which `JSON.parse` makes Infinity) is `null`, as is a value the
/// reader did not keep.
pub fn json_stringify(value: &JsJson) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &JsJson, out: &mut String) {
    match value {
        JsJson::Null | JsJson::Deep => out.push_str("null"),
        JsJson::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsJson::Number(number) if number.is_finite() => out.push_str(&js_number_text(*number)),
        JsJson::Number(_) => out.push_str("null"),
        JsJson::String(text) => write_json_string(text, out),
        JsJson::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        JsJson::Object(entries) => {
            out.push('{');
            for (at, (key, item)) in entries.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_json(item, out);
            }
            out.push('}');
        }
    }
}

/// A string as `JSON.stringify` quotes it: `"`, `\\` and the control
/// characters escaped, nothing else.
pub fn write_json_string(text: &str, out: &mut String) {
    out.push('"');
    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\u{c}' => out.push_str("\\f"),
            '\r' => out.push_str("\\r"),
            control if control < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(control))),
            other => out.push(other),
        }
    }
    out.push('"');
}

/// `Number.prototype.toString()` of a number JSON can spell (never NaN).
pub fn js_number_text(number: f64) -> String {
    if number == 0.0 {
        return "0".to_string();
    }
    let sign = if number < 0.0 { "-" } else { "" };
    if number.is_infinite() {
        return format!("{sign}Infinity");
    }
    // The shortest digits that read back as the number, and where the
    // decimal point goes: the number is 0.DIGITS × 10^point.
    let scientific = format!("{:e}", number.abs());
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let count = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let point = exponent.parse::<i64>().unwrap_or_default() + 1;
    let zeros = |n: i64| "0".repeat(usize::try_from(n).unwrap_or_default());
    let body = if count <= point && point <= 21 {
        format!("{digits}{}", zeros(point - count))
    } else if 0 < point && point <= 21 {
        let (whole, fraction) = digits.split_at(usize::try_from(point).unwrap_or_default());
        format!("{whole}.{fraction}")
    } else if -6 < point && point <= 0 {
        format!("0.{}{digits}", zeros(-point))
    } else {
        let power = point - 1;
        let power_sign = if power < 0 { "-" } else { "+" };
        let (first, rest) = digits.split_at(1);
        let fraction = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{fraction}e{power_sign}{}", power.abs())
    };
    format!("{sign}{body}")
}

/// `encodeURIComponent`.
pub fn encode_uri_component(text: &str) -> String {
    text.bytes()
        .map(
            |byte| match byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                true => char::from(byte).to_string(),
                false => format!("%{byte:02X}"),
            },
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stored_value_is_written_as_json_stringify_writes_it() -> Result<(), serde_json::Error> {
        let stored: serde_json::Value =
            serde_json::from_str(r#"{"a":null,"b":[null,false],"1":{}}"#)?;
        // What Node's `JSON.stringify(JSON.parse(...))` gave.
        assert_eq!(
            json_stringify(&from_value(&stored)),
            r#"{"1":{},"a":null,"b":[null,false]}"#
        );
        assert_eq!(js_value_string(None), "undefined");
        assert_eq!(js_value_string(Some(&serde_json::json!(true))), "true");
        assert_eq!(
            js_value_string(Some(&serde_json::json!([1, "a", null]))),
            "1,a,"
        );
        assert_eq!(
            encode_uri_component("a b/c?d=1&e=~*'()-_."),
            "a%20b%2Fc%3Fd%3D1%26e%3D~*'()-_."
        );

        // Parser covers escapes, surrogates, numbers, duplicate keys, array-index ordering,
        // deep nesting -> JsJson::Deep, and malformed JSON rejections.
        let parsed = parse(
            r#"{"b":1,"a":"hi\n\t\r\b\f\"\\\/\u0041\uD83D\uDE00","2":true,"b":3.5e2,"arr":[0,-1,1e21,1e-7]}"#,
            8,
        );
        assert!(parsed.is_some());
        if let Some(val) = parsed {
            let rendered = json_stringify(&val);
            assert!(rendered.starts_with(r#"{"2":true,"b":350,"a":"#));
        }
        assert_eq!(
            parse(r#"[[[1]]]"#, 1),
            Some(JsJson::Array(vec![JsJson::Deep]))
        );
        for bad in [
            "",
            "{",
            "[1,]",
            r#"{"a":}"#,
            r#""unterminated"#,
            r#""\q""#,
            r#""\u123""#,
            "tru",
            "01",
            "1.",
            "1e",
            "1 2",
        ] {
            assert!(parse(bad, 8).is_none(), "expected parse error for {bad}");
        }
        Ok(())
    }
}
