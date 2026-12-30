//! Reading an OTLP `kvlistValue` as JSON (`{"values": [{"key", "value"}]}`), as Node's
//! `KubernetesObjectParser` helpers did (`getKvValue`, `getKvStringValue`,
//! `getKvListAsRecord`, `getArrayValues`, ...). Both the JSON encoding's camelCase
//! names and protobuf's snake_case ones are read.

use crate::js::{is_truthy, to_js_string};
use serde_json::{Map, Value};

/// A value read from a kvlist: text (a string, integer or boolean, as text), or a
/// nested `kvlistValue` / `arrayValue` (the object holding `values`).
#[derive(Debug, Clone, PartialEq)]
pub enum KvValue<'a> {
    /// A scalar, as `getKvValue` returned it: always text.
    Text(String),
    /// A nested kvlist or array.
    Node(&'a Value),
}

impl<'a> KvValue<'a> {
    /// The nested kvlist or array, when this is one.
    pub fn node(&self) -> Option<&'a Value> {
        match self {
            Self::Node(node) => Some(node),
            Self::Text(_) => None,
        }
    }
}

fn field<'a>(value: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
    value.get(camel).or_else(|| value.get(snake))
}

/// The entries of a kvlist (`values`), or none.
pub fn entries(kv_list: Option<&Value>) -> &[Value] {
    kv_list
        .and_then(|kv| kv.get("values"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// `getKvValue`: the first entry named `key` - its text (string, integer or boolean)
/// or its nested kvlist / array. `None` when there is none, or it holds another type.
pub fn kv_value<'a>(kv_list: Option<&'a Value>, key: &str) -> Option<KvValue<'a>> {
    for entry in entries(kv_list) {
        if entry.get("key").and_then(Value::as_str) != Some(key) {
            continue;
        }
        let value = entry.get("value")?;
        if !is_truthy(Some(value)) {
            return None;
        }
        if let Some(text) = field(value, "stringValue", "string_value") {
            return match text {
                Value::String(text) => Some(KvValue::Text(text.clone())),
                Value::Null => None,
                other => Some(KvValue::Text(to_js_string(other))),
            };
        }
        if let Some(number) = field(value, "intValue", "int_value") {
            return Some(KvValue::Text(to_js_string(number)));
        }
        if let Some(flag) = field(value, "boolValue", "bool_value") {
            return Some(KvValue::Text(to_js_string(flag)));
        }
        for (camel, snake) in [
            ("kvlistValue", "kvlist_value"),
            ("arrayValue", "array_value"),
        ] {
            if let Some(node) = value.get(camel).filter(|node| is_truthy(Some(node))) {
                return Some(KvValue::Node(node));
            }
            if let Some(node) = value.get(snake).filter(|node| is_truthy(Some(node))) {
                return Some(KvValue::Node(node));
            }
        }
        return None;
    }
    None
}

/// `getKvValue` when only a nested kvlist / array will do.
pub fn kv_node<'a>(kv_list: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    kv_value(kv_list, key).and_then(|value| value.node())
}

/// `getKvStringValue`: the entry's text, or `""`.
pub fn kv_string(kv_list: Option<&Value>, key: &str) -> String {
    match kv_value(kv_list, key) {
        Some(KvValue::Text(text)) => text,
        _ => String::new(),
    }
}

/// `getNestedKvValue`: the text of `child` in the kvlist `parent`, or `""`.
pub fn kv_nested_string(kv_list: Option<&Value>, parent: &str, child: &str) -> String {
    match kv_node(kv_list, parent) {
        Some(node) => kv_string(Some(node), child),
        None => String::new(),
    }
}

/// `getKvListAsRecord`: the kvlist's scalar entries, as text by key.
pub fn kv_record(kv_list: Option<&Value>) -> Map<String, Value> {
    let mut record = Map::new();
    for entry in entries(kv_list) {
        let key = entry.get("key").and_then(Value::as_str).unwrap_or_default();
        let Some(value) = entry.get("value") else {
            continue;
        };
        if key.is_empty() || !is_truthy(Some(value)) {
            continue;
        }
        let text = if let Some(text) = field(value, "stringValue", "string_value") {
            to_js_string(text)
        } else if let Some(number) = field(value, "intValue", "int_value") {
            to_js_string(number)
        } else if let Some(flag) = field(value, "boolValue", "bool_value") {
            to_js_string(flag)
        } else {
            continue;
        };
        record.insert(key.to_string(), Value::String(text));
    }
    record
}

/// `getArrayValues`: the kvlists an `arrayValue` holds (and its non-empty strings,
/// as their value wrappers); anything else is left out.
pub fn array_items(array_value: Option<&Value>) -> Vec<&Value> {
    entries(array_value)
        .iter()
        .filter_map(|item| {
            if let Some(kv) = item.get("kvlistValue").filter(|kv| is_truthy(Some(kv))) {
                return Some(kv);
            }
            if let Some(kv) = item.get("kvlist_value").filter(|kv| is_truthy(Some(kv))) {
                return Some(kv);
            }
            if is_truthy(item.get("stringValue")) || is_truthy(item.get("string_value")) {
                return Some(item);
            }
            None
        })
        .collect()
}

/// `getKvStringList`: the non-blank strings of the array under `key`, trimmed, in order.
pub fn kv_string_list(kv_list: Option<&Value>, key: &str) -> Vec<String> {
    let Some(array) = kv_node(kv_list, key) else {
        return Vec::new();
    };
    entries(Some(array))
        .iter()
        .filter_map(|item| field(item, "stringValue", "string_value"))
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .collect()
}

/// The plain strings of an `arrayValue` (its truthy `stringValue` / `string_value`s), as the
/// parser's command / args / accessModes loops read them.
pub fn array_strings(array_value: Option<&Value>) -> Vec<String> {
    entries(array_value)
        .iter()
        .filter_map(|item| field(item, "stringValue", "string_value"))
        .filter(|text| is_truthy(Some(text)))
        .map(to_js_string)
        .collect()
}

/// `countArrayValues`: how many items an `arrayValue` holds, whatever their type.
pub fn count_array_values(value: Option<&KvValue<'_>>) -> usize {
    match value {
        Some(KvValue::Node(node)) => node
            .get("values")
            .and_then(Value::as_array)
            .map_or(0, Vec::len),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kv(entries: Value) -> Value {
        json!({ "values": entries })
    }

    #[test]
    fn reads_scalars_as_text_and_nested_values_as_nodes() {
        let list = kv(json!([
            {"key": "name", "value": {"stringValue": "web"}},
            {"key": "replicas", "value": {"intValue": "3"}},
            {"key": "count", "value": {"int_value": 4}},
            {"key": "ready", "value": {"boolValue": true}},
            {"key": "ratio", "value": {"doubleValue": 0.5}},
            {"key": "labels", "value": {"kvlistValue": {"values": [
                {"key": "app", "value": {"stringValue": "web"}},
                {"key": "tier", "value": {"intValue": 2}},
                {"key": "nested", "value": {"kvlistValue": {"values": []}}}
            ]}}},
            {"key": "items", "value": {"arrayValue": {"values": [
                {"kvlistValue": {"values": [{"key": "a", "value": {"stringValue": "1"}}]}},
                {"stringValue": "plain"},
                {"stringValue": ""},
                {"intValue": "5"}
            ]}}}
        ]));
        assert_eq!(kv_string(Some(&list), "name"), "web");
        assert_eq!(kv_string(Some(&list), "replicas"), "3");
        assert_eq!(kv_string(Some(&list), "count"), "4");
        assert_eq!(kv_string(Some(&list), "ready"), "true");
        // A double is not read (Node's getKvValue returned null for it).
        assert_eq!(kv_string(Some(&list), "ratio"), "");
        assert_eq!(kv_string(Some(&list), "missing"), "");
        let labels = kv_record(kv_node(Some(&list), "labels"));
        assert_eq!(labels.get("app"), Some(&json!("web")));
        assert_eq!(labels.get("tier"), Some(&json!("2")));
        assert!(!labels.contains_key("nested"));
        let items = array_items(kv_node(Some(&list), "items"));
        assert_eq!(items.len(), 2);
        assert_eq!(kv_string(Some(items[0]), "a"), "1");
        assert_eq!(
            count_array_values(kv_value(Some(&list), "items").as_ref()),
            4
        );
        assert_eq!(kv_value(Some(&list), "name").and_then(|v| v.node()), None);
        assert_eq!(
            count_array_values(kv_value(Some(&list), "name").as_ref()),
            0
        );
        assert_eq!(kv_nested_string(Some(&list), "missing", "k"), "");
        assert_eq!(kv_nested_string(Some(&list), "labels", "app"), "web");
        assert!(kv_string_list(Some(&list), "missing").is_empty());

        let edge = kv(json!([
            {"key": "falsy", "value": null},
            {"key": "null_str", "value": {"stringValue": null}},
            {"key": "num_str", "value": {"stringValue": 99}},
            {"key": "snake_kv", "value": {"kvlist_value": {"values": [
                {"key": "flag", "value": {"bool_value": false}},
                {"key": "no_val"},
                {"key": "", "value": {"stringValue": "ignored"}}
            ]}}},
            {"key": "snake_arr", "value": {"array_value": {"values": [
                {"kvlist_value": {"values": [{"key": "x", "value": {"stringValue": "y"}}]}}
            ]}}}
        ]));
        assert!(kv_value(Some(&edge), "falsy").is_none());
        assert!(kv_value(Some(&edge), "null_str").is_none());
        assert_eq!(kv_string(Some(&edge), "num_str"), "99");
        let rec = kv_record(kv_node(Some(&edge), "snake_kv"));
        assert_eq!(rec.get("flag"), Some(&json!("false")));
        let snake_items = array_items(kv_node(Some(&edge), "snake_arr"));
        assert_eq!(snake_items.len(), 1);
        let snake_strs = json!({
            "values": [
                {"string_value": "sh"},
                {"stringValue": "-c"},
                {"string_value": ""}
            ]
        });
        assert_eq!(array_strings(Some(&snake_strs)), vec!["sh", "-c"]);
    }
}
