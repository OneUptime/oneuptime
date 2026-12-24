//! `JSON.parse` and `JSON.stringify`, as JavaScript does them.
//!
//! A [`JsValue`] has its fields in the order JavaScript lists them: an object's integer keys
//! first, in ascending order, then the rest as written, a repeated key keeping its first place
//! and its last value. That order decides how a value is written again, as text a person reads
//! or a criterion compares. Numbers are doubles, as JavaScript's are. A lone surrogate escape
//! (`\ud800`), which Rust text cannot hold, is read as U+FFFD.
//!
//! What another program sent, and is read into `serde_json`'s values, goes through [`from_slice`]
//! or [`from_str`].

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use crate::js::{json_number, number_to_string};

/// The deepest document read: JavaScript reads deeper ones, no real record nests so far.
const MAX_DEPTH: usize = 512;

/// A JavaScript value, as `JSON.parse` makes one.
#[derive(Debug, Clone, PartialEq)]
pub enum JsValue {
    /// `null`.
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number (a double).
    Number(f64),
    /// A text.
    String(String),
    /// An array.
    Array(Vec<JsValue>),
    /// An object.
    Object(JsObject),
}

impl JsValue {
    /// The object, when the value is one.
    pub fn as_object(&self) -> Option<&JsObject> {
        match self {
            JsValue::Object(object) => Some(object),
            _ => None,
        }
    }

    /// The text, when the value is one.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsValue::String(text) => Some(text),
            _ => None,
        }
    }

    /// Whether `typeof value === "object"` and it is no `null`: an array or an object.
    pub fn is_object_like(&self) -> bool {
        matches!(self, JsValue::Array(_) | JsValue::Object(_))
    }
}

impl From<&Value> for JsValue {
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => JsValue::Null,
            Value::Bool(flag) => JsValue::Bool(*flag),
            Value::Number(number) => JsValue::Number(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => JsValue::String(text.clone()),
            Value::Array(items) => JsValue::Array(items.iter().map(JsValue::from).collect()),
            Value::Object(fields) => {
                let mut object = JsObject::new();
                for (key, value) in fields {
                    object.insert(key.clone(), value.into());
                }
                JsValue::Object(object)
            }
        }
    }
}

impl From<JsValue> for Value {
    fn from(value: JsValue) -> Self {
        match value {
            JsValue::Null => Value::Null,
            JsValue::Bool(flag) => Value::Bool(flag),
            JsValue::Number(number) => json_number(number),
            JsValue::String(text) => Value::String(text),
            JsValue::Array(items) => items.into_iter().map(Value::from).collect(),
            JsValue::Object(object) => Value::Object(object.into()),
        }
    }
}

/// `String(value)` for a value that is not an object.
pub fn js_to_string(value: &JsValue) -> String {
    match value {
        JsValue::Null => "null".to_owned(),
        JsValue::Bool(flag) => flag.to_string(),
        JsValue::Number(number) => number_to_string(*number),
        JsValue::String(text) => text.clone(),
        JsValue::Array(items) => items
            .iter()
            .map(|item| match item {
                JsValue::Null => String::new(),
                other => js_to_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        JsValue::Object(_) => "[object Object]".to_owned(),
    }
}

/// An object's own keys and values, in the order JavaScript lists them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JsObject {
    // Keys that are array indexes ("0" to "4294967294"), listed first in ascending order.
    indexed: BTreeMap<u32, JsValue>,
    // Every other key, in the order it was first written.
    named: Vec<(String, JsValue)>,
    positions: HashMap<String, usize>,
}

impl From<JsObject> for Map<String, Value> {
    fn from(object: JsObject) -> Self {
        let indexed = object.indexed.into_iter();
        indexed
            .map(|(index, value)| (index.to_string(), value))
            .chain(object.named)
            .map(|(key, value)| (key, value.into()))
            .collect()
    }
}

/// The key as an array index, when it is one: what JavaScript lists before the others.
fn array_index(key: &str) -> Option<u32> {
    if key.is_empty() || key.len() > 10 || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    if key.len() > 1 && key.starts_with('0') {
        return None;
    }

    let value: u64 = key.parse().ok()?;

    if value <= 4_294_967_294 {
        u32::try_from(value).ok()
    } else {
        None
    }
}

impl JsObject {
    /// An empty object.
    pub fn new() -> Self {
        Self::default()
    }

    /// The value of an own key.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        if let Some(index) = array_index(key) {
            return self.indexed.get(&index);
        }

        self.positions
            .get(key)
            .and_then(|position| self.named.get(*position))
            .map(|(_, value)| value)
    }

    /// Whether the object has the key as its own.
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// `object[key] = value`: a key already there keeps its place.
    pub fn insert(&mut self, key: String, value: JsValue) {
        if let Some(index) = array_index(&key) {
            self.indexed.insert(index, value);
            return;
        }

        if let Some(position) = self.positions.get(&key) {
            if let Some(entry) = self.named.get_mut(*position) {
                entry.1 = value;
            }

            return;
        }

        self.positions.insert(key.clone(), self.named.len());
        self.named.push((key, value));
    }

    /// Takes the value of an own key, leaving `null` there.
    pub fn take(&mut self, key: &str) -> Option<JsValue> {
        let value = match array_index(key) {
            Some(index) => self.indexed.get_mut(&index),
            None => self
                .positions
                .get(key)
                .and_then(|position| self.named.get_mut(*position))
                .map(|(_, value)| value),
        }?;
        Some(std::mem::replace(value, JsValue::Null))
    }

    /// How many own keys the object has.
    pub fn len(&self) -> usize {
        self.indexed.len() + self.named.len()
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `Object.entries`, in JavaScript's order.
    pub fn iter(&self) -> impl Iterator<Item = (String, &JsValue)> + '_ {
        self.indexed
            .iter()
            .map(|(index, value)| (index.to_string(), value))
            .chain(self.named.iter().map(|(key, value)| (key.clone(), value)))
    }

    /// `Object.keys`, in JavaScript's order.
    pub fn keys(&self) -> Vec<String> {
        self.iter().map(|(key, _)| key).collect()
    }
}

/// Reads JSON that another program sent, as JavaScript reads it. What `serde_json` refuses and
/// JavaScript does not is made readable first ([`readable`]).
pub fn from_slice<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, serde_json::Error> {
    serde_json::from_slice(bytes).or_else(|refusal| match readable(bytes) {
        Some(text) => serde_json::from_str(&text),
        None => Err(refusal),
    })
}

/// [`from_slice`] of a text.
pub fn from_str<T: DeserializeOwned>(text: &str) -> Result<T, serde_json::Error> {
    from_slice(text.as_bytes())
}

/// The documents that `text` holds one after another, each read as [`from_slice`] reads it, up to
/// the first that is no JSON, and that one's error.
pub fn documents(text: &str) -> (Vec<Value>, Option<serde_json::Error>) {
    let read = |text: &str| {
        let mut documents = Vec::new();
        for document in serde_json::Deserializer::from_str(text).into_iter() {
            match document {
                Ok(document) => documents.push(document),
                Err(refusal) => return (documents, Some(refusal)),
            }
        }
        (documents, None)
    };
    let as_sent = read(text);
    if as_sent.1.is_none() {
        return as_sent;
    }
    match readable(text.as_bytes()) {
        Some(text) => read(&text),
        None => as_sent,
    }
}

/// `json` without what `serde_json` refuses and JavaScript reads, `None` when it holds nothing of
/// the kind. Half of a surrogate pair (`"\ud83d"`, what a text cut in the middle of an emoji ends
/// with) and bytes that are no UTF-8 become U+FFFD, a number past what a double holds (`1e400`)
/// the null that JavaScript stores of it, and a byte order mark is left out.
pub fn readable(json: &[u8]) -> Option<String> {
    let sent = String::from_utf8_lossy(json);
    let text = sent.strip_prefix('\u{feff}').unwrap_or(&sent);
    let mut made = String::new();
    let (mut at, mut copied, mut in_string) = (0, 0, false);
    while let Some(byte) = text.as_bytes().get(at) {
        let (length, stands_for) = match byte {
            b'"' => {
                in_string = !in_string;
                (1, None)
            }
            b'\\' if in_string => escape_at(text, at),
            b'-' | b'0'..=b'9' if !in_string => number_at(text, at),
            _ => (1, None),
        };
        if let Some(stands_for) = stands_for {
            made.push_str(text.get(copied..at)?);
            made.push_str(stands_for);
            copied = at + length;
        }
        at += length;
    }
    if copied == 0 && matches!(sent, Cow::Borrowed(sent) if sent.len() == text.len()) {
        return None;
    }
    made.push_str(text.get(copied..)?);
    Some(made)
}

/// The length of the escape at `at`, and what stands for it when it is half of a surrogate pair.
fn escape_at(text: &str, at: usize) -> (usize, Option<&'static str>) {
    let unit = |at: usize| {
        let digits = text.get(at..at + 6)?.strip_prefix("\\u")?;
        u32::from_str_radix(digits, 16).ok()
    };
    match unit(at) {
        Some(0xd800..=0xdbff) if matches!(unit(at + 6), Some(0xdc00..=0xdfff)) => (12, None),
        Some(0xd800..=0xdfff) => (6, Some("\u{fffd}")),
        _ => (2, None),
    }
}

/// The length of the number at `at`, and what stands for it when no double holds it.
fn number_at(text: &str, at: usize) -> (usize, Option<&'static str>) {
    let length = text
        .bytes()
        .skip(at)
        .take_while(|byte| matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
        .count();
    let number = text.get(at..at + length).unwrap_or_default();
    let is_past = number.parse::<f64>().is_ok_and(f64::is_infinite);
    (length, is_past.then_some("null"))
}

/// `JSON.parse(text)`, `None` where it throws.
pub fn parse(text: &str) -> Option<JsValue> {
    parse_levels(text, MAX_DEPTH)
}

/// [`parse`], `None` also for JSON that nests more than `levels` objects and arrays.
pub fn parse_levels(text: &str, levels: usize) -> Option<JsValue> {
    let mut parser = Parser {
        text,
        bytes: text.as_bytes(),
        position: 0,
        depth: 0,
        levels,
    };

    parser.skip_white_space();
    let value = parser.value()?;
    parser.skip_white_space();

    if parser.position != parser.bytes.len() {
        return None;
    }

    Some(value)
}

struct Parser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    position: usize,
    depth: usize,
    levels: usize,
}

impl Parser<'_> {
    fn skip_white_space(&mut self) {
        while let Some(byte) = self.bytes.get(self.position) {
            if matches!(byte, b' ' | b'\t' | b'\n' | b'\r') {
                self.position += 1;
            } else {
                break;
            }
        }
    }

    fn eat(&mut self, expected: u8) -> Option<()> {
        if self.bytes.get(self.position) == Some(&expected) {
            self.position += 1;
            Some(())
        } else {
            None
        }
    }

    fn eat_word(&mut self, word: &str) -> Option<()> {
        if self.bytes.get(self.position..self.position + word.len()) == Some(word.as_bytes()) {
            self.position += word.len();
            Some(())
        } else {
            None
        }
    }

    fn value(&mut self) -> Option<JsValue> {
        match self.bytes.get(self.position)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(JsValue::String),
            b't' => self.eat_word("true").map(|()| JsValue::Bool(true)),
            b'f' => self.eat_word("false").map(|()| JsValue::Bool(false)),
            b'n' => self.eat_word("null").map(|()| JsValue::Null),
            _ => self.number(),
        }
    }

    fn enter(&mut self) -> Option<()> {
        self.depth += 1;

        if self.depth > self.levels {
            None
        } else {
            Some(())
        }
    }

    fn object(&mut self) -> Option<JsValue> {
        self.enter()?;
        self.eat(b'{')?;
        self.skip_white_space();
        let mut object = JsObject::new();

        if self.eat(b'}').is_some() {
            self.depth -= 1;
            return Some(JsValue::Object(object));
        }

        loop {
            self.skip_white_space();

            if self.bytes.get(self.position) != Some(&b'"') {
                return None;
            }

            let key = self.string()?;
            self.skip_white_space();
            self.eat(b':')?;
            self.skip_white_space();
            let value = self.value()?;
            object.insert(key, value);
            self.skip_white_space();

            match self.bytes.get(self.position)? {
                b',' => self.position += 1,
                b'}' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }

        self.depth -= 1;

        Some(JsValue::Object(object))
    }

    fn array(&mut self) -> Option<JsValue> {
        self.enter()?;
        self.eat(b'[')?;
        self.skip_white_space();
        let mut items = Vec::new();

        if self.eat(b']').is_some() {
            self.depth -= 1;
            return Some(JsValue::Array(items));
        }

        loop {
            self.skip_white_space();
            items.push(self.value()?);
            self.skip_white_space();

            match self.bytes.get(self.position)? {
                b',' => self.position += 1,
                b']' => {
                    self.position += 1;
                    break;
                }
                _ => return None,
            }
        }

        self.depth -= 1;

        Some(JsValue::Array(items))
    }

    fn hex4(&mut self) -> Option<u32> {
        let digits = self.text.get(self.position..self.position + 4)?;

        if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }

        self.position += 4;

        u32::from_str_radix(digits, 16).ok()
    }

    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut text = String::new();
        let mut run_start = self.position;

        loop {
            let byte = *self.bytes.get(self.position)?;

            match byte {
                b'"' => {
                    text.push_str(self.text.get(run_start..self.position)?);
                    self.position += 1;
                    return Some(text);
                }
                b'\\' => {
                    text.push_str(self.text.get(run_start..self.position)?);
                    self.position += 1;
                    let escape = *self.bytes.get(self.position)?;
                    self.position += 1;

                    match escape {
                        b'"' => text.push('"'),
                        b'\\' => text.push('\\'),
                        b'/' => text.push('/'),
                        b'b' => text.push('\u{8}'),
                        b'f' => text.push('\u{c}'),
                        b'n' => text.push('\n'),
                        b'r' => text.push('\r'),
                        b't' => text.push('\t'),
                        b'u' => {
                            let unit = self.hex4()?;

                            if (0xd800..0xdc00).contains(&unit) {
                                // A high surrogate: with its low one, one character.
                                let rest = self.bytes.get(self.position..self.position + 2);

                                if rest == Some(b"\\u".as_slice()) {
                                    let saved = self.position;
                                    self.position += 2;
                                    let low = self.hex4()?;

                                    if (0xdc00..0xe000).contains(&low) {
                                        let code =
                                            0x10000 + ((unit - 0xd800) << 10) + (low - 0xdc00);
                                        text.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                                    } else {
                                        text.push('\u{fffd}');
                                        self.position = saved;
                                    }
                                } else {
                                    text.push('\u{fffd}');
                                }
                            } else {
                                text.push(char::from_u32(unit).unwrap_or('\u{fffd}'));
                            }
                        }
                        _ => return None,
                    }

                    run_start = self.position;
                }
                0..=0x1f => return None,
                _ => self.position += 1,
            }
        }
    }

    fn number(&mut self) -> Option<JsValue> {
        let start = self.position;
        self.eat(b'-');

        match self.bytes.get(self.position)? {
            b'0' => self.position += 1,
            b'1'..=b'9' => {
                while self
                    .bytes
                    .get(self.position)
                    .is_some_and(u8::is_ascii_digit)
                {
                    self.position += 1;
                }
            }
            _ => return None,
        }

        if self.eat(b'.').is_some() {
            let digits = self.position;

            while self
                .bytes
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }

            if self.position == digits {
                return None;
            }
        }

        if matches!(self.bytes.get(self.position), Some(b'e') | Some(b'E')) {
            self.position += 1;

            if matches!(self.bytes.get(self.position), Some(b'+') | Some(b'-')) {
                self.position += 1;
            }

            let digits = self.position;

            while self
                .bytes
                .get(self.position)
                .is_some_and(u8::is_ascii_digit)
            {
                self.position += 1;
            }

            if self.position == digits {
                return None;
            }
        }

        self.text
            .get(start..self.position)?
            .parse::<f64>()
            .ok()
            .map(JsValue::Number)
    }
}

/// `JSON.stringify(value)`.
pub fn stringify(value: &JsValue) -> String {
    let mut out = String::new();
    write_value(&mut out, value);
    out
}

fn write_value(out: &mut String, value: &JsValue) {
    match value {
        JsValue::Null => out.push_str("null"),
        JsValue::Bool(flag) => out.push_str(if *flag { "true" } else { "false" }),
        JsValue::Number(number) => {
            if number.is_finite() {
                out.push_str(&number_to_string(*number));
            } else {
                out.push_str("null");
            }
        }
        JsValue::String(text) => write_string(out, text),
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
        JsValue::Object(object) => {
            out.push('{');

            for (index, (key, item)) in object.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }

                write_string(out, &key);
                out.push(':');
                write_value(out, item);
            }

            out.push('}');
        }
    }
}

/// A text as `JSON.stringify` writes it.
pub fn write_string(out: &mut String, text: &str) {
    out.push('"');

    for character in text.chars() {
        match character {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }

    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn keys_are_listed_in_javascripts_order() {
        let value = parse(r#"{"b":1,"10":2,"a":3,"2":4,"b":5}"#);
        let object = value.as_ref().and_then(JsValue::as_object);

        assert_eq!(
            object.map(JsObject::keys),
            Some(vec![
                "2".to_owned(),
                "10".to_owned(),
                "b".to_owned(),
                "a".to_owned()
            ])
        );
        assert_eq!(object.and_then(|o| o.get("b")), Some(&JsValue::Number(5.0)));
    }

    #[test]
    fn what_json_parse_refuses_is_refused() {
        for text in [
            "",
            "{",
            "{\"a\":1,}",
            "[1,]",
            "{'a':1}",
            "01",
            "1.",
            ".5",
            "\"a\u{1}b\"",
            "NaN",
            "{\"a\":1} x",
        ] {
            assert_eq!(parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn texts_round_trip_as_json_stringify_writes_them() {
        let value = parse(r#"{"a":"x\"y\\z\n\u0001é😀","n":[1.5,1e21,-0,null,true]}"#);

        assert_eq!(
            value.as_ref().map(stringify).as_deref(),
            Some(r#"{"a":"x\"y\\z\n\u0001é😀","n":[1.5,1e+21,0,null,true]}"#)
        );
    }

    #[test]
    fn a_value_is_handed_on_with_its_numbers_as_javascript_writes_them() {
        let value = parse(r#"{"b":[1.0,2.5,1e400,null],"2":true,"a":{"c":"x"}}"#);
        let handed_on = json!({"b": [1, 2.5, null, null], "2": true, "a": {"c": "x"}});

        assert_eq!(value.map(Value::from), Some(handed_on.clone()));
        assert_eq!(Value::from(JsValue::from(&handed_on)), handed_on);
    }

    #[test]
    fn surrogate_pairs_are_one_character() {
        assert_eq!(parse(r#""😀""#), Some(JsValue::String("😀".to_owned())));
        assert_eq!(
            parse(r#""\ud83dx""#),
            Some(JsValue::String("\u{fffd}x".to_owned()))
        );
    }

    /// #17019: what `JSON.stringify` writes of a text cut in the middle of an emoji, and a number
    /// past what a double holds, are JSON to JavaScript.
    #[test]
    fn what_javascript_writes_is_read_as_it_reads_it() -> Result<(), serde_json::Error> {
        let sent = r#"{"cut":"abc\ud83d","\udc00key":["\ud83d\u0041","\ud83d\ude00","\\ud83d"],
            "past":[1e400,-1e400,1.5],"id":12345678901234567890}"#;
        assert!(serde_json::from_str::<Value>(sent).is_err());
        assert_eq!(
            from_str::<Value>(sent)?,
            json!({
                "cut": "abc\u{fffd}",
                "\u{fffd}key": ["\u{fffd}A", "\u{1f600}", "\\ud83d"],
                "past": [null, null, 1.5],
                "id": 12_345_678_901_234_567_890_u64,
            })
        );
        assert_eq!(from_slice::<Value>(b"\xef\xbb\xbf[1]")?, json!([1]));
        assert_eq!(from_slice::<Value>(b"[\"\xff\"]")?, json!(["\u{fffd}"]));
        // The rest is refused as it was.
        for refused in [
            "",
            "{",
            r#"{"a":"\ud83d"#,
            r#"{"a":1e400"#,
            r#""\ud8""#,
            "1e",
        ] {
            assert!(from_str::<Value>(refused).is_err(), "{refused:?}");
        }
        assert_eq!(readable(br#"{"a":["\\\"1e400",1e300]}"#), None);
        Ok(())
    }

    #[test]
    fn documents_after_one_another_are_read_up_to_the_first_that_is_none() {
        let read = |text: &str| {
            let (documents, refusal) = documents(text);
            (Value::Array(documents), refusal.is_some())
        };
        assert_eq!(
            read("{\"a\":1}\n[2] 3"),
            (json!([{ "a": 1 }, [2], 3]), false)
        );
        assert_eq!(
            read(r#"["\ud83d"]{"a":1e400}"#),
            (json!([["\u{fffd}"], { "a": null }]), false)
        );
        assert_eq!(read(r#"["\ud83d"] nothing"#), (json!([["\u{fffd}"]]), true));
        assert_eq!(read(""), (json!([]), false));
    }

    #[test]
    fn a_document_nested_past_any_record_is_not_read() {
        let deep = format!("{}{}", "[".repeat(MAX_DEPTH + 1), "]".repeat(MAX_DEPTH + 1));

        assert_eq!(parse(&deep), None);
        assert!(parse(&format!("{}{}", "[".repeat(100), "]".repeat(100))).is_some());
    }
}
