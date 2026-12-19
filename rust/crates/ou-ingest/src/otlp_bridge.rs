//! Unified bridge translating compatible & secondary protocol payloads through
//! `ou-telemetry`'s full OTLP pipeline (or canonical ClickHouse V3 row materializers
//! when running with an in-memory buffer).
//!
//! Ensures every secondary/compatible protocol:
//! 1. Enforces project & key ingestion byte budgets (`IngestionBudgetGate`), and
//!    through the OTLP pipeline those of its resources' teams and labels.
//! 2. Runs drop filters, fail-closed scrub rules, log/trace/metric pipelines,
//!    service auto-resolution, retention configuration, exception extraction, and
//!    entity correlation whenever `TelemetryState::otlp_service` is attached.
//! 3. Always produces schema-valid ClickHouse V3 rows (`_id`, `createdAt`,
//!    non-zero `retentionDate`, `primaryEntityId`, canonical 7-word `severityText`,
//!    `entityKeys`, `attributeKeys`) even in lightweight/in-memory setups.

use crate::auth::{KeyType, TelemetryKeyPolicy, TelemetryState};
use crate::wire::{
    header_str, json_error_with_retry_after, write_ch_rows, write_rows_http, WireCodecError,
};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_ch::IngestBuffer;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, BudgetRefusal, BudgetRefusalKind, BudgetSignal,
    IngestionBudgetGate, TelemetryIngestSurface, TelemetryIngestionKeyPolicy,
    TelemetryIngestionKeyType,
};
use ou_telemetry::correlation::extract_resource_entity_keys;
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::ingest_refusals::count_budget_refusal;
use ou_telemetry::key_refusals::RefusedKey;
use ou_telemetry::otlp_codec::{
    log_record_to_row, metric_to_rows, profile_to_rows, span_to_row, AnyValue, KeyValue,
    OtlpLogsRequest, OtlpMetricsRequest, OtlpProfilesRequest, OtlpResource, OtlpTracesRequest,
    RowMaterializeContext,
};
use ou_telemetry::otlp_http::{
    IngestProcessError, OtlpIngestService, SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
};
use ou_telemetry::pipelines::is_reserved_metric_name;
use ou_telemetry::span_repair::apply_span_repairs;
use ou_telemetry::special_logs::apply_special_log_parsers;
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// Default telemetry retention period in days when no per-project/service override applies.
pub const DEFAULT_TELEMETRY_RETENTION_DAYS: i64 = 15;
/// Default fallback service name when no `service.name` resource attribute is provided.
pub const UNKNOWN_SERVICE_NAME: &str = "Unknown Service";

/// Header used by OneUptime clients and compatible protocols to override `service.name`.
pub const HEADER_SERVICE_NAME: &str = "x-oneuptime-service-name";

/// Converts a `KeyValue` string attribute cleanly.
pub fn kv_str(key: impl Into<String>, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::String(value.into()),
    }
}

/// Converts a `KeyValue` integer attribute cleanly.
pub fn kv_int(key: impl Into<String>, value: i64) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::Int(value),
    }
}

/// Converts a `KeyValue` floating-point attribute cleanly.
pub fn kv_double(key: impl Into<String>, value: f64) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::Double(value),
    }
}

/// Converts a `KeyValue` boolean attribute cleanly.
pub fn kv_bool(key: impl Into<String>, value: bool) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::Bool(value),
    }
}

/// Converts a `DateTime<Utc>` into unsigned Unix nanoseconds (clamped at 0).
pub fn datetime_to_unix_nano(dt: DateTime<Utc>) -> u64 {
    dt.timestamp_nanos_opt()
        .and_then(|n| u64::try_from(n).ok())
        .unwrap_or(0)
}

/// Formats a `DateTime<Utc>` for ClickHouse `DateTime` (`YYYY-MM-DD HH:MM:SS`).
pub fn format_ch_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Formats a `DateTime<Utc>` for ClickHouse `DateTime64(9)` (`YYYY-MM-DD HH:MM:SS.nnnnnnnnn`).
pub fn format_ch_datetime64(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

/// Computes a ClickHouse `retentionDate` `days` after `base` (the default for `days` below 1, and
/// at most the longest a retention may be set to).
pub fn format_ch_retention_date(base: DateTime<Utc>, days: i64) -> String {
    let clamped = if days <= 0 {
        DEFAULT_TELEMETRY_RETENTION_DAYS
    } else {
        days.min(ou_telemetry::TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS)
    };
    format_ch_datetime(base + ChronoDuration::days(clamped))
}

/// Reads optional trimmed `x-oneuptime-service-name` header.
pub fn service_name_header(headers: &HeaderMap) -> Option<&str> {
    header_str(headers, HEADER_SERVICE_NAME)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// Builds an `AuthorizedIngest` bridge struct from `ou-ingest`'s [`TelemetryKeyPolicy`].
pub fn authorized_from_policy(policy: &TelemetryKeyPolicy) -> AuthorizedIngest {
    let key_type = match policy.key_type {
        KeyType::Server => TelemetryIngestionKeyType::Server,
        KeyType::Browser => TelemetryIngestionKeyType::Browser,
        KeyType::Mobile => TelemetryIngestionKeyType::Mobile,
    };
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: policy.project_id.clone(),
            ingestion_key_id: policy.id.clone(),
            key_type,
            is_enabled: policy.enabled,
            expires_at: None,
            allowed_origins: policy.allowed_origins.clone(),
            pinned_service_name: policy.pinned_service_name.clone(),
            requests_per_minute_limit: policy.requests_per_minute_limit,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    }
}

/// Builds a synthetic `AuthorizedIngest` for non-key-authenticated project feeds
/// (e.g. AWS Firehose, GCP Pub/Sub, IoT device credentials, internal probe streams).
pub fn synthetic_project_authorized(
    project_id: &str,
    source_id: &str,
    pinned_service_name: Option<String>,
) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            project_id: project_id.to_string(),
            ingestion_key_id: source_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            pinned_service_name,
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    }
}

/// What becomes of a batch over its project's or key's budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverBudget {
    /// Its surface carries the one signal, so the sender is told: `403` for a
    /// daily budget that is used up, which no retry can meet, and `429` with
    /// a `Retry-After` for a per-second rate. The refusal is counted under the
    /// surface the batch came by.
    Refused(TelemetryIngestSurface),
    /// Its surface may carry several signals (Splunk HEC, Datadog, Sentry),
    /// or nobody can be told (MQTT, a cloud's stream): the signal's part is
    /// dropped, and counted as dropped, and the rest is taken. No per-second
    /// rate applies, since a burst over one would only be lost.
    Dropped,
}

/// The budget gate, if one is wired.
pub fn budget_gate(state: &TelemetryState) -> Option<&dyn IngestionBudgetGate> {
    gate_of(state.budget_gate.as_deref(), state.otlp_service.as_deref())
}

fn gate_of<'a>(
    gate: Option<&'a dyn IngestionBudgetGate>,
    otlp_service: Option<&'a OtlpIngestService>,
) -> Option<&'a dyn IngestionBudgetGate> {
    gate.or_else(|| otlp_service.map(|svc| svc.budget_gate.as_ref()))
}

/// What a sender over its budget is answered
/// (`sendTelemetryIngestionBudgetRefusal`, as every surface but OTLP's).
fn budget_refusal_response(refusal: &BudgetRefusal) -> Response {
    let (status, error) = match refusal.kind {
        BudgetRefusalKind::RateLimited => (StatusCode::TOO_MANY_REQUESTS, "rate-limited"),
        BudgetRefusalKind::DailyBudgetExhausted => {
            (StatusCode::FORBIDDEN, "daily-budget-exhausted")
        }
    };
    let mut body = json!({
        "error": error,
        "message": refusal.message,
        "resetsAt": refusal.resets_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    });
    let Some(seconds) = refusal.retry_after_seconds.map(|seconds| seconds.max(1)) else {
        return (status, Json(body)).into_response();
    };
    body["retryAfterSeconds"] = json!(seconds);
    let mut response = (status, Json(body)).into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    response
}

/// Counts a batch against the daily and per-second budgets of its project and
/// key, if a gate is wired: what it was counted at, or none when it is over
/// one and dropped.
pub async fn count_batch(
    gate: Option<&dyn IngestionBudgetGate>,
    project_id: &str,
    ingestion_key_id: &str,
    signal: BudgetSignal,
    bytes: u64,
    over_budget: OverBudget,
) -> Result<Option<BatchCount>, Response> {
    let bytes = bytes.max(1);
    let Some(gate) = gate else {
        return Ok(Some(BatchCount {
            bytes,
            charge: None,
        }));
    };
    let decided = match over_budget {
        OverBudget::Refused(_) => {
            gate.admit(project_id, ingestion_key_id, signal, bytes)
                .await
        }
        OverBudget::Dropped => {
            gate.admit_or_drop(project_id, ingestion_key_id, signal, bytes)
                .await
        }
    };
    match (decided, over_budget) {
        (Ok(charge), _) => Ok(Some(BatchCount { bytes, charge })),
        (Err(refusal), OverBudget::Refused(surface)) => {
            let key = RefusedKey {
                project_id,
                ingestion_key_id,
            };
            count_budget_refusal(Some(key), surface, signal, &refusal);
            Err(budget_refusal_response(&refusal))
        }
        (Err(_), OverBudget::Dropped) => {
            tracing::debug!(
                project_id,
                signal = signal.slug(),
                "Dropped a batch: its ingestion budget is used up"
            );
            Ok(None)
        }
    }
}

/// [`count_batch`] for a sender nobody can answer: what it was counted at, or
/// none when it is dropped.
async fn count_unanswered_batch(
    gate: Option<&dyn IngestionBudgetGate>,
    project_id: &str,
    source_id: &str,
    signal: BudgetSignal,
    bytes: u64,
) -> Option<BatchCount> {
    count_batch(
        gate,
        project_id,
        source_id,
        signal,
        bytes,
        OverBudget::Dropped,
    )
    .await
    .ok()
    .flatten()
}

fn map_ingest_process_error(err: IngestProcessError) -> Response {
    match err {
        IngestProcessError::Decode(e) => {
            crate::wire::json_refusal(StatusCode::BAD_REQUEST, e.to_string())
        }
        IngestProcessError::ScrubUnavailable(e) => json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            e.to_string(),
            SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
        ),
        IngestProcessError::Wal(e) => json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            e.to_string(),
            SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
        ),
        IngestProcessError::ServiceUnresolved(e) => json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            e.to_string(),
            SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
        ),
    }
}

fn build_standalone_context(
    project_id: &str,
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> RowMaterializeContext {
    let mut res_map = BTreeMap::new();
    if let Some(res) = resource {
        for kv in &res.attributes {
            res_map.insert(kv.key.clone(), kv.value.to_attr_string());
        }
    }
    if let Some(svc) = pinned_service
        .or(header_service)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        res_map.insert("service.name".to_string(), svc.to_string());
    }
    let service_name = res_map
        .get("service.name")
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| UNKNOWN_SERVICE_NAME.to_string());
    let (entity_keys, scalar_entity_keys) = extract_resource_entity_keys(project_id, &res_map);
    let mut resource_stamps = BTreeMap::new();
    resource_stamps.insert("oneuptime.service.id".to_string(), project_id.to_string());
    resource_stamps.insert("oneuptime.service.name".to_string(), service_name);
    RowMaterializeContext {
        project_id: project_id.to_string(),
        primary_entity_id: project_id.to_string(),
        primary_entity_type: "Service".to_string(),
        entity_keys,
        scalar_entity_keys,
        resource_stamps,
        retention_days: DEFAULT_TELEMETRY_RETENTION_DAYS,
        now,
    }
}

fn ensure_service_resource(
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
) -> Option<OtlpResource> {
    let override_svc = pinned_service
        .or(header_service)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (resource, override_svc) {
        (Some(res), None) => Some(res.clone()),
        (Some(res), Some(svc)) => {
            let mut out = res.clone();
            out.attributes.retain(|kv| kv.key != "service.name");
            out.attributes.push(kv_str("service.name", svc));
            Some(out)
        }
        (None, Some(svc)) => Some(OtlpResource {
            attributes: vec![kv_str("service.name", svc)],
            dropped_attributes_count: 0,
        }),
        (None, None) => None,
    }
}

/// Materializes an [`OtlpLogsRequest`] into ClickHouse `LogItemV3` JSON rows directly
/// (used when `TelemetryState::otlp_service` is not wired, e.g., in-memory tests).
pub fn materialize_otlp_logs_to_json(
    project_id: &str,
    req: &OtlpLogsRequest,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut out = Vec::new();
    for rl in &req.resource_logs {
        let effective_res =
            ensure_service_resource(rl.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(
            project_id,
            effective_res.as_ref(),
            pinned_service,
            header_service,
            now,
        );
        for sl in &rl.scope_logs {
            for record in &sl.log_records {
                let mut row =
                    log_record_to_row(record, effective_res.as_ref(), sl.scope.as_ref(), &ctx);
                apply_special_log_parsers(&mut row, record.time_unix_nano > 0);
                if let Ok(val) = serde_json::to_value(&row) {
                    out.push(val);
                }
            }
        }
    }
    out
}

/// Materializes an [`OtlpTracesRequest`] into `(SpanItemV3 rows, ExceptionItemV3 rows)` JSON values.
pub fn materialize_otlp_traces_to_json(
    project_id: &str,
    req: &OtlpTracesRequest,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> (Vec<Value>, Vec<Value>) {
    let mut spans_out = Vec::new();
    let mut exc_out = Vec::new();
    for rs in &req.resource_spans {
        let effective_res =
            ensure_service_resource(rs.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(
            project_id,
            effective_res.as_ref(),
            pinned_service,
            header_service,
            now,
        );
        for ss in &rs.scope_spans {
            for span in &ss.spans {
                let mut row = span_to_row(span, effective_res.as_ref(), ss.scope.as_ref(), &ctx);
                if !apply_span_repairs(&mut row) {
                    continue;
                }
                let extracted =
                    extract_exceptions_from_span(&row, None, "", now, ctx.retention_days);
                for exc in extracted {
                    if let Ok(val) = serde_json::to_value(&exc) {
                        exc_out.push(val);
                    }
                }
                if let Ok(val) = serde_json::to_value(&row) {
                    spans_out.push(val);
                }
            }
        }
    }
    (spans_out, exc_out)
}

/// Materializes an [`OtlpMetricsRequest`] into ClickHouse `MetricItemV3` JSON rows.
/// Rejects OneUptime-reserved metric names unless `allow_reserved_names` is `true`
/// (e.g., internal `oneuptime.kubernetes.cost.*` series generated by OneUptime itself).
pub fn materialize_otlp_metrics_to_json(
    project_id: &str,
    req: &OtlpMetricsRequest,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
    allow_reserved_names: bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    for rm in &req.resource_metrics {
        let effective_res =
            ensure_service_resource(rm.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(
            project_id,
            effective_res.as_ref(),
            pinned_service,
            header_service,
            now,
        );
        for sm in &rm.scope_metrics {
            for metric in &sm.metrics {
                if !allow_reserved_names && is_reserved_metric_name(&metric.name) {
                    continue;
                }
                let rows = metric_to_rows(metric, effective_res.as_ref(), sm.scope.as_ref(), &ctx);
                for row in rows {
                    if let Ok(val) = serde_json::to_value(&row) {
                        out.push(val);
                    }
                }
            }
        }
    }
    out
}

/// Materializes an [`OtlpProfilesRequest`] into `(ProfileItemV3, ProfileSampleItemV3, ProfileStackV1)`.
pub fn materialize_otlp_profiles_to_json(
    project_id: &str,
    req: &OtlpProfilesRequest,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let mut profiles = Vec::new();
    let mut samples = Vec::new();
    let mut stacks = Vec::new();
    for rp in &req.resource_profiles {
        let effective_res =
            ensure_service_resource(rp.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(
            project_id,
            effective_res.as_ref(),
            pinned_service,
            header_service,
            now,
        );
        for sp in &rp.scope_profiles {
            for prof in &sp.profiles {
                let (p_row, s_rows, st_rows) = profile_to_rows(
                    prof,
                    &req.dictionary,
                    effective_res.as_ref(),
                    sp.scope.as_ref(),
                    &ctx,
                );
                if let Ok(val) = serde_json::to_value(&p_row) {
                    profiles.push(val);
                }
                for s in s_rows {
                    if let Ok(val) = serde_json::to_value(&s) {
                        samples.push(val);
                    }
                }
                for st in st_rows {
                    if let Ok(val) = serde_json::to_value(&st) {
                        stacks.push(val);
                    }
                }
            }
        }
    }
    (profiles, samples, stacks)
}

/// Ingests an [`OtlpLogsRequest`] through the budget gate and full `OtlpIngestService`
/// (when wired) or canonical ClickHouse V3 buffer materializer.
pub async fn ingest_otlp_logs(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    req: &OtlpLogsRequest,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let Some(counted) = count_batch(
        budget_gate(state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::Logs,
        payload_bytes,
        over_budget,
    )
    .await?
    else {
        return Ok(0);
    };
    let svc_hdr = service_name_header(headers);
    if let Some(ref svc) = state.otlp_service {
        let auth = authorized_from_policy(policy).counted(counted);
        let stats = svc
            .ingest_typed_logs(&auth, req, svc_hdr)
            .await
            .map_err(map_ingest_process_error)?;
        return Ok(stats.accepted_rows);
    }
    let rows = materialize_otlp_logs_to_json(
        &policy.project_id,
        req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
    );
    let count = rows.len();
    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpLogsRequest`] for a project without an HTTP `TelemetryKeyPolicy`
/// (e.g., AWS Firehose, GCP Pub/Sub, Syslog UDP/TCP listener), that arrived at
/// `payload_bytes`. Its sender cannot be told of a budget, so over one that is
/// used up it is dropped.
pub async fn ingest_otlp_logs_raw(
    state: &TelemetryState,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: &OtlpLogsRequest,
    payload_bytes: u64,
) -> Result<usize, WireCodecError> {
    let Some(counted) = count_unanswered_batch(
        budget_gate(state),
        project_id,
        source_id,
        BudgetSignal::Logs,
        payload_bytes,
    )
    .await
    else {
        return Ok(0);
    };
    if let Some(ref svc) = state.otlp_service {
        let auth = synthetic_project_authorized(project_id, source_id, None).counted(counted);
        let stats = svc
            .ingest_typed_logs(&auth, req, service_name_override)
            .await
            .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
        return Ok(stats.accepted_rows);
    }
    let rows =
        materialize_otlp_logs_to_json(project_id, req, None, service_name_override, Utc::now());
    let count = rows.len();
    write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpLogsRequest`] directly to an `IngestBuffer` or `OtlpIngestService`, as
/// [`ingest_otlp_metrics_raw`] does metrics: logs a background job read itself (an Azure
/// connection's event hubs), that came to `payload_bytes`. Its sender cannot be told of a
/// budget, so over one that is used up they are dropped.
pub async fn ingest_otlp_logs_into(
    buffer: &dyn IngestBuffer,
    otlp_service: Option<&OtlpIngestService>,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: &OtlpLogsRequest,
    payload_bytes: u64,
) -> Result<usize, WireCodecError> {
    if let Some(svc) = otlp_service {
        let Some(counted) = count_unanswered_batch(
            gate_of(None, otlp_service),
            project_id,
            source_id,
            BudgetSignal::Logs,
            payload_bytes,
        )
        .await
        else {
            return Ok(0);
        };
        let auth = synthetic_project_authorized(project_id, source_id, None).counted(counted);
        let stats = svc
            .ingest_typed_logs(&auth, req, service_name_override)
            .await
            .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
        return Ok(stats.accepted_rows);
    }
    let rows =
        materialize_otlp_logs_to_json(project_id, req, None, service_name_override, Utc::now());
    let count = rows.len();
    write_ch_rows(buffer, "LogItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpTracesRequest`] through the budget gate and full `OtlpIngestService`
/// (when wired) or canonical ClickHouse V3 buffer materializer (writing both `SpanItemV3`
/// and extracted `ExceptionItemV3`).
pub async fn ingest_otlp_traces(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    req: &OtlpTracesRequest,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let Some(counted) = count_batch(
        budget_gate(state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::Traces,
        payload_bytes,
        over_budget,
    )
    .await?
    else {
        return Ok(0);
    };
    let svc_hdr = service_name_header(headers);
    if let Some(ref svc) = state.otlp_service {
        let auth = authorized_from_policy(policy).counted(counted);
        let stats = svc
            .ingest_typed_traces(&auth, req, svc_hdr)
            .await
            .map_err(map_ingest_process_error)?;
        return Ok(stats.accepted_rows);
    }
    let (span_rows, exc_rows) = materialize_otlp_traces_to_json(
        &policy.project_id,
        req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
    );
    let count = span_rows.len();
    write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;
    write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpMetricsRequest`] through the budget gate and full `OtlpIngestService`
/// (when wired) or canonical ClickHouse V3 buffer materializer.
pub async fn ingest_otlp_metrics(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    req: &OtlpMetricsRequest,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let Some(counted) = count_batch(
        budget_gate(state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::Metrics,
        payload_bytes,
        over_budget,
    )
    .await?
    else {
        return Ok(0);
    };
    let svc_hdr = service_name_header(headers);
    if let Some(ref svc) = state.otlp_service {
        let auth = authorized_from_policy(policy).counted(counted);
        let stats = svc
            .ingest_typed_metrics(&auth, req, svc_hdr)
            .await
            .map_err(map_ingest_process_error)?;
        return Ok(stats.accepted_rows);
    }
    let rows = materialize_otlp_metrics_to_json(
        &policy.project_id,
        req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
        false,
    );
    let count = rows.len();
    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpMetricsRequest`] directly to an `IngestBuffer` or `OtlpIngestService`
/// (used by MQTT, Firehose, Azure Event Hubs, and internal Kubernetes cost metrics), that
/// arrived at `payload_bytes`. Its sender cannot be told of a budget, so over one that is
/// used up it is dropped; what OneUptime works out itself, under its reserved names, counts
/// against none.
#[allow(clippy::too_many_arguments)]
pub async fn ingest_otlp_metrics_raw(
    buffer: &dyn IngestBuffer,
    otlp_service: Option<&OtlpIngestService>,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: &OtlpMetricsRequest,
    allow_reserved_names: bool,
    payload_bytes: u64,
) -> Result<usize, WireCodecError> {
    if !allow_reserved_names {
        if let Some(svc) = otlp_service {
            let Some(counted) = count_unanswered_batch(
                gate_of(None, otlp_service),
                project_id,
                source_id,
                BudgetSignal::Metrics,
                payload_bytes,
            )
            .await
            else {
                return Ok(0);
            };
            let auth = synthetic_project_authorized(project_id, source_id, None).counted(counted);
            let stats = svc
                .ingest_typed_metrics(&auth, req, service_name_override)
                .await
                .map_err(|e| WireCodecError::Decompression(e.to_string()))?;
            return Ok(stats.accepted_rows);
        }
    }
    let rows = materialize_otlp_metrics_to_json(
        project_id,
        req,
        None,
        service_name_override,
        Utc::now(),
        allow_reserved_names,
    );
    let count = rows.len();
    write_ch_rows(buffer, "MetricItemV3", &rows).await?;
    Ok(count)
}

/// [`ingest_otlp_metrics_raw`] of OneUptime's own reserved series, each row kept `retention_days`
/// from its own time rather than from now: a Kubernetes cost metric from the start of its window,
/// as Node's `KubernetesCostIngestService` stamped it.
pub async fn ingest_reserved_metrics_kept_from_their_time(
    buffer: &dyn IngestBuffer,
    project_id: &str,
    req: &OtlpMetricsRequest,
    retention_days: i64,
) -> Result<usize, WireCodecError> {
    let now = Utc::now();
    let mut rows = materialize_otlp_metrics_to_json(project_id, req, None, None, now, true);
    for row in &mut rows {
        let time = row
            .get("time")
            .and_then(Value::as_str)
            .and_then(|text| {
                chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f").ok()
            })
            .map_or(now, |at| at.and_utc());
        if let Some(row) = row.as_object_mut() {
            row.insert(
                "retentionDate".to_string(),
                Value::String(format_ch_retention_date(time, retention_days)),
            );
        }
    }
    let count = rows.len();
    write_ch_rows(buffer, "MetricItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpProfilesRequest`] through the budget gate and full `OtlpIngestService`
/// (when wired) or canonical ClickHouse V3 buffer materializer.
pub async fn ingest_otlp_profiles(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    req: &OtlpProfilesRequest,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let Some(counted) = count_batch(
        budget_gate(state),
        &policy.project_id,
        &policy.id,
        BudgetSignal::Profiles,
        payload_bytes,
        over_budget,
    )
    .await?
    else {
        return Ok(0);
    };
    let svc_hdr = service_name_header(headers);
    if let Some(ref svc) = state.otlp_service {
        let auth = authorized_from_policy(policy).counted(counted);
        let stats = svc
            .ingest_typed_profiles(&auth, req, svc_hdr)
            .await
            .map_err(map_ingest_process_error)?;
        return Ok(stats.accepted_rows);
    }
    let (profiles, samples, stacks) = materialize_otlp_profiles_to_json(
        &policy.project_id,
        req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
    );
    let sample_count = samples.len();
    write_rows_http(state.ingest_buffer.as_ref(), "ProfileItemV3", &profiles).await?;
    write_rows_http(
        state.ingest_buffer.as_ref(),
        "ProfileSampleItemV3",
        &samples,
    )
    .await?;
    write_rows_http(state.ingest_buffer.as_ref(), "ProfileStackV1", &stacks).await?;
    Ok(sample_count)
}
