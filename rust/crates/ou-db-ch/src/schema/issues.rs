//! What a run of the schema step could not do and went on without: the Migrations page of OneUptime
//! Health lists it, and the log says it.

use super::ClickHouseSchemaReport;
use serde::{Deserialize, Serialize};

/// What kind of thing it is, by the name the Migrations page reads (`ClickhouseSchemaIssueKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaIssueKind {
    /// A column whose type differs from the release's: the step never changes one.
    ColumnType,
    /// A column of the release that could not be added.
    ColumnNotAdded,
    /// A missing view that was not created, because aggregate columns of the table it fills are of
    /// another type. The table stops filling.
    ViewLeftOut,
    /// A view that differs from the release's and was left as it is.
    ViewLeftAsItIs,
    /// A view that could not be created.
    ViewFailed,
}

/// One thing a run could not do (`ClickhouseSchemaIssue`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SchemaIssue {
    /// What kind of thing it is.
    pub kind: SchemaIssueKind,
    /// The table, by the name it is read by: the column's, or the one the view fills.
    pub table: String,
    /// The column.
    pub column: Option<String>,
    /// The view.
    pub view: Option<String>,
    /// The column's type in the release.
    pub expected_type: Option<String>,
    /// The column's type in ClickHouse.
    pub actual_type: Option<String>,
    /// Aggregate columns are of another type: no view can fill the table until a data migration
    /// changes them.
    pub is_aggregate: bool,
    /// Why it could not be done.
    pub reason: Option<String>,
}

impl SchemaIssue {
    pub(super) fn new(kind: SchemaIssueKind, table: &str) -> Self {
        Self {
            kind,
            table: table.to_string(),
            column: None,
            view: None,
            expected_type: None,
            actual_type: None,
            is_aggregate: false,
            reason: None,
        }
    }

    /// Whether OneUptime works with it as it does without it.
    fn is_harmless(&self) -> bool {
        self.kind == SchemaIssueKind::ColumnType && !self.is_aggregate
    }

    fn sentence(&self) -> String {
        let table = &self.table;
        let column = self.column.as_deref().unwrap_or_default();
        let view = self.view.as_deref().unwrap_or_default();
        let reason = self.reason.as_deref().unwrap_or_default();
        match self.kind {
            SchemaIssueKind::ColumnType => format!(
                "{table}.{column} is {} instead of {}",
                self.actual_type.as_deref().unwrap_or_default(),
                self.expected_type.as_deref().unwrap_or_default()
            ),
            SchemaIssueKind::ColumnNotAdded => {
                format!("adding the column {column} to {table} failed: {reason}")
            }
            SchemaIssueKind::ViewLeftOut => {
                format!("the view {view} is missing and was not created: {reason}")
            }
            SchemaIssueKind::ViewLeftAsItIs => {
                format!(
                    "the view {view} differs from this release's and was left as it is: {reason}"
                )
            }
            SchemaIssueKind::ViewFailed => format!("creating the view {view} failed: {reason}"),
        }
    }
}

impl ClickHouseSchemaReport {
    /// All that the run could not do, in one line.
    pub fn undone(&self) -> Option<String> {
        let issues = self.issues.iter().map(SchemaIssue::sentence);
        let all: Vec<String> = issues.chain(self.other_refusals.iter().cloned()).collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    /// Says it in the log, by the words the documentation has people look for.
    pub(super) fn log_undone(&self) {
        let Some(undone) = self.undone() else {
            return;
        };
        if self.other_refusals.is_empty() && self.issues.iter().all(SchemaIssue::is_harmless) {
            tracing::warn!("ClickHouse schema sync: not all is as in this release: {undone}");
        } else {
            tracing::error!("ClickHouse schema sync: this could not be done, and OneUptime goes on without it: {undone}");
        }
    }
}
