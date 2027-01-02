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
//!    `entityKeys`) even in lightweight/in-memory setups.

use crate::auth::{KeyType, TelemetryKeyPolicy, TelemetryState};
use crate::wire::{json_error_with_retry_after, write_ch_rows, write_rows_http, WireCodecError};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_config::js;
use ou_db_ch::IngestBuffer;
use ou_runtime::turns::BYTES_IN_PLACE;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, BudgetRefusal, BudgetRefusalKind, BudgetSignal,
    IngestionBudgetGate, TelemetryIngestSurface, TelemetryIngestionKeyPolicy,
    TelemetryIngestionKeyType,
};
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::ingest_refusals::count_budget_refusal;
use ou_telemetry::kept_times::{kept_unix_nano, say_left_out};
use ou_telemetry::key_refusals::RefusedKey;
use ou_telemetry::otlp_codec::{
    log_record_to_row, metric_to_rows, profile_to_rows, span_to_row, AnyValue, KeyValue,
    OtlpLogsRequest, OtlpMetricsRequest, OtlpProfilesRequest, OtlpResource, OtlpTracesRequest,
    RowMaterializeContext,
};
use ou_telemetry::otlp_http::{
    IngestProcessError, OtlpIngestService, SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
    SERVICE_UNRESOLVED_MESSAGE,
};
use ou_telemetry::pipelines::is_reserved_metric_name;
use ou_telemetry::resource_entities::{attribute_texts, extract_resource_entity_keys};
use ou_telemetry::span_repair::{apply_span_repairs, repair_request};
use ou_telemetry::special_logs::apply_special_log_parsers;
use ou_telemetry::wal_writer::WalWriterError;
use serde_json::{json, Value};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::Future;

/// Default telemetry retention period in days when no per-project/service override applies.
pub const DEFAULT_TELEMETRY_RETENTION_DAYS: i64 = 15;
/// Default fallback service name when no `service.name` resource attribute is provided.
pub const UNKNOWN_SERVICE_NAME: &str = "Unknown Service";

/// Converts a `KeyValue` string attribute cleanly.
pub fn kv_str(key: impl Into<String>, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::String(value.into()),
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

/// The service a request's `x-oneuptime-service-name` header names, read as the OpenTelemetry
/// endpoints read it: none when the header is missing or blank.
pub fn service_name_header(headers: &HeaderMap) -> Option<String> {
    let name = ou_telemetry::service_name_header(headers)?;
    stated(Some(&name)).map(str::to_string)
}

/// `name` without the space around it, if it names anything.
fn stated(name: Option<&str>) -> Option<&str> {
    name.map(js::trim).filter(|name| !name.is_empty())
}

/// `policy` for a request whose `x-oneuptime-service-name` header names the service of everything
/// in it, as the guides of Fluentd and of the compatible endpoints say: it is filed as with a key
/// pinned to that service, whatever its records say. A key pinned to a service keeps to that one,
/// and without the header a record is of the service it names, or of the endpoint's own.
pub(crate) fn pinned_by_header(
    mut policy: TelemetryKeyPolicy,
    headers: &HeaderMap,
) -> TelemetryKeyPolicy {
    if stated(policy.pinned_service_name.as_deref()).is_none() {
        policy.pinned_service_name = service_name_header(headers);
    }
    policy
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

/// What `read` makes of a request's body, which came to `payload_bytes`, and what that was
/// counted at: none when it holds nothing to store, or is over a budget and dropped.
///
/// A long body is counted before it is read, so that one over a budget costs no more than its
/// refusal. One that then cannot be read, or holds nothing, is settled at nothing. A short one is
/// read first, which takes two milliseconds at most: a mistake in it, or a test of the
/// connection, is answered as what it is, whatever became of the budget.
async fn read_within_budget<T>(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    signal: BudgetSignal,
    read: impl Future<Output = Result<Option<T>, Response>>,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<Option<(T, BatchCount)>, Response> {
    let gate = budget_gate(state);
    let (project_id, key_id) = (&policy.project_id, &policy.id);
    let count = count_batch(gate, project_id, key_id, signal, payload_bytes, over_budget);
    if payload_bytes <= BYTES_IN_PLACE as u64 {
        let Some(req) = read.await? else {
            return Ok(None);
        };
        return Ok(count.await?.map(|counted| (req, counted)));
    }
    let Some(counted) = count.await? else {
        return Ok(None);
    };
    match read.await {
        Ok(Some(req)) => Ok(Some((req, counted))),
        nothing => {
            if let (Some(gate), Some(charge)) = (gate, &counted.charge) {
                gate.settle_charge(charge, 0).await;
            }
            nothing.map(|_| None)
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
        IngestProcessError::TooLarge(e) => crate::wire::map_wire_codec_error(e.into()),
        // Why is in the server's log.
        IngestProcessError::ScrubUnavailable(_) | IngestProcessError::SettingsUnavailable(_) => {
            json_error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                SERVICE_UNRESOLVED_MESSAGE,
                SERVICE_UNAVAILABLE_RETRY_AFTER_SECS,
            )
        }
        IngestProcessError::Wal(WalWriterError::TooManyPastDays(e)) => {
            crate::wire::too_many_past_days(&e)
        }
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
    now: DateTime<Utc>,
) -> RowMaterializeContext {
    let texts = attribute_texts(resource.map_or(&[][..], |res| &res.attributes));
    let service_name = texts
        .get("service.name")
        .cloned()
        .unwrap_or_else(|| UNKNOWN_SERVICE_NAME.to_string());
    let (entity_keys, scalar_entity_keys) = extract_resource_entity_keys(project_id, &texts);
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

/// `resource` with the service it is filed under, chosen as the telemetry service chooses it: the
/// one the key is pinned to, else its own, else the one the request's header names.
pub(crate) fn ensure_service_resource(
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
) -> Option<OtlpResource> {
    let names_a_service = |kv: &KeyValue| {
        kv.key == "service.name" && matches!(&kv.value, AnyValue::String(name) if !name.is_empty())
    };
    let has_its_own = resource.is_some_and(|res| res.attributes.iter().any(names_a_service));
    let of_the_header = stated(header_service).filter(|_| !has_its_own);
    match (resource, stated(pinned_service).or(of_the_header)) {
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
        let ctx = build_standalone_context(project_id, effective_res.as_ref(), now);
        for sl in &rl.scope_logs {
            for record in &sl.log_records {
                let mut row =
                    log_record_to_row(record, effective_res.as_ref(), sl.scope.as_ref(), &ctx);
                let has_time = kept_unix_nano(record.time_unix_nano, now).is_some();
                apply_special_log_parsers(&mut row, has_time);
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
    let req = repair_request(Cow::Borrowed(req));
    for rs in &req.resource_spans {
        let effective_res =
            ensure_service_resource(rs.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(project_id, effective_res.as_ref(), now);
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

/// Materializes an [`OtlpMetricsRequest`] into ClickHouse `MetricItemV3` JSON rows. The names
/// OneUptime keeps for metrics of its own are left out, and so are points for their time.
pub fn materialize_otlp_metrics_to_json(
    project_id: &str,
    req: &OtlpMetricsRequest,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut out = Vec::new();
    let mut too_old = 0;
    for rm in &req.resource_metrics {
        let effective_res =
            ensure_service_resource(rm.resource.as_ref(), pinned_service, header_service);
        let ctx = build_standalone_context(project_id, effective_res.as_ref(), now);
        for sm in &rm.scope_metrics {
            for metric in &sm.metrics {
                if is_reserved_metric_name(&metric.name) {
                    continue;
                }
                let rows = metric_to_rows(metric, effective_res.as_ref(), sm.scope.as_ref(), &ctx);
                too_old += metric.data.point_count().saturating_sub(rows.len());
                for row in rows {
                    if let Ok(val) = serde_json::to_value(&row) {
                        out.push(val);
                    }
                }
            }
        }
    }
    say_left_out(project_id, "metric points", too_old);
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
        let ctx = build_standalone_context(project_id, effective_res.as_ref(), now);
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

/// Ingests the [`OtlpLogsRequest`] that `read` makes of a request's body, if it holds any logs,
/// through the budget gate, which a long body has to pass before it is read, and full
/// `OtlpIngestService` (when wired) or canonical ClickHouse V3 buffer materializer.
pub async fn ingest_otlp_logs(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    read: impl Future<Output = Result<Option<OtlpLogsRequest>, Response>>,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let signal = BudgetSignal::Logs;
    let admitted = read_within_budget(state, policy, signal, read, payload_bytes, over_budget);
    let Some((req, counted)) = admitted.await? else {
        return Ok(0);
    };
    let named = service_name_header(headers);
    let svc_hdr = named.as_deref();
    if let Some(ref svc) = state.otlp_service {
        let auth = authorized_from_policy(policy).counted(counted);
        let stored = if over_budget == OverBudget::Refused(TelemetryIngestSurface::Syslog) {
            svc.ingest_posted_syslog(&auth, req, svc_hdr).await
        } else {
            svc.ingest_typed_logs(&auth, req, svc_hdr).await
        };
        return Ok(stored.map_err(map_ingest_process_error)?.accepted_rows);
    }
    let rows = materialize_otlp_logs_to_json(
        &policy.project_id,
        &req,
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
pub async fn ingest_otlp_logs_raw<'a>(
    state: &TelemetryState,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: impl Into<Cow<'a, OtlpLogsRequest>>,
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
            .map_err(|e| WireCodecError::NotStored(e.to_string()))?;
        return Ok(stats.accepted_rows);
    }
    let rows = materialize_otlp_logs_to_json(
        project_id,
        &req.into(),
        None,
        service_name_override,
        Utc::now(),
    );
    let count = rows.len();
    write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpLogsRequest`] directly to an `IngestBuffer` or `OtlpIngestService`, as
/// [`ingest_otlp_metrics_raw`] does metrics: logs a background job read itself (an Azure
/// connection's event hubs), that came to `payload_bytes`. Its sender cannot be told of a
/// budget, so over one that is used up they are dropped.
pub async fn ingest_otlp_logs_into<'a>(
    buffer: &dyn IngestBuffer,
    otlp_service: Option<&OtlpIngestService>,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: impl Into<Cow<'a, OtlpLogsRequest>>,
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
            .map_err(|e| WireCodecError::NotStored(e.to_string()))?;
        return Ok(stats.accepted_rows);
    }
    let rows = materialize_otlp_logs_to_json(
        project_id,
        &req.into(),
        None,
        service_name_override,
        Utc::now(),
    );
    let count = rows.len();
    write_ch_rows(buffer, "LogItemV3", &rows).await?;
    Ok(count)
}

/// Ingests the [`OtlpTracesRequest`] that `read` makes of a request's body, as
/// [`ingest_otlp_logs`] does logs (writing both `SpanItemV3` and extracted `ExceptionItemV3`).
pub async fn ingest_otlp_traces(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    read: impl Future<Output = Result<Option<OtlpTracesRequest>, Response>>,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let signal = BudgetSignal::Traces;
    let admitted = read_within_budget(state, policy, signal, read, payload_bytes, over_budget);
    let Some((req, counted)) = admitted.await? else {
        return Ok(0);
    };
    let named = service_name_header(headers);
    let svc_hdr = named.as_deref();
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
        &req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
    );
    let count = span_rows.len();
    write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;
    write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_rows).await?;
    Ok(count)
}

/// Ingests the [`OtlpMetricsRequest`] that `read` makes of a request's body, as
/// [`ingest_otlp_logs`] does logs.
pub async fn ingest_otlp_metrics(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    read: impl Future<Output = Result<Option<OtlpMetricsRequest>, Response>>,
    payload_bytes: u64,
    over_budget: OverBudget,
) -> Result<usize, Response> {
    let signal = BudgetSignal::Metrics;
    let admitted = read_within_budget(state, policy, signal, read, payload_bytes, over_budget);
    let Some((req, counted)) = admitted.await? else {
        return Ok(0);
    };
    let named = service_name_header(headers);
    let svc_hdr = named.as_deref();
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
        &req,
        policy.pinned_service_name.as_deref(),
        svc_hdr,
        Utc::now(),
    );
    let count = rows.len();
    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpMetricsRequest`] directly to an `IngestBuffer` or `OtlpIngestService`
/// (used by MQTT, Firehose and Azure Event Hubs), that arrived at `payload_bytes`. Its sender
/// cannot be told of a budget, so over one that is used up it is dropped.
pub async fn ingest_otlp_metrics_raw<'a>(
    buffer: &dyn IngestBuffer,
    otlp_service: Option<&OtlpIngestService>,
    project_id: &str,
    source_id: &str,
    service_name_override: Option<&str>,
    req: impl Into<Cow<'a, OtlpMetricsRequest>>,
    payload_bytes: u64,
) -> Result<usize, WireCodecError> {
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
            .map_err(|e| WireCodecError::NotStored(e.to_string()))?;
        return Ok(stats.accepted_rows);
    }
    let rows = materialize_otlp_metrics_to_json(
        project_id,
        &req.into(),
        None,
        service_name_override,
        Utc::now(),
    );
    let count = rows.len();
    write_ch_rows(buffer, "MetricItemV3", &rows).await?;
    Ok(count)
}

/// Ingests an [`OtlpProfilesRequest`] through the budget gate and full `OtlpIngestService`
/// (when wired) or canonical ClickHouse V3 buffer materializer.
pub async fn ingest_otlp_profiles<'a>(
    state: &TelemetryState,
    policy: &TelemetryKeyPolicy,
    headers: &HeaderMap,
    req: impl Into<Cow<'a, OtlpProfilesRequest>>,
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
    let named = service_name_header(headers);
    let svc_hdr = named.as_deref();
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
        &req.into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::MemoryIngestBuffer;
    use async_trait::async_trait;
    use axum::http::header::{HeaderName, InvalidHeaderValue};
    use ou_telemetry::auth::{BudgetCharge, BudgetScope};
    use ou_telemetry::otlp_codec::{
        CodecError, InstrumentationScope, OtlpProfile, OtlpProfileSample, ProfilesDictionary,
        ResourceProfiles, ScopeProfiles,
    };
    use ou_telemetry::past_days::TooManyPastDays;
    use ou_telemetry::pipelines::ScrubRulesUnreadableError;
    use ou_telemetry::service_resolution::ServiceResolutionError;
    use std::future::ready;

    struct StubGate {
        refusal: Option<BudgetRefusal>,
    }

    #[async_trait]
    impl IngestionBudgetGate for StubGate {
        async fn admit(
            &self,
            _project_id: &str,
            _ingestion_key_id: &str,
            _signal: BudgetSignal,
            _bytes: u64,
        ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
            match &self.refusal {
                Some(r) => Err(r.clone()),
                None => Ok(None),
            }
        }

        async fn admit_or_drop(
            &self,
            _project_id: &str,
            _ingestion_key_id: &str,
            _signal: BudgetSignal,
            _bytes: u64,
        ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
            match &self.refusal {
                Some(r) => Err(r.clone()),
                None => Ok(None),
            }
        }
    }

    #[tokio::test]
    async fn otlp_bridge_helpers_budget_gates_error_mapping_and_materializers_work() {
        let now = Utc::now();
        assert_eq!(format_ch_retention_date(now, 0).len(), 19);
        assert_eq!(format_ch_retention_date(now, 99_999).len(), 19);
        assert!(format_ch_datetime64(now).contains('.'));

        for (kt, expected) in [
            (KeyType::Server, TelemetryIngestionKeyType::Server),
            (KeyType::Browser, TelemetryIngestionKeyType::Browser),
            (KeyType::Mobile, TelemetryIngestionKeyType::Mobile),
        ] {
            let pol = TelemetryKeyPolicy {
                id: "k1".to_string(),
                project_id: "p1".to_string(),
                secret_key: "sec".to_string(),
                key_type: kt,
                enabled: true,
                expired: false,
                allowed_origins: vec![],
                pinned_service_name: Some("svc".to_string()),
                requests_per_minute_limit: Some(60),
                vercel_webhook_secret: None,
            };
            assert_eq!(authorized_from_policy(&pol).policy.key_type, expected);
        }
        let synth = synthetic_project_authorized("p1", "src", Some("s".to_string()));
        assert_eq!(synth.policy.project_id, "p1");

        // count_batch: no gate, ok gate, Refused (RateLimited -> 429 + Retry-After, DailyBudgetExhausted -> 403), Dropped -> Ok(None)
        assert!(
            count_batch(None, "p1", "k1", BudgetSignal::Logs, 0, OverBudget::Dropped)
                .await
                .is_ok_and(|v| v.is_some())
        );
        let ok_gate = StubGate { refusal: None };
        assert!(count_batch(
            Some(&ok_gate),
            "p1",
            "k1",
            BudgetSignal::Metrics,
            10,
            OverBudget::Refused(TelemetryIngestSurface::OtelMetrics)
        )
        .await
        .is_ok_and(|v| v.is_some()));

        let rate_gate = StubGate {
            refusal: Some(BudgetRefusal {
                kind: BudgetRefusalKind::RateLimited,
                scope: BudgetScope::ProjectTotal,
                message: "slow down".to_string(),
                resets_at: now,
                retry_after_seconds: Some(3),
            }),
        };
        let r429 = count_batch(
            Some(&rate_gate),
            "p1",
            "k1",
            BudgetSignal::Logs,
            10,
            OverBudget::Refused(TelemetryIngestSurface::OtelLogs),
        )
        .await;
        assert!(r429.is_err());
        if let Err(resp) = r429 {
            assert_eq!(resp.status(), StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(
                resp.headers()
                    .get(header::RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()),
                Some("3")
            );
        }

        let daily_gate = StubGate {
            refusal: Some(BudgetRefusal {
                kind: BudgetRefusalKind::DailyBudgetExhausted,
                scope: BudgetScope::ProjectTotal,
                message: "quota hit".to_string(),
                resets_at: now,
                retry_after_seconds: None,
            }),
        };
        let r403 = count_batch(
            Some(&daily_gate),
            "p1",
            "k1",
            BudgetSignal::Traces,
            10,
            OverBudget::Refused(TelemetryIngestSurface::OtelTraces),
        )
        .await;
        assert!(r403.is_err());
        if let Err(resp) = r403 {
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }

        let dropped =
            count_unanswered_batch(Some(&daily_gate), "p1", "src", BudgetSignal::Metrics, 10).await;
        assert!(dropped.is_none());

        // map_ingest_process_error covers every variant
        assert_eq!(
            map_ingest_process_error(IngestProcessError::Decode(CodecError::UnexpectedEof))
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            map_ingest_process_error(IngestProcessError::ScrubUnavailable(
                ScrubRulesUnreadableError {
                    project_id: "p1".to_string(),
                    signal: "logs".to_string(),
                    reason: "db down".to_string(),
                }
            ))
            .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            map_ingest_process_error(IngestProcessError::Wal(WalWriterError::Backpressure {
                status_code: 503,
                message: "full".to_string(),
            }))
            .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        let days = WalWriterError::TooManyPastDays(TooManyPastDays { seconds: 7 });
        let refused = map_ingest_process_error(IngestProcessError::Wal(days));
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        let seconds = refused.headers().get(header::RETRY_AFTER);
        assert_eq!(seconds, Some(&HeaderValue::from(7)));
        assert_eq!(
            map_ingest_process_error(IngestProcessError::ServiceUnresolved(
                ServiceResolutionError::Store("err".to_string())
            ))
            .status(),
            StatusCode::SERVICE_UNAVAILABLE
        );

        // Its key's service comes first, then its own, then its request's, as the telemetry
        // service has it.
        let base_res = OtlpResource {
            attributes: vec![kv_str("service.name", "old")],
            dropped_attributes_count: 0,
        };
        let own = Some(&base_res);
        for (resource, pinned, header, service) in [
            (None, None, None, None),
            (None, None, Some("hdr"), Some("hdr")),
            (own, None, None, Some("old")),
            (own, None, Some("hdr"), Some("old")),
            (own, Some(" "), Some("hdr"), Some("old")),
            (own, Some("pinned"), Some("hdr"), Some("pinned")),
        ] {
            let named = ensure_service_resource(resource, pinned, header);
            let expected = service.map(|name| vec![kv_str("service.name", name)]);
            assert_eq!(
                named.map(|res| res.attributes),
                expected,
                "{pinned:?} {header:?}"
            );
        }

        // profiles materializer
        let preq = OtlpProfilesRequest {
            resource_profiles: vec![ResourceProfiles {
                resource: Some(base_res),
                scope_profiles: vec![ScopeProfiles {
                    scope: Some(InstrumentationScope::default()),
                    profiles: vec![OtlpProfile {
                        profile_id: "0123456789abcdef0123456789abcdef".to_string(),
                        samples: vec![OtlpProfileSample {
                            stack_index: 0,
                            attribute_indices: vec![],
                            link_index: 0,
                            values: vec![10],
                            timestamps_unix_nano: vec![datetime_to_unix_nano(now)],
                        }],
                        ..OtlpProfile::default()
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
            dictionary: ProfilesDictionary::default(),
        };
        let (profs, samps, _stacks) =
            materialize_otlp_profiles_to_json("p1", &preq, None, None, now);
        assert_eq!(profs.len(), 1);
        assert_eq!(samps.len(), 1);
    }

    #[test]
    fn a_header_names_the_service_of_a_request_whose_key_names_none(
    ) -> Result<(), InvalidHeaderValue> {
        let named = HeaderValue::from_static;
        for (pinned, header, service) in [
            (None, Some(named(" checkout ")), Some("checkout")),
            // Read as the OpenTelemetry endpoints read it: each byte a character.
            (
                None,
                Some(HeaderValue::from_bytes(b"caf\xe9")?),
                Some("caf\u{e9}"),
            ),
            (None, Some(named("  ")), None),
            (None, None, None),
            (Some("only-me"), Some(named("checkout")), Some("only-me")),
            (Some("only-me"), None, Some("only-me")),
            (Some(" "), Some(named("checkout")), Some("checkout")),
        ] {
            let mut key = TelemetryKeyPolicy::server("k-1", "p-1", "secret");
            key.pinned_service_name = pinned.map(str::to_string);
            let said = format!("{pinned:?} {header:?}");
            let headers = HeaderMap::from_iter(
                header.map(|name| (HeaderName::from_static("x-oneuptime-service-name"), name)),
            );
            let filed = pinned_by_header(key, &headers).pinned_service_name;
            assert_eq!(filed.as_deref(), service, "{said}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn otlp_service_paths_cover_logs_traces_metrics_and_profiles(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use async_trait::async_trait;
        use ou_cache::LocalCacheBackend;
        use ou_db_ch::WalConfig;
        use ou_telemetry::auth::{
            InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
            TelemetryIngestionSwitch,
        };
        use ou_telemetry::otlp_codec::{
            InstrumentationScope, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpMetric,
            OtlpMetricData, OtlpProfile, OtlpProfileSample, OtlpSpan, ProfilesDictionary,
            ResourceLogs, ResourceMetrics, ResourceProfiles, ResourceSpans, ScopeLogs,
            ScopeMetrics, ScopeProfiles, ScopeSpans,
        };
        use ou_telemetry::otlp_http::InMemoryPipelineConfigProvider;
        use ou_telemetry::pipelines::InMemoryScrubRuleStore;
        use ou_telemetry::service_resolution::{
            ServiceResolution, ServiceResolutionError, TelemetryServiceResolver,
            TelemetryServiceStore,
        };
        use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
        use std::sync::Arc;

        struct StubServiceStore;

        #[async_trait]
        impl TelemetryServiceStore for StubServiceStore {
            async fn find_service(
                &self,
                _project_id: &str,
                _service_name: &str,
            ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
                Ok(Some(ServiceResolution {
                    service_id: "00000000-0000-0000-0000-0000000000aa".to_string(),
                    retain_telemetry_data_for_days: Some(14),
                    telemetry_retention_config: None,
                }))
            }

            async fn create_service(
                &self,
                project_id: &str,
                service_name: &str,
            ) -> Result<ServiceResolution, ServiceResolutionError> {
                Ok(self
                    .find_service(project_id, service_name)
                    .await?
                    .unwrap_or(ServiceResolution {
                        service_id: "00000000-0000-0000-0000-0000000000aa".to_string(),
                        retain_telemetry_data_for_days: Some(14),
                        telemetry_retention_config: None,
                    }))
            }
        }

        let dir = tempfile::tempdir()?;
        let wal = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
            WalConfig::new(dir.path().to_path_buf()),
        ))?);
        let otlp = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::default()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::new()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::new()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: wal,
            encryption_secret: "otlp-bridge-secret".to_string(),
            max_wire_bytes: 16 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(StubServiceStore),
                Arc::new(LocalCacheBackend::new(100)),
            )),
        });

        let (state, _, _, _, _) = TelemetryState::in_memory();
        let state = state.with_otlp_service(Arc::clone(&otlp));
        let now = Utc::now();
        let res = OtlpResource {
            attributes: vec![kv_str("service.name", "bridge-svc")],
            dropped_attributes_count: 0,
        };
        let policy = TelemetryKeyPolicy {
            id: "k1".to_string(),
            project_id: "00000000-0000-0000-0000-000000000001".to_string(),
            secret_key: "sk".to_string(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: vec![],
            requests_per_minute_limit: None,
            vercel_webhook_secret: None,
        };
        let headers = HeaderMap::new();
        let buf = MemoryIngestBuffer::default();

        let logs_req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(res.clone()),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope::default()),
                    log_records: vec![OtlpLogRecord {
                        time_unix_nano: datetime_to_unix_nano(now),
                        observed_time_unix_nano: datetime_to_unix_nano(now),
                        severity_number: 9,
                        severity_text: "INFO".to_string(),
                        body: Some(AnyValue::String("hello".to_string())),
                        attributes: vec![],
                        dropped_attributes_count: 0,
                        flags: 0,
                        trace_id: String::new(),
                        span_id: String::new(),
                        event_name: String::new(),
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        let n_logs = ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            ready(Ok(Some(logs_req.clone()))),
            64,
            OverBudget::Dropped,
        )
        .await
        .map_err(|_| "ingest_otlp_logs failed")?;
        assert!(n_logs >= 1);
        let n_raw =
            ingest_otlp_logs_raw(&state, &policy.project_id, "src-1", None, &logs_req, 64).await?;
        assert!(n_raw >= 1);
        let n_into_svc = ingest_otlp_logs_into(
            &buf,
            Some(otlp.as_ref()),
            &policy.project_id,
            "src-1",
            None,
            &logs_req,
            64,
        )
        .await?;
        assert!(n_into_svc >= 1);
        let n_into_buf = ingest_otlp_logs_into(
            &buf,
            None,
            &policy.project_id,
            "src-1",
            Some("fallback-svc"),
            &logs_req,
            64,
        )
        .await?;
        assert_eq!(n_into_buf, 1);

        let traces_req = OtlpTracesRequest {
            resource_spans: vec![ResourceSpans {
                resource: Some(res.clone()),
                scope_spans: vec![ScopeSpans {
                    scope: Some(InstrumentationScope::default()),
                    spans: vec![OtlpSpan {
                        trace_id: "0123456789abcdef0123456789abcdef".to_string(),
                        span_id: "0123456789abcdef".to_string(),
                        parent_span_id: String::new(),
                        trace_state: String::new(),
                        name: "GET /ping".to_string(),
                        kind: 2,
                        start_time_unix_nano: datetime_to_unix_nano(now),
                        end_time_unix_nano: datetime_to_unix_nano(now) + 1_000_000,
                        attributes: vec![],
                        dropped_attributes_count: 0,
                        events: vec![],
                        links: vec![],
                        flags: 0,
                        status_code: 1,
                        status_message: String::new(),
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        let n_tr = ingest_otlp_traces(
            &state,
            &policy,
            &headers,
            ready(Ok(Some(traces_req.clone()))),
            64,
            OverBudget::Dropped,
        )
        .await
        .map_err(|_| "ingest_otlp_traces failed")?;
        assert!(n_tr >= 1);

        let metrics_req = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: Some(res.clone()),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope::default()),
                    metrics: vec![OtlpMetric {
                        name: "custom.gauge".to_string(),
                        description: String::new(),
                        unit: "1".to_string(),
                        data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                            attributes: vec![],
                            start_time_unix_nano: 0,
                            time_unix_nano: datetime_to_unix_nano(now),
                            value: Some(NumberValue::Double(3.5)),
                            exemplars: vec![],
                            flags: 0,
                        }]),
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        let n_m = ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            ready(Ok(Some(metrics_req.clone()))),
            64,
            OverBudget::Dropped,
        )
        .await
        .map_err(|_| "ingest_otlp_metrics failed")?;
        assert!(n_m >= 1);
        let n_m_raw = ingest_otlp_metrics_raw(
            &buf,
            Some(otlp.as_ref()),
            &policy.project_id,
            "src-1",
            None,
            &metrics_req,
            64,
        )
        .await?;
        assert!(n_m_raw >= 1);

        let profiles_req = OtlpProfilesRequest {
            resource_profiles: vec![ResourceProfiles {
                resource: Some(res),
                scope_profiles: vec![ScopeProfiles {
                    scope: Some(InstrumentationScope::default()),
                    profiles: vec![OtlpProfile {
                        profile_id: "0123456789abcdef0123456789abcdef".to_string(),
                        samples: vec![OtlpProfileSample {
                            stack_index: 0,
                            attribute_indices: vec![],
                            link_index: 0,
                            values: vec![10],
                            timestamps_unix_nano: vec![datetime_to_unix_nano(now)],
                        }],
                        ..OtlpProfile::default()
                    }],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
            dictionary: ProfilesDictionary::default(),
        };
        let n_p = ingest_otlp_profiles(
            &state,
            &policy,
            &headers,
            &profiles_req,
            64,
            OverBudget::Dropped,
        )
        .await
        .map_err(|_| "ingest_otlp_profiles failed")?;
        assert!(n_p >= 1);
        Ok(())
    }
}
