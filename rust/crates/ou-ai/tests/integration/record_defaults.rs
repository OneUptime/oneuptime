//! What the hooks of the incidents' domain fill in for a new incident, alert or on-call run,
//! for tests that create one without them: this crate does not know that domain. What a new
//! record sets off with every hook is tested in `ou-app`.

use async_trait::async_trait;
use ou_ai::toolbox::PgClickHouseToolExecutor;
use ou_ai::ObservabilityToolExecutor;
use ou_db_pg::{
    CreateBy, DbError, HookContext, HookRegistryError, ModelHooks, OnCreate, PgHookRegistry, PgRow,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The tables whose new rows are filled in.
const TABLES: [&str; 3] = ["Incident", "Alert", "OnCallDutyPolicyExecutionLog"];

/// Fills in what the row of `table` lacks.
pub(crate) async fn fill(pool: &PgPool, table: &str, row: &mut PgRow) -> Result<(), DbError> {
    let first_state = async |states: &str| -> Result<Value, DbError> {
        let project = row.get("projectId").and_then(ou_db_pg::relation_id::read);
        let state: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{states}" WHERE "projectId"::text = $1 AND "isCreatedState""#
        )))
        .bind(project)
        .fetch_optional(pool)
        .await
        .map_err(|error| DbError::Database(error.to_string()))?;
        Ok(json!(state))
    };
    let lacking = match table {
        "Incident" => vec![
            (
                "currentIncidentStateId",
                first_state("IncidentState").await?,
            ),
            ("declaredAt", json!("2026-01-02T03:04:05.000Z")),
        ],
        "Alert" => vec![("currentAlertStateId", first_state("AlertState").await?)],
        "OnCallDutyPolicyExecutionLog" => vec![
            ("status", json!("Scheduled")),
            ("statusMessage", json!("Scheduled.")),
        ],
        _ => Vec::new(),
    };
    for (column, value) in lacking {
        row.entry(column.to_string()).or_insert(value);
    }
    Ok(())
}

struct RecordDefaults(PgPool);

#[async_trait]
impl ModelHooks for RecordDefaults {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        fill(&self.0, ctx.table.table_name, &mut create_by.data).await?;
        Ok(OnCreate::new(create_by))
    }
}

/// Registers the hooks that fill new records in.
pub(crate) fn register(hooks: &mut PgHookRegistry, pool: &PgPool) -> Result<(), HookRegistryError> {
    let defaults = Arc::new(RecordDefaults(pool.clone()));
    for table in TABLES {
        hooks.register_additional(table, defaults.clone())?;
    }
    Ok(())
}

/// What the model is told of a change a tool made, else why it was not made.
pub(crate) async fn told(
    tools: &PgClickHouseToolExecutor,
    project_id: Uuid,
    tool: &str,
    args: Value,
) -> Result<String, String> {
    let args = args.as_object().cloned().unwrap_or_default();
    let outcome = tools
        .execute_observability_tool(&project_id.to_string(), tool, &args)
        .await?;
    if outcome.success {
        Ok(outcome.text)
    } else {
        Err(outcome.error_message.unwrap_or(outcome.text))
    }
}
