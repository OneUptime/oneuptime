//! JSON text as Node read and wrote it (`JSON.parse`, `JSON.stringify`): an
//! object lists its keys in the order JavaScript does, where a `serde_json`
//! object keeps them sorted. So a request body a tool holds is written back as
//! Node wrote it, and the headers a tool holds as a JSON object are read, and
//! named when they are left out, in the tool's order.

use ou_config::js::trim;
use ou_monitor::json::js_number_text;
use std::collections::hash_map::Entry;
use std::collections::HashMap;

/// `JSON.parse(text)`, or none where it throws - or where the text nests
/// deeper than [`MAX_JSON_DEPTH`].
pub fn parse(text: &str) -> Option<JsonNode> {
    let mut reader = JsonReader { text, at: 0 };
    let node = reader.value(0)?;
    reader.skip_space();
    (reader.at == text.len()).then_some(node)
}

/// `JSON.stringify(node)`.
pub fn stringify(node: &JsonNode) -> String {
    let mut written = String::new();
    write_json(node, &mut written);
    written
}

/// `Object.entries(JSON.parse(text))`, each value as `asString` reads it: a
/// text trimmed, a number as JavaScript writes it, anything else empty. None
/// for text that is not JSON, or JSON that is not an object.
pub fn object_entries(text: &str) -> Vec<(String, String)> {
    let Some(JsonNode::Record(entries)) = parse(text) else {
        return Vec::new();
    };
    in_key_order(
        entries
            .iter()
            .map(|(key, value)| (key.as_str(), (key.clone(), value.as_text()))),
    )
}

/// A key that is an array index (0 to 2^32 - 2, written as JavaScript writes
/// the number): JavaScript lists an object's keys of that kind first.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty()
        || !key.bytes().all(|byte| byte.is_ascii_digit())
        || (key.len() > 1 && key.starts_with('0'))
    {
        return None;
    }
    key.parse::<u32>().ok().filter(|index| *index < u32::MAX)
}

/// Items in the order JavaScript lists an object's keys (`Object.keys`,
/// `JSON.stringify`): those whose key is an array index first, from the
/// lowest, then the others in their order.
pub fn in_key_order<'a, T>(items: impl IntoIterator<Item = (&'a str, T)>) -> Vec<T> {
    let mut indexed: Vec<(u32, T)> = Vec::new();
    let mut named: Vec<T> = Vec::new();
    for (key, item) in items {
        match array_index(key) {
            Some(index) => indexed.push((index, item)),
            None => named.push(item),
        }
    }
    indexed.sort_by_key(|(index, _)| *index);
    indexed
        .into_iter()
        .map(|(_, item)| item)
        .chain(named)
        .collect()
}

/// How deeply arrays and objects may nest: as deeply as the monitor's own
/// check of a JSON body reads them (`serde_json`'s limit).
pub const MAX_JSON_DEPTH: usize = 128;

/// A JSON value as JavaScript holds one: an object keeps its keys in order.
#[derive(Debug, Clone, PartialEq)]
pub enum JsonNode {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, as a double.
    Number(f64),
    /// A string.
    Text(String),
    /// An array.
    List(Vec<JsonNode>),
    /// An object: each key once, in its first place, with its last value.
    Record(Vec<(String, JsonNode)>),
}

impl JsonNode {
    /// `asString`: text trimmed, a finite number as text, anything else empty.
    fn as_text(&self) -> String {
        match self {
            Self::Text(text) => trim(text).to_string(),
            Self::Number(number) if number.is_finite() => js_number_text(*number),
            _ => String::new(),
        }
    }
}

/// Reads JSON text as `JSON.parse` does.
struct JsonReader<'a> {
    text: &'a str,
    /// The byte the reader is at.
    at: usize,
}

impl JsonReader<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Takes `byte` when it is next.
    fn eat(&mut self, byte: u8) -> bool {
        let is_next = self.peek() == Some(byte);
        if is_next {
            self.at += 1;
        }
        is_next
    }

    /// JSON's own white space: a space, a tab, a line feed, a carriage return.
    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Option<JsonNode> {
        self.skip_space();
        match self.peek()? {
            b'{' => self.record(depth + 1),
            b'[' => self.list(depth + 1),
            b'"' => self.string().map(JsonNode::Text),
            b't' => self.word("true", JsonNode::Bool(true)),
            b'f' => self.word("false", JsonNode::Bool(false)),
            b'n' => self.word("null", JsonNode::Null),
            _ => self.number(),
        }
    }

    fn word(&mut self, word: &str, node: JsonNode) -> Option<JsonNode> {
        if !self.text.get(self.at..)?.starts_with(word) {
            return None;
        }
        self.at += word.len();
        Some(node)
    }

    fn list(&mut self, depth: usize) -> Option<JsonNode> {
        if depth > MAX_JSON_DEPTH || !self.eat(b'[') {
            return None;
        }
        let mut items = Vec::new();
        self.skip_space();
        if self.eat(b']') {
            return Some(JsonNode::List(items));
        }
        loop {
            items.push(self.value(depth)?);
            self.skip_space();
            if self.eat(b']') {
                return Some(JsonNode::List(items));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    fn record(&mut self, depth: usize) -> Option<JsonNode> {
        if depth > MAX_JSON_DEPTH || !self.eat(b'{') {
            return None;
        }
        let mut entries: Vec<(String, JsonNode)> = Vec::new();
        let mut places: HashMap<String, usize> = HashMap::new();
        self.skip_space();
        if self.eat(b'}') {
            return Some(JsonNode::Record(entries));
        }
        loop {
            self.skip_space();
            if self.peek() != Some(b'"') {
                return None;
            }
            let key = self.string()?;
            self.skip_space();
            if !self.eat(b':') {
                return None;
            }
            let value = self.value(depth)?;
            // A key given twice keeps its first place and takes its last value.
            match places.entry(key) {
                Entry::Occupied(place) => {
                    if let Some(entry) = entries.get_mut(*place.get()) {
                        entry.1 = value;
                    }
                }
                Entry::Vacant(place) => {
                    let index = entries.len();
                    entries.push((place.key().clone(), value));
                    place.insert(index);
                }
            }
            self.skip_space();
            if self.eat(b'}') {
                return Some(JsonNode::Record(entries));
            }
            if !self.eat(b',') {
                return None;
            }
        }
    }

    /// A string, its escapes read. A surrogate pair is the character it
    /// stands for; a surrogate on its own is not read.
    fn string(&mut self) -> Option<String> {
        if !self.eat(b'"') {
            return None;
        }
        let mut text = String::new();
        loop {
            let c = self.text.get(self.at..)?.chars().next()?;
            self.at += c.len_utf8();
            match c {
                '"' => return Some(text),
                '\\' => {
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
                        b'u' => text.push(self.escaped_character()?),
                        _ => return None,
                    }
                }
                // A control character is never written as it is in a string.
                c if c < ' ' => return None,
                c => text.push(c),
            }
        }
    }

    /// The character of a `\uXXXX` escape (after its `\u`), and of the low
    /// surrogate's escape that follows a high one.
    fn escaped_character(&mut self) -> Option<char> {
        let unit = self.code_unit()?;
        if !(0xD800..0xDC00).contains(&unit) {
            return char::from_u32(u32::from(unit));
        }
        if !(self.eat(b'\\') && self.eat(b'u')) {
            return None;
        }
        let low = self.code_unit()?;
        if !(0xDC00..0xE000).contains(&low) {
            return None;
        }
        char::from_u32(0x10000 + ((u32::from(unit) - 0xD800) << 10) + (u32::from(low) - 0xDC00))
    }

    /// Four hexadecimal digits.
    fn code_unit(&mut self) -> Option<u16> {
        let hex = self.text.get(self.at..self.at + 4)?;
        if !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let unit = u16::from_str_radix(hex, 16).ok()?;
        self.at += 4;
        Some(unit)
    }

    /// A number, as the nearest double.
    fn number(&mut self) -> Option<JsonNode> {
        let start = self.at;
        self.eat(b'-');
        // An integer part: 0, or a digit from 1 and any more.
        match self.peek()? {
            b'0' => self.at += 1,
            b'1'..=b'9' => self.digits(),
            _ => return None,
        }
        if self.eat(b'.') {
            if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return None;
            }
            self.digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if !self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
                return None;
            }
            self.digits();
        }
        let number = self.text.get(start..self.at)?.parse::<f64>().ok()?;
        Some(JsonNode::Number(number))
    }

    fn digits(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.at += 1;
        }
    }
}

/// A string as `JSON.stringify` writes it.
fn write_json_string(text: &str, out: &mut String) {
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
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A value as `JSON.stringify` writes it: compactly, an object's keys in the
/// order JavaScript lists them, a number past the largest as `null`.
fn write_json(node: &JsonNode, out: &mut String) {
    match node {
        JsonNode::Null => out.push_str("null"),
        JsonNode::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsonNode::Number(number) if number.is_finite() => out.push_str(&js_number_text(*number)),
        JsonNode::Number(_) => out.push_str("null"),
        JsonNode::Text(text) => write_json_string(text, out),
        JsonNode::List(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        JsonNode::Record(entries) => {
            out.push('{');
            let ordered = in_key_order(entries.iter().map(|entry| (entry.0.as_str(), entry)));
            for (index, (key, value)) in ordered.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_json_string(key, out);
                out.push(':');
                write_json(value, out);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_is_written_back_in_javascripts_order() {
        // Array indexes first, from the lowest; a key given twice keeps its
        // first place and its last value.
        for (text, written) in [
            (
                r#"{ "b": 1, "a": [2, {}], "10": 3, "2": 4 }"#,
                r#"{"2":4,"10":3,"b":1,"a":[2,{}]}"#,
            ),
            (r#"{"a": 1, "b": 2, "a": null}"#, r#"{"a":null,"b":2}"#),
            (
                r#"["01", 1.50, -0, 1e21, 0.30000000000000004]"#,
                r#"["01",1.5,0,1e+21,0.30000000000000004]"#,
            ),
        ] {
            assert_eq!(
                parse(text).map(|node| stringify(&node)).as_deref(),
                Some(written)
            );
        }
    }

    #[test]
    fn what_is_not_json_is_none() {
        for text in ["", "{", "{a: 1}", "[1,]", "01", "1 2", "\"\\ud800\"", "nul"] {
            assert_eq!(parse(text), None, "{text}");
        }
        // As deep as it reads, and one deeper.
        let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        assert!(parse(&nested(MAX_JSON_DEPTH)).is_some());
        assert_eq!(parse(&nested(MAX_JSON_DEPTH + 1)), None);
    }

    #[test]
    fn an_objects_entries_come_as_text_in_its_order() {
        let entries = object_entries(
            r#"{"X-Team": " shop ", "Accept": "*/*", "X-Count": 2.50, "7": "seven", "X-On": true, "X-None": null}"#,
        );
        let expected = [
            ("7", "seven"),
            ("X-Team", "shop"),
            ("Accept", "*/*"),
            ("X-Count", "2.5"),
            ("X-On", ""),
            ("X-None", ""),
        ];
        assert_eq!(
            entries,
            expected.map(|(key, value)| (key.to_string(), value.to_string()))
        );
        for text in ["", "[]", "\"X-Team: shop\"", "{\"a\": }"] {
            assert_eq!(object_entries(text), Vec::new(), "{text}");
        }
    }
}
