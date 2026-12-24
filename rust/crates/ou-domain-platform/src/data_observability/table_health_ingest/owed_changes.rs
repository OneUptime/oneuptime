//! What a collection found changed in a table, and no alert has seen yet.
//!
//! A metric of what changed since the collection before is above zero once. When ClickHouse does
//! not take it, the table keeps it beside what the next collection compares with, and that one
//! tells it too.

use crate::data_observability::asset_facts::metric;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Where the table's `collectionState` holds them.
const OWED: &str = "owed";

/// The changes of one table that are still to be told.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct OwedChanges {
    /// How often its columns changed.
    schema_changes: f64,
    /// Those of them that break what reads the table.
    breaking_schema_changes: f64,
    /// The largest fall of its rows between two collections, in percent: below zero.
    row_count_fell_percent: f64,
    /// The largest rise.
    row_count_rose_percent: f64,
}

impl OwedChanges {
    /// What `collection_state` holds of them.
    pub(super) fn read(collection_state: Option<&Value>) -> Self {
        collection_state
            .and_then(|state| state.get(OWED))
            .and_then(|owed| Self::deserialize(owed).ok())
            .unwrap_or_default()
    }

    /// These and what a collection found besides.
    pub(super) fn with(mut self, values: &[(&'static str, f64)]) -> Self {
        for (name, value) in values {
            match *name {
                metric::SCHEMA_CHANGES => self.schema_changes += value,
                metric::BREAKING_SCHEMA_CHANGES => self.breaking_schema_changes += value,
                metric::ROW_COUNT_CHANGE_PERCENT => {
                    self.row_count_fell_percent = self.row_count_fell_percent.min(*value);
                    self.row_count_rose_percent = self.row_count_rose_percent.max(*value);
                }
                _ => {}
            }
        }
        self
    }

    /// The metric values that tell them.
    pub(super) fn values(self) -> impl Iterator<Item = (&'static str, f64)> {
        [
            (metric::SCHEMA_CHANGES, self.schema_changes),
            (
                metric::BREAKING_SCHEMA_CHANGES,
                self.breaking_schema_changes,
            ),
            (
                metric::ROW_COUNT_CHANGE_PERCENT,
                self.row_count_fell_percent,
            ),
            (
                metric::ROW_COUNT_CHANGE_PERCENT,
                self.row_count_rose_percent,
            ),
        ]
        .into_iter()
        .filter(|(_, value)| *value != 0.0)
    }

    /// Keeps them in `collection_state`, when there are any.
    pub(super) fn keep_in(self, collection_state: &mut Value) {
        if self == Self::default() {
            return;
        }
        if let Some(state) = collection_state.as_object_mut() {
            state.insert(OWED.to_string(), json!(self));
        }
    }
}
