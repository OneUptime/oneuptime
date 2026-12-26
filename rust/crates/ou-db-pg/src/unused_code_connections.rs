//! The connections a project reaches its GitLab, Forgejo, Gitea and other Git servers with, once
//! none of its repositories uses them any more.

use crate::hooks::{DeleteBy, FindBy};
use crate::metadata::find_table;
use crate::props::{DbError, InteractionProps};
use crate::query::ScopePredicate;
use crate::reads_with_delete::ReadsWithDelete;
use crate::relation_id;
use crate::service::{PgService, PostgresErrorTranslator};
use async_trait::async_trait;
use serde_json::{json, Map, Value};
use sqlx::PgConnection;
use std::sync::Arc;
use uuid::Uuid;

/// The connection a delete is for, held from before the delete asks whether a repository uses it.
/// A repository being saved with it holds it too, until it is stored: the delete waits for that,
/// and then finds the repository. One saved from then on waits for the delete, and is refused
/// once the connection is gone, instead of being left without one.
#[derive(Debug)]
struct HeldConnection(Uuid);

#[async_trait]
impl ReadsWithDelete for HeldConnection {
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError> {
        sqlx::query(r#"SELECT 1 FROM "CodeRepositoryConnection" WHERE "_id" = $1 FOR UPDATE"#)
            .bind(self.0)
            .execute(connection)
            .await
            .map_err(|error| {
                PostgresErrorTranslator::translate_sqlx(&error, Some("CodeRepositoryConnection"))
            })?;
        Ok(())
    }

    async fn after(&self, _connection: &mut PgConnection) -> Result<(), DbError> {
        Ok(())
    }
}

/// Deletes the connections of `project_id` that none of its repositories uses, so a token nobody
/// needs is not kept (Node's `deleteUnusedConnections`). Called once repositories are deleted.
///
/// The database says of each connection whether a repository uses it, however many the project
/// has, and says it again as it deletes the connection, which nobody else can give a repository
/// then (`HeldConnection`): a repository connected meanwhile keeps its token. A delete that fails
/// is logged, as Node logs it, and the others go on; returns how many were deleted.
pub async fn delete_unused_code_connections(
    db: &PgService,
    project_id: Uuid,
) -> Result<u64, DbError> {
    let connections = find_table("CodeRepositoryConnection")
        .ok_or_else(|| DbError::Database("CodeRepositoryConnection".to_string()))?;
    let unused = ScopePredicate::NamedByNone {
        table: "CodeRepository".to_string(),
        column: "codeRepositoryConnectionId".to_string(),
    };

    let in_project = Map::from_iter([("projectId".to_string(), json!(project_id.to_string()))]);
    let mut find_by = FindBy::new(in_project, InteractionProps::root());
    find_by.select = Some(Map::from_iter([("_id".to_string(), Value::Bool(true))]));
    find_by.narrowed_by.push(unused.clone());
    let found = db.find_with(connections, find_by).await?;

    let mut deleted = 0;
    for id in (found.rows.iter())
        .filter_map(|row| relation_id::read(row.get("_id")?))
        .filter_map(|id| Uuid::parse_str(&id).ok())
    {
        let mut delete_by = DeleteBy::by_id(id, InteractionProps::root());
        delete_by.narrowed_by.push(unused.clone());
        delete_by.reads.push(Arc::new(HeldConnection(id)));
        match db.delete_by(connections, delete_by).await {
            Ok(gone) => deleted += gone,
            Err(error) => {
                tracing::error!("Could not delete unused code repository connection {id}:");
                tracing::error!("{error}");
            }
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
    const USED: &str = "33333333-3333-4333-8333-333333333333";
    const UNUSED: &str = "44444444-4444-4444-8444-444444444444";
    const OF_ANOTHER: &str = "55555555-5555-4555-8555-555555555555";

    #[tokio::test]
    async fn only_a_connection_no_repository_of_its_project_names_is_deleted(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(store.clone(), PgServiceConfig::default());
        let rows = [
            json!({ "_id": USED, "projectId": PROJECT }),
            json!({ "_id": UNUSED, "projectId": PROJECT }),
            json!({ "_id": OF_ANOTHER, "projectId": OTHER_PROJECT }),
        ]
        .map(|row| ("CodeRepositoryConnection", row))
        .into_iter()
        .chain(
            [
                json!({ "projectId": PROJECT, "codeRepositoryConnectionId": USED }),
                json!({ "projectId": PROJECT }),
                json!({ "projectId": OTHER_PROJECT, "codeRepositoryConnectionId": UNUSED }),
            ]
            .map(|row| ("CodeRepository", row)),
        );
        for (name, row) in rows {
            let table = find_table(name).ok_or(name)?;
            let row = row.as_object().cloned().unwrap_or_default();
            service
                .create(table, row, &InteractionProps::root_no_hooks(), Vec::new())
                .await?;
        }

        let project = Uuid::parse_str(PROJECT)?;
        assert_eq!(delete_unused_code_connections(&service, project).await?, 1);
        let mut left: Vec<_> = (store.all_rows("CodeRepositoryConnection").iter())
            .filter_map(|row| relation_id::read(row.get("_id")?))
            .collect();
        left.sort();
        assert_eq!(left, [USED, OF_ANOTHER]);
        Ok(())
    }
}
