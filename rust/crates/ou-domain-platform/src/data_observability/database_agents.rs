//! The server's half of a Database Agent reading databases for Data Observability (#11148)
//! (Node's `DataObservabilityAgentCollect.ts`, `DataObservabilityDatabaseAgents.ts` and the
//! snapshot readers of `DataObservabilityProbeCollect.ts`, at `9d77202ce4e`). A probe's report
//! is read and recorded here too ([`super::probe_collections`]).
//!
//! Claiming moves `nextTableHealthCollectionAt` forward in the one statement that locks the
//! stores `FOR NO KEY UPDATE SKIP LOCKED`, so no two polls get the same store and an agent that
//! dies holding one gives it up when the claim runs out; the result sets the next time. The
//! agent is the one the request authenticated: it is handed only the databases whose
//! `tableHealthDatabaseServerId` is the server it registered as, of its own project, and is
//! heard only about those. It is handed nothing until its posture says its owner turned Data
//! Observability on and it speaks this conversation, and every item names what to read, never
//! how and never a credential.

use crate::data_observability::asset_facts::read_data_asset_columns;
use crate::data_observability::check_ingest::{record_check_results, IngestStore};
use crate::data_observability::check_planner::{
    keep_change_times_not_read, plan_due_checks_for_agent,
};
use crate::data_observability::collection::TABLE_HEALTH_CLAIM_IN_MINUTES;
use crate::data_observability::engines::{UnwatchedTable, MAX_UNWATCHED_TABLES_PER_COLLECTION};
use crate::data_observability::failing_rows::read_failing_rows;
use crate::data_observability::metric_rows::MetricRowsWriter;
use crate::data_observability::skipped_tables::read_skipped_tables;
use crate::data_observability::spend_ingest::{read_collected_job_spend, MAX_SPEND_JOBS};
use crate::data_observability::table_health::{
    CollectedLineageEdge, CollectedTable, DataCheckRunResult, TableHealthSnapshot,
    TableHealthTarget, MAX_CHECK_ERROR_LENGTH, MAX_COLLECTION_WARNINGS,
    MAX_LINEAGE_EDGES_PER_COLLECTION, MAX_TABLES_PER_COLLECTION,
};
use crate::data_observability::table_health_ingest::{
    record_failure, record_snapshot, IngestContext, WatchedTableRoom,
};
use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_database_agent::check_types::asset_kind;
use ou_database_agent::js::{is_js_uuid, js_number, utf16_prefix};
use ou_database_agent::rows::{read_segment, CheckValue};
use ou_database_agent::work::{
    is_database_agent_database_name, read_database_agent_posture,
    DatabaseAgentDataObservabilityPosture, DatabaseAgentEngine, DatabaseAgentWork,
    DATABASE_AGENT_MAX_COLUMNS, DATABASE_AGENT_MAX_TABLES, DATABASE_AGENT_MIN_WORK_VERSION,
    DATABASE_AGENT_SERVER_WIDE_WORK_VERSION, DATABASE_AGENT_STORES_PER_POLL,
};
use ou_db_pg::PgService;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use uuid::Uuid;

/// The resource type a Database Agent registers as.
pub const DATABASE_SERVER_RESOURCE_TYPE: &str = "DatabaseServer";
/// The most checks one report carries.
pub const MAX_CHECKS_PER_WORK: usize = 50;
/// The longest error a report carries.
const MAX_ERROR_LENGTH: usize = 1_000;
/// The longest warning a report carries.
const MAX_WARNING_LENGTH: usize = 300;
/// The longest name a report carries.
const MAX_IDENTIFIER_LENGTH: usize = 240;
/// The longest login or service account an edge keeps.
const MAX_SEEN_BY_LENGTH: usize = 100;
/// The most segments one check reports.
const MAX_SEGMENTS_PER_CHECK: usize = 100;
/// The longest note of a check that ran at its second try.
const MAX_RESTARTED_AFTER_LENGTH: usize = 300;
/// The subscription statuses of a served project (`getActiveSubscriptionStatuses`).
pub(super) const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];

/// Why a result names no database.
pub const NO_DATABASE_NAMED: &str = "The result names no database.";
/// Why a result is of no database of the agent's.
pub const STORE_NOT_FOUND: &str = "Data store not found.";
/// Why a result is no snapshot.
pub const NOT_A_SNAPSHOT: &str = "The result is not a table health snapshot.";
/// Why a store's database is not named.
pub const NAME_THE_DATABASE: &str =
    "Name the database on its server the Database Agent reads, in this database's Settings.";
/// Why an agent too old reads no server-wide MySQL.
pub const AGENT_TOO_OLD_FOR_SERVER_WIDE: &str = "This Database Agent is too old to read every database on a MySQL server at once. Update it by running its install.sh again, or name one database in this database's Settings.";

/// `getDatabaseAgentEngineOfKind`: the engine a store of `kind` is read with by a Database
/// Agent.
pub fn database_agent_engine_of_kind(kind: Option<&str>) -> Option<DatabaseAgentEngine> {
    match kind? {
        "PostgreSQL" => Some(DatabaseAgentEngine::Postgresql),
        "MySQL" => Some(DatabaseAgentEngine::Mysql),
        _ => None,
    }
}

/// The agent a request authenticated, as Data Observability reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthenticatedDatabaseAgent {
    /// The agent.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The database server it registered as.
    pub resource_id: Option<Uuid>,
    /// Its resource type.
    pub resource_type: String,
    /// What it says of Data Observability, in its posture.
    pub posture: Option<DatabaseAgentDataObservabilityPosture>,
}

/// Reads the agent `agent_id` of `project_id`: its server and its posture.
pub async fn read_database_agent(
    pool: &PgPool,
    agent_id: Uuid,
    project_id: Uuid,
) -> Result<Option<AuthenticatedDatabaseAgent>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "resourceId", "resourceType", "posture"
           FROM "ResourceAiAgent"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(agent_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        let resource_type: String = row.try_get("resourceType")?;
        let posture: Option<Value> = row.try_get("posture")?;
        Ok(AuthenticatedDatabaseAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            resource_id: row.try_get("resourceId")?,
            posture: (resource_type == DATABASE_SERVER_RESOURCE_TYPE)
                .then(|| {
                    posture
                        .as_ref()
                        .and_then(|p| p.get("dataObservability"))
                        .and_then(read_database_agent_posture)
                })
                .flatten(),
            resource_type,
        })
    })
    .transpose()
}

/// `getAgentDataObservability`: whether this agent may be handed work - a Database Agent whose
/// posture says Data Observability is on, in a version this server speaks, for an engine.
pub fn agent_data_observability(
    agent: &AuthenticatedDatabaseAgent,
) -> Option<&DatabaseAgentDataObservabilityPosture> {
    if agent.resource_type != DATABASE_SERVER_RESOURCE_TYPE {
        return None;
    }
    agent.posture.as_ref().filter(|posture| {
        posture.is_on
            && posture.work_version >= DATABASE_AGENT_MIN_WORK_VERSION
            && posture.engine.is_some()
    })
}

/// `CLAIM_DUE_TABLE_HEALTH_STORES_FOR_AGENT_STATEMENT`: the server's due databases, longest
/// overdue first, claimed for [`TABLE_HEALTH_CLAIM_IN_MINUTES`].
const CLAIM_DUE_TABLE_HEALTH_STORES_FOR_AGENT_STATEMENT: &str = r#"WITH "due" AS (
  SELECT ds."_id" AS "_id", ds."nextTableHealthCollectionAt" AS "dueAt"
  FROM "DataStore" ds
  INNER JOIN "Project" p ON ds."projectId" = p."_id"
  WHERE ds."tableHealthDatabaseServerId" = $1
    AND ds."projectId" = $2
    AND (ds."nextTableHealthCollectionAt" IS NULL OR ds."nextTableHealthCollectionAt" <= $4)
    AND ds."deletedAt" IS NULL
    AND ds."isTableHealthEnabled" = true
    AND ds."tableHealthRemovedAt" IS NULL
    AND ds."isArchived" = false
    AND ds."kind" = ANY($3::text[])
    AND (ds."kind" = ANY($8::text[]) OR (ds."tableHealthDatabaseName" IS NOT NULL AND ds."tableHealthDatabaseName" <> ''))
    AND p."deletedAt" IS NULL
    AND p."isBlocked" = false
    AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
    AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
  ORDER BY ds."nextTableHealthCollectionAt" ASC NULLS FIRST
  LIMIT $6
  FOR NO KEY UPDATE OF ds SKIP LOCKED
),
"claimed" AS (
  UPDATE "DataStore" AS ds
  SET "nextTableHealthCollectionAt" = $7::timestamptz
  FROM "due"
  WHERE ds."_id" = "due"."_id"
  RETURNING ds."_id"
)
SELECT "due"."_id" AS "_id"
FROM "due"
INNER JOIN "claimed" ON "claimed"."_id" = "due"."_id"
ORDER BY "due"."dueAt" ASC NULLS FIRST"#;

/// `claimDueTableHealthStoresForAgent`.
pub async fn claim_due_stores_for_agent(
    pool: &PgPool,
    database_server_id: Uuid,
    project_id: Uuid,
    limit: i64,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    if limit <= 0 {
        return Ok(Vec::new());
    }
    let statuses: Vec<String> = ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|s| s.to_string())
        .collect();
    sqlx::query_scalar(CLAIM_DUE_TABLE_HEALTH_STORES_FOR_AGENT_STATEMENT)
        .bind(database_server_id)
        .bind(project_id)
        .bind(vec!["PostgreSQL".to_string(), "MySQL".to_string()])
        .bind(now)
        .bind(&statuses)
        .bind(limit)
        .bind(now + Duration::minutes(TABLE_HEALTH_CLAIM_IN_MINUTES))
        .bind(vec!["MySQL".to_string()])
        .fetch_all(pool)
        .await
}

/// What the work and the results of a Database Agent, or of a probe, need.
#[derive(Clone, Copy)]
pub struct AgentCollectContext<'a> {
    /// The primary database.
    pub pool: &'a PgPool,
    /// The records' service, hooks and all.
    pub service: &'a PgService,
    /// Where a store's collection keeps which of its tables it asked last.
    pub cache: &'a dyn CacheBackend,
    /// Where metric rows go.
    pub writer: &'a dyn MetricRowsWriter,
    /// How many more tables a project may watch.
    pub watched_tables: &'a dyn WatchedTableRoom,
}

impl std::fmt::Debug for AgentCollectContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentCollectContext")
            .finish_non_exhaustive()
    }
}

fn engine_words(engine: DatabaseAgentEngine) -> &'static str {
    engine.display_name()
}

/// `isViewLineageDue`: read at a collection an hour or more after the last.
fn is_view_lineage_due(collected_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    collected_at.is_none_or(|at| now - at >= Duration::hours(1))
}

/// `DataObservabilityAgentCollect.handOutWork`: the due databases of the agent's server,
/// claimed for it, each as work; a database whose engine is not the agent's, or that names no
/// database, is told so on its page.
pub async fn hand_out_work(
    ctx: &AgentCollectContext<'_>,
    agent: &AuthenticatedDatabaseAgent,
) -> Result<Vec<DatabaseAgentWork>, String> {
    let Some(posture) = agent_data_observability(agent) else {
        return Ok(Vec::new());
    };
    let (Some(server_id), Some(agent_engine)) = (agent.resource_id, posture.engine) else {
        return Ok(Vec::new());
    };
    let now = Utc::now();
    let claimed = claim_due_stores_for_agent(
        ctx.pool,
        server_id,
        agent.project_id,
        i64::try_from(DATABASE_AGENT_STORES_PER_POLL).unwrap_or(5),
        now,
    )
    .await
    .map_err(|e| e.to_string())?;
    if claimed.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "kind", "scanExclusions", "tableHealthCollectedAt",
                  "tableHealthDatabaseName"
           FROM "DataStore"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "tableHealthDatabaseServerId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(&claimed)
    .bind(agent.project_id)
    .bind(server_id)
    .fetch_all(ctx.pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut work = Vec::new();
    for row in &rows {
        let read = |e: sqlx::Error| e.to_string();
        let store_id: Uuid = row.try_get("_id").map_err(read)?;
        let kind: String = row.try_get("kind").map_err(read)?;
        let name: Option<String> = row.try_get("name").map_err(read)?;
        let database_name: Option<String> = row.try_get("tableHealthDatabaseName").map_err(read)?;
        let raw_name = database_name
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_string();
        let engine = database_agent_engine_of_kind(Some(&kind));
        let Some(engine) = engine.filter(|engine| *engine == agent_engine) else {
            record_failure(
                ctx.pool,
                store_id,
                &format!(
                    "The Database Agent of this database's server reads {} databases, and this database is {kind}. Choose the agent of the server it is on.",
                    engine_words(agent_engine)
                ),
            )
            .await
            .map_err(read)?;
            continue;
        };
        if engine.supports_server_wide()
            && raw_name.is_empty()
            && posture.work_version < DATABASE_AGENT_SERVER_WIDE_WORK_VERSION
        {
            record_failure(ctx.pool, store_id, AGENT_TOO_OLD_FOR_SERVER_WIDE)
                .await
                .map_err(read)?;
            continue;
        }
        let plan = plan_due_checks_for_agent(
            ctx.pool,
            ctx.service,
            ctx.cache,
            store_id,
            engine.as_str(),
            now,
        )
        .await
        .map_err(read)?;
        let store = IngestStore {
            id: store_id,
            project_id: agent.project_id,
            name: name.unwrap_or_default(),
            kind: kind.clone(),
        };
        if !plan.refused.is_empty() {
            record_check_results(ctx.pool, ctx.writer, &store, &plan.refused, now).await?;
        }
        // `buildDatabaseAgentWork`: none when no agent could do it.
        let database_name = if raw_name.is_empty() {
            (engine.supports_server_wide()).then_some(None)
        } else if is_database_agent_database_name(&raw_name) {
            Some(Some(raw_name.clone()))
        } else {
            None
        };
        let Some(database_name) = database_name else {
            record_failure(ctx.pool, store_id, NAME_THE_DATABASE)
                .await
                .map_err(read)?;
            continue;
        };
        let exclusions: Vec<String> = row
            .try_get::<Option<Value>, _>("scanExclusions")
            .map_err(read)?
            .and_then(|value| {
                value.as_array().map(|list| {
                    list.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
            })
            .unwrap_or_default();
        let collected_at: Option<DateTime<Utc>> =
            row.try_get("tableHealthCollectedAt").map_err(read)?;
        work.push(DatabaseAgentWork {
            data_store_id: store_id.to_string(),
            engine,
            database_name,
            max_tables: DATABASE_AGENT_MAX_TABLES,
            max_columns: DATABASE_AGENT_MAX_COLUMNS,
            exclusions,
            checks: plan.checks,
            freshness_reads: plan.freshness_reads,
            wait_when_busy: plan.wait_when_busy,
            reads_view_lineage: is_view_lineage_due(collected_at, now),
        });
    }
    Ok(work)
}

/// How an agent's report is answered: its body, or a refusal (400).
pub type AgentAnswer = Result<Value, String>;

/// `DataObservabilityAgentCollect.acceptResult`: one collection's report, from the agent that
/// collected it - recorded only for a database of the agent's own server and project.
pub async fn accept_result(
    ctx: &AgentCollectContext<'_>,
    agent: &AuthenticatedDatabaseAgent,
    body: &Value,
) -> Result<AgentAnswer, String> {
    let Some(data_store_id) = store_of_report(body) else {
        return Ok(Err(NO_DATABASE_NAMED.to_string()));
    };
    let Some(server_id) = agent.resource_id else {
        return Ok(Err(STORE_NOT_FOUND.to_string()));
    };
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "kind" FROM "DataStore"
           WHERE "_id" = $1 AND "projectId" = $2 AND "tableHealthDatabaseServerId" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(data_store_id)
    .bind(agent.project_id)
    .bind(server_id)
    .fetch_optional(ctx.pool)
    .await
    .map_err(|e| e.to_string())?
    else {
        return Ok(Err(STORE_NOT_FOUND.to_string()));
    };
    let kind: String = row.try_get("kind").map_err(|e| e.to_string())?;
    let name: Option<String> = row.try_get("name").map_err(|e| e.to_string())?;
    let store = IngestStore {
        id: data_store_id,
        project_id: agent.project_id,
        name: name.unwrap_or_default(),
        kind,
    };
    let engine = database_agent_engine_of_kind(Some(&store.kind)).map(DatabaseAgentEngine::as_str);
    let sender = format!("the Database Agent {}", agent.id);
    record_report(ctx, &store, body, &sender, |read| engine == Some(read)).await
}

/// The store a report names; none when it names none.
pub(crate) fn store_of_report(report: &Value) -> Option<Uuid> {
    report
        .get("dataStoreId")
        .and_then(Value::as_str)
        .filter(|id| is_js_uuid(id))
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// Records what `sender` - an agent, or a probe - reports of a store it collected, as a worker's
/// own collection is recorded: why it could not run, or what it read and what the store's checks
/// found. Refused when it is neither, or was read with an engine `is_engine` does not know.
pub(super) async fn record_report(
    ctx: &AgentCollectContext<'_>,
    store: &IngestStore,
    report: &Value,
    sender: &str,
    is_engine: impl Fn(&str) -> bool,
) -> Result<AgentAnswer, String> {
    if let Some(error) = report
        .get("error")
        .and_then(Value::as_str)
        .filter(|e| !e.trim().is_empty())
    {
        record_failure(ctx.pool, store.id, utf16_prefix(error, MAX_ERROR_LENGTH))
            .await
            .map_err(|e| e.to_string())?;
        return Ok(Ok(json!({ "accepted": true })));
    }
    let Some(mut snapshot) = report
        .get("snapshot")
        .and_then(|value| read_table_health_snapshot(value, Utc::now()))
        .filter(|snapshot| is_engine(&snapshot.engine))
    else {
        return Ok(Err(NOT_A_SNAPSHOT.to_string()));
    };
    keep_change_times_not_read(ctx.pool, store.id, &mut snapshot.tables)
        .await
        .map_err(|e| e.to_string())?;
    let ingest = IngestContext {
        pool: ctx.pool,
        service: ctx.service,
        writer: ctx.writer,
        watched_tables: ctx.watched_tables,
    };
    let result = record_snapshot(&ingest, store, &mut snapshot).await?;
    // Only this store's checks are recorded, whatever the report names.
    let results = snapshot.check_results.take().unwrap_or_default();
    record_check_results(ctx.pool, ctx.writer, store, &results, snapshot.collected_at).await?;
    tracing::debug!(
        "Data Observability collection of store {} by {sender}: {} table(s).",
        store.id,
        snapshot.tables.len()
    );
    Ok(Ok(json!({
        "accepted": true,
        "tables": snapshot.tables.len(),
        "schemaChanges": result.schema_changes,
    })))
}

/// `readCount` of a JSON value: a whole, non-negative number, floored.
fn read_count(value: Option<&Value>) -> Option<u64> {
    let number = match value {
        Some(Value::Number(_)) | Some(Value::String(_)) => js_number(value),
        _ => f64::NAN,
    };
    (number.is_finite() && number >= 0.0).then(|| number.floor() as u64)
}

/// `readNumber` of a JSON value.
pub(super) fn read_number(value: Option<&Value>) -> Option<f64> {
    let number = match value {
        Some(Value::Number(_)) => js_number(value),
        Some(Value::String(text)) if !text.trim().is_empty() => js_number(value),
        _ => f64::NAN,
    };
    number.is_finite().then_some(number)
}

fn read_name(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|text| utf16_prefix(text, MAX_IDENTIFIER_LENGTH).to_string())
}

const DATA_ASSET_KINDS: [&str; 6] = [
    asset_kind::TABLE,
    asset_kind::VIEW,
    asset_kind::MATERIALIZED_VIEW,
    asset_kind::PARTITIONED_TABLE,
    asset_kind::FOREIGN_TABLE,
    asset_kind::STORAGE_PATH,
];

fn read_collected_table(value: &Value) -> Option<CollectedTable> {
    let item = value.as_object()?;
    let schema = read_name(item.get("schema"))?;
    let name = read_name(item.get("name")).filter(|n| !n.is_empty())?;
    let kind = item
        .get("kind")
        .and_then(Value::as_str)
        .filter(|k| DATA_ASSET_KINDS.contains(k))?;
    let columns = item.get("columns");
    Some(CollectedTable {
        schema,
        name,
        kind: kind.to_string(),
        estimated_rows: read_count(item.get("estimatedRows")),
        size_in_bytes: read_count(item.get("sizeInBytes")),
        write_count: read_count(item.get("writeCount")),
        seconds_since_change: read_count(item.get("secondsSinceChange")),
        read_count: read_count(item.get("readCount")),
        seconds_since_read: read_count(item.get("secondsSinceRead")),
        columns_are_inferred: item.get("columnsAreInferred") == Some(&Value::Bool(true)),
        is_change_time_from_data: item.get("isChangeTimeFromData") == Some(&Value::Bool(true)),
        columns_not_read: item.get("columnsNotRead") == Some(&Value::Bool(true))
            && columns == Some(&Value::Null),
        entity_set_name: read_name(item.get("entitySetName")).filter(|n| !n.is_empty()),
        columns: match columns {
            Some(Value::Null) => None,
            other => Some(read_data_asset_columns(other)),
        },
    })
}

fn read_lineage_edge(value: &Value) -> Option<CollectedLineageEdge> {
    let item = value.as_object()?;
    let source = item.get("source").and_then(Value::as_str)?;
    if source != "Query History" && source != "View Definition" {
        return None;
    }
    let upstream_schema = read_name(item.get("upstreamSchema"))?;
    let upstream_table = read_name(item.get("upstreamTable")).filter(|t| !t.is_empty())?;
    let downstream_schema = read_name(item.get("downstreamSchema"))?;
    let downstream_table = read_name(item.get("downstreamTable")).filter(|t| !t.is_empty())?;
    let is_query = source == "Query History";
    Some(CollectedLineageEdge {
        source: source.to_string(),
        upstream_database: read_name(item.get("upstreamDatabase")).filter(|d| !d.is_empty()),
        upstream_schema,
        upstream_table,
        downstream_schema,
        downstream_table,
        seconds_since_seen: if is_query {
            read_count(item.get("secondsSinceSeen"))
        } else {
            None
        },
        seen_by: if is_query {
            item.get("seenBy")
                .and_then(Value::as_str)
                .map(|s| utf16_prefix(s, MAX_SEEN_BY_LENGTH).to_string())
                .filter(|s| !s.is_empty())
        } else {
            None
        },
        column_mappings: item
            .get("columnMappings")
            .map(crate::data_observability::lineage::columns::read_column_mappings)
            .unwrap_or_default(),
    })
}

/// `readCheckResults`: numbers, bounded text, known checks only.
pub fn read_check_results(value: Option<&Value>) -> Vec<DataCheckRunResult> {
    let Some(Value::Array(items)) = value else {
        return Vec::new();
    };
    items
        .iter()
        .take(MAX_CHECKS_PER_WORK)
        .filter_map(|raw| {
            let item = raw.as_object()?;
            let check_id = item
                .get("checkId")
                .and_then(Value::as_str)
                .filter(|id| is_js_uuid(id))?;
            let values = item
                .get("values")
                .and_then(Value::as_array)
                .map(|values| {
                    values
                        .iter()
                        .take(MAX_SEGMENTS_PER_CHECK)
                        .filter_map(|entry| {
                            let entry = entry.as_object()?;
                            let value = read_number(entry.get("value"))?;
                            Some(CheckValue {
                                segment: match entry.get("segment") {
                                    None | Some(Value::Null) => None,
                                    Some(Value::String(text)) => Some(read_segment(
                                        &ou_database_agent::rows::Cell::Text(text.clone()),
                                    )),
                                    Some(other) => Some(read_segment(
                                        &ou_database_agent::rows::Cell::Text(other.to_string()),
                                    )),
                                },
                                value,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let error = item
                .get("error")
                .and_then(Value::as_str)
                .filter(|e| !e.is_empty())
                .map(|e| utf16_prefix(e, MAX_CHECK_ERROR_LENGTH).to_string());
            let restarted_after = if error.is_none() {
                item.get("restartedAfter")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(|r| utf16_prefix(r, MAX_RESTARTED_AFTER_LENGTH).to_string())
            } else {
                None
            };
            Some(DataCheckRunResult {
                check_id: check_id.to_string(),
                values,
                error,
                // A probe's, where the project keeps them; a Database Agent reports a check's
                // number, never a row.
                failing_rows: item
                    .get("failingRows")
                    .and_then(Value::as_array)
                    .map(|rows| read_failing_rows(rows)),
                restarted_after,
            })
        })
        .collect()
}

/// `readTableHealthTarget`: the database a collection named, read strictly.
pub(crate) fn read_target(value: Option<&Value>) -> Option<TableHealthTarget> {
    let item = value?.as_object()?;
    let name = |key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(ou_database_agent::js::js_trim)
            .filter(|n| {
                !n.is_empty()
                    && ou_database_agent::js::utf16_len(n) <= MAX_IDENTIFIER_LENGTH
                    && !n.chars().any(|c| {
                        ou_database_agent::js::is_js_white_space(c)
                            || matches!(c, '/' | '?' | '#' | '@')
                    })
            })
            .map(str::to_string)
    };
    let port = js_number(item.get("port"));
    let target = TableHealthTarget {
        database_name: name("databaseName"),
        host: name("host"),
        port: (port.fract() == 0.0 && port > 0.0 && port < 65536.0).then_some(port as u16),
    };
    (target.database_name.is_some() || target.host.is_some()).then_some(target)
}

/// `readTableHealthSnapshot`: a snapshot a probe or a Database Agent sent, read strictly. A
/// collection time in the future, or more than a day old, is read as now.
pub fn read_table_health_snapshot(
    value: &Value,
    now: DateTime<Utc>,
) -> Option<TableHealthSnapshot> {
    let item: &Map<String, Value> = value.as_object()?;
    let engine = item.get("engine").and_then(Value::as_str)?;
    if !matches!(
        engine,
        "postgresql"
            | "mysql"
            | "sqlserver"
            | "redshift"
            | "snowflake"
            | "bigquery"
            | "clickhouse"
            | "databricks"
            | "athena"
            | "oracle"
            | "mongodb"
            | "dataverse"
    ) {
        return None;
    }
    let raw_tables = item.get("tables").and_then(Value::as_array)?;
    let mut tables = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for raw in raw_tables {
        let Some(table) = read_collected_table(raw) else {
            continue;
        };
        if !seen.insert((table.schema.clone(), table.name.clone())) {
            continue;
        }
        tables.push(table);
        if tables.len() >= MAX_TABLES_PER_COLLECTION {
            break;
        }
    }
    let collected_at = item
        .get("collectedAt")
        .and_then(|v| match v {
            Value::String(text) => ou_database_agent::rows::js_date_parse(text),
            _ => None,
        })
        .filter(|ms| {
            *ms <= now.timestamp_millis() + 60_000 && *ms >= now.timestamp_millis() - 86_400_000
        })
        .and_then(|ms| DateTime::from_timestamp_millis(ms.min(now.timestamp_millis())))
        .unwrap_or(now);
    let lineage = item.get("lineage").and_then(Value::as_array).map(|edges| {
        edges
            .iter()
            .take(MAX_LINEAGE_EDGES_PER_COLLECTION)
            .filter_map(read_lineage_edge)
            .collect()
    });
    Some(TableHealthSnapshot {
        engine: engine.to_string(),
        collected_at: crate::data_observability::js::to_ms(collected_at),
        tables,
        is_complete: item.get("isComplete") == Some(&Value::Bool(true)),
        warnings: item
            .get("warnings")
            .and_then(Value::as_array)
            .map(|warnings| {
                warnings
                    .iter()
                    .filter_map(Value::as_str)
                    .take(MAX_COLLECTION_WARNINGS)
                    .map(|w| utf16_prefix(w, MAX_WARNING_LENGTH).to_string())
                    .collect()
            })
            .unwrap_or_default(),
        target: read_target(item.get("target")),
        check_results: Some(read_check_results(item.get("checkResults"))),
        seconds_since_stats_reset: read_count(item.get("secondsSinceStatsReset")),
        is_view_lineage_complete: lineage.is_some()
            && item.get("isViewLineageComplete") == Some(&Value::Bool(true)),
        lineage,
        spend: item.get("spend").and_then(Value::as_array).map(|jobs| {
            jobs.iter()
                .take(MAX_SPEND_JOBS)
                .filter_map(read_collected_job_spend)
                .collect()
        }),
        // The tables the database refused: none when the report says so; one that says nothing
        // of them, as an older probe's, leaves what the store had.
        skipped_tables: item
            .get("skippedTables")
            .map(|skipped| read_skipped_tables(Some(skipped), now)),
        // Without a list, as from an older probe, no table is forgotten.
        unwatched_tables: item
            .get("unwatchedTables")
            .and_then(Value::as_array)
            .map(|tables| read_unwatched_tables(tables)),
    })
}

/// The tables a report says the database has and its collector does not watch.
fn read_unwatched_tables(tables: &[Value]) -> Vec<UnwatchedTable> {
    tables
        .iter()
        .take(MAX_UNWATCHED_TABLES_PER_COLLECTION)
        .filter_map(|table| {
            Some(UnwatchedTable {
                schema: read_name(table.get("schema"))?,
                name: read_name(table.get("name")).filter(|name| !name.is_empty())?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_read_strictly() {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let snapshot = read_table_health_snapshot(
            &json!({
                "engine": "postgresql",
                "collectedAt": "2030-01-01T00:00:00.000Z",
                "isComplete": true,
                "tables": [
                    { "schema": "public", "name": "orders", "kind": "Table", "estimatedRows": "12",
                      "columns": [{ "name": "id", "dataType": "integer", "isNullable": false, "position": 1 }] },
                    { "schema": "public", "name": "orders", "kind": "Table" },
                    { "schema": "public", "name": "bad", "kind": "Sheet" },
                    { "schema": "public", "name": "wide", "kind": "View", "columns": null }
                ],
                "checkResults": [
                    { "checkId": "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d", "values": [{ "segment": null, "value": "2.5" }], "error": null },
                    { "checkId": "nope", "values": [] }
                ],
                "target": { "databaseName": "shop", "host": "db internal", "port": 5432 },
                "warnings": ["x".repeat(400), 5]
            }),
            now,
        );
        let snapshot = snapshot.unwrap_or_else(|| TableHealthSnapshot {
            engine: String::new(),
            collected_at: now,
            tables: Vec::new(),
            is_complete: false,
            warnings: Vec::new(),
            target: None,
            check_results: None,
            seconds_since_stats_reset: None,
            lineage: None,
            is_view_lineage_complete: false,
            spend: None,
            skipped_tables: None,
            unwatched_tables: None,
        });
        // A time in the future is read as now.
        assert_eq!(snapshot.collected_at, now);
        assert_eq!(snapshot.tables.len(), 2);
        assert_eq!(snapshot.tables[0].estimated_rows, Some(12));
        assert_eq!(snapshot.tables[1].columns, None);
        assert_eq!(snapshot.warnings, vec!["x".repeat(300)]);
        assert_eq!(
            snapshot.target,
            Some(TableHealthTarget {
                database_name: Some("shop".to_string()),
                host: None,
                port: Some(5432)
            })
        );
        let results = snapshot.check_results.unwrap_or_default();
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].values,
            vec![CheckValue {
                segment: None,
                value: 2.5
            }]
        );
        assert!(
            read_table_health_snapshot(&json!({ "engine": "excel", "tables": [] }), now).is_none()
        );
    }

    #[test]
    fn an_agent_is_handed_work_only_while_its_owner_turned_it_on() {
        let agent =
            |posture: Option<DatabaseAgentDataObservabilityPosture>| AuthenticatedDatabaseAgent {
                id: Uuid::nil(),
                project_id: Uuid::nil(),
                resource_id: Some(Uuid::nil()),
                resource_type: DATABASE_SERVER_RESOURCE_TYPE.to_string(),
                posture,
            };
        let on = DatabaseAgentDataObservabilityPosture {
            is_on: true,
            setting: Some("true".to_string()),
            off_reason: None,
            engine: Some(DatabaseAgentEngine::Postgresql),
            runs_checks: true,
            runs_custom_sql: false,
            work_version: 2,
        };
        assert!(agent_data_observability(&agent(Some(on.clone()))).is_some());
        assert!(
            agent_data_observability(&agent(Some(DatabaseAgentDataObservabilityPosture {
                is_on: false,
                ..on.clone()
            })))
            .is_none()
        );
        assert!(agent_data_observability(&agent(None)).is_none());
        assert_eq!(
            database_agent_engine_of_kind(Some("MySQL")),
            Some(DatabaseAgentEngine::Mysql)
        );
        assert_eq!(database_agent_engine_of_kind(Some("SQL Server")), None);
        let non_db = AuthenticatedDatabaseAgent {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            resource_id: Some(Uuid::nil()),
            resource_type: "KubernetesCluster".to_string(),
            posture: Some(on),
        };
        assert!(agent_data_observability(&non_db).is_none());
    }

    #[test]
    fn reads_lineage_edges_check_restarts_and_columns_not_read() -> Result<(), &'static str> {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let valid_time = (now - Duration::minutes(5)).to_rfc3339();
        let snapshot = read_table_health_snapshot(
            &json!({
                "engine": "mysql",
                "collectedAt": valid_time,
                "isComplete": true,
                "isViewLineageComplete": true,
                "tables": [
                    {
                        "schema": "shop",
                        "name": "orders",
                        "kind": "Table",
                        "columns": null,
                        "columnsNotRead": true,
                        "entitySetName": "orders_set"
                    }
                ],
                "lineage": [
                    {
                        "source": "Query History",
                        "upstreamDatabase": "raw",
                        "upstreamSchema": "public",
                        "upstreamTable": "events",
                        "downstreamSchema": "shop",
                        "downstreamTable": "orders",
                        "secondsSinceSeen": 45,
                        "seenBy": "etl_bot",
                        "columnMappings": [{"upstreamColumn": "id", "downstreamColumn": "order_id"}]
                    },
                    {
                        "source": "View Definition",
                        "upstreamSchema": "public",
                        "upstreamTable": "customers",
                        "downstreamSchema": "shop",
                        "downstreamTable": "v_orders",
                        "secondsSinceSeen": 99,
                        "seenBy": "ignored"
                    },
                    {
                        "source": "Unknown",
                        "upstreamSchema": "a",
                        "upstreamTable": "b",
                        "downstreamSchema": "c",
                        "downstreamTable": "d"
                    }
                ],
                "checkResults": [
                    {
                        "checkId": "0b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d",
                        "values": [
                            { "segment": "us", "value": 10 },
                            { "segment": 42, "value": "3.5" },
                            { "segment": "bad", "value": true }
                        ],
                        "restartedAfter": "  transient timeout  "
                    },
                    {
                        "checkId": "1b6b4fd3-4d3f-4f2e-9f43-6a1e2f3b4c5d",
                        "values": [],
                        "error": "permission denied",
                        "restartedAfter": "ignored when error is present"
                    }
                ]
            }),
            now,
        )
        .ok_or("snapshot should parse")?;
        assert_eq!(snapshot.collected_at, now - Duration::minutes(5));
        assert!(snapshot.is_view_lineage_complete);
        assert!(snapshot.tables[0].columns_not_read);
        assert_eq!(
            snapshot.tables[0].entity_set_name.as_deref(),
            Some("orders_set")
        );
        let edges = snapshot.lineage.unwrap_or_default();
        assert_eq!(edges.len(), 2);
        assert_eq!(edges[0].upstream_database.as_deref(), Some("raw"));
        assert_eq!(edges[0].seconds_since_seen, Some(45));
        assert_eq!(edges[0].seen_by.as_deref(), Some("etl_bot"));
        assert_eq!(edges[0].column_mappings.len(), 1);
        assert_eq!(edges[1].seconds_since_seen, None);
        assert_eq!(edges[1].seen_by, None);

        let results = snapshot.check_results.unwrap_or_default();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].values.len(), 2);
        assert_eq!(results[0].values[0].segment.as_deref(), Some("us"));
        assert_eq!(results[0].values[1].segment.as_deref(), Some("42"));
        assert_eq!(
            results[0].restarted_after.as_deref(),
            Some("transient timeout")
        );
        assert_eq!(results[1].error.as_deref(), Some("permission denied"));
        assert_eq!(results[1].restarted_after, None);
        assert!(read_check_results(None).is_empty());
        assert_eq!(engine_words(DatabaseAgentEngine::Postgresql), "PostgreSQL");
        assert!(is_view_lineage_due(None, now));
        assert!(!is_view_lineage_due(Some(now - Duration::minutes(30)), now));
        assert!(is_view_lineage_due(Some(now - Duration::hours(2)), now));
        Ok(())
    }

    #[test]
    fn reads_inferred_columns_column_mappings_spend_and_partial_complete_from_probe(
    ) -> Result<(), &'static str> {
        let now = DateTime::from_timestamp(1_767_225_600, 0).unwrap_or_default();
        let snapshot = read_table_health_snapshot(
            &json!({
                "engine": "snowflake",
                "collectedAt": now.to_rfc3339(),
                "isComplete": false,
                "isViewLineageComplete": true,
                "tables": [
                    {
                        "schema": "PUBLIC",
                        "name": "ORDERS",
                        "kind": "Table",
                        "columnsAreInferred": true,
                        "columns": [{ "name": "AMOUNT", "dataType": "NUMBER(10,2)", "isNullable": true, "position": 1 }]
                    }
                ],
                "lineage": [
                    {
                        "source": "Query History",
                        "upstreamSchema": "RAW",
                        "upstreamTable": "EVENTS",
                        "downstreamSchema": "PUBLIC",
                        "downstreamTable": "ORDERS",
                        "secondsSinceSeen": 120,
                        "seenBy": "ETL_USER",
                        "columnMappings": [{ "upstreamColumn": "evt_amount", "downstreamColumn": "AMOUNT" }]
                    }
                ],
                "spend": [
                    {
                        "jobKey": "job-1",
                        "name": "Daily Orders",
                        "user": "DBT_BOT",
                        "warehouse": "TRANSFORM_WH",
                        "team": "data-eng",
                        "runs": 4,
                        "failedRuns": 1,
                        "credits": 2.5,
                        "bytesBilled": null,
                        "writtenTables": [{ "schema": "PUBLIC", "table": "ORDERS" }],
                        "secondsSinceLastRun": 300
                    }
                ]
            }),
            now,
        )
        .ok_or("probe snapshot should parse")?;

        assert!(!snapshot.is_complete);
        assert!(snapshot.tables[0].columns_are_inferred);
        assert_eq!(
            snapshot.tables[0]
                .columns
                .as_ref()
                .and_then(|c| c.first())
                .map(|c| c.data_type.as_str()),
            Some("number(10,2)")
        );
        let edges = snapshot.lineage.ok_or("missing lineage")?;
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].column_mappings.len(), 1);
        assert_eq!(edges[0].column_mappings[0].upstream_column, "evt_amount");
        assert_eq!(edges[0].column_mappings[0].downstream_column, "AMOUNT");
        let spend = snapshot.spend.ok_or("missing spend")?;
        assert_eq!(spend.len(), 1);
        assert_eq!(spend[0].job_key, "job-1");
        assert_eq!(spend[0].credits, Some(2.5));
        assert_eq!(spend[0].written_tables.len(), 1);
        assert_eq!(spend[0].written_tables[0].table, "ORDERS");
        Ok(())
    }
}
