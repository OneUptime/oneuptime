//! `DataIssueReportService`'s create hook (Node's `DataIssueReportService.ts` at
//! `9d77202ce4e`): whether OneUptime caught a reported problem first is decided by the server -
//! an alert open on the table, or on a table directly upstream of it - and written once the
//! create is permitted, since no caller may write it.

use super::common::SecurityDataHookDeps;
use super::data_rows::refuse_server_set_columns;
use async_trait::async_trait;
use ou_db_pg::{relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

/// The table a report is about, under both of its names.
const DATA_ASSET_KEYS: [&str; 2] = ["dataAssetId", "dataAsset"];

/// The most upstream tables, and the most of their alerts, read (Node's `limit: 200`).
const READ_LIMIT: i64 = 200;

/// `isAlreadyRaised`: whether an alert is open on the table, or on a table directly upstream
/// of it. An alert is open while its state is none of the project's resolved ones - the state
/// flagged resolved, or one placed at or after it (`AlertStateService.getResolvedAlertStateIds`).
pub async fn is_already_raised(
    pool: &PgPool,
    project_id: Uuid,
    data_asset_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let upstream: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "upstreamDataAssetId" FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "downstreamDataAssetId" = $2
             AND "upstreamDataAssetId" IS NOT NULL AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(data_asset_id)
    .bind(READ_LIMIT)
    .fetch_all(pool)
    .await?;
    let mut tables = vec![data_asset_id];
    tables.extend(upstream);
    let states: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"WITH "resolved" AS (
               SELECT "_id" FROM "AlertState"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND (COALESCE("isResolvedState", FALSE) = TRUE OR "order" >= (
                     SELECT MIN("order") FROM "AlertState"
                     WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "isResolvedState" = TRUE
                 ))
           ),
           "alerts" AS (
               SELECT "alertId" FROM "DataAlert"
               WHERE "projectId" = $1 AND "dataAssetId" = ANY($2) AND "deletedAt" IS NULL
               LIMIT $3
           )
           SELECT "Alert"."currentAlertStateId"
           FROM "alerts"
           LEFT JOIN "Alert" ON "Alert"."_id" = "alerts"."alertId" AND "Alert"."deletedAt" IS NULL
           WHERE "Alert"."currentAlertStateId" IS NOT NULL
             AND "Alert"."currentAlertStateId" NOT IN (SELECT "_id" FROM "resolved")"#,
    )
    .bind(project_id)
    .bind(&tables)
    .bind(READ_LIMIT)
    .fetch_all(pool)
    .await?;
    Ok(!states.is_empty())
}

/// `DataIssueReportService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataIssueReportHooks {
    deps: SecurityDataHookDeps,
}

impl DataIssueReportHooks {
    /// The hooks, reading the project's alerts in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl ModelHooks for DataIssueReportHooks {
    /// Whether OneUptime caught it first is the server's to say.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        refuse_server_set_columns(&create_by, ctx.table, &["wasCaughtFirst"])?;
        Ok(OnCreate::new(create_by))
    }

    /// No caller may write whether OneUptime caught it first, so it is written once the create
    /// is permitted: written before, it would be held against the reporter's column
    /// permissions.
    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let data = &mut on_create.create_by.data;
        let data_asset_id = relation_id::read_consistent(data, &DATA_ASSET_KEYS, "table")?;
        let project_id = data.get("projectId").and_then(relation_id::read);
        let (Some(project_id), Some(data_asset_id)) = (project_id, data_asset_id) else {
            return Ok(());
        };
        let (Ok(project_id), Ok(data_asset_id)) = (
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&data_asset_id),
        ) else {
            return Ok(());
        };
        let Some(pool) = self.deps.postgres.as_ref() else {
            return Err(DbError::Database(
                "Whether OneUptime caught this first could not be read: the database is not reachable from this process.".to_string(),
            ));
        };
        let caught_first = is_already_raised(pool, project_id, data_asset_id)
            .await
            .map_err(|error| DbError::Database(error.to_string()))?;
        data.insert("wasCaughtFirst".to_string(), Value::Bool(caught_first));
        Ok(())
    }
}
