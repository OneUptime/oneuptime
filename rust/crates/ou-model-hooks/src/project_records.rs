//! Which of the records a setting names by their ids are the project's own: a rule may not name
//! another project's people, teams or policies, and an id that names nothing is a mistake.

use crate::service_references::table_named;
use ou_db_pg::{relation_id, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashSet};

/// At most how many rows of a project a lookup reads.
const LIMIT_PER_PROJECT: u32 = 10_000;

/// Those of `ids` that are a team of the project or a person in one of its teams, as a condition
/// on who owns a record names both in one list (`findProjectOwnerIds`). Ids are given, and
/// answered, as the database writes them.
pub(crate) async fn owners(
    service: &PgService,
    project_id: &str,
    ids: &[String],
) -> Result<HashSet<String>, DbError> {
    let mut found = HashSet::new();
    for (table, column) in [("Team", "_id"), ("TeamMember", "userId")] {
        let others: BTreeSet<&String> = ids.iter().filter(|id| !found.contains(*id)).collect();
        let of_project = Map::from_iter([("projectId".to_string(), json!(project_id))]);
        found.extend(ids_found(service, table, column, &others, of_project).await?);
    }
    Ok(found)
}

/// Those of `ids` that are records of the project in `table`.
pub(crate) async fn records(
    service: &PgService,
    project_id: &str,
    table: &str,
    ids: &[String],
) -> Result<HashSet<String>, DbError> {
    let of_project = Map::from_iter([("projectId".to_string(), json!(project_id))]);
    let ids = ids.iter().collect();
    let found = ids_found(service, table, "_id", &ids, of_project).await?;
    Ok(found.into_iter().collect())
}

/// Those of `ids` that are records of the project in `table` that nobody archived: an archived
/// policy pages no one, and an archived label or severity is offered to nobody.
pub(crate) async fn records_in_use(
    service: &PgService,
    project_id: &str,
    table: &str,
    ids: &[String],
) -> Result<HashSet<String>, DbError> {
    let in_use = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("isArchived".to_string(), Value::Bool(false)),
    ]);
    let ids = ids.iter().collect();
    let found = ids_found(service, table, "_id", &ids, in_use).await?;
    Ok(found.into_iter().collect())
}

/// Those of `ids` that `column` holds in a row of `table` that `query` finds.
async fn ids_found(
    service: &PgService,
    table: &str,
    column: &str,
    ids: &BTreeSet<&String>,
    mut query: PgRow,
) -> Result<Vec<String>, DbError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let named = json!({"_type": "Includes", "value": ids});
    query.insert(column.to_string(), named);
    let select = Map::from_iter([(column.to_string(), Value::Bool(true))]);
    let found = service
        .find_by(
            table_named(table)?,
            query,
            Some(&select),
            None,
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let id = |row: &PgRow| row.get(column).and_then(relation_id::read);
    let ids = found.rows.iter().filter_map(id);
    Ok(ids.map(|id| id.to_lowercase()).collect())
}
