//! The hooks of a cloud resource (`CloudResourceService.onUpdateSuccess`): a person archiving one
//! takes it out of the hands of the sweep that archives the resources that went silent
//! (`Cloud:CleanupStaleResources`). `autoArchivedAt` is how the sweep knows the rows it archived:
//! without it, the sweep never restores the resource when it reports again. A person's restore
//! keeps it on purpose, so the sweep leaves the resource be until it reports.

use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, InteractionProps, ModelHooks, OnUpdate, PgRow, UpdateBy};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// When the sweep archived a resource.
const AUTO_ARCHIVED_AT: &str = "autoArchivedAt";

/// The hooks of `CloudResource`.
#[derive(Debug, Clone, Copy)]
pub struct CloudResourceHooks;

#[async_trait]
impl ModelHooks for CloudResourceHooks {
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let archives = on_update.update_by.data.get("isArchived") == Some(&Value::Bool(true));
        if !archives || updated_ids.is_empty() {
            return Ok(());
        }
        let ids: Vec<String> = updated_ids.iter().map(Uuid::to_string).collect();
        let query: Map<String, Value> = [
            (
                "_id".to_string(),
                json!({ "_type": "Includes", "value": ids }),
            ),
            (AUTO_ARCHIVED_AT.to_string(), json!({ "_type": "NotNull" })),
        ]
        .into_iter()
        .collect();
        let data: PgRow = [(AUTO_ARCHIVED_AT.to_string(), Value::Null)]
            .into_iter()
            .collect();
        let forget = UpdateBy::new(query, data, InteractionProps::root());
        // The archive stands: without this the sweep only restores what reports again.
        if let Err(error) = ctx.service.update_by(ctx.table, forget).await {
            tracing::error!(
                "Could not take cloud resources a person archived from the sweep: {error}"
            );
        }
        Ok(())
    }
}
