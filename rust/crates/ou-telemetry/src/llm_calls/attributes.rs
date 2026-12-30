//! The attributes of an AI call's span and of its events, read alike whether a row being ingested
//! holds them as text or a stored one gives them back as JSON.

use std::collections::BTreeMap;
use std::ops::Bound;

use super::cut_off_json::read_cut_off;
use crate::otlp_codec::SentAttributes;
use crate::unpacked::json_in_a_record;
use ou_config::js::{number_to_string, trim, utf16_len};
use serde_json::{Map, Value};

/// The longest name whose fields are listed one by one: each of them has a copy of it.
const LONGEST_NAME: usize = 512;

/// How deep a value is looked into for the keys a flattening left in it.
const MAX_UNPREFIX_DEPTH: usize = 32;

/// How many parts a dotted name is taken apart in: each is a map in a map, written and freed a
/// step of the stack deeper. What is past them stays one name.
const MAX_NAME_PARTS: usize = 64;

/// One attribute's value.
#[derive(Debug, Clone, Copy)]
pub(super) enum AttributeValue<'a> {
    /// A text, which may hold JSON.
    Text(&'a str),
    /// What a row keeps of a list or a map: its JSON text.
    JsonText(&'a str),
    /// A list, a number or a flag of a JSON document.
    Json(&'a Value),
}

impl<'a> AttributeValue<'a> {
    fn of_json(value: &'a Value) -> Self {
        match value {
            Value::String(text) => Self::Text(text),
            other => Self::Json(other),
        }
    }

    /// Whether it says nothing: no value, a text of white space, an empty list or map.
    pub(super) fn is_blank(self) -> bool {
        match self {
            Self::Text(text) => trim(text).is_empty(),
            Self::JsonText(text) => matches!(text, "[]" | "{}"),
            Self::Json(value) => match value {
                Value::Null => true,
                Value::Array(items) => items.is_empty(),
                _ => false,
            },
        }
    }

    /// The text it was sent as, when that is longer than `max` characters.
    pub(super) fn text_longer_than(self, max: usize) -> Option<&'a str> {
        match self {
            Self::Text(text) if is_longer_than(text, max) => Some(text),
            _ => None,
        }
    }

    /// The text, the number or the flag as a text; nothing for a list.
    pub(super) fn scalar_text(self) -> String {
        match self {
            Self::Text(text) => text.to_string(),
            Self::JsonText(_) => String::new(),
            Self::Json(value) => scalar_to_string(value),
        }
    }

    /// The value as JSON holds it.
    pub(super) fn to_value(self) -> Value {
        match self {
            Self::Text(text) => Value::String(text.to_string()),
            Self::JsonText(text) => {
                parse_json(text).unwrap_or_else(|| Value::String(text.to_string()))
            }
            Self::Json(value) => value.clone(),
        }
    }

    /// The list or map it is, or whose JSON it is, else the value itself. A text longer than
    /// `max_json_length` is not read as JSON.
    pub(super) fn to_structured(self, attribute_key: &str, max_json_length: usize) -> Value {
        let parsed = match self {
            Self::Text(text) => {
                let trimmed = trim(text);
                (trimmed.starts_with(['[', '{']) && !is_longer_than(trimmed, max_json_length))
                    .then(|| parse_json(trimmed))
                    .flatten()
            }
            Self::JsonText(_) | Self::Json(_) => Some(self.to_value()),
        };
        parsed.map_or_else(
            || self.to_value(),
            |value| unprefix(value, attribute_key, 0),
        )
    }

    /// Like [`Self::to_structured`], for a text that a client may have cut off: what there is of
    /// it, and whether its end is missing.
    pub(super) fn to_structured_or_cut(
        self,
        attribute_key: &str,
        max_json_length: usize,
    ) -> (Value, bool) {
        let whole = self.to_structured(attribute_key, max_json_length);
        let cut_off = match &whole {
            Value::String(text) if !is_longer_than(text, max_json_length) => read_cut_off(text),
            _ => None,
        };
        match cut_off {
            Some(value) => (unprefix(value, attribute_key, 0), true),
            None => (whole, false),
        }
    }
}

/// The attributes of a span, or of one of its events, by their dotted keys.
#[derive(Debug)]
pub(super) enum AttributeReader<'a> {
    /// As a row holds them.
    Row {
        /// Every value as text.
        values: &'a BTreeMap<String, String>,
        /// What they were sent as: which of them as a list or a map.
        sent: &'a SentAttributes,
    },
    /// As a JSON document holds them, each map in it flattened into dotted keys.
    Json(BTreeMap<String, &'a Value>),
}

impl<'a> AttributeReader<'a> {
    /// The attributes of a JSON map; anything else has none.
    pub(super) fn of_json(attributes: Option<&'a Value>) -> Self {
        let mut flat = BTreeMap::new();
        if let Some(Value::Object(map)) = attributes {
            flatten(map, "", &mut flat);
        }
        Self::Json(flat)
    }

    pub(super) fn get(&self, key: &str) -> Option<AttributeValue<'a>> {
        match self {
            Self::Row { values, sent } => values
                .get(key)
                .map(|text| value_of_row(text, sent.is_nested(key))),
            Self::Json(flat) => flat.get(key).copied().map(AttributeValue::of_json),
        }
    }

    /// The first of `keys` that says something.
    pub(super) fn first<'k>(&self, keys: &[&'k str]) -> Option<(&'k str, AttributeValue<'a>)> {
        keys.iter().find_map(|key| {
            self.get(key)
                .filter(|value| !value.is_blank())
                .map(|value| (*key, value))
        })
    }

    /// The first of `keys` that says something, as a trimmed text.
    pub(super) fn first_text(&self, keys: &[&str]) -> String {
        self.first(keys)
            .map(|(_, value)| trim(&value.scalar_text()).to_string())
            .unwrap_or_default()
    }

    /// Like [`Self::first`], but a value that was a map is read back from the dotted keys it was
    /// flattened into. Only for what is a map by nature, as a tool's arguments are: below
    /// `gen_ai.prompt` are messages.
    pub(super) fn first_structured(&self, keys: &[&str]) -> Option<Value> {
        keys.iter().find_map(|key| {
            if let Some(value) = self.get(key).filter(|value| !value.is_blank()) {
                return Some(value.to_value());
            }
            let below = self.below(&format!("{key}."));
            let mut rebuilt = Map::new();
            for (rest, value) in &below {
                insert_at_path(&mut rebuilt, rest, value.to_value());
            }
            (!below.is_empty()).then_some(Value::Object(rebuilt))
        })
    }

    /// The attributes whose key starts with `prefix`, by the rest of their key.
    pub(super) fn below(&self, prefix: &str) -> Vec<(&str, AttributeValue<'a>)> {
        let from: (Bound<&str>, Bound<&str>) = (Bound::Included(prefix), Bound::Unbounded);
        match self {
            Self::Row { values, sent } => values
                .range::<str, _>(from)
                .map_while(|(key, text)| {
                    let rest = key.strip_prefix(prefix)?;
                    Some((rest, value_of_row(text, sent.is_nested(key))))
                })
                .collect(),
            Self::Json(flat) => flat
                .range::<str, _>(from)
                .map_while(|(key, &value)| {
                    let rest = key.strip_prefix(prefix)?;
                    Some((rest, AttributeValue::of_json(value)))
                })
                .collect(),
        }
    }
}

fn value_of_row(text: &str, was_list_or_map: bool) -> AttributeValue<'_> {
    if was_list_or_map {
        AttributeValue::JsonText(text)
    } else {
        AttributeValue::Text(text)
    }
}

fn flatten<'a>(map: &'a Map<String, Value>, prefix: &str, flat: &mut BTreeMap<String, &'a Value>) {
    for (key, value) in map {
        let full_key = if prefix.is_empty() {
            key.clone()
        } else {
            format!("{prefix}.{key}")
        };
        match value {
            Value::Object(nested) if full_key.len() <= LONGEST_NAME => {
                flatten(nested, &full_key, flat)
            }
            other => {
                flat.insert(full_key, other);
            }
        }
    }
}

/// Whether `text` has more than `max` characters, as JavaScript counts them.
pub(super) fn is_longer_than(text: &str, max: usize) -> bool {
    text.len() > max && utf16_len(text) > max
}

/// `text` as JSON, as `JSON.parse` reads it: half of a character, which a client that cut an
/// emoji in two writes as an escape (`"\ud83d"`) and a Rust string cannot hold, is U+FFFD.
pub(super) fn parse_json(text: &str) -> Option<Value> {
    json_in_a_record(text).or_else(|| json_in_a_record(&with_whole_characters(text)?))
}

/// `text` with each escape of half a character replaced; nothing when it has none.
fn with_whole_characters(text: &str) -> Option<String> {
    let mut whole = String::with_capacity(text.len());
    let mut rest = text;
    let mut replaced = false;
    while let Some(at) = rest.find('\\') {
        whole.push_str(&rest[..at]);
        rest = &rest[at..];
        let (kept, length) = match half_of_a_character(rest) {
            Some(0xd800..=0xdbff)
                if rest
                    .get(6..)
                    .and_then(half_of_a_character)
                    .is_some_and(|low| low >= 0xdc00) =>
            {
                (&rest[..12], 12)
            }
            Some(_) => {
                replaced = true;
                ("\\ufffd", 6)
            }
            None => {
                let escaped = rest[1..].chars().next().map_or(0, char::len_utf8);
                (&rest[..1 + escaped], 1 + escaped)
            }
        };
        whole.push_str(kept);
        rest = &rest[length..];
    }
    whole.push_str(rest);
    replaced.then_some(whole)
}

/// The UTF-16 surrogate `text` starts with as an escape.
pub(super) fn half_of_a_character(text: &str) -> Option<u16> {
    let digits = text.strip_prefix("\\u")?.get(..4)?;
    let unit = u16::from_str_radix(digits, 16).ok()?;
    (0xd800..=0xdfff).contains(&unit).then_some(unit)
}

/// The parts of a dotted name.
fn name_parts(name: &str) -> impl Iterator<Item = &str> {
    name.splitn(MAX_NAME_PARTS, '.')
}

/// Sets the value at a dotted path, making the maps on the way; what is no map there is replaced.
fn insert_at_path(root: &mut Map<String, Value>, path: &str, value: Value) {
    let mut cursor = root;
    let mut segments = name_parts(path).peekable();
    while let Some(segment) = segments.next() {
        if segments.peek().is_none() {
            cursor.insert(segment.to_string(), value);
            return;
        }
        let entry = cursor
            .entry(segment.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        let Value::Object(next) = entry else {
            return;
        };
        cursor = next;
    }
}

/// Rebuilds a value whose maps a flattening keyed by the whole path, below the attribute's key
/// (`[{"gen_ai.output.messages.role": "assistant"}]`), as rows written by the Node server have
/// them. Plain JSON has no such prefix and stays as it is.
pub(super) fn unprefix(value: Value, prefix: &str, depth: usize) -> Value {
    if depth > MAX_UNPREFIX_DEPTH {
        return value;
    }
    match value {
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| unprefix(item, prefix, depth + 1))
                .collect(),
        ),
        Value::Object(map) => {
            let dotted = format!("{prefix}.");
            let mut rebuilt = Map::new();
            for (key, child) in map {
                let below = key.strip_prefix(&dotted);
                let field = below.unwrap_or(&key);
                if field.is_empty() {
                    continue;
                }
                // Each part of a name taken apart is a map more.
                let levels = below.map_or(1, |path| name_parts(path).count());
                let child = unprefix(child, &format!("{dotted}{field}"), depth + levels);
                if below.is_some() {
                    insert_at_path(&mut rebuilt, field, child);
                } else {
                    rebuilt.insert(field.to_string(), child);
                }
            }
            Value::Object(rebuilt)
        }
        other => other,
    }
}

/// A text, a number or a flag as a text; nothing for what is none.
pub fn scalar_to_string(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        // A fraction as JavaScript writes it; a whole number keeps all its digits.
        Value::Number(number) => match number.as_f64().filter(|_| number.is_f64()) {
            Some(fraction) => number_to_string(fraction),
            None => number.to_string(),
        },
        Value::Bool(flag) => flag.to_string(),
        Value::Null | Value::Array(_) | Value::Object(_) => String::new(),
    }
}

/// A value as a person reads it: a text itself, a list or a map as indented JSON.
pub(super) fn value_to_text(value: Option<&Value>) -> String {
    match value {
        Some(list_or_map @ (Value::Array(_) | Value::Object(_))) => {
            serde_json::to_string_pretty(list_or_map).unwrap_or_default()
        }
        Some(scalar) => scalar_to_string(scalar),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::SentAs;
    use serde_json::json;

    #[test]
    fn a_map_is_read_by_its_dotted_keys_and_rebuilt_from_them() {
        let attributes = json!({
            "gen_ai": { "tool": { "call": { "arguments": { "city": "Paris", "units": "metric" } } } },
            "empty_str": "   ",
            "empty_arr": [],
            "flag": true,
            "num": 42
        });
        let reader = AttributeReader::of_json(Some(&attributes));
        assert!(reader.first(&["empty_str", "empty_arr"]).is_none());
        assert!(reader.first(&["empty_str", "empty_arr", "flag"]).is_some());
        assert_eq!(reader.first_text(&["num"]), "42");
        assert_eq!(reader.first_text(&["flag"]), "true");
        assert_eq!(
            reader.first_structured(&["gen_ai.tool.call.arguments"]),
            Some(json!({ "city": "Paris", "units": "metric" }))
        );

        let mut root = Map::new();
        root.insert("a".into(), json!("scalar"));
        insert_at_path(&mut root, "a.b.c", json!(9));
        assert_eq!(root["a"]["b"]["c"], json!(9));
    }

    #[test]
    fn what_a_very_long_name_holds_is_kept_as_one_value() {
        for (length, keys) in [(LONGEST_NAME, 2), (LONGEST_NAME + 1, 1)] {
            let name = "a".repeat(length);
            let attributes = json!({ &name: { "b": 1, "c": 2 } });
            let reader = AttributeReader::of_json(Some(&attributes));
            assert_eq!(reader.below(&name).len(), keys, "{length}");
        }
    }

    #[test]
    fn a_rows_text_is_no_list_but_what_was_sent_as_one_is() {
        let values = BTreeMap::from([
            ("listed".to_string(), "[]".to_string()),
            ("written".to_string(), "[]".to_string()),
        ]);
        let nested = SentAs::Nested {
            digits_are_numbers: false,
        };
        let sent = SentAttributes {
            own: BTreeMap::from([("listed".to_string(), nested)]),
            ..SentAttributes::default()
        };
        let reader = AttributeReader::Row {
            values: &values,
            sent: &sent,
        };
        assert_eq!(
            reader.first(&["listed", "written"]).map(|(key, _)| key),
            Some("written")
        );
        assert_eq!(reader.first_text(&["listed", "written"]), "[]");
        assert_eq!(reader.below("lis").len(), 1);
    }

    #[test]
    fn a_value_a_flattening_keyed_by_its_whole_path_is_put_back_together() {
        let prefixed = json!([{
            "gen_ai.prompt.content.text": "hi",
            "gen_ai.prompt.": "ignored-empty",
            "plain": 1
        }]);
        assert_eq!(
            unprefix(prefixed, "gen_ai.prompt", 0),
            json!([{ "content": { "text": "hi" }, "plain": 1 }])
        );
        // Deeper than anything is looked into.
        assert_eq!(
            unprefix(json!({ "p.k": "v" }), "p", MAX_UNPREFIX_DEPTH + 1),
            json!({ "p.k": "v" })
        );
    }

    #[test]
    fn a_text_that_holds_json_is_read_and_a_value_is_written_as_text() {
        let structured = |text: &str| AttributeValue::Text(text).to_structured("attr", 1024);
        assert_eq!(structured(r#" {"k":"v"} "#), json!({ "k": "v" }));
        assert_eq!(structured("{no json"), json!("{no json"));
        // An emoji a client cut in two.
        assert_eq!(
            structured(r#"["a\ud83d", "\ud83d\ude00"]"#),
            json!(["a\u{fffd}", "\u{1f600}"])
        );
        assert_eq!(
            AttributeValue::Json(&json!(42)).to_structured("attr", 1024),
            json!(42)
        );
        for (value, text) in [
            (Value::Null, ""),
            (json!(true), "true"),
            (json!(7), "7"),
            (json!(0.5), "0.5"),
            (json!({ "a": 1 }), "{\n  \"a\": 1\n}"),
        ] {
            assert_eq!(value_to_text(Some(&value)), text);
        }
        assert_eq!(value_to_text(None), "");
    }
}
