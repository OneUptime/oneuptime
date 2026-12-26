//! `DataAssetService`'s hooks (Node's `DataAssetService.ts`, `DataAssetLabelRuleEngineService.ts`
//! and `DataAssetOwnerRuleEngineService.ts` at `9d77202ce4e`): the tables and views of
//! connected data stores. OneUptime writes them as it collects each store; people add a
//! description, or set the column a table's freshness is read from - which must be one of its
//! columns, as the name goes into a statement. A table seen for the first time takes its labels
//! and owners from the project's rules (`ou_model_hooks::resource_rules`), whoever writes it -
//! the collection, as OneUptime, included.

use super::common::{id_of, select, SecurityDataHookDeps};
use crate::data_observability::check_rules::read_data_asset_column_names;
use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use ou_model_hooks::feed::FeedTable;
use ou_model_hooks::resource_rules::{apply_rules_to_new_resource, ruled_resource};
use serde_json::Value;
use uuid::Uuid;

/// A data asset's feed (`DataAssetFeed`).
pub const DATA_ASSET_FEED: FeedTable = FeedTable {
    table: "DataAssetFeed",
    record_column: "dataAssetId",
    event_type_column: "dataAssetFeedEventType",
};

/// `DataAssetService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataAssetHooks {
    deps: SecurityDataHookDeps,
}

impl DataAssetHooks {
    /// The hooks, applying the project's rules in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataAssetHooks {
    /// A table's freshness column must be one of its columns: the name goes into a statement.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let column = match update_by.data.get("freshnessColumn") {
            Some(Value::String(column)) if !column.is_empty() => column.clone(),
            _ => return Ok(OnUpdate::new(update_by)),
        };
        let assets = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["columns", "name"]),
            )
            .await?;
        for asset in &assets {
            if !read_data_asset_column_names(asset.get("columns")).contains(&column) {
                let name = asset
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.is_empty())
                    .unwrap_or("The table");
                return Err(DbError::BadData(format!(
                    "{name} has no column \"{column}\"."
                )));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    /// A table seen for the first time takes its labels, then its owners, from the project's
    /// rules. What goes wrong is logged; the table is saved either way.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let uuid_of = |column| id_of(&created, column).and_then(|id| Uuid::parse_str(&id).ok());
        let (Some(project_id), Some(data_asset_id)) = (uuid_of("projectId"), uuid_of("_id")) else {
            return Ok(created);
        };
        let Some(pool) = self
            .deps
            .postgres
            .as_ref()
            .or_else(|| ctx.service.primary_pool())
        else {
            tracing::error!(
                %project_id,
                %data_asset_id,
                "Error applying table rules in DataAssetService.onCreateSuccess: the database is not reachable from this process"
            );
            return Ok(created);
        };
        if let Some(kind) = ruled_resource("DataAsset") {
            let applied = apply_rules_to_new_resource(
                pool,
                ctx.service,
                &self.deps.dashboard_url,
                kind,
                project_id,
                data_asset_id,
            )
            .await;
            if let Err(error) = applied {
                on_create.steps_left.leave_unless_refused(&error);
            }
        }
        Ok(created)
    }
}
