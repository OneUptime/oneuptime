//! Production PostgreSQL and Valkey stores backing `ou-ingest`'s secondary
//! telemetry routes (`secondary.rs`):
//!
//! - [`CacheDedupStore`]: which deliveries of AWS Firehose and GCP Pub/Sub are stored, in the
//!   server's cache.
//! - [`PgSecondaryFeedStore`]: PostgreSQL persistence for OpenLineage
//!   (`DataPipeline`, `DataPipelineRun`, `DataAssetLineage`), dbt artifacts
//!   (`DataPipeline`, `DataPipelineRun`, `DataAsset.dbtNode`, `DataAssetLineage`,
//!   and each test of a watched table as a `DataCheck` with its results),
//!   Fivetran & Airbyte sync webhooks (`DataPipeline`, `DataPipelineRun`),
//!   OpAMP host collector management (`Host`, `HostCollectorConfig`), and
//!   Android agent log sessions (`Host`, `HostLogSession`).

use crate::android_log_sessions::{self, DeviceLogSessions};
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
use ou_cache::{DistributedLock, RenewableLockGuard, ServerCache};
use ou_db_pg::data_check_health::{refresh_checks, DataCheckHealth, DBT_TEST_CHECK_TYPE};
use ou_db_pg::data_store_kinds::DATA_OBSERVABILITY_KINDS;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{PgService, PgServiceConfig, RealtimeEventEmitter, SqlxPgExecutor};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

// ============================================================================
// 1. Which Deliveries Are Stored, in the Server's Cache
// ============================================================================

/// Default TTL for AWS Firehose request deduplication (1 hour).
pub const DEFAULT_FIREHOSE_DEDUP_TTL: Duration = Duration::from_secs(3600);
/// Default TTL for GCP Pub/Sub message deduplication (1 hour).
pub const DEFAULT_PUBSUB_DEDUP_TTL: Duration = Duration::from_secs(3600);

/// Key prefix for Firehose deduplication keys.
pub const FIREHOSE_DEDUP_KEY_PREFIX: &str = "firehose:dedup:";
/// Key prefix for GCP Pub/Sub deduplication keys.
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
    /// Where it is noted that the delivery `key` is stored.
    pub fn full_key(self, key: &str) -> String {
        let prefix = match self {
            Self::Firehose => FIREHOSE_DEDUP_KEY_PREFIX,
            Self::PubSub => PUBSUB_DEDUP_KEY_PREFIX,
        };
        format!("{prefix}{key}")
    }

    /// Where a request holds the delivery `key` while it stores it.
    pub fn claim_key(self, key: &str) -> String {
        format!("{}:storing", self.full_key(key))
    }

    /// How long it is remembered that a delivery is stored.
    fn remembered_for(self) -> Duration {
        match self {
            Self::Firehose => DEFAULT_FIREHOSE_DEDUP_TTL,
            Self::PubSub => DEFAULT_PUBSUB_DEDUP_TTL,
        }
    }
}

/// What is known of a delivery when it arrives.
pub(crate) enum DeliveryClaim {
    /// It is new: the request that asked stores it.
    New(NewDelivery),
    /// It is stored already.
    Stored,
    /// Another request stores it just now. That one may not get to the end, so this one is to
    /// be sent again.
    BeingStored,
}

/// Which deliveries are stored, and which are being stored, in the server's cache.
#[derive(Clone)]
pub struct CacheDedupStore {
    cache: Arc<dyn ServerCache>,
}

impl fmt::Debug for CacheDedupStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CacheDedupStore").finish_non_exhaustive()
    }
}

/// What is noted of a stored delivery.
const STORED: &str = "1";

/// How long a delivery stays held after the server that was storing it ended.
const HELD_FOR: Duration = Duration::from_secs(60);

impl CacheDedupStore {
    pub(crate) fn new(cache: Arc<dyn ServerCache>) -> Self {
        Self { cache }
    }

    /// Holds the delivery `key` for the request that asks, unless it is stored or being stored.
    /// Without the cache every delivery counts as new: one is better stored twice than never.
    pub(crate) async fn claim(&self, namespace: DedupNamespace, key: &str) -> DeliveryClaim {
        let lock: Arc<dyn DistributedLock> = self.cache.clone();
        let held = RenewableLockGuard::acquire(lock, &namespace.claim_key(key), HELD_FOR).await;
        // Read once it is held: who held it before may have stored it by now.
        let is_stored = self.is_stored(namespace, key).await;
        let held = match held {
            Ok(Some(held)) => Some(held),
            Ok(None) if is_stored => return DeliveryClaim::Stored,
            Ok(None) => return DeliveryClaim::BeingStored,
            Err(error) => {
                tracing::warn!(key, %error, "Could not tell whether a delivery is being stored");
                None
            }
        };
        let delivery = NewDelivery {
            cache: self.cache.clone(),
            namespace,
            key: key.to_string(),
            held,
        };
        if is_stored {
            delivery.end(false).await;
            return DeliveryClaim::Stored;
        }
        DeliveryClaim::New(delivery)
    }

    async fn is_stored(&self, namespace: DedupNamespace, key: &str) -> bool {
        match self.cache.get(&namespace.full_key(key)).await {
            Ok(noted) => noted.is_some(),
            Err(error) => {
                tracing::warn!(key, %error, "Could not tell whether a delivery was stored before");
                false
            }
        }
    }
}

/// A delivery that one request stores, and no other while this is held.
pub(crate) struct NewDelivery {
    cache: Arc<dyn ServerCache>,
    namespace: DedupNamespace,
    key: String,
    /// `None` when the cache could not hold it.
    held: Option<RenewableLockGuard>,
}

impl NewDelivery {
    /// Lets the delivery go. One that `is_stored` is remembered, and any other is new again.
    pub(crate) async fn end(mut self, is_stored: bool) {
        if is_stored {
            let key = self.namespace.full_key(&self.key);
            let for_how_long = self.namespace.remembered_for();
            if let Err(error) = self.cache.set(&key, STORED.to_string(), for_how_long).await {
                tracing::warn!(key, %error, "Could not note that a delivery is stored");
            }
        }
        if let Some(held) = self.held.take() {
            let_go(held).await;
        }
    }
}

impl Drop for NewDelivery {
    /// The request ended before its answer, as when its connection broke: whoever sent the
    /// delivery sends it again.
    fn drop(&mut self) {
        let Some(held) = self.held.take() else { return };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(let_go(held));
        }
    }
}

async fn let_go(held: RenewableLockGuard) {
    if let Err(error) = held.release().await {
        tracing::warn!(%error, "Could not let go of a delivery that is no longer being stored");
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
    /// Why the rest of the events was not recorded, when the database could not be asked: what
    /// is above is to be kept, and the sender told to send the request again.
    pub interrupted_by: Option<String>,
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

    /// One exchange with an Android device about its log sessions: writes down what became of
    /// those it has, and answers with those open for it.
    async fn exchange_android_log_sessions(
        &self,
        project_id: &str,
        request: &DeviceLogSessions,
    ) -> Result<Value, FeedStoreError>;
}

/// Maximum dataset labels retained on a `DataPipeline` or `DataPipelineRun` (`MAX_DATASETS_KEPT`).
const MAX_DATASETS_KEPT: usize = 50;
/// The most datasets of what one event reads, and of what it writes, that are matched with the
/// watched tables (`MAX_DATASETS_PER_EVENT`).
const MAX_DATASETS_PER_EVENT: usize = 200;
/// Maximum error message length stored on pipeline runs (`MAX_ERROR_LENGTH`).
const MAX_ERROR_LENGTH: usize = 2000;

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
    project_id: Uuid,
    job_namespace: String,
    job_name: String,
    run_count: i32,
    last_run_id: Option<String>,
    last_run_started_at: Option<DateTime<Utc>>,
    typical_run_duration_in_seconds: Option<i64>,
    expected_run_interval_in_seconds: Option<i64>,
    circuit_breaker_stopped_at: Option<DateTime<Utc>>,
    has_failed_last: bool,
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

/// Parses an external data-pipeline timestamp matching Node's `Date.parse` in UTC:
/// RFC 3339, RFC 2822, offset date-times with space separator or optional seconds, and
/// naive ISO date-times (`YYYY-MM-DD[T| ]HH:MM[:SS[.fff]]` or `YYYY-MM-DD`) treated as UTC.
pub fn parse_external_timestamp(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    // Normalize lowercase `t` separator in ISO strings (e.g. `2026-12-28t07:25:57.55`).
    let normalized: std::borrow::Cow<'_, str> =
        if trimmed.len() > 10 && trimmed.as_bytes()[10] == b't' {
            let mut s = trimmed.to_string();
            s.replace_range(10..11, "T");
            std::borrow::Cow::Owned(s)
        } else {
            std::borrow::Cow::Borrowed(trimmed)
        };
    let text = normalized.as_ref();
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f%#z",
        "%Y-%m-%dT%H:%M:%S%.f%#z",
        "%Y-%m-%d %H:%M%#z",
        "%Y-%m-%dT%H:%M%#z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(text, fmt) {
            return Some(dt.with_timezone(&Utc));
        }
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ] {
        if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(text, fmt) {
            return Some(naive.and_utc());
        }
    }
    if let Ok(date) = chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d") {
        return date.and_hms_opt(0, 0, 0).map(|naive| naive.and_utc());
    }
    None
}

/// Clamps an external producer timestamp to `[now - 30d, now + 5m]`, falling back to `now`
/// when absent, unparseable, or far off (`OpenLineageEvent.ts` & `SyncWebhooks.ts`).
fn clamp_event_time(raw: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    let parsed = raw
        .and_then(Value::as_str)
        .and_then(parse_external_timestamp);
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
    let dt = parse_external_timestamp(raw)?;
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
    ids.truncate(MAX_DATASETS_PER_EVENT);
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
#[derive(Clone)]
pub struct PgSecondaryFeedStore {
    pool: PgPool,
    /// Writes what a device says of its log sessions, so that a page that shows them follows.
    service: Arc<PgService>,
    /// Announces direct realtime updates (such as `HostLogSession` status transitions).
    realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>>,
    /// What a pipeline recorded for the first time is handed to: its project's owner rules.
    first_seen: Option<Arc<dyn DataPipelineFirstSeen>>,
}

impl fmt::Debug for PgSecondaryFeedStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgSecondaryFeedStore")
            .field("pool", &self.pool)
            .field("service", &self.service)
            .field("has_realtime_emitter", &self.realtime_emitter.is_some())
            .field("first_seen", &self.first_seen)
            .finish()
    }
}

impl PgSecondaryFeedStore {
    /// Creates a new PostgreSQL secondary feed store.
    pub fn new(pool: PgPool) -> Self {
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        );
        Self {
            pool,
            service: Arc::new(service),
            realtime_emitter: None,
            first_seen: None,
        }
    }

    /// The same, writing through `service`: the app's own, whose writes reach open pages,
    /// workflows and the audit log.
    pub fn with_database_service(mut self, service: Arc<PgService>) -> Self {
        self.service = service;
        self
    }

    /// The same, announcing direct realtime updates (e.g. `HostLogSession` updates) through
    /// `realtime_emitter`.
    pub fn with_realtime_emitter(
        mut self,
        realtime_emitter: Arc<dyn RealtimeEventEmitter>,
    ) -> Self {
        self.realtime_emitter = Some(realtime_emitter);
        self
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

mod openlineage;
mod pg_feeds;
mod pg_pipelines;

use openlineage::{is_refused_for_good, OpenLineageFeed};
use pg_pipelines::*;

#[cfg(test)]
mod timestamp_tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    #[test]
    fn parse_external_timestamp_accepts_node_date_parse_formats() {
        let expected_sec = Utc.with_ymd_and_hms(2026, 12, 28, 7, 25, 57).single();
        let expected_min = Utc.with_ymd_and_hms(2026, 12, 28, 7, 25, 0).single();
        let expected_day = Utc.with_ymd_and_hms(2026, 12, 28, 0, 0, 0).single();

        // RFC 3339 with Z and numeric offset
        assert_eq!(
            parse_external_timestamp("2026-12-28T07:25:57Z"),
            expected_sec
        );
        assert_eq!(
            parse_external_timestamp("2026-12-28T09:25:57+02:00"),
            expected_sec
        );
        // Naive ISO without timezone (Python datetime.isoformat(), treated as UTC)
        let frac = parse_external_timestamp("2026-12-28T07:25:57.55");
        assert_eq!(
            frac.map(|dt| dt.timestamp_millis()),
            expected_sec.map(|dt| dt.timestamp_millis() + 550)
        );
        assert_eq!(
            parse_external_timestamp("2026-12-28t07:25:57"),
            expected_sec
        );
        // Space separator and minutes-only
        assert_eq!(
            parse_external_timestamp("2026-12-28 07:25:57"),
            expected_sec
        );
        assert_eq!(parse_external_timestamp("2026-12-28T07:25"), expected_min);
        assert_eq!(parse_external_timestamp("2026-12-28 07:25"), expected_min);
        // Date only
        assert_eq!(parse_external_timestamp("2026-12-28"), expected_day);
        // RFC 2822
        assert_eq!(
            parse_external_timestamp("Mon, 28 Dec 2026 07:25:57 +0000"),
            expected_sec
        );
        // Blank / unreadable
        assert_eq!(parse_external_timestamp(""), None);
        assert_eq!(parse_external_timestamp("not-a-date"), None);

        // clamp_event_time and read_openlineage_scheduled_at accept naive ISO timestamps
        let now = Utc.with_ymd_and_hms(2026, 12, 28, 12, 0, 0).single();
        if let (Some(now), Some(expected)) = (now, expected_sec) {
            let clamped = clamp_event_time(Some(&json!("2026-12-28T07:25:57")), now);
            assert_eq!(clamped, expected);
            let facets = json!({
                "nominalTime": { "nominalStartTime": "2026-12-28 07:20:57" }
            });
            let scheduled = read_openlineage_scheduled_at(facets.as_object(), expected);
            assert_eq!(
                scheduled,
                Utc.with_ymd_and_hms(2026, 12, 28, 7, 20, 57).single()
            );
        }
    }
}
