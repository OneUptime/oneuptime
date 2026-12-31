//! Records, turned into fields and their values (Node's `FieldCollector.ts`).
//!
//! Structured data - JSON documents, CSV rows, database rows, log attributes - is classified field
//! by field, so the records a scan reads are first gathered here: every leaf value under the
//! dotted path that leads to it, with array positions folded into "[]" so the 500 items of
//! `orders[]` are one field, not 500.
//!
//! Everything is bounded - fields, values per field, depth and value length - because a record is
//! whatever the store holds, and one document can be deeper or wider than any scan should follow.

use crate::field_value::{FieldValue, MAX_FIELD_VALUE_LENGTH};
use crate::js::JsString;
use crate::json::JsonValue;
use std::collections::HashMap;

/// How much of a store's records is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldCollectorLimits {
    /// The most fields.
    pub max_fields: usize,
    /// The most values of one field, and the most items of one array.
    pub max_values_per_field: usize,
    /// How deep a record is followed.
    pub max_depth: usize,
    /// The most of one text, in UTF-16 code units.
    pub max_value_length: usize,
}

impl Default for FieldCollectorLimits {
    fn default() -> Self {
        Self {
            max_fields: 500,
            max_values_per_field: 200,
            max_depth: 12,
            max_value_length: MAX_FIELD_VALUE_LENGTH,
        }
    }
}

/// A field and the values it held.
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedField {
    /// The dotted path that leads to it.
    pub path: JsString,
    /// Its values, in the order the records came.
    pub values: Vec<FieldValue>,
}

/// Gathers records' values by field.
#[derive(Debug, Clone, Default)]
pub struct FieldCollector {
    limits: FieldCollectorLimits,
    fields: Vec<CollectedField>,
    places: HashMap<JsString, usize>,
    records: usize,
}

impl FieldCollector {
    /// A collector within these limits.
    pub fn new(limits: FieldCollectorLimits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// How many records were added.
    pub fn records(&self) -> usize {
        self.records
    }

    /// Adds every leaf of a record, its paths under `prefix`.
    pub fn add_record(&mut self, record: &JsonValue, prefix: &str) {
        self.records += 1;
        self.walk(record, &JsString::from(prefix), 0);
    }

    /// Adds one value under one path, for a source that is already flat.
    pub fn add_value(&mut self, path: &JsString, value: FieldValue) {
        const MAX_PATH_LENGTH: usize = 1024;
        let bounded_owned;
        let path: &JsString = if path.as_js().len() > MAX_PATH_LENGTH {
            bounded_owned = JsString::from(path.as_js().slice_to(MAX_PATH_LENGTH));
            &bounded_owned
        } else {
            path
        };
        let at = match self.places.get(path) {
            Some(at) => *at,
            None if self.fields.len() >= self.limits.max_fields => return,
            None => {
                self.places.insert(path.clone(), self.fields.len());
                self.fields.push(CollectedField {
                    path: path.clone(),
                    values: Vec::new(),
                });
                self.fields.len() - 1
            }
        };
        let Some(field) = self
            .fields
            .get_mut(at)
            .filter(|field| field.values.len() < self.limits.max_values_per_field)
        else {
            return;
        };
        field.values.push(match value {
            FieldValue::Text(text) if text.as_js().len() > self.limits.max_value_length => {
                FieldValue::Text(text.as_js().slice_to(self.limits.max_value_length).into())
            }
            value => value,
        });
    }

    /// The fields, in the order they were first seen.
    pub fn fields(&self) -> &[CollectedField] {
        &self.fields
    }

    /// The fields, in the order they were first seen, the collector spent.
    pub fn into_fields(self) -> Vec<CollectedField> {
        self.fields
    }

    fn walk(&mut self, value: &JsonValue, path: &JsString, depth: usize) {
        const MAX_KEY_LENGTH: usize = 512;
        const MAX_PATH_LENGTH: usize = 1024;
        if depth > self.limits.max_depth {
            return;
        }
        match value {
            JsonValue::Array(items) => {
                let mut item_path = path.clone();
                if item_path.as_js().len() + 2 <= MAX_PATH_LENGTH {
                    item_path.push_str("[]");
                }
                for item in items.iter().take(self.limits.max_values_per_field) {
                    self.walk(item, &item_path, depth + 1);
                }
            }
            JsonValue::Object(entries) => {
                for (key, child) in entries {
                    let key_slice = key.as_js().slice_to(key.as_js().len().min(MAX_KEY_LENGTH));
                    let child_path = if path.as_js().is_empty() {
                        JsString::from(key_slice)
                    } else if path.as_js().len() >= MAX_PATH_LENGTH {
                        path.clone()
                    } else {
                        let mut next = path.clone();
                        next.push_str(".");
                        let remaining = MAX_PATH_LENGTH.saturating_sub(next.as_js().len());
                        next.push(key_slice.slice_to(key_slice.len().min(remaining)));
                        next
                    };
                    self.walk(child, &child_path, depth + 1);
                }
            }
            leaf if path.as_js().is_empty() => {
                self.add_value(&JsString::from("value"), FieldValue::from(leaf.clone()));
            }
            leaf => self.add_value(path, FieldValue::from(leaf.clone())),
        }
    }
}

/// Whether an exclusion leaves the field at `path` out: whether it is `named` so, or an object or
/// a list that it is in. A list may be named with its `[]`, as findings name it, or without.
pub fn is_left_out(path: &str, named: &str) -> bool {
    let [path, named] = [path, named].map(|name| name.replace("[]", "").to_lowercase());
    !named.is_empty()
        && path
            .strip_prefix(&named)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn collected(
        limits: FieldCollectorLimits,
        records: &[serde_json::Value],
    ) -> Vec<(String, usize)> {
        let mut collector = FieldCollector::new(limits);
        for record in records {
            collector.add_record(&JsonValue::from(record), "");
        }
        assert_eq!(collector.records(), records.len());
        collector
            .fields()
            .iter()
            .map(|field| (field.path.to_string(), field.values.len()))
            .collect()
    }

    #[test]
    fn a_records_leaves_are_kept_under_their_paths() {
        assert_eq!(
            collected(
                FieldCollectorLimits::default(),
                &[
                    json!({"a": 1, "b": [{"c": "x"}, {"c": "y", "d": null}], "e": {}}),
                    json!({"a": 2}),
                    json!("bare"),
                    json!([1, [2]]),
                ]
            ),
            [
                ("a".to_string(), 2),
                ("b[].c".to_string(), 2),
                ("b[].d".to_string(), 1),
                ("value".to_string(), 1),
                ("[]".to_string(), 1),
                ("[][]".to_string(), 1),
            ]
        );
    }

    #[test]
    fn what_is_past_a_limit_is_left_out() {
        let limits = FieldCollectorLimits {
            max_fields: 2,
            max_values_per_field: 1,
            max_depth: 2,
            max_value_length: 3,
        };
        let records = [
            json!({"a": "long text", "b": {"c": 1, "d": {"e": 2}}}),
            json!({"a": "again", "f": 3}),
        ];
        assert_eq!(
            collected(limits, &records),
            [("a".to_string(), 1), ("b.c".to_string(), 1)]
        );
        let mut collector = FieldCollector::new(limits);
        collector.add_value(&JsString::from("x"), FieldValue::from("abcd"));
        assert_eq!(collector.into_fields()[0].values, [FieldValue::from("abc")]);
    }

    #[test]
    fn a_field_is_left_out_by_its_place_or_by_what_it_is_in() {
        for (path, named, is_out) in [
            ("items[].sku", "items[].sku", true),
            ("items[].sku", "Items.SKU", true),
            ("items.sku", "items[].sku", true),
            ("items[].sku", "items[]", true),
            ("customer.email", "customer", true),
            ("customer.email", "customer.email", true),
            ("customer.email", "custom", false),
            ("customer.email", "email", false),
            ("customer", "customer.email", false),
            ("customer.email", "[]", false),
        ] {
            assert_eq!(is_left_out(path, named), is_out, "{path} by {named}");
        }
    }

    #[test]
    fn long_keys_and_paths_are_bounded() {
        let mut collector = FieldCollector::new(FieldCollectorLimits::default());
        let long_key = "k".repeat(4_096);
        let nested = json!({
            long_key.clone(): {
                long_key.clone(): {
                    long_key.clone(): {
                        long_key.clone(): {
                            long_key: "leaf"
                        }
                    }
                }
            }
        });
        collector.add_record(&JsonValue::from(&nested), "");
        assert_eq!(collector.fields().len(), 1);
        assert!(collector.fields()[0].path.as_js().len() <= 1024);

        let huge_flat_path = JsString::from("p".repeat(8_192));
        collector.add_value(&huge_flat_path, FieldValue::from("v"));
        assert!(collector
            .fields()
            .iter()
            .all(|field| field.path.as_js().len() <= 1024));
    }
}
