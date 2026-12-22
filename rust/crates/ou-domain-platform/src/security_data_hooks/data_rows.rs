//! What the Data Observability and Data Security hooks read of the rows a write is about, as
//! Node's services read them: whose project each is, which of them a delete removed, and the
//! props OneUptime reads and writes beside the caller with.

use super::common::id_of;
use ou_db_pg::{CreateBy, DbError, InteractionProps, PgRow};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// The projects `rows` are in, as each names its own; a row that names none is left out (the
/// services' `projectIdsOf`).
pub(crate) fn project_ids_of(rows: &[PgRow]) -> Vec<String> {
    rows.iter()
        .filter_map(|row| id_of(row, "projectId"))
        .collect()
}

/// The rows of `rows` a delete removed: those whose id is among `deleted_ids`, in either case
/// (Node's `DatabaseService.getRowsDeleted`).
pub(crate) fn rows_deleted<'a>(rows: &'a [PgRow], deleted_ids: &[Uuid]) -> Vec<&'a PgRow> {
    let deleted: HashSet<String> = deleted_ids.iter().map(Uuid::to_string).collect();
    rows.iter()
        .filter(|row| {
            id_of(row, "_id").is_some_and(|id| deleted.contains(&id.to_ascii_lowercase()))
        })
        .collect()
}

/// Node's `ColumnPermissions` refusal of a create that writes a column no permission lets a
/// caller write - one only OneUptime sets: refused for anyone but OneUptime and a master
/// admin, in Node's words (`ColumnRefusalMessage.getWriteRefusal`).
pub(crate) fn refuse_server_set_columns(
    create_by: &CreateBy,
    table: &PgTableDescriptor,
    columns: &[&str],
) -> Result<(), DbError> {
    if create_by.props.is_root || create_by.props.is_master_admin {
        return Ok(());
    }
    match columns.iter().find(|column| create_by.data.contains_key(**column)) {
        Some(column) => Err(DbError::BadData(format!(
            "User is not allowed to create on {column} column of {}. No permission allows it: the column is set by the server, not by a request.",
            table.singular_name
        ))),
        None => Ok(()),
    }
}

/// OneUptime itself, reading or writing beside the caller (Node's `{ isRoot: true }`).
pub(crate) fn root() -> InteractionProps {
    InteractionProps::root()
}

/// A query for the rows whose ids are `ids` (Node's `QueryHelper.any`).
pub(crate) fn any_of(ids: &[Uuid]) -> Value {
    let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    json!({ "_type": "Includes", "value": ids })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Map;

    fn row(id: &str, project: Option<&str>) -> PgRow {
        let mut row = Map::new();
        row.insert("_id".to_string(), json!(id));
        if let Some(project) = project {
            row.insert("projectId".to_string(), json!(project));
        }
        row
    }

    #[test]
    fn the_rows_a_delete_removed_are_found_by_id_in_either_case() {
        let deleted = Uuid::parse_str("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa").ok();
        let rows = vec![
            row("AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA", Some("p")),
            row("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb", None),
        ];
        let removed = rows_deleted(&rows, &deleted.into_iter().collect::<Vec<_>>());
        assert_eq!(removed.len(), 1);
        assert_eq!(project_ids_of(&rows), vec!["p".to_string()]);
        assert!(rows_deleted(&rows, &[]).is_empty());
    }

    #[test]
    fn ids_are_asked_for_as_node_asks_for_any_of_them() {
        let id = Uuid::nil();
        assert_eq!(
            any_of(&[id]),
            json!({ "_type": "Includes", "value": [id.to_string()] })
        );
        assert!(root().is_root);
    }
}
