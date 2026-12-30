//! How a OneUptime process sends and serves its own metrics (Node's `Telemetry.ts`,
//! `Telemetry/OtlpExporterHeaders.ts` and `Telemetry/PrometheusMetricsEndpoint.ts`, at
//! 9d77202ce4e): the metrics of [`crate::app_metrics`] over OTLP to
//! `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`, with the headers of
//! `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`, and in Prometheus's text format at `/metrics` on the
//! port `OPENTELEMETRY_PROMETHEUS_PORT` names. `DISABLE_TELEMETRY` turns both off.
//!
//! What a process sends is read here; the process sends it ([`OwnTelemetry`]).

pub(super) use crate::app_metrics;
pub(super) use parking_lot::{Mutex, RwLock};
pub(super) use serde_json::{json, Number, Value};
pub(super) use std::cell::RefCell;
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
pub(super) use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
pub(super) use std::sync::{Arc, OnceLock};
pub(super) use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
pub(super) use tokio::sync::Notify;
pub(super) use tracing::field::{Field, Visit};
pub(super) use tracing::span::{Attributes, Id, Record};
pub(super) use tracing::subscriber::Interest;
pub(super) use tracing::{Dispatch, Event, Level, Metadata, Subscriber};

mod calls;
mod collector;
mod sampler;
mod spans;
mod statements;
#[cfg(test)]
mod tests;

pub use calls::{calls_are_traced, CallSpan, DatabaseCall, DatabaseServer};
pub use collector::*;
pub use sampler::TracesSampler;
pub use spans::{
    in_span, note_all_in_span, note_failure, note_in_span, note_success, take_queueing_trace,
    with_queueing_trace, OtlpSpanEvent,
};

/// Extra operator-configured trace propagation hosts (`OPENTELEMETRY_TRACE_PROPAGATION_HOSTS`).
pub const TRACE_PROPAGATION_HOSTS_SETTING: &str = "OPENTELEMETRY_TRACE_PROPAGATION_HOSTS";
/// Trace sampling ratio for requests, jobs, and cron runs (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`).
pub const TRACES_SAMPLE_RATIO_SETTING: &str = "OPENTELEMETRY_TRACES_SAMPLE_RATIO";
/// Trace sampling ratio for telemetry ingest requests (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`).
pub const INGEST_TRACES_SAMPLE_RATIO_SETTING: &str = "OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO";
/// How many of the server's own ended spans wait at most to be sent.
pub const SPAN_QUEUE_SIZE_SETTING: &str = "OTEL_BSP_MAX_QUEUE_SIZE";
/// Default trace sampling ratio for telemetry ingest requests (1 in 10, `TraceSampling.ts`).
pub const DEFAULT_INGEST_TRACES_SAMPLE_RATIO: f64 = 0.1;

/// How OneUptime's own log lines (`LogExportQueue.ts`) or spans (`SpanExportQueue.ts`) wait to be
/// sent over OTLP, by OpenTelemetry's own settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExportLimits {
    /// How many wait at most, 2,048..=262,144 (`OTEL_BLRP_MAX_QUEUE_SIZE`, 16,384;
    /// `OTEL_BSP_MAX_QUEUE_SIZE`, 32,768).
    pub max_queue_size: usize,
    /// How many are sent at once, 64..=16,384 (`OTEL_BLRP_MAX_EXPORT_BATCH_SIZE`, 1,024;
    /// `OTEL_BSP_MAX_EXPORT_BATCH_SIZE`, 2,048).
    pub max_export_batch_size: usize,
    /// How long a few wait for more, 1,000 ms, 100..=60,000 (`OTEL_BLRP_SCHEDULE_DELAY`,
    /// `OTEL_BSP_SCHEDULE_DELAY`).
    pub scheduled_delay: Duration,
    /// How long sending them may take, 30,000 ms, 1,000..=300,000 (`OTEL_BLRP_EXPORT_TIMEOUT`,
    /// `OTEL_BSP_EXPORT_TIMEOUT`).
    pub export_timeout: Duration,
}

fn read_bounded_usize(raw: Option<&str>, default: usize, min: usize, max: usize) -> usize {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default;
    };
    let Ok(parsed) = trimmed.parse::<f64>() else {
        return default;
    };
    if !parsed.is_finite() || parsed <= 0.0 {
        return default;
    }
    (parsed.floor() as usize).clamp(min, max)
}

impl ExportLimits {
    /// Those of the log lines, read with `env_get`.
    pub fn of_logs(env_get: &dyn Fn(&str) -> Option<String>) -> Self {
        Self::read(env_get, "OTEL_BLRP", 16_384, 1_024)
    }

    /// Those of the spans, read with `env_get`.
    pub fn of_spans(env_get: &dyn Fn(&str) -> Option<String>) -> Self {
        Self::read(env_get, "OTEL_BSP", 32_768, 2_048)
    }

    /// The settings that begin with `prefix`, or else `wait` for how many wait and `batch` for how
    /// many are sent at once.
    fn read(
        env_get: &dyn Fn(&str) -> Option<String>,
        prefix: &str,
        wait: usize,
        batch: usize,
    ) -> Self {
        let max_queue_size = read_bounded_usize(
            env_get(&format!("{prefix}_MAX_QUEUE_SIZE")).as_deref(),
            wait,
            2_048,
            262_144,
        );
        let max_export_batch_size = read_bounded_usize(
            env_get(&format!("{prefix}_MAX_EXPORT_BATCH_SIZE")).as_deref(),
            batch,
            64,
            16_384,
        )
        .min(max_queue_size);
        let scheduled_delay = read_bounded_ms(
            env_get(&format!("{prefix}_SCHEDULE_DELAY")).as_deref(),
            1_000,
            100,
            60_000,
        );
        let export_timeout = read_bounded_ms(
            env_get(&format!("{prefix}_EXPORT_TIMEOUT")).as_deref(),
            30_000,
            1_000,
            300_000,
        );
        Self {
            max_queue_size,
            max_export_batch_size,
            scheduled_delay,
            export_timeout,
        }
    }
}

/// Reads a trace sampling ratio in `0.0..=1.0`, falling back to `default` when blank or invalid
/// (`readSampleRatio` in `TraceSampling.ts`).
pub fn read_trace_sample_ratio(raw: Option<&str>, default: f64) -> f64 {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return default;
    };
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() => value.clamp(0.0, 1.0),
        _ => default,
    }
}

/// Parsed W3C `traceparent` header (`00-<32hex>-<16hex>-<2hex>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceParent {
    /// 32 lowercase hex character trace id (non-zero).
    pub trace_id: String,
    /// 16 lowercase hex character parent span id (non-zero).
    pub parent_span_id: String,
    /// Whether the W3C sampled flag (`0x01`) is set.
    pub sampled: bool,
}

fn is_valid_nonzero_hex(s: &str, expected_len: usize) -> bool {
    s.len() == expected_len
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && s.bytes().any(|b| b != b'0')
}

/// Parses a W3C `traceparent` header value (version `00`..`fe`, non-zero trace and span ids).
pub fn parse_traceparent(raw: &str) -> Option<TraceParent> {
    let mut parts = raw.trim().split('-');
    let version = parts.next()?;
    let trace_id = parts.next()?;
    let parent_span_id = parts.next()?;
    let flags = parts.next()?;
    if version.len() != 2
        || !version.bytes().all(|b| b.is_ascii_hexdigit())
        || version.eq_ignore_ascii_case("ff")
    {
        return None;
    }
    if version == "00" && parts.next().is_some() {
        return None;
    }
    if !is_valid_nonzero_hex(trace_id, 32) || !is_valid_nonzero_hex(parent_span_id, 16) {
        return None;
    }
    if flags.len() != 2 || !flags.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let flags_byte = u8::from_str_radix(flags, 16).ok()?;
    Some(TraceParent {
        trace_id: trace_id.to_ascii_lowercase(),
        parent_span_id: parent_span_id.to_ascii_lowercase(),
        sampled: (flags_byte & 0x01) == 0x01,
    })
}

/// Formats a W3C `traceparent` version `00` header value.
pub fn format_traceparent(trace_id: &str, span_id: &str, sampled: bool) -> String {
    let flags = if sampled { "01" } else { "00" };
    format!(
        "00-{}-{}-{flags}",
        trace_id.to_ascii_lowercase(),
        span_id.to_ascii_lowercase()
    )
}

/// Deterministic trace-id ratio decision matching OpenTelemetry's `TraceIdRatioBasedSampler`
/// and Node's `TraceSampling.isTraceIdUnderRatio` (XOR of the four 32-bit hex chunks vs
/// `floor(ratio * 0xffffffff)`).
pub fn is_trace_id_under_ratio(trace_id: &str, ratio: f64) -> bool {
    if !ratio.is_finite() || ratio >= 1.0 {
        return true;
    }
    if ratio <= 0.0 {
        return false;
    }
    if !is_valid_nonzero_hex(trace_id, 32) {
        return false;
    }
    let mut accumulated: u32 = 0;
    for chunk in trace_id.as_bytes().as_chunks::<8>().0 {
        let Ok(hex) = std::str::from_utf8(chunk) else {
            return false;
        };
        let Ok(part) = u32::from_str_radix(hex, 16) else {
            return false;
        };
        accumulated ^= part;
    }
    let threshold = (ratio * (u32::MAX as f64)).floor() as u32;
    accumulated < threshold
}

/// Returns whether an incoming HTTP request should create a `SERVER` span
/// (`TraceContextPropagation.shouldTraceIncomingRequest`): skips `OPTIONS`, `HEAD`,
/// `/status*`, `/metrics*`, `*/status/live`, `*/status/ready`, and static assets.
pub fn should_trace_incoming_request(method: &str, path: &str) -> bool {
    if method.eq_ignore_ascii_case("OPTIONS") || method.eq_ignore_ascii_case("HEAD") {
        return false;
    }
    let path = path.split('?').next().unwrap_or(path);
    if path == "/status"
        || path.starts_with("/status/")
        || path == "/metrics"
        || path.starts_with("/metrics/")
        || path.ends_with("/status/live")
        || path.ends_with("/status/ready")
    {
        return false;
    }
    if let Some((_, ext)) = path.rsplit_once('.') {
        if matches!(
            ext.to_ascii_lowercase().as_str(),
            "js" | "mjs"
                | "css"
                | "map"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "svg"
                | "ico"
                | "webp"
                | "woff"
                | "woff2"
                | "ttf"
                | "eot"
                | "txt"
                | "json"
        ) {
            return false;
        }
    }
    true
}

/// Returns whether `path` is a high-volume telemetry ingestion route sampled at
/// `OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO` (`IngestRequestPath.isIngestRequestPath`).
pub fn is_ingest_request_path(path: &str) -> bool {
    let path = path.split('?').next().unwrap_or(path);
    path.starts_with("/otlp")
        || path.starts_with("/fluent")
        || path.starts_with("/syslog")
        || path.starts_with("/incoming-request")
        || path.starts_with("/probe-ingest")
        || path.starts_with("/telemetry")
        || path.starts_with("/pyroscope")
        || path.starts_with("/rum")
        || path.starts_with("/sentry")
}

/// Environment variables whose URLs point at OneUptime's own processes (`TraceContextPropagation.ts`).
const PROPAGATION_URL_ENV_VARS: &[&str] =
    &["ONEUPTIME_URL", "PROBE_INGEST_URL", "TELEMETRY_WRITER_URL"];
/// Environment variables that hold bare OneUptime hostnames (`TraceContextPropagation.ts`).
const PROPAGATION_HOST_ENV_VARS: &[&str] = &["HOST", "SERVER_APP_HOSTNAME", "SERVER_HOME_HOSTNAME"];

fn normalize_propagation_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
    let authority = authority.split('@').next_back().unwrap_or(authority);
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or(bracketed)
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        None
    } else {
        Some(lower)
    }
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "0.0.0.0"
        || host.starts_with("127.")
        || host.ends_with(".localhost")
}

/// Resolves the set of hostnames that outgoing requests may carry W3C `traceparent` headers to
/// (`TraceContextPropagation.resolvePropagationHosts`), excluding loopback hosts so local probes
/// never leak trace headers to customer endpoints on the same machine.
pub fn resolve_trace_propagation_hosts(
    env_get: &dyn Fn(&str) -> Option<String>,
) -> BTreeSet<String> {
    let mut hosts = BTreeSet::new();
    for var in PROPAGATION_URL_ENV_VARS
        .iter()
        .chain(PROPAGATION_HOST_ENV_VARS.iter())
    {
        if let Some(raw) = env_get(var) {
            if let Some(host) = normalize_propagation_host(&raw) {
                if !is_loopback_host(&host) {
                    hosts.insert(host);
                }
            }
        }
    }
    if let Some(extra) = env_get(TRACE_PROPAGATION_HOSTS_SETTING) {
        for entry in extra.split(',') {
            if let Some(host) = normalize_propagation_host(entry) {
                if !is_loopback_host(&host) {
                    hosts.insert(host);
                }
            }
        }
    }
    hosts
}

static PROPAGATION_HOSTS: OnceLock<RwLock<BTreeSet<String>>> = OnceLock::new();

fn propagation_hosts_lock() -> &'static RwLock<BTreeSet<String>> {
    PROPAGATION_HOSTS.get_or_init(|| RwLock::new(BTreeSet::new()))
}

/// Installs the process-wide W3C trace propagation host allowlist read from environment settings.
pub fn configure_trace_propagation_hosts(hosts: BTreeSet<String>) {
    *propagation_hosts_lock().write() = hosts;
}

/// Returns `true` when `host` is in the configured internal trace propagation host allowlist.
pub fn is_trace_propagation_host(host: &str) -> bool {
    let Some(normalized) = normalize_propagation_host(host) else {
        return false;
    };
    propagation_hosts_lock().read().contains(&normalized)
}

/// The W3C `traceparent` header of the span that is open on this thread, which also says whether
/// its trace is sent; `None` where none is open, as while no traces are sent.
pub fn current_traceparent() -> Option<String> {
    let open = spans::innermost()?;
    Some(format_traceparent(
        &open.trace_id,
        &open.span_id,
        open.is_kept,
    ))
}

/// The `traceparent` header of a request to `url` ([`current_traceparent`]), where its host is in
/// the propagation allowlist.
pub fn traceparent_for_outbound_url(url: &str) -> Option<String> {
    if !is_trace_propagation_host(url) {
        return None;
    }
    current_traceparent()
}

/// The process-wide [`OwnTelemetryCollector`] attached to [`crate::init_tracing`] and
/// wired to `otel.sdk.processor.log.queue.{size,capacity}`.
pub fn own_telemetry_collector() -> &'static OwnTelemetryCollector {
    static GLOBAL_COLLECTOR: OnceLock<OwnTelemetryCollector> = OnceLock::new();
    GLOBAL_COLLECTOR.get_or_init(|| {
        let collector = OwnTelemetryCollector::new();
        let reader_collector = collector.clone();
        app_metrics::health::observe_log_export_queue(move || {
            if !reader_collector.logs_enabled() {
                return None;
            }
            Some((
                reader_collector.pending_logs(),
                reader_collector.log_queue_capacity(),
            ))
        });
        collector
    })
}

/// Process-wide wakeup fired when `POST /api/admin/self-monitoring` toggles Monitor This
/// OneUptime so the local server's watcher applies the change immediately without waiting
/// for its 60-second poll tick.
pub fn self_monitoring_change_notify() -> &'static Arc<Notify> {
    static CHANGE_NOTIFY: OnceLock<Arc<Notify>> = OnceLock::new();
    CHANGE_NOTIFY.get_or_init(|| Arc::new(Notify::new()))
}

/// Wakes any in-process Monitor This OneUptime watcher to re-read `GlobalConfig.selfMonitoring`.
pub fn notify_self_monitoring_changed() {
    self_monitoring_change_notify().notify_waiters();
}

/// Tracing target used internally by own-telemetry exporters for failure warnings so they
/// never re-enter the OTLP log buffer in a feedback loop.
pub const OWN_TELEMETRY_INTERNAL_TARGET: &str = "ou_runtime::own_telemetry::internal";

/// Where OneUptime's own traces, metrics and logs are sent.
pub const OTLP_ENDPOINT_SETTING: &str = "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT";
/// The headers they are sent with (`OTLP_EXPORTER_HEADERS_SETTING`).
pub const OTLP_HEADERS_SETTING: &str = "OPENTELEMETRY_EXPORTER_OTLP_HEADERS";
/// Its Helm value (`OTLP_EXPORTER_HEADERS_HELM_VALUE`).
pub const OTLP_HEADERS_HELM_VALUE: &str = "openTelemetryExporter.headers";
/// The OpenTelemetry standard's own headers setting, whose form OneUptime also reads.
pub const OTEL_HEADERS_SETTING: &str = "OTEL_EXPORTER_OTLP_HEADERS";
/// The headers setting that is no header: send without one, to a collector that asks for
/// none (`OTLP_EXPORTER_NO_HEADERS`, #12834).
pub const OTLP_NO_HEADERS: &str = "none";
/// The port OneUptime's own metrics are served on, for Prometheus (`PROMETHEUS_PORT_SETTING`).
pub const PROMETHEUS_PORT_SETTING: &str = "OPENTELEMETRY_PROMETHEUS_PORT";
/// Its Helm value (`PROMETHEUS_PORT_HELM_VALUE`).
pub const PROMETHEUS_PORT_HELM_VALUE: &str = "metrics.prometheus.port";
/// How often the metrics are sent, in ms (`OTEL_METRIC_EXPORT_INTERVAL`).
pub const METRIC_EXPORT_INTERVAL_SETTING: &str = "OTEL_METRIC_EXPORT_INTERVAL";
/// The longest one sending may take, in ms (`OTEL_METRIC_EXPORT_TIMEOUT`).
pub const METRIC_EXPORT_TIMEOUT_SETTING: &str = "OTEL_METRIC_EXPORT_TIMEOUT";

/// The line for a Prometheus port set where OneUptime's own telemetry is turned off
/// (`NOT_SERVED_WITH_TELEMETRY_OFF`).
pub const NOT_SERVED_WITH_TELEMETRY_OFF: &str = "OPENTELEMETRY_PROMETHEUS_PORT is set, but \
OneUptime's own telemetry is turned off in this service (DISABLE_TELEMETRY is true), so it serves \
no Prometheus metrics. In Docker Compose, set DISABLE_TELEMETRY_FOR_APP (or \
DISABLE_TELEMETRY_FOR_PROBE for a probe) to false; in the Helm chart, the workload's \
disableTelemetryCollection.";

/// The line for an endpoint set with no header to send (`NOTHING_EXPORTED_WITHOUT_A_HEADER`).
pub const NOTHING_EXPORTED_WITHOUT_A_HEADER: &str = "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT is set, \
but OPENTELEMETRY_EXPORTER_OTLP_HEADERS (openTelemetryExporter.headers in the Helm chart) holds no \
header, so OneUptime sends none of its own telemetry. Set it to name=value, such as \
x-oneuptime-token=YOUR_INGESTION_KEY, or to none for a collector that asks for no header.";

/// Why a header written in the setting cannot be sent (`UnreadableOtlpHeaderReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnreadableHeader {
    /// No `=` between a name and a value.
    NoEqualsSign,
    /// Nothing before its first `=`.
    NoName,
    /// A name with a character no header name may hold.
    NameNotAllowed,
    /// Nothing after its first `=`.
    NoValue,
    /// Only `=` after its first `=`: a token written without its name.
    OnlyEqualsSigns,
    /// A value with a character no header value may hold.
    ValueNotAllowed,
}

impl UnreadableHeader {
    const fn words(self) -> &'static str {
        match self {
            Self::NoEqualsSign => "has no '=' between a name and a value",
            Self::NoName => "has nothing before its first '='",
            Self::NameNotAllowed => "has a name, before its first '=', with a character no header name may hold, such as a space or ':'",
            Self::NoValue => "has nothing after its first '='",
            Self::OnlyEqualsSigns => "has only '=' after its first '=', as a value ending in '=' does when it is written without a name",
            Self::ValueNotAllowed => "has a value with a character no header value may hold, such as a line break",
        }
    }
}

/// The headers `OPENTELEMETRY_EXPORTER_OTLP_HEADERS` holds (`OtlpExporterHeaders`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OtlpHeaders {
    /// The headers sent, by name.
    pub headers: BTreeMap<String, String>,
    /// How many headers the setting holds: its parts that are not empty.
    pub written: usize,
    /// Those that cannot be sent, by their place (from 1), in the order written.
    pub unreadable: Vec<(usize, UnreadableHeader)>,
    /// The setting is `none`: send without any header.
    pub without_headers: bool,
}

/// An HTTP token (RFC 9110): what a header's name may be.
fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

/// A tab, visible ASCII, a space, or Latin-1, as Node's http module takes in a value.
fn is_header_value(value: &str) -> bool {
    value
        .chars()
        .all(|c| c == '\t' || (' '..='~').contains(&c) || ('\u{80}'..='\u{ff}').contains(&c))
}

/// A part's name and value, split at its first `=` and trimmed.
fn split_name_and_value(part: &str) -> Option<(&str, &str)> {
    let (name, value) = part.split_once('=')?;
    Some((name.trim(), value.trim()))
}

fn parts_of(setting: &str, separator: char) -> impl Iterator<Item = &str> {
    setting
        .split(separator)
        .filter(|part| !part.trim().is_empty())
}

/// Whether the setting is written the standard's way: no `;`, and every part between its
/// commas a name, an `=` and a value (`isWrittenTheStandardWay`).
fn is_written_the_standard_way(setting: &str) -> bool {
    !setting.contains(';')
        && parts_of(setting, ',').all(|part| {
            split_name_and_value(part)
                .is_some_and(|(name, value)| is_header_name(name) && !value.is_empty())
        })
}

/// Each run of percent-encoded octets read as UTF-8; anything else as written.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = bytes
            .get(at + 1..at + 3)
            .filter(|hex| hex.iter().all(u8::is_ascii_hexdigit))
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes.get(at), hex) {
            (Some(b'%'), Some(octet)) => {
                out.push(octet);
                at += 3;
            }
            (Some(byte), _) => {
                out.push(*byte);
                at += 1;
            }
            (None, _) => break,
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_header(part: &str, percent_encoded: bool) -> Result<(String, String), UnreadableHeader> {
    let (name, value) = split_name_and_value(part).ok_or(UnreadableHeader::NoEqualsSign)?;
    if name.is_empty() {
        return Err(UnreadableHeader::NoName);
    }
    if !is_header_name(name) {
        return Err(UnreadableHeader::NameNotAllowed);
    }
    if value.is_empty() {
        return Err(UnreadableHeader::NoValue);
    }
    if value.chars().all(|c| c == '=') {
        return Err(UnreadableHeader::OnlyEqualsSigns);
    }
    let value = if percent_encoded {
        percent_decode(value)
    } else {
        value.to_string()
    };
    if !is_header_value(&value) {
        return Err(UnreadableHeader::ValueNotAllowed);
    }
    Ok((name.to_string(), value))
}

/// The headers `setting` holds (`readOtlpExporterHeaders`): `name=value` pairs separated by
/// `;`, each split at its first `=` so a value may hold `=`; or, without a `;`, by `,` with
/// percent-encoded values as `OTEL_EXPORTER_OTLP_HEADERS` writes them, when every part is a
/// header. `none` is no header at all.
pub fn read_otlp_headers(setting: Option<&str>) -> OtlpHeaders {
    let mut read = OtlpHeaders::default();
    let Some(setting) = setting.filter(|setting| !setting.is_empty()) else {
        return read;
    };
    if setting.trim().eq_ignore_ascii_case(OTLP_NO_HEADERS) {
        read.without_headers = true;
        return read;
    }
    let standard = is_written_the_standard_way(setting);
    for part in parts_of(setting, if standard { ',' } else { ';' }) {
        read.written += 1;
        match read_header(part, standard) {
            Ok((name, value)) => {
                // A name written twice keeps its last value.
                read.headers.insert(name, value);
            }
            Err(reason) => read.unreadable.push((read.written, reason)),
        }
    }
    read
}

/// One line naming each header OneUptime leaves out, by its place, and why; never a name or
/// a value (`describeUnreadableOtlpHeaders`).
pub fn describe_unreadable_otlp_headers(read: &OtlpHeaders) -> Option<String> {
    if read.unreadable.is_empty() {
        return None;
    }
    let one = read.unreadable.len() == 1;
    let positions: Vec<String> = read
        .unreadable
        .iter()
        .map(|(position, _)| position.to_string())
        .collect();
    let positions = match positions.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => positions.join(""),
    };
    let reasons: Vec<String> = read
        .unreadable
        .iter()
        .map(|(position, reason)| format!("Header {position} {}.", reason.words()))
        .collect();
    Some(format!(
        "{OTLP_HEADERS_SETTING} ({OTLP_HEADERS_HELM_VALUE} in the Helm chart): OneUptime cannot \
         read {} {positions} of {}, so it does not send {}. {} Write each header as name=value, \
         and separate headers with ';' (or ',' as in {OTEL_HEADERS_SETTING}).",
        if one { "header" } else { "headers" },
        read.written,
        if one { "it" } else { "them" },
        reasons.join(" "),
    ))
}

/// The headers the standard's own variable holds, as OpenTelemetry's exporters read them
/// (`parseKeyPairsIntoRecord`): `,` between headers, each split at its first `=`, its name and
/// value trimmed and percent-decoded, what follows a `;` left out.
pub fn read_standard_otlp_headers(setting: Option<&str>) -> BTreeMap<String, String> {
    let mut headers = BTreeMap::new();
    for part in setting.unwrap_or_default().split(',') {
        let part = part.split(';').next().unwrap_or_default();
        let Some((name, value)) = split_name_and_value(part) else {
            continue;
        };
        let (name, value) = (percent_decode(name), percent_decode(value));
        let (name, value) = (name.trim(), value.trim());
        if !name.is_empty()
            && !value.is_empty()
            && !name.contains('\u{fffd}')
            && !value.contains('\u{fffd}')
        {
            headers.insert(name.to_string(), value.to_string());
        }
    }
    headers
}

/// `OPENTELEMETRY_PROMETHEUS_PORT` as read (`readPrometheusPort`): empty serves nothing and
/// says nothing; a port from 1 to 65535 serves the metrics on it; anything else serves
/// nothing, and says why.
pub fn read_prometheus_port(setting: Option<&str>) -> Result<Option<u16>, String> {
    let written = setting.unwrap_or_default().trim();
    if written.is_empty() {
        return Ok(None);
    }
    match written.parse::<u16>() {
        Ok(port)
            if port >= 1 && written.len() <= 5 && written.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(Some(port))
        }
        _ => Err(format!(
            "{PROMETHEUS_PORT_SETTING} ({PROMETHEUS_PORT_HELM_VALUE} in the Helm chart) is not a \
             port from 1 to 65535, so OneUptime serves no Prometheus metrics. Set a free port, \
             such as 9464, or leave it empty."
        )),
    }
}

/// The line for a port the metrics cannot be served on (`describeServeFailure`).
pub fn describe_serve_failure(port: u16, error: &std::io::Error) -> String {
    let reason = match error.kind() {
        std::io::ErrorKind::AddrInUse => "another process already listens on it".to_string(),
        std::io::ErrorKind::PermissionDenied => "it is not allowed to listen on it".to_string(),
        _ => "it cannot listen on it".to_string(),
    };
    format!(
        "{PROMETHEUS_PORT_SETTING} ({PROMETHEUS_PORT_HELM_VALUE} in the Helm chart): OneUptime \
         serves no Prometheus metrics on port {port}: {reason}. Set a free port."
    )
}

/// A setting in ms, bounded, as `Telemetry.readBoundedEnvMs` reads one: empty, not a number,
/// or not above 0 is the default.
pub fn read_bounded_ms(
    setting: Option<&str>,
    default_ms: u64,
    min_ms: u64,
    max_ms: u64,
) -> Duration {
    let ms = setting
        .map(str::trim)
        .and_then(|written| written.parse::<f64>().ok())
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map_or(default_ms, |ms| (ms.floor() as u64).clamp(min_ms, max_ms));
    Duration::from_millis(ms)
}

/// An OTLP/JSON metrics request holding every metric [`app_metrics`] recorded so far, for
/// the service `resource` describes.
#[cfg(any(test, feature = "testing"))]
pub fn otlp_metrics_request(resource: &[(&str, &str)], scope: &str, now: SystemTime) -> Value {
    let attributes: Vec<Value> = resource
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
        .collect();
    json!({
        "resourceMetrics": [{
            "resource": { "attributes": attributes },
            "scopeMetrics": [{
                "scope": { "name": scope },
                "metrics": app_metrics::otlp_metrics(now),
            }]
        }]
    })
}

/// What a series last sent held: a sum, or a histogram's count, sum and buckets.
#[derive(Debug, Clone, PartialEq)]
enum LastSent {
    Sum(f64),
    Histogram {
        count: u64,
        sum: f64,
        buckets: Vec<u64>,
    },
}

/// OneUptime's own counters and histograms as what happened since they were last sent, for
/// `OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE=delta` (a OneUptime project adds up the
/// points of each step, so it reads a time range exactly only from deltas). A series with
/// nothing new is left out, as OpenTelemetry's delta reader leaves it out; a histogram's
/// minimum and maximum, which running totals cannot say for a step, are left out too. An
/// up-down counter, a sum that is not monotonic, stays a running total, as OpenTelemetry's
/// delta preference keeps it.
#[derive(Debug, Default)]
pub struct DeltaTemporality {
    last: BTreeMap<String, LastSent>,
    last_sent_nanos: Option<String>,
}

fn u64_of(value: &Value) -> u64 {
    value
        .as_str()
        .and_then(|text| text.parse().ok())
        .or_else(|| value.as_u64())
        .unwrap_or(0)
}

impl DeltaTemporality {
    /// `metrics`, as [`app_metrics::otlp_metrics`] writes them, sent at `now_nanos`, as
    /// deltas since the last call.
    pub fn deltas(&mut self, metrics: Vec<Value>, now_nanos: &str) -> Vec<Value> {
        let since = self.last_sent_nanos.replace(now_nanos.to_string());
        metrics
            .into_iter()
            .filter_map(|mut metric| {
                let name = metric["name"].as_str().unwrap_or_default().to_string();
                for kind in ["sum", "histogram"] {
                    let Some(data) = metric.get_mut(kind) else {
                        continue;
                    };
                    if data["isMonotonic"] == json!(false) {
                        continue;
                    }
                    data["aggregationTemporality"] = json!(1);
                    let points = data["dataPoints"].as_array().cloned().unwrap_or_default();
                    let kept: Vec<Value> = points
                        .into_iter()
                        .filter_map(|point| self.delta_of(&name, point, since.as_deref()))
                        .collect();
                    if kept.is_empty() {
                        return None;
                    }
                    data["dataPoints"] = Value::Array(kept);
                }
                Some(metric)
            })
            .collect()
    }

    fn delta_of(&mut self, name: &str, mut point: Value, since: Option<&str>) -> Option<Value> {
        let key = format!("{name}\u{0}{}", point["attributes"]);
        let now = if point.get("bucketCounts").is_some() {
            LastSent::Histogram {
                count: u64_of(&point["count"]),
                sum: point["sum"].as_f64().unwrap_or(0.0),
                buckets: point["bucketCounts"]
                    .as_array()
                    .map(|buckets| buckets.iter().map(u64_of).collect())
                    .unwrap_or_default(),
            }
        } else {
            LastSent::Sum(point["asDouble"].as_f64().unwrap_or(0.0))
        };
        let before = self.last.insert(key, now.clone());
        if let Some(since) = since {
            point["startTimeUnixNano"] = json!(since);
        }
        match (now, before) {
            (LastSent::Sum(total), Some(LastSent::Sum(sent))) => {
                let delta = total - sent;
                (delta > 0.0).then(|| {
                    point["asDouble"] = json!(delta);
                    point
                })
            }
            (
                LastSent::Histogram {
                    count,
                    sum,
                    buckets,
                },
                Some(LastSent::Histogram {
                    count: sent_count,
                    sum: sent_sum,
                    buckets: sent_buckets,
                }),
            ) => {
                let delta_count = count.saturating_sub(sent_count);
                (delta_count > 0).then(|| {
                    if let Some(object) = point.as_object_mut() {
                        object.remove("min");
                        object.remove("max");
                    }
                    point["count"] = json!(delta_count.to_string());
                    point["sum"] = json!(sum - sent_sum);
                    point["bucketCounts"] = json!(buckets
                        .iter()
                        .zip(sent_buckets.iter().chain(std::iter::repeat(&0)))
                        .map(|(now, sent)| now.saturating_sub(*sent).to_string())
                        .collect::<Vec<_>>());
                    point
                })
            }
            // First sent: everything since the process began to record.
            (LastSent::Sum(total), _) => (total > 0.0).then_some(point),
            (LastSent::Histogram { count, .. }, _) => (count > 0).then_some(point),
        }
    }
}

/// The three OpenTelemetry signals OneUptime exports (`OtlpSignal` in `OtlpExporterHeaders.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OtlpSignal {
    /// Traces (`/v1/traces`, `OTEL_EXPORTER_OTLP_TRACES_HEADERS`).
    Traces,
    /// Metrics (`/v1/metrics`, `OTEL_EXPORTER_OTLP_METRICS_HEADERS`).
    Metrics,
    /// Logs (`/v1/logs`, `OTEL_EXPORTER_OTLP_LOGS_HEADERS`).
    Logs,
}

/// Every OTLP signal in canonical order (`OTLP_SIGNALS`).
pub const OTLP_SIGNALS: [OtlpSignal; 3] =
    [OtlpSignal::Traces, OtlpSignal::Metrics, OtlpSignal::Logs];

impl OtlpSignal {
    /// Lowercase signal name (`"traces"`, `"metrics"`, `"logs"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Logs => "logs",
        }
    }

    /// URL path suffix (`"/v1/traces"`, `"/v1/metrics"`, `"/v1/logs"`).
    pub const fn path_suffix(self) -> &'static str {
        match self {
            Self::Traces => "/v1/traces",
            Self::Metrics => "/v1/metrics",
            Self::Logs => "/v1/logs",
        }
    }

    /// Standard OpenTelemetry per-signal header env var (`OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS`).
    pub const fn standard_headers_setting(self) -> &'static str {
        match self {
            Self::Traces => "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
            Self::Metrics => "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
            Self::Logs => "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
        }
    }
}

/// Resolves the final headers sent for `signal`: `OTEL_EXPORTER_OTLP_HEADERS` first, then
/// `OTEL_EXPORTER_OTLP_<SIGNAL>_HEADERS`, then OneUptime's own `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`
/// winning by name (`OtlpExporterHeaders.ts`, `#8884`).
pub fn resolve_otlp_signal_headers(
    own_headers: &OtlpHeaders,
    standard_common: Option<&str>,
    standard_signal: Option<&str>,
) -> BTreeMap<String, String> {
    let mut headers = read_standard_otlp_headers(standard_common);
    headers.extend(read_standard_otlp_headers(standard_signal));
    headers.extend(own_headers.headers.clone());
    headers
}

/// Whether a signal should be exported to an OTLP endpoint: either `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`
/// is `"none"` (`without_headers`), or at least one header exists for this signal (`exportsOtlpSignal`).
pub fn exports_otlp_signal(
    own_headers: &OtlpHeaders,
    resolved_signal_headers: &BTreeMap<String, String>,
) -> bool {
    own_headers.without_headers || !resolved_signal_headers.is_empty()
}

fn list_words(words: &[&str], last: &str) -> String {
    match words.split_last() {
        None => String::new(),
        Some((only, [])) => (*only).to_string(),
        Some((tail, head)) => format!("{} {last} {tail}", head.join(", ")),
    }
}

/// Describes which OTLP signals cannot be exported because no header is configured for them
/// (`describeSignalsExportedWithoutAHeader` in `OtlpExporterHeaders.ts`). Returns `None` when
/// every signal can be exported.
pub fn describe_signals_exported_without_a_header(unexported: &[OtlpSignal]) -> Option<String> {
    let missing: Vec<OtlpSignal> = OTLP_SIGNALS
        .into_iter()
        .filter(|signal| unexported.contains(signal))
        .collect();
    if missing.is_empty() {
        return None;
    }
    if missing.len() == OTLP_SIGNALS.len() {
        return Some(NOTHING_EXPORTED_WITHOUT_A_HEADER.to_string());
    }
    let exported: Vec<OtlpSignal> = OTLP_SIGNALS
        .into_iter()
        .filter(|signal| !missing.contains(signal))
        .collect();
    let missing_words: Vec<&str> = missing.iter().map(|s| s.as_str()).collect();
    let exported_words: Vec<&str> = exported.iter().map(|s| s.as_str()).collect();
    let missing_settings: Vec<&str> = missing
        .iter()
        .map(|s| s.standard_headers_setting())
        .collect();
    let exported_settings: Vec<&str> = exported
        .iter()
        .map(|s| s.standard_headers_setting())
        .collect();
    Some(format!(
        "OneUptime sends none of its own {}: {OTLP_ENDPOINT_SETTING} is set, but its only headers \
         are in {}, for {} alone, and it exports a signal only with a header. Set one for every \
         signal in {OTLP_HEADERS_SETTING} ({OTLP_HEADERS_HELM_VALUE} in the Helm chart) or \
         {OTEL_HEADERS_SETTING}, or set {}.",
        list_words(&missing_words, "or"),
        list_words(&exported_settings, "and"),
        list_words(&exported_words, "and"),
        list_words(&missing_settings, "and"),
    ))
}

/// The value of an attribute of a resource, a span or an event, as what it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtlpAttributeValue {
    /// `{"stringValue": "..."}`
    String(String),
    /// `{"boolValue": true}`
    Bool(bool),
    /// `{"intValue": "200"}`: a whole number is text in OTLP's JSON.
    Int(i64),
    /// `{"doubleValue": 0.5}`
    Double(Number),
    /// `{"arrayValue": {"values": [...]}}`
    Array(Vec<OtlpAttributeValue>),
}

impl From<&str> for OtlpAttributeValue {
    fn from(text: &str) -> Self {
        Self::String(text.to_string())
    }
}

impl From<i64> for OtlpAttributeValue {
    fn from(number: i64) -> Self {
        Self::Int(number)
    }
}

impl From<Value> for OtlpAttributeValue {
    fn from(value: Value) -> Self {
        match value {
            Value::String(text) => Self::String(text),
            Value::Bool(flag) => Self::Bool(flag),
            Value::Number(number) => match number.as_i64() {
                Some(whole) => Self::Int(whole),
                None => Self::Double(number),
            },
            Value::Array(items) => Self::Array(items.into_iter().map(Self::from).collect()),
            other => Self::String(other.to_string()),
        }
    }
}

impl OtlpAttributeValue {
    fn to_otlp_json(&self) -> Value {
        match self {
            Self::String(text) => json!({ "stringValue": text }),
            Self::Bool(flag) => json!({ "boolValue": flag }),
            Self::Int(whole) => json!({ "intValue": whole.to_string() }),
            Self::Double(number) => json!({ "doubleValue": number }),
            Self::Array(items) => {
                let values: Vec<Value> = items.iter().map(Self::to_otlp_json).collect();
                json!({ "arrayValue": { "values": values } })
            }
        }
    }
}

impl std::fmt::Display for OtlpAttributeValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::String(text) => f.write_str(text),
            Self::Bool(flag) => flag.fmt(f),
            Self::Int(whole) => whole.fmt(f),
            Self::Double(number) => match number.as_f64() {
                Some(number) => number.fmt(f),
                None => number.fmt(f),
            },
            Self::Array(items) => f.debug_list().entries(items).finish(),
        }
    }
}

/// One OpenTelemetry resource attribute (`{ "key": ..., "value": ... }`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpResourceAttribute {
    /// Attribute key (e.g. `service.name`, `k8s.pod.name`, `oneuptime.self`).
    pub key: String,
    /// Attribute value.
    pub value: OtlpAttributeValue,
}

impl OtlpResourceAttribute {
    /// Creates a string-valued resource attribute.
    pub fn string(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: OtlpAttributeValue::String(value.into()),
        }
    }

    /// Creates a boolean-valued resource attribute.
    pub fn bool(key: impl Into<String>, value: bool) -> Self {
        Self {
            key: key.into(),
            value: OtlpAttributeValue::Bool(value),
        }
    }

    /// Encodes this resource attribute as an OTLP/JSON `{ key, value }` object.
    pub fn to_otlp_json(&self) -> Value {
        json!({ "key": self.key, "value": self.value.to_otlp_json() })
    }
}

/// Kubernetes generated ReplicaSet hash/pod suffix alphabet (no vowels, no `0`/`1`/`3`).
fn is_k8s_hash_char(ch: char) -> bool {
    matches!(
        ch,
        'b' | 'c'
            | 'd'
            | 'f'
            | 'g'
            | 'h'
            | 'j'
            | 'k'
            | 'l'
            | 'm'
            | 'n'
            | 'p'
            | 'q'
            | 'r'
            | 's'
            | 't'
            | 'v'
            | 'w'
            | 'x'
            | 'z'
            | '2'
            | '4'
            | '5'
            | '6'
            | '7'
            | '8'
            | '9'
    )
}

/// Derives a Deployment name from a Kubernetes pod name (`<deployment>-<6..10 hash>-<5 suffix>`),
/// matching `deploymentNameFromPodName` in `KubernetesResourceAttributes.ts`.
pub fn deployment_name_from_pod_name(pod_name: &str) -> Option<String> {
    let (prefix_with_hash, suffix) = pod_name.rsplit_once('-')?;
    if suffix.len() != 5 || !suffix.chars().all(is_k8s_hash_char) {
        return None;
    }
    let (deployment, hash) = prefix_with_hash.rsplit_once('-')?;
    if deployment.is_empty()
        || !(6..=10).contains(&hash.len())
        || !hash.chars().all(is_k8s_hash_char)
    {
        return None;
    }
    Some(deployment.to_string())
}

/// Whether the process is running inside a Kubernetes pod (`isRunningInKubernetes`).
pub fn is_running_in_kubernetes(env_get: &dyn Fn(&str) -> Option<String>) -> bool {
    env_get("POD_NAME").is_some_and(|v| !v.trim().is_empty())
        || env_get("KUBERNETES_SERVICE_HOST").is_some_and(|v| !v.trim().is_empty())
}

/// Builds service + Kubernetes/host resource attributes matching `Telemetry.getResource` and
/// `KubernetesResourceAttributes.ts` (a Kubernetes pod reports `k8s.*` and never `host.name`).
pub fn service_resource_attributes(
    service_name: &str,
    service_version: &str,
    environment: Option<&str>,
    hostname: &str,
    env_get: &dyn Fn(&str) -> Option<String>,
    read_sa_namespace: &dyn Fn() -> Option<String>,
) -> Vec<OtlpResourceAttribute> {
    let non_empty = |key: &str| {
        env_get(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let mut attrs = Vec::new();
    if is_running_in_kubernetes(env_get) {
        let pod_name = non_empty("POD_NAME").or_else(|| {
            let trimmed = hostname.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        if let Some(ref pod) = pod_name {
            attrs.push(OtlpResourceAttribute::string("k8s.pod.name", pod));
        }
        let namespace = non_empty("POD_NAMESPACE").or_else(|| {
            read_sa_namespace()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        });
        if let Some(ns) = namespace {
            attrs.push(OtlpResourceAttribute::string("k8s.namespace.name", ns));
        }
        if let Some(node) = non_empty("NODE_NAME") {
            attrs.push(OtlpResourceAttribute::string("k8s.node.name", node));
        }
        if let Some(uid) = non_empty("POD_UID") {
            attrs.push(OtlpResourceAttribute::string("k8s.pod.uid", uid));
        }
        let deployment = non_empty("K8S_DEPLOYMENT_NAME")
            .or_else(|| pod_name.as_deref().and_then(deployment_name_from_pod_name));
        if let Some(dep) = deployment {
            attrs.push(OtlpResourceAttribute::string("k8s.deployment.name", dep));
        }
        if let Some(cluster) = non_empty("K8S_CLUSTER_NAME") {
            attrs.push(OtlpResourceAttribute::string("k8s.cluster.name", cluster));
        }
    } else if !hostname.trim().is_empty() {
        attrs.push(OtlpResourceAttribute::string("host.name", hostname.trim()));
    }
    attrs.push(OtlpResourceAttribute::string("service.name", service_name));
    attrs.push(OtlpResourceAttribute::string(
        "service.version",
        service_version,
    ));
    if let Some(env_name) = environment.map(str::trim).filter(|v| !v.is_empty()) {
        attrs.push(OtlpResourceAttribute::string(
            "deployment.environment",
            env_name,
        ));
        attrs.push(OtlpResourceAttribute::string(
            "deployment.environment.name",
            env_name,
        ));
    }
    attrs
}

/// Reads the mounted Kubernetes service account namespace file if present.
pub fn read_k8s_service_account_namespace() -> Option<String> {
    std::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/namespace")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
