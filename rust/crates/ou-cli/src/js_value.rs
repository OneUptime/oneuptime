//! JSON as Node's CLI held it: each object's keys in JavaScript's order, which is the order
//! `JSON.parse` read them in and the order an object literal writes them in, where
//! `serde_json::Value` sorts them. The CLI prints an answer with its keys in the order the
//! server sent them, and its own answers with their keys in the order Node wrote them, as
//! `packages/CLI` did (#14645).
//!
//! The order is kept here rather than by `serde_json`'s `preserve_order` feature: Cargo turns
//! a feature on for every crate of a build, so the server, built with the CLI in the
//! workspace and in the CLI's tests, would change the order of its own JSON with it.

use crate::printable::printable_json;
use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};
use serde_json::value::RawValue;
use serde_json::{Number, Value};
use std::collections::HashMap;
use std::fmt;

/// A JSON value whose objects keep their keys in JavaScript's order ([`JsObject`]). Two
/// values are equal only when their keys are in the same order too.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum JsValue {
    /// `null`.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// A number, as `serde_json` reads and writes it.
    Number(Number),
    /// Text.
    String(String),
    /// A list.
    Array(Vec<JsValue>),
    /// An object.
    Object(JsObject),
}

/// An object's keys and their values in the order JavaScript gives an object's keys: the
/// keys that are array indexes (`"0"` to `"4294967294"`, written as JavaScript writes the
/// number) first, by their value, then every other key in the order it was first set. Setting
/// a key again changes its value, not its place, as `JSON.parse` does with a key given twice.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JsObject {
    entries: Vec<(String, JsValue)>,
}

/// `key` as an array index: `0` to `2^32 - 2`, written as JavaScript writes the number, which
/// JavaScript orders before an object's other keys.
pub fn array_index(key: &str) -> Option<u64> {
    if !key.starts_with(|first: char| first.is_ascii_digit()) {
        return None;
    }
    let index: u64 = key.parse().ok()?;
    (index < u64::from(u32::MAX) && index.to_string() == key).then_some(index)
}

/// Where a key goes among an object's keys: array indexes first, by their value.
fn place_of(key: &str) -> (u8, u64) {
    array_index(key).map_or((1, 0), |index| (0, index))
}

impl JsObject {
    /// An object with no keys.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `key` to `value`, as `object[key] = value` does: a key set before keeps its place.
    pub fn insert(&mut self, key: impl Into<String>, value: JsValue) {
        let key = key.into();
        if let Some(entry) = self.entries.iter_mut().find(|(set, _)| *set == key) {
            entry.1 = value;
            return;
        }
        let place = place_of(&key);
        let at = self
            .entries
            .iter()
            .position(|(set, _)| place_of(set) > place)
            .unwrap_or(self.entries.len());
        self.entries.insert(at, (key, value));
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        self.entries
            .iter()
            .find(|(set, _)| set == key)
            .map(|(_, value)| value)
    }

    /// Whether `key` is set.
    pub fn contains_key(&self, key: &str) -> bool {
        self.get(key).is_some()
    }

    /// How many keys are set.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no key is set.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The keys and their values, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &JsValue)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    /// The keys, in order (`Object.keys`).
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(key, _)| key.as_str())
    }
}

/// Whether a key is set twice: by comparing each with those before it when there are few,
/// else by sorting them.
fn has_a_key_twice(entries: &[(String, JsValue)]) -> bool {
    if entries.len() <= 16 {
        return entries
            .iter()
            .enumerate()
            .any(|(at, (key, _))| entries[..at].iter().any(|(earlier, _)| earlier == key));
    }
    let mut keys: Vec<&str> = entries.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    keys.windows(2).any(|pair| pair[0] == pair[1])
}

impl FromIterator<(String, JsValue)> for JsObject {
    /// The keys set in the order given, as [`JsObject::insert`] sets each, without comparing
    /// each key with every other one in an object of many.
    fn from_iter<I: IntoIterator<Item = (String, JsValue)>>(entries: I) -> Self {
        let mut entries: Vec<(String, JsValue)> = entries.into_iter().collect();
        if has_a_key_twice(&entries) {
            // Each key once, in its first place, with its last value.
            let mut kept: Vec<(String, JsValue)> = Vec::with_capacity(entries.len());
            let mut places: HashMap<String, usize> = HashMap::new();
            for (key, value) in entries {
                match places.get(&key).and_then(|at| kept.get_mut(*at)) {
                    Some(entry) => entry.1 = value,
                    None => {
                        places.insert(key.clone(), kept.len());
                        kept.push((key, value));
                    }
                }
            }
            entries = kept;
        }
        if entries.iter().any(|(key, _)| array_index(key).is_some()) {
            // A stable sort: array indexes first, by their value; every other key stays put.
            entries.sort_by_key(|(key, _)| place_of(key));
        }
        Self { entries }
    }
}

impl JsValue {
    /// `JSON.parse(text)`, as `serde_json` reads JSON.
    pub fn parse(text: &str) -> serde_json::Result<Self> {
        serde_json::from_str(text)
    }

    /// The value of `key`, of an object.
    pub fn get(&self, key: &str) -> Option<&JsValue> {
        self.as_object().and_then(|object| object.get(key))
    }

    /// The object, of an object.
    pub fn as_object(&self) -> Option<&JsObject> {
        match self {
            Self::Object(object) => Some(object),
            _ => None,
        }
    }

    /// The items, of a list.
    pub fn as_array(&self) -> Option<&Vec<JsValue>> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    /// The text, of text.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    /// The value, of `true` or `false`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(flag) => Some(*flag),
            _ => None,
        }
    }

    /// Whether it is `null`.
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// The value as `serde_json` holds it, its keys sorted: for reading, not for printing.
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(flag) => Value::Bool(*flag),
            Self::Number(number) => Value::Number(number.clone()),
            Self::String(text) => Value::String(text.clone()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(object) => Value::Object(
                object
                    .iter()
                    .map(|(key, value)| (key.to_string(), value.to_value()))
                    .collect(),
            ),
        }
    }
}

impl From<&Value> for JsValue {
    /// A `serde_json::Value`, whose keys are sorted: they stay so, but for array indexes,
    /// which come first. Nothing is left of the order they were read in.
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(number) => Self::Number(number.clone()),
            Value::String(text) => Self::String(text.clone()),
            Value::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            Value::Object(map) => Self::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

/// `String(number)`: a number as JavaScript writes it, in a template, a table cell or JSON:
/// whole numbers without a fraction, an exponent past `1e21` and under `1e-6` with its sign
/// (`1e+21`, `1.5e-7`), and `NaN`, `Infinity` and `-Infinity` by name.
pub fn js_number_text(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_string();
    }
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_string();
    }
    if number == 0.0 {
        return "0".to_string();
    }
    let magnitude = number.abs();
    if !(1e-6..1e21).contains(&magnitude) {
        let text = format!("{number:e}");
        return match text.split_once('e') {
            Some((mantissa, exponent)) if !exponent.starts_with('-') => {
                format!("{mantissa}e+{exponent}")
            }
            _ => text,
        };
    }
    format!("{number}")
}

/// A JSON number as JavaScript writes the double `JSON.parse` reads it as: `80.0` is `80`,
/// `1.5E3` is `1500`, `1e21` is `1e+21`, and a whole number past `2^53` is rounded (#14781).
pub fn number_text(number: &Number) -> String {
    js_number_text(number.as_f64().unwrap_or_default())
}

impl fmt::Display for JsValue {
    /// Its JSON, as `serde_json` writes it, its keys in order: on one line, or, with `{:#}`,
    /// indented by two spaces as `JSON.stringify(value, null, 2)` indents it. The control
    /// characters JSON lets stand are escapes in it ([`printable_json`]).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = if f.alternate() {
            serde_json::to_string_pretty(self)
        } else {
            serde_json::to_string(self)
        };
        f.write_str(&printable_json(text.map_err(|_| fmt::Error)?))
    }
}

impl Serialize for JsValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(flag) => serializer.serialize_bool(*flag),
            // `JSON.stringify` writes the number as `String(number)` does.
            Self::Number(number) => match RawValue::from_string(number_text(number)) {
                Ok(text) => text.serialize(serializer),
                Err(_) => number.serialize(serializer),
            },
            Self::String(text) => serializer.serialize_str(text),
            Self::Array(items) => {
                let mut list = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    list.serialize_element(item)?;
                }
                list.end()
            }
            Self::Object(object) => object.serialize(serializer),
        }
    }
}

impl Serialize for JsObject {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (key, value) in &self.entries {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for JsValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsValueVisitor)
    }
}

/// Reads any JSON value, as `serde_json::Value` reads one, keeping the order of its keys.
struct JsValueVisitor;

impl<'de> Visitor<'de> for JsValueVisitor {
    type Value = JsValue;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any JSON value")
    }

    fn visit_bool<E: de::Error>(self, flag: bool) -> Result<JsValue, E> {
        Ok(JsValue::Bool(flag))
    }

    fn visit_i64<E: de::Error>(self, number: i64) -> Result<JsValue, E> {
        Ok(JsValue::Number(number.into()))
    }

    fn visit_u64<E: de::Error>(self, number: u64) -> Result<JsValue, E> {
        Ok(JsValue::Number(number.into()))
    }

    fn visit_f64<E: de::Error>(self, number: f64) -> Result<JsValue, E> {
        Ok(Number::from_f64(number).map_or(JsValue::Null, JsValue::Number))
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<JsValue, E> {
        Ok(JsValue::String(text.to_string()))
    }

    fn visit_string<E: de::Error>(self, text: String) -> Result<JsValue, E> {
        Ok(JsValue::String(text))
    }

    fn visit_none<E: de::Error>(self) -> Result<JsValue, E> {
        Ok(JsValue::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<JsValue, D::Error> {
        JsValue::deserialize(deserializer)
    }

    fn visit_unit<E: de::Error>(self) -> Result<JsValue, E> {
        Ok(JsValue::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut list: A) -> Result<JsValue, A::Error> {
        let mut items = Vec::new();
        while let Some(item) = list.next_element()? {
            items.push(item);
        }
        Ok(JsValue::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<JsValue, A::Error> {
        let mut entries = Vec::new();
        while let Some(entry) = map.next_entry::<String, JsValue>()? {
            entries.push(entry);
        }
        Ok(JsValue::Object(entries.into_iter().collect()))
    }
}

/// What [`js!`] makes of a value it is given, which it takes by reference, as
/// `serde_json::json!` takes its values.
pub trait ToJs {
    /// The value as JSON.
    fn to_js(&self) -> JsValue;
}

impl ToJs for JsValue {
    fn to_js(&self) -> JsValue {
        self.clone()
    }
}

impl ToJs for JsObject {
    fn to_js(&self) -> JsValue {
        JsValue::Object(self.clone())
    }
}

impl ToJs for str {
    fn to_js(&self) -> JsValue {
        JsValue::String(self.to_string())
    }
}

impl ToJs for String {
    fn to_js(&self) -> JsValue {
        JsValue::String(self.clone())
    }
}

impl ToJs for bool {
    fn to_js(&self) -> JsValue {
        JsValue::Bool(*self)
    }
}

macro_rules! whole_numbers_to_js {
    ($($kind:ty),*) => {
        $(impl ToJs for $kind {
            fn to_js(&self) -> JsValue {
                JsValue::Number(Number::from(*self))
            }
        })*
    };
}

whole_numbers_to_js!(u8, u16, u32, u64, usize, i8, i16, i32, i64, isize);

impl ToJs for f64 {
    /// A number, or `null` for one JSON has not (`NaN`, `Infinity`), as `JSON.stringify`
    /// writes them.
    fn to_js(&self) -> JsValue {
        Number::from_f64(*self).map_or(JsValue::Null, JsValue::Number)
    }
}

impl<T: ToJs + ?Sized> ToJs for &T {
    fn to_js(&self) -> JsValue {
        (**self).to_js()
    }
}

impl<T: ToJs> ToJs for Option<T> {
    /// The value, or `null` for none.
    fn to_js(&self) -> JsValue {
        self.as_ref().map_or(JsValue::Null, ToJs::to_js)
    }
}

impl<T: ToJs> ToJs for [T] {
    fn to_js(&self) -> JsValue {
        JsValue::Array(self.iter().map(ToJs::to_js).collect())
    }
}

impl<T: ToJs, const N: usize> ToJs for [T; N] {
    fn to_js(&self) -> JsValue {
        self.as_slice().to_js()
    }
}

impl<T: ToJs> ToJs for Vec<T> {
    fn to_js(&self) -> JsValue {
        self.as_slice().to_js()
    }
}

/// An object, as Node's object literals write one: `js!({ "name": name, "isCurrent": true })`
/// sets its keys in the order written, each to its value as [`ToJs`] makes it.
macro_rules! js {
    ({ $($key:literal : $value:expr),* $(,)? }) => {{
        #[allow(unused_mut)]
        let mut object = $crate::js_value::JsObject::new();
        $(object.insert($key, $crate::js_value::ToJs::to_js(&$value));)*
        $crate::js_value::JsValue::Object(object)
    }};
}

pub(crate) use js;

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// An object with array indexes, ordinary keys, a key given twice and keys that only look
    /// like numbers, nested, and what Node 26's `JSON.stringify(JSON.parse(text), null, 2)`
    /// and `JSON.stringify(JSON.parse(text))` printed for it.
    const SENT: &str = r#"{"b":1,"10":2,"a":{"z":1,"y":[{"k":1,"j":2}]},"2":3,"b":4,"01":5,"4294967295":6,"4294967294":7,"-1":8,"1.5":9,"0":10}"#;

    #[test]
    fn json_is_read_and_written_in_javascripts_order() -> TestResult {
        let value = JsValue::parse(SENT)?;
        assert_eq!(
            format!("{value:#}"),
            [
                "{",
                "  \"0\": 10,",
                "  \"2\": 3,",
                "  \"10\": 2,",
                "  \"4294967294\": 7,",
                "  \"b\": 4,",
                "  \"a\": {",
                "    \"z\": 1,",
                "    \"y\": [",
                "      {",
                "        \"k\": 1,",
                "        \"j\": 2",
                "      }",
                "    ]",
                "  },",
                "  \"01\": 5,",
                "  \"4294967295\": 6,",
                "  \"-1\": 8,",
                "  \"1.5\": 9",
                "}",
            ]
            .join("\n")
        );
        assert_eq!(
            value.to_string(),
            r#"{"0":10,"2":3,"10":2,"4294967294":7,"b":4,"a":{"z":1,"y":[{"k":1,"j":2}]},"01":5,"4294967295":6,"-1":8,"1.5":9}"#
        );
        let keys: Vec<&str> = value.as_object().ok_or("an object")?.keys().collect();
        assert_eq!(
            keys,
            [
                "0",
                "2",
                "10",
                "4294967294",
                "b",
                "a",
                "01",
                "4294967295",
                "-1",
                "1.5"
            ]
        );
        Ok(())
    }

    #[test]
    fn a_long_object_with_a_key_given_twice_keeps_its_first_place_and_last_value() -> TestResult {
        let keys: Vec<String> = (0..40).map(|n| format!("k{}", 40 - n)).collect();
        let mut text: Vec<String> = keys.iter().map(|key| format!("\"{key}\":1")).collect();
        text.push("\"k30\":2".to_string());
        text.push("\"7\":3".to_string());
        let value = JsValue::parse(&format!("{{{}}}", text.join(",")))?;
        let object = value.as_object().ok_or("an object")?;
        assert_eq!(object.len(), 41);
        let read: Vec<&str> = object.keys().collect();
        let expected: Vec<&str> = std::iter::once("7")
            .chain(keys.iter().map(String::as_str))
            .collect();
        assert_eq!(read, expected);
        assert_eq!(object.get("k30"), Some(&JsValue::Number(2.into())));
        Ok(())
    }

    #[test]
    fn keys_set_one_by_one_take_javascripts_places() {
        // `o.title = 1; o["7"] = 2; o.eventType = 3; o["3"] = 4; o.title = 5`, which Node
        // printed as {"3":4,"7":2,"title":5,"eventType":3}.
        let mut object = JsObject::new();
        object.insert("title", JsValue::from(&Value::from(1)));
        object.insert("7", JsValue::from(&Value::from(2)));
        object.insert("eventType", JsValue::from(&Value::from(3)));
        object.insert("3", JsValue::from(&Value::from(4)));
        object.insert("title", JsValue::from(&Value::from(5)));
        assert_eq!(
            JsValue::Object(object).to_string(),
            r#"{"3":4,"7":2,"title":5,"eventType":3}"#
        );
    }

    #[test]
    fn array_indexes_are_written_as_javascript_writes_the_number() {
        for (key, index) in [
            ("0", Some(0)),
            ("7", Some(7)),
            ("4294967294", Some(4_294_967_294)),
            ("4294967295", None),
            ("01", None),
            ("+1", None),
            ("-0", None),
            ("1e3", None),
            (" 1", None),
            ("", None),
            ("18446744073709551616", None),
        ] {
            assert_eq!(array_index(key), index, "{key:?}");
        }
    }

    #[test]
    fn the_macro_writes_keys_in_the_order_given() {
        let name = String::from("prod");
        let missing: Option<&str> = None;
        let value = js!({
            "name": name,
            "isCurrent": true,
            "count": 3_usize,
            "share": 0.5,
            "nothing": missing,
            "tags": ["a", "b"],
            "state": js!({ "_id": "s1", "name": "Open" }),
            "empty": js!({}),
        });
        assert_eq!(
            value.to_string(),
            r#"{"name":"prod","isCurrent":true,"count":3,"share":0.5,"nothing":null,"tags":["a","b"],"state":{"_id":"s1","name":"Open"},"empty":{}}"#
        );
        // Taken by reference, as `json!` takes it.
        assert_eq!(name, "prod");
        assert_eq!(f64::NAN.to_js(), JsValue::Null);
    }

    #[test]
    fn values_read_the_same_as_serde_json_reads_them() -> TestResult {
        let text = r#"{"b":[1,-2,3.5,1e400000000],"a":null}"#;
        assert!(JsValue::parse(text).is_err());
        assert!(serde_json::from_str::<Value>(text).is_err());
        let text = r#"{"z":[1,-2,3.5,12345678901234567890123,"x",true,null,{}],"a":{"c":1,"b":"é"},"z":0}"#;
        let value = JsValue::parse(text)?;
        assert_eq!(value.to_value(), serde_json::from_str::<Value>(text)?);
        assert_eq!(value.to_string(), r#"{"z":0,"a":{"c":1,"b":"é"}}"#);
        // A `serde_json::Value`'s keys come sorted, as it holds them.
        let sorted = JsValue::from(&serde_json::from_str::<Value>(text)?);
        assert_eq!(sorted.to_string(), r#"{"a":{"b":"é","c":1},"z":0}"#);
        assert_eq!(sorted.to_value(), value.to_value());
        assert_ne!(sorted, value);
        for (text, expected) in [("[]", "[]"), ("{}", "{}"), ("\"x\"", "\"x\"")] {
            assert_eq!(format!("{:#}", JsValue::parse(text)?), expected, "{text}");
        }
        Ok(())
    }

    #[test]
    fn reading_an_answer_gives_its_values() -> TestResult {
        let value = JsValue::parse(r#"{"data":[{"name":"a","ok":true}],"count":1}"#)?;
        let rows = value
            .get("data")
            .and_then(JsValue::as_array)
            .ok_or("rows")?;
        assert_eq!(rows[0].get("name").and_then(JsValue::as_str), Some("a"));
        assert_eq!(rows[0].get("ok").and_then(JsValue::as_bool), Some(true));
        assert!(value.get("missing").is_none());
        assert!(rows[0].get("name").and_then(JsValue::as_object).is_none());
        assert!(JsValue::Null.is_null());
        assert_eq!(JsValue::Null.get("x"), None);
        let object = value.as_object().ok_or("an object")?;
        assert!(object.contains_key("count") && !object.is_empty());
        assert_eq!(
            object.iter().map(|(key, _)| key).collect::<Vec<_>>(),
            ["data", "count"]
        );
        Ok(())
    }

    /// What Node 26 prints for each number `JSON.parse` read: `String(n)` and
    /// `JSON.stringify(n)` write the same text for a finite number (#14781).
    #[test]
    fn numbers_are_written_as_javascript_writes_them() -> TestResult {
        for (sent, written) in [
            ("80", "80"),
            ("80.0", "80"),
            ("-2.50", "-2.5"),
            ("1.5E3", "1500"),
            ("0.1", "0.1"),
            ("-0.0", "0"),
            ("1e20", "100000000000000000000"),
            ("1e21", "1e+21"),
            ("1.25e+22", "1.25e+22"),
            ("0.000001", "0.000001"),
            ("1.5e-7", "1.5e-7"),
            ("12345678901234567890", "12345678901234567000"),
            ("-9007199254740993", "-9007199254740992"),
        ] {
            let JsValue::Number(number) = JsValue::parse(sent)? else {
                return Err(format!("{sent} is not a number").into());
            };
            assert_eq!(number_text(&number), written, "{sent}");
        }
        assert_eq!(js_number_text(f64::INFINITY), "Infinity");
        Ok(())
    }

    #[test]
    fn json_writes_numbers_as_json_stringify_does() -> TestResult {
        let value = JsValue::parse(r#"{"cost":80.0,"big":1e21,"rows":[1.5E3,0.1,7]}"#)?;
        assert_eq!(
            value.to_string(),
            r#"{"cost":80,"big":1e+21,"rows":[1500,0.1,7]}"#
        );
        assert_eq!(
            format!("{value:#}"),
            "{\n  \"cost\": 80,\n  \"big\": 1e+21,\n  \"rows\": [\n    1500,\n    0.1,\n    7\n  ]\n}"
        );
        // What it writes is JSON, which reads back to the same text.
        let written = value.to_string();
        assert_eq!(JsValue::parse(&written)?.to_string(), written);
        Ok(())
    }

    #[test]
    fn js_value_accessors_to_js_and_visitor_variants() -> TestResult {
        assert_eq!(JsValue::Null.as_array(), None);
        assert_eq!(JsValue::Null.as_bool(), None);

        let mut obj = JsObject::new();
        obj.insert("k", JsValue::String("v".to_string()));
        assert_eq!(obj.to_js(), JsValue::Object(obj.clone()));

        // Exercise JsValueVisitor::visit_string, visit_none, visit_some, and expecting()
        let v_str: JsValue = JsValue::deserialize(serde::de::value::StringDeserializer::<
            serde_json::Error,
        >::new("owned".to_string()))?;
        assert_eq!(v_str, JsValue::String("owned".to_string()));
        assert_eq!(
            JsValueVisitor.visit_none::<serde_json::Error>()?,
            JsValue::Null
        );
        assert_eq!(
            JsValueVisitor
                .visit_some(serde::de::value::BoolDeserializer::<serde_json::Error>::new(true))?,
            JsValue::Bool(true)
        );
        let expect_err = JsValueVisitor
            .visit_bytes::<serde_json::Error>(b"raw")
            .err()
            .ok_or("expected error")?;
        assert!(expect_err.to_string().contains("any JSON value"));
        Ok(())
    }
}
