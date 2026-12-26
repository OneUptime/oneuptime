//! Who reads what a company's AI tool brought in is kept when its connection is deleted, and when
//! the row of the deleted connection is cleaned up ([`ou_db_pg::ai_tool_services`], #18638).

use async_trait::async_trait;
use ou_db_pg::ai_tool_services::keep_readers_of_deleted_connections;
use serde_json::{Map, Value};
use uuid::Uuid;

use super::{DbError, DeleteBy, HookContext, ModelHooks, OnDelete};

/// The hook of each delete of `LlmObservabilityConnection`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct AiToolReadersHooks;

#[async_trait]
impl ModelHooks for AiToolReadersHooks {
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let connections: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| Uuid::parse_str(row.get("_id")?.as_str()?).ok())
            .collect();
        if let Some(pool) = ctx.service.primary_pool() {
            let for_good = delete_by.finds_deleted_rows;
            keep_readers_of_deleted_connections(pool, &connections, for_good)
                .await
                .map_err(|error| {
                    DbError::Database(format!(
                        "Who reads what the AI connection brought in could not be kept: {error}"
                    ))
                })?;
        }
        Ok(OnDelete::new(delete_by))
    }
}
