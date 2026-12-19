//! Which column of a table feeds which column of another (Node's
//! `Types/DataObservability/DataColumnLineage.ts`, at `9d77202ce4e`): what Snowflake's access
//! history and OpenLineage's column lineage facet name, kept on the lineage edge.

use crate::data_observability::js::{clamp_utf16, js_trim};
use serde_json::{json, Value};
use std::cmp::Ordering;
use std::collections::HashMap;

/// The most pairs one arrow keeps.
pub const MAX_COLUMN_MAPPINGS_PER_EDGE: usize = 500;

/// The longest column name kept.
const MAX_COLUMN_NAME_LENGTH: usize = 240;

/// One column of the upstream table feeding one of the downstream table.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ColumnMapping {
    /// The upstream table's column.
    pub upstream_column: String,
    /// The downstream table's column.
    pub downstream_column: String,
}

impl ColumnMapping {
    /// The pair as it is kept and sent.
    pub fn to_json(&self) -> Value {
        json!({
            "upstreamColumn": self.upstream_column,
            "downstreamColumn": self.downstream_column,
        })
    }

    /// `<upstream>\0<downstream>`: what a list is ordered and deduplicated by (`keyOf`).
    fn key(&self) -> String {
        format!("{}\u{0}{}", self.upstream_column, self.downstream_column)
    }
}

/// Pairs as they are sent.
pub fn mappings_json(mappings: &[ColumnMapping]) -> Value {
    Value::Array(mappings.iter().map(ColumnMapping::to_json).collect())
}

fn read_name(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| clamp_utf16(js_trim(text), MAX_COLUMN_NAME_LENGTH).into_owned())
        .unwrap_or_default()
}

/// Two texts in the order JavaScript's `<` puts them: by UTF-16 unit.
pub(crate) fn compare_js(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn read_into(by_key: &mut HashMap<String, ColumnMapping>, value: &Value) {
    let Some(items) = value.as_array() else {
        return;
    };
    for item in items.iter().filter(|item| item.is_object()) {
        let mapping = ColumnMapping {
            upstream_column: read_name(item.get("upstreamColumn")),
            downstream_column: read_name(item.get("downstreamColumn")),
        };
        if !mapping.upstream_column.is_empty() && !mapping.downstream_column.is_empty() {
            by_key.insert(mapping.key(), mapping);
        }
    }
}

fn ordered(by_key: HashMap<String, ColumnMapping>) -> Vec<ColumnMapping> {
    let mut pairs: Vec<(String, ColumnMapping)> = by_key.into_iter().collect();
    pairs.sort_by(|(a, _), (b, _)| compare_js(a, b));
    pairs
        .into_iter()
        .map(|(_, mapping)| mapping)
        .take(MAX_COLUMN_MAPPINGS_PER_EDGE)
        .collect()
}

/// A stored or sent list, strictly (`readColumnMappings`): well-formed pairs, one of each, in a
/// stable order, at most what one arrow keeps.
pub fn read_column_mappings(value: &Value) -> Vec<ColumnMapping> {
    let mut by_key = HashMap::new();
    read_into(&mut by_key, value);
    ordered(by_key)
}

/// Two lists as one (`mergeColumnMappings`).
pub fn merge_column_mappings(
    first: &[ColumnMapping],
    second: Option<&Value>,
) -> Vec<ColumnMapping> {
    let mut by_key = HashMap::new();
    read_into(&mut by_key, &mappings_json(first));
    if let Some(second) = second {
        read_into(&mut by_key, second);
    }
    ordered(by_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(upstream: &str, downstream: &str) -> ColumnMapping {
        ColumnMapping {
            upstream_column: upstream.to_string(),
            downstream_column: downstream.to_string(),
        }
    }

    #[test]
    fn a_list_is_read_strictly_one_of_each_in_a_stable_order() {
        let read = read_column_mappings(&json!([
            { "upstreamColumn": " b ", "downstreamColumn": "x" },
            { "upstreamColumn": "a", "downstreamColumn": "y" },
            { "upstreamColumn": "b", "downstreamColumn": "x" },
            { "upstreamColumn": "", "downstreamColumn": "z" },
            { "upstreamColumn": 3, "downstreamColumn": "z" },
            "a",
            null,
        ]));
        assert_eq!(read, vec![pair("a", "y"), pair("b", "x")]);
        assert_eq!(read_column_mappings(&json!({ "a": 1 })), Vec::new());
    }

    #[test]
    fn a_name_is_cut_and_a_list_is_kept_to_what_one_arrow_holds() {
        let long = "c".repeat(300);
        let read =
            read_column_mappings(&json!([{ "upstreamColumn": long, "downstreamColumn": "d" }]));
        assert_eq!(read[0].upstream_column.len(), 240);
        let many: Vec<Value> = (0..600)
            .map(|index| json!({ "upstreamColumn": format!("u{index:03}"), "downstreamColumn": "d" }))
            .collect();
        assert_eq!(
            read_column_mappings(&Value::Array(many)).len(),
            MAX_COLUMN_MAPPINGS_PER_EDGE
        );
    }

    #[test]
    fn two_lists_merge_into_one() {
        let merged = merge_column_mappings(
            &[pair("b", "b")],
            Some(&json!([{ "upstreamColumn": "a", "downstreamColumn": "a" },
                         { "upstreamColumn": "b", "downstreamColumn": "b" }])),
        );
        assert_eq!(merged, vec![pair("a", "a"), pair("b", "b")]);
        assert_eq!(merge_column_mappings(&[], None), Vec::new());
    }
}
