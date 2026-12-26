//! The order in which a JSON text names the keys of an object. A [`serde_json::Map`] holds them
//! sorted by name, and in a list's `sort` their order says which column counts first.

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, Visitor};
use std::collections::HashMap;
use std::fmt;

/// The keys of the object at `path` of the JSON text `json`, in the order the text names them.
/// There are none when the text is not JSON, or holds no object there.
///
/// ```
/// let asked = br#"{ "sort": { "severity": "DESC", "createdAt": "ASC" } }"#;
/// assert_eq!(ou_wire::keys_as_written(asked, &["sort"]), ["severity", "createdAt"]);
/// ```
pub fn keys_as_written(json: &[u8], path: &[&str]) -> Vec<String> {
    KeysAt(path)
        .deserialize(&mut serde_json::Deserializer::from_slice(json))
        .unwrap_or_default()
}

/// Puts what was read key by key from the object at `path` of `json` into the order the text
/// names the keys in.
pub fn order_as_written<T>(read: &mut [(String, T)], json: &[u8], path: &[&str]) {
    let keys = keys_as_written(json, path);
    // A key that is named twice stands where it was named first, as in JavaScript.
    let places: HashMap<&str, usize> = keys
        .iter()
        .enumerate()
        .rev()
        .map(|(place, key)| (key.as_str(), place))
        .collect();
    read.sort_by_key(|(key, _)| places.get(key.as_str()).copied().unwrap_or(usize::MAX));
}

/// Reads the keys of the object that lies at this path.
struct KeysAt<'p>(&'p [&'p str]);

impl<'de> DeserializeSeed<'de> for KeysAt<'_> {
    type Value = Vec<String>;

    fn deserialize<D: Deserializer<'de>>(self, value: D) -> Result<Self::Value, D::Error> {
        value.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for KeysAt<'_> {
    type Value = Vec<String>;

    fn expecting(&self, words: &mut fmt::Formatter<'_>) -> fmt::Result {
        words.write_str("an object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
        let mut keys = Vec::new();
        while let Some(key) = entries.next_key::<String>()? {
            match self.0.split_first() {
                Some((step, rest)) if key == *step => {
                    keys = entries.next_value_seed(KeysAt(rest))?;
                }
                Some(_) => {
                    entries.next_value::<IgnoredAny>()?;
                }
                None => {
                    entries.next_value::<IgnoredAny>()?;
                    keys.push(key);
                }
            }
        }
        Ok(keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_come_as_the_text_names_them() {
        let asked = br#"{
            "query": { "a": { "sort": { "c": 1 } } },
            "sort": { "time": "DESC", "name": { "z": 1, "a": 2 }, "cost": "ASC" },
            "limit": 10
        }"#;
        assert_eq!(keys_as_written(asked, &["sort"]), ["time", "name", "cost"]);
        assert_eq!(keys_as_written(asked, &["sort", "name"]), ["z", "a"]);
        assert_eq!(keys_as_written(asked, &[]), ["query", "sort", "limit"]);
    }

    #[test]
    fn what_holds_no_object_there_has_no_keys() {
        for json in [
            "",
            "{",
            "[]",
            "null",
            "{}",
            r#"{ "sort": null }"#,
            r#"{ "sort": "time" }"#,
            r#"{ "sort": [{ "time": "ASC" }] }"#,
            r#"{ "sort": { "time": "ASC" "#,
        ] {
            let keys = keys_as_written(json.as_bytes(), &["sort"]);
            assert!(keys.is_empty(), "{json}: {keys:?}");
        }
    }

    #[test]
    fn what_was_read_goes_back_into_the_order_of_the_text() {
        let read = |keys: &[&str]| -> Vec<(String, ())> {
            keys.iter().map(|key| ((*key).to_string(), ())).collect()
        };

        let mut sorted = read(&["cost", "name", "time"]);
        let asked = br#"{ "sort": { "time": 1, "cost": 2, "time": 3, "name": 4 } }"#;
        order_as_written(&mut sorted, asked, &["sort"]);
        assert_eq!(sorted, read(&["time", "cost", "name"]));

        // What the text does not name comes last, and nothing moves for a text that names none.
        let mut with_more = read(&["added", "cost", "time"]);
        order_as_written(&mut with_more, asked, &["sort"]);
        assert_eq!(with_more, read(&["time", "cost", "added"]));
        order_as_written(&mut with_more, b"{}", &["sort"]);
        assert_eq!(with_more, read(&["time", "cost", "added"]));
    }
}
