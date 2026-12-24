//! JSON as JavaScript reads and writes it.
//!
//! A scan walks a document's fields in the order JavaScript gives them, and reads a nested value
//! as the text `JSON.stringify` writes. [`JsonValue`] keeps both: an object's keys in their
//! order - whole numbers first, then as written - and a number as JavaScript holds one, so a
//! card number of nineteen digits written as a JSON number loses its last digits here as it does
//! in Node.

use crate::js::{number_to_string, JsStr, JsString};

/// How deep a document may nest before it is read as no JSON: deeper than any scan follows one,
/// and as deep as reading one calls itself.
const MAX_DEPTH: usize = 512;

/// A value as `JSON.parse` gives it.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonValue {
    /// `null`
    Null,
    /// `true`, `false`
    Bool(bool),
    /// A number.
    Number(f64),
    /// A text.
    String(JsString),
    /// An array.
    Array(Vec<JsonValue>),
    /// An object: its keys and their values, in JavaScript's order.
    Object(Vec<(JsString, JsonValue)>),
}

impl JsonValue {
    /// `JSON.parse(text)`, none for what is no JSON.
    pub fn parse(text: JsStr<'_>) -> Option<Self> {
        let mut reader = Reader { text, position: 0 };
        let value = reader.value(0)?;
        reader.skip_space();
        (reader.position == text.len()).then_some(value)
    }

    /// A key's value, for an object that has it.
    pub fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    /// `JSON.stringify(value)`
    pub fn stringify(&self) -> JsString {
        let mut written = JsString::new();
        self.write(&mut written);
        written
    }

    fn write(&self, written: &mut JsString) {
        match self {
            Self::Null => written.push_str("null"),
            Self::Bool(value) => written.push_str(if *value { "true" } else { "false" }),
            // JSON has no infinity and no NaN.
            Self::Number(value) if !value.is_finite() => written.push_str("null"),
            Self::Number(value) => written.push_str(&number_to_string(*value)),
            Self::String(text) => write_string(text.as_js(), written),
            Self::Array(items) => {
                written.push_str("[");
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        written.push_str(",");
                    }
                    item.write(written);
                }
                written.push_str("]");
            }
            Self::Object(entries) => {
                written.push_str("{");
                for (index, (key, value)) in entries.iter().enumerate() {
                    if index > 0 {
                        written.push_str(",");
                    }
                    write_string(key.as_js(), written);
                    written.push_str(":");
                    value.write(written);
                }
                written.push_str("}");
            }
        }
    }
}

impl From<&serde_json::Value> for JsonValue {
    /// The same value, its numbers as JavaScript would have parsed them.
    fn from(value: &serde_json::Value) -> Self {
        match value {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(value) => Self::Bool(*value),
            serde_json::Value::Number(number) => Self::Number(number.as_f64().unwrap_or(f64::NAN)),
            serde_json::Value::String(text) => Self::String(JsString::from(text.as_str())),
            serde_json::Value::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            serde_json::Value::Object(entries) => Self::Object(in_javascripts_order(
                entries
                    .iter()
                    .map(|(key, value)| (JsString::from(key.as_str()), Self::from(value)))
                    .collect(),
            )),
        }
    }
}

fn write_string(text: JsStr<'_>, written: &mut JsString) {
    written.push_str("\"");
    for (at, unit) in text.units().iter().enumerate() {
        let escape = match unit {
            0x22 => "\\\"",
            0x5c => "\\\\",
            0x08 => "\\b",
            0x0c => "\\f",
            0x0a => "\\n",
            0x0d => "\\r",
            0x09 => "\\t",
            0..=0x1f => {
                written.push_str(&format!("\\u{unit:04x}"));
                continue;
            }
            // Half a character alone is written as its escape.
            0xd800..=0xdfff if !is_whole_at(text, at) => {
                written.push_str(&format!("\\u{unit:04x}"));
                continue;
            }
            _ => {
                written.push_unit(*unit);
                continue;
            }
        };
        written.push_str(escape);
    }
    written.push_str("\"");
}

/// Whether the half of a character at a position has its other half beside it.
fn is_whole_at(text: JsStr<'_>, at: usize) -> bool {
    let is_pair = |at: usize| text.code_point_at(at).is_some_and(|point| point > 0xffff);
    is_pair(at) || at.checked_sub(1).is_some_and(is_pair)
}

/// A whole number a JavaScript object keeps its keys in the order of: 0 to 2^32 - 2, written as
/// JavaScript writes it.
fn array_index(key: JsStr<'_>) -> Option<u64> {
    let is_written_so = matches!(key.units(), [0x30] | [0x31..=0x39, ..]);
    if !is_written_so || key.len() > 10 {
        return None;
    }
    let number = key.units().iter().try_fold(0u64, |number, unit| {
        crate::validators::is_ascii_digit(*unit).then(|| number * 10 + u64::from(*unit) - 0x30)
    })?;
    (number < u64::from(u32::MAX)).then_some(number)
}

/// Entries as a JavaScript object keeps them: a key written twice holds its last value where it
/// was first, and whole numbers come first, from the lowest up.
fn in_javascripts_order(entries: Vec<(JsString, JsonValue)>) -> Vec<(JsString, JsonValue)> {
    let mut places = std::collections::HashMap::with_capacity(entries.len());
    let mut kept: Vec<(JsString, JsonValue)> = Vec::with_capacity(entries.len());
    for (key, value) in entries {
        match places
            .get(&key)
            .and_then(|place: &usize| kept.get_mut(*place))
        {
            Some(entry) => entry.1 = value,
            None => {
                places.insert(key.clone(), kept.len());
                kept.push((key, value));
            }
        }
    }
    // A stable sort: the other keys stay as they were written.
    kept.sort_by_key(|(key, _)| array_index(key.as_js()).unwrap_or(u64::MAX));
    kept
}

struct Reader<'a> {
    text: JsStr<'a>,
    position: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<u16> {
        self.text.at(self.position)
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(0x20 | 0x09 | 0x0a | 0x0d)) {
            self.position += 1;
        }
    }

    /// Moves past a character when it is the next one.
    fn take(&mut self, unit: u16) -> bool {
        let is_next = self.peek() == Some(unit);
        if is_next {
            self.position += 1;
        }
        is_next
    }

    fn literal(&mut self, literal: &str, value: JsonValue) -> Option<JsonValue> {
        self.text.starts_with_at(literal, self.position).then(|| {
            self.position += literal.len();
            value
        })
    }

    fn value(&mut self, depth: usize) -> Option<JsonValue> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_space();
        match self.peek()? {
            0x7b => self.object(depth),
            0x5b => self.array(depth),
            0x22 => self.string().map(JsonValue::String),
            0x74 => self.literal("true", JsonValue::Bool(true)),
            0x66 => self.literal("false", JsonValue::Bool(false)),
            0x6e => self.literal("null", JsonValue::Null),
            _ => self.number(),
        }
    }

    fn object(&mut self, depth: usize) -> Option<JsonValue> {
        self.position += 1;
        let mut entries = Vec::new();
        self.skip_space();
        if self.take(0x7d) {
            return Some(JsonValue::Object(entries));
        }
        loop {
            self.skip_space();
            let key = self.string()?;
            self.skip_space();
            if !self.take(0x3a) {
                return None;
            }
            entries.push((key, self.value(depth + 1)?));
            self.skip_space();
            if self.take(0x7d) {
                return Some(JsonValue::Object(in_javascripts_order(entries)));
            }
            if !self.take(0x2c) {
                return None;
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<JsonValue> {
        self.position += 1;
        let mut items = Vec::new();
        self.skip_space();
        if self.take(0x5d) {
            return Some(JsonValue::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_space();
            if self.take(0x5d) {
                return Some(JsonValue::Array(items));
            }
            if !self.take(0x2c) {
                return None;
            }
        }
    }

    fn string(&mut self) -> Option<JsString> {
        if !self.take(0x22) {
            return None;
        }
        let mut text = JsString::new();
        loop {
            let unit = self.peek()?;
            self.position += 1;
            match unit {
                0x22 => return Some(text),
                0x5c => {
                    let escaped = self.peek()?;
                    self.position += 1;
                    text.push_unit(match escaped {
                        0x22 | 0x5c | 0x2f => escaped,
                        0x62 => 0x08,
                        0x66 => 0x0c,
                        0x6e => 0x0a,
                        0x72 => 0x0d,
                        0x74 => 0x09,
                        0x75 => self.four_hex_digits()?,
                        _ => return None,
                    });
                }
                0..=0x1f => return None,
                _ => text.push_unit(unit),
            }
        }
    }

    fn four_hex_digits(&mut self) -> Option<u16> {
        let mut value = 0u16;
        for _ in 0..4 {
            let digit = crate::regexp::parser::hex_value(self.peek())?;
            value = value * 16 + u16::try_from(digit).ok()?;
            self.position += 1;
        }
        Some(value)
    }

    fn digits(&mut self) -> bool {
        let start = self.position;
        while matches!(self.peek(), Some(0x30..=0x39)) {
            self.position += 1;
        }
        self.position > start
    }

    /// `-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?`
    fn number(&mut self) -> Option<JsonValue> {
        let start = self.position;
        self.take(0x2d);
        if !self.take(0x30) && !self.digits() {
            return None;
        }
        if self.take(0x2e) && !self.digits() {
            return None;
        }
        if self.take(0x65) || self.take(0x45) {
            let _ = self.take(0x2b) || self.take(0x2d);
            if !self.digits() {
                return None;
            }
        }
        let written = self.text.slice(start, self.position).to_string();
        written.parse().ok().map(JsonValue::Number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewritten(text: &str) -> Option<String> {
        JsonValue::parse(JsString::from(text).as_js()).map(|value| value.stringify().to_string())
    }

    #[test]
    fn a_document_is_read_and_written_as_javascript_does() {
        for (text, written) in [
            (
                " {\"b\": 1, \"a\": [true, null, \"x\\u0041\\n\"]} ",
                "{\"b\":1,\"a\":[true,null,\"xA\\n\"]}",
            ),
            (
                "{\"b\":1,\"10\":2,\"2\":3,\"01\":4,\"b\":5}",
                "{\"2\":3,\"10\":2,\"b\":5,\"01\":4}",
            ),
            (
                "[4539148803436467123, 1e2, -0, 0.10]",
                "[4539148803436467000,100,0,0.1]",
            ),
            (
                "\"\\ud83d\\ude00 \\ud83d \\u0001\\/\"",
                "\"\u{1f600} \\ud83d \\u0001/\"",
            ),
            ("1e999", "null"),
            ("[]", "[]"),
            ("{}", "{}"),
        ] {
            assert_eq!(rewritten(text), Some(written.to_string()), "{text}");
        }
    }

    #[test]
    fn what_is_no_json_is_refused() {
        for text in [
            "",
            "{",
            "[1,]",
            "{\"a\":1,}",
            "{a:1}",
            "'a'",
            "01",
            "1.",
            ".5",
            "+1",
            "1e",
            "-",
            "tru",
            "\"a",
            "\"\\x41\"",
            "\"\\u12\"",
            "\"\n\"",
            "1 2",
            "NaN",
            "[1 2]",
            "{\"a\" 1}",
        ] {
            assert_eq!(rewritten(text), None, "{text}");
        }
        assert_eq!(rewritten(&"[".repeat(100_000)), None);
    }

    #[test]
    fn a_document_as_deep_as_one_is_read_fits_a_servers_stack() -> std::io::Result<()> {
        for (open, close) in [("[", "]"), ("{\"a\":", "}")] {
            let text = format!("{}1{}", open.repeat(MAX_DEPTH), close.repeat(MAX_DEPTH));
            let read = text.clone();
            let work = move || rewritten(&read);
            let thread = std::thread::Builder::new().stack_size(2 * 1024 * 1024);
            match thread.spawn(work)?.join() {
                Ok(written) => assert_eq!(written, Some(text)),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        Ok(())
    }

    #[test]
    fn a_value_of_serde_is_read_as_javascript_holds_it() {
        let value = serde_json::json!({"a": [1, 2.5, "x"], "7": null, "b": {"c": false}});
        let value = JsonValue::from(&value);
        assert_eq!(
            value.stringify(),
            "{\"7\":null,\"a\":[1,2.5,\"x\"],\"b\":{\"c\":false}}"
        );
        assert_eq!(
            value.get("b").and_then(|b| b.get("c")),
            Some(&JsonValue::Bool(false))
        );
        assert_eq!(value.get("z"), None);
        assert_eq!(JsonValue::Null.get("a"), None);
        // Round-trip all JSON escape sequences including \b, \f, \r, \t, \", \\, and control chars.
        let escaped = "\"a\\\"b\\\\c\\bd\\fe\\nf\\rg\\th\\u0001\"";
        assert_eq!(rewritten(escaped), Some(escaped.to_string()));
    }
}
