//! Phase 3.3 (#13717): Compatible Observability Protocols:
//! - Prometheus Remote Write (`POST /prometheus/api/v1/write`)
//! - Loki (`POST /loki/api/v1/push`)
//! - Splunk HEC (`POST /services/collector{,/event,/event/1.0,/raw}`, `GET /services/collector/health`)
//! - Datadog (logs, series v1/v2, sketches, check_run, validate, intake, metadata, traces v0.2/v0.3/v0.4/v0.5, stats)
//! - Sentry (`POST /sentry/api/{sentryProjectId}/{envelope,store}`)

use crate::auth::{
    authenticate_http, check_project_signal_shed_429, check_telemetry_token,
    ingestion_disabled_ok_response, refused_key, shed_refusal_with_message, stamp_key_use,
    IngestSignal, TelemetryIngestSurface, TelemetryState,
};
use crate::compatible_decoders::{
    datadog_tags_to_key_values, decode_datadog_series_proto, decode_datadog_sketches_proto,
    decode_datadog_traces_payload, decode_prometheus_remote_write, is_prometheus_v2_content_type,
    normalize_hex_id, translate_sentry_check_in, translate_sentry_event_value,
    translate_sentry_feedback, translate_sentry_log_item, DecodedSentryPayload,
};
use crate::otlp_bridge::{
    budget_gate, count_batch, datetime_to_unix_nano, ingest_otlp_logs, ingest_otlp_metrics,
    ingest_otlp_traces, kv_str, materialize_otlp_logs_to_json, materialize_otlp_metrics_to_json,
    service_name_header, OverBudget, DEFAULT_TELEMETRY_RETENTION_DAYS, UNKNOWN_SERVICE_NAME,
};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{
    capture_request_id, decode_body_http, header_str, snappy_decompress, write_rows_http,
    ProtoReader, WireCodecError,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::telemetry_ingest::IngestRoute;
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_telemetry::auth::BudgetSignal;
use ou_telemetry::correlation::extract_resource_entity_keys;
use ou_telemetry::exception::{
    extract_exception_from_log_with_stored, extract_exceptions_with_fingerprints_from_span,
    OccurrenceFingerprints,
};
use ou_telemetry::exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_record_to_row, log_severity_number_from_text,
    span_to_row, AnyValue, ExceptionItemV3, InstrumentationScope, KeyValue, NumberDataPoint,
    NumberValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric, OtlpMetricData, OtlpMetricsRequest,
    OtlpResource, ResourceLogs, ResourceMetrics, RowMaterializeContext, ScopeLogs, ScopeMetrics,
};
use ou_telemetry::retention_edition::RetentionOverrides;
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, TelemetryServiceStore, SERVICE_ENTITY_TYPE,
};
use ou_telemetry::span_repair::apply_span_repairs;
use ou_telemetry::special_logs::apply_special_log_parsers;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Builds the Axum router mounting all compatible observability protocols
/// under `["/telemetry", "/"]`.
pub fn router(state: TelemetryState) -> Router {
    let prefixed = Router::new()
        .route("/prometheus/api/v1/write", post(prometheus_remote_write))
        .route("/loki/api/v1/push", post(loki_push))
        .route("/services/collector", post(splunk_hec_events))
        .route("/services/collector/event", post(splunk_hec_events))
        .route("/services/collector/event/1.0", post(splunk_hec_events))
        .route("/services/collector/raw", post(splunk_hec_raw))
        .route("/services/collector/health", get(splunk_hec_health))
        .route("/datadog/api/v2/logs", post(datadog_logs))
        .route("/api/v2/logs", post(datadog_root_logs))
        .route("/datadog/api/v1/series", post(datadog_series_v1))
        .route("/datadog/api/v2/series", post(datadog_series_v2))
        .route("/datadog/api/beta/sketches", post(datadog_sketches))
        .route("/datadog/api/v1/check_run", post(datadog_check_run))
        .route("/datadog/api/v1/validate", get(datadog_validate))
        .route("/datadog/intake", post(datadog_accept_metadata))
        .route("/datadog/api/v1/metadata", post(datadog_accept_metadata))
        .route("/datadog/api/v0.2/traces", post(datadog_agent_traces))
        .route("/datadog/api/v0.2/stats", post(datadog_accept_stats))
        .route(
            "/datadog/v0.3/traces",
            post(datadog_tracer_traces_v03).put(datadog_tracer_traces_v03),
        )
        .route(
            "/datadog/v0.4/traces",
            post(datadog_tracer_traces).put(datadog_tracer_traces),
        )
        .route(
            "/datadog/v0.5/traces",
            post(datadog_tracer_traces).put(datadog_tracer_traces),
        )
        .route(
            "/sentry/api/{sentryProjectId}/envelope",
            post(sentry_envelope),
        )
        .route(
            "/sentry/api/{sentryProjectId}/envelope/",
            post(sentry_envelope),
        )
        .route("/sentry/api/{sentryProjectId}/store", post(sentry_store))
        .route("/sentry/api/{sentryProjectId}/store/", post(sentry_store))
        .with_state(state.clone());

    Router::new()
        .nest("/telemetry", prefixed.clone())
        .merge(prefixed)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            key_before_body,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            compatible_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

/// What each compatible route's requests are counted under in the telemetry ingestion metrics,
/// as Node mounted `ingestMetricsMiddleware(signal, surface)` on each: none for a route that
/// only checks its caller's key (Datadog's validate, intake, metadata and stats, Splunk's
/// health).
fn compatible_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
    use TelemetryIngestSurface as S;
    if method != Method::POST && method != Method::PUT {
        return None;
    }
    let splunk = IngestRoute::new("logs", S::SplunkHec.as_slug());
    let datadog_logs = IngestRoute::new("logs", S::Datadog.as_slug());
    let datadog_metrics = IngestRoute::new("metrics", S::Datadog.as_slug());
    let datadog_traces = IngestRoute::new("traces", S::Datadog.as_slug());
    let sentry = IngestRoute::new("traces", S::Sentry.as_slug());
    route_ending(
        path,
        &[
            (
                "/prometheus/api/v1/write",
                IngestRoute::new("metrics", S::PrometheusRemoteWrite.as_slug()),
            ),
            (
                "/loki/api/v1/push",
                IngestRoute::new("logs", S::Loki.as_slug()),
            ),
            ("/services/collector", splunk),
            ("/services/collector/event", splunk),
            ("/services/collector/event/1.0", splunk),
            ("/services/collector/raw", splunk),
            ("/api/v2/logs", datadog_logs),
            ("/datadog/api/v1/series", datadog_metrics),
            ("/datadog/api/v2/series", datadog_metrics),
            ("/datadog/api/beta/sketches", datadog_metrics),
            ("/datadog/api/v1/check_run", datadog_metrics),
            ("/datadog/api/v0.2/traces", datadog_traces),
            ("/datadog/v0.3/traces", datadog_traces),
            ("/datadog/v0.4/traces", datadog_traces),
            ("/datadog/v0.5/traces", datadog_traces),
            ("/sentry/api/{sentryProjectId}/envelope", sentry),
            ("/sentry/api/{sentryProjectId}/envelope/", sentry),
            ("/sentry/api/{sentryProjectId}/store", sentry),
            ("/sentry/api/{sentryProjectId}/store/", sentry),
        ],
    )
}

// ============================================================================
// 0. The ingestion key, where another tool's client puts it
//    (CompatibleIngestCredential.ts)
// ============================================================================

/// Where a compatible route that reads a body takes its caller's key from, as its handler reads
/// it: one of OneUptime's headers or the route's schemes ([`compatible_key`]), or a Sentry SDK's
/// `X-Sentry-Auth` or `?sentry_key=` ([`extract_sentry_key`]).
#[derive(Debug, Clone, Copy)]
enum BodyRouteKey {
    Schemes(&'static [KeyScheme]),
    Sentry,
}

/// The key a compatible route that reads a body takes, and the surface it writes to, by the
/// route's path (with or without `/telemetry`, and a trailing slash): what its handler hands
/// [`authenticate_http`]. `None` for a route that reads no body.
fn body_route(path: &str) -> Option<(BodyRouteKey, TelemetryIngestSurface)> {
    use BodyRouteKey::{Schemes, Sentry};
    use TelemetryIngestSurface as S;
    let path = path.strip_prefix("/telemetry").unwrap_or(path);
    let path = path.trim_end_matches('/');
    Some(match path {
        "/prometheus/api/v1/write" => (Schemes(PROMETHEUS_KEY_SCHEMES), S::PrometheusRemoteWrite),
        "/loki/api/v1/push" => (Schemes(LOKI_KEY_SCHEMES), S::Loki),
        "/services/collector"
        | "/services/collector/event"
        | "/services/collector/event/1.0"
        | "/services/collector/raw" => (Schemes(SPLUNK_KEY_SCHEMES), S::SplunkHec),
        "/datadog/api/v2/logs"
        | "/api/v2/logs"
        | "/datadog/api/v1/series"
        | "/datadog/api/v2/series"
        | "/datadog/api/beta/sketches"
        | "/datadog/api/v1/check_run"
        | "/datadog/api/v0.2/traces" => (Schemes(DATADOG_KEY_SCHEMES), S::Datadog),
        "/datadog/v0.3/traces" | "/datadog/v0.4/traces" | "/datadog/v0.5/traces" => {
            (Schemes(DATADOG_TRACER_KEY_SCHEMES), S::Datadog)
        }
        _ => {
            let mut parts = path.strip_prefix("/sentry/api/")?.split('/');
            let (project, kind) = (parts.next()?, parts.next()?);
            if project.is_empty() || parts.next().is_some() || !matches!(kind, "envelope" | "store")
            {
                return None;
            }
            (Sentry, S::Sentry)
        }
    })
}

/// A compatible route reads its body only once its caller's key is accepted (Node's
/// `RequestBodyAfterAuthentication`, #10222): the key its handler reads is checked here first -
/// missing or unknown, switched off, expired, of a type that may not write there - and refused in
/// the guard's own words, before a byte of the body is read, so a request without a key holds no
/// memory however large a body it sends. A key accepted goes on to the handler, which reads the
/// body and checks the key again, counting it against the key's requests a minute. `/api/v2/logs`
/// at the root is Datadog's only with `DD-API-KEY`, and a 404 otherwise, as its handler answers.
async fn key_before_body(
    State(state): State<TelemetryState>,
    request: Request,
    next: Next,
) -> Response {
    let takes_body = matches!(*request.method(), Method::POST | Method::PUT);
    let route = takes_body
        .then(|| body_route(request.uri().path()))
        .flatten();
    let Some((key, surface)) = route.filter(|_| !state.shedding.is_ingestion_disabled()) else {
        return next.run(request).await;
    };
    let headers = request.headers();
    if request.uri().path().trim_end_matches('/') == "/api/v2/logs"
        && header_str(headers, "dd-api-key")
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let token = match key {
        BodyRouteKey::Schemes(schemes) => Some(compatible_key(headers, schemes)),
        // A query the handler cannot read it refuses before it reads the body.
        BodyRouteKey::Sentry => Query::<SentryQuery>::try_from_uri(request.uri())
            .ok()
            .map(|Query(query)| extract_sentry_key(headers, &query)),
    };
    let Some(token) = token else {
        return next.run(request).await;
    };
    let checked =
        check_telemetry_token(state.key_store.as_ref(), headers, token.as_deref(), surface).await;
    match checked {
        Ok(_) => next.run(request).await,
        Err(refusal) => refusal.into_response(),
    }
}

/// Where a compatible client puts its ingestion key (Node's
/// `CompatibleCredentialScheme`); each route tries the ones its clients use,
/// in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyScheme {
    /// `Authorization: Bearer <key>` (Prometheus, Loki clients, Grafana Alloy).
    Bearer,
    /// `Authorization: Basic base64(<user>:<key>)`: the username can be
    /// anything; a key given as the username with no password is read too.
    Basic,
    /// `Authorization: Splunk <key>` (HEC clients).
    Splunk,
    /// `DD-API-KEY: <key>` (the Datadog Agent and Datadog's API clients).
    DatadogApiKey,
}

const PROMETHEUS_KEY_SCHEMES: &[KeyScheme] = &[KeyScheme::Bearer, KeyScheme::Basic];
const LOKI_KEY_SCHEMES: &[KeyScheme] = &[KeyScheme::Basic, KeyScheme::Bearer];
const SPLUNK_KEY_SCHEMES: &[KeyScheme] = &[KeyScheme::Splunk, KeyScheme::Basic, KeyScheme::Bearer];
const DATADOG_KEY_SCHEMES: &[KeyScheme] = &[KeyScheme::DatadogApiKey];
const DATADOG_TRACER_KEY_SCHEMES: &[KeyScheme] = &[
    KeyScheme::DatadogApiKey,
    KeyScheme::Basic,
    KeyScheme::Bearer,
];

/// The headers OneUptime's own clients send the key in, in the order
/// Node's `TelemetryIngest` reads them.
const ONEUPTIME_KEY_HEADERS: [&str; 3] = [
    "x-oneuptime-token",
    "x-oneuptime-service-token",
    "x-oneuptime-ingestion-key",
];

/// A key longer than this (in UTF-16 units, as JavaScript counts) is not one.
const MAX_KEY_LENGTH: usize = 256;

/// The ingestion key of a request to a compatible endpoint, as Node's
/// `CompatibleIngestCredential.apply` passes it on: a key in one of
/// OneUptime's own headers wins, so a client that can send one is not
/// second-guessed; else the first of `schemes` that holds a usable key.
pub(crate) fn compatible_key(headers: &HeaderMap, schemes: &[KeyScheme]) -> Option<String> {
    oneuptime_header_key(headers).or_else(|| {
        schemes
            .iter()
            .find_map(|&scheme| scheme_key(headers, scheme))
            .map(|key| normalize_key(&key))
    })
}

fn oneuptime_header_key(headers: &HeaderMap) -> Option<String> {
    ONEUPTIME_KEY_HEADERS
        .iter()
        .find_map(|name| header_str(headers, name).filter(|value| !value.trim().is_empty()))
        .map(normalize_key)
}

fn scheme_key(headers: &HeaderMap, scheme: KeyScheme) -> Option<String> {
    match scheme {
        KeyScheme::Bearer => authorization_credential(headers, "bearer"),
        KeyScheme::Splunk => authorization_credential(headers, "splunk"),
        KeyScheme::Basic => basic_key(headers),
        KeyScheme::DatadogApiKey => header_str(headers, "dd-api-key").and_then(usable_key),
    }
}

/// A key as the key check reads it: trimmed, and in UUID form when it was
/// written as 32 hex digits without hyphens, as Sentry DSNs and Datadog API
/// keys must be.
fn normalize_key(raw: &str) -> String {
    let key = raw.trim();
    if key.len() == 32 && key.bytes().all(|b| b.is_ascii_hexdigit()) {
        let hex = key.to_ascii_lowercase();
        format!(
            "{}-{}-{}-{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[12..16],
            &hex[16..20],
            &hex[20..]
        )
    } else {
        key.to_string()
    }
}

/// Whether `value`, normalized, is a key: a UUID in its hyphenated form.
fn looks_like_key(value: &str) -> bool {
    let key = normalize_key(value);
    key.len() == 36
        && key.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}

/// `value` trimmed, when it can be a key: not empty, and not too long.
fn usable_key(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty() && trimmed.encode_utf16().count() <= MAX_KEY_LENGTH)
        .then(|| trimmed.to_string())
}

/// The credential of `Authorization: <scheme> <credential>` when its scheme
/// is `scheme` in any case, matched as Node matches `^(\S+)\s+(.+)$`.
fn authorization_credential(headers: &HeaderMap, scheme: &str) -> Option<String> {
    let value = header_str(headers, "authorization")?.trim();
    let (name, credential) = value.split_once(char::is_whitespace)?;
    if name.eq_ignore_ascii_case(scheme) {
        usable_key(credential)
    } else {
        None
    }
}

/// The key of `Authorization: Basic base64(<user>:<password>)`: the
/// password, whatever the username is, unless only the username looks like
/// a key (a key pasted into the wrong field); the username when there is no
/// password. A password of spaces is no key, as in Node.
fn basic_key(headers: &HeaderMap) -> Option<String> {
    let encoded = authorization_credential(headers, "basic")?;
    let decoded = String::from_utf8_lossy(&decode_base64_like_node(&encoded)).into_owned();
    let (username, password) = decoded.split_once(':').unwrap_or((decoded.as_str(), ""));
    if !password.is_empty() && !looks_like_key(password) && looks_like_key(username) {
        return usable_key(username);
    }
    usable_key(if password.is_empty() {
        username
    } else {
        password
    })
}

/// Base64 decoded as Node's `Buffer.from(text, "base64")` decodes it: the
/// URL-safe alphabet too, up to the first `=`, skipping any other character,
/// with or without padding; a last lone character holds no byte.
pub(crate) fn decode_base64_like_node(text: &str) -> Vec<u8> {
    const LENIENT: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let mut cleaned: String = text
        .chars()
        .take_while(|&c| c != '=')
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    if cleaned.len() % 4 == 1 {
        cleaned.pop();
    }
    // Only the alphabet is left, in whole groups or a 2- or 3-character tail,
    // which the lenient engine always decodes.
    base64::Engine::decode(&LENIENT, cleaned).unwrap_or_default()
}

// ============================================================================
// 1. Prometheus Remote Write (`POST /prometheus/api/v1/write`)
// ============================================================================

async fn prometheus_remote_write(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }

    let token = compatible_key(&headers, PROMETHEUS_KEY_SCHEMES);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::PrometheusRemoteWrite,
    )
    .await?;

    // Prometheus retries a 503 with Retry-After, so the refusal is that, in
    // text, as Node's remote-write route answers it (not 429).
    if let Some(shed) = state
        .shedding
        .check_shed_refusal(&policy.project_id, IngestSignal::Metrics)
    {
        shed.count(refused_key(&policy));
        let retry = shed.retry_after_seconds.max(1);
        let mut resp = (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            shed.message,
        )
            .into_response();
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(retry));
        return Ok(resp);
    }

    let encoding = header_str(&headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let proto_bytes = if encoding.is_empty() {
        // Prometheus Remote Write defaults to snappy unless raw protobuf is sent directly.
        snappy_decompress(&body, LARGE_BODY_LIMIT).unwrap_or_else(|_| body.to_vec())
    } else {
        decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, true)?
    };

    let content_type = header_str(&headers, "content-type").unwrap_or("");
    let is_v2 = is_prometheus_v2_content_type(content_type);
    let write = decode_prometheus_remote_write(&proto_bytes, is_v2).map_err(|err| {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            err.to_string(),
        )
            .into_response()
    })?;

    if !write.request.resource_metrics.is_empty() {
        if let Err(err_resp) = ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &write.request,
            proto_bytes.len() as u64,
            OverBudget::Refused(TelemetryIngestSurface::PrometheusRemoteWrite),
        )
        .await
        {
            // Over its budget: a used-up day is final, a rate is tried again.
            if matches!(
                err_resp.status(),
                StatusCode::TOO_MANY_REQUESTS | StatusCode::FORBIDDEN
            ) {
                return Err(err_resp);
            }
            let mut resp = (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "Prometheus remote write storage is temporarily unavailable.",
            )
                .into_response();
            resp.headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
            return Ok(resp);
        }
    }

    // A partial write: the rest is stored, and the 400's text, which
    // senders log, says what was refused; they do not send it again.
    let mut resp = if let Some(refused) = write.refusal_text() {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            refused,
        )
            .into_response()
    } else {
        StatusCode::NO_CONTENT.into_response()
    };
    if let Ok(v) = HeaderValue::from_str(&write.samples_written.to_string()) {
        resp.headers_mut()
            .insert("x-prometheus-remote-write-written-samples", v);
    }
    if let Ok(v) = HeaderValue::from_str(&write.histograms_written.to_string()) {
        resp.headers_mut()
            .insert("x-prometheus-remote-write-written-histograms", v);
    }
    if let Ok(v) = HeaderValue::from_str(&write.exemplars_written.to_string()) {
        resp.headers_mut()
            .insert("x-prometheus-remote-write-written-exemplars", v);
    }
    Ok(resp)
}

/// A remote write request as `MetricItemV3` rows, and what of it is refused.
#[derive(Debug, Default)]
pub struct PrometheusWrite {
    /// The canonical `MetricItemV3` rows of the samples kept.
    pub rows: Vec<Value>,
    /// Samples accepted, staleness markers (NaN) among them, stored or not.
    samples_written: usize,
    /// Native histograms accepted.
    histograms_written: usize,
    /// Refusal message when partial write refused samples/histograms.
    refusal: Option<String>,
}

impl PrometheusWrite {
    /// The text of the partial write's 400, as Node's `describeRefusals`
    /// writes it, or `None` when nothing was refused.
    pub fn refusal_text(&self) -> Option<String> {
        self.refusal.clone()
    }

    /// Count of accepted samples.
    pub fn samples_written(&self) -> usize {
        self.samples_written
    }

    /// Count of accepted native histograms.
    pub fn histograms_written(&self) -> usize {
        self.histograms_written
    }
}

/// Decodes `prometheus.WriteRequest` (`timeseries = 1`, `metadata = 3`) into
/// canonical `MetricItemV3` rows, refusing what Node refuses.
pub fn decode_prometheus_write_request(
    project_id: &str,
    proto_bytes: &[u8],
) -> Result<PrometheusWrite, String> {
    let decoded = decode_prometheus_remote_write(proto_bytes, false).map_err(|e| e.to_string())?;
    let rows = materialize_otlp_metrics_to_json(
        project_id,
        &decoded.request,
        None,
        None,
        Utc::now(),
        false,
    );
    Ok(PrometheusWrite {
        rows,
        samples_written: decoded.samples_written,
        histograms_written: decoded.histograms_written,
        refusal: decoded.refusal_text(),
    })
}

// ============================================================================
// 2. Loki (`POST /loki/api/v1/push`)
// ============================================================================

async fn loki_push(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }

    let token = compatible_key(&headers, LOKI_KEY_SCHEMES);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Loki,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let ct = header_str(&headers, "content-type")
        .unwrap_or("application/json")
        .to_ascii_lowercase();
    let is_proto = ct.contains("protobuf") || ct.contains("x-protobuf");

    let decoded = if is_proto && header_str(&headers, "content-encoding").is_none() {
        // Loki protobuf pushes are often snappy-compressed without a Content-Encoding header.
        snappy_decompress(&body, LARGE_BODY_LIMIT).unwrap_or_else(|_| body.to_vec())
    } else {
        decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, true)?
    };

    // Node answers a body it cannot read in plain text, which clients log.
    let otlp_req = if is_proto {
        decode_loki_proto_to_otlp(&decoded)
    } else {
        decode_loki_json_to_otlp(&decoded)
    }
    .map_err(|msg| {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            msg,
        )
            .into_response()
    })?;

    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        &otlp_req,
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::Loki),
    )
    .await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

fn infer_loki_severity(
    labels: &BTreeMap<String, String>,
    metadata: &[(String, String)],
    line: &str,
) -> (i32, String) {
    let raw = metadata
        .iter()
        .find(|(k, _)| matches!(k.as_str(), "level" | "severity" | "lvl" | "log_level"))
        .map(|(_, v)| v.as_str())
        .or_else(|| {
            labels
                .get("level")
                .or_else(|| labels.get("severity"))
                .or_else(|| labels.get("lvl"))
                .or_else(|| labels.get("log_level"))
                .map(String::as_str)
        })
        .unwrap_or("");
    if !raw.is_empty() {
        let num = log_severity_number_from_text(raw);
        if num > 0 {
            return (num, canonical_severity_text_for_number(num).to_string());
        }
    }
    // Fall back to lightweight prefix inference on the log line
    let first_word = line
        .trim_start()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    let inferred = log_severity_number_from_text(first_word);
    let num = if inferred > 0 { inferred } else { 9 };
    (num, canonical_severity_text_for_number(num).to_string())
}

type LokiStreamEntry = (Option<DateTime<Utc>>, String, Vec<(String, String)>);

fn build_loki_resource_logs(
    labels: &BTreeMap<String, String>,
    entries: Vec<LokiStreamEntry>,
    now: DateTime<Utc>,
) -> Option<ResourceLogs> {
    if entries.is_empty() {
        return None;
    }
    let now_ns = datetime_to_unix_nano(now);
    let mut res_attrs = Vec::new();
    let service_name = labels
        .get("service_name")
        .or_else(|| labels.get("service"))
        .or_else(|| labels.get("app"))
        .cloned()
        .filter(|s| !s.trim().is_empty());
    if let Some(svc) = service_name {
        res_attrs.push(kv_str("service.name", svc));
    }
    if let Some(host) = labels
        .get("host")
        .or_else(|| labels.get("hostname"))
        .or_else(|| labels.get("instance"))
        .filter(|s| !s.trim().is_empty())
    {
        res_attrs.push(kv_str("host.name", host));
    }

    let mut records = Vec::with_capacity(entries.len());
    for (ts, line, meta) in entries {
        let (sev_num, sev_text) = infer_loki_severity(labels, &meta, &line);
        let time_ns = ts.map(datetime_to_unix_nano).unwrap_or(now_ns);
        let mut attrs: Vec<KeyValue> = labels.iter().map(|(k, v)| kv_str(k, v)).collect();
        let mut trace_id = String::new();
        let mut span_id = String::new();
        for (k, v) in labels
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .chain(meta.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        {
            if trace_id.is_empty() && matches!(k, "trace_id" | "traceID" | "traceId") {
                if let Some(hex) = normalize_hex_id(v, 32) {
                    trace_id = hex;
                }
            } else if span_id.is_empty() && matches!(k, "span_id" | "spanID" | "spanId") {
                if let Some(hex) = normalize_hex_id(v, 16) {
                    span_id = hex;
                }
            }
        }
        for (k, v) in meta {
            attrs.push(kv_str(k, v));
        }
        records.push(OtlpLogRecord {
            time_unix_nano: time_ns,
            observed_time_unix_nano: now_ns,
            severity_number: sev_num,
            severity_text: sev_text,
            body: Some(AnyValue::String(line)),
            attributes: attrs,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id,
            span_id,
            event_name: String::new(),
        });
    }

    Some(ResourceLogs {
        resource: (!res_attrs.is_empty()).then_some(OtlpResource {
            attributes: res_attrs,
            dropped_attributes_count: 0,
        }),
        scope_logs: vec![ScopeLogs {
            scope: Some(InstrumentationScope {
                name: "oneuptime-loki-push".to_string(),
                ..InstrumentationScope::default()
            }),
            log_records: records,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    })
}

/// Decodes a JSON push as Node's `LokiPush.parseJson` reads one: supports both
/// `streams[].values` (with optional 3rd structured-metadata object) and legacy
/// `streams[].entries` (`{ts, line}`).
fn decode_loki_json_to_otlp(bytes: &[u8]) -> Result<OtlpLogsRequest, String> {
    let val: Value =
        serde_json::from_slice(bytes).map_err(|_| "The body is not valid JSON.".to_string())?;
    let streams = val
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            r#"The body has no "streams" array. Send {"streams": [{"stream": {...}, "values": [["<unix ns>", "<line>"]]}]}."#
                .to_string()
        })?;
    let now = Utc::now();
    let mut resource_logs = Vec::new();

    for stream in streams {
        let mut labels = BTreeMap::new();
        if let Some(obj) = stream.get("stream").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(text) = loki_label_text(v) {
                    labels.insert(k.clone(), text);
                }
            }
        } else if let Some(label_str) = stream.get("labels").and_then(Value::as_str) {
            if let Ok(parsed) = parse_loki_label_set(label_str) {
                for (k, v) in parsed {
                    labels.insert(k, v);
                }
            }
        }

        let mut entries = Vec::new();
        if let Some(values) = stream.get("values").and_then(Value::as_array) {
            for entry in values {
                let Some([time, Value::String(line), rest @ ..]) =
                    entry.as_array().map(Vec::as_slice)
                else {
                    continue;
                };
                let mut meta = Vec::new();
                if let Some(meta_obj) = rest.first().and_then(Value::as_object) {
                    for (k, v) in meta_obj {
                        if let Some(text) = loki_label_text(v) {
                            meta.push((k.clone(), text));
                        }
                    }
                }
                entries.push((loki_entry_time(time), line.clone(), meta));
            }
        }
        if let Some(legacy_entries) = stream.get("entries").and_then(Value::as_array) {
            for entry in legacy_entries {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                let Some(line) = obj.get("line").and_then(Value::as_str) else {
                    continue;
                };
                let ts = obj
                    .get("ts")
                    .or_else(|| obj.get("timestamp"))
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                            .map(|dt| dt.with_timezone(&Utc))
                            .or_else(|| loki_entry_time(v))
                    });
                entries.push((ts, line.to_string(), Vec::new()));
            }
        }
        if let Some(rl) = build_loki_resource_logs(&labels, entries, now) {
            resource_logs.push(rl);
        }
    }

    Ok(OtlpLogsRequest { resource_logs })
}

/// A JSON label value as Node's `stringPairs` keeps it: text as it is, a
/// number or a boolean as JavaScript's `String()` writes it.
fn loki_label_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => number.as_f64().map(js_number_text),
        _ => None,
    }
}

/// `value` as JavaScript's `String(number)` writes it: the shortest digits
/// that read back as `value`, in decimal from 1e-7 up to 1e21, else with an
/// exponent ("1e+21", "1.5e-7").
fn js_number_text(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }
    if value < 0.0 {
        return format!("-{}", js_number_text(-value));
    }
    // Rust's `{:e}` writes the same shortest digits: "1.5e-7", "1e21".
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let k = i64::try_from(digits.len()).unwrap_or(i64::MAX);
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    if k <= n && n <= 21 {
        format!(
            "{digits}{}",
            "0".repeat(usize::try_from(n - k).unwrap_or(0))
        )
    } else if 0 < n && n <= 21 {
        let (whole, fraction) = digits.split_at(usize::try_from(n).unwrap_or(0));
        format!("{whole}.{fraction}")
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(usize::try_from(-n).unwrap_or(0)))
    } else {
        let sign = if n - 1 < 0 { '-' } else { '+' };
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() {
            String::new()
        } else {
            format!(".{rest}")
        };
        format!("{first}{rest}e{sign}{}", (n - 1).abs())
    }
}

/// An entry's time from Loki's nanoseconds as Node's `timeFromNanos` reads
/// them: up to 20 digits of text other than 0, or a positive number
/// (truncated, so one below 1 is the epoch, as in Node). Anything else is
/// no time: the entry takes the time the push was read.
fn loki_entry_time(value: &Value) -> Option<DateTime<Utc>> {
    let nanos = match value {
        Value::String(text) => {
            let text = text.trim();
            let digits =
                !text.is_empty() && text.len() <= 20 && text.bytes().all(|b| b.is_ascii_digit());
            // Past i64's nanoseconds (the year 2262) is no time chrono keeps.
            digits
                .then(|| text.parse::<i64>().ok())
                .flatten()
                .filter(|nanos| *nanos > 0)?
        }
        Value::Number(number) => number.as_f64().filter(|nanos| *nanos > 0.0)?.trunc() as i64,
        _ => return None,
    };
    Some(DateTime::from_timestamp_nanos(nanos))
}

/// Decodes `logproto.PushRequest` (`streams = 1` -> `labels = 1`, `entries = 2` -> `timestamp = 1`, `line = 2`, `structured_metadata = 3`)
/// into canonical `LogItemV3` rows.
pub fn decode_loki_proto(project_id: &str, bytes: &[u8]) -> Result<Vec<Value>, String> {
    let req = decode_loki_proto_to_otlp(bytes)?;
    Ok(materialize_otlp_logs_to_json(
        project_id,
        &req,
        None,
        None,
        Utc::now(),
    ))
}

fn decode_loki_proto_to_otlp(bytes: &[u8]) -> Result<OtlpLogsRequest, String> {
    let streams = read_loki_push_streams(bytes)
        .map_err(|_| "The body is not a snappy-compressed logproto.PushRequest.".to_string())?;
    let parsed_streams = streams
        .into_iter()
        .map(|(labels, entries)| Ok((parse_loki_label_set(&labels)?, entries)))
        .collect::<Result<Vec<_>, String>>()?;
    let now = Utc::now();
    let mut resource_logs = Vec::new();
    for (labels_vec, entries) in parsed_streams {
        let mut labels = BTreeMap::new();
        for (name, value) in labels_vec {
            labels.insert(name, value);
        }
        if let Some(rl) = build_loki_resource_logs(&labels, entries, now) {
            resource_logs.push(rl);
        }
    }
    Ok(OtlpLogsRequest { resource_logs })
}

/// A protobuf push's streams: each one's label set as sent, and its
/// entries' times, lines, and structured metadata pairs.
type LokiProtoStream = (
    String,
    Vec<(Option<DateTime<Utc>>, String, Vec<(String, String)>)>,
);

fn read_loki_push_streams(bytes: &[u8]) -> Result<Vec<LokiProtoStream>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut streams = Vec::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut stream = reader.read_submessage()?;
            let mut labels_str = String::new();
            let mut entries: Vec<LokiStreamEntry> = Vec::new();
            while stream.has_remaining() {
                let (sf, swt) = stream.read_tag()?;
                match (sf, swt) {
                    (1, 2) => labels_str = stream.read_string()?,
                    (2, 2) => {
                        let mut entry = stream.read_submessage()?;
                        let mut ts: Option<DateTime<Utc>> = None;
                        let mut line = String::new();
                        let mut meta: Vec<(String, String)> = Vec::new();
                        while entry.has_remaining() {
                            let (ef, ewt) = entry.read_tag()?;
                            match (ef, ewt) {
                                (1, 2) => {
                                    let mut tsr = entry.read_submessage()?;
                                    let mut secs = 0i64;
                                    let mut nanos = 0u32;
                                    while tsr.has_remaining() {
                                        let (tf, twt) = tsr.read_tag()?;
                                        match (tf, twt) {
                                            (1, 0) => secs = tsr.read_varint()? as i64,
                                            (2, 0) => nanos = tsr.read_varint()? as u32,
                                            _ => tsr.skip_field(twt)?,
                                        }
                                    }
                                    ts = (secs != 0)
                                        .then(|| {
                                            DateTime::from_timestamp(secs, nanos.min(999_999_999))
                                        })
                                        .flatten();
                                }
                                (2, 2) => line = entry.read_string()?,
                                (3, 2) => {
                                    // EntryAdapter.structured_metadata: LabelPairAdapter { name = 1, value = 2 }
                                    let mut pair = entry.read_submessage()?;
                                    let mut k = String::new();
                                    let mut v = String::new();
                                    while pair.has_remaining() {
                                        let (pf, pwt) = pair.read_tag()?;
                                        match (pf, pwt) {
                                            (1, 2) => k = pair.read_string()?,
                                            (2, 2) => v = pair.read_string()?,
                                            _ => pair.skip_field(pwt)?,
                                        }
                                    }
                                    if !k.is_empty() {
                                        meta.push((k, v));
                                    }
                                }
                                _ => entry.skip_field(ewt)?,
                            }
                        }
                        entries.push((ts, line, meta));
                    }
                    _ => stream.skip_field(swt)?,
                }
            }
            streams.push((labels_str, entries));
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(streams)
}

/// A label set as Prometheus and Loki write one, read as Node's
/// `LokiPush.parseLabelSet` reads it: `{name="value", ...}`, braces
/// optional, a value in double or single quotes or backticks, with Go's
/// escapes outside backticks. A malformed set is refused, not guessed.
fn parse_loki_label_set(text: &str) -> Result<Vec<(String, String)>, String> {
    let input = text.trim_matches(js_is_space);
    let fail = || {
        // The first 200 UTF-16 units, as JavaScript's slice(0, 200) takes
        // them (a character that would straddle the 200th is left out).
        let mut units = 0;
        let shown: String = input
            .chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= 200
            })
            .collect();
        format!("The stream's labels are not a valid label set: {shown}")
    };
    let mut labels = Vec::new();
    if input.is_empty() || input == "{}" {
        return Ok(labels);
    }
    let chars: Vec<char> = input.chars().collect();
    let has_braces = input.starts_with('{');
    if has_braces && !input.ends_with('}') {
        return Err(fail());
    }
    let end = chars.len() - usize::from(has_braces);
    let mut pos = usize::from(has_braces);
    let skip_space = |pos: &mut usize| {
        while chars.get(*pos).is_some_and(|&c| js_is_space(c)) {
            *pos += 1;
        }
    };
    loop {
        skip_space(&mut pos);
        if pos >= end {
            break;
        }
        let name_start = pos;
        while pos < end && is_label_name_char(chars[pos]) {
            pos += 1;
        }
        if pos == name_start {
            return Err(fail());
        }
        let name: String = chars[name_start..pos].iter().collect();
        skip_space(&mut pos);
        if chars.get(pos) != Some(&'=') {
            return Err(fail());
        }
        pos += 1;
        skip_space(&mut pos);
        let quote = match chars.get(pos) {
            Some(&quote @ ('"' | '\'' | '`')) => quote,
            _ => return Err(fail()),
        };
        pos += 1;
        let mut value = String::new();
        loop {
            let Some(&c) = chars.get(pos).filter(|_| pos < end) else {
                return Err(fail());
            };
            if c == quote {
                pos += 1;
                break;
            }
            if c == '\\' && quote != '`' {
                let (escaped, length) = read_label_escape(&chars, pos).ok_or_else(fail)?;
                value.push(escaped);
                pos += length;
                continue;
            }
            value.push(c);
            pos += 1;
        }
        labels.push((name, value));
        skip_space(&mut pos);
        if pos < end {
            if chars[pos] != ',' {
                return Err(fail());
            }
            pos += 1;
        }
    }
    Ok(labels)
}

/// JavaScript's `\s`: what `trim()` and Node's label set reader skip.
fn js_is_space(c: char) -> bool {
    matches!(
        c,
        ' ' | '\t'..='\r'
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// A label name's characters: Prometheus allows `[a-zA-Z_:][a-zA-Z0-9_:]*`,
/// and Loki's clients send dots too.
fn is_label_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':')
}

/// The character a Go escape at `pos` (its backslash) stands for, and how
/// many characters it takes.
fn read_label_escape(chars: &[char], pos: usize) -> Option<(char, usize)> {
    let escaped = match chars.get(pos + 1)? {
        &c @ ('"' | '\'' | '\\') => c,
        'n' => '\n',
        't' => '\t',
        'r' => '\r',
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'v' => '\u{b}',
        'x' => return read_label_hex_escape(chars, pos, 2),
        'u' => return read_label_hex_escape(chars, pos, 4),
        'U' => return read_label_hex_escape(chars, pos, 8),
        _ => return None,
    };
    Some((escaped, 2))
}

/// `\xHH`, `\uHHHH` or `\UHHHHHHHH` at `pos`. A code point past U+10FFFF
/// is refused, as in Node; a lone surrogate, which JavaScript keeps in a
/// string and Rust cannot, is read as U+FFFD, as it is stored.
fn read_label_hex_escape(chars: &[char], pos: usize, digits: usize) -> Option<(char, usize)> {
    let hex: String = chars.get(pos + 2..pos + 2 + digits)?.iter().collect();
    let code = u32::from_str_radix(&hex, 16)
        .ok()
        .filter(|_| hex.bytes().all(|b| b.is_ascii_hexdigit()))?;
    (code <= 0x10ffff).then(|| (char::from_u32(code).unwrap_or('\u{fffd}'), 2 + digits))
}

// ============================================================================
// 3. Splunk HEC (`/services/collector*`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
struct SplunkHecQuery {
    host: Option<String>,
    source: Option<String>,
    sourcetype: Option<String>,
    index: Option<String>,
    channel: Option<String>,
    time: Option<String>,
}

fn splunk_json(status: StatusCode, text: &str, code: u32) -> Response {
    (status, Json(json!({ "text": text, "code": code }))).into_response()
}

fn splunk_invalid_event(text: &str, code: u32, event_num: usize) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "text": text,
            "code": code,
            "invalid-event-number": event_num,
        })),
    )
        .into_response()
}

fn splunk_shed_response(retry_after: u64) -> Response {
    let mut resp = splunk_json(StatusCode::SERVICE_UNAVAILABLE, "Server is busy", 9);
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after.max(1)));
    resp
}

/// HEC's key, checked as every ingest route's is (`TelemetryIngest`): Node
/// moves it to x-oneuptime-token and refuses it in the guard's own words.
async fn authenticate_splunk(
    state: &TelemetryState,
    headers: &HeaderMap,
) -> Result<crate::auth::TelemetryKeyPolicy, Response> {
    let token = compatible_key(headers, SPLUNK_KEY_SCHEMES);
    authenticate_http(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SplunkHec,
    )
    .await
}

async fn splunk_hec_health() -> Response {
    splunk_json(StatusCode::OK, "HEC is healthy", 17)
}

async fn splunk_hec_events(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SplunkHecQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(logs), Some(metrics)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Metrics),
    ) {
        logs.count(refused_key(&policy));
        return Ok(splunk_shed_response(
            logs.retry_after_seconds.max(metrics.retry_after_seconds),
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(splunk_json(StatusCode::BAD_REQUEST, "No data", 5));
    }

    let events: Vec<Value> = if trimmed.starts_with('[') {
        match serde_json::from_str::<Vec<Value>>(trimmed) {
            Ok(arr) if arr.is_empty() => {
                return Ok(splunk_json(StatusCode::BAD_REQUEST, "No data", 5))
            }
            Ok(arr) => arr,
            Err(_) => return Ok(splunk_invalid_event("Invalid data format", 6, 0)),
        }
    } else {
        let mut out = Vec::new();
        for (idx, item) in serde_json::Deserializer::from_str(trimmed)
            .into_iter::<Value>()
            .enumerate()
        {
            match item {
                Ok(v) => out.push(v),
                Err(_) => return Ok(splunk_invalid_event("Invalid data format", 6, idx)),
            }
        }
        out
    };

    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut log_records: Vec<OtlpLogRecord> = Vec::new();
    let mut metrics: Vec<OtlpMetric> = Vec::new();

    for (idx, item) in events.into_iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Ok(splunk_invalid_event("Invalid data format", 6, idx));
        };
        let Some(ev_field) = obj.get("event") else {
            return Ok(splunk_invalid_event("Event field is required", 12, idx));
        };
        let is_blank = match ev_field {
            Value::Null => true,
            Value::String(s) => s.trim().is_empty(),
            Value::Array(a) => a.is_empty(),
            Value::Object(m) => m.is_empty(),
            _ => false,
        };
        if is_blank {
            return Ok(splunk_invalid_event("Event field cannot be blank", 13, idx));
        }

        let time_ns = obj
            .get("time")
            .and_then(splunk_timestamp_ns)
            .unwrap_or(now_ns);

        let mut attrs: Vec<KeyValue> = Vec::new();
        if let Some(h) = obj
            .get("host")
            .and_then(Value::as_str)
            .or(query.host.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("host.name", h));
        }
        if let Some(s) = obj
            .get("source")
            .and_then(Value::as_str)
            .or(query.source.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.source", s));
        }
        if let Some(st) = obj
            .get("sourcetype")
            .and_then(Value::as_str)
            .or(query.sourcetype.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.sourcetype", st));
        }
        if let Some(ix) = obj
            .get("index")
            .and_then(Value::as_str)
            .or(query.index.as_deref())
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("com.splunk.index", ix));
        }
        if let Some(ch) = query.channel.as_deref().filter(|s| !s.is_empty()) {
            attrs.push(kv_str("com.splunk.channel", ch));
        }

        let fields = obj.get("fields").and_then(Value::as_object);
        if ev_field.as_str() == Some("metric") {
            // Preserve all non-metric fields as datapoint attributes
            if let Some(fmap) = fields {
                for (k, v) in fmap {
                    if k == "metric_name" || k == "_value" || k.starts_with("metric_name:") {
                        continue;
                    }
                    if let Some(s) = v.as_str() {
                        attrs.push(kv_str(k, s));
                    } else if !v.is_null() {
                        attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            for (name, value) in splunk_measurements(fields) {
                metrics.push(OtlpMetric {
                    name,
                    description: String::new(),
                    unit: String::new(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: attrs.clone(),
                        start_time_unix_nano: 0,
                        time_unix_nano: time_ns,
                        value: Some(NumberValue::Double(value)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }]),
                });
            }
        } else {
            // Preserve all custom `fields` and nested `event` object keys as attributes
            let mut sev_hint: Option<String> = None;
            if let Some(fmap) = fields {
                for (k, v) in fmap {
                    if sev_hint.is_none()
                        && matches!(k.as_str(), "level" | "severity" | "lvl" | "log_level")
                    {
                        sev_hint = v.as_str().map(ToString::to_string);
                    }
                    if let Some(s) = v.as_str() {
                        attrs.push(kv_str(k, s));
                    } else if !v.is_null() {
                        attrs.push(kv_str(k, v.to_string()));
                    }
                }
            }
            let body_text = match ev_field {
                Value::String(s) => s.clone(),
                Value::Object(m) => {
                    for (k, v) in m {
                        if matches!(k.as_str(), "message" | "msg" | "log") {
                            continue;
                        }
                        if sev_hint.is_none()
                            && matches!(k.as_str(), "level" | "severity" | "lvl" | "log_level")
                        {
                            sev_hint = v.as_str().map(ToString::to_string);
                        }
                        if let Some(s) = v.as_str() {
                            attrs.push(kv_str(k, s));
                        } else if !v.is_null() {
                            attrs.push(kv_str(k, v.to_string()));
                        }
                    }
                    m.get("message")
                        .or_else(|| m.get("msg"))
                        .or_else(|| m.get("log"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| ev_field.to_string())
                }
                other => other.to_string(),
            };
            let sev_num = sev_hint
                .as_deref()
                .map(log_severity_number_from_text)
                .filter(|&n| n > 0)
                .unwrap_or(9);
            log_records.push(OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(body_text)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            });
        }
    }

    if !log_records.is_empty() {
        let req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: None,
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        if ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await
        .is_err()
        {
            return Ok(splunk_shed_response(5));
        }
    }
    if !metrics.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: None,
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        if ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await
        .is_err()
        {
            return Ok(splunk_shed_response(5));
        }
    }

    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

fn splunk_timestamp_ns(val: &Value) -> Option<u64> {
    let secs = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    Some((secs * 1_000_000_000.0) as u64)
}

/// A metric event's measurements as Node's `measurementsOf` and
/// `readMetricValue` read them: `metric_name` with `_value`, then each
/// `metric_name:<name>` with its own value. A name is trimmed and a blank
/// one passed over; a value is a number, or numeric text of at most 64
/// characters ("42", "0.5", "1e3"); "NaN", "+Inf" and anything else are no
/// value.
fn splunk_measurements(fields: Option<&Map<String, Value>>) -> Vec<(String, f64)> {
    let Some(fields) = fields else {
        return Vec::new();
    };
    let single = fields
        .get("metric_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| (name, fields.get("_value")));
    let prefixed = fields.iter().filter_map(|(key, value)| {
        let name = key.strip_prefix("metric_name:")?.trim();
        (!name.is_empty()).then_some((name, Some(value)))
    });
    single
        .into_iter()
        .chain(prefixed)
        .filter_map(|(name, value)| Some((name.to_string(), splunk_metric_value(value?)?)))
        .collect()
}

fn splunk_metric_value(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => (text.trim().len() <= 64)
            .then(|| numeric_text_value(text))
            .flatten(),
        other => other.as_f64(),
    }
}

/// The number `text` (trimmed) writes, when it is one as Node's NUMBER_TEXT
/// / NUMERIC_TEXT reads numbers, `[+-]?(\d+(\.\d*)?|\.\d+)([eE][+-]?\d+)?`,
/// and finite.
fn numeric_text_value(text: &str) -> Option<f64> {
    let text = text.trim();
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mantissa_ok =
        digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty());
    let exponent_ok = exponent.is_none_or(|exponent| {
        let exponent = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
        !exponent.is_empty() && digits(exponent)
    });
    (mantissa_ok && exponent_ok)
        .then(|| text.parse::<f64>().ok())
        .flatten()
        .filter(|value| value.is_finite())
}

async fn splunk_hec_raw(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): Query<SplunkHecQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;
    if let Some(shed) = state
        .shedding
        .check_shed_refusal(&policy.project_id, IngestSignal::Logs)
    {
        shed.count(refused_key(&policy));
        return Ok(splunk_shed_response(shed.retry_after_seconds));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let now_ns = datetime_to_unix_nano(Utc::now());
    let query_time_ns = query
        .time
        .as_deref()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| (secs * 1_000_000_000.0) as u64)
        .unwrap_or(now_ns);
    let mut attrs: Vec<KeyValue> = Vec::new();
    if let Some(h) = query.host.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("host.name", h));
    }
    if let Some(s) = query.source.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.source", s));
    }
    if let Some(st) = query.sourcetype.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.sourcetype", st));
    }
    if let Some(ix) = query.index.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.index", ix));
    }
    if let Some(ch) = query.channel.filter(|s| !s.is_empty()) {
        attrs.push(kv_str("com.splunk.channel", ch));
    }

    let log_records: Vec<OtlpLogRecord> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| {
            let first = line
                .split(|c: char| !c.is_ascii_alphanumeric())
                .find(|w| !w.is_empty())
                .unwrap_or("");
            let sev_num = {
                let n = log_severity_number_from_text(first);
                if n > 0 {
                    n
                } else {
                    9
                }
            };
            OtlpLogRecord {
                time_unix_nano: query_time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(line.to_string())),
                attributes: attrs.clone(),
                dropped_attributes_count: 0,
                flags: 0,
                trace_id: String::new(),
                span_id: String::new(),
                event_name: String::new(),
            }
        })
        .collect();

    if !log_records.is_empty() {
        let req = OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: None,
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-splunk-hec-raw".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        if ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await
        .is_err()
        {
            return Ok(splunk_shed_response(5));
        }
    }

    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

// ============================================================================
// 4. Datadog Compatible Endpoints
// ============================================================================

fn extract_datadog_token(headers: &HeaderMap, allow_tracer_auth: bool) -> Option<String> {
    let schemes = if allow_tracer_auth {
        DATADOG_TRACER_KEY_SCHEMES
    } else {
        DATADOG_KEY_SCHEMES
    };
    compatible_key(headers, schemes)
}

async fn datadog_root_logs(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    // `/api/v2/logs` at root ONLY handles requests carrying `DD-API-KEY`.
    if header_str(&headers, "dd-api-key")
        .map(str::trim)
        .unwrap_or("")
        .is_empty()
    {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    datadog_logs(State(state), headers, body).await
}

async fn datadog_logs(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let entries = datadog_log_entries(&decoded)?;
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String), Vec<OtlpLogRecord>> = BTreeMap::new();

    for entry in entries {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let msg = obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let raw_sev = obj
            .get("status")
            .or_else(|| obj.get("level"))
            .and_then(Value::as_str)
            .unwrap_or("info");
        let sev_num = {
            let n = log_severity_number_from_text(raw_sev);
            if n > 0 {
                n
            } else {
                9
            }
        };
        let time_ns = obj
            .get("timestamp")
            .or_else(|| obj.get("date"))
            .and_then(|v| {
                v.as_str()
                    .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
                    .map(|dt| datetime_to_unix_nano(dt.with_timezone(&Utc)))
                    .or_else(|| datadog_point_time(Some(v), now).map(datetime_to_unix_nano))
            })
            .unwrap_or(now_ns);
        let service = obj
            .get("service")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let host = obj
            .get("hostname")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let mut attrs = datadog_tags_to_key_values(
            &datadog_tag_list(obj.get("ddtags")),
            (!host.is_empty()).then_some(host.as_str()),
        );
        if let Some(src) = obj
            .get("ddsource")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            attrs.push(kv_str("datadog.source", src));
        }
        let mut trace_id = String::new();
        let mut span_id = String::new();
        if let Some(dd) = obj.get("dd").and_then(Value::as_object) {
            if let Some(t) = dd.get("trace_id").and_then(Value::as_str) {
                if let Some(hex) = normalize_hex_id(t, 32) {
                    trace_id = hex;
                }
            }
            if let Some(s) = dd.get("span_id").and_then(Value::as_str) {
                if let Some(hex) = normalize_hex_id(s, 16) {
                    span_id = hex;
                }
            }
        }
        // Preserve extra top-level fields as attributes
        for (k, v) in obj {
            if matches!(
                k.as_str(),
                "message"
                    | "status"
                    | "level"
                    | "service"
                    | "hostname"
                    | "ddtags"
                    | "ddsource"
                    | "timestamp"
                    | "date"
            ) {
                continue;
            }
            if let Some(s) = v.as_str() {
                attrs.push(kv_str(k, s));
            } else if !v.is_null() {
                attrs.push(kv_str(k, v.to_string()));
            }
        }
        grouped
            .entry((service, host))
            .or_default()
            .push(OtlpLogRecord {
                time_unix_nano: time_ns,
                observed_time_unix_nano: now_ns,
                severity_number: sev_num,
                severity_text: canonical_severity_text_for_number(sev_num).to_string(),
                body: Some(AnyValue::String(msg)),
                attributes: attrs,
                dropped_attributes_count: 0,
                flags: 0,
                trace_id,
                span_id,
                event_name: String::new(),
            });
    }

    let resource_logs: Vec<ResourceLogs> = grouped
        .into_iter()
        .map(|((svc, host), log_records)| {
            let mut res_attrs = Vec::new();
            if !svc.is_empty() {
                res_attrs.push(kv_str("service.name", svc));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceLogs {
                resource: (!res_attrs.is_empty()).then_some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_logs: vec![ScopeLogs {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-datadog-logs".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    log_records,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();
    if !resource_logs.is_empty() {
        let req = OtlpLogsRequest { resource_logs };
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

async fn datadog_series_v1(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let req = datadog_series_to_otlp(&decoded, DatadogSeriesVersion::V1, false)?;
    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

async fn datadog_series_v2(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let is_proto = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase()
        .contains("protobuf");
    let req = datadog_series_to_otlp(&decoded, DatadogSeriesVersion::V2, is_proto)?;
    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "errors": [] }))).into_response())
}

/// Which series payload a body is: v1 points are `[time, value]` arrays
/// and its host a field; v2 points are `{"timestamp", "value"}` objects
/// and its host a `{"type": "host"}` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatadogSeriesVersion {
    V1,
    V2,
}

/// A Datadog failure as Node answers one: `{"errors": [message]}`.
fn datadog_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "errors": [message] }))).into_response()
}

/// The entries of a Datadog log body, as Node's `DatadogIntake.parseLogBody`
/// reads one: a JSON array of logs, or one log; else newline-delimited JSON,
/// a log or an array of them a line, where a line that is neither is passed
/// over, unless no line is. An empty body holds no logs.
fn datadog_log_entries(body: &[u8]) -> Result<Vec<Value>, Response> {
    let text = String::from_utf8_lossy(body);
    if text.trim_matches(js_is_space).is_empty() {
        return Ok(Vec::new());
    }
    if let Ok(document) = serde_json::from_str::<Value>(&text) {
        return match document {
            Value::Array(entries) => Ok(entries),
            Value::Object(_) => Ok(vec![document]),
            _ => Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is JSON, but neither a log nor an array of logs.",
            )),
        };
    }
    let mut entries = Vec::new();
    let mut readable = 0usize;
    for line in text
        .split('\n')
        .map(|line| line.trim_matches(js_is_space))
        .filter(|line| !line.is_empty())
    {
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(logs)) => {
                readable += 1;
                entries.extend(logs);
            }
            Ok(log @ Value::Object(_)) => {
                readable += 1;
                entries.push(log);
            }
            _ => {}
        }
    }
    if readable == 0 {
        return Err(datadog_error(
            StatusCode::BAD_REQUEST,
            "The body is not a JSON log, an array of logs, or NDJSON.",
        ));
    }
    Ok(entries)
}

/// Decodes a Datadog v1 or v2 series payload (JSON or protobuf `MetricPayload` on v2)
/// into a typed [`OtlpMetricsRequest`].
fn datadog_series_to_otlp(
    body: &[u8],
    version: DatadogSeriesVersion,
    is_proto: bool,
) -> Result<OtlpMetricsRequest, Response> {
    let now = Utc::now();
    if is_proto && version == DatadogSeriesVersion::V2 {
        return decode_datadog_series_proto(body, now).map_err(|_| {
            datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is not a valid Datadog MetricPayload protobuf.",
            )
        });
    }

    let payload: Value = serde_json::from_slice(body)
        .map_err(|_| datadog_error(StatusCode::BAD_REQUEST, "The body is not valid JSON."))?;
    let entries = match &payload {
        Value::Array(entries) => entries,
        Value::Object(record) => match record.get("series") {
            Some(Value::Array(entries)) => entries,
            _ => return Err(datadog_not_a_series_payload()),
        },
        _ => return Err(datadog_not_a_series_payload()),
    };
    let mut metrics = Vec::new();
    for entry in entries.iter().filter_map(Value::as_object) {
        let metric = datadog_text(entry.get("metric"));
        if metric.is_empty() {
            continue;
        }
        let host = match version {
            DatadogSeriesVersion::V1 => datadog_text(entry.get("host")),
            DatadogSeriesVersion::V2 => datadog_v2_host(entry.get("resources")),
        };
        let unit = datadog_text(entry.get("unit"));
        let attrs = datadog_tags_to_key_values(
            &datadog_tag_list(entry.get("tags")),
            (!host.is_empty()).then_some(host.as_str()),
        );
        let points = entry.get("points").and_then(Value::as_array);
        let mut dps = Vec::new();
        for point in points.into_iter().flatten() {
            let (timestamp, value) = match (version, point) {
                (DatadogSeriesVersion::V1, Value::Array(pair)) => (pair.first(), pair.get(1)),
                (DatadogSeriesVersion::V2, Value::Object(point)) => {
                    (point.get("timestamp"), point.get("value"))
                }
                _ => (None, None),
            };
            let (Some(time), Some(value)) = (
                datadog_point_time(timestamp, now),
                datadog_point_value(value),
            ) else {
                continue;
            };
            dps.push(NumberDataPoint {
                attributes: attrs.clone(),
                start_time_unix_nano: 0,
                time_unix_nano: datetime_to_unix_nano(time),
                value: Some(NumberValue::Double(value)),
                exemplars: Vec::new(),
                flags: 0,
            });
        }
        if dps.is_empty() {
            continue;
        }
        let is_count = matches!(
            entry.get("type"),
            Some(Value::Number(n)) if n.as_u64() == Some(1)
        ) || matches!(
            entry.get("type").and_then(Value::as_str),
            Some(s) if s.eq_ignore_ascii_case("count")
        );
        let data = if is_count {
            OtlpMetricData::Sum {
                data_points: dps,
                aggregation_temporality: 1,
                is_monotonic: true,
            }
        } else {
            OtlpMetricData::Gauge(dps)
        };
        metrics.push(OtlpMetric {
            name: metric,
            description: String::new(),
            unit,
            data,
        });
    }
    if metrics.is_empty() {
        return Ok(OtlpMetricsRequest::default());
    }
    Ok(OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: None,
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "oneuptime-datadog-series".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    })
}

fn datadog_not_a_series_payload() -> Response {
    datadog_error(
        StatusCode::BAD_REQUEST,
        r#"The body is not a Datadog series payload ({"series": [...]})."#,
    )
}

/// Text as Node's `readText` reads it: trimmed, and "" for anything else.
fn datadog_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| text.trim().to_string())
        .unwrap_or_default()
}

/// A v2 series' host: the name of its first `host` resource.
fn datadog_v2_host(resources: Option<&Value>) -> String {
    let resources = resources.and_then(Value::as_array);
    resources
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .find_map(|resource| {
            let kind = datadog_text(resource.get("type"));
            let name = datadog_text(resource.get("name"));
            (kind.eq_ignore_ascii_case("host") && !name.is_empty()).then_some(name)
        })
        .unwrap_or_default()
}

/// A tag list as Node's `readTagList` reads one: an array's strings, or
/// `"a:b,c"` split at its commas.
fn datadog_tag_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) => text.split(',').map(ToString::to_string).collect(),
        Some(Value::Array(tags)) => tags
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

/// A point's time as Node's `pointTime` reads it: none, null or 0 is now;
/// a number or text is an epoch time (`datadog_epoch_nanos`); anything else,
/// and a time past what i64 nanoseconds hold, is no time and drops the point.
fn datadog_point_time(timestamp: Option<&Value>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let text = match timestamp {
        None | Some(Value::Null) => return Some(now),
        Some(Value::Number(number)) => {
            let value = number.as_f64()?;
            if value == 0.0 {
                return Some(now);
            }
            if value < 0.0 {
                return None;
            }
            js_number_text(value)
        }
        Some(Value::String(text)) => text.trim().to_string(),
        Some(_) => return None,
    };
    let nanos = datadog_epoch_nanos(&text)?;
    Some(DateTime::from_timestamp_nanos(i64::try_from(nanos).ok()?))
}

/// Nanoseconds since the epoch from digits with an optional fraction, as
/// Node's `epochToUnixNano` reads them: up to 11 whole digits are seconds,
/// up to 14 milliseconds, 17 microseconds and 19 nanoseconds; more, or 0,
/// is no time.
fn datadog_epoch_nanos(text: &str) -> Option<i128> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits(whole) || (text.contains('.') && !digits(fraction)) {
        return None;
    }
    let whole = whole.trim_start_matches('0');
    let fraction_digits: usize = match whole.len() {
        0..=11 => 9,
        12..=14 => 6,
        15..=17 => 3,
        18..=19 => 0,
        _ => return None,
    };
    let scale = 10_i128.pow(u32::try_from(fraction_digits).ok()?);
    let kept: String = fraction.chars().take(fraction_digits).collect();
    let fraction_value = format!("{kept:0<fraction_digits$}");
    let nanos =
        whole.parse::<i128>().unwrap_or(0) * scale + fraction_value.parse::<i128>().unwrap_or(0);
    (nanos != 0).then_some(nanos)
}

/// A point's value as Node's `pointValue` reads it: a number, or text that
/// is one.
fn datadog_point_value(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::String(text) => numeric_text_value(text),
        other => other.as_f64(),
    }
}

/// The Agent's distribution metrics: decodes protobuf `SketchPayload`
/// (`agent_payload.proto`) into OTLP Summary points, as well as JSON fallback payloads.
async fn datadog_sketches(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let now = Utc::now();
    let now_ns = datetime_to_unix_nano(now);
    let req = if let Ok(val) = serde_json::from_slice::<Value>(&decoded) {
        let mut metrics = Vec::new();
        if let Some(sketches) = val.get("sketches").and_then(Value::as_array) {
            for sk in sketches {
                let metric = sk
                    .get("metric")
                    .and_then(Value::as_str)
                    .unwrap_or("dd.sketch");
                let avg = sk.get("avg").and_then(Value::as_f64).unwrap_or(0.0);
                let host = sk.get("host").and_then(Value::as_str);
                let attrs = datadog_tags_to_key_values(&datadog_tag_list(sk.get("tags")), host);
                metrics.push(OtlpMetric {
                    name: metric.to_string(),
                    description: String::new(),
                    unit: String::new(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: attrs,
                        start_time_unix_nano: 0,
                        time_unix_nano: now_ns,
                        value: Some(NumberValue::Double(avg)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }]),
                });
            }
        }
        if metrics.is_empty() {
            OtlpMetricsRequest::default()
        } else {
            OtlpMetricsRequest {
                resource_metrics: vec![ResourceMetrics {
                    resource: None,
                    scope_metrics: vec![ScopeMetrics {
                        scope: Some(InstrumentationScope {
                            name: "oneuptime-datadog-sketches".to_string(),
                            ..InstrumentationScope::default()
                        }),
                        metrics,
                        schema_url: String::new(),
                    }],
                    schema_url: String::new(),
                }],
            }
        }
    } else {
        decode_datadog_sketches_proto(&decoded, now).unwrap_or_default()
    };

    if !req.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

async fn datadog_check_run(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, false);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let val: Value = serde_json::from_slice(&decoded)
        .map_err(|_| datadog_error(StatusCode::BAD_REQUEST, "The body is not valid JSON."))?;
    let checks: Vec<Value> = match val {
        Value::Array(arr) => arr,
        Value::Object(_) => vec![val],
        _ => {
            return Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is not a Datadog check run, nor an array of them.",
            ))
        }
    };
    let now = Utc::now();
    let metrics: Vec<OtlpMetric> = checks
        .into_iter()
        .map(|chk| {
            let name = chk
                .get("check")
                .and_then(Value::as_str)
                .unwrap_or("service");
            let status_num = chk.get("status").and_then(Value::as_f64).unwrap_or(0.0);
            let time = datadog_point_time(chk.get("timestamp"), now).unwrap_or(now);
            let mut attrs = datadog_tags_to_key_values(
                &datadog_tag_list(chk.get("tags")),
                chk.get("host_name").and_then(Value::as_str),
            );
            if let Some(msg) = chk
                .get("message")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                attrs.push(kv_str("datadog.check.message", msg));
            }
            OtlpMetric {
                name: format!("datadog.check.{name}"),
                description: String::new(),
                unit: String::new(),
                data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                    attributes: attrs,
                    start_time_unix_nano: 0,
                    time_unix_nano: datetime_to_unix_nano(time),
                    value: Some(NumberValue::Double(status_num)),
                    exemplars: Vec::new(),
                    flags: 0,
                }]),
            }
        })
        .collect();

    if !metrics.is_empty() {
        let req = OtlpMetricsRequest {
            resource_metrics: vec![ResourceMetrics {
                resource: None,
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-datadog-check".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }],
        };
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &req,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok((StatusCode::ACCEPTED, Json(json!({ "status": "ok" }))).into_response())
}

/// The Agent's key check: `{ valid: true }` behind the ingest guard, whose
/// refusals are its own.
async fn datadog_validate(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "valid": true }))).into_response())
}

async fn datadog_accept_metadata(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({}))).into_response())
}

async fn datadog_accept_stats(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    let token = extract_datadog_token(&headers, false);
    authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Which traces route a request came in on: what it may authenticate with
/// and how a batch taken is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DatadogTracesRoute {
    /// `/api/v0.2/traces`, the Agent's: DD-API-KEY only.
    Agent,
    /// `/v0.3/traces`, a tracer's: answered with "OK\n".
    TracerV03,
    /// `/v0.4/traces` and `/v0.5/traces`: answered with the sampling rates
    /// by service, none.
    Tracer,
}

impl DatadogTracesRoute {
    /// Node's answer to a batch taken (DatadogIngestService).
    fn taken(self) -> Response {
        match self {
            Self::Agent => (StatusCode::ACCEPTED, Json(json!({}))).into_response(),
            Self::TracerV03 => (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                "OK\n",
            )
                .into_response(),
            Self::Tracer => {
                (StatusCode::OK, Json(json!({ "rate_by_service": {} }))).into_response()
            }
        }
    }
}

async fn datadog_agent_traces(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::Agent).await
}

async fn datadog_tracer_traces_v03(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::TracerV03).await
}

async fn datadog_tracer_traces(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    handle_datadog_traces(state, headers, body, DatadogTracesRoute::Tracer).await
}

/// Datadog traces: decodes Protobuf (`AgentPayload` + `IdxTracerPayload` on `/api/v0.2/traces`),
/// MessagePack (v0.3/v0.4/v0.5), and JSON into typed OTLP spans routed through the unified pipeline.
async fn handle_datadog_traces(
    state: TelemetryState,
    headers: HeaderMap,
    body: Bytes,
    route: DatadogTracesRoute,
) -> Result<Response, Response> {
    let allow_tracer_auth = route != DatadogTracesRoute::Agent;
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = extract_datadog_token(&headers, allow_tracer_auth);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Datadog,
    )
    .await?;
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Traces)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let content_type = header_str(&headers, "content-type").unwrap_or("");
    let is_agent = route == DatadogTracesRoute::Agent;
    let is_v05 = header_str(&headers, "x-datadog-trace-version").is_some_and(|v| v.contains("0.5"));
    let otlp_traces =
        decode_datadog_traces_payload(content_type, &decoded, is_agent, is_v05, Utc::now());

    if !otlp_traces.resource_spans.is_empty() {
        ingest_otlp_traces(
            &state,
            &policy,
            &headers,
            &otlp_traces,
            decoded.len() as u64,
            OverBudget::Dropped,
        )
        .await?;
    }

    Ok(route.taken())
}

// ============================================================================
// 5. Sentry (`POST /sentry/api/{sentryProjectId}/{envelope,store}`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
struct SentryQuery {
    sentry_key: Option<String>,
}

/// The key of a Sentry SDK's request: `X-Sentry-Auth: Sentry sentry_key=<key>, ...`
/// (server SDKs), else `?sentry_key=<key>` (browser SDKs, so a report is a
/// simple request with no CORS preflight); a key in OneUptime's own headers
/// wins, as on every compatible endpoint.
fn extract_sentry_key(headers: &HeaderMap, query: &SentryQuery) -> Option<String> {
    oneuptime_header_key(headers).or_else(|| {
        sentry_auth_key(headers)
            .or_else(|| query.sentry_key.as_deref().and_then(usable_key))
            .map(|key| normalize_key(&key))
    })
}

/// `sentry_key` among the comma-separated pairs of `X-Sentry-Auth`, after an
/// optional leading `Sentry` word, any case.
fn sentry_auth_key(headers: &HeaderMap) -> Option<String> {
    let header = header_str(headers, "x-sentry-auth")?.trim();
    let pairs = match header.get(..6) {
        Some(word) if word.eq_ignore_ascii_case("sentry") => {
            let rest = header[6..].trim_start();
            if rest.len() < header.len() - 6 {
                rest
            } else {
                header
            }
        }
        _ => header,
    };
    pairs.split(',').find_map(|pair| {
        let (name, value) = pair.split_once('=')?;
        // The first sentry_key pair decides, even when it holds no key.
        name.trim()
            .eq_ignore_ascii_case("sentry_key")
            .then(|| usable_key(value))
    })?
}

async fn resolve_sentry_materialize_context(
    pool: &PgPool,
    project_id: &str,
    resource: Option<&OtlpResource>,
    pinned_service: Option<&str>,
    header_service: Option<&str>,
    now: DateTime<Utc>,
) -> (Option<OtlpResource>, RowMaterializeContext) {
    let override_svc = pinned_service
        .or(header_service)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let effective_res = match (resource, override_svc) {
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
    };

    let mut res_map = BTreeMap::new();
    if let Some(ref res) = effective_res {
        for kv in &res.attributes {
            res_map.insert(kv.key.clone(), kv.value.to_attr_string());
        }
    }
    let explicit_service_name = res_map
        .get("service.name")
        .cloned()
        .filter(|s| !s.trim().is_empty());
    let service_name = explicit_service_name
        .clone()
        .unwrap_or_else(|| UNKNOWN_SERVICE_NAME.to_string());

    let mut primary_entity_id = project_id.to_string();
    let mut retention_days = DEFAULT_TELEMETRY_RETENTION_DAYS;
    if let Some(ref svc_name) = explicit_service_name {
        if Uuid::parse_str(project_id).is_ok() {
            let store = PgTelemetryServiceStore::new(pool.clone());
            let found = match store.find_service(project_id, svc_name).await {
                Ok(Some(res)) => Some(res),
                Ok(None) => store.create_service(project_id, svc_name).await.ok(),
                Err(_) => None,
            };
            if let Some(res) = found {
                primary_entity_id = res.service_id;
                // The service's own days count only while `telemetry-retention` is active
                // (`applyRetentionOverrideEdition`).
                let own_days = RetentionOverrides {
                    resource_days: res.retain_telemetry_data_for_days,
                    ..RetentionOverrides::default()
                }
                .counted()
                .resource_days;
                if let Some(days) = own_days.filter(|&d| d > 0) {
                    retention_days = days;
                }
            }
        }
    }

    let (entity_keys, scalar_entity_keys) = extract_resource_entity_keys(project_id, &res_map);
    let mut resource_stamps = BTreeMap::new();
    resource_stamps.insert(
        "oneuptime.service.id".to_string(),
        primary_entity_id.clone(),
    );
    resource_stamps.insert("oneuptime.service.name".to_string(), service_name);
    let ctx = RowMaterializeContext {
        project_id: project_id.to_string(),
        primary_entity_id,
        primary_entity_type: SERVICE_ENTITY_TYPE.to_string(),
        entity_keys,
        scalar_entity_keys,
        resource_stamps,
        retention_days,
        now,
    };
    (effective_res, ctx)
}

async fn write_sentry_decoded(
    state: &TelemetryState,
    policy: &crate::auth::TelemetryKeyPolicy,
    headers: &HeaderMap,
    decoded: &DecodedSentryPayload,
    payload_bytes: u64,
) -> Result<(), Response> {
    let otlp_handles_pg_exceptions = state
        .otlp_service
        .as_ref()
        .is_some_and(|svc| svc.service_resolver.pg_pool().is_some());

    if otlp_handles_pg_exceptions || state.pg_pool.is_none() {
        if !decoded.traces.resource_spans.is_empty() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                &decoded.traces,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        if !decoded.logs.resource_logs.is_empty() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                &decoded.logs,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        }
        return Ok(());
    }

    let Some(pool) = state.pg_pool.as_ref() else {
        return Ok(());
    };
    let svc_hdr = service_name_header(headers);
    let now = Utc::now();

    if !decoded.traces.resource_spans.is_empty() {
        let mut span_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        for rs in &decoded.traces.resource_spans {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rs.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                svc_hdr,
                now,
            )
            .await;
            for ss in &rs.scope_spans {
                for sp in &ss.spans {
                    let mut row = span_to_row(sp, effective_res.as_ref(), ss.scope.as_ref(), &ctx);
                    if !apply_span_repairs(&mut row) {
                        continue;
                    }
                    let extracted = extract_exceptions_with_fingerprints_from_span(
                        &row,
                        None,
                        "",
                        now,
                        ctx.retention_days,
                    );
                    exc_pairs.extend(extracted);
                    if let Ok(val) = serde_json::to_value(&row) {
                        span_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads = resolve_exception_items_in_pg(pool, &mut exc_pairs, &[]).await;

        if state.otlp_service.is_some() {
            ingest_otlp_traces(
                state,
                policy,
                headers,
                &decoded.traces,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Traces,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry traces"
                );
            }
        }
    }

    if !decoded.logs.resource_logs.is_empty() {
        let mut log_rows = Vec::new();
        let mut exc_pairs: Vec<(ExceptionItemV3, OccurrenceFingerprints)> = Vec::new();
        let mut exc_stored_only: Vec<Vec<String>> = Vec::new();
        for rl in &decoded.logs.resource_logs {
            let (effective_res, ctx) = resolve_sentry_materialize_context(
                pool,
                &policy.project_id,
                rl.resource.as_ref(),
                policy.pinned_service_name.as_deref(),
                svc_hdr,
                now,
            )
            .await;
            for sl in &rl.scope_logs {
                for record in &sl.log_records {
                    let mut row =
                        log_record_to_row(record, effective_res.as_ref(), sl.scope.as_ref(), &ctx);
                    apply_special_log_parsers(&mut row, record.time_unix_nano > 0);
                    if let Some((exc, fps, stored_only)) = extract_exception_from_log_with_stored(
                        &row,
                        &row,
                        "",
                        now,
                        ctx.retention_days,
                    ) {
                        exc_pairs.push((exc, fps));
                        exc_stored_only.push(stored_only);
                    }
                    if let Ok(val) = serde_json::to_value(&row) {
                        log_rows.push(val);
                    }
                }
            }
        }

        let exc_payloads =
            resolve_exception_items_in_pg(pool, &mut exc_pairs, &exc_stored_only).await;

        if state.otlp_service.is_some() {
            ingest_otlp_logs(
                state,
                policy,
                headers,
                &decoded.logs,
                payload_bytes,
                OverBudget::Dropped,
            )
            .await?;
        } else if count_batch(
            budget_gate(state),
            &policy.project_id,
            &policy.id,
            BudgetSignal::Logs,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await?
        .is_some()
        {
            let exc_json: Vec<Value> = exc_pairs
                .into_iter()
                .filter_map(|(row, _)| serde_json::to_value(&row).ok())
                .collect();
            write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &log_rows).await?;
            write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", &exc_json).await?;
        }

        if !exc_payloads.is_empty() {
            if let Err(err) =
                save_or_update_telemetry_exceptions_batch(pool, &exc_payloads, now).await
            {
                tracing::warn!(
                    project_id = %policy.project_id,
                    count = exc_payloads.len(),
                    error = %err,
                    "Failed to upsert TelemetryException issues from Sentry logs"
                );
            }
        }
    }

    Ok(())
}

async fn sentry_envelope(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Profiles),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let parsed = parse_sentry_envelope(&decoded).map_err(sentry_failure)?;
    write_sentry_decoded(&state, &policy, &headers, &parsed, decoded.len() as u64).await?;

    Ok(sentry_answer(parsed.event_id))
}

async fn sentry_store(
    State(state): State<TelemetryState>,
    Path(_sentry_project_id): Path<String>,
    headers: HeaderMap,
    Query(query): Query<SentryQuery>,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let key = extract_sentry_key(&headers, &query);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        key.as_deref(),
        TelemetryIngestSurface::Sentry,
    )
    .await?;
    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(traces), Some(_)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
    ) {
        traces.count(refused_key(&policy));
        return Err(shed_refusal_with_message(
            traces.retry_after_seconds,
            traces.message,
        ));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let ev: Value = serde_json::from_slice(&decoded)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| sentry_failure("The body is not a JSON event.".to_string()))?;
    let event_id = sentry_event_id_or_new(&ev);

    let mut parsed = DecodedSentryPayload {
        event_id: Some(event_id.clone()),
        ..DecodedSentryPayload::default()
    };
    translate_sentry_event_value(&ev, None, Utc::now(), &mut parsed);
    write_sentry_decoded(&state, &policy, &headers, &parsed, decoded.len() as u64).await?;

    Ok(sentry_answer(Some(event_id)))
}

fn sentry_failure(detail: String) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "detail": detail }))).into_response()
}

fn sentry_answer(event_id: Option<String>) -> Response {
    let body = event_id.map_or_else(|| json!({}), |id| json!({ "id": id }));
    (StatusCode::OK, Json(body)).into_response()
}

fn sentry_event_id(value: Option<&Value>) -> Option<String> {
    normalize_hex_id(value?.as_str()?, 32)
}

fn sentry_event_id_or_new(event: &Value) -> String {
    sentry_event_id(event.get("event_id")).unwrap_or_else(|| Uuid::new_v4().simple().to_string())
}

fn parse_sentry_envelope(bytes: &[u8]) -> Result<DecodedSentryPayload, String> {
    let first_nl = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let env_hdr: Value = serde_json::from_slice(&bytes[..first_nl])
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| "The envelope header (its first line) is not a JSON object.".to_string())?;
    let now = Utc::now();
    let mut parsed = DecodedSentryPayload {
        event_id: sentry_event_id(env_hdr.get("event_id")),
        ..DecodedSentryPayload::default()
    };

    let mut pos = (first_nl + 1).min(bytes.len());
    let mut item_number = 0usize;
    while pos < bytes.len() {
        while pos < bytes.len() && (bytes[pos] == b'\n' || bytes[pos] == b'\r') {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let hdr_end = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(bytes.len(), |i| pos + i);
        item_number += 1;
        let item_hdr: Value = serde_json::from_slice(&bytes[pos..hdr_end])
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| format!("The header of item {item_number} is not a JSON object."))?;
        pos = (hdr_end + 1).min(bytes.len());

        let item_type = item_hdr.get("type").and_then(Value::as_str).unwrap_or("");
        let payload_slice = if let Some(len) = item_hdr.get("length").and_then(Value::as_u64) {
            let end = usize::try_from(len)
                .ok()
                .and_then(|len| pos.checked_add(len))
                .filter(|&e| e <= bytes.len())
                .ok_or_else(|| {
                    format!(
                        "Item {item_number} says it is {len} bytes long, past the end of the envelope."
                    )
                })?;
            let slice = &bytes[pos..end];
            pos = end;
            slice
        } else {
            let line_end = bytes[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(bytes.len(), |i| pos + i);
            let slice = &bytes[pos..line_end];
            pos = (line_end + 1).min(bytes.len());
            slice
        };

        let Ok(item_json @ Value::Object(_)) = serde_json::from_slice::<Value>(payload_slice)
        else {
            continue;
        };
        match item_type {
            "event" => {
                parsed
                    .event_id
                    .get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                translate_sentry_event_value(&item_json, Some(&env_hdr), now, &mut parsed);
            }
            "transaction" => {
                parsed
                    .event_id
                    .get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                let mut tx_val = item_json;
                if let Some(obj) = tx_val.as_object_mut() {
                    obj.entry("type".to_string())
                        .or_insert_with(|| Value::String("transaction".to_string()));
                }
                translate_sentry_event_value(&tx_val, Some(&env_hdr), now, &mut parsed);
            }
            "log" => translate_sentry_log_item(&item_json, Some(&env_hdr), now, &mut parsed),
            "check_in" => translate_sentry_check_in(&item_json, Some(&env_hdr), now, &mut parsed),
            "feedback" | "user_report" => {
                translate_sentry_feedback(&item_json, Some(&env_hdr), now, &mut parsed);
            }
            _ => {}
        }
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::TelemetryKeyPolicy;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn sentry_envelope_and_store_accept_trailing_slashes_with_and_without_telemetry_prefix(
    ) -> TestResult {
        let (state, store, buffer, _, _) = TelemetryState::in_memory();
        let mut sentry_key = TelemetryKeyPolicy::browser("k-br", "proj-1", "sentry-pub-key");
        sentry_key.allowed_origins = vec!["https://shop.example".to_string()];
        store.upsert_key(sentry_key);

        let app = router(state);
        let envelope = "{\"event_id\":\"9EC79C33-EC99-42AB-8353-589FCB2E04DC\"}\n{\"type\":\"event\"}\n{\"message\":\"boom\",\"level\":\"error\"}\n";

        for uri in [
            "/sentry/api/1/envelope",
            "/sentry/api/1/envelope/",
            "/telemetry/sentry/api/1/envelope",
            "/telemetry/sentry/api/1/envelope/",
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("origin", "https://shop.example")
                .header(
                    "x-sentry-auth",
                    "Sentry sentry_version=7, sentry_key=sentry-pub-key",
                )
                .body(Body::from(envelope))?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
            let body = resp.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&body)?;
            assert_eq!(parsed["id"], "9ec79c33ec9942ab8353589fcb2e04dc");
        }
        assert_eq!(buffer.rows_for_table("LogItemV3").len(), 4);

        let store_payload = r#"{"event_id":"fc6d8c0c43fc4630ad850ee518f1b9d0","type":"transaction","transaction":"POST /pay","contexts":{"trace":{"trace_id":"1","span_id":"2"}}}"#;
        for uri in [
            "/sentry/api/42/store?sentry_key=sentry-pub-key",
            "/sentry/api/42/store/?sentry_key=sentry-pub-key",
            "/telemetry/sentry/api/42/store?sentry_key=sentry-pub-key",
            "/telemetry/sentry/api/42/store/?sentry_key=sentry-pub-key",
        ] {
            let req = Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("origin", "https://shop.example")
                .body(Body::from(store_payload))?;
            let resp = app.clone().oneshot(req).await?;
            assert_eq!(resp.status(), StatusCode::OK, "uri={uri}");
            let body = resp.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&body)?;
            assert_eq!(parsed["id"], "fc6d8c0c43fc4630ad850ee518f1b9d0");
        }
        assert_eq!(buffer.rows_for_table("SpanItemV3").len(), 4);
        Ok(())
    }
}
