//! JSON the server stores: made so that PostgreSQL takes it, and read back however deep it nests.
//!
//! serde_json reads 127 levels and refuses the next. A request's body may use nearly all of
//! them and is then stored inside something else (a queue job's payload, a row): a document
//! written without complaint that could never be read again. Node had no such limit, and what
//! it stored may nest deeper still.

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use std::borrow::Cow;
use std::fmt;

/// How many levels of a stored document are read: what the last of them nests reads as
/// `null`. Twice what a request can send, and little enough for any thread's stack.
pub const STORED_JSON_LEVELS: usize = 256;

/// How serde_json words its own limit.
const RECURSION_LIMIT: &str = "recursion limit exceeded";

/// Reads `text`, JSON the server stored: fails only where it is no JSON, and never for how
/// deep it nests ([`STORED_JSON_LEVELS`]).
pub fn read_stored_json(text: &str) -> Result<Value, serde_json::Error> {
    match serde_json::from_str(text) {
        Err(err) if err.to_string().starts_with(RECURSION_LIMIT) => {}
        read => return read,
    }
    let mut json = serde_json::Deserializer::from_str(text);
    // `Levels` keeps the limit in its place: past it nothing is read into, and serde_json
    // skips a value without recursing.
    json.disable_recursion_limit();
    let value = Levels(STORED_JSON_LEVELS).deserialize(&mut json)?;
    json.end()?;
    Ok(value)
}

/// What stands for a character PostgreSQL cannot store (`UNSTORABLE_CHARACTER_REPLACEMENT`).
const REPLACEMENT: &str = "\u{FFFD}";

/// `text` as PostgreSQL stores it (`toStorableText`): it takes no null character, in a `text`
/// column or in a `jsonb` one, and refuses the whole statement that holds one. (Half of a
/// surrogate pair, which it does not take either, is never in a Rust text.)
pub fn storable_text(text: &str) -> Cow<'_, str> {
    if text.contains('\0') {
        Cow::Owned(text.replace('\0', REPLACEMENT))
    } else {
        Cow::Borrowed(text)
    }
}

/// `value` as a `jsonb` column stores it (`toStorableJson`): every text and every key
/// [`storable_text`]. A key that was sent so wins over one that only becomes it.
pub fn storable_json(value: &Value) -> Cow<'_, Value> {
    if is_storable(value) {
        Cow::Borrowed(value)
    } else {
        Cow::Owned(made_storable(value))
    }
}

fn is_storable(value: &Value) -> bool {
    match value {
        Value::String(text) => !text.contains('\0'),
        Value::Array(items) => items.iter().all(is_storable),
        Value::Object(fields) => fields
            .iter()
            .all(|(key, value)| !key.contains('\0') && is_storable(value)),
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
    }
}

fn made_storable(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(storable_text(text).into_owned()),
        Value::Array(items) => Value::Array(items.iter().map(made_storable).collect()),
        Value::Object(fields) => {
            let mut stored = Map::new();
            for (key, value) in fields {
                let name = storable_text(key);
                let gives_way = matches!(name, Cow::Owned(_)) && fields.contains_key(&*name);
                if !gives_way && !stored.contains_key(&*name) {
                    stored.insert(name.into_owned(), made_storable(value));
                }
            }
            Value::Object(stored)
        }
        other => other.clone(),
    }
}

/// Reads a value whose lists and objects may nest this many levels.
struct Levels(usize);

impl<'de> DeserializeSeed<'de> for Levels {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, json: D) -> Result<Value, D::Error> {
        json.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Levels {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(Value::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Value, E> {
        Ok(Number::from_f64(value).map_or(Value::Null, Value::Number))
    }

    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(Value::String(value.to_string()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Value, A::Error> {
        let Some(left) = self.0.checked_sub(1) else {
            while list.next_element::<IgnoredAny>()?.is_some() {}
            return Ok(Value::Null);
        };
        let mut items = Vec::new();
        while let Some(item) = list.next_element_seed(Self(left))? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<Value, A::Error> {
        let Some(left) = self.0.checked_sub(1) else {
            while object.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            return Ok(Value::Null);
        };
        let mut entries = Map::new();
        while let Some(key) = object.next_key::<String>()? {
            entries.insert(key, object.next_value_seed(Self(left))?);
        }
        Ok(Value::Object(entries))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// `inner` inside `levels` objects, as text.
    fn nested(levels: usize, inner: &str) -> String {
        format!("{}{inner}{}", r#"{"a":"#.repeat(levels), "}".repeat(levels))
    }

    /// What `levels` levels of `"a"` hold.
    fn inside(mut value: &Value, levels: usize) -> Option<&Value> {
        for _ in 0..levels {
            value = value.get("a")?;
        }
        Some(value)
    }

    #[test]
    fn a_document_serde_json_refuses_for_its_depth_is_read_whole() -> TestResult {
        let leaf = r#"{"text":"é\n","list":[1,-2,2.5,true,null,[]],"big":18446744073709551615}"#;
        // The leaf has three levels of its own.
        for levels in [0, 1, 124, 125, 127, 128, 200, STORED_JSON_LEVELS - 3] {
            let text = nested(levels, leaf);
            let read = read_stored_json(&text)?;
            assert_eq!(
                inside(&read, levels),
                Some(&serde_json::from_str::<Value>(leaf)?),
                "{levels} levels"
            );
            // And it is written as it was read.
            assert_eq!(read_stored_json(&serde_json::to_string(&read)?)?, read);
        }
        Ok(())
    }

    #[test]
    fn what_nests_deeper_than_is_read_is_null_and_harms_nothing() -> TestResult {
        let read = read_stored_json(&nested(STORED_JSON_LEVELS + 1, "1"))?;
        assert_eq!(inside(&read, STORED_JSON_LEVELS), Some(&Value::Null));

        // A hundred times what a thread's stack holds of them, beside something shallow.
        let levels = 200_000;
        let text = format!(
            r#"{{"deep":{}{},"near":[1]}}"#,
            "[".repeat(levels),
            "]".repeat(levels)
        );
        let read = read_stored_json(&text)?;
        assert_eq!(read["near"], json!([1]));
        assert!(read["deep"].is_array());
        Ok(())
    }

    #[test]
    fn a_null_character_is_replaced_in_texts_and_keys_at_any_depth() {
        let sent = json!({
            "query\0": "line one\0line two",
            "keep\u{FFFD}": "original",
            "keep\0": "colliding",
            "nested": [{ "a\0b": ["c\0d", 1, null, true] }],
        });
        assert_eq!(
            *storable_json(&sent),
            json!({
                "query\u{FFFD}": "line one\u{FFFD}line two",
                "keep\u{FFFD}": "original",
                "nested": [{ "a\u{FFFD}b": ["c\u{FFFD}d", 1, null, true] }],
            })
        );
        // What PostgreSQL takes as it is, is not copied.
        let plain = json!({ "a": ["\u{FFFD}", 1.5, { "b": null }] });
        assert!(matches!(storable_json(&plain), Cow::Borrowed(_)));
        assert!(matches!(storable_text("plain"), Cow::Borrowed(_)));
    }

    #[test]
    fn what_is_no_json_is_refused_at_any_depth() {
        for text in ["", "{", "[1,]", "{} x"] {
            assert!(read_stored_json(text).is_err(), "{text}");
        }
        assert!(read_stored_json(&nested(140, "nope")).is_err());
        assert!(read_stored_json(&format!("{} x", nested(140, "1"))).is_err());
        assert!(read_stored_json(&nested(300, "[1")).is_err());
    }
}
