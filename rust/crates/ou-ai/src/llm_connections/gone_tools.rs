//! The services of AI tools that nothing tells of any more but the traces in them, listed once after
//! an upgrade (#18638).
//!
//! Who reads what a company's AI tool brought in is kept as long as its project
//! ([`ou_db_pg::ai_tool_services`]). Of a tool that was removed before the server kept that, the
//! rows of the connection and of its service may both be gone. Each trace it brought in still names
//! the connection. So the traces of the projects there were are looked through, one project after
//! another, reading only whose they are. A project is done once what its traces name is listed, and
//! is tried again until then.

use std::time::{Duration, Instant};

use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement, TimeoutOverflowMode};
use ou_db_pg::ai_tool_services::{
    list_services_in_traces, next_unread_project, services_not_listed,
};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use super::writer::LLM_CONNECTION_ID_ATTRIBUTE;

/// No further project is begun in a run that took this long.
const RUN_LIMIT: Duration = Duration::from_secs(40);
/// How long ClickHouse may take over one read, in seconds.
const READ_LIMIT_SECONDS: u32 = 20;

/// Looks through the traces of the projects that are still to be, until all are, `out_of_time` says
/// so or [`RUN_LIMIT`] is over. Answers how many services it listed.
///
/// # Errors
///
/// When a project's traces could not be read, or what they name could not be listed. That project
/// is tried again later, and the next run goes on with the others.
pub async fn list_services_of_gone_tools(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    out_of_time: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String> {
    let started = Instant::now();
    let mut listed = 0;
    while started.elapsed() < RUN_LIMIT && !out_of_time() {
        let next = next_unread_project(pool).await.map_err(|error| {
            format!("Whose traces to look through for AI tools could not be read: {error}")
        })?;
        let Some(project_id) = next else {
            break;
        };
        listed += look_through(pool, clickhouse, project_id)
            .await
            .map_err(|error| {
                format!("The traces of project {project_id} could not be looked through for AI tools: {error}")
            })?;
    }
    if listed > 0 {
        tracing::info!(
            services = listed,
            "Services of AI tools that only their traces told of are listed."
        );
    }
    Ok(listed)
}

/// Lists the services that the project's traces name as an AI tool's.
async fn look_through(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<u64, String> {
    let named = ids(
        clickhouse,
        &traces_of_tools("DISTINCT primaryEntityId AS value", project_id),
    )
    .await?;
    let unlisted = services_not_listed(pool, project_id, &named)
        .await
        .map_err(|error| error.to_string())?;
    let mut found = Vec::new();
    for service_id in unlisted {
        let mut statement = traces_of_tools(
            &format!("attributes['{LLM_CONNECTION_ID_ATTRIBUTE}'] AS value"),
            project_id,
        );
        statement.push_sql(" AND primaryEntityId = ");
        statement.push_param(ChParamType::String, service_id.to_string());
        statement.push_sql(" LIMIT 1");
        let connection_id = ids(clickhouse, &statement).await?.first().copied();
        found.push((service_id, connection_id));
    }
    list_services_in_traces(pool, project_id, &found)
        .await
        .map_err(|error| error.to_string())
}

/// What `select` reads of the project's traces that a connection brought in.
fn traces_of_tools(select: &str, project_id: Uuid) -> Statement {
    let mut statement = Statement::new();
    statement.push_sql(&format!(
        "SELECT {select} FROM SpanItemV3 \
         WHERE isLlmSpan = 1 AND has(attributeKeys, '{LLM_CONNECTION_ID_ATTRIBUTE}') AND projectId = "
    ));
    statement.push_param(ChParamType::String, project_id.to_string());
    statement
}

/// The ids that the statement reads as `value`.
async fn ids(clickhouse: &ClickHouseClient, statement: &Statement) -> Result<Vec<Uuid>, String> {
    let settings = QuerySettings {
        max_execution_time_secs: Some(READ_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = clickhouse
        .query_statement_json_values(statement, &settings)
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.get("value").and_then(Value::as_str)?).ok())
        .collect())
}
