//! `DataAssetService`'s hooks (Node's `DataAssetService.ts`, `DataAssetLabelRuleEngineService.ts`
//! and `DataAssetOwnerRuleEngineService.ts` at `9d77202ce4e`): the tables and views of
//! connected data stores. OneUptime writes them as it collects each store; people add a
//! description, or set the column a table's freshness is read from - which must be one of its
//! columns, as the name goes into a statement. A table seen for the first time takes its labels
//! and owners from the project's rules, whoever writes it - the collection, as OneUptime,
//! included.

use super::common::{id_of, select, SecurityDataHookDeps};
use super::label_owner_rules::{apply_rules, label_ids_of, RuledRecords, RuledTable};
use super::rule_criteria::RuleFacts;
use crate::data_observability::check_rules::read_data_asset_column_names;
use async_trait::async_trait;
use ou_db_pg::{DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy};
use ou_markdown::MarkdownText;
use ou_model_hooks::feed::{record_markdown_link, FeedTable};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// A data asset's feed (`DataAssetFeed`).
pub const DATA_ASSET_FEED: FeedTable = FeedTable {
    table: "DataAssetFeed",
    record_column: "dataAssetId",
    event_type_column: "dataAssetFeedEventType",
};

/// The tables whose rules give a data asset its labels and owners.
static DATA_ASSETS: RuledTable = RuledTable {
    table: "DataAsset",
    id_column: "dataAssetId",
    noun: "data asset",
    pattern_columns: &[
        "nameRegexPattern",
        "databaseRegexPattern",
        "schemaRegexPattern",
    ],
    feed: DATA_ASSET_FEED,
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
impl RuledRecords for DataAssetHooks {
    fn table(&self) -> &'static RuledTable {
        &DATA_ASSETS
    }

    async fn facts(&self, pool: &PgPool, id: Uuid) -> Result<Option<RuleFacts>, sqlx::Error> {
        let row: Option<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "dataStoreName", "schemaName" FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await?;
        let Some((name, data_store_name, schema_name)) = row else {
            return Ok(None);
        };
        let label_ids = label_ids_of(pool, &DATA_ASSETS, id).await?;
        Ok(Some(RuleFacts::new(
            label_ids,
            &[
                ("nameRegexPattern", name),
                ("databaseRegexPattern", data_store_name),
                ("schemaRegexPattern", schema_name),
            ],
        )))
    }

    /// `DataAssetService.getDataAssetMarkdownLink`: `[Table <schema>.<name>](<its page>)`.
    async fn link(&self, pool: &PgPool, project_id: &str, id: Uuid) -> MarkdownText {
        let names: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "name", "schemaName" FROM "DataAsset" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        let (name, schema) = names.unwrap_or_default();
        let name = match schema.filter(|schema| !schema.is_empty()) {
            Some(schema) => format!("{schema}.{}", name.unwrap_or_default()),
            None => name.unwrap_or_default(),
        };
        let link = self
            .deps
            .dashboard_url
            .add_route(&format!("/{project_id}/data-observability/tables/{id}"));
        record_markdown_link("Table", &name, &link)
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
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let (Some(project_id), Some(data_asset_id)) = (
            id_of(&created, "projectId"),
            id_of(&created, "_id").and_then(|id| Uuid::parse_str(&id).ok()),
        ) else {
            return Ok(created);
        };
        let Some(pool) = self.deps.postgres.as_ref() else {
            tracing::error!(
                project_id,
                %data_asset_id,
                "Error applying table rules in DataAssetService.onCreateSuccess: the database is not reachable from this process"
            );
            return Ok(created);
        };
        apply_rules(self, ctx.service, pool, &project_id, data_asset_id).await;
        Ok(created)
    }
}
