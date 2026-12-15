//! Phase 3.3 (#13717): Compatible Observability Protocols:
//! - Prometheus Remote Write (`POST /prometheus/api/v1/write`)
//! - Loki (`POST /loki/api/v1/push`)
//! - Splunk HEC (`POST /services/collector{,/event,/event/1.0,/raw}`, `GET /services/collector/health`)
//! - Datadog (logs, series v1/v2, sketches, check_run, validate, intake, metadata, traces v0.2/v0.3/v0.4/v0.5, stats)
//! - Sentry (`POST /sentry/api/{sentryProjectId}/{envelope,store}`)

use crate::auth::{
    authenticate_http, check_project_signal_shed_429, ingestion_disabled_ok_response,
    shed_refusal_with_message, stamp_key_use, IngestSignal, TelemetryIngestSurface, TelemetryState,
};
use crate::secondary::{severity_number_from_text, LARGE_BODY_LIMIT};
use crate::wire::{
    capture_request_id, decode_body_http, header_str, snappy_decompress, write_ch_rows,
    write_rows_http, ProtoReader, WireCodecError,
};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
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
            state.key_store,
            stamp_key_use,
        ))
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

// ============================================================================
// 0. The ingestion key, where another tool's client puts it
//    (CompatibleIngestCredential.ts)
// ============================================================================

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
    if let Some((retry, message)) = state
        .shedding
        .check_shed_for(&policy.project_id, IngestSignal::Metrics)
    {
        let retry = retry.max(1);
        let mut resp = (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            message,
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

    let write =
        decode_prometheus_write_request(&policy.project_id, &proto_bytes).map_err(|msg| {
            (
                StatusCode::BAD_REQUEST,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                msg,
            )
                .into_response()
        })?;

    if let Err(err) = write_ch_rows(state.ingest_buffer.as_ref(), "MetricItemV3", &write.rows).await
    {
        let mut resp = (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            err.to_string(),
        )
            .into_response();
        resp.headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from_static("5"));
        return Ok(resp);
    }

    // A partial write: the rest is stored, and the 400's text, which
    // senders log, says what was refused; they do not send it again.
    if let Some(refused) = write.refusal_text() {
        return Ok((
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            refused,
        )
            .into_response());
    }

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Why Node's remote write refuses samples (`PrometheusRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrometheusRefusal {
    MissingName,
    InvalidLabels,
    InvalidTimestamp,
}

impl PrometheusRefusal {
    /// How the partial write's answer says it, after "Refused 2 samples".
    fn words(self) -> &'static str {
        match self {
            Self::MissingName => "of series with no metric name (__name__)",
            Self::InvalidLabels => {
                "of series with a label that has no name, or a label reference outside the symbols"
            }
            Self::InvalidTimestamp => "with a negative timestamp",
        }
    }
}

/// A remote write request as `MetricItemV3` rows, and what of it is refused.
#[derive(Debug, Default)]
pub struct PrometheusWrite {
    /// The rows of the samples kept.
    pub rows: Vec<Value>,
    /// Samples accepted, staleness markers (NaN) among them, stored or not.
    samples_written: usize,
    /// Samples refused, by reason, in the order each reason was first met.
    refused: Vec<(PrometheusRefusal, usize)>,
}

impl PrometheusWrite {
    fn refuse(&mut self, reason: PrometheusRefusal, samples: usize) {
        if samples == 0 {
            return;
        }
        match self.refused.iter_mut().find(|(seen, _)| *seen == reason) {
            Some((_, count)) => *count += samples,
            None => self.refused.push((reason, samples)),
        }
    }

    /// The text of the partial write's 400, as Node's `describeRefusals`
    /// writes it, or `None` when nothing was refused. Native histograms
    /// are not read here, so none is ever written.
    pub fn refusal_text(&self) -> Option<String> {
        if self.refused.is_empty() {
            return None;
        }
        let parts: Vec<String> = self
            .refused
            .iter()
            .map(|(reason, count)| {
                let noun = if *count == 1 { "sample" } else { "samples" };
                format!("{count} {noun} {}", reason.words())
            })
            .collect();
        Some(format!(
            "Refused {}. The rest of the request ({} samples and 0 native histograms) was accepted.",
            parts.join("; "),
            self.samples_written
        ))
    }
}

/// Decodes `prometheus.WriteRequest` (`timeseries = 1`, `metadata = 3`) into
/// `MetricItemV3` rows, refusing what Node refuses: a series with a label
/// that has no name (but a value), a series with no `__name__`, and a sample
/// with a negative timestamp. A NaN sample (a staleness marker) is accepted
/// and not stored, and a label with no value is no attribute, as in Node.
pub fn decode_prometheus_write_request(
    project_id: &str,
    proto_bytes: &[u8],
) -> Result<PrometheusWrite, String> {
    decode_prometheus_write_request_wire(project_id, proto_bytes).map_err(|e| e.to_string())
}

fn decode_prometheus_write_request_wire(
    project_id: &str,
    proto_bytes: &[u8],
) -> Result<PrometheusWrite, WireCodecError> {
    let mut reader = ProtoReader::new(proto_bytes);
    let mut write = PrometheusWrite::default();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut ts_reader = reader.read_submessage()?;
            // The first `__name__` label names the series, as in Node.
            let mut metric_name: Option<String> = None;
            let mut labels = Map::new();
            let mut unnamed_label = false;
            let mut samples: Vec<(f64, i64)> = Vec::new();

            while ts_reader.has_remaining() {
                let (tf, twt) = ts_reader.read_tag()?;
                match (tf, twt) {
                    (1, 2) => {
                        let mut lbl = ts_reader.read_submessage()?;
                        let mut k = String::new();
                        let mut v = String::new();
                        while lbl.has_remaining() {
                            let (lf, lwt) = lbl.read_tag()?;
                            match (lf, lwt) {
                                (1, 2) => k = lbl.read_string()?,
                                (2, 2) => v = lbl.read_string()?,
                                _ => lbl.skip_field(lwt)?,
                            }
                        }
                        if k == "__name__" {
                            metric_name.get_or_insert(v);
                        } else if k.is_empty() {
                            unnamed_label |= !v.is_empty();
                        } else if !v.is_empty() {
                            labels.insert(k, json!(v));
                        }
                    }
                    (2, 2) => {
                        let mut samp = ts_reader.read_submessage()?;
                        let mut val = 0.0f64;
                        let mut ts_ms = 0i64;
                        while samp.has_remaining() {
                            let (sf, swt) = samp.read_tag()?;
                            match (sf, swt) {
                                (1, 1) => val = samp.read_f64()?,
                                (2, 0) => ts_ms = samp.read_varint()? as i64,
                                _ => samp.skip_field(swt)?,
                            }
                        }
                        samples.push((val, ts_ms));
                    }
                    _ => ts_reader.skip_field(twt)?,
                }
            }

            if unnamed_label {
                write.refuse(PrometheusRefusal::InvalidLabels, samples.len());
                continue;
            }
            let Some(metric_name) = metric_name.filter(|name| !name.is_empty()) else {
                write.refuse(PrometheusRefusal::MissingName, samples.len());
                continue;
            };
            let mut invalid = 0;
            for (val, ts_ms) in samples {
                if ts_ms < 0 {
                    invalid += 1;
                    continue;
                }
                write.samples_written += 1;
                if !val.is_finite() {
                    continue;
                }
                let time = DateTime::from_timestamp_millis(ts_ms)
                    .unwrap_or_else(Utc::now)
                    .to_rfc3339();
                write.rows.push(json!({
                    "projectId": project_id,
                    "time": time,
                    "name": metric_name,
                    "value": val,
                    "attributes": labels,
                    "source": "prometheus",
                }));
            }
            write.refuse(PrometheusRefusal::InvalidTimestamp, invalid);
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(write)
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
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Logs)?;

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
    let rows = if is_proto {
        decode_loki_proto(&policy.project_id, &decoded)
    } else {
        decode_loki_json(&policy.project_id, &decoded)
    }
    .map_err(|msg| {
        (
            StatusCode::BAD_REQUEST,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            msg,
        )
            .into_response()
    })?;

    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;

    Ok(StatusCode::NO_CONTENT.into_response())
}

/// Decodes a JSON push as Node's `LokiPush.parseJson` reads one: a label
/// value is text, a number or a boolean (as text); an entry is an array
/// whose second element is its line, and anything else is passed over.
fn decode_loki_json(project_id: &str, bytes: &[u8]) -> Result<Vec<Value>, String> {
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
    let now_iso = now.to_rfc3339();
    let mut rows = Vec::new();

    for stream in streams {
        let mut labels = Map::new();
        if let Some(obj) = stream.get("stream").and_then(Value::as_object) {
            for (k, v) in obj {
                if let Some(text) = loki_label_text(v) {
                    labels.insert(k.clone(), json!(text));
                }
            }
        }
        let sev = labels
            .get("level")
            .or_else(|| labels.get("severity"))
            .and_then(Value::as_str)
            .unwrap_or("INFO")
            .to_ascii_uppercase();
        let values = stream.get("values").and_then(Value::as_array);
        for entry in values.into_iter().flatten() {
            let Some([time, Value::String(line), ..]) = entry.as_array().map(Vec::as_slice) else {
                continue;
            };
            let time = loki_entry_time(time).unwrap_or(now).to_rfc3339();
            rows.push(json!({
                "projectId": project_id,
                "time": time,
                "observedTime": now_iso,
                "severityText": sev,
                "severityNumber": severity_number_from_text(&sev),
                "body": line,
                "attributes": labels,
                "source": "loki",
            }));
        }
    }

    Ok(rows)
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

/// Decodes `logproto.PushRequest` (`streams = 1` -> `labels = 1`, `entries = 2` -> `timestamp = 1`, `line = 2`).
/// A push whose bytes are not one, or with a stream whose labels are not a
/// label set, is refused whole, as in Node.
pub fn decode_loki_proto(project_id: &str, bytes: &[u8]) -> Result<Vec<Value>, String> {
    let streams = read_loki_push_streams(bytes)
        .map_err(|_| "The body is not a snappy-compressed logproto.PushRequest.".to_string())?;
    let streams = streams
        .into_iter()
        .map(|(labels, entries)| Ok((parse_loki_label_set(&labels)?, entries)))
        .collect::<Result<Vec<_>, String>>()?;
    let now = Utc::now();
    let now_iso = now.to_rfc3339();
    let mut rows = Vec::new();
    for (labels, entries) in streams {
        // A label named twice keeps its last value, as Node's Map does.
        let labels: Map<String, Value> = labels
            .into_iter()
            .map(|(name, value)| (name, Value::String(value)))
            .collect();
        let sev = labels
            .get("level")
            .and_then(Value::as_str)
            .unwrap_or("INFO")
            .to_ascii_uppercase();
        for (ts, line) in entries {
            rows.push(json!({
                "projectId": project_id,
                "time": ts.unwrap_or(now).to_rfc3339(),
                "observedTime": now_iso,
                "severityText": sev,
                "severityNumber": severity_number_from_text(&sev),
                "body": line,
                "attributes": labels,
                "source": "loki",
            }));
        }
    }
    Ok(rows)
}

/// A protobuf push's streams: each one's label set as sent, and its
/// entries' times and lines.
type LokiProtoStream = (String, Vec<(Option<DateTime<Utc>>, String)>);

fn read_loki_push_streams(bytes: &[u8]) -> Result<Vec<LokiProtoStream>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut streams = Vec::new();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut stream = reader.read_submessage()?;
            let mut labels_str = String::new();
            let mut entries: Vec<(Option<DateTime<Utc>>, String)> = Vec::new();
            while stream.has_remaining() {
                let (sf, swt) = stream.read_tag()?;
                match (sf, swt) {
                    (1, 2) => labels_str = stream.read_string()?,
                    (2, 2) => {
                        let mut entry = stream.read_submessage()?;
                        let mut ts: Option<DateTime<Utc>> = None;
                        let mut line = String::new();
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
                                    // As Node's timeFromSecondsAndNanos: no
                                    // seconds is no time, and nanoseconds
                                    // stop short of the next second.
                                    ts = (secs != 0)
                                        .then(|| {
                                            DateTime::from_timestamp(secs, nanos.min(999_999_999))
                                        })
                                        .flatten();
                                }
                                (2, 2) => line = entry.read_string()?,
                                _ => entry.skip_field(ewt)?,
                            }
                        }
                        entries.push((ts, line));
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

    if let (Some((r_logs, _)), Some((r_metrics, _))) = (
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Metrics),
    ) {
        return Ok(splunk_shed_response(r_logs.max(r_metrics)));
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

    let now_iso = Utc::now().to_rfc3339();
    let mut log_rows = Vec::new();
    let mut metric_rows = Vec::new();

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

        let time = obj
            .get("time")
            .and_then(Value::as_f64)
            .and_then(|secs| DateTime::from_timestamp_millis((secs * 1000.0) as i64))
            .map(|dt| dt.to_rfc3339())
            .unwrap_or_else(|| now_iso.clone());

        let mut attrs = Map::new();
        if let Some(h) = obj
            .get("host")
            .and_then(Value::as_str)
            .or(query.host.as_deref())
        {
            attrs.insert("host.name".to_string(), json!(h));
        }
        if let Some(s) = obj
            .get("source")
            .and_then(Value::as_str)
            .or(query.source.as_deref())
        {
            attrs.insert("com.splunk.source".to_string(), json!(s));
        }
        if let Some(st) = obj
            .get("sourcetype")
            .and_then(Value::as_str)
            .or(query.sourcetype.as_deref())
        {
            attrs.insert("com.splunk.sourcetype".to_string(), json!(st));
        }
        if let Some(ix) = obj
            .get("index")
            .and_then(Value::as_str)
            .or(query.index.as_deref())
        {
            attrs.insert("com.splunk.index".to_string(), json!(ix));
        }

        if ev_field.as_str() == Some("metric") {
            let fields = obj.get("fields").and_then(Value::as_object);
            for (name, value) in splunk_measurements(fields) {
                metric_rows.push(json!({
                    "projectId": policy.project_id,
                    "time": time,
                    "name": name,
                    "value": value,
                    "attributes": attrs,
                    "source": "splunk-hec",
                }));
            }
        } else {
            let body_text = match ev_field {
                Value::String(s) => s.clone(),
                Value::Object(m) => m
                    .get("message")
                    .or_else(|| m.get("msg"))
                    .or_else(|| m.get("log"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| ev_field.to_string()),
                other => other.to_string(),
            };
            log_rows.push(json!({
                "projectId": policy.project_id,
                "time": time,
                "observedTime": now_iso,
                "severityText": "INFO",
                "severityNumber": 9,
                "body": body_text,
                "attributes": attrs,
                "source": "splunk-hec",
            }));
        }
    }

    if !log_rows.is_empty()
        && write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &log_rows)
            .await
            .is_err()
    {
        return Ok(splunk_shed_response(5));
    }
    if !metric_rows.is_empty()
        && write_ch_rows(state.ingest_buffer.as_ref(), "MetricItemV3", &metric_rows)
            .await
            .is_err()
    {
        return Ok(splunk_shed_response(5));
    }

    Ok(splunk_json(StatusCode::OK, "Success", 0))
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
    if let Some((retry, _)) = state
        .shedding
        .check_shed_for(&policy.project_id, IngestSignal::Logs)
    {
        return Ok(splunk_shed_response(retry));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let text = String::from_utf8_lossy(&decoded);
    let now_iso = Utc::now().to_rfc3339();
    let mut attrs = Map::new();
    if let Some(h) = query.host {
        attrs.insert("host.name".to_string(), json!(h));
    }
    if let Some(s) = query.source {
        attrs.insert("com.splunk.source".to_string(), json!(s));
    }

    let rows: Vec<Value> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|line| {
            json!({
                "projectId": policy.project_id,
                "time": now_iso,
                "observedTime": now_iso,
                "severityText": "INFO",
                "severityNumber": 9,
                "body": line,
                "attributes": attrs,
                "source": "splunk-hec-raw",
            })
        })
        .collect();

    if !rows.is_empty()
        && write_ch_rows(state.ingest_buffer.as_ref(), "LogItemV3", &rows)
            .await
            .is_err()
    {
        return Ok(splunk_shed_response(5));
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
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Logs)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let entries = datadog_log_entries(&decoded)?;
    let now_iso = Utc::now().to_rfc3339();
    let rows: Vec<Value> = entries
        .into_iter()
        .map(|entry| {
            let msg = entry
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let sev = entry
                .get("status")
                .or_else(|| entry.get("level"))
                .and_then(Value::as_str)
                .unwrap_or("INFO")
                .to_ascii_uppercase();
            let mut attrs = Map::new();
            if let Some(svc) = entry.get("service").and_then(Value::as_str) {
                attrs.insert("service.name".to_string(), json!(svc));
            }
            if let Some(host) = entry.get("hostname").and_then(Value::as_str) {
                attrs.insert("host.name".to_string(), json!(host));
            }
            if let Some(tags) = entry.get("ddtags").and_then(Value::as_str) {
                attrs.insert("datadog.tags".to_string(), json!(tags));
            }
            json!({
                "projectId": policy.project_id,
                "time": now_iso,
                "observedTime": now_iso,
                "severityText": sev,
                "severityNumber": severity_number_from_text(&sev),
                "body": msg,
                "attributes": attrs,
                "source": "datadog",
            })
        })
        .collect();

    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", &rows).await?;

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
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let rows = datadog_series_rows(&policy.project_id, &decoded, DatadogSeriesVersion::V1)?;

    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;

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
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Metrics)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let rows = datadog_series_rows(&policy.project_id, &decoded, DatadogSeriesVersion::V2)?;

    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;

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

/// The `MetricItemV3` rows of a JSON series payload, as Node's
/// `seriesV1ToOtlp` / `seriesV2ToOtlp` read one: a series with no metric
/// name is dropped, and so is a point whose value is not a number (or
/// numeric text) or whose time cannot be read; a point with no time, or 0,
/// is now. (Metric types, intervals, units, devices and other resources,
/// and v2's protobuf payload are not ported.)
fn datadog_series_rows(
    project_id: &str,
    body: &[u8],
    version: DatadogSeriesVersion,
) -> Result<Vec<Value>, Response> {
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
    let now = Utc::now();
    let source = match version {
        DatadogSeriesVersion::V1 => "datadog-v1",
        DatadogSeriesVersion::V2 => "datadog-v2",
    };
    let mut rows = Vec::new();
    for entry in entries.iter().filter_map(Value::as_object) {
        let metric = datadog_text(entry.get("metric"));
        if metric.is_empty() {
            continue;
        }
        let host = match version {
            DatadogSeriesVersion::V1 => datadog_text(entry.get("host")),
            DatadogSeriesVersion::V2 => datadog_v2_host(entry.get("resources")),
        };
        let attrs = datadog_tags_to_attrs(&datadog_tag_list(entry.get("tags")), Some(&host));
        let points = entry.get("points").and_then(Value::as_array);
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
            rows.push(json!({
                "projectId": project_id,
                "time": time.to_rfc3339(),
                "name": metric,
                "value": value,
                "attributes": attrs,
                "source": source,
            }));
        }
    }
    Ok(rows)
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

/// The Agent's distribution metrics. Node reads its protobuf
/// `SketchPayload` (each sketch a summary point: count, sum, minimum and
/// maximum); that is not ported, and this reads only a JSON stand-in,
/// `{"sketches": [{"metric", "avg"}]}`: any other body stores nothing and
/// is answered as taken (a follow-up).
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

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let mut rows = Vec::new();
    let now_iso = Utc::now().to_rfc3339();
    if let Ok(val) = serde_json::from_slice::<Value>(&decoded) {
        if let Some(sketches) = val.get("sketches").and_then(Value::as_array) {
            for sk in sketches {
                let metric = sk
                    .get("metric")
                    .and_then(Value::as_str)
                    .unwrap_or("dd.sketch");
                let avg = sk.get("avg").and_then(Value::as_f64).unwrap_or(0.0);
                rows.push(json!({
                    "projectId": policy.project_id,
                    "time": now_iso,
                    "name": metric,
                    "value": avg,
                    "attributes": {},
                    "source": "datadog-sketch",
                }));
            }
        }
    }
    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;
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
    let now_iso = Utc::now().to_rfc3339();
    let rows: Vec<Value> = checks
        .into_iter()
        .map(|chk| {
            let name = chk
                .get("check")
                .and_then(Value::as_str)
                .unwrap_or("service");
            let status_num = chk.get("status").and_then(Value::as_f64).unwrap_or(0.0);
            let attrs = datadog_tags_to_attrs(
                &datadog_tag_list(chk.get("tags")),
                chk.get("host_name").and_then(Value::as_str),
            );
            json!({
                "projectId": policy.project_id,
                "time": now_iso,
                "name": format!("datadog.check.{name}"),
                "value": status_num,
                "attributes": attrs,
                "source": "datadog-check",
            })
        })
        .collect();

    write_rows_http(state.ingest_buffer.as_ref(), "MetricItemV3", &rows).await?;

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

/// Datadog traces, read from JSON only. Tracers send v0.3-v0.5 as msgpack,
/// and the Agent v0.2 as protobuf; Node decodes both (DatadogTraces), Rust
/// does not yet, so such a batch is answered as taken and nothing of it is
/// stored (a follow-up).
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
    check_project_signal_shed_429(&state.shedding, &policy.project_id, IngestSignal::Traces)?;

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;

    let mut span_rows = Vec::new();
    let now_iso = Utc::now().to_rfc3339();
    if let Ok(val) = serde_json::from_slice::<Value>(&decoded) {
        let traces: Vec<&Value> = if let Some(arr) = val.as_array() {
            arr.iter().collect()
        } else if let Some(chunks) = val.get("tracerPayloads").and_then(Value::as_array) {
            chunks.iter().collect()
        } else {
            vec![&val]
        };

        for trace in traces {
            let spans: Vec<&Value> = if let Some(arr) = trace.as_array() {
                arr.iter().collect()
            } else if let Some(arr) = trace.get("spans").and_then(Value::as_array) {
                arr.iter().collect()
            } else {
                vec![trace]
            };
            for sp in spans {
                let name = sp.get("name").and_then(Value::as_str).unwrap_or("dd.span");
                let service = sp
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown");
                let trace_id = sp
                    .get("trace_id")
                    .or_else(|| sp.get("traceId"))
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let span_id = sp
                    .get("span_id")
                    .or_else(|| sp.get("spanId"))
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let duration_ns = sp.get("duration").and_then(Value::as_u64).unwrap_or(0);
                span_rows.push(json!({
                    "projectId": policy.project_id,
                    "startTime": now_iso,
                    "traceId": trace_id,
                    "spanId": span_id,
                    "name": name,
                    "serviceName": service,
                    "durationUnixNano": duration_ns,
                    "source": "datadog",
                }));
            }
        }
    }

    write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", &span_rows).await?;

    Ok(route.taken())
}

/// A series' attributes from its tags, as Node's `parseTags` and
/// `tagAttributes` make them: "key:value" splits at its first colon, a key
/// named twice keeps each distinct value, joined with commas, and the tags
/// with no key (no colon, or nothing before it) are `datadog.tags`, joined
/// with commas. A host is `host.name`.
fn datadog_tags_to_attrs(tags: &[String], host: Option<&str>) -> Map<String, Value> {
    let mut keyed: Vec<(String, Vec<String>)> = Vec::new();
    let mut bare: Vec<String> = Vec::new();
    for tag in tags
        .iter()
        .map(|tag| tag.trim())
        .filter(|tag| !tag.is_empty())
    {
        let key = tag
            .split_once(':')
            .map(|(key, value)| (key.trim(), value.trim()))
            .filter(|(key, _)| !key.is_empty());
        let Some((key, value)) = key else {
            if !bare.iter().any(|seen| seen == tag) {
                bare.push(tag.to_string());
            }
            continue;
        };
        match keyed.iter_mut().find(|(seen, _)| seen == key) {
            Some((_, values)) if values.iter().any(|seen| seen == value) => {}
            Some((_, values)) => values.push(value.to_string()),
            None => keyed.push((key.to_string(), vec![value.to_string()])),
        }
    }
    let mut attrs = Map::new();
    if let Some(host) = host.filter(|host| !host.is_empty()) {
        attrs.insert("host.name".to_string(), json!(host));
    }
    for (key, values) in keyed {
        attrs.entry(key).or_insert_with(|| json!(values.join(",")));
    }
    if !bare.is_empty() {
        // A tag keyed datadog.tags keeps its place; the bare tags give way.
        attrs
            .entry("datadog.tags")
            .or_insert_with(|| json!(bare.join(",")));
    }
    attrs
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

async fn write_sentry_rows(
    state: &TelemetryState,
    exc_rows: &[Value],
    span_rows: &[Value],
    log_rows: &[Value],
) -> Result<(), Response> {
    write_rows_http(state.ingest_buffer.as_ref(), "ExceptionItemV3", exc_rows).await?;
    write_rows_http(state.ingest_buffer.as_ref(), "SpanItemV3", span_rows).await?;
    write_rows_http(state.ingest_buffer.as_ref(), "LogItemV3", log_rows).await?;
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

    // Refused only while every signal it may carry is shed - an envelope's
    // traces, logs and profiles - in the first's words, as Node's guard
    // refuses a route that names several.
    if let (Some((r_traces, msg_traces)), Some(_), Some(_)) = (
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Profiles),
    ) {
        return Err(shed_refusal_with_message(r_traces, msg_traces));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let (event_id, exc_rows, span_rows, log_rows) =
        parse_sentry_envelope(&policy.project_id, &decoded).map_err(sentry_failure)?;

    write_sentry_rows(&state, &exc_rows, &span_rows, &log_rows).await?;

    Ok(sentry_answer(event_id))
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
    // A store event is an error or a transaction, or a message: refused
    // only while both traces and logs are shed, in the traces' words.
    if let (Some((r_traces, msg_traces)), Some(_)) = (
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Traces),
        state
            .shedding
            .check_shed_for(&policy.project_id, IngestSignal::Logs),
    ) {
        return Err(shed_refusal_with_message(r_traces, msg_traces));
    }

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let ev: Value = serde_json::from_slice(&decoded)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| sentry_failure("The body is not a JSON event.".to_string()))?;
    let event_id = sentry_event_id_or_new(&ev);

    let mut exc_rows = Vec::new();
    let mut span_rows = Vec::new();
    let mut log_rows = Vec::new();
    route_sentry_event(
        &policy.project_id,
        &ev,
        &mut exc_rows,
        &mut span_rows,
        &mut log_rows,
    );

    write_sentry_rows(&state, &exc_rows, &span_rows, &log_rows).await?;

    Ok(sentry_answer(Some(event_id)))
}

/// Node's answer to a Sentry request taken: the event's id, or nothing
/// when the request held no event.
/// A body Sentry's endpoints cannot read, answered as Node answers its
/// translator's `SentryEnvelopeError`: 400 with `{ "detail": ... }`, which
/// Sentry's SDKs log.
fn sentry_failure(detail: String) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "detail": detail }))).into_response()
}

fn sentry_answer(event_id: Option<String>) -> Response {
    let body = event_id.map_or_else(|| json!({}), |id| json!({ "id": id }));
    (StatusCode::OK, Json(body)).into_response()
}

/// An event id as Node's `OtlpJson.hexId(value, 32)` reads one: text of at
/// most 32 hex digits once its hyphens are taken out, lower-cased and
/// padded to 32. All zeros, and anything else, is no id.
fn sentry_event_id(value: Option<&Value>) -> Option<String> {
    let text: String = value?
        .as_str()?
        .trim()
        .chars()
        .filter(|&c| c != '-')
        .collect();
    let usable =
        !text.is_empty() && text.len() <= 32 && text.bytes().all(|b| b.is_ascii_hexdigit());
    let padded = usable.then(|| format!("{:0>32}", text.to_ascii_lowercase()))?;
    padded.bytes().any(|b| b != b'0').then_some(padded)
}

/// The id of an event as Node's `translateEvent` gives one: its own, else
/// a new one.
fn sentry_event_id_or_new(event: &Value) -> String {
    sentry_event_id(event.get("event_id")).unwrap_or_else(|| Uuid::new_v4().simple().to_string())
}

type SentryEnvelopeParsed = (Option<String>, Vec<Value>, Vec<Value>, Vec<Value>);

fn parse_sentry_envelope(project_id: &str, bytes: &[u8]) -> Result<SentryEnvelopeParsed, String> {
    let first_nl = bytes
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(bytes.len());
    let env_hdr: Value = serde_json::from_slice(&bytes[..first_nl])
        .ok()
        .filter(Value::is_object)
        .ok_or_else(|| "The envelope header (its first line) is not a JSON object.".to_string())?;
    // The envelope's id; else the first event's, as Node answers.
    let mut event_id = sentry_event_id(env_hdr.get("event_id"));

    let mut exc_rows = Vec::new();
    let mut span_rows = Vec::new();
    let mut log_rows = Vec::new();

    let mut pos = (first_nl + 1).min(bytes.len());
    // Items read so far: Node's refusals name an item by its number.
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
            // A length that does not fit a usize runs past any body.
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

        // An item whose payload is not a JSON object is malformed, and
        // passed over, as in Node.
        let Ok(item_json @ Value::Object(_)) = serde_json::from_slice::<Value>(payload_slice)
        else {
            continue;
        };
        match item_type {
            "event" => {
                event_id.get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                route_sentry_event(
                    project_id,
                    &item_json,
                    &mut exc_rows,
                    &mut span_rows,
                    &mut log_rows,
                );
            }
            "transaction" => {
                event_id.get_or_insert_with(|| sentry_event_id_or_new(&item_json));
                span_rows.push(sentry_transaction_to_span(project_id, &item_json));
            }
            _ => {}
        }
    }

    Ok((event_id, exc_rows, span_rows, log_rows))
}

fn route_sentry_event(
    project_id: &str,
    ev: &Value,
    exc_rows: &mut Vec<Value>,
    span_rows: &mut Vec<Value>,
    log_rows: &mut Vec<Value>,
) {
    let now_iso = Utc::now().to_rfc3339();
    if ev.get("type").and_then(Value::as_str) == Some("transaction") {
        span_rows.push(sentry_transaction_to_span(project_id, ev));
        return;
    }

    if let Some(values) = ev
        .get("exception")
        .and_then(|e| e.get("values"))
        .and_then(Value::as_array)
    {
        for exc in values {
            let exc_type = exc.get("type").and_then(Value::as_str).unwrap_or("Error");
            let exc_val = exc.get("value").and_then(Value::as_str).unwrap_or("");
            exc_rows.push(json!({
                "projectId": project_id,
                "time": now_iso,
                "exceptionType": exc_type,
                "message": exc_val,
                "release": ev.get("release").and_then(Value::as_str).unwrap_or(""),
                "environment": ev.get("environment").and_then(Value::as_str).unwrap_or(""),
                "stacktrace": exc.get("stacktrace").cloned().unwrap_or(Value::Null),
                "source": "sentry",
            }));
        }
        return;
    }

    let msg = ev
        .get("message")
        .and_then(|m| {
            m.as_str()
                .or_else(|| m.get("formatted").and_then(Value::as_str))
        })
        .unwrap_or("Sentry event");
    let level = ev
        .get("level")
        .and_then(Value::as_str)
        .unwrap_or("INFO")
        .to_ascii_uppercase();
    log_rows.push(json!({
        "projectId": project_id,
        "time": now_iso,
        "observedTime": now_iso,
        "severityText": level,
        "severityNumber": severity_number_from_text(&level),
        "body": msg,
        "attributes": { "sentry.platform": ev.get("platform").and_then(Value::as_str).unwrap_or("") },
        "source": "sentry",
    }));
}

fn sentry_transaction_to_span(project_id: &str, tx: &Value) -> Value {
    let now_iso = Utc::now().to_rfc3339();
    let name = tx
        .get("transaction")
        .and_then(Value::as_str)
        .unwrap_or("sentry.transaction");
    let trace_ctx = tx.get("contexts").and_then(|c| c.get("trace"));
    let trace_id = trace_ctx
        .and_then(|t| t.get("trace_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let span_id = trace_ctx
        .and_then(|t| t.get("span_id"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let spans_count = tx
        .get("spans")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    json!({
        "projectId": project_id,
        "startTime": now_iso,
        "traceId": trace_id,
        "spanId": span_id,
        "name": name,
        "childSpanCount": spans_count,
        "source": "sentry",
    })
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
