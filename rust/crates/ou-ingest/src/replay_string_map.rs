//! What a page attaches to a session by name: the tags of `setTags()`, the traits of `identify()`
//! and the properties of `track()` and `metric()`. They are held to the limits that the recorders
//! have (`SessionReplayStringMap.ts`), in session replays and in product analytics alike.

use ou_config::js;
use ou_monitor::json::js_number_text;
use serde_json::Value;
use std::collections::BTreeMap;

/// How much of such a map is kept. Lengths are in characters, as JavaScript counts them.
pub(crate) struct MapLimits {
    pub(crate) keys: usize,
    pub(crate) key_length: usize,
    pub(crate) value_length: usize,
}

/// A user's traits, and the properties of an event or of a metric's point.
pub(crate) const TRAIT_LIMITS: MapLimits = MapLimits {
    keys: 20,
    key_length: 40,
    value_length: 200,
};

/// A session's tags.
pub(crate) const TAG_LIMITS: MapLimits = MapLimits {
    keys: 20,
    key_length: 32,
    value_length: 128,
};

/// The texts, numbers and booleans of `value`, as text: the first ones, when there are more than
/// `limits` allows, and what is too long is cut. `read` rewrites a text before it is cut.
pub(crate) fn string_map(
    value: Option<&Value>,
    limits: &MapLimits,
    read: impl Fn(&str) -> String,
) -> BTreeMap<String, String> {
    let mut kept = BTreeMap::new();
    for (key, value) in value.and_then(Value::as_object).into_iter().flatten() {
        let key = js::substring(key, limits.key_length);
        let text = match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => match number.as_f64() {
                Some(number) => js_number_text(number),
                None => continue,
            },
            Value::Bool(flag) => flag.to_string(),
            _ => continue,
        };
        if key.is_empty()
            || key == "__proto__"
            || (kept.len() >= limits.keys && !kept.contains_key(&key))
        {
            continue;
        }
        kept.insert(key, js::substring(&read(&text), limits.value_length));
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_map_is_kept_up_to_its_limits() {
        for (limits, key_length, value_length) in [(&TAG_LIMITS, 32, 128), (&TRAIT_LIMITS, 40, 200)]
        {
            let map = |keys: usize, key_length: usize, value_length: usize| -> Value {
                let entry = |n: usize| {
                    let key = format!("{n:02}{}", "k".repeat(key_length - 2));
                    (key, json!("v".repeat(value_length)))
                };
                Value::Object((0..keys).map(entry).collect())
            };
            let full = map(20, key_length, value_length);
            for sent in [
                full.clone(),
                map(21, key_length, value_length),
                map(20, key_length + 1, value_length + 1),
            ] {
                let kept = string_map(Some(&sent), limits, str::to_string);
                assert_eq!(json!(kept), full);
            }
        }
    }

    #[test]
    fn a_map_holds_texts_numbers_and_booleans_as_text() {
        let sent = json!({
            "plan": "team", "seats": 42.0, "beta": true, "coupon": "",
            "": "x", "__proto__": "x", "list": [1], "map": {}, "none": null,
        });
        let kept = string_map(Some(&sent), &TAG_LIMITS, str::to_uppercase);
        let expected = json!({ "plan": "TEAM", "seats": "42", "beta": "TRUE", "coupon": "" });
        assert_eq!(json!(kept), expected);
        for no_map in [None, Some(&json!("team")), Some(&json!(["team"]))] {
            assert!(string_map(no_map, &TAG_LIMITS, str::to_string).is_empty());
        }
    }
}
