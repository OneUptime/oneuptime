//! Jobs that never said they were jobs: Kubernetes CronJobs, Kubernetes Jobs and functions on a
//! timer or data source, read from a project's traces and recorded through the OpenLineage
//! pipeline/run/lineage/metric path (Node's `TraceJobDiscovery.ts` and `OpenLineageIngest.ts` at
//! `9d77202ce4e`).
//!
//! Every fifteen minutes the last half hour of a project's spans is read from ClickHouse,
//! prefiltered by `idx_attribute_keys` on [`NAMES_A_JOB`] so projects with no jobs skip
//! decoding span attribute maps. Each job run emits a `START` event and, once quiet for three
//! minutes, a `COMPLETE` or `FAIL` event (from `isRootSpan = 1 AND statusCode = 2`), along with
//! the watched tables its database client spans read and wrote.
//!
//! A run ends once, and its metrics tell its alerts. They are noted with its end, as a job that
//! writes them ([`owed_metrics`](super::owed_metrics)), and that job is taken back once ClickHouse
//! has them.

use super::database_agents::read_target;
use super::js::opt_to_ms;
use super::metric_rows::{write_metric_rows, MetricRowsWriter, METRIC_ROWS_PER_INSERT};
use super::owed_metrics::{take_back, OwedBy, OwedMetrics};
use super::pipeline_schedule::{
    data_pipeline_late_at, duration_ratio, expected_interval_in_seconds,
    is_circuit_breaker_stop_ended_by, typical_duration_in_seconds, RUNS_FOR_EXPECTED_INTERVAL,
    RUNS_FOR_TYPICAL_DURATION,
};
use super::pipeline_schedule_check::{
    pipeline_metric_row, DataPipelineRow, PipelineScheduleValue, DATA_PIPELINE_METRICS,
    RUN_DURATION_METRIC, RUN_DURATION_RATIO_METRIC, RUN_FAILED_METRIC,
};
use super::read_scope::{iso, table};
use super::table_usage::{push_window, read_date, NAMES_A_DATABASE, USAGE_COLUMNS};
use super::table_usage_matching::{AccessKind, SpanCalls, UsageAsset, UsageCatalog, UsageStore};
use chrono::{DateTime, Duration, Utc};
use ou_database_agent::js::{js_trim, utf16_len, utf16_prefix};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::data_pipeline_runs::{has_failed_last, run_of_pipeline};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{CreateBy, FoundOut, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// How far back each discovery run reads spans (`TRACE_JOB_WINDOW_IN_MINUTES`).
pub const TRACE_JOB_WINDOW_IN_MINUTES: i64 = 30;

/// The granules holding a span that names a job (`granulesWithAnyAttributeKey(TRACE_JOB_ATTRIBUTES)`).
const NAMES_A_JOB: &str = "indexHint(hasAny(attributeKeys, ['resource.k8s.cronjob.name', 'resource.k8s.job.name', 'resource.faas.name']))";

/// A run still sending spans this recently has not ended, whatever it says so far
/// (`RUN_QUIET_IN_MILLISECONDS`).
const RUN_QUIET_IN_MILLISECONDS: i64 = 3 * 60 * 1000;

/// Most runs read per project in one window (`MAX_RUNS_PER_PROJECT`).
const MAX_RUNS_PER_PROJECT: usize = 2_000;
/// Most table-touch rows read per project in one window (`MAX_TABLE_ROWS_PER_PROJECT`).
const MAX_TABLE_ROWS_PER_PROJECT: usize = 10_000;
/// Most runs of one job taken from a window (`MAX_RUNS_PER_JOB`).
pub const MAX_RUNS_PER_JOB: usize = 15;

const MAX_NAME_LENGTH: usize = 200;
/// What a run's id fits in (`MAX_RUN_KEY_LENGTH`).
const MAX_RUN_KEY_LENGTH: usize = 100;
const MAX_ERROR_LENGTH: usize = 2_000;
const MAX_DATASETS_KEPT: usize = 50;
const MAX_STORES_PER_PROJECT: i64 = 1_000;
const MAX_ASSETS_PER_PROJECT: i64 = 50_000;
/// How precisely a pipeline's edge keeps its last sighting: a busy pipeline writes it hourly
/// (`PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS`).
pub const PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS: i64 = 60 * 60;
const LINEAGE_EDGES_PER_INSERT: usize = 500;

/// Which job a span is part of, and which of its runs (`jobColumns`).
const JOB_COLUMNS: &str = "multiIf(\
 attributes['resource.k8s.cronjob.name'] != '', attributes['resource.k8s.cronjob.name'], \
 attributes['resource.k8s.job.name'] != '', attributes['resource.k8s.job.name'], \
 attributes['resource.faas.name'] != '' AND attributes['faas.trigger'] IN ('timer', 'datasource'), attributes['resource.faas.name'], \
 '') AS jobName, \
 multiIf(\
 attributes['resource.k8s.cronjob.name'] != '' OR attributes['resource.k8s.job.name'] != '', \
 concat('kubernetes://', attributes['resource.k8s.cluster.name'], '/', attributes['resource.k8s.namespace.name']), \
 concat('function://', attributes['resource.cloud.provider'])) AS jobNamespace, \
 multiIf(\
 attributes['resource.k8s.job.name'] != '', attributes['resource.k8s.job.name'], \
 attributes['faas.invocation_id'] != '', attributes['faas.invocation_id'], \
 traceId) AS runKey";

/// One run of one job, as its spans say (`TraceJobRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceJobRun {
    /// `kubernetes://<cluster>/<namespace>` or `function://<cloud>`.
    pub job_namespace: String,
    /// CronJob, Job, or timer/datasource function name.
    pub job_name: String,
    /// Kubernetes Job name, FaaS invocation id, or trace id.
    pub run_key: String,
    /// Earliest span start in the window.
    pub started_at: DateTime<Utc>,
    /// Latest span end in the window.
    pub ended_at: DateTime<Utc>,
    /// Count of failed root spans (`isRootSpan = 1 AND statusCode = 2`).
    pub failed_root_count: i64,
    /// Status message from a failed root span, clipped to [`MAX_ERROR_LENGTH`].
    pub error_message: Option<String>,
    /// Sample trace id of the run.
    pub trace_id: Option<String>,
}

/// One table a run touched, as its database client spans name it (`TraceJobTableRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceJobTableRow {
    /// Job namespace.
    pub job_namespace: String,
    /// Job name.
    pub job_name: String,
    /// Run key.
    pub run_key: String,
    /// Database call attributes matched against [`UsageCatalog`].
    pub calls: SpanCalls,
}

/// A run lifecycle event fed into the OpenLineage ingest path (`OpenLineageRunEvent` subset used
/// by trace job discovery).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceJobEvent {
    /// `START`, `COMPLETE`, `FAIL`, `ABORT`, `RUNNING`, or `RESCHEDULED`.
    pub event_type: &'static str,
    /// When the event occurred.
    pub event_time: DateTime<Utc>,
    /// Run identifier.
    pub run_id: String,
    /// Job namespace.
    pub job_namespace: String,
    /// Job name.
    pub job_name: String,
    /// Error message on failed runs.
    pub error_message: Option<String>,
    /// Watched tables read by this run.
    pub input_data_asset_ids: Vec<Uuid>,
    /// Watched tables written by this run.
    pub output_data_asset_ids: Vec<Uuid>,
    /// Trace id of the run.
    pub trace_id: Option<String>,
}

fn append_job_window(
    statement: &mut Statement,
    project_id: Uuid,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) {
    statement.push_sql("SpanItemV3 WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    push_window(statement, since, until);
    statement.push_sql(&format!(" AND {NAMES_A_JOB}"));
}

/// ClickHouse statement reading a project's job runs in `[since, until)`
/// (`buildTraceJobRunsStatement`).
pub fn build_trace_job_runs_statement(
    project_id: Uuid,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT jobNamespace, jobName, runKey, min(startTime) AS startedAt, max(endTime) AS endedAt, \
         countIf(isRootSpan = 1 AND statusCode = 2) AS failedRootCount, \
         anyIf(statusMessage, isRootSpan = 1 AND statusCode = 2) AS errorMessage, \
         any(traceId) AS traceId \
         FROM (SELECT traceId, startTime, endTime, statusCode, statusMessage, isRootSpan, {JOB_COLUMNS} FROM "
    ));
    append_job_window(&mut statement, project_id, since, until);
    statement.push_sql(&format!(
        ") WHERE jobName != '' GROUP BY jobNamespace, jobName, runKey \
         ORDER BY startedAt DESC LIMIT {MAX_RUNS_PER_PROJECT}"
    ));
    statement
}

/// ClickHouse statement reading the database client calls made by a project's jobs in
/// `[since, until)` (`buildTraceJobTablesStatement`).
pub fn build_trace_job_tables_statement(
    project_id: Uuid,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Statement {
    let mut statement = Statement::from_sql(format!(
        "SELECT jobNamespace, jobName, runKey, serviceId, dbSystem, dbNamespace, serverAddress, \
         collection, operation, count() AS callCount, countIf(statusCode = 2) AS errorCount, \
         max(startTime) AS lastSeenAt \
         FROM (SELECT statusCode, startTime, traceId, {JOB_COLUMNS}, {USAGE_COLUMNS} FROM "
    ));
    append_job_window(&mut statement, project_id, since, until);
    statement.push_sql(&format!(" AND {NAMES_A_DATABASE} AND kind = "));
    statement.push_param(ChParamType::String, "SPAN_KIND_CLIENT");
    statement.push_sql(&format!(
        ") WHERE jobName != '' AND dbSystem != '' AND collection != '' \
         GROUP BY jobNamespace, jobName, runKey, serviceId, dbSystem, dbNamespace, serverAddress, \
         collection, operation LIMIT {MAX_TABLE_ROWS_PER_PROJECT}"
    ));
    statement
}

fn read_name(value: Option<&Value>, max_length: usize) -> String {
    let owned;
    let raw = match value {
        None | Some(Value::Null) => "",
        Some(Value::String(text)) => text.as_str(),
        Some(other) => {
            owned = other.to_string();
            owned.as_str()
        }
    };
    let trimmed = js_trim(raw);
    if utf16_len(trimmed) <= max_length {
        trimmed.to_string()
    } else {
        String::new()
    }
}

fn read_count(value: Option<&Value>) -> i64 {
    value
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
        .unwrap_or(0)
}

/// Parses one row of [`build_trace_job_runs_statement`] (`readTraceJobRun`).
pub fn read_trace_job_run(row: &Value) -> Option<TraceJobRun> {
    let job_name = read_name(row.get("jobName"), MAX_NAME_LENGTH);
    let run_key = read_name(row.get("runKey"), MAX_RUN_KEY_LENGTH);
    let started_at = read_date(row.get("startedAt"))?;
    let ended_at = read_date(row.get("endedAt"))?;
    if job_name.is_empty() || run_key.is_empty() {
        return None;
    }
    let error_raw = match row.get("errorMessage") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    let error_clipped = utf16_prefix(&error_raw, MAX_ERROR_LENGTH);
    let error_message = (!error_clipped.is_empty()).then(|| error_clipped.to_string());
    let trace_id = read_name(row.get("traceId"), MAX_NAME_LENGTH);
    Some(TraceJobRun {
        job_namespace: read_name(row.get("jobNamespace"), MAX_NAME_LENGTH),
        job_name,
        run_key,
        started_at,
        ended_at,
        failed_root_count: read_count(row.get("failedRootCount")),
        error_message,
        trace_id: (!trace_id.is_empty()).then_some(trace_id),
    })
}

fn read_trace_job_table_row(row: &Value) -> Option<TraceJobTableRow> {
    read_date(row.get("lastSeenAt"))?;
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(TraceJobTableRow {
        job_namespace: read_name(row.get("jobNamespace"), MAX_NAME_LENGTH),
        job_name: read_name(row.get("jobName"), MAX_NAME_LENGTH),
        run_key: read_name(row.get("runKey"), MAX_RUN_KEY_LENGTH),
        calls: SpanCalls {
            db_system: text("dbSystem"),
            db_namespace: text("dbNamespace"),
            server_address: text("serverAddress"),
            collection: text("collection"),
            operation: text("operation"),
        },
    })
}

fn run_map_key(job_namespace: &str, job_name: &str, run_key: &str) -> String {
    format!("{job_namespace}|{job_name}|{run_key}")
}

fn push_unique(list: &mut Vec<Uuid>, id: Uuid) {
    if !list.contains(&id) {
        list.push(id);
    }
}

/// Converts trace job runs and their matched database spans into OpenLineage-shaped run events
/// (`toTraceJobEvents`): always `START` at `started_at`, plus `FAIL` or `COMPLETE` at `ended_at`
/// once the run has been quiet for at least three minutes. Caps runs per job at
/// [`MAX_RUNS_PER_JOB`], keeping the newest first as returned by ClickHouse.
pub fn to_trace_job_events(
    runs: &[TraceJobRun],
    tables: &[TraceJobTableRow],
    catalog: &UsageCatalog,
    now: DateTime<Utc>,
) -> Vec<TraceJobEvent> {
    let mut inputs: HashMap<String, Vec<Uuid>> = HashMap::new();
    let mut outputs: HashMap<String, Vec<Uuid>> = HashMap::new();

    for row in tables {
        let Some(found) = catalog.match_calls(&row.calls) else {
            continue;
        };
        let key = run_map_key(&row.job_namespace, &row.job_name, &row.run_key);
        let bucket = if found.access == AccessKind::Write {
            outputs.entry(key).or_default()
        } else {
            inputs.entry(key).or_default()
        };
        push_unique(bucket, found.data_asset_id);
    }

    let mut seen_per_job: HashMap<String, usize> = HashMap::new();
    let mut events = Vec::new();

    for run in runs {
        let job_key = format!("{}|{}", run.job_namespace, run.job_name);
        let seen = seen_per_job.entry(job_key).or_insert(0);
        if *seen >= MAX_RUNS_PER_JOB {
            continue;
        }
        *seen += 1;

        let key = run_map_key(&run.job_namespace, &run.job_name, &run.run_key);
        let input_ids = inputs.get(&key).cloned().unwrap_or_default();
        let output_ids = outputs.get(&key).cloned().unwrap_or_default();

        events.push(TraceJobEvent {
            event_type: "START",
            event_time: run.started_at,
            run_id: run.run_key.clone(),
            job_namespace: run.job_namespace.clone(),
            job_name: run.job_name.clone(),
            error_message: None,
            input_data_asset_ids: input_ids.clone(),
            output_data_asset_ids: output_ids.clone(),
            trace_id: run.trace_id.clone(),
        });

        if now.timestamp_millis() - run.ended_at.timestamp_millis() >= RUN_QUIET_IN_MILLISECONDS {
            let failed = run.failed_root_count > 0;
            events.push(TraceJobEvent {
                event_type: if failed { "FAIL" } else { "COMPLETE" },
                event_time: run.ended_at,
                run_id: run.run_key.clone(),
                job_namespace: run.job_namespace.clone(),
                job_name: run.job_name.clone(),
                error_message: if failed {
                    run.error_message.clone()
                } else {
                    None
                },
                input_data_asset_ids: input_ids,
                output_data_asset_ids: output_ids,
                trace_id: run.trace_id.clone(),
            });
        }
    }

    events
}

fn is_final_state(state: Option<&str>) -> bool {
    matches!(state, Some("COMPLETE" | "FAIL" | "ABORT" | "RESCHEDULED"))
}

fn is_failed_state(state: Option<&str>) -> bool {
    matches!(state, Some("FAIL" | "ABORT"))
}

/// Edge key matching `OpenLineageIngest.getPipelineEdgeKey`.
pub fn pipeline_edge_key(
    upstream_data_asset_id: Option<Uuid>,
    downstream_data_asset_id: Uuid,
    pipeline_id: Uuid,
) -> String {
    match upstream_data_asset_id {
        Some(upstream) => format!("{upstream}:{downstream_data_asset_id}:{pipeline_id}"),
        None => format!("writes:{downstream_data_asset_id}:{pipeline_id}"),
    }
}

/// Reads the project's Data Observability catalog for pipeline dataset matching
/// (`OpenLineageIngest.readCatalog`): all non-archived Data Observability stores whose target is
/// known (whether or not table health polling is enabled), and all non-dropped tables.
pub async fn read_pipeline_catalog(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<UsageCatalog, sqlx::Error> {
    let stores: Vec<(Uuid, String, Option<Value>)> = sqlx::query_as(
        r#"SELECT "_id", "kind", "tableHealthTarget" FROM "DataStore"
           WHERE "projectId" = $1 AND "isArchived" = false
             AND "kind" = ANY($2) AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&DATA_OBSERVABILITY_KINDS[..])
    .bind(MAX_STORES_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let stores: Vec<UsageStore> = stores
        .into_iter()
        .filter_map(|(id, kind, target)| {
            let target = read_target(target.as_ref())?;
            Some(UsageStore {
                id,
                kind,
                database_name: target.database_name,
                server_address: target.host,
            })
        })
        .collect();
    if stores.is_empty() {
        return Ok(UsageCatalog::default());
    }
    let assets: Vec<(Uuid, Uuid, Option<String>, String)> = sqlx::query_as(
        r#"SELECT "_id", "dataStoreId", "schemaName", "name" FROM "DataAsset"
           WHERE "projectId" = $1 AND "isDropped" = false AND "dataStoreId" IS NOT NULL
             AND "name" <> '' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_ASSETS_PER_PROJECT)
    .fetch_all(pool)
    .await?;
    let assets = assets
        .into_iter()
        .map(|(id, data_store_id, schema_name, name)| UsageAsset {
            id,
            data_store_id,
            schema_name: schema_name.unwrap_or_default(),
            name,
        })
        .collect();
    Ok(UsageCatalog::new(stores, assets))
}

/// Stores and services used by [`TraceJobDiscovery`].
pub struct TraceJobDiscovery<'a> {
    /// Primary database.
    pub pool: &'a PgPool,
    /// Hooked record service, so a brand-new `DataPipeline` fires its owner rules hook.
    pub service: &'a PgService,
    /// Telemetry database holding `SpanItemV3`.
    pub clickhouse: &'a ClickHouseClient,
    /// Writer for pipeline run metrics (`run_failed`, `run_duration`, `run_duration_ratio`).
    pub writer: &'a dyn MetricRowsWriter,
    /// Monitor metric retention cache.
    pub retention: &'a MonitorMetricRetention,
}

impl std::fmt::Debug for TraceJobDiscovery<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceJobDiscovery").finish_non_exhaustive()
    }
}

/// Existing `DataPipeline` snapshot needed when recording one event.
struct KeptPipeline {
    id: Uuid,
    job_name: String,
    job_namespace: String,
    run_count: i32,
    last_run_id: Option<String>,
    last_run_started_at: Option<DateTime<Utc>>,
    typical_run_duration_in_seconds: Option<i64>,
    expected_run_interval_in_seconds: Option<i64>,
    circuit_breaker_stopped_at: Option<DateTime<Utc>>,
    has_failed_last: bool,
}

impl TraceJobDiscovery<'_> {
    /// Reads the last 30 minutes of job spans for `project_id` and records pipelines, runs,
    /// schedules, lineage edges and run metrics (`TraceJobDiscovery.discoverProject`).
    /// Returns the number of events recorded.
    pub async fn discover_project(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<usize, String> {
        let since = now - Duration::minutes(TRACE_JOB_WINDOW_IN_MINUTES);
        let run_rows = self
            .query(&build_trace_job_runs_statement(project_id, since, now))
            .await?;
        let runs: Vec<TraceJobRun> = run_rows.iter().filter_map(read_trace_job_run).collect();
        if runs.is_empty() {
            return Ok(0);
        }

        let catalog = read_pipeline_catalog(self.pool, project_id)
            .await
            .map_err(|error| error.to_string())?;
        let tables: Vec<TraceJobTableRow> = match self
            .query(&build_trace_job_tables_statement(project_id, since, now))
            .await
        {
            Ok(rows) => rows.iter().filter_map(read_trace_job_table_row).collect(),
            Err(error) => {
                // Extra to the runs: a job with no tables is still a job.
                tracing::error!(
                    "Data Observability: could not read which tables the jobs of project {project_id} touch: {error}"
                );
                Vec::new()
            }
        };

        let events = to_trace_job_events(&runs, &tables, &catalog, now);
        ingest_trace_job_events(
            self.pool,
            self.service,
            self.writer,
            self.retention,
            project_id,
            events,
        )
        .await
    }

    async fn query(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &QuerySettings::interactive())
            .await
            .map_err(|error| error.to_string())
    }
}

/// Records trace job events through Node's `OpenLineageIngest.ingest` semantics: upserts each
/// `DataPipeline` (firing owner-rule hooks on create), upserts each `DataPipelineRun` (preserving
/// final states and `traceId`), learns `expectedRunIntervalInSeconds` /
/// `typicalRunDurationInSeconds` / `lateAt`, clears stale circuit-breaker stops, upserts
/// `DataAssetLineage` edges with hourly precision, and writes ClickHouse pipeline run metrics.
pub async fn ingest_trace_job_events(
    pool: &PgPool,
    service: &PgService,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    project_id: Uuid,
    mut events: Vec<TraceJobEvent>,
) -> Result<usize, String> {
    if events.is_empty() {
        return Ok(0);
    }
    let retention_days = retention.retention_days(pool, Utc::now()).await;
    // In the order they happened: a START before its COMPLETE.
    events.sort_by_key(|event| event.event_time.timestamp_millis());
    let mut ended = EndedRuns::default();
    let mut recorded = 0usize;

    for event in &events {
        match record_event(pool, service, project_id, event, &mut ended, retention_days).await {
            Ok(()) => recorded += 1,
            Err(error) => {
                tracing::error!(
                    "Data Observability: could not record an OpenLineage event of project {project_id}: {error}"
                );
            }
        }
    }

    let written = write_metric_rows(
        writer,
        project_id,
        &ended.metric_rows,
        &DATA_PIPELINE_METRICS,
        METRIC_ROWS_PER_INSERT,
    )
    .await;
    match written {
        Ok(()) => {
            if let Err(error) = take_back(pool, &ended.jobs).await {
                tracing::warn!(
                    "Data Observability: the metrics of the ended runs of project {project_id} are written twice: {error}"
                );
            }
        }
        Err(error) => tracing::error!(
            "Data Observability: the metrics of the ended runs of project {project_id} were not taken and are tried again: {error}"
        ),
    }

    Ok(recorded)
}

/// The runs that ended, and what their alerts are to hear of them.
#[derive(Default)]
struct EndedRuns {
    metric_rows: Vec<Value>,
    /// The jobs that write these rows, should this not.
    jobs: Vec<String>,
}

async fn record_event(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    event: &TraceJobEvent,
    ended: &mut EndedRuns,
    retention_days: i64,
) -> Result<(), String> {
    let pipeline = upsert_pipeline(pool, service, project_id, event).await?;
    if !event.run_id.is_empty() {
        record_run(pool, project_id, &pipeline, event, ended, retention_days).await?;
    }
    let mut edges: Vec<(Option<Uuid>, Uuid)> = Vec::new();
    for &output in &event.output_data_asset_ids {
        // Every table a pipeline writes knows the pipeline, whatever it reads.
        edges.push((None, output));
        for &input in &event.input_data_asset_ids {
            if input != output {
                edges.push((Some(input), output));
            }
        }
    }
    upsert_lineage_edges(pool, project_id, pipeline.id, &edges, event.event_time)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

async fn upsert_pipeline(
    pool: &PgPool,
    service: &PgService,
    project_id: Uuid,
    event: &TraceJobEvent,
) -> Result<KeptPipeline, String> {
    let pipeline_key = format!("{}/{}", event.job_namespace, event.job_name);
    let existing = sqlx::query(
        r#"SELECT "_id", "jobName", "jobNamespace", "runCount", "lastRunId", "lastRunStartedAt",
                  "typicalRunDurationInSeconds", "expectedRunIntervalInSeconds",
                  "circuitBreakerStoppedAt", "lastSuccessAt", "lastFailureAt"
           FROM "DataPipeline"
           WHERE "projectId" = $1 AND "pipelineKey" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(&pipeline_key)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;

    if let Some(row) = existing {
        return Ok(KeptPipeline {
            id: row.try_get("_id").map_err(|e| e.to_string())?,
            job_name: row.try_get("jobName").map_err(|e| e.to_string())?,
            job_namespace: row.try_get("jobNamespace").map_err(|e| e.to_string())?,
            run_count: row
                .try_get::<Option<i32>, _>("runCount")
                .map_err(|e| e.to_string())?
                .unwrap_or(0),
            last_run_id: row.try_get("lastRunId").map_err(|e| e.to_string())?,
            last_run_started_at: opt_to_ms(
                row.try_get("lastRunStartedAt").map_err(|e| e.to_string())?,
            ),
            typical_run_duration_in_seconds: row
                .try_get::<Option<i32>, _>("typicalRunDurationInSeconds")
                .map_err(|e| e.to_string())?
                .map(i64::from),
            expected_run_interval_in_seconds: row
                .try_get::<Option<i32>, _>("expectedRunIntervalInSeconds")
                .map_err(|e| e.to_string())?
                .map(i64::from),
            circuit_breaker_stopped_at: opt_to_ms(
                row.try_get("circuitBreakerStoppedAt")
                    .map_err(|e| e.to_string())?,
            ),
            has_failed_last: has_failed_last(
                row.try_get("lastSuccessAt").map_err(|e| e.to_string())?,
                row.try_get("lastFailureAt").map_err(|e| e.to_string())?,
            ),
        });
    }

    let data = Map::from_iter([
        ("projectId".to_string(), json!(project_id.to_string())),
        ("jobNamespace".to_string(), json!(event.job_namespace)),
        ("jobName".to_string(), json!(event.job_name)),
        ("pipelineKey".to_string(), json!(pipeline_key)),
        ("inputs".to_string(), json!([])),
        ("outputs".to_string(), json!([])),
        ("runCount".to_string(), json!(0)),
        ("firstSeenAt".to_string(), json!(iso(event.event_time))),
    ]);
    let created = service
        .create_with(
            table("DataPipeline").map_err(|e| e.to_string())?,
            CreateBy::new(data, InteractionProps::root()),
        )
        .await
        .map_err(|error| error.to_string())?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| "DataPipeline create returned no _id".to_string())?;

    Ok(KeptPipeline {
        id,
        job_name: event.job_name.clone(),
        job_namespace: event.job_namespace.clone(),
        run_count: 0,
        last_run_id: None,
        last_run_started_at: None,
        typical_run_duration_in_seconds: None,
        expected_run_interval_in_seconds: None,
        circuit_breaker_stopped_at: None,
        has_failed_last: false,
    })
}

async fn record_run(
    pool: &PgPool,
    project_id: Uuid,
    pipeline: &KeptPipeline,
    event: &TraceJobEvent,
    ended: &mut EndedRuns,
    retention_days: i64,
) -> Result<(), String> {
    let is_final = is_final_state(Some(event.event_type));
    let is_failed = is_failed_state(Some(event.event_type));
    let ends_otherwise = if pipeline.has_failed_last {
        event.event_type == "COMPLETE"
    } else {
        is_failed
    };
    let mut found = FoundOut::about(run_of_pipeline(project_id, pipeline.id, ends_otherwise)).await;
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    let existing = sqlx::query(
        r#"SELECT "_id", "state", "startedAt", "endedAt", "outputDataAssetIds"
           FROM "DataPipelineRun"
           WHERE "dataPipelineId" = $1 AND "runId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(pipeline.id)
    .bind(&event.run_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    let existing_id: Option<Uuid> = existing
        .as_ref()
        .map(|row| row.try_get("_id"))
        .transpose()
        .map_err(|e| e.to_string())?;
    let prev_state: Option<String> = existing
        .as_ref()
        .map(|row| row.try_get("state"))
        .transpose()
        .map_err(|e| e.to_string())?;
    let prev_started: Option<DateTime<Utc>> = existing
        .as_ref()
        .and_then(|row| row.try_get::<Option<DateTime<Utc>>, _>("startedAt").ok())
        .flatten()
        .and_then(|at| opt_to_ms(Some(at)));
    let prev_ended: Option<DateTime<Utc>> = existing
        .as_ref()
        .and_then(|row| row.try_get::<Option<DateTime<Utc>>, _>("endedAt").ok())
        .flatten()
        .and_then(|at| opt_to_ms(Some(at)));
    let prev_outputs: Vec<String> = existing
        .as_ref()
        .and_then(|row| row.try_get::<Option<Value>, _>("outputDataAssetIds").ok())
        .flatten()
        .and_then(|value| value.as_array().cloned())
        .map(|items| {
            items
                .into_iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let mut output_ids: Vec<String> = Vec::new();
    let mut seen_outputs: HashSet<String> = HashSet::new();
    for id in prev_outputs
        .into_iter()
        .chain(event.output_data_asset_ids.iter().map(Uuid::to_string))
    {
        if output_ids.len() >= MAX_DATASETS_KEPT {
            break;
        }
        if seen_outputs.insert(id.clone()) {
            output_ids.push(id);
        }
    }
    let output_ids_json = Value::Array(output_ids.into_iter().map(Value::String).collect());

    let was_final = is_final_state(prev_state.as_deref());
    // A late RUNNING/START never reopens a run that ended.
    let state: String = if was_final && !is_final {
        prev_state.unwrap_or_else(|| event.event_type.to_string())
    } else {
        event.event_type.to_string()
    };
    let started_at = match prev_started {
        Some(prev) if prev < event.event_time => prev,
        _ => event.event_time,
    };
    let ended_at = if is_final {
        Some(event.event_time)
    } else {
        prev_ended
    };
    let duration_in_seconds: Option<i64> = ended_at.map(|end| {
        let diff_ms = (end.timestamp_millis() - started_at.timestamp_millis()).max(0);
        (diff_ms + 500) / 1000
    });
    let duration_i32 = duration_in_seconds.map(|d| i32::try_from(d).unwrap_or(i32::MAX));
    let error_message: Option<String> = if is_failed || event.event_type == "RESCHEDULED" {
        event
            .error_message
            .as_deref()
            .map(|message| utf16_prefix(message, MAX_ERROR_LENGTH))
            .filter(|message| !message.is_empty())
            .map(str::to_string)
    } else {
        None
    };

    if let Some(run_uuid) = existing_id {
        sqlx::query(
            r#"UPDATE "DataPipelineRun"
               SET "state" = $2,
                   "startedAt" = $3,
                   "endedAt" = $4,
                   "durationInSeconds" = $5,
                   "errorMessage" = COALESCE($6, "errorMessage"),
                   "traceId" = COALESCE($7, "traceId"),
                   "outputDataAssetIds" = $8,
                   "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(run_uuid)
        .bind(&state)
        .bind(started_at)
        .bind(ended_at)
        .bind(duration_i32)
        .bind(&error_message)
        .bind(&event.trace_id)
        .bind(&output_ids_json)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    } else {
        sqlx::query(
            r#"INSERT INTO "DataPipelineRun"
                 ("_id", "projectId", "dataPipelineId", "runId", "state", "startedAt", "endedAt",
                  "durationInSeconds", "errorMessage", "traceId", "inputs", "outputs",
                  "outputDataAssetIds", "version", "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, '[]'::jsonb, '[]'::jsonb, $11, 1, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(pipeline.id)
        .bind(&event.run_id)
        .bind(&state)
        .bind(started_at)
        .bind(ended_at)
        .bind(duration_i32)
        .bind(&error_message)
        .bind(&event.trace_id)
        .bind(&output_ids_json)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    }

    let is_latest = pipeline.last_run_started_at.is_none()
        || pipeline.last_run_id.as_deref() == Some(event.run_id.as_str())
        || pipeline
            .last_run_started_at
            .is_some_and(|prev| started_at >= prev);
    let ends_now = is_final && !was_final;
    // A new run is a new start to learn the schedule from.
    let expected_interval = if existing_id.is_some() {
        None
    } else {
        learn_expected_interval(&mut tx, pipeline.id)
            .await
            .map_err(|error| error.to_string())?
    };
    // A completed run is a new duration to learn the typical one from.
    let typical_duration = if ends_now && event.event_type == "COMPLETE" {
        learn_typical_duration(&mut tx, pipeline.id)
            .await
            .map_err(|error| error.to_string())?
    } else {
        None
    };
    let is_late_at_moved = is_latest || expected_interval.is_some();
    let late_at = data_pipeline_late_at(
        if is_latest {
            Some(started_at)
        } else {
            pipeline.last_run_started_at
        },
        expected_interval.or(pipeline.expected_run_interval_in_seconds),
    );
    let ends_circuit_breaker_stop =
        is_circuit_breaker_stop_ended_by(pipeline.circuit_breaker_stopped_at, started_at);

    let new_run_count: Option<i32> = if existing_id.is_some() {
        None
    } else {
        Some(pipeline.run_count.saturating_add(1))
    };
    let expected_interval_i32 = expected_interval.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
    let typical_duration_i32 = typical_duration.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
    let record_success = ends_now && event.event_type == "COMPLETE";
    let record_failure = ends_now && is_failed;

    (found.read_before(&mut tx).await).map_err(|error| error.to_string())?;
    sqlx::query(
        r#"UPDATE "DataPipeline"
           SET "runCount" = COALESCE($2, "runCount"),
               "expectedRunIntervalInSeconds" = COALESCE($3, "expectedRunIntervalInSeconds"),
               "lateAt" = CASE WHEN $4 THEN $5 ELSE "lateAt" END,
               "typicalRunDurationInSeconds" = COALESCE($6, "typicalRunDurationInSeconds"),
               "lastRunId" = CASE WHEN $7 THEN $8 ELSE "lastRunId" END,
               "lastRunState" = CASE WHEN $7 THEN $9 ELSE "lastRunState" END,
               "lastRunStartedAt" = CASE WHEN $7 THEN $10 ELSE "lastRunStartedAt" END,
               "lastRunEndedAt" = CASE WHEN $7 THEN $11 ELSE "lastRunEndedAt" END,
               "lastRunDurationInSeconds" = CASE WHEN $7 THEN $12 ELSE "lastRunDurationInSeconds" END,
               "lastSuccessAt" = CASE WHEN $13 THEN $14 ELSE "lastSuccessAt" END,
               "lastFailureAt" = CASE WHEN $15 THEN $14 ELSE "lastFailureAt" END,
               "lastErrorMessage" = CASE WHEN $15 THEN $16 ELSE "lastErrorMessage" END,
               "circuitBreakerStoppedAt" = CASE WHEN $17 THEN NULL ELSE "circuitBreakerStoppedAt" END,
               "circuitBreakerReasons" = CASE WHEN $17 THEN NULL ELSE "circuitBreakerReasons" END,
               "updatedAt" = now()
           WHERE "_id" = $1"#,
    )
    .bind(pipeline.id)
    .bind(new_run_count)
    .bind(expected_interval_i32)
    .bind(is_late_at_moved)
    .bind(late_at)
    .bind(typical_duration_i32)
    .bind(is_latest)
    .bind(&event.run_id)
    .bind(&state)
    .bind(started_at)
    .bind(ended_at)
    .bind(duration_i32)
    .bind(record_success)
    .bind(event.event_time)
    .bind(record_failure)
    .bind(&error_message)
    .bind(ends_circuit_breaker_stop)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    (found.read_after(&mut tx).await).map_err(|error| error.to_string())?;

    // The metrics are written once, as the run ends.
    let owed = ends_now.then(|| OwedMetrics {
        project_id,
        owed_by: OwedBy::PipelineRun,
        owed_since: Utc::now(),
        rows: ended_run_rows(
            project_id,
            pipeline,
            event,
            duration_in_seconds,
            retention_days,
        ),
        check: None,
    });
    let job = owed.as_ref().map(OwedMetrics::job);
    if let Some(job) = &job {
        job.queue_on(&mut tx)
            .await
            .map_err(|error| error.to_string())?;
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    found.tell().await;
    if let (Some(owed), Some(job)) = (owed, job) {
        ended.metric_rows.extend(owed.rows);
        ended.jobs.push(job.idempotency_key);
    }

    Ok(())
}

/// The metric rows of a run that ended: whether it failed, how long it took, and how that is
/// against a typical run.
fn ended_run_rows(
    project_id: Uuid,
    pipeline: &KeptPipeline,
    event: &TraceJobEvent,
    duration_in_seconds: Option<i64>,
    retention_days: i64,
) -> Vec<Value> {
    let row_pipeline = DataPipelineRow {
        id: pipeline.id,
        project_id,
        job_name: pipeline.job_name.clone(),
        job_namespace: pipeline.job_namespace.clone(),
        last_run_state: None,
        last_run_started_at: None,
        typical_run_duration_in_seconds: pipeline.typical_run_duration_in_seconds,
        expected_run_interval_in_seconds: pipeline.expected_run_interval_in_seconds,
        circuit_breaker_checked_at: None,
        circuit_breaker_stopped_at: None,
    };
    let is_failed = is_failed_state(Some(event.event_type));
    let mut values = vec![(RUN_FAILED_METRIC, if is_failed { 1.0 } else { 0.0 })];
    if let Some(duration) = duration_in_seconds.filter(|_| event.event_type != "RESCHEDULED") {
        values.push((RUN_DURATION_METRIC, duration as f64));
        // Against the typical run before this one: a slow run does not excuse itself.
        if let Some(ratio) = duration_ratio(duration, pipeline.typical_run_duration_in_seconds) {
            values.push((RUN_DURATION_RATIO_METRIC, ratio));
        }
    }
    values
        .into_iter()
        .map(|(metric_name, value)| {
            pipeline_metric_row(
                &row_pipeline,
                &PipelineScheduleValue { metric_name, value },
                event.event_time,
                retention_days,
            )
        })
        .collect()
}

async fn learn_expected_interval(
    conn: &mut PgConnection,
    data_pipeline_id: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    type StartRow = (Option<DateTime<Utc>>, Option<DateTime<Utc>>);
    let rows: Vec<StartRow> = sqlx::query_as(
        r#"SELECT "startedAt", "scheduledAt" FROM "DataPipelineRun"
           WHERE "dataPipelineId" = $1 AND "deletedAt" IS NULL
           ORDER BY "startedAt" DESC LIMIT $2"#,
    )
    .bind(data_pipeline_id)
    .bind(i64::try_from(RUNS_FOR_EXPECTED_INTERVAL).unwrap_or(50))
    .fetch_all(conn)
    .await?;
    let starts: Vec<DateTime<Utc>> = rows
        .into_iter()
        .filter_map(|(started_at, scheduled_at)| scheduled_at.or(started_at))
        .collect();
    Ok(expected_interval_in_seconds(&starts))
}

async fn learn_typical_duration(
    conn: &mut PgConnection,
    data_pipeline_id: Uuid,
) -> Result<Option<i64>, sqlx::Error> {
    let rows: Vec<Option<i32>> = sqlx::query_scalar(
        r#"SELECT "durationInSeconds" FROM "DataPipelineRun"
           WHERE "dataPipelineId" = $1 AND "state" = 'COMPLETE' AND "deletedAt" IS NULL
           ORDER BY "startedAt" DESC LIMIT $2"#,
    )
    .bind(data_pipeline_id)
    .bind(i64::try_from(RUNS_FOR_TYPICAL_DURATION).unwrap_or(20))
    .fetch_all(conn)
    .await?;
    let durations: Vec<i64> = rows.into_iter().flatten().map(i64::from).collect();
    Ok(typical_duration_in_seconds(&durations))
}

async fn upsert_lineage_edges(
    pool: &PgPool,
    project_id: Uuid,
    pipeline_id: Uuid,
    edges: &[(Option<Uuid>, Uuid)],
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let mut by_key: BTreeMap<String, (Option<Uuid>, Uuid)> = BTreeMap::new();
    for &(upstream, downstream) in edges {
        let key = pipeline_edge_key(upstream, downstream, pipeline_id);
        by_key.insert(key, (upstream, downstream));
    }
    if by_key.is_empty() {
        return Ok(());
    }
    let keys: Vec<String> = by_key.keys().cloned().collect();
    let kept: Vec<(Uuid, String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "_id", "edgeKey", "lastSeenAt" FROM "DataAssetLineage"
           WHERE "projectId" = $1 AND "edgeKey" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&keys)
    .fetch_all(pool)
    .await?;
    let kept_by_key: HashMap<String, (Uuid, DateTime<Utc>)> = kept
        .into_iter()
        .map(|(id, key, last_seen_at)| (key, (id, last_seen_at)))
        .collect();

    let mut new_edges: Vec<(String, Option<Uuid>, Uuid)> = Vec::new();
    let mut moved_ids: Vec<Uuid> = Vec::new();
    for (edge_key, (upstream, downstream)) in by_key {
        if let Some(&(id, last_seen_at)) = kept_by_key.get(&edge_key) {
            if at.timestamp_millis() - last_seen_at.timestamp_millis()
                >= PIPELINE_EDGE_SEEN_PRECISION_IN_SECONDS * 1000
            {
                moved_ids.push(id);
            }
        } else {
            new_edges.push((edge_key, upstream, downstream));
        }
    }

    for chunk in new_edges.chunks(LINEAGE_EDGES_PER_INSERT) {
        let batch_result =
            insert_lineage_edge_chunk(pool, project_id, pipeline_id, chunk, at).await;
        if batch_result.is_ok() {
            continue;
        }
        // Another event of the run may have kept one first: insert one at a time so only a race
        // on the unique key is skipped.
        for edge in chunk {
            if let Err(error) = insert_lineage_edge_chunk(
                pool,
                project_id,
                pipeline_id,
                std::slice::from_ref(edge),
                at,
            )
            .await
            {
                tracing::debug!(
                    "Data Observability: lineage edge {} was not created: {error}",
                    edge.0
                );
            }
        }
    }

    if !moved_ids.is_empty() {
        sqlx::query(
            r#"UPDATE "DataAssetLineage"
               SET "lastSeenAt" = $2, "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
        )
        .bind(&moved_ids)
        .bind(at)
        .execute(pool)
        .await?;
    }

    Ok(())
}

async fn insert_lineage_edge_chunk(
    pool: &PgPool,
    project_id: Uuid,
    pipeline_id: Uuid,
    chunk: &[(String, Option<Uuid>, Uuid)],
    at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let ids: Vec<Uuid> = (0..chunk.len()).map(|_| Uuid::new_v4()).collect();
    let edge_keys: Vec<&str> = chunk.iter().map(|(key, ..)| key.as_str()).collect();
    let upstreams: Vec<Option<Uuid>> = chunk.iter().map(|(_, up, _)| *up).collect();
    let downstreams: Vec<Uuid> = chunk.iter().map(|(_, _, down)| *down).collect();
    sqlx::query(
        r#"INSERT INTO "DataAssetLineage"
             ("_id", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
              "dataPipelineId", "source", "edgeKey", "firstSeenAt", "lastSeenAt",
              "version", "createdByActorType")
           SELECT "row"."_id", $1, "row"."upstreamDataAssetId", "row"."downstreamDataAssetId",
                  $2, 'Pipeline', "row"."edgeKey", $3, $3, 1, 'System'
           FROM unnest($4::uuid[], $5::text[], $6::uuid[], $7::uuid[])
             AS "row"("_id", "edgeKey", "upstreamDataAssetId", "downstreamDataAssetId")"#,
    )
    .bind(project_id)
    .bind(pipeline_id)
    .bind(at)
    .bind(&ids)
    .bind(&edge_keys)
    .bind(&upstreams)
    .bind(&downstreams)
    .execute(pool)
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn catalog() -> (UsageCatalog, Uuid, Uuid) {
        let store_id = Uuid::new_v4();
        let orders_id = Uuid::new_v4();
        let customers_id = Uuid::new_v4();
        let cat = UsageCatalog::new(
            vec![UsageStore {
                id: store_id,
                kind: "PostgreSQL".to_string(),
                database_name: Some("shop".to_string()),
                server_address: Some("db".to_string()),
            }],
            vec![
                UsageAsset {
                    id: orders_id,
                    data_store_id: store_id,
                    schema_name: "public".to_string(),
                    name: "orders".to_string(),
                },
                UsageAsset {
                    id: customers_id,
                    data_store_id: store_id,
                    schema_name: "public".to_string(),
                    name: "customers".to_string(),
                },
            ],
        );
        (cat, orders_id, customers_id)
    }

    fn sample_run(now: DateTime<Utc>) -> TraceJobRun {
        TraceJobRun {
            job_namespace: "kubernetes://prod/default".to_string(),
            job_name: "nightly-export".to_string(),
            run_key: "nightly-export-28394110".to_string(),
            started_at: now - Duration::minutes(20),
            ended_at: now - Duration::minutes(10),
            failed_root_count: 0,
            error_message: None,
            trace_id: Some("abc".to_string()),
        }
    }

    fn table_row(operation: &str, collection: &str) -> TraceJobTableRow {
        TraceJobTableRow {
            job_namespace: "kubernetes://prod/default".to_string(),
            job_name: "nightly-export".to_string(),
            run_key: "nightly-export-28394110".to_string(),
            calls: SpanCalls {
                db_system: "postgresql".to_string(),
                db_namespace: "shop".to_string(),
                server_address: "db".to_string(),
                collection: collection.to_string(),
                operation: operation.to_string(),
            },
        }
    }

    #[test]
    fn a_quiet_run_emits_start_and_end_and_an_active_run_emits_only_start() {
        let now = at("2026-11-04T12:00:00Z");
        let (cat, ..) = catalog();

        let quiet = sample_run(now);
        let events = to_trace_job_events(std::slice::from_ref(&quiet), &[], &cat, now);
        assert_eq!(
            events.iter().map(|e| e.event_type).collect::<Vec<_>>(),
            vec!["START", "COMPLETE"]
        );
        assert_eq!(events[1].event_time, quiet.ended_at);
        assert_eq!(events[0].trace_id.as_deref(), Some("abc"));

        let active = TraceJobRun {
            ended_at: now - Duration::seconds(60),
            ..quiet
        };
        let active_events = to_trace_job_events(&[active], &[], &cat, now);
        assert_eq!(
            active_events
                .iter()
                .map(|e| e.event_type)
                .collect::<Vec<_>>(),
            vec!["START"]
        );
    }

    #[test]
    fn a_failed_root_span_fails_the_run_and_keeps_its_reason() {
        let now = at("2026-11-04T12:00:00Z");
        let (cat, ..) = catalog();
        let failed = TraceJobRun {
            failed_root_count: 1,
            error_message: Some("out of memory".to_string()),
            ..sample_run(now)
        };
        let events = to_trace_job_events(&[failed], &[], &cat, now);
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event_type, "FAIL");
        assert_eq!(events[1].error_message.as_deref(), Some("out of memory"));
    }

    #[test]
    fn tables_touched_by_a_run_are_matched_to_watched_tables_only() {
        let now = at("2026-11-04T12:00:00Z");
        let (cat, orders_id, customers_id) = catalog();
        let events = to_trace_job_events(
            &[sample_run(now)],
            &[
                table_row("INSERT", "public.orders"),
                table_row("SELECT", "public.customers"),
                table_row("SELECT", "public.not_watched"),
            ],
            &cat,
            now,
        );
        assert_eq!(events[0].output_data_asset_ids, vec![orders_id]);
        assert_eq!(events[0].input_data_asset_ids, vec![customers_id]);
    }

    #[test]
    fn a_busy_job_keeps_at_most_fifteen_runs_per_window() {
        let now = at("2026-11-04T12:00:00Z");
        let (cat, ..) = catalog();
        let runs: Vec<TraceJobRun> = (0..MAX_RUNS_PER_JOB + 5)
            .map(|index| TraceJobRun {
                run_key: format!("run-{index}"),
                ..sample_run(now)
            })
            .collect();
        let events = to_trace_job_events(&runs, &[], &cat, now);
        let distinct_runs: HashSet<&str> = events.iter().map(|e| e.run_id.as_str()).collect();
        assert_eq!(distinct_runs.len(), MAX_RUNS_PER_JOB);
    }

    #[test]
    fn read_trace_job_run_parses_clickhouse_rows_and_rejects_oversized_or_empty_names() {
        let row = json!({
            "jobNamespace": "function://aws",
            "jobName": "nightly",
            "runKey": "invocation-1",
            "startedAt": "2026-11-04 11:00:00.000000",
            "endedAt": "2026-11-04 11:05:00.000000",
            "failedRootCount": "2",
            "errorMessage": "boom",
            "traceId": "abc",
        });
        assert_eq!(
            read_trace_job_run(&row),
            Some(TraceJobRun {
                job_namespace: "function://aws".to_string(),
                job_name: "nightly".to_string(),
                run_key: "invocation-1".to_string(),
                started_at: at("2026-11-04T11:00:00Z"),
                ended_at: at("2026-11-04T11:05:00Z"),
                failed_root_count: 2,
                error_message: Some("boom".to_string()),
                trace_id: Some("abc".to_string()),
            })
        );
        assert!(read_trace_job_run(&json!({
            "jobName": "",
            "runKey": "a",
            "startedAt": "x",
            "endedAt": "y",
        }))
        .is_none());
        assert!(read_trace_job_run(&json!({
            "jobName": "a",
            "runKey": "r".repeat(101),
            "startedAt": "2026-11-04 11:00:00.000000",
            "endedAt": "2026-11-04 11:05:00.000000",
        }))
        .is_none());
    }

    #[test]
    fn statements_prefilter_job_attributes_and_exclude_http_functions() {
        let project_id = Uuid::new_v4();
        let until = at("2026-11-04T12:00:00Z");
        let since = until - Duration::minutes(30);
        let runs_sql = build_trace_job_runs_statement(project_id, since, until).sql;
        let tables_sql = build_trace_job_tables_statement(project_id, since, until).sql;

        assert!(runs_sql.contains("attributes['faas.trigger'] IN ('timer', 'datasource')"));
        assert!(runs_sql.contains(
            "attributes['resource.k8s.job.name'] != '', attributes['resource.k8s.job.name']"
        ));
        assert!(runs_sql.contains(NAMES_A_JOB));
        assert!(!runs_sql.contains(NAMES_A_DATABASE));

        assert!(tables_sql.contains(NAMES_A_JOB));
        assert!(tables_sql.contains(NAMES_A_DATABASE));
        assert!(tables_sql.contains("dbSystem != ''"));
        assert!(tables_sql.contains("AND kind = "));
    }

    #[test]
    fn schedule_learners_match_nodes_rules() {
        assert_eq!(typical_duration_in_seconds(&[10, 20, 30, 40]), None);
        assert_eq!(typical_duration_in_seconds(&[10, 20, 30, 40, 50]), Some(30));
        assert_eq!(
            typical_duration_in_seconds(&[10, 20, 31, 40, 50, 60]),
            Some(36)
        );

        let base = at("2026-11-04T00:00:00Z");
        // Hourly runs with one 5-hour outage: second-longest gap is 1 hour (3600s).
        let starts = vec![
            base,
            base + Duration::hours(1),
            base + Duration::hours(2),
            base + Duration::hours(7),
            base + Duration::hours(8),
        ];
        assert_eq!(expected_interval_in_seconds(&starts), Some(3600));
        // Fewer than 5 runs -> none.
        assert_eq!(expected_interval_in_seconds(&starts[..4]), None);
        // Simultaneous starts -> none.
        assert_eq!(expected_interval_in_seconds(&[base; 5]), None);
    }

    #[tokio::test]
    async fn upsert_lineage_edges_refreshes_last_seen_and_handles_batch_race(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let store_id = Uuid::new_v4();
        let pipeline_id = Uuid::new_v4();
        let asset_a = Uuid::new_v4();
        let asset_b = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'TraceEdgeTest', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("te-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "provider")
               VALUES ($1, 1, $2, 'db', 'db-1', 'PostgreSQL', 'postgresql')"#,
        )
        .bind(store_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey")
               VALUES ($1, 1, $2, 'ns', 'job', 'ns/job')"#,
        )
        .bind(pipeline_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for (aid, key, name) in [
            (asset_a, "public.src_a", "src_a"),
            (asset_b, "public.dst_b", "dst_b"),
        ] {
            sqlx::query(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "schemaName", "name")
                   VALUES ($1, 1, $2, $3, $4, 'public', $5)"#,
            )
            .bind(aid)
            .bind(project_id)
            .bind(store_id)
            .bind(key)
            .bind(name)
            .execute(&pool)
            .await?;
        }

        let t0 = Utc::now() - Duration::hours(2);
        let t1 = Utc::now();
        // Batch contains one valid edge and one edge with a non-existent downstream FK so the
        // multi-row insert fails and falls back to per-edge inserts.
        let missing_asset = Uuid::new_v4();
        upsert_lineage_edges(
            &pool,
            project_id,
            pipeline_id,
            &[(Some(asset_a), asset_b), (Some(asset_a), missing_asset)],
            t0,
        )
        .await?;

        let kept: Vec<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT "lastSeenAt" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&pool)
        .await?;
        assert_eq!(kept.len(), 1);

        // Subsequent sighting after precision threshold updates `lastSeenAt`.
        upsert_lineage_edges(
            &pool,
            project_id,
            pipeline_id,
            &[(Some(asset_a), asset_b)],
            t1,
        )
        .await?;
        let refreshed: DateTime<Utc> = sqlx::query_scalar(
            r#"SELECT "lastSeenAt" FROM "DataAssetLineage"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert!(
            refreshed > kept[0],
            "expected lastSeenAt refresh: {refreshed} vs {}",
            kept[0]
        );
        Ok(())
    }
}
