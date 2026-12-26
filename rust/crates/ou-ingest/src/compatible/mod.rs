//! Phase 3.3 (#13717): Compatible Observability Protocols:
//! - Prometheus Remote Write (`POST /prometheus/api/v1/write`)
//! - Loki (`POST /loki/api/v1/push`, `GET /telemetry/ready`)
//! - Splunk HEC (`POST /services/collector{,/event,/event/1.0,/raw,/raw/1.0}`,
//!   `GET /services/collector/health{,/1.0}`)
//! - Datadog (logs, series v1/v2, sketches, check_run, validate, intake, metadata, traces v0.2/v0.3/v0.4/v0.5, stats)
//! - Sentry (`POST /sentry/api/{sentryProjectId}/{envelope,store}`)

use crate::auth::{
    authenticate_http, check_project_signal_shed_429, check_telemetry_token,
    ingestion_disabled_ok_response, refused_key, shed_refusal_with_message, stamp_key_use,
    IngestSignal, TelemetryIngestSurface, TelemetryKeyPolicy, TelemetryState,
};
use crate::compatible_decoders::{decode_prometheus_remote_write, is_prometheus_v2};
use crate::otlp_bridge::{
    budget_gate, count_batch, datetime_to_unix_nano, ensure_service_resource, ingest_otlp_logs,
    ingest_otlp_metrics, ingest_otlp_profiles, ingest_otlp_traces, kv_str,
    materialize_otlp_logs_to_json, materialize_otlp_metrics_to_json, pinned_by_header,
    service_name_header, OverBudget, DEFAULT_TELEMETRY_RETENTION_DAYS, UNKNOWN_SERVICE_NAME,
};
use crate::otlp_fields::{normalize_hex_id, severity_from_word};
use crate::secondary::LARGE_BODY_LIMIT;
use crate::wire::{
    capture_request_id, header_str, hold_share, log_requests_too_large, read_body_http, read_json,
    read_snappy_or_raw_http, write_rows_http, BodyRefusal, ProtoReader, WireCodecError,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_config::{js, js_json};
use ou_runtime::app_metrics::telemetry_ingest::IngestRoute;
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_telemetry::auth::BudgetSignal;
pub(crate) use ou_telemetry::decode_base64_like_node;
use ou_telemetry::exception::{
    extract_exception_from_log_with_stored, extract_exceptions_with_fingerprints_from_span,
    OccurrenceFingerprints,
};
use ou_telemetry::exception_store::{
    resolve_exception_items_in_pg, save_or_update_telemetry_exceptions_batch,
};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_record_to_row, span_to_row, AnyValue, ExceptionItemV3,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs,
    RowMaterializeContext, ScopeLogs,
};
use ou_telemetry::resource_entities::{attribute_texts, extract_resource_entity_keys};
use ou_telemetry::retention_edition::RetentionOverrides;
use ou_telemetry::service_resolution::{
    PgTelemetryServiceStore, TelemetryServiceStore, SERVICE_ENTITY_TYPE,
};
use ou_telemetry::span_repair::apply_span_repairs;
use ou_telemetry::special_logs::apply_special_log_parsers;
use ou_telemetry::unpacked::{attributes_bytes, texts_bytes, Unpacked, UnpackedTooLarge};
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
        .route("/services/collector/raw/1.0", post(splunk_hec_raw))
        .route("/services/collector/health", get(splunk_hec_health))
        .route("/services/collector/health/1.0", get(splunk_hec_health))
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
            post(datadog_tracer_traces_v04).put(datadog_tracer_traces_v04),
        )
        .route(
            "/datadog/v0.5/traces",
            post(datadog_tracer_traces_v05).put(datadog_tracer_traces_v05),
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
        .nest(
            "/telemetry",
            prefixed.clone().route("/ready", get(loki_ready)),
        )
        .merge(prefixed)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            key_before_body,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(hold_share))
        .layer(axum::middleware::from_fn(log_requests_too_large))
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
            ("/services/collector/raw/1.0", splunk),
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
        | "/services/collector/raw"
        | "/services/collector/raw/1.0" => (Schemes(SPLUNK_KEY_SCHEMES), S::SplunkHec),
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

// ============================================================================
// 1. Prometheus Remote Write (`POST /prometheus/api/v1/write`)
// ============================================================================

/// The messages of remote write that are read, for a sender whose own is not.
const PROMETHEUS_ACCEPT: HeaderValue = HeaderValue::from_static(
    "application/x-protobuf;proto=prometheus.WriteRequest, application/x-protobuf;proto=io.prometheus.write.v2.Request",
);

/// A refusal of remote write. That of a message or a coding that is not read says which are, as
/// version 2.0 asks.
fn prometheus_refusal(mut refusal: Response) -> Response {
    if refusal.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        let headers = refusal.headers_mut();
        headers.insert(header::ACCEPT, PROMETHEUS_ACCEPT);
        headers.insert(header::ACCEPT_ENCODING, HeaderValue::from_static("snappy"));
    }
    refusal
}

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
    let policy = pinned_by_header(policy, &headers);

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

    let content_type = header_str(&headers, "content-type").unwrap_or("");
    let Some(is_v2) = is_prometheus_v2(content_type) else {
        let refusal = (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "Unsupported remote write proto. Send prometheus.WriteRequest (remote write 1.0) or io.prometheus.write.v2.Request (2.0).",
        );
        return Ok(prometheus_refusal(refusal.into_response()));
    };

    let encoding = header_str(&headers, "content-encoding")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let proto_bytes = if encoding.is_empty() {
        // Prometheus Remote Write defaults to snappy unless raw protobuf is sent directly.
        read_snappy_or_raw_http(&body, LARGE_BODY_LIMIT).await?
    } else {
        read_body_http(&headers, &body, LARGE_BODY_LIMIT, true)
            .await
            .map_err(prometheus_refusal)?
    };

    let write = decode_prometheus_remote_write(&proto_bytes, is_v2).map_err(|err| {
        let refusal = match err {
            WireCodecError::UnpackedTooLarge(err) => BodyRefusal::TooLarge(err),
            err => BodyRefusal::Unreadable(err.to_string()),
        };
        (
            refusal.status(),
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            refusal.to_string(),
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
            // Over its budget, where a used-up day is final and a rate is tried again, or too
            // large, which is final.
            if matches!(
                err_resp.status(),
                StatusCode::TOO_MANY_REQUESTS
                    | StatusCode::FORBIDDEN
                    | StatusCode::PAYLOAD_TOO_LARGE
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
    // Without these, a sender of version 2.0 takes it that nothing was written.
    if is_v2 {
        for (name, written) in [
            (
                "x-prometheus-remote-write-samples-written",
                write.samples_written,
            ),
            (
                "x-prometheus-remote-write-histograms-written",
                write.histograms_written,
            ),
            (
                "x-prometheus-remote-write-exemplars-written",
                write.exemplars_written,
            ),
        ] {
            resp.headers_mut().insert(name, HeaderValue::from(written));
        }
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
    let rows =
        materialize_otlp_metrics_to_json(project_id, &decoded.request, None, None, Utc::now());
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

/// Loki's readiness, beside the address a client pushes to: Vector's health check asks for it.
async fn loki_ready() -> &'static str {
    "ready\n"
}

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
    let policy = pinned_by_header(policy, &headers);
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let ct = header_str(&headers, "content-type")
        .unwrap_or("application/json")
        .to_ascii_lowercase();
    let is_proto = ct.contains("protobuf") || ct.contains("x-protobuf");

    let decoded = if is_proto && header_str(&headers, "content-encoding").is_none() {
        // Loki protobuf pushes are often snappy-compressed without a Content-Encoding header.
        read_snappy_or_raw_http(&body, LARGE_BODY_LIMIT).await?
    } else {
        read_body_http(&headers, &body, LARGE_BODY_LIMIT, true).await?
    };

    // Node answers a body it cannot read in plain text, which clients log.
    let now = Utc::now();
    let otlp_req = if is_proto {
        decode_loki_proto_to_otlp(&decoded, now)
    } else {
        decode_loki_json_to_otlp(&decoded, now)
    }
    .map_err(|refusal| {
        (
            refusal.status(),
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            refusal.to_string(),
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

/// The labels that name a stream's service, first to last: Loki 3's `discover_service_name`,
/// after `service_name` itself.
const LOKI_SERVICE_LABELS: [&str; 12] = [
    "service_name",
    "service",
    "app",
    "application",
    "name",
    "app_kubernetes_io_name",
    "container",
    "container_name",
    "k8s_container_name",
    "component",
    "workload",
    "job",
];
/// The labels that name a stream's host. `instance` is a scrape target's address, not a host.
const LOKI_HOST_LABELS: [&str; 2] = ["host", "hostname"];
/// The labels and structured metadata that state a level.
const LOKI_LEVEL_LABELS: [&str; 6] = [
    "level",
    "detected_level",
    "severity",
    "lvl",
    "loglevel",
    "log_level",
];
const LOKI_TRACE_ID_LABELS: [&str; 3] = ["trace_id", "traceID", "traceId"];
const LOKI_SPAN_ID_LABELS: [&str; 3] = ["span_id", "spanID", "spanId"];
/// A JSON line longer than this is not parsed for the level it states.
const LOKI_MAX_LEVEL_JSON_LENGTH: usize = 16 * 1024;

/// The first of `names` that `labels` has a value for, without the blanks around it.
fn first_loki_label<'a>(labels: &'a BTreeMap<String, String>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .filter_map(|name| labels.get(*name))
        .map(|value| js::trim(value))
        .find(|value| !value.is_empty())
}

/// The severity number of the level `labels` state, 0 for none.
fn loki_label_severity(labels: &BTreeMap<String, String>) -> i32 {
    first_loki_label(labels, &LOKI_LEVEL_LABELS).map_or(0, severity_from_word)
}

/// The severity number of the level a line states itself, as JSON (`"level":"warn"`) or as logfmt
/// (`level=error`, at the start of a field), 0 for none.
fn loki_line_severity(line: &str) -> i32 {
    let trimmed = js::trim_start(line);
    if trimmed.starts_with('{') && js::utf16_len(trimmed) <= LOKI_MAX_LEVEL_JSON_LENGTH {
        if let Ok(Value::Object(fields)) = js_json::from_str(trimmed) {
            let stated = ["level", "severity", "lvl", "log.level"]
                .iter()
                .filter_map(|key| fields.get(*key).and_then(Value::as_str))
                .map(severity_from_word)
                .find(|number| *number > 0);
            if let Some(number) = stated {
                return number;
            }
        }
    }
    ["level=", "lvl=", "severity="]
        .iter()
        .filter_map(|key| {
            let (at, _) = line
                .match_indices(key)
                .find(|(at, _)| line[..*at].is_empty() || line[..*at].ends_with([' ', '\t']))?;
            let value = &line[at + key.len()..];
            let value = value.strip_prefix('"').unwrap_or(value);
            let letters = value
                .bytes()
                .take(16)
                .take_while(u8::is_ascii_alphabetic)
                .count();
            Some(severity_from_word(&value[..letters]))
        })
        .find(|number| *number > 0)
        .unwrap_or(0)
}

/// An entry's time when it has one, its line, and its structured metadata.
type LokiStreamEntry = (Option<DateTime<Utc>>, String, BTreeMap<String, String>);

/// A stream as Node's `LokiPush.toOtlp` reads one: its labels name the service and the host, and
/// every entry is a log with the labels and its structured metadata as attributes, the metadata's
/// value for a name both have. The level is the metadata's, else the labels', else the one the
/// line states.
fn build_loki_resource_logs(
    labels: &BTreeMap<String, String>,
    entries: Vec<LokiStreamEntry>,
    now: DateTime<Utc>,
    unpacked: &mut Unpacked,
) -> Result<Option<ResourceLogs>, UnpackedTooLarge> {
    if entries.is_empty() {
        return Ok(None);
    }
    let of_an_entry = labels.iter().flat_map(|(name, value)| [name, value]);
    unpacked.records(entries.len(), texts_bytes(of_an_entry.map(String::as_str)))?;
    let now_ns = datetime_to_unix_nano(now);
    let res_attrs: Vec<KeyValue> = [
        (
            "service.name",
            first_loki_label(labels, &LOKI_SERVICE_LABELS),
        ),
        ("host.name", first_loki_label(labels, &LOKI_HOST_LABELS)),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some(kv_str(key, value?)))
    .collect();

    let label_severity = loki_label_severity(labels);
    let mut records = Vec::with_capacity(entries.len());
    for (ts, line, metadata) in entries {
        let severity_number = [loki_label_severity(&metadata), label_severity]
            .into_iter()
            .find(|number| *number > 0)
            .unwrap_or_else(|| loki_line_severity(&line));
        let id = |names: &[&str], length: usize| {
            [&metadata, labels]
                .into_iter()
                .filter_map(|from| first_loki_label(from, names))
                .find_map(|value| normalize_hex_id(value, length))
                .unwrap_or_default()
        };
        let trace_id = id(&LOKI_TRACE_ID_LABELS, 32);
        let span_id = id(&LOKI_SPAN_ID_LABELS, 16);
        let attributes = labels
            .iter()
            .filter(|(name, _)| !metadata.contains_key(*name))
            .chain(&metadata)
            .filter(|(name, _)| !name.is_empty())
            .map(|(name, value)| kv_str(name, value))
            .collect();
        records.push(OtlpLogRecord {
            time_unix_nano: ts.map_or(now_ns, datetime_to_unix_nano),
            observed_time_unix_nano: now_ns,
            severity_number,
            severity_text: canonical_severity_text_for_number(severity_number).to_string(),
            body: Some(AnyValue::String(line)),
            attributes,
            dropped_attributes_count: 0,
            flags: 0,
            trace_id,
            span_id,
            event_name: String::new(),
        });
    }

    Ok(Some(ResourceLogs {
        resource: (!res_attrs.is_empty()).then_some(OtlpResource {
            attributes: res_attrs,
            dropped_attributes_count: 0,
        }),
        scope_logs: vec![ScopeLogs {
            scope: Some(InstrumentationScope {
                name: "loki-push".to_string(),
                ..InstrumentationScope::default()
            }),
            log_records: records,
            schema_url: String::new(),
        }],
        schema_url: String::new(),
    }))
}

/// Decodes a JSON push as Node's `LokiPush.parseJson` reads one: supports both
/// `streams[].values` (with optional 3rd structured-metadata object) and legacy
/// `streams[].entries` (`{ts, line}`).
fn decode_loki_json_to_otlp(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpLogsRequest, BodyRefusal> {
    let val = read_json(bytes, &mut Unpacked::default())?
        .ok_or_else(|| "The body is not valid JSON.".to_string())?;
    let streams = val
        .get("streams")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            r#"The body has no "streams" array. Send {"streams": [{"stream": {...}, "values": [["<unix ns>", "<line>"]]}]}."#
                .to_string()
        })?;
    let mut resource_logs = Vec::new();
    let mut unpacked = Unpacked::default();

    for stream in streams {
        let mut labels = BTreeMap::new();
        if let Some(obj) = stream.get("stream").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(text) = loki_label_text(v) {
                    labels.insert(k.clone(), text);
                }
            }
        } else if let Some(label_str) = stream.get("labels").and_then(Value::as_str) {
            labels.extend(parse_loki_label_set(label_str, &mut unpacked)?);
        }

        let mut entries = Vec::new();
        if let Some(values) = stream.get("values").and_then(Value::as_array) {
            for entry in values {
                let Some([time, Value::String(line), rest @ ..]) =
                    entry.as_array().map(Vec::as_slice)
                else {
                    continue;
                };
                let metadata = rest
                    .first()
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, value)| Some((name.clone(), loki_label_text(value)?)))
                    .collect();
                entries.push((loki_entry_time(time), line.clone(), metadata));
            }
        } else if let Some(legacy_entries) = stream.get("entries").and_then(Value::as_array) {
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
                entries.push((ts, line.to_string(), BTreeMap::new()));
            }
        }
        resource_logs.extend(build_loki_resource_logs(
            &labels,
            entries,
            now,
            &mut unpacked,
        )?);
    }

    Ok(OtlpLogsRequest { resource_logs })
}

/// A JSON label value as Node's `stringPairs` keeps it: text as it is, a
/// number or a boolean as JavaScript's `String()` writes it.
fn loki_label_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => number.as_f64().map(js::number_to_string),
        _ => None,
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
    let now = Utc::now();
    let req = decode_loki_proto_to_otlp(bytes, now).map_err(|refusal| refusal.to_string())?;
    Ok(materialize_otlp_logs_to_json(
        project_id, &req, None, None, now,
    ))
}

fn decode_loki_proto_to_otlp(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpLogsRequest, BodyRefusal> {
    let streams = read_loki_push_streams(bytes).map_err(|err| match err {
        WireCodecError::UnpackedTooLarge(err) => BodyRefusal::TooLarge(err),
        _ => BodyRefusal::Unreadable(
            "The body is not a snappy-compressed logproto.PushRequest.".to_string(),
        ),
    })?;
    let mut unpacked = Unpacked::default();
    let parsed_streams = streams
        .into_iter()
        .map(|(labels, entries)| Ok((parse_loki_label_set(&labels, &mut unpacked)?, entries)))
        .collect::<Result<Vec<_>, BodyRefusal>>()?;
    let mut resource_logs = Vec::new();
    for (labels, entries) in parsed_streams {
        resource_logs.extend(build_loki_resource_logs(
            &labels.into_iter().collect(),
            entries,
            now,
            &mut unpacked,
        )?);
    }
    Ok(OtlpLogsRequest { resource_logs })
}

/// A protobuf push's stream: its label set as sent, and its entries.
type LokiProtoStream = (String, Vec<LokiStreamEntry>);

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
                        let mut meta = BTreeMap::new();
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
                                        meta.insert(k, v);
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
fn parse_loki_label_set(
    text: &str,
    unpacked: &mut Unpacked,
) -> Result<Vec<(String, String)>, BodyRefusal> {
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
        BodyRefusal::Unreadable(format!(
            "The stream's labels are not a valid label set: {shown}"
        ))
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
        unpacked.add(texts_bytes([&*name, &*value]))?;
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
mod sentry;
mod splunk;

use datadog::*;
use sentry::*;
use splunk::*;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixtures::{self, TestResult};
    use axum::body::Body;
    use axum::http::{Method, Request};
    use base64::engine::general_purpose::STANDARD as BASE64_STD;
    use base64::Engine as _;
    use http_body_util::BodyExt as _;
    use tower::ServiceExt as _;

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

    /// Loki pushes, as JSON and as protobuf, against what the last Node server made of them
    /// (#16923): the labels that name the service and the host, and the level of the labels, the
    /// structured metadata and the line itself.
    #[test]
    fn loki_pushes_are_stored_as_node_stored_them() -> TestResult {
        for case in
            node_fixtures::cases(include_str!("../../tests/fixtures/node_loki_pushes.json"))?
        {
            let now = node_fixtures::now();
            let ours = match case["protobuf"].as_str() {
                Some(push) => decode_loki_proto_to_otlp(&BASE64_STD.decode(push)?, now),
                None => decode_loki_json_to_otlp(case["json"].to_string().as_bytes(), now),
            }?;
            node_fixtures::assert_same_logs(&case, &case["node"], &ours)?;
        }
        Ok(())
    }

    #[test]
    fn a_loki_lines_level_is_found_wherever_it_stands_and_a_long_json_line_is_not_parsed() {
        // Node looks at the first `level=` of a line alone.
        assert_eq!(loki_line_severity("sublevel=2 level=error"), 17);
        let json_line = |length: usize| {
            let line = r#"{"level":"error","pad":""}"#;
            line.replace(r#""""#, &format!("\"{}\"", "x".repeat(length - line.len())))
        };
        assert_eq!(
            loki_line_severity(&json_line(LOKI_MAX_LEVEL_JSON_LENGTH)),
            17
        );
        assert_eq!(
            loki_line_severity(&json_line(LOKI_MAX_LEVEL_JSON_LENGTH + 1)),
            0
        );
    }

    /// Labels that are no label set refuse the push in the older shape too.
    #[test]
    fn the_older_loki_push_is_refused_for_labels_it_cannot_read() {
        let push = br#"{"streams":[{"labels":"{app=web}","entries":[{"ts":"","line":"a"}]}]}"#;
        assert_eq!(
            decode_loki_json_to_otlp(push, node_fixtures::now()),
            Err("The stream's labels are not a valid label set: {app=web}"
                .to_string()
                .into())
        );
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
        let now = Utc::now();
        assert!(decode_loki_json_to_otlp(b"not-json", now).is_err());
        assert!(decode_loki_json_to_otlp(b"{}", now).is_err());
        let ok_json = br#"{"streams":[{"stream":{"app":"web"},"values":[["1700000000000000000","hi",{"req":"1"}]]}]}"#;
        let otlp = decode_loki_json_to_otlp(ok_json, now);
        assert!(otlp.is_ok());
    }
}
