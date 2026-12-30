//! The JSON a request is read into before its records are made of it. A `serde_json::Value`
//! would take more, as each of its objects has room for eleven fields.

use super::memory::{list_bytes, text_bytes};
use super::*;
use serde::de::{MapAccess, SeqAccess, Visitor};
use serde::Deserializer;
use serde_json::Number;
use std::fmt;

/// A JSON value that takes no more than it holds.
#[derive(Debug, PartialEq)]
pub(super) enum JsonValue {
    Null,
    Bool(bool),
    Number(Number),
    String(Box<str>),
    Array(Box<[JsonValue]>),
    Object(JsonMap),
}

/// An object's fields, as they were sent.
#[derive(Debug, PartialEq)]
pub(super) struct JsonMap(Box<[(Box<str>, JsonValue)]>);

impl JsonMap {
    /// The value of a field: the last one where it is sent more than once.
    pub(super) fn get(&self, name: &str) -> Option<&JsonValue> {
        let mut last_first = self.0.iter().rev();
        last_first
            .find(|(field, _)| field.as_ref() == name)
            .map(|(_, value)| value)
    }
}

impl JsonValue {
    pub(super) fn as_object(&self) -> Option<&JsonMap> {
        match self {
            Self::Object(fields) => Some(fields),
            _ => None,
        }
    }

    pub(super) fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub(super) fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    pub(super) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(value) => Some(*value),
            _ => None,
        }
    }
}

impl<'de> Deserialize<'de> for JsonValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = JsonValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_unit<E>(self) -> Result<JsonValue, E> {
        Ok(JsonValue::Null)
    }

    fn visit_bool<E>(self, value: bool) -> Result<JsonValue, E> {
        Ok(JsonValue::Bool(value))
    }

    fn visit_i64<E>(self, value: i64) -> Result<JsonValue, E> {
        Ok(JsonValue::Number(value.into()))
    }

    fn visit_u64<E>(self, value: u64) -> Result<JsonValue, E> {
        Ok(JsonValue::Number(value.into()))
    }

    fn visit_f64<E>(self, value: f64) -> Result<JsonValue, E> {
        Ok(Number::from_f64(value).map_or(JsonValue::Null, JsonValue::Number))
    }

    fn visit_str<E>(self, text: &str) -> Result<JsonValue, E> {
        Ok(JsonValue::String(text.into()))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<JsonValue, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = list.next_element()? {
            items.push(item);
        }
        Ok(JsonValue::Array(items.into()))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<JsonValue, A::Error> {
        let mut fields = Vec::new();
        while let Some(field) = object.next_entry()? {
            fields.push(field);
        }
        Ok(JsonValue::Object(JsonMap(fields.into())))
    }
}

/// What JSON takes in memory: what it is read into, and the records that are made of it.
#[derive(Default)]
pub(super) struct JsonSize {
    pub(super) bytes: usize,
    is_object: bool,
    /// How many of a list's items are objects.
    objects: usize,
}

/// The name of a field, and what each object of a list of that name takes as a record.
struct FieldName {
    bytes: usize,
    record: usize,
}

impl<'de> Deserialize<'de> for JsonSize {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(SizeVisitor)
    }
}

struct SizeVisitor;

impl<'de> Visitor<'de> for SizeVisitor {
    type Value = JsonSize;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_unit<E>(self) -> Result<JsonSize, E> {
        Ok(JsonSize::default())
    }

    fn visit_bool<E>(self, _: bool) -> Result<JsonSize, E> {
        Ok(JsonSize::default())
    }

    fn visit_i64<E>(self, _: i64) -> Result<JsonSize, E> {
        Ok(JsonSize::default())
    }

    fn visit_u64<E>(self, _: u64) -> Result<JsonSize, E> {
        Ok(JsonSize::default())
    }

    fn visit_f64<E>(self, _: f64) -> Result<JsonSize, E> {
        Ok(JsonSize::default())
    }

    fn visit_str<E>(self, text: &str) -> Result<JsonSize, E> {
        Ok(JsonSize {
            bytes: 2 * text_bytes(text.len()),
            ..JsonSize::default()
        })
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<JsonSize, A::Error> {
        let mut size = JsonSize::default();
        while let Some(item) = list.next_element::<JsonSize>()? {
            size.bytes += item.bytes + size_of::<JsonValue>() + size_of::<u64>();
            size.objects += usize::from(item.is_object);
        }
        Ok(size)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<JsonSize, A::Error> {
        let mut size = JsonSize {
            is_object: true,
            ..JsonSize::default()
        };
        while let Some((name, value)) = object.next_entry::<FieldName, JsonSize>()? {
            size.bytes += size_of::<(Box<str>, JsonValue)>() + name.bytes;
            size.bytes += value.bytes + list_bytes(value.objects, name.record);
        }
        Ok(size)
    }
}

impl<'de> Deserialize<'de> for FieldName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(NameVisitor)
    }
}

struct NameVisitor;

impl Visitor<'_> for NameVisitor {
    type Value = FieldName;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the name of a field")
    }

    fn visit_str<E>(self, name: &str) -> Result<FieldName, E> {
        Ok(FieldName {
            bytes: text_bytes(name.len()),
            record: match name {
                "attributes" | "values" => size_of::<KeyValue>(),
                // The largest record there is.
                _ => size_of::<OtlpSpan>(),
            },
        })
    }
}
