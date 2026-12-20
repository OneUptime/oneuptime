//! Axum OTLP/HTTP Ingest Router (`otlp_http.rs`).
//!
//! Mounts `/otlp/v1/{traces,metrics,logs,profiles}` and `/otlp/v1/validate`
//! under BOTH `/` and `/telemetry` prefixes, executing:
//! - `TelemetryIngestionDisabled` short-circuit (`200 {}`)
//! - Exact 12-step `OtelRequestMiddleware` auth/policy/RPM/shedding/body/budget gate
//! - Streaming Content-Encoding decompression + wire/decompressed size caps
//! - Protobuf + JSON decoding -> Drop -> Fail-Closed Scrub -> Pipelines + LLM Pricing
//!   -> Correlation -> Pre-Scrub Exception Fingerprinting -> Bounded WAL Writer
//! - Exact HTTP responses (`200`, `400`, `401`, `402`, `403`, `413`, `415`, `422`,
//!   `429`, `503` + `Retry-After: 5`).

use crate::apple_crash_register::{pair_or_record, RegisteredAppleCrash};
use crate::apple_symbolication::{AppleSymbolTableSource, PgAppleSymbolTables};
use crate::auth::{
    authorize_before_body, authorize_budget_after_body, evaluate_validate_endpoint,
    format_refusal_response, is_protobuf_request, AuthorizedIngest, BatchCount, BudgetSignal,
    IngestionBudgetGate, KeyLookup, QueueShedder, RpmRateLimiter, TelemetryIngestSurface,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
};
use crate::batch_meter::BatchMeter;
use crate::container_stats_percent_unit::stored_unit;
use crate::correlation::{
    extract_resource_entity_keys, key_for_database_endpoint, key_for_database_server_row,
    DatabaseCallEntityKeys, EntityType, MessagingEntityKeys, OpenStackTraceEntityKeys,
};
use crate::database_engine_readings::EngineReadingsBatch;
use crate::decode_budget::{
    self, estimate_actual_decode_bytes, estimate_initial_decode_bytes,
    DEFAULT_DECODE_BUDGET_TIMEOUT,
};
use crate::decompress::{
    check_content_length_header, decompress_payload_with_limit, parse_content_encoding,
    ContentEncoding, DecompressError, MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_OTLP_REQUEST_BYTES,
    MAX_ZSTD_WINDOW_BYTES, SUPPORTED_CONTENT_ENCODINGS,
};
use crate::discovery::cloud_apps::CloudAppChange;
use crate::discovery::cloud_monitored::MonitoredResources;
use crate::discovery::probe_read::LeftOutData;
use crate::discovery::Batch;
use crate::drop_filter_drops::{self, DropFilterSignal};
use crate::entity_registry::{extract_registry_entities, reconcile_entities_in_pg};
use crate::exception::{
    extract_exceptions_with_fingerprints_from_span, finish_log_exception, log_crash_signature,
    mark_crash_repeat, read_log_exception_contents, scrub_changed_record,
    symbolicate_log_exception, ExceptionContent, LogRecordReadings, OccurrenceFingerprints,
};
use crate::exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
};
use crate::host_readings::{
    run_batch_host_enrichment, scan_host_infra_stats_from_metrics, HostHeartbeats,
};
use crate::ingest_refusals::count_switched_off;
use crate::inventory::openstack::events::{EventBuffer, EventRecorder};
use crate::inventory::snapshot_throttle::SnapshotThrottle;
use crate::inventory::{self, LogInventoryBatch, MetricInventoryBatch};
use crate::metric_catalog::MetricTypeEntry;
use crate::openstack_log_defaults;
use crate::otlp_codec::{
    decode_logs_json, decode_logs_protobuf, decode_metrics_json, decode_metrics_protobuf,
    decode_profiles_json, decode_profiles_protobuf, decode_traces_json, decode_traces_protobuf,
    format_retention_date, log_record_to_row, metric_to_rows, profile_to_rows, span_to_row,
    CodecError, InstrumentationScope, OtlpLogRecord, OtlpLogsRequest, OtlpMetricData,
    OtlpMetricsRequest, OtlpProfilesRequest, OtlpResource, OtlpTracesRequest, ResourceMetrics,
    RowMaterializeContext, TABLE_CHANGE_EVENT_V1, TABLE_EXCEPTION_V3, TABLE_LOG_V3,
    TABLE_METRIC_V3, TABLE_PROFILE_SAMPLE_V3, TABLE_PROFILE_STACK_V1, TABLE_PROFILE_V3,
    TABLE_SCRUB_RULE_VALUE_COUNT_V1, TABLE_SPAN_V3,
};
use crate::pipelines::{
    is_reserved_metric_name, with_own_phone_and_ssn_patterns, CompiledDropFilter, DropFilterRule,
    LlmModelPrice, LogDropFilterService, LogPipeline, LogPipelineService, LogScrubRuleService,
    MetricPipelineRule, MetricPipelineRuleService, ScrubRuleStore, ScrubRulesUnreadableError,
    ScrubSidecars, TraceDropFilterService, TracePipeline, TracePipelineService,
    TraceScrubRuleService,
};
use crate::service_resolution::{
    log_severity_retention_bucket, resolve_telemetry_retention_days, service_name_header,
    span_status_retention_bucket, NonServiceResourceKind, RequestFiling, ResolvedPrimaryEntity,
    ServiceResolutionError, TelemetryPillar, TelemetryServiceResolver, RUM_APPLICATION_ENTITY_TYPE,
    SERVICE_ENTITY_TYPE,
};
use crate::span_repair::apply_span_repairs;
use crate::special_logs::{
    apply_special_log_parsers, is_openstack_log_record, K8sSnapshotDedupCache,
};
use crate::wal_writer::{WalBatchWriter, WalWriterError};
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_db_ch::change_events::{build_change_event_db_row, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS};
use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
use ou_runtime::ingest_metrics::{
    ingest_metrics_middleware, route_ending, IngestRoutes, IngestionSwitchedOff,
};
use parking_lot::Mutex;
use serde::Serialize;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use thiserror::Error;

static LOG_EXCEPTION_EXTRACTION_ENABLED: AtomicBool = AtomicBool::new(true);

/// Configures whether OTLP log ingestion extracts structured exceptions from error logs
/// (`TELEMETRY_LOG_EXCEPTION_EXTRACTION_ENABLED`, default `true`).
pub fn set_log_exception_extraction_enabled(enabled: bool) {
    LOG_EXCEPTION_EXTRACTION_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns whether OTLP log exception extraction is currently enabled.
pub fn is_log_exception_extraction_enabled() -> bool {
    LOG_EXCEPTION_EXTRACTION_ENABLED.load(Ordering::Relaxed)
}

fn k8s_snapshot_dedup_cache() -> &'static K8sSnapshotDedupCache {
    static CACHE: OnceLock<K8sSnapshotDedupCache> = OnceLock::new();
    CACHE.get_or_init(K8sSnapshotDedupCache::new)
}

/// When the inventories saw what a log record says: the record's own time, else when it
/// arrived. Never its observed time: the agents' snapshots send only that, off the
/// agent's clock, while the stale sweeps measure by the server's (Node's
/// `inventorySeenAt`).
fn inventory_seen_at(rec: &OtlpLogRecord, now: DateTime<Utc>) -> DateTime<Utc> {
    if rec.time_unix_nano == 0 {
        return now;
    }
    i64::try_from(rec.time_unix_nano)
        .ok()
        .map(DateTime::<Utc>::from_timestamp_nanos)
        .unwrap_or(now)
}

/// Retry-After seconds returned on `503 Service Unavailable` (fail-closed scrub or WAL full).
pub const SERVICE_UNAVAILABLE_RETRY_AFTER_SECS: u64 = 5;

/// Per-project pipeline configuration bundle loaded during ingestion.
#[derive(Debug, Clone, Default)]
pub struct ProjectPipelineConfig {
    /// Log drop filters.
    pub log_drop_filters: Vec<DropFilterRule>,
    /// Trace drop filters.
    pub trace_drop_filters: Vec<DropFilterRule>,
    /// Whether Security Events reads this project's logs (protects security lines from default OpenStack drop filters).
    pub security_events_reads_logs: bool,
    /// Ordered log pipelines.
    pub log_pipelines: Vec<LogPipeline>,
    /// Ordered trace pipelines.
    pub trace_pipelines: Vec<TracePipeline>,
    /// Metric pipeline rules (service-scoped + project-wide).
    pub metric_rules: Vec<MetricPipelineRule>,
    /// Project custom LLM model price overrides.
    pub llm_price_overrides: Vec<LlmModelPrice>,
    /// Retention days for ClickHouse TTL (defaults to 15 when `<= 0`).
    pub retention_days: i64,
    /// Project-level per-pillar / per-severity / per-status retention overrides
    /// (`Project.telemetryRetentionConfig`).
    pub project_retention_config: Option<serde_json::Value>,
    /// Project-level maximum retention cap (`Project.maxTelemetryRetentionInDays`).
    pub max_retention_days: Option<i64>,
}

/// Provider of per-project pipeline configurations.
#[async_trait::async_trait]
pub trait PipelineConfigProvider: Send + Sync {
    /// The configuration `signal`'s batches of `project_id` are ingested
    /// with: none of a kind that cannot be read, as on Node.
    async fn get_project_config(
        &self,
        project_id: &str,
        signal: BudgetSignal,
    ) -> ProjectPipelineConfig;
}

/// In-memory `PipelineConfigProvider` for tests and local wiring.
#[derive(Debug, Default)]
pub struct InMemoryPipelineConfigProvider {
    configs: Mutex<HashMap<String, ProjectPipelineConfig>>,
}

impl InMemoryPipelineConfigProvider {
    /// Creates an empty provider.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the pipeline configuration for `project_id`.
    pub fn set_config(&self, project_id: impl Into<String>, config: ProjectPipelineConfig) {
        self.configs.lock().insert(project_id.into(), config);
    }
}

#[async_trait::async_trait]
impl PipelineConfigProvider for InMemoryPipelineConfigProvider {
    async fn get_project_config(
        &self,
        project_id: &str,
        _signal: BudgetSignal,
    ) -> ProjectPipelineConfig {
        self.configs
            .lock()
            .get(project_id)
            .cloned()
            .unwrap_or_else(|| ProjectPipelineConfig {
                retention_days: 15,
                ..ProjectPipelineConfig::default()
            })
    }
}

/// Processing errors raised after admission while decoding, scrubbing, or buffering telemetry.
#[derive(Debug, Error)]
pub enum IngestProcessError {
    /// Malformed OTLP protobuf or JSON payload -> HTTP 400 / gRPC INVALID_ARGUMENT.
    #[error("invalid OTLP payload: {0}")]
    Decode(#[from] CodecError),
    /// Fail-closed scrub rule unavailability -> HTTP 503 + Retry-After: 5 / gRPC UNAVAILABLE.
    #[error("{0}")]
    ScrubUnavailable(#[from] ScrubRulesUnreadableError),
    /// Bounded WAL / memory backpressure -> HTTP 503/429 + Retry-After: 5 / gRPC UNAVAILABLE.
    #[error("{0}")]
    Wal(#[from] WalWriterError),
    /// A resource's service could not be found or created -> HTTP 503 + Retry-After: 5 /
    /// gRPC UNAVAILABLE: nothing is written, so a retry loses nothing.
    #[error("{0}")]
    ServiceUnresolved(#[from] ServiceResolutionError),
}

/// What an ingest answers when it could not file a resource under its service.
pub const SERVICE_UNRESOLVED_MESSAGE: &str =
    "Telemetry ingest temporarily unavailable. Please retry.";

/// Shared OTLP ingestion service used by both `otlp_http` and `otlp_grpc`.
pub struct OtlpIngestService {
    /// Global ingestion disable switch.
    pub switch: Arc<TelemetryIngestionSwitch>,
    /// Secret-key lookup store.
    pub key_lookup: Arc<dyn KeyLookup>,
    /// Per-key RPM rate limiter.
    pub rpm_limiter: Arc<dyn RpmRateLimiter>,
    /// In-memory queue shedder.
    pub shedder: Arc<dyn QueueShedder>,
    /// 3-tier ingestion budget gate.
    pub budget_gate: Arc<dyn IngestionBudgetGate>,
    /// Fail-closed scrub rule store.
    pub scrub_store: Arc<dyn ScrubRuleStore>,
    /// Per-project pipeline configuration provider.
    pub pipeline_config: Arc<dyn PipelineConfigProvider>,
    /// Local-disk WAL batch writer.
    pub wal_writer: Arc<WalBatchWriter>,
    /// Installation encryption secret for keyed exception fingerprints & scrub hash tokens.
    pub encryption_secret: String,
    /// Wire request body cap (defaults to `MAX_OTLP_REQUEST_BYTES` = 50 MiB).
    pub max_wire_bytes: usize,
    /// Decompressed body cap (defaults to `MAX_DECOMPRESSED_OTLP_BODY_BYTES` = 64 MiB).
    pub max_decompressed_bytes: usize,
    /// Finds or creates the `Service` row each resource's telemetry is filed under.
    pub service_resolver: Arc<TelemetryServiceResolver>,
}

impl std::fmt::Debug for OtlpIngestService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OtlpIngestService")
            .field("disabled", &self.switch.is_disabled())
            .field("max_wire_bytes", &self.max_wire_bytes)
            .field("max_decompressed_bytes", &self.max_decompressed_bytes)
            .field("wal_writer", &self.wal_writer)
            .finish()
    }
}

/// Summary counts of rows persisted by one ingest call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IngestResultStats {
    /// Rows accepted into WAL for the primary signal table.
    pub accepted_rows: usize,
    /// Rows dropped by drop filters or metric rules.
    pub dropped_rows: usize,
    /// Exception rows extracted and written.
    pub exception_rows: usize,
}

/// Counts the records a batch of `signal` stored (Node's `telemetry.ingest.records`, the rows
/// each `Otel*IngestService` processed): the rows kept, once drop filters had their say.
fn count_records(signal: BudgetSignal, stored: &Result<IngestResultStats, IngestProcessError>) {
    if let Ok(stats) = stored {
        if stats.accepted_rows > 0 {
            telemetry_ingest::RECORDS.add(
                stats.accepted_rows as f64,
                &[("telemetry.signal", signal.slug())],
            );
        }
    }
}

/// Counts a payload of `signal` decoded: its size once decompressed (Node's
/// `telemetry.ingest.decoded.bytes` and `.size`, recorded as each OTLP job was decoded).
fn count_decoded(signal: BudgetSignal, bytes: usize) {
    let attributes = [("telemetry.signal", signal.slug())];
    telemetry_ingest::DECODED_BYTES.add(bytes as f64, &attributes);
    telemetry_ingest::DECODED_SIZE.record(bytes as f64, &attributes);
}

/// Counts one record a project's drop filter discarded, by the filter and its action, and adds
/// it to the filter's own row for its page (Node's `DropFilterDropRecorder`).
pub(crate) fn count_dropped(
    signal: DropFilterSignal,
    project_id: &str,
    filter: &CompiledDropFilter,
) {
    telemetry_ingest::DROPPED_COUNT.add(
        1.0,
        &[
            ("telemetry.signal", signal.slug()),
            ("oneuptime.drop_filter.action", filter.rule.action.as_str()),
            ("oneuptime.project.id", project_id),
            ("oneuptime.drop_filter.id", filter.rule.id.as_str()),
        ],
    );
    drop_filter_drops::record(signal, &filter.rule.id);
}

/// Adds what a batch says of a metric to the catalogue: what was said of it first stays.
fn catalogue(catalog: &mut HashMap<String, MetricTypeEntry>, said: MetricTypeEntry) {
    let Some(kept) = catalog.get_mut(&said.name) else {
        catalog.insert(said.name.clone(), said);
        return;
    };
    kept.description = kept.description.take().or(said.description);
    kept.unit = kept.unit.take().or(said.unit);
    kept.is_monotonic = kept.is_monotonic.or(said.is_monotonic);
    kept.aggregation_temporality = kept
        .aggregation_temporality
        .take()
        .or(said.aggregation_temporality);
    for service_id in said.service_ids {
        if !kept.service_ids.contains(&service_id) {
            kept.service_ids.push(service_id);
        }
    }
}

/// How many points a metric holds.
fn metric_point_count(data: &OtlpMetricData) -> usize {
    match data {
        OtlpMetricData::Gauge(points) => points.len(),
        OtlpMetricData::Sum { data_points, .. } => data_points.len(),
        OtlpMetricData::Histogram { data_points, .. } => data_points.len(),
        OtlpMetricData::ExponentialHistogram { data_points, .. } => data_points.len(),
        OtlpMetricData::Summary(points) => points.len(),
        OtlpMetricData::Empty => 0,
    }
}

fn push_ndjson_batch<T: Serialize>(
    batches: &mut Vec<(String, Vec<u8>, usize)>,
    table: &str,
    rows: &[T],
) -> Result<(), WalWriterError> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut buf = Vec::with_capacity(rows.len().saturating_mul(128));
    for row in rows {
        serde_json::to_writer(&mut buf, row)?;
        buf.push(b'\n');
    }
    batches.push((table.to_string(), buf, rows.len()));
    Ok(())
}

/// The names of a resource's scopes, those that have one.
fn scope_names<'a>(
    scopes: impl Iterator<Item = &'a Option<InstrumentationScope>> + 'a,
) -> impl Iterator<Item = &'a str> + 'a {
    scopes
        .filter_map(Option::as_ref)
        .map(|scope| scope.name.as_str())
        .filter(|name| !name.is_empty())
}

fn resource_attr_map(
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Some(res) = resource {
        for kv in &res.attributes {
            map.insert(kv.key.clone(), kv.value.to_attr_string());
        }
    }
    if let Some(pinned) = pinned_service.map(str::trim).filter(|s| !s.is_empty()) {
        map.insert("service.name".to_string(), pinned.to_string());
    }
    map
}

/// What the rows of a vCenter object's swap rates are made with: its resource and their
/// context (Node's `VMwareSwapRateRowContext`).
#[derive(Debug, Clone)]
struct SwapRateRows {
    resource: Option<OtlpResource>,
    ctx: RowMaterializeContext,
}

impl OtlpIngestService {
    /// What the rows of `resource` are materialized with: its entity keys, the entity
    /// they are filed under, and its resolved retention overrides.
    async fn row_context(
        &self,
        project_id: &str,
        resource: Option<&OtlpResource>,
        filing: &RequestFiling<'_>,
        batch: Batch,
        cfg: &ProjectPipelineConfig,
        now: DateTime<Utc>,
    ) -> Result<(RowMaterializeContext, ResolvedPrimaryEntity), IngestProcessError> {
        let res_map = resource_attr_map(resource, filing.pinned_service_name);
        let (mut entity_keys, mut scalar_entity_keys) =
            extract_resource_entity_keys(project_id, &res_map);
        let attributes = resource.map_or(&[][..], |r| r.attributes.as_slice());
        let resolved = self
            .service_resolver
            .resolve_primary_entity(project_id, attributes, filing, batch)
            .await?;
        let resource_stamps = self
            .service_resolver
            .resolve_resource_stamps(attributes, &resolved)
            .await;
        // A database's own telemetry carries the host.name of the machine its collector runs
        // on, which is not what it describes: that host is none of its entities. Its rows
        // belong to its endpoint (until a row owns it, for the row that will) and to its row.
        let describes_database = resolved.describes_database();
        if describes_database {
            let host_key = std::mem::take(&mut scalar_entity_keys.host_entity_key);
            if !host_key.is_empty() {
                entity_keys.retain(|key| *key != host_key);
            }
        }
        if let Some(endpoint) = resolved.database_endpoint_for_entity_key() {
            let key = key_for_database_endpoint(
                project_id,
                &endpoint.host,
                endpoint.port,
                endpoint.kubernetes_cluster_name.as_deref(),
            );
            if !entity_keys.contains(&key) {
                entity_keys.push(key);
            }
        }
        if let Some(database_id) = resolved.database_id() {
            let key = key_for_database_server_row(project_id, database_id);
            if !entity_keys.contains(&key) {
                entity_keys.push(key);
            }
        }

        if let Some(environment_id) = resolved
            .infra_ids
            .get(&NonServiceResourceKind::CloudResource)
        {
            let change = self
                .service_resolver
                .keep_cloud_app(project_id, environment_id, attributes, batch.signal, now)
                .await;
            if let Some(change) = change {
                self.record_cloud_app_change(project_id, &change, now).await;
            }
        }

        // Fenced EntityRegistry reconciliation (`#14440` Finding 3): registers promoted
        // OTel entities in `"InventoryItem"` (`source = 'discovered'`) and co-occurrence
        // edges in `"InventoryItemRelationship"`, once per entity set per 5-minute window.
        if let Some(pool) = self.service_resolver.pg_pool() {
            let mut registry_entities = extract_registry_entities(
                project_id,
                &res_map,
                attributes,
                resolved.entity.entity_type,
                &resolved.entity.id,
                &resource_stamps,
            );
            // Nor is the collector's machine minted into the inventory from a database's rows.
            if describes_database {
                registry_entities.retain(|entity| entity.entity_type != EntityType::Host);
            }
            if !registry_entities.is_empty() {
                let mut sig_parts: Vec<String> = registry_entities
                    .iter()
                    .map(|e| {
                        if e.link_only {
                            format!("L:{}:{}", e.entity_type.as_str(), e.entity_key)
                        } else {
                            e.entity_key.clone()
                        }
                    })
                    .collect();
                sig_parts.sort();
                let sig = sig_parts.join(",");
                if self
                    .service_resolver
                    .claim_entity_registry_fence(project_id, &sig)
                    .await
                {
                    reconcile_entities_in_pg(pool, project_id, &registry_entities, attributes, now)
                        .await;
                }
            }
        }
        let retention_days = resolve_telemetry_retention_days(
            batch.signal,
            None,
            resolved.telemetry_retention_config.as_ref(),
            resolved.retain_telemetry_data_for_days,
            cfg.project_retention_config.as_ref(),
            (cfg.retention_days > 0).then_some(cfg.retention_days),
            cfg.max_retention_days,
        );
        Ok((
            RowMaterializeContext {
                project_id: project_id.to_string(),
                primary_entity_id: resolved.entity.id.clone(),
                primary_entity_type: resolved.entity.entity_type.to_string(),
                entity_keys,
                scalar_entity_keys,
                resource_stamps,
                retention_days,
                now,
            },
            resolved,
        ))
    }

    /// Tells of an app's deploy or rollback: a change of the project, and a line in its
    /// environment's feed (`CloudAppChangeRecorder.record`). Never fails: a failure is logged.
    async fn record_cloud_app_change(
        &self,
        project_id: &str,
        change: &CloudAppChange,
        now: DateTime<Utc>,
    ) {
        let row = build_change_event_db_row(
            &change.entry(),
            project_id,
            None,
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
            None,
            now,
        );
        let mut batches = Vec::new();
        let stored = match push_ndjson_batch(&mut batches, TABLE_CHANGE_EVENT_V1, &[row]) {
            Ok(()) => self
                .wal_writer
                .commit_request_batches_for_project(project_id, batches)
                .await
                .map_err(IngestProcessError::from),
            Err(err) => Err(IngestProcessError::from(err)),
        };
        if let Err(err) = stored {
            tracing::warn!(
                "Could not record that app {} went to revision {}: {err}",
                change.app_id,
                change.revision
            );
        }
        if let Some(pool) = self.service_resolver.pg_pool() {
            let written = change
                .write_feed_line(pool, project_id, self.service_resolver.dashboard_url())
                .await;
            if let Err(err) = written {
                tracing::warn!(
                    "Could not write in its environment's feed that app {} went to revision {}: {err}",
                    change.app_id,
                    change.revision
                );
            }
        }
    }

    /// The meter of the batch `authorized` sent of `signal`.
    async fn meter(&self, authorized: &AuthorizedIngest, signal: BudgetSignal) -> BatchMeter<'_> {
        BatchMeter::for_batch(
            self.budget_gate.as_ref(),
            &authorized.policy.project_id,
            signal,
            &authorized.counted,
        )
        .await
    }

    /// Processes and durably commits a typed [`OtlpLogsRequest`] through the full
    /// special-log parser -> drop filter -> fail-closed scrub -> pipeline -> exception
    /// -> WAL stack (shared by `/otlp/v1/logs`, gRPC, and secondary log protocols).
    pub async fn ingest_typed_logs(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpLogsRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let mut meter = self.meter(authorized, BudgetSignal::Logs).await;
        let stored = self
            .store_logs(authorized, req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Logs, &stored);
        stored
    }

    async fn store_logs(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpLogsRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Logs)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let mut sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        // Fail-closed: load scrub rules BEFORE accepting any log rows.
        let scrub_rules =
            LogScrubRuleService::load_compiled(self.scrub_store.as_ref(), project_id).await?;
        // The rules as they read before #11030, for the exceptions they split then.
        let earlier_rules = with_own_phone_and_ssn_patterns(&scrub_rules);
        let drop_filters = LogDropFilterService::compile(
            cfg.log_drop_filters.clone(),
            cfg.security_events_reads_logs,
        );
        let extract_exceptions = is_log_exception_extraction_enabled();
        let snapshot_dedup = k8s_snapshot_dedup_cache();
        let mut log_inventory = LogInventoryBatch::new();
        let mut openstack_events = EventBuffer::new();
        // Whether a record of the batch is an OpenStack service's, which gives the project its
        // OpenStack log defaults (`holdsOpenStackRecords`).
        let mut holds_openstack_records = false;

        let mut log_rows = Vec::new();
        let mut exc_pairs: Vec<(crate::otlp_codec::ExceptionItemV3, OccurrenceFingerprints)> =
            Vec::new();
        let mut exc_stored_only: Vec<Vec<String>> = Vec::new();

        for rl in &req.resource_logs {
            let batch = Batch::of(TelemetryPillar::Logs)
                .with_scopes(scope_names(rl.scope_logs.iter().map(|sl| &sl.scope)));
            let (ctx, resolved) = self
                .row_context(project_id, rl.resource.as_ref(), &filing, batch, &cfg, now)
                .await?;
            let records = rl.scope_logs.iter().map(|sl| sl.log_records.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };
            let openstack_cloud = resolved
                .infra_ids
                .get(&NonServiceResourceKind::OpenStackCloud)
                .cloned();

            for sl in &rl.scope_logs {
                for rec in &sl.log_records {
                    let mut row =
                        log_record_to_row(rec, rl.resource.as_ref(), sl.scope.as_ref(), &ctx);

                    holds_openstack_records |= is_openstack_log_record(&row.attributes);
                    // Special log parsers (K8s Events, OpenShift status, Proxmox notifications,
                    // OpenStack logs + mandatory secret scrubbing, MetricKit, K8s object trim)
                    // run BEFORE drop filters, scrub rules, and pipelines (Node parity).
                    let openstack_event =
                        apply_special_log_parsers(&mut row, rec.time_unix_nano > 0);

                    // The inventories read every record an agent's snapshot sends, before
                    // the unchanged-snapshot skip and the drop filters (Node's inventory
                    // hooks ran before them), so an object only seen again stays seen.
                    if let Some(body) = row.body.as_deref() {
                        let seen_at = inventory_seen_at(rec, now);
                        log_inventory.observe_log(
                            &resolved.infra_ids,
                            &row.attributes,
                            body,
                            seen_at,
                        );
                    }

                    if let Some(body) = row.body.as_deref() {
                        if snapshot_dedup.should_skip_unchanged(project_id, &row.attributes, body) {
                            stats.dropped_rows += 1;
                            continue;
                        }
                    }

                    if let Some(filter) =
                        LogDropFilterService::dropping_filter(&row, &drop_filters, rand::random)
                    {
                        stats.dropped_rows += 1;
                        count_dropped(DropFilterSignal::Logs, project_id, filter);
                        continue;
                    }
                    // What an OpenStack notification the filters kept says happened, for its
                    // cloud's feed, change events and parts (`bufferOpenStackEvent`).
                    if let (Some(cloud_id), Some(event)) =
                        (openstack_cloud.as_deref(), openstack_event)
                    {
                        let at = i64::try_from(row.time_unix_nano)
                            .map(DateTime::<Utc>::from_timestamp_nanos)
                            .unwrap_or(now);
                        openstack_events.push(cloud_id, &row.attributes, event, at);
                    }
                    let pre_scrub = row.clone();
                    LogScrubRuleService::scrub_log(
                        &mut row,
                        &scrub_rules,
                        &self.encryption_secret,
                        now,
                        &mut sidecars,
                    );
                    // Whether the rules changed it, read before the pipelines.
                    let scrub_changed = scrub_changed_record(&pre_scrub, &row);
                    LogPipelineService::process_log(&mut row, &cfg.log_pipelines);
                    let severity_bucket =
                        log_severity_retention_bucket(&row.severity_text, row.severity_number);
                    let row_retention = resolve_telemetry_retention_days(
                        TelemetryPillar::Logs,
                        Some(severity_bucket),
                        resolved.telemetry_retention_config.as_ref(),
                        resolved.retain_telemetry_data_for_days,
                        cfg.project_retention_config.as_ref(),
                        (cfg.retention_days > 0).then_some(cfg.retention_days),
                        cfg.max_retention_days,
                    );
                    if row_retention != ctx.retention_days {
                        row.retention_date = format_retention_date(now, row_retention);
                    }
                    if extract_exceptions {
                        if let Some(mut contents) =
                            read_log_exception_contents(&LogRecordReadings {
                                arrived: &pre_scrub,
                                scrub_changed,
                                stored: &row,
                                pipelines: &cfg.log_pipelines,
                                earlier_rules: earlier_rules.as_deref(),
                                encryption_secret: &self.encryption_secret,
                                now,
                            })
                        {
                            // An iOS app's crash or hang is named by its dSYMs before it is
                            // grouped (#9922).
                            if contents.is_mobile_app_fault {
                                if let Some(pool) = self.service_resolver.pg_pool() {
                                    let source: Arc<dyn AppleSymbolTableSource> =
                                        Arc::new(PgAppleSymbolTables::new(pool.clone()));
                                    contents = symbolicate_log_exception(
                                        contents,
                                        source,
                                        &row.project_id,
                                    )
                                    .await;
                                }
                            }
                            let (mut exc, mut fps, mut stored_only) = finish_log_exception(
                                contents,
                                &row,
                                &self.encryption_secret,
                                now,
                                row_retention,
                            );
                            // One iOS crash, two reports (#9923): KSCrash's and MetricKit's of
                            // the same crash on the same install. The second is kept under the
                            // first one's exception, named as a repeat of it, and counted nowhere.
                            let crashed = ExceptionContent {
                                exception_type: exc.exception_type.clone().unwrap_or_default(),
                                message: exc.message.clone().unwrap_or_default(),
                                stack_trace: exc.stack_trace.clone().unwrap_or_default(),
                            };
                            if let Some(signature) = log_crash_signature(&row, &crashed) {
                                let occurrence = RegisteredAppleCrash {
                                    occurrence_id: exc.id.clone(),
                                    fingerprint: fps.fingerprint_v1.clone(),
                                    fingerprint_v2: fps.primary_fingerprint.clone(),
                                    fingerprint_candidates: Some(fps.candidates.clone()),
                                    signature: signature.clone(),
                                    paired_with: None,
                                    recorded_at: now.timestamp_millis(),
                                };
                                if let Some(first) = pair_or_record(
                                    &row.project_id,
                                    &row.primary_entity_id,
                                    &signature,
                                    occurrence,
                                    now.timestamp_millis(),
                                )
                                .await
                                {
                                    mark_crash_repeat(&mut exc, &mut fps, &mut stored_only, &first);
                                }
                            }
                            meter.record_row(metered, None, &exc);
                            exc_pairs.push((exc, fps));
                            exc_stored_only.push(stored_only);
                        }
                    }
                    meter.record_row(metered, None, &row);
                    log_rows.push(row);
                }
            }
        }

        let exc_payloads = if let Some(pool) = self.service_resolver.pg_pool() {
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &exc_stored_only).await
        } else {
            Vec::new()
        };
        let exc_rows: Vec<_> = exc_pairs.into_iter().map(|(row, _)| row).collect();

        stats.accepted_rows = log_rows.len();
        stats.exception_rows = exc_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_LOG_V3, &log_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_EXCEPTION_V3, &exc_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        if !exc_payloads.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                if let Err(err) =
                    save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
                {
                    tracing::warn!(
                        project_id,
                        count = exc_payloads.len(),
                        error = %err,
                        "Failed to upsert TelemetryException issues from OTLP logs"
                    );
                }
            }
        }
        // Once the logs are stored, a project's first OpenStack logs give it OpenStack's default
        // drop filters and scrub rules (`OpenStackLogDefaults.ensureForProject`).
        if holds_openstack_records {
            if let Some(pool) = self.service_resolver.pg_pool() {
                openstack_log_defaults::ensure_for_project(pool, project_id).await;
            }
        }
        // Once the logs are stored: what each cloud's notifications say happened goes to its
        // feed, its change events and its parts (`OpenStackEventRecorder.record`).
        if !openstack_events.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                let recorder = EventRecorder::new(pool, &self.wal_writer);
                for (cloud_id, entry) in openstack_events.into_entries() {
                    recorder.record(project_id, &cloud_id, entry, now).await;
                }
            }
        }
        // Once the batch's log rows are stored, as Node wrote its inventories.
        if !log_inventory.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                log_inventory.flush(pool, project_id).await;
            }
        }
        Ok(stats)
    }

    /// Processes and durably commits a typed [`OtlpTracesRequest`] through the full
    /// span repair -> drop filter -> fail-closed scrub -> pipeline -> correlation -> exception
    /// -> WAL stack (shared by `/otlp/v1/traces`, gRPC, and secondary trace protocols).
    pub async fn ingest_typed_traces(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpTracesRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let mut meter = self.meter(authorized, BudgetSignal::Traces).await;
        let stored = self
            .store_traces(authorized, req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Traces, &stored);
        stored
    }

    async fn store_traces(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpTracesRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Traces)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let mut sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        // Fail-closed: load trace scrub rules BEFORE accepting any spans.
        let scrub_rules =
            TraceScrubRuleService::load_compiled(self.scrub_store.as_ref(), project_id).await?;
        let drop_filters = TraceDropFilterService::compile(cfg.trace_drop_filters.clone());

        let mut db_keys = DatabaseCallEntityKeys::new(project_id);
        let mut msg_keys = MessagingEntityKeys::new(project_id);
        let mut os_keys = OpenStackTraceEntityKeys::new(project_id);
        let mut span_rows = Vec::new();
        let mut exc_pairs: Vec<(crate::otlp_codec::ExceptionItemV3, OccurrenceFingerprints)> =
            Vec::new();

        for rs in &req.resource_spans {
            let (ctx, resolved) = self
                .row_context(
                    project_id,
                    rs.resource.as_ref(),
                    &filing,
                    Batch::of(TelemetryPillar::Traces),
                    &cfg,
                    now,
                )
                .await?;
            let records = rs.scope_spans.iter().map(|ss| ss.spans.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };

            for ss in &rs.scope_spans {
                for sp in &ss.spans {
                    let mut row = span_to_row(sp, rs.resource.as_ref(), ss.scope.as_ref(), &ctx);

                    // OpenStack OSProfiler/oslo.messaging & eBPF OBI/Beyla span repair
                    // runs BEFORE drop filters, scrub rules, and pipelines.
                    if !apply_span_repairs(&mut row) {
                        stats.dropped_rows += 1;
                        continue;
                    }

                    if let Some(filter) =
                        TraceDropFilterService::dropping_filter(&row, &drop_filters, rand::random)
                    {
                        stats.dropped_rows += 1;
                        count_dropped(DropFilterSignal::Traces, project_id, filter);
                        continue;
                    }
                    let pre_scrub_events = row.events.clone();
                    TraceScrubRuleService::scrub_span(
                        &mut row,
                        &scrub_rules,
                        &self.encryption_secret,
                        now,
                        &mut sidecars,
                    );
                    TracePipelineService::process_span(
                        &mut row,
                        &cfg.trace_pipelines,
                        &cfg.llm_price_overrides,
                    );
                    db_keys.append_to_span(&mut row);
                    msg_keys.append_to_span(&mut row);
                    os_keys.append_to_span(&mut row);

                    let status_bucket = span_status_retention_bucket(row.status_code.unwrap_or(0));
                    let row_retention = resolve_telemetry_retention_days(
                        TelemetryPillar::Traces,
                        Some(status_bucket),
                        resolved.telemetry_retention_config.as_ref(),
                        resolved.retain_telemetry_data_for_days,
                        cfg.project_retention_config.as_ref(),
                        (cfg.retention_days > 0).then_some(cfg.retention_days),
                        cfg.max_retention_days,
                    );
                    if row_retention != ctx.retention_days {
                        row.retention_date = format_retention_date(now, row_retention);
                    }

                    let extracted = extract_exceptions_with_fingerprints_from_span(
                        &row,
                        Some(&pre_scrub_events),
                        &self.encryption_secret,
                        now,
                        row_retention,
                    );
                    for (exc, _) in &extracted {
                        meter.record_row(metered, None, exc);
                    }
                    exc_pairs.extend(extracted);
                    meter.record_row(metered, None, &row);
                    span_rows.push(row);
                }
            }
        }

        let exc_payloads = if let Some(pool) = self.service_resolver.pg_pool() {
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &[]).await
        } else {
            Vec::new()
        };
        let exc_rows: Vec<_> = exc_pairs.into_iter().map(|(row, _)| row).collect();

        stats.accepted_rows = span_rows.len();
        stats.exception_rows = exc_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_SPAN_V3, &span_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_EXCEPTION_V3, &exc_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        if !exc_payloads.is_empty() {
            if let Some(pool) = self.service_resolver.pg_pool() {
                if let Err(err) =
                    save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
                {
                    tracing::warn!(
                        project_id,
                        count = exc_payloads.len(),
                        error = %err,
                        "Failed to upsert TelemetryException issues from OTLP traces"
                    );
                }
            }
        }
        Ok(stats)
    }

    /// Processes and durably commits a typed [`OtlpMetricsRequest`] through reserved-name
    /// filtering, metric pipeline rules, entity correlation, catalog indexing, and WAL
    /// (shared by `/otlp/v1/metrics`, gRPC, and secondary metric protocols).
    pub async fn ingest_typed_metrics(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpMetricsRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let mut meter = self.meter(authorized, BudgetSignal::Metrics).await;
        let stored = self
            .store_metrics(authorized, req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Metrics, &stored);
        stored
    }

    async fn store_metrics(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpMetricsRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Metrics)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        let mut db_keys = DatabaseCallEntityKeys::new(project_id);
        let mut msg_keys = MessagingEntityKeys::new(project_id);
        let mut monitored_resources = MonitoredResources::default();
        let mut metric_rows = Vec::new();
        let mut catalog_map: HashMap<String, MetricTypeEntry> = HashMap::new();
        let mut metric_inventory = MetricInventoryBatch::new();

        // The vCenter objects whose swap rates are stored as metrics, with what their rows
        // are made with.
        let mut swap_rate_rows: HashMap<(String, String, String), SwapRateRows> = HashMap::new();
        let mut heartbeats = HostHeartbeats::of(&req.resource_metrics);
        let mut left_out = LeftOutData::default();
        let mut engine_readings = EngineReadingsBatch::default();

        for sent in &req.resource_metrics {
            if self
                .service_resolver
                .leaves_out(project_id, sent, &mut left_out)
                .await
            {
                continue;
            }
            let mut rm = Cow::Borrowed(sent);
            inventory::received_names::file_under_read_names(&mut rm);
            // Proxmox VE's own push is given the agent's series, and its cluster's name,
            // before anything reads it.
            let is_proxmox_push =
                inventory::proxmox_native::is_native_push(inventory::attributes_of(&rm));
            if is_proxmox_push {
                inventory::proxmox_native::normalize(rm.to_mut());
            }
            let has_host_metrics =
                scan_host_infra_stats_from_metrics(&rm.scope_metrics).has_infra_signal;
            let batch = Batch {
                has_host_metrics,
                ..Batch::of(TelemetryPillar::Metrics)
            }
            .with_scopes(scope_names(rm.scope_metrics.iter().map(|sm| &sm.scope)));
            let (mut ctx, resolved) = self
                .row_context(project_id, rm.resource.as_ref(), &filing, batch, &cfg, now)
                .await?;
            let records = rm
                .scope_metrics
                .iter()
                .flat_map(|sm| &sm.metrics)
                .map(|metric| metric_point_count(&metric.data).max(1))
                .sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };
            // What a large OpenStack cloud chose to keep: most of its series are not.
            let mut large_cloud = None;
            if let Some(pool) = self.service_resolver.pg_pool() {
                if let Some(cluster_id) = resolved
                    .infra_ids
                    .get(&NonServiceResourceKind::ProxmoxCluster)
                    .filter(|_| is_proxmox_push)
                {
                    inventory::proxmox_native::append_silent_node_reports(
                        pool,
                        project_id,
                        cluster_id,
                        rm.to_mut(),
                        &mut metric_inventory.proxmox.silent_nodes,
                    )
                    .await;
                }
                if let Some(pool_id) = resolved.infra_ids.get(&NonServiceResourceKind::XcpNgPool) {
                    if let Some(identifier) =
                        inventory::xcp_ng::pool_identifier(inventory::attributes_of(&rm))
                    {
                        inventory::xcp_ng::normalize_series(
                            pool,
                            project_id,
                            pool_id,
                            &identifier,
                            rm.to_mut(),
                        )
                        .await;
                    }
                }
                if let Some(cloud_id) = resolved
                    .infra_ids
                    .get(&NonServiceResourceKind::OpenStackCloud)
                {
                    inventory::openstack::instances::normalize(pool, project_id, cloud_id, &mut rm)
                        .await;
                    let choice =
                        inventory::openstack::large_clouds::read_choice(pool, cloud_id).await;
                    large_cloud = Some(choice).filter(|choice| choice.is_summary_mode());
                }
            }
            let rm: &ResourceMetrics = &rm;
            // A generic ephemeral volume's usage names its claim before its rows are
            // built, as the receiver names any other claim's volume (Node's
            // `KubernetesEphemeralVolumeClaims.nameClaim`).
            let volume_claim = match inventory::kubernetes::cluster_id(&resolved.infra_ids) {
                Some(cluster_id) => {
                    inventory::kubernetes::volume_claims::name_volume_claim(
                        self.service_resolver.pg_pool(),
                        project_id,
                        cluster_id,
                        rm.resource
                            .as_ref()
                            .map_or(&[][..], |resource| resource.attributes.as_slice()),
                    )
                    .await
                }
                None => None,
            };
            if let Some(claim) = &volume_claim {
                ctx.resource_stamps.insert(
                    format!(
                        "resource.{}",
                        inventory::kubernetes::volume_claims::K8S_CLAIM_NAME_ATTRIBUTE
                    ),
                    claim.clone(),
                );
                ctx.resource_stamps.insert(
                    format!(
                        "resource.{}",
                        inventory::kubernetes::volume_claims::K8S_VOLUME_TYPE_ATTRIBUTE
                    ),
                    inventory::kubernetes::volume_claims::K8S_CLAIM_VOLUME_TYPE.to_string(),
                );
            }
            metric_inventory.observe_resource_metrics(
                &resolved.infra_ids,
                rm,
                volume_claim.as_deref(),
                now,
            );
            // What a database's engine reports, as its alert templates read it.
            if let Some(database_id) = resolved.database_id() {
                engine_readings.observe(
                    database_id,
                    inventory::attributes_of(rm),
                    &rm.scope_metrics,
                );
            }
            if let Some(vcenter_id) = resolved
                .infra_ids
                .get(&NonServiceResourceKind::VMwareVCenter)
            {
                if let Some(object) =
                    inventory::vmware::resolve_identity(inventory::attributes_of(rm))
                        .filter(inventory::vmware::has_swap_rate_metrics)
                {
                    swap_rate_rows
                        .entry((
                            vcenter_id.clone(),
                            object.kind.to_string(),
                            object.external_id,
                        ))
                        .or_insert_with(|| SwapRateRows {
                            resource: rm.resource.clone(),
                            ctx: ctx.clone(),
                        });
                }
            }
            let iot_fleet_id = resolved.infra_ids.get(&NonServiceResourceKind::IoTFleet);

            let catalog_service_id = (ctx.primary_entity_type == SERVICE_ENTITY_TYPE
                && !ctx.primary_entity_id.is_empty())
            .then(|| ctx.primary_entity_id.clone());

            // A database's collector is no host's, unless it reads the machine too.
            let is_a_database_s = !has_host_metrics
                && resolved
                    .infra_ids
                    .contains_key(&NonServiceResourceKind::DatabaseServer);
            let heartbeat = (!is_a_database_s)
                .then(|| heartbeats.beat(inventory::attributes_of(rm), now))
                .flatten();
            if let Some(heartbeat) = heartbeat {
                metric_rows.extend(metric_to_rows(&heartbeat, rm.resource.as_ref(), None, &ctx));
                catalogue(
                    &mut catalog_map,
                    MetricTypeEntry {
                        name: heartbeat.name,
                        description: Some(heartbeat.description),
                        unit: Some(heartbeat.unit),
                        is_monotonic: None,
                        aggregation_temporality: None,
                        service_ids: catalog_service_id.iter().cloned().collect(),
                    },
                );
            }
            // What a browser or a phone sends names no resource of a cloud's monitoring.
            let may_name_cloud_resources =
                resolved.entity.entity_type != RUM_APPLICATION_ENTITY_TYPE;

            for sm in &rm.scope_metrics {
                for m in &sm.metrics {
                    // Reject sender-forged metrics using reserved OneUptime prefixes
                    // (usage, ingestion budget, Kubernetes cost, session replay, VMware, etc.).
                    if is_reserved_metric_name(&m.name) {
                        stats.dropped_rows += metric_point_count(&m.data).max(1);
                        continue;
                    }

                    let (is_monotonic, temporality_code) = match &m.data {
                        OtlpMetricData::Sum {
                            is_monotonic,
                            aggregation_temporality,
                            ..
                        } => (Some(*is_monotonic), Some(*aggregation_temporality)),
                        OtlpMetricData::Histogram {
                            aggregation_temporality,
                            ..
                        }
                        | OtlpMetricData::ExponentialHistogram {
                            aggregation_temporality,
                            ..
                        } => (None, Some(*aggregation_temporality)),
                        OtlpMetricData::Gauge(_)
                        | OtlpMetricData::Summary(_)
                        | OtlpMetricData::Empty => (None, None),
                    };
                    let aggregation_temporality = match temporality_code {
                        Some(1) => Some("Delta".to_string()),
                        Some(2) => Some("Cumulative".to_string()),
                        _ => None,
                    };

                    // Node stored a metric under its name in lower case, whatever case it
                    // was sent in.
                    let metric_name = m.name.to_lowercase();
                    // The unit its values are in, where its scraper says another or none.
                    let scope_name = sm.scope.as_ref().map(|scope| scope.name.as_str());
                    let unit = inventory::storage_array::stored_unit(
                        &metric_name,
                        stored_unit(scope_name, &metric_name, Some(m.unit.as_str())),
                    );
                    let number_points = m.data.number_points();
                    let iot_fleet_id =
                        iot_fleet_id.filter(|_| inventory::iot::is_snapshot_metric(&metric_name));
                    let rows = metric_to_rows(m, rm.resource.as_ref(), sm.scope.as_ref(), &ctx);
                    for (index, mut raw_row) in rows.into_iter().enumerate() {
                        // One row is made of each point, in their order.
                        let point = number_points.get(index);
                        let is_left_out =
                            large_cloud
                                .as_ref()
                                .zip(point)
                                .is_some_and(|(cloud, point)| {
                                    !cloud.keeps(&metric_name, &point.attributes)
                                });
                        if is_left_out {
                            continue;
                        }
                        if raw_row.name != metric_name {
                            raw_row.name.clone_from(&metric_name);
                        }
                        let Some(mut row) = MetricPipelineRuleService::apply_rules(
                            raw_row,
                            &cfg.metric_rules,
                            rand::random,
                        ) else {
                            stats.dropped_rows += 1;
                            continue;
                        };
                        if let Some((fleet_id, point)) = iot_fleet_id.zip(point) {
                            metric_inventory.observe_iot_point(fleet_id, &metric_name, point, now);
                        }
                        db_keys.append_to_metric(&mut row);
                        msg_keys.append_to_metric(&mut row);
                        if may_name_cloud_resources {
                            monitored_resources.observe(&row);
                        }

                        if !row.name.is_empty() {
                            let said =
                                |text: &str| Some(text.to_string()).filter(|text| !text.is_empty());
                            catalogue(
                                &mut catalog_map,
                                MetricTypeEntry {
                                    name: row.name.clone(),
                                    description: said(&m.description),
                                    unit: unit.and_then(said),
                                    is_monotonic,
                                    aggregation_temporality: aggregation_temporality.clone(),
                                    service_ids: catalog_service_id.iter().cloned().collect(),
                                },
                            );
                        }

                        meter.record_row(metered, Some(&row.name), &row);
                        metric_rows.push(row);
                    }
                }
            }
        }

        let catalog_metrics: Vec<MetricTypeEntry> = catalog_map.into_values().collect();
        stats.accepted_rows = metric_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_METRIC_V3, &metric_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;

        if !catalog_metrics.is_empty() {
            self.service_resolver
                .index_metrics(project_id, &catalog_metrics)
                .await;
        }
        if let Some(pool) = self.service_resolver.pg_pool() {
            run_batch_host_enrichment(
                pool,
                &self.service_resolver,
                project_id,
                &req.resource_metrics,
                now,
            )
            .await;
            if !metric_inventory.is_empty() {
                let worked_out = metric_inventory.flush(pool, project_id).await;
                self.store_swap_rates(project_id, &worked_out.swap_rates, &swap_rate_rows)
                    .await;
                if !worked_out.openstack_summaries.is_empty() {
                    self.store_openstack_summaries(authorized, worked_out.openstack_summaries)
                        .await;
                }
            }
            if !engine_readings.is_empty() {
                engine_readings
                    .flush(pool, &SnapshotThrottle::global())
                    .await;
            }
        }
        self.service_resolver
            .note_left_out(project_id, left_out)
            .await;
        if !monitored_resources.is_empty() {
            self.service_resolver
                .keep_monitored_resources(project_id, monitored_resources)
                .await;
        }
        Ok(stats)
    }

    /// `writeOpenStackSummarySeries`: how many instances the large clouds hold, stored as if
    /// each cloud's collector had sent it. Never fails: a failure is logged, and the next
    /// count is stored.
    fn store_openstack_summaries<'a>(
        &'a self,
        authorized: &'a AuthorizedIngest,
        resource_metrics: Vec<ResourceMetrics>,
    ) -> futures::future::BoxFuture<'a, ()> {
        // Of the project, and not of the key that happened to bring the batch: a key may be
        // held to one service. The counts are the server's own, so no budget counted them.
        let of_the_project = AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                key_type: TelemetryIngestionKeyType::Server,
                pinned_service_name: None,
                ..authorized.policy.clone()
            },
            resolved_client_origin: None,
            counted: BatchCount::default(),
        };
        Box::pin(async move {
            let request = OtlpMetricsRequest { resource_metrics };
            if let Err(err) = self
                .ingest_typed_metrics(&of_the_project, &request, None)
                .await
            {
                tracing::warn!("The counts of a large OpenStack cloud were not written: {err}");
            }
        })
    }

    /// `writeVMwareSwapRateMetrics`: the swap rates worked out between two reports of a
    /// vCenter, stored beside the vCenter's own metrics. Never fails: a failure is logged,
    /// and the next report's rates are stored.
    async fn store_swap_rates(
        &self,
        project_id: &str,
        swap_rates: &[inventory::vmware::SwapRate],
        rows_of: &HashMap<(String, String, String), SwapRateRows>,
    ) {
        let mut rows = Vec::new();
        let mut catalog: Vec<MetricTypeEntry> = Vec::new();
        for rate in swap_rates {
            let Some(made_with) = rows_of.get(&(
                rate.vcenter_id.clone(),
                rate.kind.clone(),
                rate.external_id.clone(),
            )) else {
                continue;
            };
            for metric in rate.metrics() {
                rows.extend(metric_to_rows(
                    &metric,
                    made_with.resource.as_ref(),
                    None,
                    &made_with.ctx,
                ));
                if !catalog.iter().any(|entry| entry.name == metric.name) {
                    catalog.push(MetricTypeEntry {
                        name: metric.name,
                        description: Some(metric.description),
                        unit: Some(metric.unit),
                        is_monotonic: None,
                        aggregation_temporality: None,
                        service_ids: Vec::new(),
                    });
                }
            }
        }
        if rows.is_empty() {
            return;
        }
        let mut batches = Vec::new();
        let stored = match push_ndjson_batch(&mut batches, TABLE_METRIC_V3, &rows) {
            Ok(()) => {
                self.commit_batches_with_sidecars(project_id, batches, &ScrubSidecars::default())
                    .await
            }
            Err(err) => Err(IngestProcessError::from(err)),
        };
        match stored {
            Ok(()) => {
                self.service_resolver
                    .index_metrics(project_id, &catalog)
                    .await
            }
            Err(err) => tracing::warn!("VMware swap rate metrics were not written: {err}"),
        }
    }

    /// Processes and durably commits a typed [`OtlpProfilesRequest`] through service
    /// resolution, retention resolution, and WAL (shared by `/otlp/v1/profiles`, gRPC,
    /// and Pyroscope profile ingestion).
    pub async fn ingest_typed_profiles(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpProfilesRequest,
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let mut meter = self.meter(authorized, BudgetSignal::Profiles).await;
        let stored = self
            .store_profiles(authorized, req, service_name_header, &mut meter)
            .await;
        meter.settle(stored.is_ok()).await;
        count_records(BudgetSignal::Profiles, &stored);
        stored
    }

    async fn store_profiles(
        &self,
        authorized: &AuthorizedIngest,
        req: &OtlpProfilesRequest,
        service_name_header: Option<&str>,
        meter: &mut BatchMeter<'_>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        let project_id = &authorized.policy.project_id;
        let filing = RequestFiling::new(&authorized.policy, service_name_header);
        let cfg = self
            .pipeline_config
            .get_project_config(project_id, BudgetSignal::Profiles)
            .await;
        let now = Utc::now();
        let mut stats = IngestResultStats::default();
        let sidecars = ScrubSidecars::default();
        let mut pending_batches: Vec<(String, Vec<u8>, usize)> = Vec::new();

        let mut profile_rows = Vec::new();
        let mut sample_rows = Vec::new();
        let mut stack_rows = Vec::new();

        for rp in &req.resource_profiles {
            let (ctx, resolved) = self
                .row_context(
                    project_id,
                    rp.resource.as_ref(),
                    &filing,
                    Batch::of(TelemetryPillar::Profiles),
                    &cfg,
                    now,
                )
                .await?;
            let records = rp.scope_profiles.iter().map(|sp| sp.profiles.len()).sum();
            let Some(metered) = meter.admit_resource(&resolved, records) else {
                stats.dropped_rows += records;
                continue;
            };

            for sp in &rp.scope_profiles {
                for prof in &sp.profiles {
                    let (p_row, s_rows, st_rows) = profile_to_rows(
                        prof,
                        &req.dictionary,
                        rp.resource.as_ref(),
                        sp.scope.as_ref(),
                        &ctx,
                    );
                    meter.record_row(metered, None, &p_row);
                    for sample in &s_rows {
                        meter.record_row(metered, None, sample);
                    }
                    profile_rows.push(p_row);
                    sample_rows.extend(s_rows);
                    stack_rows.extend(st_rows);
                }
            }
        }

        stats.accepted_rows = profile_rows.len();
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_V3, &profile_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_SAMPLE_V3, &sample_rows)?;
        push_ndjson_batch(&mut pending_batches, TABLE_PROFILE_STACK_V1, &stack_rows)?;
        self.commit_batches_with_sidecars(project_id, pending_batches, &sidecars)
            .await?;
        Ok(stats)
    }

    async fn commit_batches_with_sidecars(
        &self,
        project_id: &str,
        mut pending_batches: Vec<(String, Vec<u8>, usize)>,
        sidecars: &ScrubSidecars,
    ) -> Result<(), IngestProcessError> {
        push_ndjson_batch(
            &mut pending_batches,
            TABLE_SCRUB_RULE_VALUE_COUNT_V1,
            &sidecars.value_counts,
        )?;

        self.wal_writer
            .commit_request_batches_for_project(project_id, pending_batches)
            .await?;
        Ok(())
    }

    /// Decodes, processes (special parsers/repairs -> drop -> fail-closed scrub -> pipelines
    /// and LLM pricing -> correlation -> exceptions), and stages rows and sidecars into
    /// `WalBatchWriter` for one OTLP signal payload.
    pub async fn ingest_decoded_signal(
        &self,
        authorized: &AuthorizedIngest,
        signal: BudgetSignal,
        is_protobuf: bool,
        decompressed: &[u8],
        service_name_header: Option<&str>,
    ) -> Result<IngestResultStats, IngestProcessError> {
        match signal {
            BudgetSignal::Logs => {
                let req = if is_protobuf {
                    decode_logs_protobuf(decompressed)?
                } else {
                    decode_logs_json(decompressed)?
                };
                count_decoded(BudgetSignal::Logs, decompressed.len());
                self.ingest_typed_logs(authorized, &req, service_name_header)
                    .await
            }
            BudgetSignal::Traces => {
                let req = if is_protobuf {
                    decode_traces_protobuf(decompressed)?
                } else {
                    decode_traces_json(decompressed)?
                };
                count_decoded(BudgetSignal::Traces, decompressed.len());
                self.ingest_typed_traces(authorized, &req, service_name_header)
                    .await
            }
            BudgetSignal::Metrics => {
                let req = if is_protobuf {
                    decode_metrics_protobuf(decompressed)?
                } else {
                    decode_metrics_json(decompressed)?
                };
                count_decoded(BudgetSignal::Metrics, decompressed.len());
                self.ingest_typed_metrics(authorized, &req, service_name_header)
                    .await
            }
            BudgetSignal::Profiles => {
                let req = if is_protobuf {
                    decode_profiles_protobuf(decompressed)?
                } else {
                    decode_profiles_json(decompressed)?
                };
                count_decoded(BudgetSignal::Profiles, decompressed.len());
                self.ingest_typed_profiles(authorized, &req, service_name_header)
                    .await
            }
            BudgetSignal::SecurityEvents => Ok(IngestResultStats::default()),
        }
    }
}

/// Builds the Axum OTLP/HTTP router mounting `/otlp/v1/{traces,metrics,logs,profiles,validate}`
/// under BOTH `/` and `/telemetry` prefixes.
pub fn build_otlp_http_router(service: Arc<OtlpIngestService>) -> Router {
    let sub = Router::new()
        .route("/otlp/v1/traces", post(handle_traces))
        .route("/otlp/v1/metrics", post(handle_metrics))
        .route("/otlp/v1/logs", post(handle_logs))
        .route("/otlp/v1/profiles", post(handle_profiles))
        .route("/otlp/v1/validate", get(handle_validate));

    Router::new()
        .merge(sub.clone())
        .nest("/telemetry", sub)
        .with_state(service)
        .layer(axum::middleware::from_fn_with_state(
            otlp_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
}

/// What each OTLP/HTTP route's requests are counted under in the telemetry ingestion metrics:
/// its signal, arriving by its own surface (Node's `ingestMetricsMiddleware(signal)`).
fn otlp_ingest_route(method: &axum::http::Method, path: &str) -> Option<IngestRoute> {
    use TelemetryIngestSurface as S;
    if method != axum::http::Method::POST {
        return None;
    }
    route_ending(
        path,
        &[
            (
                "/otlp/v1/traces",
                IngestRoute::new("traces", S::OtelTraces.as_slug()),
            ),
            (
                "/otlp/v1/metrics",
                IngestRoute::new("metrics", S::OtelMetrics.as_slug()),
            ),
            (
                "/otlp/v1/logs",
                IngestRoute::new("logs", S::OtelLogs.as_slug()),
            ),
            (
                "/otlp/v1/profiles",
                IngestRoute::new("profiles", S::OtelProfiles.as_slug()),
            ),
        ],
    )
}

/// Records that the key was used, after its request was taken, without
/// holding the answer for it (Node's `TelemetryIngestionKeyLastUsed.stamp`).
pub(crate) fn stamp_key_used(svc: &Arc<OtlpIngestService>, ingestion_key_id: &str) {
    let key_lookup = Arc::clone(&svc.key_lookup);
    let ingestion_key_id = ingestion_key_id.to_string();
    tokio::spawn(async move { key_lookup.mark_used(&ingestion_key_id).await });
}

async fn handle_validate(
    State(svc): State<Arc<OtlpIngestService>>,
    headers: HeaderMap,
) -> Response {
    match evaluate_validate_endpoint(&headers, svc.key_lookup.as_ref(), Utc::now()).await {
        Ok((status, payload)) => {
            let body = serde_json::to_vec(&payload).unwrap_or(b"{}".to_vec());
            build_response(status, "application/json", Vec::new(), body)
        }
        Err(thrown) => {
            let formatted =
                format_refusal_response(&thrown, TelemetryIngestSurface::OtelTraces, &headers);
            build_response(
                formatted.status,
                formatted.content_type,
                formatted.headers,
                formatted.body,
            )
        }
    }
}

async fn handle_traces(
    State(svc): State<Arc<OtlpIngestService>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_otlp_post(
        svc,
        TelemetryIngestSurface::OtelTraces,
        BudgetSignal::Traces,
        headers,
        body,
    )
    .await
}

async fn handle_metrics(
    State(svc): State<Arc<OtlpIngestService>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_otlp_post(
        svc,
        TelemetryIngestSurface::OtelMetrics,
        BudgetSignal::Metrics,
        headers,
        body,
    )
    .await
}

async fn handle_logs(
    State(svc): State<Arc<OtlpIngestService>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_otlp_post(
        svc,
        TelemetryIngestSurface::OtelLogs,
        BudgetSignal::Logs,
        headers,
        body,
    )
    .await
}

async fn handle_profiles(
    State(svc): State<Arc<OtlpIngestService>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    handle_otlp_post(
        svc,
        TelemetryIngestSurface::OtelProfiles,
        BudgetSignal::Profiles,
        headers,
        body,
    )
    .await
}

async fn handle_otlp_post(
    svc: Arc<OtlpIngestService>,
    surface: TelemetryIngestSurface,
    signal: BudgetSignal,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // 0. TelemetryIngestionDisabled short-circuit -> 200 {}, given before Node's metrics were
    // mounted, so not counted as a request taken in, but as one refused.
    if svc.switch.is_disabled() {
        count_switched_off();
        let mut response = build_response(
            StatusCode::OK,
            "application/json",
            Vec::new(),
            b"{}".to_vec(),
        );
        response.extensions_mut().insert(IngestionSwitchedOff);
        return response;
    }

    // Steps 1..10: Auth, key policy, origin allowlist, RPM, queue shedding BEFORE reading body
    let authorized = match authorize_before_body(
        &headers,
        surface,
        svc.key_lookup.as_ref(),
        svc.rpm_limiter.as_ref(),
        svc.shedder.as_ref(),
        Utc::now(),
    )
    .await
    {
        Ok(ok) => ok,
        Err(refusal) => {
            let formatted = format_refusal_response(&refusal, surface, &headers);
            return build_response(
                formatted.status,
                formatted.content_type,
                formatted.headers,
                formatted.body,
            );
        }
    };

    // Step 11a: Reject unsupported or multiple Content-Encoding BEFORE reading body (415)
    let encoding = match parse_content_encoding(&headers) {
        Ok(enc) => enc,
        Err(err) => return decompress_error_response(&err),
    };

    // Step 11b: Reject oversized declared Content-Length BEFORE reading body (413)
    if let Err(err) = check_content_length_header(&headers, svc.max_wire_bytes) {
        count_too_large(signal, &err);
        return decompress_error_response(&err);
    }

    // Step 11c: Stream body with hard wire byte ceiling
    let wire_bytes = match read_body_bounded(body, svc.max_wire_bytes).await {
        Ok(b) => b,
        Err(err) => {
            count_too_large(signal, &err);
            return decompress_error_response(&err);
        }
    };

    let is_pb = is_protobuf_request(&headers);

    // Step 11d: Reserve per-pod decode byte budget before decompressing, then shrink/adjust
    // once the actual decompressed payload length is known (#14693).
    let initial_estimate = estimate_initial_decode_bytes(
        wire_bytes.len(),
        encoding != ContentEncoding::Identity,
        is_pb,
        svc.max_decompressed_bytes,
    );
    let mut decode_lease = match decode_budget::global()
        .acquire(initial_estimate, Some(DEFAULT_DECODE_BUDGET_TIMEOUT))
        .await
    {
        Ok(lease) => lease,
        Err(err) => {
            return build_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "application/json",
                vec![(
                    header::RETRY_AFTER,
                    HeaderValue::from(SERVICE_UNAVAILABLE_RETRY_AFTER_SECS),
                )],
                serde_json::to_vec(&serde_json::json!({ "error": err.to_string() }))
                    .unwrap_or_default(),
            );
        }
    };

    // Step 11e: Decompress under 64 MiB output cap + zstd windowLog 24 cap
    let decompressed = match decompress_payload_with_limit(
        &wire_bytes,
        encoding,
        svc.max_decompressed_bytes,
        MAX_ZSTD_WINDOW_BYTES,
    ) {
        Ok(b) => b,
        Err(err) => return decompress_error_response(&err),
    };
    decode_lease.adjust(estimate_actual_decode_bytes(
        decompressed.len(),
        is_pb,
        svc.max_decompressed_bytes,
    ));

    // Step 12: Ingestion budget hierarchy (project total -> project per-signal -> key per-signal)
    let authorized = match authorize_budget_after_body(
        &authorized,
        surface,
        signal,
        decompressed.len() as u64,
        svc.budget_gate.as_ref(),
    )
    .await
    {
        Ok(counted) => authorized.counted(counted),
        Err(refusal) => {
            let formatted = format_refusal_response(&refusal, surface, &headers);
            return build_response(
                formatted.status,
                formatted.content_type,
                formatted.headers,
                formatted.body,
            );
        }
    };

    let service_name_header = service_name_header(&headers);
    let outcome = svc
        .ingest_decoded_signal(
            &authorized,
            signal,
            is_pb,
            &decompressed,
            service_name_header.as_deref(),
        )
        .await;
    drop(decode_lease);
    match outcome {
        Ok(_) => {
            stamp_key_used(&svc, &authorized.policy.ingestion_key_id);
            if is_pb {
                build_response(
                    StatusCode::OK,
                    "application/x-protobuf",
                    Vec::new(),
                    Vec::new(),
                )
            } else {
                build_response(
                    StatusCode::OK,
                    "application/json",
                    Vec::new(),
                    b"{}".to_vec(),
                )
            }
        }
        Err(IngestProcessError::Decode(err)) => {
            let payload = serde_json::json!({
                "error": "invalid-otlp-payload",
                "message": err.to_string(),
            });
            build_response(
                StatusCode::BAD_REQUEST,
                "application/json",
                Vec::new(),
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        Err(IngestProcessError::ScrubUnavailable(_)) => {
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
            let payload = serde_json::json!({
                "error": "scrub-rules-unavailable",
                "message": "Telemetry scrub rules temporarily unavailable. Please retry.",
            });
            build_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        Err(IngestProcessError::Wal(WalWriterError::Backpressure {
            status_code,
            message,
        })) => {
            let status =
                StatusCode::from_u16(status_code).unwrap_or(StatusCode::SERVICE_UNAVAILABLE);
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
            let payload = serde_json::json!({
                "error": "telemetry-backpressure",
                "message": message,
            });
            build_response(
                status,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        Err(IngestProcessError::ServiceUnresolved(_)) => {
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
            let payload = serde_json::json!({
                "error": "service-unresolved",
                "message": SERVICE_UNRESOLVED_MESSAGE,
            });
            build_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        Err(IngestProcessError::Wal(err)) => {
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
            let payload = serde_json::json!({
                "error": "telemetry-storage-unavailable",
                "message": err.to_string(),
            });
            build_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
    }
}

async fn read_body_bounded(mut body: Body, max_bytes: usize) -> Result<Vec<u8>, DecompressError> {
    let mut out = Vec::new();
    while let Some(frame_res) = body.frame().await {
        let frame = frame_res.map_err(|e| DecompressError::InvalidStream(e.to_string()))?;
        if let Some(chunk) = frame.data_ref() {
            let new_len = out.len().saturating_add(chunk.len());
            if new_len > max_bytes {
                return Err(DecompressError::WirePayloadTooLarge {
                    limit: max_bytes,
                    received: new_len,
                });
            }
            out.extend_from_slice(chunk);
        }
    }
    Ok(out)
}

/// Counts a body over OTLP's size cap, refused before it was read whole
/// (`OpenTelemetryRequestMiddleware`'s `payload_too_large`).
fn count_too_large(signal: BudgetSignal, err: &DecompressError) {
    if matches!(err, DecompressError::WirePayloadTooLarge { .. }) {
        telemetry_ingest::count_rejected(signal.slug(), "otlp", "payload_too_large");
    }
}

fn decompress_error_response(err: &DecompressError) -> Response {
    let mut extra = Vec::new();
    if matches!(err, DecompressError::UnsupportedEncoding { .. }) {
        extra.push((
            header::ACCEPT_ENCODING,
            HeaderValue::from_static(SUPPORTED_CONTENT_ENCODINGS),
        ));
    }
    let body = serde_json::to_vec(&err.to_json_body()).unwrap_or_default();
    build_response(err.status_code(), "application/json", extra, body)
}

fn build_response(
    status: StatusCode,
    content_type: &'static str,
    extra_headers: Vec<(header::HeaderName, HeaderValue)>,
    body: Vec<u8>,
) -> Response {
    let mut resp = (status, body).into_response();
    resp.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    for (k, v) in extra_headers {
        resp.headers_mut().insert(k, v);
    }
    resp
}

/// Default `OtlpIngestService` wire cap re-export helper.
pub const DEFAULT_HTTP_MAX_WIRE_BYTES: usize = MAX_OTLP_REQUEST_BYTES;
/// Default `OtlpIngestService` decompressed cap re-export helper.
pub const DEFAULT_HTTP_MAX_DECOMPRESSED_BYTES: usize = MAX_DECOMPRESSED_OTLP_BODY_BYTES;
