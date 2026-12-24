//! An OTLP kvlist as the plain object it encodes (Node's `kvListToPlainObject`), with
//! its keys in the order they came: a few readers take "the first key that is not
//! `name`" (a volume's source), which a sorted map would get wrong.

use crate::js::{is_truthy, number_value};
use ou_config::each_key_once;
use serde_json::{Map, Value};

/// A plain value: what Node's `convertOtlpValue` returned.
#[derive(Debug, Clone, PartialEq)]
pub enum Plain {
    /// `null` (and anything the converter does not read).
    Null,
    /// A boolean.
    Bool(bool),
    /// A number (`Number(intValue)`, `doubleValue`).
    Number(f64),
    /// A string.
    Text(String),
    /// An array.
    List(Vec<Plain>),
    /// An object, its keys in the order they came.
    Map(Vec<(String, Plain)>),
}

static NULL: Plain = Plain::Null;

impl Plain {
    /// The value under `key`, or `Null` (JavaScript's `undefined` reads the same).
    pub fn get(&self, key: &str) -> &Plain {
        match self {
            Self::Map(entries) => entries
                .iter()
                .find(|(name, _)| name == key)
                .map_or(&NULL, |(_, value)| value),
            _ => &NULL,
        }
    }

    /// Whether the key is there (`key in object`).
    pub fn has(&self, key: &str) -> bool {
        matches!(self, Self::Map(entries) if entries.iter().any(|(name, _)| name == key))
    }

    /// The object's entries in order (none for anything else): `asObject`.
    pub fn entries(&self) -> &[(String, Plain)] {
        match self {
            Self::Map(entries) => entries,
            _ => &[],
        }
    }

    /// The array's items (none for anything else): `asArray`.
    pub fn items(&self) -> &[Plain] {
        match self {
            Self::List(items) => items,
            _ => &[],
        }
    }

    /// The string, when this is one.
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            _ => None,
        }
    }

    /// Whether this is an object (not an array).
    pub fn is_map(&self) -> bool {
        matches!(self, Self::Map(_))
    }

    /// JavaScript truthiness.
    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(flag) => *flag,
            Self::Number(number) => *number != 0.0 && !number.is_nan(),
            Self::Text(text) => !text.is_empty(),
            Self::List(_) | Self::Map(_) => true,
        }
    }

    /// As JSON (keys sorted, as the stored rows hold them).
    pub fn to_json(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(flag) => Value::Bool(*flag),
            Self::Number(number) => number_value(*number),
            Self::Text(text) => Value::String(text.clone()),
            Self::List(items) => Value::Array(items.iter().map(Self::to_json).collect()),
            Self::Map(entries) => Value::Object(
                entries
                    .iter()
                    .map(|(key, value)| (key.clone(), value.to_json()))
                    .collect::<Map<String, Value>>(),
            ),
        }
    }

    /// A plain value from JSON (an object's keys in the order the map holds them).
    pub fn from_json(value: &Value) -> Plain {
        match value {
            Value::Null => Self::Null,
            Value::Bool(flag) => Self::Bool(*flag),
            Value::Number(number) => Self::Number(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => Self::Text(text.clone()),
            Value::Array(items) => Self::List(items.iter().map(Self::from_json).collect()),
            Value::Object(map) => Self::Map(
                map.iter()
                    .map(|(key, value)| (key.clone(), Self::from_json(value)))
                    .collect(),
            ),
        }
    }
}

fn number_of(value: &Value) -> f64 {
    match value {
        Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
        Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                0.0
            } else {
                trimmed.parse::<f64>().unwrap_or(f64::NAN)
            }
        }
        Value::Bool(flag) => f64::from(u8::from(*flag)),
        Value::Null => 0.0,
        _ => f64::NAN,
    }
}

/// `convertOtlpValue`: one OTLP value wrapper as a plain value.
pub fn convert_otlp_value(wrapper: &Value) -> Plain {
    let pick = |camel: &str, snake: &str| wrapper.get(camel).or_else(|| wrapper.get(snake));
    if let Some(text) = pick("stringValue", "string_value") {
        return match text {
            Value::String(text) => Plain::Text(text.clone()),
            other => Plain::from_json(other),
        };
    }
    if let Some(number) = pick("intValue", "int_value") {
        return Plain::Number(number_of(number));
    }
    if let Some(flag) = pick("boolValue", "bool_value") {
        return Plain::from_json(flag);
    }
    if let Some(number) = pick("doubleValue", "double_value") {
        return Plain::Number(number_of(number));
    }
    for key in ["kvlistValue", "kvlist_value"] {
        if let Some(kv) = wrapper.get(key).filter(|kv| is_truthy(Some(kv))) {
            return kv_list_to_plain(Some(kv));
        }
    }
    for key in ["arrayValue", "array_value"] {
        if let Some(array) = wrapper.get(key).filter(|array| is_truthy(Some(array))) {
            let items = array
                .get("values")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(convert_otlp_value).collect())
                .unwrap_or_default();
            return Plain::List(items);
        }
    }
    Plain::Null
}

/// `kvListToPlainObject`: a kvlist as a plain object, keys in the order they came (a
/// key given twice keeps its first place and its last value, as an assignment does).
pub fn kv_list_to_plain(kv_list: Option<&Value>) -> Plain {
    let entries = crate::otlp_kv::entries(kv_list).iter().filter_map(|entry| {
        let key = entry.get("key").and_then(Value::as_str)?;
        let value = entry.get("value").filter(|value| is_truthy(Some(value)))?;
        let is_named = !key.is_empty();
        is_named.then(|| (key.to_string(), convert_otlp_value(value)))
    });
    Plain::Map(each_key_once(entries.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Compared one by one, these would take longer than a test may.
    #[test]
    fn many_keys_are_read_in_a_time_in_line_with_their_number() {
        let entry = |n: usize| json!({"key": format!("key-{n}"), "value": {"intValue": n}});
        let entries: Vec<Value> = (0..300_000).chain([0]).map(entry).collect();
        let plain = kv_list_to_plain(Some(&json!({ "values": entries })));
        assert_eq!(plain.entries().len(), 300_000);
    }

    #[test]
    fn converts_a_kvlist_keeping_its_order() {
        let list = json!({"values": [
            {"key": "name", "value": {"stringValue": "data"}},
            {"key": "hostPath", "value": {"kvlistValue": {"values": [
                {"key": "path", "value": {"stringValue": "/var"}}
            ]}}},
            {"key": "count", "value": {"intValue": "3"}},
            {"key": "ratio", "value": {"doubleValue": 0.25}},
            {"key": "on", "value": {"boolValue": true}},
            {"key": "list", "value": {"arrayValue": {"values": [
                {"stringValue": "a"}, {"intValue": 2}
            ]}}}
        ]});
        let plain = kv_list_to_plain(Some(&list));
        let keys: Vec<&str> = plain.entries().iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["name", "hostPath", "count", "ratio", "on", "list"]);
        assert_eq!(plain.get("hostPath").get("path").as_text(), Some("/var"));
        assert_eq!(plain.get("count"), &Plain::Number(3.0));
        assert_eq!(
            plain.to_json(),
            json!({"name": "data", "hostPath": {"path": "/var"}, "count": 3, "ratio": 0.25,
                   "on": true, "list": ["a", 2]})
        );
        assert!(plain.has("name"));
        assert!(!plain.has("missing"));
        assert!(!Plain::Null.has("x"));
        assert_eq!(Plain::Null.get("x"), &Plain::Null);
        assert!(Plain::Null.entries().is_empty());
        assert!(Plain::Bool(true).is_truthy());
        assert!(!Plain::Bool(false).is_truthy());
        assert!(Plain::Number(1.0).is_truthy());
        assert!(!Plain::Number(0.0).is_truthy());
        assert!(Plain::Text("a".to_string()).is_truthy());
        assert!(!Plain::Text(String::new()).is_truthy());
        assert!(Plain::List(vec![]).is_truthy());
        assert_eq!(Plain::Null.to_json(), Value::Null);
        assert_eq!(
            convert_otlp_value(&json!({"stringValue": 5})),
            Plain::Number(5.0)
        );
        assert_eq!(
            convert_otlp_value(&json!({"intValue": ""})),
            Plain::Number(0.0)
        );
        assert_eq!(
            convert_otlp_value(&json!({"intValue": true})),
            Plain::Number(1.0)
        );
        assert_eq!(
            convert_otlp_value(&json!({"intValue": null})),
            Plain::Number(0.0)
        );
        assert!(
            matches!(convert_otlp_value(&json!({"intValue": {}})), Plain::Number(n) if n.is_nan())
        );
        assert_eq!(convert_otlp_value(&json!({})), Plain::Null);
        let dup = kv_list_to_plain(Some(&json!({"values": [
            {"key": "a"},
            {"key": "", "value": {"stringValue": "skip"}},
            {"key": "k", "value": {"stringValue": "1"}},
            {"key": "k", "value": {"stringValue": "2"}}
        ]})));
        assert_eq!(dup.get("k").as_text(), Some("2"));
    }
}
