//! The bytes of a file, as the server holds them.
//!
//! Clients send and read bytes as JavaScript writes a `Buffer`, with a number for each byte:
//! `{"_type":"Buffer","value":{"type":"Buffer","data":[104,105]}}`. As JSON values those numbers
//! take 32 times the memory of the bytes. From reading a body until writing the answer the server
//! has them as base64 text instead, in the same envelope: `{"type":"Buffer","base64":"aGk="}`.

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde::de::{DeserializeSeed, Deserializer, Error, MapAccess, SeqAccess, Visitor};
use serde::{Serialize, Serializer};
use serde_json::{ordinary_key, Map, Number, Value};
use std::cell::Cell;
use std::fmt;

const TYPE_NAME: &str = "Buffer";
/// Where the server has the bytes, in place of the numbers in `data`.
pub(crate) const HELD_IN: &str = "base64";

/// `bytes` as the server holds them.
pub fn hold_bytes(bytes: &[u8]) -> Value {
    let held = Value::from_iter([
        ("type", Value::from(TYPE_NAME)),
        (HELD_IN, Value::from(STANDARD.encode(bytes))),
    ]);
    Value::from_iter([("_type", Value::from(TYPE_NAME)), ("value", held)])
}

/// What the envelope of a `Buffer` has under `name`; `None` for any other value.
fn in_buffer<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    let is_buffer =
        |of: &Value, kind: &str| of.get(kind).and_then(Value::as_str) == Some(TYPE_NAME);
    let inside = value.get("value")?;
    if !is_buffer(value, "_type") || !is_buffer(inside, "type") {
        return None;
    }
    inside.get(name)
}

/// The bytes of `value` when the server holds them.
fn held_bytes(value: &Value) -> Option<Vec<u8>> {
    STANDARD.decode(in_buffer(value, HELD_IN)?.as_str()?).ok()
}

/// The bytes of a `Buffer`, as a client sends it or as the server holds it; `None` for any other
/// value.
pub fn bytes_of_buffer(value: &Value) -> Option<Vec<u8>> {
    let sent = || {
        let numbers = in_buffer(value, "data")?.as_array()?;
        numbers.iter().map(byte_of).collect()
    };
    held_bytes(value).or_else(sent)
}

/// How many bytes of files the server holds in `value`.
pub fn length_of_held_bytes(value: &Value) -> usize {
    if let Some(Value::String(text)) = in_buffer(value, HELD_IN) {
        return base64::decoded_len_estimate(text.len());
    }
    match value {
        Value::Array(items) => items.iter().map(length_of_held_bytes).sum(),
        Value::Object(fields) => fields.values().map(length_of_held_bytes).sum(),
        _ => 0,
    }
}

fn byte_of(value: &Value) -> Option<u8> {
    u8::try_from(value.as_u64()?).ok()
}

/// Reads the JSON of a body. The bytes of each `Buffer` in it are held as [`hold_bytes`] has them,
/// everything else is read as `serde_json` reads it.
///
/// # Errors
/// When `json` is not one JSON value, and ([`serde_json::Error::is_data`]) when its lists hold
/// more than `most_items` beside the bytes of `Buffer`s.
pub fn read_holding_bytes(json: &[u8], most_items: usize) -> serde_json::Result<Value> {
    let mut reader = serde_json::Deserializer::from_slice(json);
    let any_value = AnyValue {
        items_left: &Cell::new(most_items),
    };
    let read = any_value.deserialize(&mut reader)?;
    reader.end()?;
    any_value.made_of(read)
}

/// A value while its body is read.
enum Read {
    Value(Value),
    /// A list of numbers from 0 to 255.
    Bytes(Vec<u8>),
    /// `{"type": "Buffer", "data": [...]}`.
    Buffer(Vec<u8>),
}

#[derive(Clone, Copy)]
struct AnyValue<'c> {
    /// How many items of lists may still become values.
    items_left: &'c Cell<usize>,
}

impl AnyValue<'_> {
    /// Counts `items` that become values.
    fn count<E: Error>(self, items: usize) -> Result<(), E> {
        let left = self.items_left.get().checked_sub(items);
        self.items_left
            .set(left.ok_or_else(|| E::custom("too many items"))?);
        Ok(())
    }

    /// `read` as a value, with one for each of its bytes.
    fn made_of<E: Error>(self, read: Read) -> Result<Value, E> {
        if let Read::Bytes(bytes) | Read::Buffer(bytes) = &read {
            self.count(bytes.len())?;
        }
        Ok(match read {
            Read::Value(value) => value,
            Read::Bytes(bytes) => bytes.into(),
            Read::Buffer(bytes) => {
                Value::from_iter([("type", Value::from(TYPE_NAME)), ("data", bytes.into())])
            }
        })
    }
}

impl<'de> DeserializeSeed<'de> for AnyValue<'_> {
    type Value = Read;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Read, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for AnyValue<'_> {
    type Value = Read;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_unit<E: Error>(self) -> Result<Read, E> {
        Ok(Read::Value(Value::Null))
    }

    fn visit_bool<E: Error>(self, value: bool) -> Result<Read, E> {
        Ok(Read::Value(value.into()))
    }

    fn visit_i64<E: Error>(self, value: i64) -> Result<Read, E> {
        Ok(Read::Value(value.into()))
    }

    fn visit_u64<E: Error>(self, value: u64) -> Result<Read, E> {
        Ok(Read::Value(value.into()))
    }

    fn visit_f64<E: Error>(self, value: f64) -> Result<Read, E> {
        Ok(Read::Value(Number::from_f64(value).into()))
    }

    fn visit_str<E: Error>(self, value: &str) -> Result<Read, E> {
        Ok(Read::Value(value.into()))
    }

    fn visit_string<E: Error>(self, value: String) -> Result<Read, E> {
        Ok(Read::Value(value.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<Read, A::Error> {
        let mut bytes = Vec::new();
        while let Some(item) = list.next_element_seed(self)? {
            let item = self.made_of(item)?;
            if let Some(byte) = byte_of(&item) {
                bytes.push(byte);
                continue;
            }
            self.count(bytes.len() + 1)?;
            let mut values: Vec<Value> = bytes.into_iter().map(Value::from).collect();
            values.push(item);
            while let Some(item) = list.next_element_seed(self)? {
                self.count(1)?;
                values.push(self.made_of(item)?);
            }
            return Ok(Read::Value(values.into()));
        }
        Ok(Read::Bytes(bytes))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Read, A::Error> {
        let mut map = Map::new();
        // The last field that may be a part of a `Buffer`, which is not made into values yet.
        let mut part: Option<(String, Read)> = None;
        while let Some(name) = fields.next_key()?.map(ordinary_key) {
            let read = fields.next_value_seed(self)?;
            // Of two fields with one name the last counts.
            part.take_if(|(earlier, _)| *earlier == name);
            if let Some((earlier, read)) = part.take_if(|_| is_part(&name, &read)) {
                map.insert(earlier, self.made_of(read)?);
            }
            if is_part(&name, &read) {
                map.remove(&name);
                part = Some((name, read));
            } else {
                map.insert(name, self.made_of(read)?);
            }
        }
        let is_all_but_the_part =
            |name: &str| map.len() == 1 && map.get(name).and_then(Value::as_str) == Some(TYPE_NAME);
        match part {
            Some((_, Read::Bytes(bytes))) if is_all_but_the_part("type") => {
                return Ok(Read::Buffer(bytes));
            }
            Some((_, Read::Buffer(bytes))) if is_all_but_the_part("_type") => {
                return Ok(Read::Value(hold_bytes(&bytes)));
            }
            Some((name, read)) => {
                map.insert(name, self.made_of(read)?);
            }
            None => {}
        }
        Ok(Read::Value(map.into()))
    }
}

/// Whether the field `name` with the value `read` may be a part of a `Buffer`.
fn is_part(name: &str, read: &Read) -> bool {
    match read {
        Read::Value(_) => false,
        Read::Bytes(_) => name == "data",
        Read::Buffer(_) => name == "value",
    }
}

/// A value as clients read it: written with a number for each byte that the server holds.
#[derive(Debug)]
pub struct AsSent<'a>(pub &'a Value);

impl AsSent<'_> {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The envelope clients read bytes in.
#[derive(Serialize)]
struct SentBuffer {
    #[serde(rename = "_type")]
    kind: &'static str,
    value: SentBytes,
}

#[derive(Serialize)]
struct SentBytes {
    data: Vec<u8>,
    #[serde(rename = "type")]
    kind: &'static str,
}

impl Serialize for AsSent<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(data) = held_bytes(self.0) {
            let kind = TYPE_NAME;
            let value = SentBytes { data, kind };
            return SentBuffer { kind, value }.serialize(serializer);
        }
        match self.0 {
            Value::Array(items) => serializer.collect_seq(items.iter().map(AsSent)),
            Value::Object(fields) => {
                serializer.collect_map(fields.iter().map(|(name, value)| (name, AsSent(value))))
            }
            value => value.serialize(serializer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_stored_json, STORED_JSON_LEVELS};
    use serde_json::json;

    /// `json` as it is read, and written again as clients read it.
    fn read_and_sent(json: &str) -> serde_json::Result<String> {
        read_holding_bytes(json.as_bytes(), 1000).map(|read| AsSent(&read).to_json())
    }

    #[test]
    fn bytes_are_held_as_text_and_sent_as_numbers() -> serde_json::Result<()> {
        let sent =
            json!({ "_type": "Buffer", "value": { "type": "Buffer", "data": [0, 104, 255] } });
        let held = json!({ "_type": "Buffer", "value": { "type": "Buffer", "base64": "AGj/" } });
        let body = |file: &Value| json!({ "data": { "file": file, "name": "a" }, "list": [file] });

        let read = read_holding_bytes(body(&sent).to_string().as_bytes(), 1)?;

        assert_eq!(read, body(&held));
        assert_eq!(serde_json::to_value(AsSent(&read))?, body(&sent));
        assert_eq!(length_of_held_bytes(&read), 6);
        for file in [&sent, &held] {
            assert_eq!(bytes_of_buffer(file), Some(vec![0, 104, 255]));
        }
        assert_eq!(hold_bytes(&[0, 104, 255]), held);
        assert_eq!(bytes_of_buffer(&hold_bytes(&[])), Some(Vec::new()));
        Ok(())
    }

    #[test]
    fn only_the_bytes_of_a_file_may_be_any_number() -> serde_json::Result<()> {
        let file = hold_bytes(&[7; 10]);
        let sent = AsSent(&file).to_json();
        let (of_no_kind, with_more) = (
            sent.replace(r#""_type":"Buffer","#, ""),
            sent.replace(r#""_type""#, r#""a":[1],"_type""#),
        );
        for (json, items) in [
            (sent.as_str(), 0),
            (&format!("[{sent},{sent}]"), 2),
            (r#"{"a":[1,2,3],"b":"text","c":4}"#, 3),
            (r#"{"data":[1,2,3],"data":[4]}"#, 1),
            (r#"[1,2,300,4,"text",{"a":null}]"#, 6),
            ("[[1,2],[],[300]]", 6),
            (&of_no_kind, 10),
            (&with_more, 11),
        ] {
            let read = read_holding_bytes(json.as_bytes(), items)?;
            assert_eq!(
                AsSent(&read).to_json(),
                AsSent(&serde_json::from_str(json)?).to_json()
            );
            let Some(fewer) = items.checked_sub(1) else {
                continue;
            };
            let refused = read_holding_bytes(json.as_bytes(), fewer);
            assert!(refused.is_err_and(|refusal| refusal.is_data()), "{json}");
        }
        let no_json = read_holding_bytes(b"[1", 0);
        assert!(no_json.is_err_and(|refusal| !refusal.is_data()));
        Ok(())
    }

    #[test]
    fn a_body_says_the_same_whether_or_not_it_holds_bytes() -> serde_json::Result<()> {
        let bodies = [
            "null",
            r#"{"a":[],"b":{},"c":[1,2,300,4],"d":[1,-1,1.5,1e3,true,null,"x",[7]],"e":[[1,2],[3]]}"#,
            r#"{"data":[1,2],"value":{"type":"Buffer","data":[3]},"data2":[1]}"#,
            r#"{"value":{"data":[3],"type":"Buffer"},"_type":"Buffer"}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":[]}}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":[1,256]}}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":"aGk="}}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":[1],"more":2}}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","base64":"no!"}}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":[1]},"more":2}"#,
            r#"{"_type":"Buffer","value":{"type":"Buffer","data":[1]},"value":5}"#,
            r#"{"data":[1],"data":"last","value":1,"value":{"type":"Buffer","data":[2]}}"#,
            r#"{"type":"Buffer","data":[1,2]}"#,
        ];
        for body in bodies {
            let plain: Value = serde_json::from_str(body)?;
            assert_eq!(read_and_sent(body)?, plain.to_string(), "{body}");
        }
        let nested = |levels: usize| r#"{"a":["#.repeat(levels) + &"]}".repeat(levels);
        assert_eq!(read_and_sent(&nested(63))?, nested(63));
        // Stored JSON may nest deeper than a body.
        let stored = read_stored_json(&nested(STORED_JSON_LEVELS / 2)).unwrap_or_default();
        assert_eq!(AsSent(&stored).to_json(), nested(STORED_JSON_LEVELS / 2));
        for body in ["", "{", "[1,]", "[1] 2", r#"{"data":[1,2}"#, &nested(64)] {
            let plain = serde_json::from_str::<Value>(body).map_err(|error| error.to_string());
            let read = read_and_sent(body).map_err(|error| error.to_string());
            assert_eq!(read.err(), plain.err(), "{body}");
        }
        Ok(())
    }
}
