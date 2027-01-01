//! The columns some read of a table may be narrowed by (Node's
//! `DatabaseService.getColumnsAnyReadMayNarrowBy`, #8964): an update that writes none of them
//! cannot take a record away from anyone, so who could read its rows before it need not be asked
//! (Node's `writeMayChangeAnyonesRead`) - a monitor's status, an incident's state, a title.
//!
//! The rules that narrow a read, and where each puts its condition:
//!
//! - a grant limited to labels: the labels (the access-control column);
//! - a block with labels, a grant limited to labels on a model without labels of its own, an
//!   Owned grant on a resource with owners of its own: the row's id, which reaches its links
//!   (every many-to-many column, its labels among them) and the keys naming labelled records, and
//!   those naming a record the row follows to one ([`crate::labelled_references`]);
//! - the record the rows are read through (`@CanAccessIfCanReadOn`): the relation and its key;
//! - a model that takes its owners from another ([`crate::owned_scope::owned_through`]): the key
//!   naming it;
//! - a read granted only by `CurrentUser`: the user column;
//! - the model's own read hooks ([`read_hook_columns`]): a private incident's switch, a person's
//!   own AI conversations.
//!
//! The project's own column is not one, nor `_id`. A table without a project narrows nobody's
//! read here.

use std::collections::BTreeSet;

use ou_schema_ir::PgTableDescriptor;

use crate::labelled_references::{followed_references, labelled_references};
use crate::metadata::{current_user_column, other_parent_rule, parent_access_rule};
use crate::owned_scope::owned_through;

/// The columns the read hooks of the models that tell their changes put conditions on, or read
/// in them, as Node's services declare them (`getColumnsReadHooksNarrowBy`): a model of these
/// tells its changes and narrows its reads in a hook of its own. Every other such model keeps
/// Node's base hook, which narrows nothing.
const READ_HOOK_COLUMNS: &[(&str, &[&str])] = &[
    // A person's own conversations (`pinQueryToRequestingUser`).
    ("AIConversationMessage", &["userId"]),
    // Who started the run and what it is about (`AIRunOutputReadFilter`): its run type, its
    // user, the records it was started for or carries, its Code task, the Data Security issues a
    // fix of it is for, and the AI insight, the exception or the service it is for.
    (
        "AIRun",
        &[
            "runType",
            "userId",
            "triggeredByIncidentId",
            "triggeredByAlertId",
            "triggeredByAutoRemediationSuggestionId",
            "carriedIncidentIds",
            "carriedAlertIds",
            "codeTaskId",
            "triggeredByDataSecurityIssueId",
            "codeFixTaskType",
            "taskContext",
            "triggeredByAiInsightId",
            "triggeredByTelemetryExceptionId",
        ],
    ),
    // A private record's switch.
    ("Alert", &["isPrivate"]),
    ("AlertEpisode", &["isPrivate"]),
    ("Incident", &["isPrivate"]),
    ("IncidentEpisode", &["isPrivate"]),
    // A part of a private incident.
    ("IncidentPostmortemActionItem", &["incidentId"]),
    ("IncidentPostmortemComment", &["incidentId"]),
];

/// The columns `table`'s own read hooks narrow a read by: none for a model that keeps the base
/// hook.
pub fn read_hook_columns(table_name: &str) -> &'static [&'static str] {
    READ_HOOK_COLUMNS
        .iter()
        .find(|(name, _)| *name == table_name)
        .map_or(&[], |(_, columns)| columns)
}

/// Every column the conditions of somebody's read of `table` may name (Node's
/// `getColumnsAnyReadMayNarrowBy`): empty for a table without a project.
pub fn columns_any_read_may_narrow_by(table: &PgTableDescriptor) -> BTreeSet<&'static str> {
    let Some(tenant_column) = table.tenant_column else {
        return BTreeSet::new();
    };
    let mut columns: BTreeSet<&'static str> = read_hook_columns(table.table_name)
        .iter()
        .copied()
        .collect();
    if let Some(labels) = table.access_control_column {
        columns.insert(labels);
    }
    for relation in table.relations() {
        if relation.relation_type == "many-to-many" {
            columns.insert(relation.property_name);
        }
    }
    columns.extend(labelled_references(table).iter().map(|named| named.column));
    let followed = followed_references(table);
    columns.extend(followed.iter().map(|followed| followed.column));
    for rule in [parent_access_rule(table), other_parent_rule(table)]
        .into_iter()
        .flatten()
    {
        // Both the relation and the column holding its id: a read's conditions name either.
        if let Some(relation) = table
            .relations()
            .iter()
            .find(|relation| relation.property_name == rule.parent_relation)
        {
            columns.insert(relation.property_name);
        }
        if let Some(column) = table.find_column(&rule.parent_fk_column) {
            columns.insert(column.name);
        }
    }
    if let Some(through) = owned_through(table.table_name) {
        columns.extend(through.keys());
        columns.extend(through.says_kind.map(|says| says.column));
    }
    if let Some(user_column) = current_user_column(table.table_name) {
        columns.insert(user_column);
    }
    columns.remove("_id");
    columns.remove(tenant_column);
    columns
}

/// The columns a write names (Node's `getColumnsWrittenBy`): each relation with the column that
/// holds its id, and each such column with its relation - a read's conditions name either, and
/// a write may name either.
pub fn columns_written_by(table: &PgTableDescriptor, written: &[String]) -> BTreeSet<String> {
    let mut columns: BTreeSet<String> = written.iter().cloned().collect();
    for relation in table.relations() {
        let Some(key) = relation
            .join_column
            .filter(|_| relation.relation_type == "many-to-one")
        else {
            continue;
        };
        if columns.contains(relation.property_name) {
            columns.insert(key.to_string());
        }
        if columns.contains(key) {
            columns.insert(relation.property_name.to_string());
        }
    }
    columns
}

/// Whether writing `written` may change whether anyone at all reads a row of `table` (Node's
/// `writeMayChangeAnyonesRead`): one of them is a column some read may be narrowed by.
pub fn write_may_change_anyones_read(table: &PgTableDescriptor, written: &[String]) -> bool {
    let narrowing = columns_any_read_may_narrow_by(table);
    columns_written_by(table, written)
        .iter()
        .any(|column| column != "_id" && narrowing.contains(column.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;

    fn written(columns: &[&str]) -> Vec<String> {
        columns.iter().map(ToString::to_string).collect()
    }

    /// An incident's state, title or severity takes it away from nobody: who reads it after is
    /// who read it before, so nobody is asked (#8964). Its private switch, its labels, its
    /// monitors or its owners' links may, and so may whom a note of a private incident belongs
    /// to.
    #[test]
    fn only_a_column_some_read_is_narrowed_by_may_take_a_record_away() -> Result<(), String> {
        let incidents = find_table("Incident").ok_or("no Incident table")?;
        for column in [
            "currentIncidentStateId",
            "title",
            "incidentSeverityId",
            "description",
        ] {
            assert!(
                !write_may_change_anyones_read(incidents, &written(&[column])),
                "{column}"
            );
        }
        for column in ["isPrivate", "labels", "monitors"] {
            assert!(
                write_may_change_anyones_read(incidents, &written(&[column])),
                "{column}"
            );
        }
        // Neither the project nor the id.
        let narrowing = columns_any_read_may_narrow_by(incidents);
        assert!(!narrowing.contains("projectId"));
        assert!(!narrowing.contains("_id"));

        let comments = find_table("IncidentPostmortemComment").ok_or("no comments table")?;
        assert!(write_may_change_anyones_read(
            comments,
            &written(&["incidentId"])
        ));
        // A relation is weighed with the column holding its id.
        assert!(write_may_change_anyones_read(
            comments,
            &written(&["incident"])
        ));

        // So is the key of a record without labels that leads to one that carries them.
        let blocks = find_table("SecurityBlock").ok_or("no security blocks table")?;
        assert!(write_may_change_anyones_read(
            blocks,
            &written(&["securityCaseId"])
        ));
        assert!(!write_may_change_anyones_read(
            blocks,
            &written(&["reason"])
        ));

        let conversations = find_table("AIConversationMessage").ok_or("no messages table")?;
        assert!(write_may_change_anyones_read(
            conversations,
            &written(&["userId"])
        ));
        Ok(())
    }

    /// A table without a project narrows nobody's read here.
    #[test]
    fn a_table_without_a_project_narrows_nobody() -> Result<(), String> {
        let users = find_table("User").ok_or("no User table")?;
        assert!(columns_any_read_may_narrow_by(users).is_empty());
        Ok(())
    }
}
