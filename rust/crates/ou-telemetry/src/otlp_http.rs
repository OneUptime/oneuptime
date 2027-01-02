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

pub(super) use crate::apple_crash_register::{pair_or_record, RegisteredAppleCrash};
pub(super) use crate::apple_symbolication::{AppleSymbolTableSource, PgAppleSymbolTables};
pub(super) use crate::auth::{
    authorize_before_body, authorize_budget_after_body, evaluate_validate_endpoint,
    format_refusal_response, is_protobuf_request, AuthorizedIngest, BatchCount, BudgetSignal,
    IngestionBudgetGate, KeyLookup, QueueShedder, RpmRateLimiter, TelemetryIngestSurface,
    TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType, TelemetryIngestionSwitch,
};
pub(super) use crate::batch_meter::BatchMeter;
pub(super) use crate::change_detection::Sighting;
pub(super) use crate::container_stats_percent_unit::stored_unit;
pub(super) use crate::correlation::{
    key_for_database_endpoint, key_for_database_server_row, DatabaseCallEntityKeys, EntityType,
    MessagingEntityKeys, OpenStackTraceEntityKeys,
};
pub(super) use crate::database_engine_readings::EngineReadingsBatch;
pub(super) use crate::decode_budget;
pub(super) use crate::decompress::{
    check_content_length_header, parse_content_encoding, DecompressError,
    MAX_DECOMPRESSED_OTLP_BODY_BYTES, MAX_OTLP_REQUEST_BYTES, SUPPORTED_CONTENT_ENCODINGS,
};
pub(super) use crate::discovery::cloud_apps::CloudAppChange;
pub(super) use crate::discovery::cloud_monitored::MonitoredResources;
pub(super) use crate::discovery::probe_read::LeftOutData;
pub(super) use crate::discovery::Batch;
pub(super) use crate::drop_filter_drops::{self, DropFilterSignal};
pub(super) use crate::entity_registry::extract_registry_entities;
pub(super) use crate::exception::{
    extract_exceptions_with_fingerprints_from_span, finish_log_exception,
    is_reported_exception_event, log_crash_signature, mark_crash_repeat,
    read_log_exception_contents, scrub_changed_record, symbolicate_log_exception, ExceptionContent,
    LogRecordReadings, OccurrenceFingerprints,
};
pub(super) use crate::exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
};
pub(super) use crate::host_readings::{
    run_batch_host_enrichment, scan_host_infra_stats_from_metrics, HostHeartbeats,
};
pub(super) use crate::ingest_refusals::count_switched_off;
pub(super) use crate::inventory::openstack::events::{EventBuffer, EventRecorder};
pub(super) use crate::inventory::snapshot_throttle::SnapshotThrottle;
pub(super) use crate::inventory::{self, LogInventoryBatch, MetricInventoryBatch};
pub(super) use crate::metric_catalog::MetricTypeEntry;
pub(super) use crate::openstack_log_defaults;
use crate::otlp_body::{unpack_within_budget, BodyRefusal, UnpackedBody};
pub(super) use crate::otlp_codec::{
    decode_logs_json, decode_logs_protobuf, decode_metrics_json, decode_metrics_protobuf,
    decode_profiles_json, decode_profiles_protobuf, decode_traces_json, decode_traces_protobuf,
    format_retention_date, log_record_to_row, metric_rows, profile_to_rows, span_to_row,
    CodecError, InstrumentationScope, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetricData,
    OtlpMetricsRequest, OtlpProfilesRequest, OtlpResource, OtlpTracesRequest, ResourceMetrics,
    RowMaterializeContext, TABLE_CHANGE_EVENT_V1, TABLE_EXCEPTION_V3, TABLE_LOG_V3,
    TABLE_METRIC_V3, TABLE_PROFILE_SAMPLE_V3, TABLE_PROFILE_STACK_V1, TABLE_PROFILE_V3,
    TABLE_SCRUB_RULE_VALUE_COUNT_V1, TABLE_SPAN_V3,
};
pub(super) use crate::pipelines::{
    is_reserved_metric_name, with_own_phone_and_ssn_patterns, CompiledDropFilter, DropFilterRule,
    LlmModelPriceService, LlmPriceOverrides, LogDropFilterService, LogPipeline, LogPipelineService,
    LogScrubRuleService, MetricPipelineRule, MetricPipelineRuleService, ScrubRuleStore,
    ScrubRulesUnreadableError, ScrubSidecars, TraceDropFilterService, TracePipeline,
    TracePipelineService, TraceScrubRuleService,
};
use crate::project_rules::HeldRules;
pub(super) use crate::resource_entities::{attribute_texts, extract_resource_entity_keys};
pub(super) use crate::security_vault::{
    flush_security_vaults, vault_capture_flags, SecurityVaultSignal,
};
use crate::service_resolution::{
    log_severity_retention_bucket, resolve_telemetry_retention_days, service_name_header,
    span_status_retention_bucket, NonServiceResourceKind, RequestFiling, ResolvedPrimaryEntity,
    ServiceResolutionError, TelemetryPillar, TelemetryServiceResolver, SERVICE_ENTITY_TYPE,
};
pub(super) use crate::span_repair::{apply_span_repairs, is_openstack_span, repair_request};
pub(super) use crate::special_logs::{
    apply_special_log_parsers, is_openstack_log_record, K8sSnapshotDedupCache,
};
pub(super) use crate::unpacked::{
    log_bytes, logs_bytes, metrics_bytes, profiles_bytes, shared_bytes, span_bytes, traces_bytes,
    RowsBytes, UnpackedTooLarge,
};
pub(super) use crate::wal_writer::{WalBatchWriter, WalWriterError};
pub(super) use axum::body::Body;
pub(super) use axum::extract::State;
pub(super) use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post};
pub(super) use axum::Router;
pub(super) use chrono::{DateTime, Utc};
pub(super) use http_body_util::BodyExt as _;
pub(super) use ou_db_ch::change_events::{
    build_change_event_db_row, ChangeEventEntityRef, ParsedChangeEventEntry,
    DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
pub(super) use ou_runtime::app_metrics::telemetry_ingest::{self, IngestRoute};
pub(super) use ou_runtime::ingest_metrics::{
    ingest_metrics_middleware, route_ending, IngestRoutes, IngestionSwitchedOff,
};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
pub(super) use serde::Serialize;
pub(super) use std::borrow::Cow;
pub(super) use std::collections::HashMap;
#[cfg(any(test, feature = "testkit"))]
use std::collections::HashSet;
pub(super) use std::sync::atomic::{AtomicBool, Ordering};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use thiserror::Error;

mod ingest;
mod key_resources;
mod request_rows;
mod whole_request;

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
    /// Whether Security Events reads this project's logs (protects security lines from default OpenStack drop filters and enables log vault capture in tests without PG).
    pub security_events_reads_logs: bool,
    /// Whether Security Events reads this project's traces (enables trace vault capture in tests without PG).
    pub security_events_reads_traces: bool,
    /// Ordered log pipelines.
    pub log_pipelines: Vec<LogPipeline>,
    /// Ordered trace pipelines.
    pub trace_pipelines: Vec<TracePipeline>,
    /// Metric pipeline rules (service-scoped + project-wide).
    pub metric_rules: Vec<MetricPipelineRule>,
    /// Project custom LLM model price overrides.
    pub llm_price_overrides: LlmPriceOverrides,
    /// The memory for all of them but the prices, which all batches share.
    pub memory: HeldRules,
    /// Retention days for ClickHouse TTL (defaults to 15 when `<= 0`).
    pub retention_days: i64,
    /// Project-level per-pillar / per-severity / per-status retention overrides
    /// (`Project.telemetryRetentionConfig`).
    pub project_retention_config: Option<serde_json::Value>,
    /// Project-level maximum retention cap (`Project.maxTelemetryRetentionInDays`).
    pub max_retention_days: Option<i64>,
}

/// A project's settings for its telemetry - its filters, rules or pipelines, or how long it keeps
/// it - cannot be read now, and this process never read them. What came in is not stored without
/// them (#18869), but sent or tried again.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("the {what} of project {project_id} are not available")]
pub struct SettingsUnreadableError {
    /// The project.
    pub project_id: String,
    /// Which of its settings: "log drop filters".
    pub what: &'static str,
}

/// Provider of per-project pipeline configurations.
#[async_trait::async_trait]
pub trait PipelineConfigProvider: Send + Sync {
    /// The configuration `signal`'s batches of `project_id` are ingested
    /// with: what was read last while it cannot be read.
    ///
    /// # Errors
    ///
    /// When it cannot be read, and never was.
    async fn get_project_config(
        &self,
        project_id: &str,
        signal: BudgetSignal,
    ) -> Result<ProjectPipelineConfig, SettingsUnreadableError>;
}

/// In-memory `PipelineConfigProvider` for tests and local wiring.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryPipelineConfigProvider {
    configs: Mutex<HashMap<String, ProjectPipelineConfig>>,
    unreadable: Mutex<HashSet<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryPipelineConfigProvider {
    /// Creates an empty provider.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the pipeline configuration for `project_id`.
    pub fn set_config(&self, project_id: impl Into<String>, config: ProjectPipelineConfig) {
        self.configs.lock().insert(project_id.into(), config);
    }

    /// Whether the configuration of `project_id` cannot be read, as while a database is away.
    pub fn set_unreadable(&self, project_id: impl Into<String>, unreadable: bool) {
        let project_id = project_id.into();
        let mut projects = self.unreadable.lock();
        if unreadable {
            projects.insert(project_id);
        } else {
            projects.remove(&project_id);
        }
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait::async_trait]
impl PipelineConfigProvider for InMemoryPipelineConfigProvider {
    async fn get_project_config(
        &self,
        project_id: &str,
        _signal: BudgetSignal,
    ) -> Result<ProjectPipelineConfig, SettingsUnreadableError> {
        if self.unreadable.lock().contains(project_id) {
            return Err(SettingsUnreadableError {
                project_id: project_id.to_string(),
                what: "settings",
            });
        }
        let config = self.configs.lock().get(project_id).cloned();
        Ok(config.unwrap_or_else(|| ProjectPipelineConfig {
            retention_days: 15,
            ..ProjectPipelineConfig::default()
        }))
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
    /// The project's settings could not be read -> HTTP 503 + Retry-After: 5 / gRPC UNAVAILABLE.
    #[error("{0}")]
    SettingsUnavailable(#[from] SettingsUnreadableError),
    /// Bounded WAL / memory backpressure -> HTTP 503/429 + Retry-After: 5 / gRPC UNAVAILABLE.
    #[error("{0}")]
    Wal(#[from] WalWriterError),
    /// A resource's service could not be found or created -> HTTP 503 + Retry-After: 5 /
    /// gRPC UNAVAILABLE: nothing of it is written, so a retry loses nothing.
    #[error("{0}")]
    ServiceUnresolved(#[from] ServiceResolutionError),
    /// It would be stored as more than is accepted at once -> HTTP 413 / gRPC INVALID_ARGUMENT:
    /// sent again, it would be refused again.
    #[error(transparent)]
    TooLarge(#[from] UnpackedTooLarge),
}

/// What an ingest answers when it could not file a resource under its service, or not read what
/// its project has set for its telemetry.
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
    /// Rows dropped by drop filters or metric rules, and metric points left out for their time.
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

/// The names of a resource's scopes, those that have one.
fn scope_names<'a>(
    scopes: impl Iterator<Item = &'a Option<InstrumentationScope>> + 'a,
) -> impl Iterator<Item = &'a str> + 'a {
    scopes
        .filter_map(Option::as_ref)
        .map(|scope| scope.name.as_str())
        .filter(|name| !name.is_empty())
}

/// What the rows of a vCenter object's swap rates are made with: its resource and their
/// context (Node's `VMwareSwapRateRowContext`).
#[derive(Debug, Clone)]
struct SwapRateRows {
    resource: Option<OtlpResource>,
    ctx: RowMaterializeContext,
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
    if method != axum::http::Method::POST {
        return None;
    }
    route_ending(
        path,
        &[
            (
                "/otlp/v1/traces",
                IngestRoute::new("traces", TelemetryIngestSurface::OtelTraces.as_slug()),
            ),
            (
                "/otlp/v1/metrics",
                IngestRoute::new("metrics", TelemetryIngestSurface::OtelMetrics.as_slug()),
            ),
            (
                "/otlp/v1/logs",
                IngestRoute::new("logs", TelemetryIngestSurface::OtelLogs.as_slug()),
            ),
            (
                "/otlp/v1/profiles",
                IngestRoute::new("profiles", TelemetryIngestSurface::OtelProfiles.as_slug()),
            ),
        ],
    )
}

/// Records that the key was used, after its request was taken, without
/// holding the answer for it (Node's `TelemetryIngestionKeyLastUsed.stamp`).
pub(crate) fn stamp_key_used(svc: &Arc<OtlpIngestService>, ingestion_key_id: &str) {
    let key_lookup = Arc::clone(&svc.key_lookup);
    let ingestion_key_id = ingestion_key_id.to_string();
    ou_runtime::requests::spawn(async move { key_lookup.mark_used(&ingestion_key_id).await });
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

    // Step 11d: Decompress under 64 MiB output cap + zstd windowLog 24 cap, within the per-pod
    // decode byte budget (#14693).
    let UnpackedBody {
        bytes: decompressed,
        lease: decode_lease,
    } = match unpack_within_budget(
        &decode_budget::global(),
        &authorized.policy.project_id,
        signal,
        is_pb,
        &wire_bytes,
        encoding,
        svc.max_decompressed_bytes,
    )
    .await
    {
        Ok(body) => body,
        Err(BodyRefusal::NoRoom(err)) => {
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
        Err(BodyRefusal::Packing(err)) => return decompress_error_response(&err),
        Err(BodyRefusal::Records(err)) => {
            return refused_records_response(&authorized.policy.project_id, signal, err)
        }
    };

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
        Err(err) => refused_records_response(&authorized.policy.project_id, signal, err),
    }
}

/// The answer to a request of a project whose records were not taken.
fn refused_records_response(
    project_id: &str,
    signal: BudgetSignal,
    refusal: IngestProcessError,
) -> Response {
    match refusal {
        IngestProcessError::Decode(err) => {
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
        IngestProcessError::TooLarge(err) => {
            telemetry_ingest::count_rejected(signal.slug(), "otlp", "payload_too_large");
            crate::unpacked::note_request_refused(project_id, &err);
            let payload = serde_json::json!({
                "error": "payload-too-large",
                "message": err.to_string(),
            });
            build_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "application/json",
                Vec::new(),
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        IngestProcessError::ScrubUnavailable(_) => {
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
        IngestProcessError::Wal(WalWriterError::TooManyPastDays(err)) => {
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from(err.seconds))];
            let payload = serde_json::json!({
                "error": "too-many-past-days",
                "message": err.to_string(),
            });
            build_response(
                StatusCode::TOO_MANY_REQUESTS,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        IngestProcessError::Wal(WalWriterError::Backpressure {
            status_code,
            message,
        }) => {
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
        IngestProcessError::ServiceUnresolved(_) | IngestProcessError::SettingsUnavailable(_) => {
            let retry_hdr = vec![(header::RETRY_AFTER, HeaderValue::from_static("5"))];
            let error = match refusal {
                IngestProcessError::ServiceUnresolved(_) => "service-unresolved",
                _ => "project-settings-unavailable",
            };
            let payload = serde_json::json!({
                "error": error,
                "message": SERVICE_UNRESOLVED_MESSAGE,
            });
            build_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "application/json",
                retry_hdr,
                serde_json::to_vec(&payload).unwrap_or_default(),
            )
        }
        IngestProcessError::Wal(err) => {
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
