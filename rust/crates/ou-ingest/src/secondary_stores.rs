//! Production PostgreSQL and Valkey stores backing `ou-ingest`'s secondary
//! telemetry routes (`secondary.rs`):
//!
//! - [`ValkeyDedupStore`]: atomic `SET NX EX` / `DEL` deduplication in Valkey
//!   for AWS Firehose and GCP Pub/Sub.
//! - [`PgSecondaryFeedStore`]: PostgreSQL persistence for OpenLineage
//!   (`DataPipeline`, `DataPipelineRun`, `DataAssetLineage`), dbt artifacts
//!   (`DataPipeline`, `DataPipelineRun`, `DataAsset.dbtNode`, `DataAssetLineage`,
//!   and each test of a watched table as a `DataCheck` with its results),
//!   Fivetran & Airbyte sync webhooks (`DataPipeline`, `DataPipelineRun`),
//!   OpAMP host collector management (`Host`, `HostCollectorConfig`), and
//!   Android agent log sessions (`Host`, `HostLogSession`).

use crate::dataset_matching::{
    dbt_dataset, read_table_health_target, DatasetCatalog, UsageAsset, UsageStore,
};
use crate::dbt::{
    build_check_metric_row, dbt_invocation_outcome, dbt_node_json, dbt_test_check_fields,
    dbt_test_run_status, dbt_test_value, read_dbt_manifest, read_dbt_run_results, CheckMetricValue,
    DbtManifestRead, DbtNodeOrder, DbtNodeResult, DbtRunResults, DbtTest,
    DBT_TEST_INTERVAL_IN_MINUTES, MAX_DBT_NODES,
};
use crate::host_collector::opamp::{AgentToServer, ServerToAgent};
use crate::host_collector::store::HostCollectorAgentStore;
use crate::wire::sha256_hex;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::prelude::{Client, ClientLike, Expiration, KeysInterface, SetOptions};
use ou_db_pg::data_check_health::{refresh_checks, DataCheckHealth, DBT_TEST_CHECK_TYPE};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// 1. Distributed Deduplication Ledger (Valkey `SET NX EX` + `DEL`)
// ============================================================================

/// Default TTL for AWS Firehose request deduplication (1 hour).
pub const DEFAULT_FIREHOSE_DEDUP_TTL: Duration = Duration::from_secs(3600);
/// Default TTL for GCP Pub/Sub message deduplication (1 hour).
pub const DEFAULT_PUBSUB_DEDUP_TTL: Duration = Duration::from_secs(3600);

/// Key prefix for Firehose deduplication keys in Valkey.
pub const FIREHOSE_DEDUP_KEY_PREFIX: &str = "firehose:dedup:";
/// Key prefix for GCP Pub/Sub deduplication keys in Valkey.
pub const PUBSUB_DEDUP_KEY_PREFIX: &str = "pubsub:dedup:";

/// Deduplication feed namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DedupNamespace {
    /// AWS Firehose `X-Amz-Firehose-Request-Id`.
    Firehose,
    /// GCP Pub/Sub `messageId`.
    PubSub,
}

impl DedupNamespace {
    /// Valkey key prefix for this namespace.
    pub fn key_prefix(self) -> &'static str {
        match self {
            Self::Firehose => FIREHOSE_DEDUP_KEY_PREFIX,
            Self::PubSub => PUBSUB_DEDUP_KEY_PREFIX,
        }
    }

    /// Default deduplication window TTL for this namespace.
    pub fn default_ttl(self) -> Duration {
        match self {
            Self::Firehose => DEFAULT_FIREHOSE_DEDUP_TTL,
            Self::PubSub => DEFAULT_PUBSUB_DEDUP_TTL,
        }
    }
}

/// Outcome of attempting to claim a deduplication key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedupClaimOutcome {
    /// Key was absent and is now claimed for the deduplication window.
    Claimed,
    /// Key was already claimed within the deduplication window.
    Duplicate,
    /// Backing store was unavailable (caller chooses fail-open or 503).
    Unavailable,
}

/// Async distributed deduplication store used by secondary ingest routes.
#[async_trait]
pub trait DedupStore: Send + Sync + fmt::Debug {
    /// Atomically claims `key` within `namespace` for `ttl`.
    async fn claim(&self, namespace: DedupNamespace, key: &str, ttl: Duration)
        -> DedupClaimOutcome;

    /// Releases a previously claimed key (for example, when downstream write fails).
    async fn release(&self, namespace: DedupNamespace, key: &str);
}

/// Valkey-backed [`DedupStore`] using atomic `SET key "1" EX <ttl> NX` and `DEL key`.
#[derive(Clone)]
pub struct ValkeyDedupStore {
    client: Client,
    key_prefix_override: Option<String>,
}

impl fmt::Debug for ValkeyDedupStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValkeyDedupStore")
            .field("connected", &self.client.is_connected())
            .field("key_prefix_override", &self.key_prefix_override)
            .finish()
    }
}

impl ValkeyDedupStore {
    /// Creates a Valkey deduplication store using `client`.
    pub fn new(client: Client) -> Self {
        Self {
            client,
            key_prefix_override: None,
        }
    }

    /// Creates a Valkey deduplication store that prepends `prefix` to every key
    /// (useful for isolating test keys on a shared Valkey DB).
    pub fn with_key_prefix(client: Client, prefix: impl Into<String>) -> Self {
        Self {
            client,
            key_prefix_override: Some(prefix.into()),
        }
    }

    /// Computes the exact Valkey key written for `(namespace, key)`.
    pub fn full_key(&self, namespace: DedupNamespace, key: &str) -> String {
        match &self.key_prefix_override {
            Some(prefix) => format!("{prefix}{}{key}", namespace.key_prefix()),
            None => format!("{}{key}", namespace.key_prefix()),
        }
    }
}

#[async_trait]
impl DedupStore for ValkeyDedupStore {
    async fn claim(
        &self,
        namespace: DedupNamespace,
        key: &str,
        ttl: Duration,
    ) -> DedupClaimOutcome {
        if !self.client.is_connected() {
            return DedupClaimOutcome::Unavailable;
        }
        let full_key = self.full_key(namespace, key);
        let ttl_secs = i64::try_from(ttl.as_secs().max(1)).unwrap_or(i64::MAX);
        match self
            .client
            .set::<Option<String>, _, _>(
                &full_key,
                "1",
                Some(Expiration::EX(ttl_secs)),
                Some(SetOptions::NX),
                false,
            )
            .await
        {
            Ok(Some(_)) => DedupClaimOutcome::Claimed,
            Ok(None) => DedupClaimOutcome::Duplicate,
            Err(err) => {
                tracing::warn!(
                    key = %full_key,
                    error = %err,
                    "ValkeyDedupStore claim failed"
                );
                DedupClaimOutcome::Unavailable
            }
        }
    }

    async fn release(&self, namespace: DedupNamespace, key: &str) {
        if !self.client.is_connected() {
            return;
        }
        let full_key = self.full_key(namespace, key);
        if let Err(err) = self.client.del::<i64, _>(&full_key).await {
            tracing::warn!(
                key = %full_key,
                error = %err,
                "ValkeyDedupStore release failed"
            );
        }
    }
}

// ============================================================================
// 2. Secondary Specialized Feeds Store (PG Persistence for All 6 Feeds)
// ============================================================================

/// Error returned by [`SecondaryFeedStore`] operations.
#[derive(Debug, Error)]
pub enum FeedStoreError {
    /// Underlying PostgreSQL failure.
    #[error("secondary feed database error: {0}")]
    Database(String),
    /// Invalid request data.
    #[error("invalid feed payload: {0}")]
    BadData(String),
}

impl From<sqlx::Error> for FeedStoreError {
    fn from(err: sqlx::Error) -> Self {
        Self::Database(err.to_string())
    }
}

/// What a dbt upload kept (`DbtIngest.ingest`): Node's answer, the values
/// its tests found as `oneuptime.data.check.value` rows, and the invocation's
/// `oneuptime.data.pipeline.*` metric rows for the `Metric` table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DbtIngestOutcome {
    /// `DbtIngestSummary`, as Node answers it.
    pub summary: Value,
    /// The metric rows of the test results that read a value.
    pub metric_rows: Vec<Value>,
    /// The `oneuptime.data.pipeline.*` rows written when the invocation run ends.
    pub pipeline_metric_rows: Vec<Value>,
}

/// What a pipeline ingest (`OpenLineage`, Fivetran, or Airbyte) kept: how many
/// events were accepted and the `oneuptime.data.pipeline.*` rows emitted for
/// runs that ended in this batch.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PipelineIngestOutcome {
    /// Number of pipeline events recorded.
    pub accepted: usize,
    /// `oneuptime.data.pipeline.*` metric rows to write to `MetricItemV3`.
    pub metric_rows: Vec<Value>,
}

/// Metric catalog definition for `oneuptime.data.pipeline.*` series (`DATA_PIPELINE_METRICS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataPipelineMetricDef {
    /// Metric name.
    pub name: &'static str,
    /// Metric description.
    pub description: &'static str,
    /// Metric unit.
    pub unit: &'static str,
}

/// 1 for a run that failed or was aborted (`DataPipelineMetricName.RunFailed`).
pub const PIPELINE_RUN_FAILED_METRIC: &str = "oneuptime.data.pipeline.run_failed";
/// How long a run took (`DataPipelineMetricName.RunDuration`).
pub const PIPELINE_RUN_DURATION_METRIC: &str = "oneuptime.data.pipeline.run_duration";
/// A run's duration over the typical one (`DataPipelineMetricName.RunDurationRatio`).
pub const PIPELINE_RUN_DURATION_RATIO_METRIC: &str = "oneuptime.data.pipeline.run_duration_ratio";
/// How long past its schedule the next run is (`DataPipelineMetricName.OverdueSeconds`).
pub const PIPELINE_OVERDUE_SECONDS_METRIC: &str = "oneuptime.data.pipeline.overdue_seconds";
/// 1 while the circuit breaker stopped the pipeline
/// (`DataPipelineMetricName.CircuitBreakerStopped`).
pub const PIPELINE_CIRCUIT_BREAKER_STOPPED_METRIC: &str =
    "oneuptime.data.pipeline.circuit_breaker_stopped";

/// The 5 metrics a data pipeline registers in the project's metric catalog
/// (`DATA_PIPELINE_METRICS` in `Types/DataObservability/DataPipelineMetric.ts`).
pub const DATA_PIPELINE_METRICS: [DataPipelineMetricDef; 5] = [
    DataPipelineMetricDef {
        name: PIPELINE_RUN_FAILED_METRIC,
        description: "1 for a pipeline run that failed or was aborted, 0 for one that completed.",
        unit: "",
    },
    DataPipelineMetricDef {
        name: PIPELINE_RUN_DURATION_METRIC,
        description: "How long a pipeline run took, in seconds.",
        unit: "s",
    },
    DataPipelineMetricDef {
        name: PIPELINE_RUN_DURATION_RATIO_METRIC,
        description: "How long a pipeline run took, or has taken so far, over its typical run: the median of its last 20 completed runs, counted as at least a minute.",
        unit: "",
    },
    DataPipelineMetricDef {
        name: PIPELINE_OVERDUE_SECONDS_METRIC,
        description: "How long past its schedule a pipeline's next run is, in seconds: 0 while it is on time.",
        unit: "s",
    },
    DataPipelineMetricDef {
        name: PIPELINE_CIRCUIT_BREAKER_STOPPED_METRIC,
        description: "1 while the pipeline's circuit breaker has stopped it, 0 once it says go or a run starts: written as the circuit breaker answers, and every five minutes while its answer is kept.",
        unit: "",
    },
];

/// Async persistence backend for specialized telemetry feeds in `secondary.rs`.
#[async_trait]
pub trait SecondaryFeedStore: Send + Sync + fmt::Debug {
    /// Persists validated OpenLineage run events (`DataPipeline`, `DataPipelineRun`, `DataAssetLineage`).
    async fn record_openlineage(
        &self,
        project_id: &str,
        events: &[Value],
    ) -> Result<PipelineIngestOutcome, FeedStoreError>;

    /// Persists dbt `manifest.json` and/or `run_results.json` artifacts: the project's
    /// pipeline and run, its watched tables, and its tests as checks with their results.
    /// `node_order` is the order dbt wrote the manifest's nodes in. Returns the response
    /// summary and the metric rows of the tests' values and invocation run.
    async fn record_dbt_artifacts(
        &self,
        project_id: &str,
        project_name: Option<&str>,
        manifest: Option<&Map<String, Value>>,
        node_order: &DbtNodeOrder,
        run_results: Option<&Map<String, Value>>,
    ) -> Result<DbtIngestOutcome, FeedStoreError>;

    /// Persists a Fivetran sync webhook delivery (`DataPipeline` + `DataPipelineRun`).
    async fn record_fivetran_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError>;

    /// Persists an Airbyte sync webhook delivery (`DataPipeline` + `DataPipelineRun`).
    async fn record_airbyte_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError>;

    /// Answers one OpAMP `AgentToServer` of a host's supervisor: files the host, takes in what
    /// it reports, and answers with the config it should run when it needs it
    /// (`HostCollectorAgent.respondToMessage`).
    async fn exchange_opamp(
        &self,
        project_id: &str,
        message: &AgentToServer,
    ) -> Result<ServerToAgent, FeedStoreError>;

    /// Exchanges Android agent log session status reports and returns open / recently-cancelled
    /// sessions for `host_name` from `"Host"` and `"HostLogSession"`.
    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        host_name: &str,
        body: &Value,
    ) -> Result<Value, FeedStoreError>;
}

/// Maximum dataset labels retained on a `DataPipeline` or `DataPipelineRun` (`MAX_DATASETS_KEPT`).
const MAX_DATASETS_KEPT: usize = 50;
/// Maximum error message length stored on pipeline runs (`MAX_ERROR_LENGTH`).
const MAX_ERROR_LENGTH: usize = 2000;
/// Maximum sessions returned to an Android device in one exchange (`MAX_SESSIONS_FOR_DEVICE`).
const MAX_SESSIONS_FOR_DEVICE: i64 = 10;
/// Minutes a cancelled session is still announced to the Android device (`HOST_LOG_SESSION_CANCEL_NOTICE_MINUTES`).
const CANCEL_NOTICE_MINUTES: i64 = 60;
/// Default log session duration in minutes.
const DEFAULT_LOG_SESSION_DURATION_MINUTES: i32 = 30;
/// Stale grace window after a requested session expires or an active session ends (15 minutes).
const STALE_SESSION_GRACE_MINUTES: i64 = 15;

/// Minimum runs before expected interval or typical duration is learned (`MIN_RUNS_TO_LEARN`).
const MIN_RUNS_TO_LEARN: usize = 5;
/// Completed runs used to compute median typical duration (`RUNS_FOR_TYPICAL_DURATION`).
const RUNS_FOR_TYPICAL_DURATION: usize = 20;
/// Recent runs used to compute expected start interval (`RUNS_FOR_EXPECTED_INTERVAL`).
const RUNS_FOR_EXPECTED_INTERVAL: usize = 50;
/// Floor on typical duration used in `run_duration_ratio` (`MIN_TYPICAL_DURATION_IN_SECONDS`).
const MIN_TYPICAL_DURATION_IN_SECONDS: i64 = 60;
/// Minimum lateness slack past expected interval (`MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS`).
const MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS: i64 = 15 * 60;
/// Maximum allowed clock skew in the future for producer event timestamps (5 minutes).
const MAX_FUTURE_EVENT_SKEW_MS: i64 = 5 * 60 * 1000;
/// Maximum allowed age in the past for producer event timestamps (30 days).
const MAX_PAST_EVENT_AGE_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// Snapshot of a `DataPipeline` row needed while recording runs, learning its
/// schedule, clearing circuit-breaker stops, and emitting pipeline metrics.
#[derive(Debug, Clone)]
struct KeptPipeline {
    id: Uuid,
    job_namespace: String,
    job_name: String,
    run_count: i32,
    last_run_id: Option<String>,
    last_run_started_at: Option<DateTime<Utc>>,
    typical_run_duration_in_seconds: Option<i64>,
    expected_run_interval_in_seconds: Option<i64>,
    circuit_breaker_stopped_at: Option<DateTime<Utc>>,
}

/// Optional run metadata extracted from producer facets/payloads.
#[derive(Debug, Default)]
struct PipelineRunMeta<'a> {
    error_message: Option<&'a str>,
    scheduled_at: Option<DateTime<Utc>>,
    attempt_number: Option<i32>,
    trace_id: Option<&'a str>,
}

/// Computes `expectedRunIntervalInSeconds` (`DataPipelineSchedule.getExpectedIntervalInSeconds`).
fn expected_interval_in_seconds(start_times: &[DateTime<Utc>]) -> Option<i64> {
    let mut starts: Vec<i64> = start_times.iter().map(DateTime::timestamp_millis).collect();
    starts.sort_unstable_by(|a, b| b.cmp(a));
    starts.truncate(RUNS_FOR_EXPECTED_INTERVAL);
    if starts.len() < MIN_RUNS_TO_LEARN {
        return None;
    }
    let mut gaps: Vec<i64> = starts.windows(2).map(|pair| pair[0] - pair[1]).collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let interval_ms = gaps.get(1).copied().unwrap_or(0);
    if interval_ms > 0 {
        Some((interval_ms + 500) / 1000)
    } else {
        None
    }
}

/// Computes `typicalRunDurationInSeconds` (`DataPipelineSchedule.getTypicalDurationInSeconds`).
fn typical_duration_in_seconds(durations_in_seconds: &[i64]) -> Option<i64> {
    let mut durations: Vec<i64> = durations_in_seconds
        .iter()
        .copied()
        .filter(|duration| *duration >= 0)
        .take(RUNS_FOR_TYPICAL_DURATION)
        .collect();
    if durations.len() < MIN_RUNS_TO_LEARN {
        return None;
    }
    durations.sort_unstable();
    let mid = durations.len() / 2;
    Some(if durations.len() % 2 == 1 {
        durations[mid]
    } else {
        (durations[mid - 1] + durations[mid] + 1) / 2
    })
}

/// Computes `lateAt` (`DataPipelineSchedule.getDataPipelineLateAt`).
fn data_pipeline_late_at(
    last_run_started_at: Option<DateTime<Utc>>,
    expected_run_interval_in_seconds: Option<i64>,
) -> Option<DateTime<Utc>> {
    let last_start = last_run_started_at?;
    let interval = expected_run_interval_in_seconds.filter(|interval| *interval > 0)?;
    let slack_ms = (interval * 250).max(MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS * 1000);
    Some(last_start + ChronoDuration::milliseconds(interval * 1000 + slack_ms))
}

/// Computes `run_duration_ratio` (`DataPipelineSchedule.getDurationRatio`).
fn duration_ratio(
    duration_in_seconds: i64,
    typical_duration_in_seconds: Option<i64>,
) -> Option<f64> {
    let typical = typical_duration_in_seconds?;
    if duration_in_seconds < 0 {
        return None;
    }
    let typical = typical.max(MIN_TYPICAL_DURATION_IN_SECONDS) as f64;
    Some((duration_in_seconds as f64 / typical * 100.0).round() / 100.0)
}

/// Whether a run starting at `run_started_at` clears an existing circuit-breaker stop
/// (`OpenLineageIngest.isCircuitBreakerStopEndedBy`).
fn is_circuit_breaker_stop_ended_by(
    stopped_at: Option<DateTime<Utc>>,
    run_started_at: DateTime<Utc>,
) -> bool {
    stopped_at.is_some_and(|stopped| run_started_at.timestamp_millis() > stopped.timestamp_millis())
}

/// Clamps an external producer timestamp to `[now - 30d, now + 5m]`, falling back to `now`
/// when absent, unparseable, or far off (`OpenLineageEvent.ts` & `SyncWebhooks.ts`).
fn clamp_event_time(raw: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    let parsed = raw
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.with_timezone(&Utc));
    let now_ms = now.timestamp_millis();
    parsed
        .filter(|dt| {
            let ms = dt.timestamp_millis();
            ms <= now_ms + MAX_FUTURE_EVENT_SKEW_MS && ms >= now_ms - MAX_PAST_EVENT_AGE_MS
        })
        .unwrap_or(now)
}

/// Reads Airflow's `run.facets.airflow.taskInstance.try_number` (`readAttemptNumber`).
fn read_openlineage_attempt_number(facets: Option<&Map<String, Value>>) -> Option<i32> {
    let raw = facets?
        .get("airflow")
        .and_then(Value::as_object)?
        .get("taskInstance")
        .and_then(Value::as_object)?
        .get("try_number")?;
    let parsed: i64 = if let Some(v) = raw.as_i64() {
        v
    } else if let Some(v) = raw.as_u64() {
        i64::try_from(v).ok()?
    } else if let Some(v) = raw.as_f64() {
        if v.is_finite() && v.fract() == 0.0 {
            v as i64
        } else {
            return None;
        }
    } else {
        raw.as_str()?.trim().parse::<i64>().ok()?
    };
    (parsed > 0 && parsed < 1000)
        .then(|| i32::try_from(parsed).ok())
        .flatten()
}

/// Reads `run.facets.nominalTime.nominalStartTime`, accepting backfills in the past
/// and up to 5 minutes past `event_time` (`readOpenLineageEvent`).
fn read_openlineage_scheduled_at(
    facets: Option<&Map<String, Value>>,
    event_time: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let raw = facets?
        .get("nominalTime")
        .and_then(Value::as_object)?
        .get("nominalStartTime")
        .and_then(Value::as_str)?;
    let dt = DateTime::parse_from_rfc3339(raw.trim())
        .ok()?
        .with_timezone(&Utc);
    (dt.timestamp_millis() <= event_time.timestamp_millis() + MAX_FUTURE_EVENT_SKEW_MS)
        .then_some(dt)
}

/// Reads an optional `traceId` carried on an OpenLineage event (`run.facets.trace.traceId`
/// or top-level `traceId`).
fn read_openlineage_trace_id(ev: &Value, facets: Option<&Map<String, Value>>) -> Option<String> {
    facets
        .and_then(|f| f.get("trace"))
        .and_then(Value::as_object)
        .and_then(|t| t.get("traceId"))
        .or_else(|| ev.get("traceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| truncate_chars(s, 100))
}

/// Builds a `MetricItemV3` JSON row for a data pipeline metric (`OpenLineageIngest.buildPipelineMetricRow`).
fn build_pipeline_metric_row(
    project_id: &str,
    pipeline: &KeptPipeline,
    metric_name: &str,
    value: f64,
    at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let retention_date = (at + ChronoDuration::days(retention_days))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let time_unix_nano = (i128::from(at.timestamp_millis()) * 1_000_000).to_string();
    let mut attributes = Map::new();
    attributes.insert(
        "oneuptime.data.pipeline.id".to_string(),
        Value::String(pipeline.id.to_string()),
    );
    attributes.insert(
        "oneuptime.data.pipeline.name".to_string(),
        Value::String(pipeline.job_name.clone()),
    );
    attributes.insert(
        "oneuptime.data.pipeline.namespace".to_string(),
        Value::String(pipeline.job_namespace.clone()),
    );
    let attribute_keys: Vec<Value> = attributes.keys().cloned().map(Value::String).collect();
    let json_val = if !value.is_finite() {
        Value::Null
    } else if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    };
    json!({
        "_id": Uuid::now_v7().to_string(),
        "createdAt": time,
        "projectId": project_id,
        "primaryEntityId": pipeline.id.to_string(),
        "primaryEntityType": "DataPipeline",
        "name": metric_name,
        "aggregationTemporality": null,
        "metricPointType": "Gauge",
        "time": time,
        "startTime": null,
        "timeUnixNano": time_unix_nano,
        "startTimeUnixNano": null,
        "attributes": attributes,
        "attributeKeys": attribute_keys,
        "isMonotonic": null,
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": json_val,
        "retentionDate": retention_date,
    })
}

/// Watched tables belonging to `schema_name` (case-insensitive) when exactly one
/// watched store has a schema of that name (`SyncWebhooks.findSchemaTables`).
fn find_schema_tables(catalog: &ProjectCatalog, schema_name: &str) -> Vec<Uuid> {
    let mut by_store: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (&asset_id, table) in &catalog.tables {
        if table.schema_name.eq_ignore_ascii_case(schema_name) {
            by_store
                .entry(table.data_store_id)
                .or_default()
                .push(asset_id);
        }
    }
    if by_store.len() != 1 {
        return Vec::new();
    }
    let mut ids = by_store.into_values().next().unwrap_or_default();
    ids.sort();
    ids.truncate(MAX_DATASETS_KEPT);
    ids
}

/// What a data pipeline OneUptime records for the first time is handed to: the app hands the
/// store one that applies the project's data pipeline owner rules to it, as Node's
/// `DataPipelineService.onCreateSuccess` did (#9527, #14522).
#[async_trait]
pub trait DataPipelineFirstSeen: Send + Sync + std::fmt::Debug {
    /// The pipeline `pipeline_id` of `project_id` was recorded just now.
    async fn first_seen(&self, project_id: &str, pipeline_id: &str);
}

/// Production PostgreSQL implementation of [`SecondaryFeedStore`].
#[derive(Debug, Clone)]
pub struct PgSecondaryFeedStore {
    pool: PgPool,
    /// What a pipeline recorded for the first time is handed to: its project's owner rules.
    first_seen: Option<Arc<dyn DataPipelineFirstSeen>>,
}

impl PgSecondaryFeedStore {
    /// Creates a new PostgreSQL secondary feed store.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            first_seen: None,
        }
    }

    /// The same, handing each pipeline it records for the first time to `first_seen`.
    pub fn with_data_pipeline_first_seen(
        mut self,
        first_seen: Arc<dyn DataPipelineFirstSeen>,
    ) -> Self {
        self.first_seen = Some(first_seen);
        self
    }

    /// Hands the pipeline `pipeline_id`, recorded just now, to [`DataPipelineFirstSeen`]: in
    /// the background, so its owner rules never hold up, or fail, the event that named it, as
    /// in Node.
    async fn pipeline_first_seen(&self, project_id: &str, pipeline_id: Uuid) {
        let Some(first_seen) = self.first_seen.clone() else {
            return;
        };
        let project_id = project_id.to_string();
        let pipeline_id = pipeline_id.to_string();
        let first_seen = async move { first_seen.first_seen(&project_id, &pipeline_id).await };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(first_seen);
            }
            Err(_) => first_seen.await,
        }
    }

    /// Returns a reference to the PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn upsert_pipeline(
        &self,
        project_id: &str,
        job_namespace: &str,
        job_name: &str,
        inputs: &[String],
        outputs: &[String],
        at: DateTime<Utc>,
    ) -> Result<KeptPipeline, sqlx::Error> {
        let pipeline_key = truncate_chars(&format!("{job_namespace}/{job_name}"), 500);
        let ns_trimmed = truncate_chars(job_namespace, 500);
        let name_trimmed = truncate_chars(job_name, 500);

        let existing = sqlx::query(
            r#"SELECT "_id" AS id,
                      "jobNamespace" AS job_namespace,
                      "jobName" AS job_name,
                      "inputs" AS inputs,
                      "outputs" AS outputs,
                      "runCount" AS run_count,
                      "lastRunId" AS last_run_id,
                      "lastRunStartedAt" AS last_run_started_at,
                      "typicalRunDurationInSeconds" AS typical_run_duration_in_seconds,
                      "expectedRunIntervalInSeconds" AS expected_run_interval_in_seconds,
                      "circuitBreakerStoppedAt" AS circuit_breaker_stopped_at
               FROM "DataPipeline"
               WHERE "projectId" = $1::uuid
                 AND "pipelineKey" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&pipeline_key)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = existing {
            let id: Uuid = row.try_get("id")?;
            let existing_inputs: Option<Value> = row.try_get("inputs")?;
            let existing_outputs: Option<Value> = row.try_get("outputs")?;
            let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
            let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
            sqlx::query(
                r#"UPDATE "DataPipeline"
                   SET "inputs" = $2,
                       "outputs" = $3,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
            return Ok(KeptPipeline {
                id,
                job_namespace: row.try_get("job_namespace")?,
                job_name: row.try_get("job_name")?,
                run_count: row.try_get::<Option<i32>, _>("run_count")?.unwrap_or(0),
                last_run_id: row.try_get("last_run_id")?,
                last_run_started_at: row.try_get("last_run_started_at")?,
                typical_run_duration_in_seconds: row
                    .try_get::<Option<i32>, _>("typical_run_duration_in_seconds")?
                    .map(i64::from),
                expected_run_interval_in_seconds: row
                    .try_get::<Option<i32>, _>("expected_run_interval_in_seconds")?
                    .map(i64::from),
                circuit_breaker_stopped_at: row.try_get("circuit_breaker_stopped_at")?,
            });
        }

        let new_id = Uuid::new_v4();
        let merged_inputs = merge_dataset_labels(None, inputs);
        let merged_outputs = merge_dataset_labels(None, outputs);
        sqlx::query(
            r#"INSERT INTO "DataPipeline"
                 ("_id", "projectId", "jobNamespace", "jobName", "pipelineKey", "inputs", "outputs", "runCount", "firstSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, 0, $8, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(&ns_trimmed)
        .bind(&name_trimmed)
        .bind(&pipeline_key)
        .bind(Value::Array(
            merged_inputs.into_iter().map(Value::String).collect(),
        ))
        .bind(Value::Array(
            merged_outputs.into_iter().map(Value::String).collect(),
        ))
        .bind(at)
        .execute(&self.pool)
        .await?;
        self.pipeline_first_seen(project_id, new_id).await;
        Ok(KeptPipeline {
            id: new_id,
            job_namespace: ns_trimmed,
            job_name: name_trimmed,
            run_count: 0,
            last_run_id: None,
            last_run_started_at: None,
            typical_run_duration_in_seconds: None,
            expected_run_interval_in_seconds: None,
            circuit_breaker_stopped_at: None,
        })
    }

    async fn learn_expected_interval(
        &self,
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
        .fetch_all(&self.pool)
        .await?;
        let starts: Vec<DateTime<Utc>> = rows
            .into_iter()
            .filter_map(|(started_at, scheduled_at)| scheduled_at.or(started_at))
            .collect();
        Ok(expected_interval_in_seconds(&starts))
    }

    async fn learn_typical_duration(
        &self,
        data_pipeline_id: Uuid,
    ) -> Result<Option<i64>, sqlx::Error> {
        let rows: Vec<Option<i32>> = sqlx::query_scalar(
            r#"SELECT "durationInSeconds" FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1 AND "state" = 'COMPLETE' AND "deletedAt" IS NULL
               ORDER BY "startedAt" DESC LIMIT $2"#,
        )
        .bind(data_pipeline_id)
        .bind(i64::try_from(RUNS_FOR_TYPICAL_DURATION).unwrap_or(20))
        .fetch_all(&self.pool)
        .await?;
        let durations: Vec<i64> = rows.into_iter().flatten().map(i64::from).collect();
        Ok(typical_duration_in_seconds(&durations))
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_pipeline_run(
        &self,
        project_id: &str,
        pipeline: &mut KeptPipeline,
        run_id: &str,
        event_state: &str,
        event_time: DateTime<Utc>,
        meta: PipelineRunMeta<'_>,
        inputs: &[String],
        outputs: &[String],
        output_asset_ids: &[Uuid],
        metric_rows: &mut Vec<Value>,
        retention_days: i64,
    ) -> Result<(), sqlx::Error> {
        let run_id_trimmed = truncate_chars(run_id, 100);
        let state_upper = truncate_chars(&event_state.trim().to_ascii_uppercase(), 100);
        let is_final = is_final_run_state(&state_upper);
        let is_failed = is_failed_run_state(&state_upper);

        let existing = sqlx::query(
            r#"SELECT "_id" AS id,
                      "state" AS state,
                      "startedAt" AS started_at,
                      "scheduledAt" AS scheduled_at,
                      "endedAt" AS ended_at,
                      "inputs" AS inputs,
                      "outputs" AS outputs,
                      "outputDataAssetIds" AS output_asset_ids
               FROM "DataPipelineRun"
               WHERE "dataPipelineId" = $1
                 AND "runId" = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(pipeline.id)
        .bind(&run_id_trimmed)
        .fetch_optional(&self.pool)
        .await?;

        let prev_state = existing
            .as_ref()
            .and_then(|r| r.try_get::<String, _>("state").ok());
        let was_final = prev_state.as_deref().is_some_and(is_final_run_state);
        // A late RUNNING/START event never reopens a run that already ended.
        let final_state = if was_final && !is_final {
            prev_state.unwrap_or_else(|| state_upper.clone())
        } else {
            state_upper.clone()
        };

        let existing_started: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("started_at").ok().flatten());
        let started_at = match existing_started {
            Some(prev) if prev < event_time => prev,
            _ => event_time,
        };
        let existing_ended: Option<DateTime<Utc>> = existing
            .as_ref()
            .and_then(|r| r.try_get("ended_at").ok().flatten());
        let ended_at = if is_final {
            Some(event_time)
        } else {
            existing_ended
        };
        let duration_in_seconds: Option<i64> = ended_at.map(|end| {
            let diff_ms = (end.timestamp_millis() - started_at.timestamp_millis()).max(0);
            (diff_ms + 500) / 1000
        });
        let duration_secs: Option<i32> =
            duration_in_seconds.map(|d| i32::try_from(d).unwrap_or(i32::MAX));
        let stored_error: Option<String> = if is_failed || state_upper == "RESCHEDULED" {
            meta.error_message
                .map(|e| truncate_chars(e.trim(), MAX_ERROR_LENGTH))
                .filter(|e| !e.is_empty())
        } else {
            None
        };
        let stored_trace_id: Option<String> = meta
            .trace_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 100));

        let existing_inputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("inputs").ok().flatten());
        let existing_outputs: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("outputs").ok().flatten());
        let existing_output_ids: Option<Value> = existing
            .as_ref()
            .and_then(|r| r.try_get("output_asset_ids").ok().flatten());

        let merged_inputs = merge_dataset_labels(existing_inputs.as_ref(), inputs);
        let merged_outputs = merge_dataset_labels(existing_outputs.as_ref(), outputs);
        let output_id_strings: Vec<String> = output_asset_ids.iter().map(Uuid::to_string).collect();
        let merged_output_ids =
            merge_dataset_labels(existing_output_ids.as_ref(), &output_id_strings);

        let is_new_run = existing.is_none();

        if let Some(row) = existing {
            let existing_id: Uuid = row.try_get("id")?;
            sqlx::query(
                r#"UPDATE "DataPipelineRun"
                   SET "state" = $2,
                       "startedAt" = $3,
                       "endedAt" = $4,
                       "durationInSeconds" = $5,
                       "errorMessage" = COALESCE($6, "errorMessage"),
                       "scheduledAt" = COALESCE("scheduledAt", $7),
                       "attemptNumber" = COALESCE($8, "attemptNumber"),
                       "traceId" = COALESCE($9, "traceId"),
                       "inputs" = $10,
                       "outputs" = $11,
                       "outputDataAssetIds" = $12,
                       "updatedAt" = now(),
                       "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(existing_id)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(meta.scheduled_at)
            .bind(meta.attempt_number)
            .bind(&stored_trace_id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        } else {
            let new_run_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "DataPipelineRun"
                     ("_id", "projectId", "dataPipelineId", "runId", "state", "startedAt", "endedAt",
                      "durationInSeconds", "errorMessage", "scheduledAt", "attemptNumber", "traceId",
                      "inputs", "outputs", "outputDataAssetIds", "version", "createdByActorType")
                   VALUES ($1, $2::uuid, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, 1, 'System')"#,
            )
            .bind(new_run_id)
            .bind(project_id)
            .bind(pipeline.id)
            .bind(&run_id_trimmed)
            .bind(&final_state)
            .bind(started_at)
            .bind(ended_at)
            .bind(duration_secs)
            .bind(&stored_error)
            .bind(meta.scheduled_at)
            .bind(meta.attempt_number)
            .bind(&stored_trace_id)
            .bind(Value::Array(
                merged_inputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_outputs.into_iter().map(Value::String).collect(),
            ))
            .bind(Value::Array(
                merged_output_ids.into_iter().map(Value::String).collect(),
            ))
            .execute(&self.pool)
            .await?;
        }

        // Update pipeline's latest run summary, schedule learning, and circuit-breaker state.
        let is_latest = pipeline.last_run_started_at.is_none()
            || pipeline.last_run_id.as_deref() == Some(run_id_trimmed.as_str())
            || pipeline
                .last_run_started_at
                .is_some_and(|prev| started_at >= prev);
        let ends_now = is_final && !was_final;
        let expected_interval = if is_new_run {
            self.learn_expected_interval(pipeline.id).await?
        } else {
            None
        };
        let typical_duration = if ends_now && state_upper == "COMPLETE" {
            self.learn_typical_duration(pipeline.id).await?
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

        let run_count_delta: i32 = if is_new_run { 1 } else { 0 };
        let expected_interval_i32 = expected_interval.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        let typical_duration_i32 = typical_duration.map(|v| i32::try_from(v).unwrap_or(i32::MAX));
        let record_success = ends_now && state_upper == "COMPLETE";
        let record_failure = ends_now && is_failed;

        sqlx::query(
            r#"UPDATE "DataPipeline"
               SET "runCount" = COALESCE("runCount", 0) + $2,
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
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1"#,
        )
        .bind(pipeline.id)
        .bind(run_count_delta)
        .bind(expected_interval_i32)
        .bind(is_late_at_moved)
        .bind(late_at)
        .bind(typical_duration_i32)
        .bind(is_latest)
        .bind(&run_id_trimmed)
        .bind(&final_state)
        .bind(started_at)
        .bind(ended_at)
        .bind(duration_secs)
        .bind(record_success)
        .bind(event_time)
        .bind(record_failure)
        .bind(&stored_error)
        .bind(ends_circuit_breaker_stop)
        .execute(&self.pool)
        .await?;

        // Emit pipeline run metrics once, as the run ends (against typical duration BEFORE this run).
        if ends_now {
            metric_rows.push(build_pipeline_metric_row(
                project_id,
                pipeline,
                PIPELINE_RUN_FAILED_METRIC,
                if is_failed { 1.0 } else { 0.0 },
                event_time,
                retention_days,
            ));
            if let Some(duration) = duration_in_seconds.filter(|_| state_upper != "RESCHEDULED") {
                metric_rows.push(build_pipeline_metric_row(
                    project_id,
                    pipeline,
                    PIPELINE_RUN_DURATION_METRIC,
                    duration as f64,
                    event_time,
                    retention_days,
                ));
                if let Some(ratio) =
                    duration_ratio(duration, pipeline.typical_run_duration_in_seconds)
                {
                    metric_rows.push(build_pipeline_metric_row(
                        project_id,
                        pipeline,
                        PIPELINE_RUN_DURATION_RATIO_METRIC,
                        ratio,
                        event_time,
                        retention_days,
                    ));
                }
            }
        }

        // Keep in-memory snapshot in sync for multi-event calls (e.g. START then COMPLETE).
        if is_new_run {
            pipeline.run_count = pipeline.run_count.saturating_add(1);
        }
        if let Some(interval) = expected_interval {
            pipeline.expected_run_interval_in_seconds = Some(interval);
        }
        if let Some(typical) = typical_duration {
            pipeline.typical_run_duration_in_seconds = Some(typical);
        }
        if is_latest {
            pipeline.last_run_id = Some(run_id_trimmed);
            pipeline.last_run_started_at = Some(started_at);
        }
        if ends_circuit_breaker_stop {
            pipeline.circuit_breaker_stopped_at = None;
        }

        Ok(())
    }

    /// The project's catalog as it is now (`OpenLineageIngest.readCatalog`), read once for an
    /// upload: its Data Observability stores that are not archived and whose collection found
    /// their database or host (`tableHealthTarget`), and the tables of the project that are not
    /// dropped - what an OpenLineage dataset or a dbt table is matched against - with each
    /// table's store, by its id.
    async fn load_project_catalog(&self, project_id: &str) -> Result<ProjectCatalog, sqlx::Error> {
        let store_rows = sqlx::query(
            r#"SELECT "_id" AS id, "name" AS name, "kind" AS kind,
                      "tableHealthTarget" AS target
               FROM "DataStore"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isArchived" IS NULL OR "isArchived" = FALSE)
                 AND "kind" = ANY($2)
               ORDER BY "createdAt" DESC
               LIMIT 1000"#,
        )
        .bind(project_id)
        .bind(&DATA_OBSERVABILITY_KINDS[..])
        .fetch_all(&self.pool)
        .await?;

        let mut stores: Vec<UsageStore> = Vec::new();
        // Each store's name and kind, for its tables' check metric rows.
        let mut store_names: HashMap<Uuid, (String, String)> = HashMap::new();
        for row in store_rows {
            let target: Option<Value> = row.try_get("target")?;
            let Some((database_name, host)) = read_table_health_target(target.as_ref()) else {
                continue;
            };
            let id: Uuid = row.try_get("id")?;
            let Some(kind) = row
                .try_get::<Option<String>, _>("kind")?
                .filter(|kind| !kind.is_empty())
            else {
                continue;
            };
            let name: Option<String> = row.try_get("name")?;
            store_names.insert(id, (name.unwrap_or_default(), kind.clone()));
            stores.push(UsageStore {
                id,
                kind,
                database_name,
                server_address: host,
            });
        }
        if stores.is_empty() {
            return Ok(ProjectCatalog::default());
        }

        let asset_rows = sqlx::query(
            r#"SELECT "_id" AS id, "dataStoreId" AS data_store_id, "schemaName" AS schema_name,
                      "name" AS name
               FROM "DataAsset"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND ("isDropped" IS NULL OR "isDropped" = FALSE)
               ORDER BY "createdAt" DESC
               LIMIT 50000"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;

        let mut assets: Vec<UsageAsset> = Vec::new();
        let mut tables: HashMap<Uuid, CatalogTable> = HashMap::new();
        for row in asset_rows {
            let id: Uuid = row.try_get("id")?;
            let data_store_id: Option<Uuid> = row.try_get("data_store_id")?;
            let name: Option<String> = row.try_get("name")?;
            let (Some(data_store_id), Some(name)) =
                (data_store_id, name.filter(|name| !name.is_empty()))
            else {
                continue;
            };
            let schema_name = row
                .try_get::<Option<String>, _>("schema_name")?
                .unwrap_or_default();
            if let Some((store_name, store_kind)) = store_names.get(&data_store_id) {
                tables.insert(
                    id,
                    CatalogTable {
                        data_store_id,
                        schema_name: schema_name.clone(),
                        name: name.clone(),
                        store_name: store_name.clone(),
                        store_kind: store_kind.clone(),
                    },
                );
            }
            assets.push(UsageAsset {
                id,
                data_store_id,
                schema_name,
                name,
            });
        }
        Ok(ProjectCatalog {
            datasets: DatasetCatalog::new(stores, assets),
            tables,
        })
    }

    async fn upsert_lineage_edge(
        &self,
        project_id: &str,
        pipeline_id: Uuid,
        upstream_asset_id: Option<Uuid>,
        downstream_asset_id: Uuid,
        at: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let upstream_part = upstream_asset_id
            .map(|u| u.to_string())
            .unwrap_or_else(|| "writes".to_string());
        let edge_key = truncate_chars(
            &format!("{upstream_part}:{downstream_asset_id}:{pipeline_id}"),
            500,
        );

        let updated = sqlx::query(
            r#"UPDATE "DataAssetLineage"
               SET "lastSeenAt" = GREATEST("lastSeenAt", $3),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "projectId" = $1::uuid
                 AND "edgeKey" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&edge_key)
        .bind(at)
        .execute(&self.pool)
        .await?;

        if updated.rows_affected() > 0 {
            return Ok(());
        }

        let new_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DataAssetLineage"
                 ("_id", "projectId", "upstreamDataAssetId", "downstreamDataAssetId", "dataPipelineId", "source", "edgeKey", "firstSeenAt", "lastSeenAt", "version", "createdByActorType")
               VALUES ($1, $2::uuid, $3, $4, $5, 'Pipeline', $6, $7, $7, 1, 'System')"#,
        )
        .bind(new_id)
        .bind(project_id)
        .bind(upstream_asset_id)
        .bind(downstream_asset_id)
        .bind(pipeline_id)
        .bind(&edge_key)
        .bind(at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl SecondaryFeedStore for PgSecondaryFeedStore {
    async fn record_openlineage(
        &self,
        project_id: &str,
        events: &[Value],
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let catalog = self.load_project_catalog(project_id).await?;
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        // Sort events chronologically after clamping skewed producer clocks: START before COMPLETE.
        let mut ordered: Vec<(DateTime<Utc>, &Value)> = events
            .iter()
            .map(|ev| (clamp_event_time(ev.get("eventTime"), now), ev))
            .collect();
        ordered.sort_by_key(|(at, _)| at.timestamp_millis());

        let mut accepted = 0usize;
        let mut metric_rows = Vec::new();

        for (event_time, ev) in ordered {
            let Some(job) = ev.get("job").and_then(Value::as_object) else {
                continue;
            };
            let Some(job_namespace) = job
                .get("namespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(job_name) = job
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };

            let input_datasets = extract_openlineage_datasets(ev.get("inputs"));
            let output_datasets = extract_openlineage_datasets(ev.get("outputs"));
            let input_labels: Vec<String> = input_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();
            let output_labels: Vec<String> = output_datasets
                .iter()
                .map(|(ns, name)| format!("{ns}/{name}"))
                .collect();

            let mut pipeline = self
                .upsert_pipeline(
                    project_id,
                    job_namespace,
                    job_name,
                    &input_labels,
                    &output_labels,
                    event_time,
                )
                .await?;

            let input_asset_ids = match_datasets(&input_datasets, &catalog.datasets);
            let output_asset_ids = match_datasets(&output_datasets, &catalog.datasets);

            if let Some(run_id) = ev
                .get("run")
                .and_then(|r| r.get("runId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let event_type = ev
                    .get("eventType")
                    .and_then(Value::as_str)
                    .unwrap_or("OTHER");
                let facets = ev
                    .get("run")
                    .and_then(|r| r.get("facets"))
                    .and_then(Value::as_object);
                let error_message = facets
                    .and_then(|f| f.get("errorMessage"))
                    .and_then(|em| em.get("message"))
                    .and_then(Value::as_str);
                let scheduled_at = read_openlineage_scheduled_at(facets, event_time);
                let attempt_number = read_openlineage_attempt_number(facets);
                let trace_id = read_openlineage_trace_id(ev, facets);

                self.record_pipeline_run(
                    project_id,
                    &mut pipeline,
                    run_id,
                    event_type,
                    event_time,
                    PipelineRunMeta {
                        error_message,
                        scheduled_at,
                        attempt_number,
                        trace_id: trace_id.as_deref(),
                    },
                    &input_labels,
                    &output_labels,
                    &output_asset_ids,
                    &mut metric_rows,
                    retention_days,
                )
                .await?;
            }

            // Upsert DataAssetLineage edges for matched watched tables.
            for &out_id in &output_asset_ids {
                self.upsert_lineage_edge(project_id, pipeline.id, None, out_id, event_time)
                    .await?;
                for &in_id in &input_asset_ids {
                    if in_id != out_id {
                        self.upsert_lineage_edge(
                            project_id,
                            pipeline.id,
                            Some(in_id),
                            out_id,
                            event_time,
                        )
                        .await?;
                    }
                }
            }

            accepted += 1;
        }

        Ok(PipelineIngestOutcome {
            accepted,
            metric_rows,
        })
    }

    async fn record_dbt_artifacts(
        &self,
        project_id: &str,
        project_name: Option<&str>,
        manifest: Option<&Map<String, Value>>,
        node_order: &DbtNodeOrder,
        run_results: Option<&Map<String, Value>>,
    ) -> Result<DbtIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let manifest_read = manifest.map(|manifest| read_dbt_manifest(manifest, node_order));
        let run_results_read = run_results.and_then(|results| read_dbt_run_results(results, now));
        // `DbtIngest.ingest`: an upload names its project, by its manifest or by itself.
        let Some(pipeline_name) = manifest_read
            .as_ref()
            .and_then(|read| read.project_name.clone())
            .or_else(|| {
                project_name
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
        else {
            return Err(FeedStoreError::BadData(
                "Name the dbt project: send its manifest, or the project's name.".to_string(),
            ));
        };
        let project_uuid = Uuid::parse_str(project_id).map_err(|_| {
            FeedStoreError::BadData("Invalid request - projectId not found in request.".to_string())
        })?;
        let pipeline_name = pipeline_name.as_str();
        // Read as it is now, once for the whole upload.
        let catalog = self.load_project_catalog(project_id).await?;
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let mut run_state: Option<&str> = None;
        let mut pipeline = self
            .upsert_pipeline(project_id, "dbt", pipeline_name, &[], &[], now)
            .await?;
        let mut pipeline_metric_rows = Vec::new();

        // The invocation as the run of the project's pipeline: its start, and its end
        // (`getDbtInvocationEvents`), for run results with dbt's invocation id.
        if let Some(results) = run_results_read.as_ref() {
            if let Some(invocation_id) = results.invocation_id.as_deref() {
                let outcome = dbt_invocation_outcome(results);
                self.record_pipeline_run(
                    project_id,
                    &mut pipeline,
                    invocation_id,
                    "START",
                    outcome.started_at,
                    PipelineRunMeta::default(),
                    &[],
                    &[],
                    &[],
                    &mut pipeline_metric_rows,
                    retention_days,
                )
                .await?;
                self.record_pipeline_run(
                    project_id,
                    &mut pipeline,
                    invocation_id,
                    outcome.state,
                    outcome.ended_at,
                    PipelineRunMeta {
                        error_message: outcome.error_message.as_deref(),
                        ..PipelineRunMeta::default()
                    },
                    &[],
                    &[],
                    &[],
                    &mut pipeline_metric_rows,
                    retention_days,
                )
                .await?;
                run_state = Some(outcome.state);
            }
        }

        // How each node last went, by its unique id: the last result of it.
        let results: HashMap<&str, &DbtNodeResult> = run_results_read
            .as_ref()
            .map(|read| {
                read.results
                    .iter()
                    .map(|result| (result.unique_id.as_str(), result))
                    .collect()
            })
            .unwrap_or_default();

        // Each table dbt names that is a watched one (`DbtIngest.matchTable`), in the
        // manifest's order: the store its adapter and database name, then its table.
        let mut matched: Vec<(String, Uuid)> = Vec::new();
        if let Some(read) = manifest_read.as_ref() {
            for table in read.tables.iter() {
                let asset = dbt_dataset(
                    read.adapter_type.as_deref(),
                    table.database.as_deref(),
                    table.schema.as_deref(),
                    &table.relation,
                )
                .and_then(|(namespace, name)| catalog.datasets.match_dataset(&namespace, &name));
                if let Some(asset) = asset {
                    matched.push((table.unique_id.clone(), asset.id));
                }
            }
        }
        let matched_by_uid: HashMap<String, Uuid> = matched.iter().cloned().collect();
        if let Some(read) = manifest_read.as_ref() {
            self.record_dbt_tables(
                project_uuid,
                read,
                pipeline_name,
                &matched,
                &matched_by_uid,
                &results,
                pipeline.id,
                now,
            )
            .await?;
        }

        // Each test of a watched table is a check of type dbt Test, and each result its run.
        let tests = self
            .record_dbt_tests(
                project_uuid,
                manifest_read.as_ref(),
                run_results_read.as_ref(),
                &matched_by_uid,
                &catalog,
                now,
            )
            .await?;

        // `DbtIngestSummary`.
        Ok(DbtIngestOutcome {
            summary: json!({
                "projectName": pipeline_name,
                "tables": manifest_read.as_ref().map_or(0, |read| read.tables.len()),
                "matchedTables": matched_by_uid.len(),
                "tests": manifest_read.as_ref().map_or(0, |read| read.tests.len()),
                "matchedTests": tests.matched,
                "testResults": tests.results,
                "run": run_state,
            }),
            metric_rows: tests.metric_rows,
            pipeline_metric_rows,
        })
    }

    async fn record_fivetran_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let event = payload
            .get("event")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        if event != "sync_start" && event != "sync_end" {
            // Non-sync events (e.g. webhook test ping, connector_created) are accepted no-ops.
            return Ok(PipelineIngestOutcome::default());
        }

        let connector_id = read_json_text(
            payload
                .get("connector_id")
                .or_else(|| payload.get("connection_id")),
            200,
        );
        let connector_name = read_json_text(
            payload
                .get("connector_name")
                .or_else(|| payload.get("connection_name")),
            500,
        )
        .or_else(|| connector_id.clone());
        let destination_group_id = read_json_text(
            payload
                .get("destination_group_id")
                .or_else(|| payload.get("group_id")),
            200,
        );

        let (Some(connector_id), Some(connector_name), Some(group_id)) =
            (connector_id, connector_name, destination_group_id)
        else {
            return Ok(PipelineIngestOutcome::default());
        };

        let at = clamp_event_time(payload.get("created"), now);
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        let job_namespace = format!("fivetran://{group_id}");
        let mut pipeline = self
            .upsert_pipeline(project_id, &job_namespace, &connector_name, &[], &[], at)
            .await?;

        let raw_sync_id = read_json_text(payload.get("sync_id"), 200).unwrap_or_else(|| {
            format!(
                "fivetran:{connector_id}:{}",
                at.to_rfc3339_opts(SecondsFormat::Millis, true)
            )
        });
        let run_id = deterministic_run_id(&raw_sync_id);

        let data = payload.get("data");
        let (state, error_message): (&str, Option<String>) = if event == "sync_start" {
            ("START", None)
        } else {
            let status = data
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_uppercase())
                .unwrap_or_default();
            let reason = data
                .and_then(|d| d.get("reason").or_else(|| d.get("message")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match status.as_str() {
                "SUCCESSFUL" => ("COMPLETE", None),
                "RESCHEDULED" => (
                    "RESCHEDULED",
                    Some(match reason {
                        Some(r) => format!("Rescheduled by Fivetran: {r}"),
                        None => "Rescheduled by Fivetran.".to_string(),
                    }),
                ),
                _ => (
                    "FAIL",
                    Some(match reason {
                        Some(r) => r.to_string(),
                        None => format!(
                            "Fivetran ended the sync {}.",
                            if status.is_empty() {
                                "with no status".to_string()
                            } else {
                                status.to_ascii_lowercase()
                            }
                        ),
                    }),
                ),
            }
        };

        // On `sync_end`, match watched tables in the connector's destination schema when
        // exactly one watched store holds that schema (`SyncWebhooks.findSchemaTables`).
        let output_asset_ids = if event == "sync_end" {
            let catalog = self.load_project_catalog(project_id).await?;
            find_schema_tables(&catalog, &connector_name)
        } else {
            Vec::new()
        };

        let mut metric_rows = Vec::new();
        self.record_pipeline_run(
            project_id,
            &mut pipeline,
            &run_id,
            state,
            at,
            PipelineRunMeta {
                error_message: error_message.as_deref(),
                ..PipelineRunMeta::default()
            },
            &[],
            &[],
            &output_asset_ids,
            &mut metric_rows,
            retention_days,
        )
        .await?;

        for &out_id in &output_asset_ids {
            self.upsert_lineage_edge(project_id, pipeline.id, None, out_id, at)
                .await?;
        }

        Ok(PipelineIngestOutcome {
            accepted: 1,
            metric_rows,
        })
    }

    async fn record_airbyte_webhook(
        &self,
        project_id: &str,
        payload: &Value,
    ) -> Result<PipelineIngestOutcome, FeedStoreError> {
        let now = Utc::now();
        let data = payload.get("data").unwrap_or(payload);
        let workspace_id = read_json_text(
            data.get("workspace")
                .and_then(|w| w.get("id"))
                .or_else(|| data.get("workspaceId"))
                .or_else(|| data.get("workspace_id")),
            200,
        )
        .unwrap_or_else(|| "default".to_string());
        let connection_id = read_json_text(
            data.get("connection")
                .and_then(|c| c.get("id"))
                .or_else(|| data.get("connectionId"))
                .or_else(|| data.get("connection_id")),
            200,
        );
        let connection_name = read_json_text(
            data.get("connection")
                .and_then(|c| c.get("name"))
                .or_else(|| data.get("connectionName"))
                .or_else(|| data.get("connection_name")),
            500,
        )
        .or_else(|| connection_id.clone());
        let Some(connection_name) = connection_name else {
            return Ok(PipelineIngestOutcome::default());
        };

        let finished_at = clamp_event_time(data.get("finishedAt"), now);
        let started_at = if data.get("startedAt").is_some() {
            clamp_event_time(data.get("startedAt"), now)
        } else if let Some(dur_secs) = data
            .get("durationInSeconds")
            .and_then(Value::as_f64)
            .filter(|d| d.is_finite() && *d >= 0.0)
        {
            let dur_ms = (dur_secs * 1000.0).round() as i64;
            DateTime::<Utc>::from_timestamp_millis(finished_at.timestamp_millis() - dur_ms)
                .unwrap_or(finished_at)
        } else {
            finished_at
        };
        // A start after its end is the clocks disagreeing: the end stands.
        let started_at = started_at.min(finished_at);

        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;

        let job_namespace = format!("airbyte://{workspace_id}");
        let mut pipeline = self
            .upsert_pipeline(
                project_id,
                &job_namespace,
                &connection_name,
                &[],
                &[],
                started_at,
            )
            .await?;

        let raw_job_id = read_json_text(data.get("jobId").or_else(|| data.get("job_id")), 200)
            .unwrap_or_else(|| finished_at.to_rfc3339_opts(SecondsFormat::Millis, true));
        let run_seed = format!(
            "airbyte:{}:{raw_job_id}",
            connection_id.as_deref().unwrap_or(&connection_name)
        );
        let run_id = deterministic_run_id(&run_seed);
        let success = data
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                !data.get("status").and_then(Value::as_str).is_some_and(|s| {
                    s.eq_ignore_ascii_case("failed") || s.eq_ignore_ascii_case("error")
                })
            });
        let error_message = if success {
            None
        } else {
            let base = read_json_text(
                data.get("errorMessage")
                    .or_else(|| data.get("error_message")),
                MAX_ERROR_LENGTH,
            )
            .unwrap_or_else(|| "The Airbyte sync failed.".to_string());
            let details: Vec<String> = [
                read_json_text(data.get("errorType"), 100),
                read_json_text(data.get("errorOrigin"), 100),
            ]
            .into_iter()
            .flatten()
            .collect();
            let full = if details.is_empty() {
                base
            } else {
                format!("{base} ({})", details.join(", "))
            };
            Some(truncate_chars(&full, MAX_ERROR_LENGTH))
        };

        let mut metric_rows = Vec::new();
        self.record_pipeline_run(
            project_id,
            &mut pipeline,
            &run_id,
            "START",
            started_at,
            PipelineRunMeta::default(),
            &[],
            &[],
            &[],
            &mut metric_rows,
            retention_days,
        )
        .await?;
        self.record_pipeline_run(
            project_id,
            &mut pipeline,
            &run_id,
            if success { "COMPLETE" } else { "FAIL" },
            finished_at,
            PipelineRunMeta {
                error_message: error_message.as_deref(),
                ..PipelineRunMeta::default()
            },
            &[],
            &[],
            &[],
            &mut metric_rows,
            retention_days,
        )
        .await?;
        Ok(PipelineIngestOutcome {
            accepted: 1,
            metric_rows,
        })
    }

    async fn exchange_opamp(
        &self,
        project_id: &str,
        message: &AgentToServer,
    ) -> Result<ServerToAgent, FeedStoreError> {
        Ok(HostCollectorAgentStore::new(self.pool.clone())
            .respond(project_id, message)
            .await?)
    }

    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        host_name: &str,
        body: &Value,
    ) -> Result<Value, FeedStoreError> {
        let now = Utc::now();
        let canonical_host = host_name.trim().to_ascii_lowercase();

        let host_id: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Host"
               WHERE "projectId" = $1::uuid
                 AND LOWER("hostIdentifier") = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&canonical_host)
        .fetch_optional(&self.pool)
        .await?;

        let Some(host_id) = host_id else {
            return Ok(json!({ "hostName": host_name, "sessions": [] }));
        };

        // 1. Apply incoming device reports (only for sessions belonging to this project + host).
        if let Some(reports) = body.get("reports").and_then(Value::as_array) {
            for report in reports {
                let Some(session_id_str) = report
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let Ok(session_uuid) = Uuid::parse_str(session_id_str) else {
                    continue;
                };
                let Some(reported_status) = report
                    .get("status")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let status_message = report
                    .get("statusMessage")
                    .or_else(|| report.get("message"))
                    .and_then(Value::as_str)
                    .map(|s| truncate_chars(s.trim(), 500));
                let reported_started_at = report
                    .get("startedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                let reported_ends_at = report
                    .get("endsAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| dt.with_timezone(&Utc));

                let current = sqlx::query(
                    r#"SELECT "status" AS status, "durationMinutes" AS duration_minutes, "startedAt" AS started_at
                       FROM "HostLogSession"
                       WHERE "_id" = $1
                         AND "projectId" = $2::uuid
                         AND "hostId" = $3
                         AND "deletedAt" IS NULL
                       LIMIT 1"#,
                )
                .bind(session_uuid)
                .bind(project_id)
                .bind(host_id)
                .fetch_optional(&self.pool)
                .await?;

                let Some(row) = current else {
                    continue;
                };
                let cur_status: String = row.try_get("status")?;
                let duration_minutes: i32 = row.try_get("duration_minutes")?;
                let existing_started: Option<DateTime<Utc>> = row.try_get("started_at")?;

                if let Some(transition) = android_session_transition(
                    &cur_status,
                    reported_status,
                    duration_minutes,
                    existing_started,
                    reported_started_at,
                    reported_ends_at,
                    now,
                ) {
                    sqlx::query(
                        r#"UPDATE "HostLogSession"
                           SET "status" = $2,
                               "statusMessage" = COALESCE($3, "statusMessage"),
                               "startedAt" = COALESCE($4, "startedAt"),
                               "endsAt" = COALESCE($5, "endsAt"),
                               "endedAt" = COALESCE($6, "endedAt"),
                               "updatedAt" = now(),
                               "version" = "version" + 1
                           WHERE "_id" = $1"#,
                    )
                    .bind(session_uuid)
                    .bind(transition.next_status)
                    .bind(&status_message)
                    .bind(transition.started_at)
                    .bind(transition.ends_at)
                    .bind(transition.ended_at)
                    .execute(&self.pool)
                    .await?;
                }
            }
        }

        // 2. Settle stale active sessions using exact Node HostLogSessionStatus states:
        //    - Requested / AwaitingApproval past expiresAt + grace -> Expired
        //    - Starting / Collecting past endsAt (or expiresAt + durationMinutes) + grace -> Ended
        let stale_cutoff = now - ChronoDuration::minutes(STALE_SESSION_GRACE_MINUTES);
        sqlx::query(
            r#"UPDATE "HostLogSession"
               SET "status" = 'Expired',
                   "endedAt" = COALESCE("expiresAt", $2),
                   "statusMessage" = COALESCE("statusMessage", 'The request expired before the device allowed it.'),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "hostId" = $1
                 AND "status" IN ('Requested', 'AwaitingApproval')
                 AND "expiresAt" IS NOT NULL
                 AND "expiresAt" < $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .bind(now)
        .bind(stale_cutoff)
        .execute(&self.pool)
        .await?;

        sqlx::query(
            r#"UPDATE "HostLogSession"
               SET "status" = 'Ended',
                   "endedAt" = COALESCE("endsAt", $2),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "hostId" = $1
                 AND "status" IN ('Starting', 'Collecting')
                 AND COALESCE(
                     "endsAt",
                     "expiresAt" + make_interval(mins => GREATEST(COALESCE("durationMinutes", 15), 1))
                 ) < $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .bind(now)
        .bind(stale_cutoff)
        .execute(&self.pool)
        .await?;

        // 3. Return active (Requested / AwaitingApproval / Starting / Collecting) and recently-cancelled sessions (<= 60 min).
        let cancel_since = now - ChronoDuration::minutes(CANCEL_NOTICE_MINUTES);
        let rows = sqlx::query(
            r#"SELECT s."_id"::text AS id,
                      s."status" AS status,
                      s."durationMinutes" AS duration_minutes,
                      s."minimumLevel" AS minimum_level,
                      s."createdAt" AS created_at,
                      s."expiresAt" AS expires_at,
                      s."startedAt" AS started_at,
                      s."endsAt" AS ends_at,
                      s."endedAt" AS ended_at,
                      s."note" AS note,
                      u."name" AS created_by_name
               FROM "HostLogSession" s
               LEFT JOIN "User" u ON u."_id" = s."createdByUserId" AND u."deletedAt" IS NULL
               WHERE s."projectId" = $1::uuid
                 AND s."hostId" = $2
                 AND s."deletedAt" IS NULL
                 AND (
                     s."status" IN ('Requested', 'AwaitingApproval', 'Starting', 'Collecting')
                     OR (s."status" = 'Cancelled' AND s."endedAt" IS NOT NULL AND s."endedAt" >= $3)
                 )
               ORDER BY s."createdAt" ASC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(host_id)
        .bind(cancel_since)
        .bind(MAX_SESSIONS_FOR_DEVICE)
        .fetch_all(&self.pool)
        .await?;

        let mut sessions = Vec::with_capacity(rows.len());
        for row in rows {
            let id: String = row.try_get("id")?;
            let status: String = row.try_get("status")?;
            let duration: i32 = row
                .try_get::<Option<i32>, _>("duration_minutes")?
                .unwrap_or(DEFAULT_LOG_SESSION_DURATION_MINUTES);
            let min_level: String = row
                .try_get::<Option<String>, _>("minimum_level")?
                .unwrap_or_else(|| "info".to_string());
            let created_at: DateTime<Utc> = row.try_get("created_at")?;
            let expires_at: Option<DateTime<Utc>> = row.try_get("expires_at")?;
            let started_at: Option<DateTime<Utc>> = row.try_get("started_at")?;
            let ends_at: Option<DateTime<Utc>> = row.try_get("ends_at")?;
            let note: Option<String> = row.try_get("note")?;
            let created_by_name: Option<String> = row.try_get("created_by_name")?;

            let mut item = Map::new();
            item.insert("id".to_string(), Value::String(id));
            item.insert("status".to_string(), Value::String(status));
            item.insert("durationMinutes".to_string(), json!(duration));
            item.insert("minimumLevel".to_string(), Value::String(min_level));
            item.insert(
                "requestedAt".to_string(),
                Value::String(created_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            if let Some(name) = created_by_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                item.insert(
                    "requestedByName".to_string(),
                    Value::String(name.to_string()),
                );
            }
            if let Some(note_text) = note.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                item.insert("note".to_string(), Value::String(note_text.to_string()));
            }
            if let Some(exp) = expires_at {
                item.insert(
                    "expiresAt".to_string(),
                    Value::String(exp.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            if let Some(start) = started_at {
                item.insert(
                    "startedAt".to_string(),
                    Value::String(start.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            if let Some(end) = ends_at {
                item.insert(
                    "endsAt".to_string(),
                    Value::String(end.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            sessions.push(Value::Object(item));
        }

        Ok(json!({
            "hostName": host_name,
            "sessions": sessions,
        }))
    }
}

// ============================================================================
// Internal helpers
// ============================================================================

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn read_json_text(val: Option<&Value>, max_chars: usize) -> Option<String> {
    match val {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(truncate_chars(trimmed, max_chars))
            }
        }
        Some(Value::Number(n)) => Some(truncate_chars(&n.to_string(), max_chars)),
        _ => None,
    }
}

fn is_final_run_state(state: &str) -> bool {
    matches!(state, "COMPLETE" | "FAIL" | "ABORT" | "RESCHEDULED")
}

fn is_failed_run_state(state: &str) -> bool {
    matches!(state, "FAIL" | "ABORT")
}

fn merge_dataset_labels(existing: Option<&Value>, incoming: &[String]) -> Vec<String> {
    let mut out: Vec<String> = existing
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let mut seen: HashSet<String> = out.iter().cloned().collect();
    for label in incoming {
        if out.len() >= MAX_DATASETS_KEPT {
            break;
        }
        if seen.insert(label.clone()) {
            out.push(label.clone());
        }
    }
    out
}

fn extract_openlineage_datasets(value: Option<&Value>) -> Vec<(String, String)> {
    let Some(arr) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_DATASETS_KEPT) {
        let Some(ns) = item
            .get("namespace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        out.push((ns.to_string(), name.to_string()));
    }
    out
}

/// `OpenLineageIngest.matchDatasets`: the watched tables the datasets are, each once, in the
/// order they were first named.
fn match_datasets(datasets: &[(String, String)], catalog: &DatasetCatalog) -> Vec<Uuid> {
    let mut matched: Vec<Uuid> = Vec::new();
    for (namespace, name) in datasets {
        if let Some(asset) = catalog.match_dataset(namespace, name) {
            if !matched.contains(&asset.id) {
                matched.push(asset.id);
            }
        }
    }
    matched
}

fn deterministic_run_id(raw: &str) -> String {
    if Uuid::parse_str(raw).is_ok() {
        return raw.to_ascii_lowercase();
    }
    let hex = sha256_hex(raw.as_bytes());
    let variant_nibble = u8::from_str_radix(&hex[16..17], 16).unwrap_or(0);
    let variant = format!("{:x}", (variant_nibble & 0x3) | 0x8);
    format!(
        "{}-{}-5{}-{}{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        variant,
        &hex[17..20],
        &hex[20..32]
    )
}

/// Maximum log session duration in minutes (`HOST_LOG_SESSION_MAX_DURATION_MINUTES`).
const HOST_LOG_SESSION_MAX_DURATION_MINUTES: i64 = 240;

#[derive(Debug, Clone, PartialEq, Eq)]
struct AndroidSessionTransition {
    next_status: &'static str,
    started_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    ended_at: Option<DateTime<Utc>>,
}

/// Active `HostLogSessionStatus` rank matching Node's `HostLogSession.ts` progression order:
/// `Requested -> AwaitingApproval -> Starting -> Collecting`.
fn active_host_log_session_rank(status: &str) -> Option<u8> {
    match status {
        "Requested" => Some(0),
        "AwaitingApproval" => Some(1),
        "Starting" => Some(2),
        "Collecting" => Some(3),
        _ => None,
    }
}

/// Canonical terminal statuses that an Android device may report (`HostLogSession.ts`).
/// (`Cancelled` is server/operator-only and never accepted from a device report.)
fn device_terminal_host_log_session_status(status: &str) -> Option<&'static str> {
    match status {
        "Declined" => Some("Declined"),
        "Ended" => Some("Ended"),
        "Expired" => Some("Expired"),
        "Unavailable" => Some("Unavailable"),
        _ => None,
    }
}

/// Validates and computes a legal state transition from a device report on `HostLogSession`,
/// matching Node's `HostLogSessionUtil.canDeviceMove` and `AndroidAgentLogSessions.ts`.
fn android_session_transition(
    current: &str,
    reported: &str,
    duration_minutes: i32,
    existing_started: Option<DateTime<Utc>>,
    reported_started_at: Option<DateTime<Utc>>,
    reported_ends_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<AndroidSessionTransition> {
    let cur_rank = active_host_log_session_rank(current)?;
    if current == reported {
        return None;
    }

    let dur = i64::from(duration_minutes).clamp(1, HOST_LOG_SESSION_MAX_DURATION_MINUTES);
    let max_window = ChronoDuration::minutes(HOST_LOG_SESSION_MAX_DURATION_MINUTES);

    if let Some(terminal) = device_terminal_host_log_session_status(reported) {
        return Some(AndroidSessionTransition {
            next_status: terminal,
            started_at: None,
            ends_at: None,
            ended_at: Some(now),
        });
    }

    let next_rank = active_host_log_session_rank(reported)?;
    // Device may only advance strictly forward among active states (never back to Requested).
    if next_rank <= cur_rank {
        return None;
    }

    let next_status = match reported {
        "AwaitingApproval" => "AwaitingApproval",
        "Starting" => "Starting",
        "Collecting" => "Collecting",
        _ => return None,
    };

    let (started_at, ends_at) = match next_status {
        "Collecting" => {
            let start = existing_started.or(reported_started_at).unwrap_or(now);
            let default_end = start + ChronoDuration::minutes(dur);
            let end = reported_ends_at
                .map(|e| e.clamp(start, start + max_window))
                .unwrap_or(default_end);
            (Some(start), Some(end))
        }
        "Starting" => {
            let start = existing_started.or(reported_started_at);
            let end = start.and_then(|s| reported_ends_at.map(|e| e.clamp(s, s + max_window)));
            (start, end)
        }
        _ => (None, None),
    };

    Some(AndroidSessionTransition {
        next_status,
        started_at,
        ends_at,
        ended_at: None,
    })
}

/// A watched table of one of the project's Data Observability stores (Node's
/// `UsageAsset`, with its store's name and kind for a check metric's row).
#[derive(Debug, Clone, PartialEq, Eq)]
struct CatalogTable {
    /// Its store.
    data_store_id: Uuid,
    /// Its schema, empty for none.
    schema_name: String,
    /// Its name.
    name: String,
    /// Its store's name.
    store_name: String,
    /// Its store's kind.
    store_kind: String,
}

/// The project's watched tables as an upload is matched against them
/// (`ProjectCatalog`): its stores and their tables, and each table by id.
#[derive(Debug, Default)]
struct ProjectCatalog {
    /// What a dataset is matched against.
    datasets: DatasetCatalog,
    /// Each table by id, with its store.
    tables: HashMap<Uuid, CatalogTable>,
}

/// What an upload's tests left: how many are on watched tables, how many
/// results were kept, and the metric rows of the values they read.
#[derive(Debug, Default)]
struct DbtTestsRecorded {
    /// The tests of watched tables (`matchedTests`).
    matched: usize,
    /// The results kept (`testResults`).
    results: usize,
    /// The `oneuptime.data.check.value` rows of the results that read a value.
    metric_rows: Vec<Value>,
}

/// A dbt test's check as an upload reads and keeps it (`DbtIngest.recordTests`' select).
#[derive(Debug, Clone, PartialEq)]
struct DbtTestCheck {
    /// The check.
    id: Uuid,
    /// Its table.
    data_asset_id: Option<Uuid>,
    /// Its name.
    name: Option<String>,
    /// Its description.
    description: Option<String>,
    /// Its column.
    column_name: Option<String>,
    /// Its accepted values.
    accepted_values: Option<Value>,
    /// Its compiled SQL.
    custom_sql: Option<String>,
    /// Whether it is on: a test turned off keeps no result.
    is_enabled: Option<bool>,
}

/// The longest message a check keeps of its last run: its column's length.
const MAX_LAST_RUN_MESSAGE_LENGTH: usize = 500;

/// `text` as a check keeps it: `None` for an empty one (`existing.x || null`).
fn kept_text(text: Option<&String>) -> Option<&str> {
    text.map(String::as_str).filter(|text| !text.is_empty())
}

/// The most dbt nodes written in one statement (`DBT_NODES_PER_WRITE`).
const DBT_NODES_PER_WRITE: usize = 1000;
/// The most lineage edges kept of one upload (`MAX_DBT_LINEAGE_EDGES`).
const MAX_DBT_LINEAGE_EDGES: usize = 10_000;
/// The lineage edges kept together (`DBT_LINEAGE_EDGES_PER_UPSERT`).
const DBT_LINEAGE_EDGES_PER_UPSERT: usize = 1000;

/// A watched table's dbt node, and dbt's description of it where none is written.
#[derive(Debug)]
struct DbtNodeWrite<'a> {
    /// The node, by unique id.
    unique_id: &'a str,
    /// Its table.
    asset_id: Uuid,
    /// `DataAsset.dbtNode`.
    node: Value,
    /// `DataAsset.description`, when it is to be written.
    description: Option<String>,
}

impl PgSecondaryFeedStore {
    /// `DbtIngest.recordTables`: each matched table's dbt node, dbt's description of it where
    /// none is written, and then the lineage dbt says each model, seed and snapshot is built
    /// from. A table or an edge that cannot be written is said, and the upload goes on.
    #[allow(clippy::too_many_arguments)]
    async fn record_dbt_tables(
        &self,
        project_id: Uuid,
        manifest: &DbtManifestRead,
        project_name: &str,
        matched: &[(String, Uuid)],
        matched_by_uid: &HashMap<String, Uuid>,
        results: &HashMap<&str, &DbtNodeResult>,
        pipeline_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let mut seen: HashSet<Uuid> = HashSet::new();
        let ids: Vec<Uuid> = matched
            .iter()
            .map(|(_, asset_id)| *asset_id)
            .filter(|asset_id| seen.insert(*asset_id))
            .collect();
        // A description a person wrote stands: dbt's fills only an empty one.
        let mut described: HashSet<Uuid> = HashSet::new();
        for chunk in ids.chunks(500) {
            let rows: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "DataAsset"
                   WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL
                     AND "description" IS NOT NULL AND "description" <> ''"#,
            )
            .bind(project_id)
            .bind(chunk)
            .fetch_all(&self.pool)
            .await?;
            described.extend(rows);
        }

        let written = self
            .write_dbt_nodes(
                project_id,
                manifest,
                project_name,
                matched,
                results,
                &mut described,
                now,
            )
            .await;

        // The upload's lineage, kept once its tables are written. A source is read by the
        // project, never written by it.
        let mut edges: Vec<(Option<Uuid>, Uuid, &str)> = Vec::new();
        for (unique_id, asset_id) in matched {
            let Some(table) = manifest.tables.get(unique_id) else {
                continue;
            };
            if !written.contains(unique_id.as_str())
                || !matches!(table.resource_type.as_str(), "model" | "seed" | "snapshot")
            {
                continue;
            }
            let mut upstreams: Vec<Option<Uuid>> = vec![None];
            for dependency in &table.depends_on {
                if let Some(&upstream) = matched_by_uid.get(dependency) {
                    if upstream != *asset_id {
                        upstreams.push(Some(upstream));
                    }
                }
            }
            for upstream in upstreams {
                if edges.len() >= MAX_DBT_LINEAGE_EDGES {
                    break;
                }
                edges.push((upstream, *asset_id, unique_id.as_str()));
            }
        }
        let project = project_id.to_string();
        for chunk in edges.chunks(DBT_LINEAGE_EDGES_PER_UPSERT) {
            for (upstream, downstream, _) in chunk {
                if let Err(error) = self
                    .upsert_lineage_edge(&project, pipeline_id, *upstream, *downstream, now)
                    .await
                {
                    let mut tables: Vec<&str> = Vec::new();
                    for (_, _, table) in chunk {
                        if !tables.contains(table) {
                            tables.push(table);
                        }
                    }
                    tracing::error!(
                        "Data Observability: could not record the lineage of {} dbt node(s) of project {project_id}, among them {}: {error}",
                        tables.len(),
                        tables.iter().take(5).copied().collect::<Vec<_>>().join(", ")
                    );
                    break;
                }
            }
        }
        Ok(())
    }

    /// `DbtIngest.writeNodes`: each matched table's dbt node, and dbt's description where none
    /// is written (`described`, which this adds each table it writes to), up to
    /// [`DBT_NODES_PER_WRITE`] tables a statement, in the order they matched. A statement holds
    /// a table once: two of dbt's nodes matched to one table - a model, and a source over what
    /// it builds - are written one after the other, the later's node kept and only the first's
    /// description. A statement that fails is written again a table at a time, so only a table
    /// that cannot be written is not, and it is said. Answers the unique ids of the nodes
    /// written.
    #[allow(clippy::too_many_arguments)]
    async fn write_dbt_nodes<'a>(
        &self,
        project_id: Uuid,
        manifest: &DbtManifestRead,
        project_name: &str,
        matched: &'a [(String, Uuid)],
        results: &HashMap<&str, &DbtNodeResult>,
        described: &mut HashSet<Uuid>,
        now: DateTime<Utc>,
    ) -> HashSet<&'a str> {
        let mut chunks: Vec<Vec<(&'a str, Uuid)>> = Vec::new();
        let mut tables_of_chunk: HashSet<Uuid> = HashSet::new();
        for (unique_id, asset_id) in matched {
            match chunks.last_mut() {
                Some(chunk)
                    if chunk.len() < DBT_NODES_PER_WRITE && !tables_of_chunk.contains(asset_id) =>
                {
                    chunk.push((unique_id.as_str(), *asset_id));
                    tables_of_chunk.insert(*asset_id);
                }
                _ => {
                    chunks.push(vec![(unique_id.as_str(), *asset_id)]);
                    tables_of_chunk = HashSet::from([*asset_id]);
                }
            }
        }

        let mut written: HashSet<&'a str> = HashSet::new();
        for chunk in chunks {
            // What each table is written, as the chunks before it left `described`.
            let writes: Vec<DbtNodeWrite<'a>> = chunk
                .into_iter()
                .filter_map(|(unique_id, asset_id)| {
                    let table = manifest.tables.get(unique_id)?;
                    Some(DbtNodeWrite {
                        unique_id,
                        asset_id,
                        node: dbt_node_json(
                            table,
                            project_name,
                            results.get(unique_id).copied(),
                            now,
                        ),
                        description: table
                            .description
                            .clone()
                            .filter(|_| !described.contains(&asset_id)),
                    })
                })
                .collect();
            if writes.is_empty() {
                continue;
            }
            match self.update_dbt_nodes(project_id, &writes).await {
                Ok(()) => {
                    for write in &writes {
                        described.insert(write.asset_id);
                        written.insert(write.unique_id);
                    }
                    continue;
                }
                Err(error) => tracing::debug!(
                    "Data Observability: could not record {} dbt node(s) of project {project_id} in one write, so each is written alone: {error}",
                    writes.len()
                ),
            }
            for write in &writes {
                match self
                    .update_dbt_nodes(project_id, std::slice::from_ref(write))
                    .await
                {
                    Ok(()) => {
                        described.insert(write.asset_id);
                        written.insert(write.unique_id);
                    }
                    Err(error) => tracing::error!(
                        "Data Observability: could not record dbt node {} of project {project_id}: {error}",
                        write.unique_id
                    ),
                }
            }
        }
        written
    }

    /// Writes each table's dbt node, and its description where one is given, in one statement.
    async fn update_dbt_nodes(
        &self,
        project_id: Uuid,
        writes: &[DbtNodeWrite<'_>],
    ) -> Result<(), sqlx::Error> {
        let ids: Vec<Uuid> = writes.iter().map(|write| write.asset_id).collect();
        let nodes: Vec<Value> = writes.iter().map(|write| write.node.clone()).collect();
        let descriptions: Vec<Option<String>> = writes
            .iter()
            .map(|write| write.description.clone())
            .collect();
        sqlx::query(
            r#"UPDATE "DataAsset" AS asset
               SET "dbtNode" = written.node,
                   "description" = COALESCE(written.description, asset."description"),
                   "updatedAt" = now(),
                   "version" = asset."version" + 1
               FROM UNNEST($2::uuid[], $3::jsonb[], $4::text[]) AS written(id, node, description)
               WHERE asset."_id" = written.id AND asset."projectId" = $1"#,
        )
        .bind(project_id)
        .bind(ids)
        .bind(nodes)
        .bind(descriptions)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `DbtIngest.recordTests`: each test of a watched table made or kept a
    /// check of type `dbt Test`, then each result recorded on its check.
    async fn record_dbt_tests(
        &self,
        project_id: Uuid,
        manifest: Option<&DbtManifestRead>,
        run_results: Option<&DbtRunResults>,
        matched: &HashMap<String, Uuid>,
        catalog: &ProjectCatalog,
        now: DateTime<Utc>,
    ) -> Result<DbtTestsRecorded, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT "_id", "externalId", "dataAssetId", "name", "description", "columnName",
                      "acceptedValues", "customSql", "isEnabled"
               FROM "DataCheck"
               WHERE "projectId" = $1 AND "checkType" = $2 AND "deletedAt" IS NULL
               LIMIT $3"#,
        )
        .bind(project_id)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(i64::try_from(MAX_DBT_NODES).unwrap_or(i64::MAX))
        .fetch_all(&self.pool)
        .await?;
        let mut by_test: HashMap<String, DbtTestCheck> = HashMap::new();
        for row in rows {
            let external_id: Option<String> = row.try_get("externalId")?;
            let Some(external_id) = external_id.filter(|id| !id.is_empty()) else {
                continue;
            };
            by_test.insert(
                external_id,
                DbtTestCheck {
                    id: row.try_get("_id")?,
                    data_asset_id: row.try_get("dataAssetId")?,
                    name: row.try_get("name")?,
                    description: row.try_get("description")?,
                    column_name: row.try_get("columnName")?,
                    accepted_values: row.try_get("acceptedValues")?,
                    custom_sql: row.try_get("customSql")?,
                    is_enabled: row.try_get("isEnabled")?,
                },
            );
        }

        let mut recorded = DbtTestsRecorded::default();
        for test in manifest.map_or(&[][..], |manifest| manifest.tests.as_slice()) {
            let Some((asset_id, table)) = test
                .attached_node
                .as_ref()
                .and_then(|node| matched.get(node))
                .and_then(|asset_id| Some((*asset_id, catalog.tables.get(asset_id)?)))
            else {
                continue;
            };
            recorded.matched += 1;
            let kept = self
                .upsert_dbt_test_check(
                    project_id,
                    test,
                    asset_id,
                    table,
                    by_test.get(&test.unique_id),
                    now,
                )
                .await;
            match kept {
                Ok(check) => {
                    by_test.insert(test.unique_id.clone(), check);
                }
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not record dbt test {} of project {project_id}: {error}",
                        test.unique_id
                    );
                }
            }
        }

        if let Some(run_results) = run_results {
            self.record_dbt_test_results(
                project_id,
                run_results,
                &by_test,
                catalog,
                now,
                &mut recorded,
            )
            .await;
        }
        Ok(recorded)
    }

    /// `DbtIngest.upsertTestCheck`: the test's check made, or kept up to date
    /// with what dbt says of the test - never with what a person set.
    async fn upsert_dbt_test_check(
        &self,
        project_id: Uuid,
        test: &DbtTest,
        asset_id: Uuid,
        table: &CatalogTable,
        existing: Option<&DbtTestCheck>,
        now: DateTime<Utc>,
    ) -> Result<DbtTestCheck, sqlx::Error> {
        let fields = dbt_test_check_fields(test);
        let accepted_values = fields
            .accepted_values
            .as_ref()
            .map(|values| Value::Array(values.iter().cloned().map(Value::String).collect()));
        let kept = DbtTestCheck {
            id: existing.map_or_else(Uuid::new_v4, |check| check.id),
            data_asset_id: Some(asset_id),
            name: Some(fields.name.clone()),
            description: fields.description.clone(),
            column_name: fields.column_name.clone(),
            accepted_values: accepted_values.clone(),
            custom_sql: fields.custom_sql.clone(),
            is_enabled: existing.map_or(Some(true), |check| check.is_enabled),
        };

        if let Some(existing) = existing {
            let changed = existing.data_asset_id != Some(asset_id)
                || existing.name.as_deref() != Some(fields.name.as_str())
                || kept_text(existing.description.as_ref()) != fields.description.as_deref()
                || kept_text(existing.column_name.as_ref()) != fields.column_name.as_deref()
                || kept_text(existing.custom_sql.as_ref()) != fields.custom_sql.as_deref()
                || existing.accepted_values.clone().unwrap_or(Value::Null)
                    != accepted_values.clone().unwrap_or(Value::Null);
            if changed {
                sqlx::query(
                    r#"UPDATE "DataCheck"
                       SET "name" = $2, "description" = $3, "columnName" = $4,
                           "acceptedValues" = $5, "customSql" = $6,
                           "dataAssetId" = $7, "dataStoreId" = $8,
                           "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
                       WHERE "_id" = $1"#,
                )
                .bind(existing.id)
                .bind(&fields.name)
                .bind(&fields.description)
                .bind(&fields.column_name)
                .bind(&accepted_values)
                .bind(&fields.custom_sql)
                .bind(asset_id)
                .bind(table.data_store_id)
                .execute(&self.pool)
                .await?;
            }
            return Ok(kept);
        }

        // `DataCheckService.create` as OneUptime: in its table's store, run at the
        // store's next collection, and waiting before its first result (#6554).
        let waiting = DataCheckHealth::Waiting;
        sqlx::query(
            r#"INSERT INTO "DataCheck"
                 ("_id", "projectId", "dataAssetId", "dataStoreId", "checkType", "externalId", "name",
                  "intervalInMinutes", "isEnabled", "isManagedByFile", "description", "columnName",
                  "acceptedValues", "customSql", "nextRunAt", "health", "healthRank",
                  "createdAt", "updatedAt", "version", "createdByActorType")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, TRUE, FALSE, $9, $10, $11, $12, $13, $14, $15,
                       now(), now(), 1, 'System')"#,
        )
        .bind(kept.id)
        .bind(project_id)
        .bind(asset_id)
        .bind(table.data_store_id)
        .bind(DBT_TEST_CHECK_TYPE)
        .bind(&test.unique_id)
        .bind(&fields.name)
        .bind(DBT_TEST_INTERVAL_IN_MINUTES)
        .bind(&fields.description)
        .bind(&fields.column_name)
        .bind(&accepted_values)
        .bind(&fields.custom_sql)
        .bind(now)
        .bind(waiting.as_str())
        .bind(waiting.rank())
        .execute(&self.pool)
        .await?;
        Ok(kept)
    }

    /// `DbtIngest.recordTestResults`: each result of a test with a check that
    /// is on, kept on the check as its last run - its status, message and the
    /// rows it found failing - with the value as a metric row when its table's
    /// store is known; then the checks' health. A result that cannot be kept is
    /// logged, and the others are kept.
    async fn record_dbt_test_results(
        &self,
        project_id: Uuid,
        run_results: &DbtRunResults,
        by_test: &HashMap<String, DbtTestCheck>,
        catalog: &ProjectCatalog,
        now: DateTime<Utc>,
        recorded: &mut DbtTestsRecorded,
    ) {
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let mut recorded_ids: Vec<Uuid> = Vec::new();
        for result in &run_results.results {
            let Some(check) = by_test.get(&result.unique_id) else {
                continue;
            };
            // A test that did not run keeps its last result; one turned off keeps none.
            let Some(status) = dbt_test_run_status(result.status) else {
                continue;
            };
            if check.is_enabled == Some(false) {
                continue;
            }
            let value = dbt_test_value(result);
            let ran_at = result.completed_at.unwrap_or(run_results.generated_at);
            let message = result
                .message
                .as_deref()
                .map(|message| truncate_chars(message, MAX_LAST_RUN_MESSAGE_LENGTH));
            let written = sqlx::query(
                r#"UPDATE "DataCheck"
                   SET "lastRunAt" = $2, "lastRunStatus" = $3, "lastRunMessage" = $4,
                       "lastValue" = COALESCE($5::numeric, "lastValue"),
                       "updatedAt" = now(), "version" = COALESCE("version", 0) + 1
                   WHERE "_id" = $1"#,
            )
            .bind(check.id)
            .bind(ran_at)
            .bind(status)
            .bind(&message)
            .bind(value)
            .execute(&self.pool)
            .await;
            if let Err(error) = written {
                tracing::error!(
                    "Data Observability: could not record the result of dbt test {}: {error}",
                    result.unique_id
                );
                continue;
            }
            recorded.results += 1;
            recorded_ids.push(check.id);

            let Some((value, asset_id)) = value.zip(check.data_asset_id) else {
                continue;
            };
            let Some(table) = catalog.tables.get(&asset_id) else {
                continue;
            };
            recorded
                .metric_rows
                .push(build_check_metric_row(&CheckMetricValue {
                    project_id,
                    store_id: table.data_store_id,
                    store_name: &table.store_name,
                    store_kind: &table.store_kind,
                    table_id: asset_id,
                    schema_name: &table.schema_name,
                    table_name: &table.name,
                    check_id: check.id,
                    check_name: check.name.as_deref().unwrap_or(""),
                    check_type: DBT_TEST_CHECK_TYPE,
                    segment: None,
                    value,
                    collected_at: ran_at,
                    retention_days,
                }));
        }
        // dbt's verdict on each test, kept on its check for Checks' order (#6554).
        refresh_checks(&self.pool, &recorded_ids, Some(project_id)).await;
    }
}

#[cfg(test)]
mod host_log_session_tests {
    use super::*;

    #[test]
    fn android_session_follows_node_host_log_session_lifecycle() {
        let now = Utc::now();
        // Forward active transitions work: Requested -> AwaitingApproval -> Starting -> Collecting -> Ended
        let t1 =
            android_session_transition("Requested", "AwaitingApproval", 15, None, None, None, now);
        assert_eq!(t1.as_ref().map(|t| t.next_status), Some("AwaitingApproval"));
        assert!(t1.as_ref().is_some_and(|t| t.ended_at.is_none()));

        let t2 =
            android_session_transition("AwaitingApproval", "Starting", 15, None, None, None, now);
        assert_eq!(t2.as_ref().map(|t| t.next_status), Some("Starting"));

        let t3 = android_session_transition("Starting", "Collecting", 15, None, None, None, now);
        assert_eq!(t3.as_ref().map(|t| t.next_status), Some("Collecting"));
        assert!(t3.as_ref().is_some_and(|t| t.started_at == Some(now)));
        assert!(t3
            .as_ref()
            .is_some_and(|t| t.ends_at == Some(now + ChronoDuration::minutes(15))));

        let t4 = android_session_transition("Collecting", "Ended", 15, Some(now), None, None, now);
        assert_eq!(t4.as_ref().map(|t| t.next_status), Some("Ended"));
        assert_eq!(t4.as_ref().and_then(|t| t.ended_at), Some(now));

        // Direct forward jumps and all device-terminal states from any active state work
        assert_eq!(
            android_session_transition("Requested", "Collecting", 15, None, None, None, now)
                .map(|t| t.next_status),
            Some("Collecting")
        );
        for terminal in ["Declined", "Ended", "Expired", "Unavailable"] {
            for active in ["Requested", "AwaitingApproval", "Starting", "Collecting"] {
                assert_eq!(
                    android_session_transition(active, terminal, 15, None, None, None, now)
                        .map(|t| t.next_status),
                    Some(terminal),
                    "{active} -> {terminal} must be allowed"
                );
            }
        }

        // Legacy invalid values Active/Failed, Cancelled (operator-only), backwards, and post-terminal are refused
        assert!(
            android_session_transition("Requested", "Active", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Requested", "Failed", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Collecting", "Cancelled", 15, None, None, None, now)
                .is_none()
        );
        assert!(
            android_session_transition("Collecting", "Starting", 15, None, None, None, now)
                .is_none()
        );
        assert!(android_session_transition(
            "AwaitingApproval",
            "Requested",
            15,
            None,
            None,
            None,
            now
        )
        .is_none());
        assert!(
            android_session_transition("Ended", "Collecting", 15, None, None, None, now).is_none()
        );
        assert!(
            android_session_transition("Declined", "Ended", 15, None, None, None, now).is_none()
        );
    }
}
