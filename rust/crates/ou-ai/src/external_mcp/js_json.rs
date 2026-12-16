//! `JSON.parse` and `JSON.stringify` as Node runs them on an MCP server's answers: the
//! Runner's JavaScript-compatible reader (`ou_kubectl_policy::js_json`), so the same text is
//! JSON or not and an object's keys come in JavaScript's order - the order a tool's argument
//! names, its caution and its fingerprint are read in - with what Test connection adds: an
//! object built in that order, a field of an object, and a parsed value as a stored one.

pub(crate) use ou_kubectl_policy::js_json::{
    encode_uri_component, js_number_text, js_slice, js_string, json_stringify, parse, utf16_len,
    JsJson,
};

/// The index an array-index key stands for: a canonical decimal below 2^32 - 1, which
/// JavaScript lists before every other key.
fn array_index(key: &str) -> Option<u32> {
    let index: u32 = key.parse().ok()?;
    (index != u32::MAX && index.to_string() == key).then_some(index)
}

/// An object as JavaScript holds one built from `entries` in the order given: its
/// array-index keys first, in numeric order, then the rest as given.
pub(crate) fn js_object(mut entries: Vec<(String, JsJson)>) -> JsJson {
    entries.sort_by_key(|(key, _)| array_index(key).map_or((1, 0), |index| (0, index)));
    JsJson::Object(entries)
}

/// A field of a JSON object.
pub(crate) fn field<'v>(value: &'v JsJson, name: &str) -> Option<&'v JsJson> {
    match value {
        JsJson::Object(entries) => entries
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, item)| item),
        _ => None,
    }
}

/// `value` as a stored JSON value; a number JSON cannot spell, and a value the reader did
/// not keep, are `null`, as `JSON.stringify` writes them.
pub(crate) fn to_value(value: &JsJson) -> serde_json::Value {
    use serde_json::Value;
    match value {
        JsJson::Null | JsJson::Deep => Value::Null,
        JsJson::Bool(flag) => Value::Bool(*flag),
        JsJson::Number(number) => serde_json::Number::from_f64(*number)
            .map(|number| match number.as_f64() {
                // A whole number is kept as one, as JSON writes it.
                Some(whole) if whole.fract() == 0.0 && whole.abs() < 9_007_199_254_740_992.0 => {
                    Value::from(whole as i64)
                }
                _ => Value::Number(number),
            })
            .unwrap_or(Value::Null),
        JsJson::String(text) => Value::String(text.clone()),
        JsJson::Array(items) => Value::Array(items.iter().map(to_value).collect()),
        JsJson::Object(entries) => Value::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), to_value(item)))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_is_built_and_stored_in_javascripts_key_order() -> Result<(), String> {
        let built = js_object(vec![
            ("b".to_string(), JsJson::Number(1.5)),
            ("10".to_string(), JsJson::Number(3.0)),
            ("a".to_string(), JsJson::Deep),
            ("2".to_string(), JsJson::Bool(true)),
            ("4294967295".to_string(), JsJson::Null),
        ]);
        // What Node's `JSON.stringify` gives for an object built with those keys in that order.
        assert_eq!(
            json_stringify(&built),
            r#"{"2":true,"10":3,"b":1.5,"a":null,"4294967295":null}"#
        );
        assert_eq!(field(&built, "b"), Some(&JsJson::Number(1.5)));
        assert_eq!(field(&built, "c"), None);
        assert_eq!(field(&JsJson::Null, "b"), None);
        let stored = to_value(&built);
        assert_eq!(stored["10"], serde_json::json!(3));
        assert!(stored["10"].is_i64());
        assert_eq!(stored["b"], serde_json::json!(1.5));
        assert_eq!(stored["a"], serde_json::Value::Null);
        let parsed = parse(r#"{"n":1e400}"#, 8).ok_or("not JSON")?;
        assert_eq!(to_value(&parsed)["n"], serde_json::Value::Null);
        Ok(())
    }
}
