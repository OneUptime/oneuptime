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
                ou_runtime::requests::spawn_on(&runtime, first_seen);
            }
            Err(_) => first_seen.await,
        }
    }

    /// Returns a reference to the PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

mod pg_feeds;
mod pg_pipelines;

use pg_pipelines::*;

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
