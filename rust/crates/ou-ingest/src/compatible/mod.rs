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

mod datadog;
mod splunk_and_sentry;

use datadog::*;
use splunk_and_sentry::*;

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

    #[test]
    fn decode_prometheus_write_request_and_loki_proto_and_json_cover_decoders() {
        use crate::wire::ProtoWriter;

        // Prometheus WriteRequest via decode_prometheus_write_request
        let mut pw = ProtoWriter::new();
        let mut ts = ProtoWriter::new();
        let mut l1 = ProtoWriter::new();
        l1.write_string_field(1, "__name__");
        l1.write_string_field(2, "jobs_total");
        ts.write_bytes_field(1, &l1.into_bytes());
        let mut s1 = ProtoWriter::new();
        s1.write_f64_field(1, 5.0);
        s1.write_varint_field(2, 1_700_000_000_000);
        ts.write_bytes_field(2, &s1.into_bytes());
        pw.write_bytes_field(1, &ts.into_bytes());

        let parsed = decode_prometheus_write_request("proj-1", &pw.into_bytes());
        assert!(parsed.is_ok());
        if let Ok(res) = parsed {
            assert_eq!(res.samples_written(), 1);
            assert_eq!(res.histograms_written(), 0);
            assert!(res.refusal_text().is_none());
            assert_eq!(res.rows.len(), 1);
        }

        // Loki protobuf logproto.PushRequest with timestamp + line + structured_metadata + skip fields
        let mut lp = ProtoWriter::new();
        let mut stream = ProtoWriter::new();
        stream.write_string_field(1, r#"{service="api", level="error"}"#);
        let mut entry = ProtoWriter::new();
        let mut ts_pb = ProtoWriter::new();
        ts_pb.write_varint_field(1, 1_700_000_000);
        ts_pb.write_varint_field(2, 500_000);
        ts_pb.write_varint_field(99, 0);
        entry.write_bytes_field(1, &ts_pb.into_bytes());
        entry.write_string_field(2, "request failed");
        let mut meta = ProtoWriter::new();
        meta.write_string_field(1, "trace_id");
        meta.write_string_field(2, "0123456789abcdef0123456789abcdef");
        meta.write_varint_field(99, 0);
        entry.write_bytes_field(3, &meta.into_bytes());
        entry.write_varint_field(99, 0);
        stream.write_bytes_field(2, &entry.into_bytes());
        stream.write_varint_field(99, 0);
        lp.write_bytes_field(1, &stream.into_bytes());
        lp.write_varint_field(99, 0);

        let loki_rows = decode_loki_proto("proj-1", &lp.into_bytes());
        assert!(loki_rows.is_ok());
        assert_eq!(loki_rows.map(|r| r.len()).ok(), Some(1));
        assert!(decode_loki_proto(
            "proj-1",
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]
        )
        .is_err());

        // Loki JSON edge cases: invalid JSON, missing streams, structured metadata array
        assert!(decode_loki_json_to_otlp(b"not-json").is_err());
        assert!(decode_loki_json_to_otlp(b"{}").is_err());
        let ok_json = br#"{"streams":[{"stream":{"app":"web"},"values":[["1700000000000000000","hi",{"req":"1"}]]}]}"#;
        let otlp = decode_loki_json_to_otlp(ok_json);
        assert!(otlp.is_ok());
    }
}
