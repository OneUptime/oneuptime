//! How a OneUptime process sends and serves its own metrics (Node's `Telemetry.ts`,
//! `Telemetry/OtlpExporterHeaders.ts` and `Telemetry/PrometheusMetricsEndpoint.ts`, at
//! 9d77202ce4e): the metrics of [`crate::app_metrics`] over OTLP to
//! `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`, with the headers of
//! `OPENTELEMETRY_EXPORTER_OTLP_HEADERS`, and in Prometheus's text format at `/metrics` on the
//! port `OPENTELEMETRY_PROMETHEUS_PORT` names. `DISABLE_TELEMETRY` turns both off.
//!
//! What a process sends is read here; the process sends it ([`OwnTelemetry`]).

use crate::app_metrics;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::subscriber::Interest;
use tracing::{Dispatch, Event, Level, Metadata, Subscriber};

/// Extra operator-configured trace propagation hosts (`OPENTELEMETRY_TRACE_PROPAGATION_HOSTS`).
pub const TRACE_PROPAGATION_HOSTS_SETTING: &str = "OPENTELEMETRY_TRACE_PROPAGATION_HOSTS";
/// Trace sampling ratio for requests, jobs, and cron runs (`OPENTELEMETRY_TRACES_SAMPLE_RATIO`).
pub const TRACES_SAMPLE_RATIO_SETTING: &str = "OPENTELEMETRY_TRACES_SAMPLE_RATIO";
/// Trace sampling ratio for telemetry ingest requests (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`).
pub const INGEST_TRACES_SAMPLE_RATIO_SETTING: &str = "OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO";
/// Default trace sampling ratio for telemetry ingest requests (1 in 10, `TraceSampling.ts`).
pub const DEFAULT_INGEST_TRACES_SAMPLE_RATIO: f64 = 0.1;

/// Bounds for OneUptime's OTLP log export queue (`LogExportQueue.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogExportLimits {
    /// Maximum buffered log records (`OTEL_BLRP_MAX_QUEUE_SIZE`, default 16,384, range 2,048..=262,144).
    pub max_queue_size: usize,
    /// Maximum log records per export batch (`OTEL_BLRP_MAX_EXPORT_BATCH_SIZE`, default 1,024, range 64..=16,384).
    pub max_export_batch_size: usize,
    /// Delay between scheduled log exports (`OTEL_BLRP_SCHEDULE_DELAY`, default 1,000 ms, range 100..=60,000).
    pub scheduled_delay: Duration,
    /// Timeout per log export request (`OTEL_BLRP_EXPORT_TIMEOUT`, default 30,000 ms, range 1,000..=300,000).
    pub export_timeout: Duration,
}

impl Default for LogExportLimits {
    fn default() -> Self {
        Self {
            max_queue_size: 16_384,
            max_export_batch_size: 1_024,
            scheduled_delay: Duration::from_millis(1_000),
            export_timeout: Duration::from_millis(30_000),
        }
    }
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

impl LogExportLimits {
    /// Reads OTLP log export queue limits using `env_get` (matching `getLogExportLimits` in
    /// `LogExportQueue.ts`).
    pub fn from_env(env_get: &dyn Fn(&str) -> Option<String>) -> Self {
        let max_queue_size = read_bounded_usize(
            env_get("OTEL_BLRP_MAX_QUEUE_SIZE").as_deref(),
            16_384,
            2_048,
            262_144,
        );
        let max_export_batch_size = read_bounded_usize(
            env_get("OTEL_BLRP_MAX_EXPORT_BATCH_SIZE").as_deref(),
            1_024,
            64,
            16_384,
        )
        .min(max_queue_size);
        let scheduled_delay = read_bounded_ms(
            env_get("OTEL_BLRP_SCHEDULE_DELAY").as_deref(),
            1_000,
            100,
            60_000,
        );
        let export_timeout = read_bounded_ms(
            env_get("OTEL_BLRP_EXPORT_TIMEOUT").as_deref(),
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

/// Returns the W3C `traceparent` header of the currently entered own-telemetry span on this
/// thread, or `None` when trace export is inactive or no sampled span is active.
pub fn current_traceparent() -> Option<String> {
    ACTIVE_SPAN_STACK.with(|stack| {
        stack
            .borrow()
            .last()
            .map(|ctx| format_traceparent(&ctx.trace_id, &ctx.span_id, true))
    })
}

/// Returns a `traceparent` header for an outgoing request to `url` iff trace export is active,
/// a sampled span is entered, and `url`'s host is in the propagation allowlist.
pub fn traceparent_for_outbound_url(url: &str) -> Option<String> {
    if !is_trace_propagation_host(url) {
        return None;
    }
    current_traceparent()
}

/// The process-wide [`OwnTelemetryCollector`] attached to [`crate::init_tracing_with`] and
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

/// Typed value of an OpenTelemetry resource attribute (strings or booleans such as `oneuptime.self`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtlpAttributeValue {
    /// `{"stringValue": "..."}`
    String(String),
    /// `{"boolValue": true}`
    Bool(bool),
}

impl OtlpAttributeValue {
    fn to_otlp_json(&self) -> Value {
        match self {
            Self::String(text) => json!({ "stringValue": text }),
            Self::Bool(flag) => json!({ "boolValue": flag }),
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

/// Field name in a global probe's `/alive` answer carrying self-monitoring config (`#12833`).
pub const SELF_MONITORING_PROBE_ANSWER_FIELD: &str = "selfMonitoring";
/// HTTP header marking OneUptime's own self-telemetry requests (`SELF_TELEMETRY_HEADER`).
pub const SELF_TELEMETRY_HEADER: &str = "x-oneuptime-self-telemetry";
/// Resource attribute marking OneUptime's own self-telemetry (`SELF_TELEMETRY_RESOURCE_ATTRIBUTE`).
pub const SELF_TELEMETRY_RESOURCE_ATTRIBUTE: &str = "oneuptime.self";
/// Minimum interval between repeated self-monitoring export failure logs per signal (10 minutes).
pub const SELF_MONITORING_FAILURE_REPORT_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Returns `attrs` cloned with `oneuptime.self = true` appended (or updated if already present),
/// matching `markAsSelfTelemetry` in `SelfMonitoringExport.ts`.
pub fn mark_as_self_telemetry(attrs: &[OtlpResourceAttribute]) -> Vec<OtlpResourceAttribute> {
    let mut marked: Vec<OtlpResourceAttribute> = attrs
        .iter()
        .filter(|attr| attr.key != SELF_TELEMETRY_RESOURCE_ATTRIBUTE)
        .cloned()
        .collect();
    marked.push(OtlpResourceAttribute::bool(
        SELF_TELEMETRY_RESOURCE_ATTRIBUTE,
        true,
    ));
    marked
}

/// Reads `answer.selfMonitoring.ingestionKey` from a global probe `/alive` response
/// (`readSelfMonitoringFromAnswer` in `Common/Types/SelfMonitoring/SelfMonitoring.ts`).
pub fn read_self_monitoring_from_answer(answer: &Value) -> Option<String> {
    answer
        .as_object()?
        .get(SELF_MONITORING_PROBE_ANSWER_FIELD)?
        .as_object()?
        .get("ingestionKey")?
        .as_str()
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(ToString::to_string)
}

/// Computes a probe's OTLP self-monitoring endpoint from its OneUptime base or ingest URL
/// (`getProbeSelfMonitoringEndpoint` in `ProbeSelfMonitoring.ts`): strips trailing slashes,
/// strips `/probe-ingest`, strips trailing slashes, and appends `/otlp`.
pub fn probe_self_monitoring_endpoint(base_url: &str) -> String {
    let mut url = base_url.trim().trim_end_matches('/');
    if let Some(stripped) = url.strip_suffix("/probe-ingest") {
        url = stripped.trim_end_matches('/');
    }
    format!("{url}/otlp")
}

/// Dynamic self-monitoring OTLP destination (`SelfMonitoringTarget` in `SelfMonitoringExport.ts`).
#[derive(Clone, PartialEq, Eq)]
pub struct SelfMonitoringTarget {
    /// OneUptime's OTLP endpoint without `/v1/<signal>` (e.g. `https://oneuptime.example.com/otlp`).
    pub endpoint: String,
    /// Server ingestion key of the project watching OneUptime (redacted in `Debug`).
    pub ingestion_key: String,
}

impl std::fmt::Debug for SelfMonitoringTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelfMonitoringTarget")
            .field("endpoint", &self.endpoint)
            .field("ingestion_key", &"[REDACTED]")
            .finish()
    }
}

impl SelfMonitoringTarget {
    /// Returns `<endpoint>/v1/<signal>` with trailing slashes trimmed.
    pub fn signal_url(&self, signal: OtlpSignal) -> String {
        format!(
            "{}{}",
            self.endpoint.trim().trim_end_matches('/'),
            signal.path_suffix()
        )
    }

    /// Returns the headers carried on every self-monitoring OTLP request (`selfMonitoringHeaders`).
    pub fn headers(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("x-oneuptime-token".to_string(), self.ingestion_key.clone()),
            (SELF_TELEMETRY_HEADER.to_string(), "true".to_string()),
        ])
    }
}

/// Rate-limits self-monitoring export failure warnings to at most once every 10 minutes per
/// signal (`SelfMonitoringFailureReporter` in `SelfMonitoringExport.ts`).
#[derive(Debug, Default)]
pub struct SelfMonitoringFailureReporter {
    last_reported: Mutex<HashMap<OtlpSignal, Instant>>,
}

impl SelfMonitoringFailureReporter {
    /// Records a failure for `signal` at `now`, returning the warning line if at least 10 minutes
    /// have elapsed since the previous report for that signal.
    pub fn record_at(&self, signal: OtlpSignal, reason: &str, now: Instant) -> Option<String> {
        let mut guard = self.last_reported.lock();
        if guard.get(&signal).is_some_and(|last| {
            now.saturating_duration_since(*last) < SELF_MONITORING_FAILURE_REPORT_INTERVAL
        }) {
            return None;
        }
        guard.insert(signal, now);
        let trimmed = reason.trim();
        let short = if trimmed.is_empty() {
            "no reason given".to_string()
        } else if trimmed.chars().count() > 200 {
            let cut: String = trimmed.chars().take(200).collect();
            format!("{cut}...")
        } else {
            trimmed.to_string()
        };
        Some(format!(
            "OneUptime could not send its own {} to the project that watches it \
             (Admin Dashboard > Settings > Monitor This OneUptime): {short}. It keeps trying; \
             this is said at most once every 10 minutes.",
            signal.as_str()
        ))
    }

    /// Convenience wrapper around [`Self::record_at`] using `Instant::now()`.
    pub fn record(&self, signal: OtlpSignal, reason: &str) -> Option<String> {
        self.record_at(signal, reason, Instant::now())
    }
}

/// Warning logged when `ENABLE_PROFILING=true` but `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT` is
/// unset (`Profiling.ts`).
pub const PROFILING_MISSING_ENDPOINT_WARNING: &str = "Profiling enabled but \
OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT not configured. Skipping profiling initialization.";

/// Continuous profiling configuration derived from `ENABLE_PROFILING`,
/// `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`, and OTLP headers (`Profiling.ts`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ProfilingConfig {
    /// Whether `ENABLE_PROFILING` was requested.
    pub enabled: bool,
    /// Derived Pyroscope base URL (`<base>/pyroscope`), if OTLP endpoint is set.
    pub server_address: Option<String>,
    /// Extracted `x-oneuptime-token` header value, if present (redacted in `Debug`).
    pub auth_token: Option<String>,
}

impl std::fmt::Debug for ProfilingConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfilingConfig")
            .field("enabled", &self.enabled)
            .field("server_address", &self.server_address)
            .field(
                "auth_token",
                &self.auth_token.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

/// Derives the Pyroscope server address from `OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT`
/// (`Profiling.getServerAddress`): trims trailing `/`, strips `/otlp`, trims trailing `/`,
/// appends `/pyroscope`.
pub fn profiling_server_address(otlp_endpoint: Option<&str>) -> Option<String> {
    let raw = otlp_endpoint.map(str::trim).filter(|v| !v.is_empty())?;
    let mut base = raw.trim_end_matches('/');
    if let Some(stripped) = base.strip_suffix("/otlp") {
        base = stripped.trim_end_matches('/');
    }
    Some(format!("{base}/pyroscope"))
}

/// Extracts `x-oneuptime-token` (case-insensitively) from OneUptime's OTLP headers first, then
/// `OTEL_EXPORTER_OTLP_HEADERS` (`Profiling.getAuthToken`).
pub fn profiling_auth_token(
    own_headers: &BTreeMap<String, String>,
    standard_headers: &BTreeMap<String, String>,
) -> Option<String> {
    let find_token = |headers: &BTreeMap<String, String>| {
        let mut found: Option<&String> = None;
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("x-oneuptime-token") && !value.is_empty() {
                found = Some(value);
            }
        }
        found.cloned()
    };
    find_token(own_headers).or_else(|| find_token(standard_headers))
}

impl ProfilingConfig {
    /// Builds `ProfilingConfig` from parsed settings.
    pub fn build(
        enabled: bool,
        otlp_endpoint: Option<&str>,
        own_headers: &BTreeMap<String, String>,
        standard_headers: &BTreeMap<String, String>,
    ) -> Self {
        Self {
            enabled,
            server_address: profiling_server_address(otlp_endpoint),
            auth_token: profiling_auth_token(own_headers, standard_headers),
        }
    }
}

/// Builds an OTLP/JSON metrics export request holding `extra_metrics` plus every recorded
/// [`app_metrics`] instrument, optionally applying [`DeltaTemporality`].
pub fn otlp_metrics_request_with_attributes(
    resource: &[OtlpResourceAttribute],
    scope: &str,
    scope_version: Option<&str>,
    mut extra_metrics: Vec<Value>,
    delta: Option<&mut DeltaTemporality>,
    now: SystemTime,
) -> Value {
    let attributes: Vec<Value> = resource
        .iter()
        .map(OtlpResourceAttribute::to_otlp_json)
        .collect();
    let app = app_metrics::otlp_metrics(now);
    let app_metrics_out = match delta {
        Some(delta) => {
            let now_nanos = now
                .duration_since(UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
                .to_string();
            delta.deltas(app, &now_nanos)
        }
        None => app,
    };
    extra_metrics.extend(app_metrics_out);
    let mut scope_obj = json!({ "name": scope });
    if let Some(version) = scope_version.filter(|v| !v.is_empty()) {
        scope_obj["version"] = Value::String(version.to_string());
    }
    json!({
        "resourceMetrics": [{
            "resource": { "attributes": attributes },
            "scopeMetrics": [{
                "scope": scope_obj,
                "metrics": extra_metrics,
            }]
        }]
    })
}

/// One structured log record buffered for OTLP `/v1/logs` export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpLogRecord {
    /// Event timestamp in Unix nanoseconds.
    pub time_unix_nano: String,
    /// OpenTelemetry severity number (`TRACE=1`, `DEBUG=5`, `INFO=9`, `WARN=13`, `ERROR=17`).
    pub severity_number: u8,
    /// Severity text (`"TRACE"`, `"DEBUG"`, `"INFO"`, `"WARN"`, `"ERROR"`).
    pub severity_text: &'static str,
    /// Rendered log message body.
    pub body: String,
    /// Structured attributes attached to the log event.
    pub attributes: Vec<(String, String)>,
    /// Active 32-hex-char trace ID, if emitted inside a traced span.
    pub trace_id: Option<String>,
    /// Active 16-hex-char span ID, if emitted inside a traced span.
    pub span_id: Option<String>,
}

/// Builds an OTLP/JSON `resourceLogs` request payload for `/v1/logs`.
pub fn otlp_logs_request(
    resource: &[OtlpResourceAttribute],
    scope: &str,
    scope_version: Option<&str>,
    records: &[OtlpLogRecord],
) -> Value {
    let resource_attrs: Vec<Value> = resource
        .iter()
        .map(OtlpResourceAttribute::to_otlp_json)
        .collect();
    let log_records: Vec<Value> = records
        .iter()
        .map(|rec| {
            let attrs: Vec<Value> = rec
                .attributes
                .iter()
                .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
                .collect();
            let mut obj = json!({
                "timeUnixNano": rec.time_unix_nano,
                "observedTimeUnixNano": rec.time_unix_nano,
                "severityNumber": rec.severity_number,
                "severityText": rec.severity_text,
                "body": { "stringValue": rec.body },
                "attributes": attrs,
            });
            if let Some(ref tid) = rec.trace_id {
                obj["traceId"] = Value::String(tid.clone());
            }
            if let Some(ref sid) = rec.span_id {
                obj["spanId"] = Value::String(sid.clone());
            }
            obj
        })
        .collect();
    let mut scope_obj = json!({ "name": scope });
    if let Some(version) = scope_version.filter(|v| !v.is_empty()) {
        scope_obj["version"] = Value::String(version.to_string());
    }
    json!({
        "resourceLogs": [{
            "resource": { "attributes": resource_attrs },
            "scopeLogs": [{
                "scope": scope_obj,
                "logRecords": log_records,
            }]
        }]
    })
}

/// Status of an exported OTLP span (`0 = UNSET`, `1 = OK`, `2 = ERROR`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtlpSpanStatus {
    /// Unset (`code = 0`).
    Unset,
    /// OK (`code = 1`).
    Ok,
    /// Error (`code = 2`) with error message.
    Error(String),
}

/// One completed span buffered for OTLP `/v1/traces` export.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtlpSpanRecord {
    /// 32-lowercase-hex-char trace ID.
    pub trace_id: String,
    /// 16-lowercase-hex-char span ID.
    pub span_id: String,
    /// Optional 16-lowercase-hex-char parent span ID.
    pub parent_span_id: Option<String>,
    /// Span name.
    pub name: String,
    /// OTLP span kind (`1 = INTERNAL`, `2 = SERVER`, `3 = CLIENT`).
    pub kind: u8,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: String,
    /// End timestamp in Unix nanoseconds.
    pub end_time_unix_nano: String,
    /// Span attributes.
    pub attributes: Vec<(String, String)>,
    /// Span status.
    pub status: OtlpSpanStatus,
}

/// Builds an OTLP/JSON `resourceSpans` request payload for `/v1/traces`.
pub fn otlp_spans_request(
    resource: &[OtlpResourceAttribute],
    scope: &str,
    scope_version: Option<&str>,
    spans: &[OtlpSpanRecord],
) -> Value {
    let resource_attrs: Vec<Value> = resource
        .iter()
        .map(OtlpResourceAttribute::to_otlp_json)
        .collect();
    let encoded_spans: Vec<Value> = spans
        .iter()
        .map(|span| {
            let attrs: Vec<Value> = span
                .attributes
                .iter()
                .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
                .collect();
            let status = match &span.status {
                OtlpSpanStatus::Unset => json!({ "code": 0 }),
                OtlpSpanStatus::Ok => json!({ "code": 1 }),
                OtlpSpanStatus::Error(msg) => json!({ "code": 2, "message": msg }),
            };
            let mut obj = json!({
                "traceId": span.trace_id,
                "spanId": span.span_id,
                "name": span.name,
                "kind": span.kind,
                "startTimeUnixNano": span.start_time_unix_nano,
                "endTimeUnixNano": span.end_time_unix_nano,
                "attributes": attrs,
                "status": status,
            });
            if let Some(ref parent) = span.parent_span_id {
                obj["parentSpanId"] = Value::String(parent.clone());
            }
            obj
        })
        .collect();
    let mut scope_obj = json!({ "name": scope });
    if let Some(version) = scope_version.filter(|v| !v.is_empty()) {
        scope_obj["version"] = Value::String(version.to_string());
    }
    json!({
        "resourceSpans": [{
            "resource": { "attributes": resource_attrs },
            "scopeSpans": [{
                "scope": scope_obj,
                "spans": encoded_spans,
            }]
        }]
    })
}

const FLAG_EXPORT_LOGS: u8 = 0b001;
const FLAG_EXPORT_TRACES: u8 = 0b010;
const FLAG_LOGS_INFO_ONLY: u8 = 0b100;
const DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS: usize = 16_384;
const NOTIFY_BATCH_THRESHOLD: usize = 64;
const OWN_SPAN_ID_BIT: u64 = 1 << 63;

fn now_unix_nanos_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
        .to_string()
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn next_nonzero_u64(counter: &AtomicU64) -> u64 {
    let seq = counter.fetch_add(1, Ordering::Relaxed);
    let time_part = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let pid_part = u64::from(std::process::id()).rotate_left(32);
    let mixed = splitmix64(seq ^ time_part ^ pid_part);
    if mixed == 0 {
        1
    } else {
        mixed
    }
}

fn next_trace_id_hex(counter: &AtomicU64) -> String {
    let hi = next_nonzero_u64(counter);
    let lo = next_nonzero_u64(counter);
    format!("{hi:016x}{lo:016x}")
}

fn next_span_id_hex(counter: &AtomicU64) -> String {
    let id = next_nonzero_u64(counter);
    format!("{id:016x}")
}

fn level_to_otlp_severity(level: Level) -> (u8, &'static str) {
    match level {
        Level::TRACE => (1, "TRACE"),
        Level::DEBUG => (5, "DEBUG"),
        Level::INFO => (9, "INFO"),
        Level::WARN => (13, "WARN"),
        Level::ERROR => (17, "ERROR"),
    }
}

#[derive(Debug, Default)]
struct TelemetryQueues {
    logs: VecDeque<OtlpLogRecord>,
    spans: VecDeque<OtlpSpanRecord>,
    dropped_logs: u64,
    dropped_spans: u64,
}

/// Shared bounded in-memory collector that captures `tracing` logs and spans whenever OTLP
/// log or trace export (env-configured or dynamic self-monitoring) is active.
///
/// When both signals are inactive, event/span capture short-circuits on a single relaxed atomic
/// load without locking or allocating.
#[derive(Debug, Clone)]
pub struct OwnTelemetryCollector {
    flags: Arc<AtomicU8>,
    trace_sample_ratio_bits: Arc<AtomicU64>,
    ingest_trace_sample_ratio_bits: Arc<AtomicU64>,
    max_log_queue_size: Arc<AtomicUsize>,
    id_counter: Arc<AtomicU64>,
    queues: Arc<Mutex<TelemetryQueues>>,
    notify: Arc<Notify>,
}

impl Default for OwnTelemetryCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnTelemetryCollector {
    /// Creates a new inactive collector (exports nothing until [`Self::configure`] enables a signal).
    pub fn new() -> Self {
        Self {
            flags: Arc::new(AtomicU8::new(0)),
            trace_sample_ratio_bits: Arc::new(AtomicU64::new(1.0_f64.to_bits())),
            ingest_trace_sample_ratio_bits: Arc::new(AtomicU64::new(
                DEFAULT_INGEST_TRACES_SAMPLE_RATIO.to_bits(),
            )),
            max_log_queue_size: Arc::new(AtomicUsize::new(DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS)),
            id_counter: Arc::new(AtomicU64::new(1)),
            queues: Arc::new(Mutex::new(TelemetryQueues::default())),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Sets the maximum number of buffered OTLP log records before drops occur
    /// (`OTEL_BLRP_MAX_QUEUE_SIZE`).
    pub fn set_log_queue_capacity(&self, capacity: usize) {
        self.max_log_queue_size
            .store(capacity.max(1), Ordering::Release);
    }

    /// Returns the configured OTLP log export queue capacity.
    pub fn log_queue_capacity(&self) -> usize {
        self.max_log_queue_size.load(Ordering::Acquire)
    }

    /// Updates which signals are actively captured, whether logs are capped to `INFO` and above
    /// (required for dynamic self-monitoring so `DEBUG` ingest chatter never loops), and the
    /// head-based trace sampling ratio (`0.0..=1.0`).
    pub fn configure(
        &self,
        export_logs: bool,
        export_traces: bool,
        logs_info_only: bool,
        trace_sample_ratio: f64,
    ) {
        self.configure_with_ingest_ratio(
            export_logs,
            export_traces,
            logs_info_only,
            trace_sample_ratio,
            DEFAULT_INGEST_TRACES_SAMPLE_RATIO,
        );
    }

    /// Same as [`Self::configure`], also setting the separate telemetry-ingest trace sample ratio
    /// (`OPENTELEMETRY_INGEST_TRACES_SAMPLE_RATIO`).
    pub fn configure_with_ingest_ratio(
        &self,
        export_logs: bool,
        export_traces: bool,
        logs_info_only: bool,
        trace_sample_ratio: f64,
        ingest_trace_sample_ratio: f64,
    ) {
        let mut bits = 0u8;
        if export_logs {
            bits |= FLAG_EXPORT_LOGS;
        }
        if export_traces {
            bits |= FLAG_EXPORT_TRACES;
        }
        if logs_info_only {
            bits |= FLAG_LOGS_INFO_ONLY;
        }
        let ratio = if trace_sample_ratio.is_finite() {
            trace_sample_ratio.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let ingest_ratio = if ingest_trace_sample_ratio.is_finite() {
            ingest_trace_sample_ratio.clamp(0.0, 1.0)
        } else {
            DEFAULT_INGEST_TRACES_SAMPLE_RATIO
        };
        self.trace_sample_ratio_bits
            .store(ratio.to_bits(), Ordering::Relaxed);
        self.ingest_trace_sample_ratio_bits
            .store(ingest_ratio.to_bits(), Ordering::Relaxed);
        let prev_bits = self.flags.swap(bits, Ordering::AcqRel);
        if !export_logs || !export_traces {
            let mut queues = self.queues.lock();
            if !export_logs {
                queues.logs.clear();
            }
            if !export_traces {
                queues.spans.clear();
            }
        }
        if prev_bits != bits {
            tracing::callsite::rebuild_interest_cache();
        }
    }

    /// Returns `true` when log capture is active.
    pub fn logs_enabled(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_EXPORT_LOGS) != 0
    }

    /// Returns `true` when trace capture is active.
    pub fn traces_enabled(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_EXPORT_TRACES) != 0
    }

    /// Returns `true` when logs are capped to `INFO`, `WARN`, and `ERROR` (`DEBUG`/`TRACE` dropped).
    pub fn logs_info_only(&self) -> bool {
        (self.flags.load(Ordering::Acquire) & FLAG_LOGS_INFO_ONLY) != 0
    }

    /// Returns `true` if `level` passes the active minimum log severity.
    pub fn accepts_log_level(&self, level: Level) -> bool {
        let flags = self.flags.load(Ordering::Acquire);
        if (flags & FLAG_EXPORT_LOGS) == 0 {
            return false;
        }
        if (flags & FLAG_LOGS_INFO_ONLY) != 0 {
            level <= Level::INFO
        } else {
            true
        }
    }

    /// Returns a wakeup handle notified when queued logs or spans reach the batch threshold.
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.notify)
    }

    /// Wraps `inner` in an [`OwnTelemetryTeeSubscriber`] forwarding all spans/events while
    /// capturing logs and spans into this collector whenever active.
    pub fn tee_subscriber(&self, inner: Dispatch) -> OwnTelemetryTeeSubscriber {
        OwnTelemetryTeeSubscriber {
            inner,
            collector: self.clone(),
            filter_events_by_inner: false,
            next_span_id: Arc::new(AtomicU64::new(1)),
            active_spans: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Same as [`Self::tee_subscriber`], except log events are only forwarded to OTLP when
    /// `inner` (the process's `LOG_LEVEL` / `RUST_LOG` filter) enables them, and low-level
    /// wire library spans (`h2`, `hyper`, `rustls`, `mio`, etc.) are omitted from OTLP traces.
    pub fn tee_subscriber_filtering_events_by_inner(
        &self,
        inner: Dispatch,
    ) -> OwnTelemetryTeeSubscriber {
        OwnTelemetryTeeSubscriber {
            inner,
            collector: self.clone(),
            filter_events_by_inner: true,
            next_span_id: Arc::new(AtomicU64::new(1)),
            active_spans: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Pushes a captured log record into the bounded buffer, recording `queue_full` in
    /// `otel.sdk.processor.log.processed` whenever the queue is saturated.
    pub fn push_log(&self, record: OtlpLogRecord) {
        let capacity = self.max_log_queue_size.load(Ordering::Acquire).max(1);
        let (should_notify, dropped) = {
            let mut queues = self.queues.lock();
            let dropped = if queues.logs.len() >= capacity {
                queues.logs.pop_front();
                queues.dropped_logs = queues.dropped_logs.saturating_add(1);
                true
            } else {
                false
            };
            queues.logs.push_back(record);
            (queues.logs.len() >= NOTIFY_BATCH_THRESHOLD, dropped)
        };
        if dropped {
            app_metrics::health::record_log_processed(1, Some("queue_full"));
        }
        if should_notify {
            self.notify.notify_one();
        }
    }

    /// Pushes a completed span into the bounded buffer.
    pub fn push_span(&self, span: OtlpSpanRecord) {
        let should_notify = {
            let mut queues = self.queues.lock();
            if queues.spans.len() >= DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS {
                queues.spans.pop_front();
                queues.dropped_spans = queues.dropped_spans.saturating_add(1);
            }
            queues.spans.push_back(span);
            queues.spans.len() >= NOTIFY_BATCH_THRESHOLD
        };
        if should_notify {
            self.notify.notify_one();
        }
    }

    /// Drains up to `max` buffered log records in FIFO order.
    pub fn drain_logs(&self, max: usize) -> Vec<OtlpLogRecord> {
        let mut queues = self.queues.lock();
        let take = queues.logs.len().min(max);
        queues.logs.drain(..take).collect()
    }

    /// Drains up to `max` buffered spans in FIFO order.
    pub fn drain_spans(&self, max: usize) -> Vec<OtlpSpanRecord> {
        let mut queues = self.queues.lock();
        let take = queues.spans.len().min(max);
        queues.spans.drain(..take).collect()
    }

    /// Number of currently buffered log records.
    pub fn pending_logs(&self) -> usize {
        self.queues.lock().logs.len()
    }

    /// Number of currently buffered spans.
    pub fn pending_spans(&self) -> usize {
        self.queues.lock().spans.len()
    }

    /// Counts of dropped `(logs, spans)` due to queue saturation.
    pub fn dropped_counts(&self) -> (u64, u64) {
        let queues = self.queues.lock();
        (queues.dropped_logs, queues.dropped_spans)
    }

    fn trace_sample_ratio(&self, is_ingest: bool) -> f64 {
        let bits = if is_ingest {
            self.ingest_trace_sample_ratio_bits.load(Ordering::Relaxed)
        } else {
            self.trace_sample_ratio_bits.load(Ordering::Relaxed)
        };
        f64::from_bits(bits)
    }
}

fn is_noisy_library_span_target(target: &str) -> bool {
    target.starts_with("h2")
        || target.starts_with("hyper")
        || target.starts_with("rustls")
        || target.starts_with("mio")
        || target.starts_with("want")
        || target.starts_with("tokio_tungstenite")
        || target.starts_with("tungstenite")
        || target.starts_with("fred")
}

#[derive(Debug)]
struct ActiveSpanEntry {
    inner_id: Id,
    ref_count: usize,
    trace_id: String,
    span_id: String,
    parent_span_id: Option<String>,
    name: String,
    kind: u8,
    start_time_unix_nano: String,
    attributes: Vec<(String, String)>,
    status: OtlpSpanStatus,
}

#[derive(Debug, Clone)]
struct EnteredSpanContext {
    our_id: u64,
    trace_id: String,
    span_id: String,
}

thread_local! {
    static ACTIVE_SPAN_STACK: RefCell<Vec<EnteredSpanContext>> = const { RefCell::new(Vec::new()) };
}

/// `tracing::Subscriber` that tees all events and spans to `inner` while recording OTLP logs
/// and traces into an [`OwnTelemetryCollector`] whenever export is active.
#[derive(Debug, Clone)]
pub struct OwnTelemetryTeeSubscriber {
    inner: Dispatch,
    collector: OwnTelemetryCollector,
    filter_events_by_inner: bool,
    next_span_id: Arc<AtomicU64>,
    active_spans: Arc<Mutex<HashMap<u64, ActiveSpanEntry>>>,
}

impl OwnTelemetryTeeSubscriber {
    fn resolve_inner_id(&self, id: &Id) -> Id {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) == 0 {
            return id.clone();
        }
        self.active_spans
            .lock()
            .get(&raw)
            .map_or_else(|| id.clone(), |entry| entry.inner_id.clone())
    }
}

impl Subscriber for OwnTelemetryTeeSubscriber {
    fn register_callsite(&self, metadata: &'static Metadata<'static>) -> Interest {
        // Respect `inner`'s own callsite filtering (including per-layer `with_filter`
        // layers such as `LogLevelSwitch` and `sqlx_slow_query_layer`). Whenever the
        // collector's export flags flip, `OwnTelemetryCollector::configure_with_ingest_ratio`
        // rebuilds tracing's interest cache so previously disabled callsites re-evaluate.
        let inner_interest = self.inner.register_callsite(metadata);
        if !inner_interest.is_never() {
            return inner_interest;
        }
        if metadata.is_span() {
            if self.filter_events_by_inner && is_noisy_library_span_target(metadata.target()) {
                return Interest::never();
            }
            if self.collector.traces_enabled() {
                return Interest::always();
            }
        }
        if metadata.is_event()
            && !self.filter_events_by_inner
            && self.collector.accepts_log_level(*metadata.level())
        {
            return Interest::always();
        }
        Interest::never()
    }

    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        if self.inner.enabled(metadata) {
            return true;
        }
        if metadata.is_span() {
            if self.filter_events_by_inner && is_noisy_library_span_target(metadata.target()) {
                return false;
            }
            return self.collector.traces_enabled();
        }
        if metadata.is_event() {
            if self.filter_events_by_inner {
                return false;
            }
            return self.collector.accepts_log_level(*metadata.level());
        }
        false
    }

    fn new_span(&self, attrs: &Attributes<'_>) -> Id {
        let inner_id = self.inner.new_span(attrs);
        if !self.collector.traces_enabled() {
            return inner_id;
        }
        let target = attrs.metadata().target();
        if target == OWN_TELEMETRY_INTERNAL_TARGET
            || (self.filter_events_by_inner && is_noisy_library_span_target(target))
        {
            return inner_id;
        }
        let mut visitor = FieldCollectorVisitor::default();
        attrs.record(&mut visitor);

        let mut parent_trace_id: Option<String> = None;
        let mut parent_span_id_override: Option<String> = None;
        let mut parent_sampled: Option<bool> = None;
        let mut is_ingest = false;
        let mut span_kind: u8 = 1;
        let mut custom_name: Option<String> = None;
        let mut attributes = Vec::with_capacity(visitor.attributes.len() + 1);
        for (k, v) in visitor.attributes {
            match k.as_str() {
                "otel.parent_trace_id" if is_valid_nonzero_hex(&v, 32) => {
                    parent_trace_id = Some(v.to_ascii_lowercase());
                }
                "otel.parent_span_id" if is_valid_nonzero_hex(&v, 16) => {
                    parent_span_id_override = Some(v.to_ascii_lowercase());
                }
                "otel.parent_sampled" => {
                    parent_sampled = Some(v == "true");
                }
                "otel.is_ingest" => {
                    is_ingest = v == "true";
                }
                "otel.span_kind" => {
                    span_kind = match v.as_str() {
                        "server" => 2,
                        "client" => 3,
                        "producer" => 4,
                        "consumer" => 5,
                        _ => 1,
                    };
                }
                "otel.name" if !v.is_empty() => {
                    custom_name = Some(v);
                }
                _ => attributes.push((k, v)),
            }
        }

        let local_parent = ACTIVE_SPAN_STACK.with(|stack| stack.borrow().last().cloned());
        let (trace_id, parent_span_id) = if let Some(ctx) = local_parent {
            (ctx.trace_id, Some(ctx.span_id))
        } else {
            let ratio = self.collector.trace_sample_ratio(is_ingest);
            if let Some(remote_trace_id) = parent_trace_id {
                // Honor remote sampled decision AND deterministic ratio (TraceSampling.ts).
                if parent_sampled == Some(false)
                    || !is_trace_id_under_ratio(&remote_trace_id, ratio)
                {
                    return inner_id;
                }
                (remote_trace_id, parent_span_id_override)
            } else {
                let candidate = next_trace_id_hex(&self.collector.id_counter);
                if !is_trace_id_under_ratio(&candidate, ratio) {
                    return inner_id;
                }
                (candidate, None)
            }
        };
        let span_id = next_span_id_hex(&self.collector.id_counter);
        attributes.push(("code.namespace".to_string(), target.to_string()));
        let raw_seq = self
            .next_span_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        let tagged = (raw_seq & !OWN_SPAN_ID_BIT).max(1) | OWN_SPAN_ID_BIT;
        let our_id = Id::from_u64(tagged);
        self.active_spans.lock().insert(
            tagged,
            ActiveSpanEntry {
                inner_id,
                ref_count: 1,
                trace_id,
                span_id,
                parent_span_id,
                name: custom_name.unwrap_or_else(|| attrs.metadata().name().to_string()),
                kind: span_kind,
                start_time_unix_nano: now_unix_nanos_string(),
                attributes,
                status: OtlpSpanStatus::Unset,
            },
        );
        our_id
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            let mut visitor = FieldCollectorVisitor::default();
            values.record(&mut visitor);
            let mut guard = self.active_spans.lock();
            if let Some(entry) = guard.get_mut(&raw) {
                for (k, v) in visitor.attributes {
                    if k == "otel.name" {
                        if !v.is_empty() {
                            entry.name = v;
                        }
                        continue;
                    }
                    if k == "otel.status_error" {
                        if !v.is_empty() {
                            entry.status = OtlpSpanStatus::Error(v);
                        }
                        continue;
                    }
                    if let Some(existing) = entry.attributes.iter_mut().find(|(ek, _)| *ek == k) {
                        existing.1 = v;
                    } else {
                        entry.attributes.push((k, v));
                    }
                }
                entry.inner_id.clone()
            } else {
                span.clone()
            }
        } else {
            span.clone()
        };
        self.inner.record(&inner_id, values);
    }

    fn record_follows_from(&self, span: &Id, follows: &Id) {
        let inner_span = self.resolve_inner_id(span);
        let inner_follows = self.resolve_inner_id(follows);
        self.inner.record_follows_from(&inner_span, &inner_follows);
    }

    fn event(&self, event: &Event<'_>) {
        let target = event.metadata().target();
        let level = *event.metadata().level();
        let inner_enabled = self.inner.enabled(event.metadata());
        if target != OWN_TELEMETRY_INTERNAL_TARGET
            && (!self.filter_events_by_inner || inner_enabled)
        {
            let current_ctx = ACTIVE_SPAN_STACK.with(|stack| stack.borrow().last().cloned());
            let record_log = self.collector.accepts_log_level(level);
            let mark_span_error = level == Level::ERROR && current_ctx.is_some();
            if record_log || mark_span_error {
                let mut visitor = FieldCollectorVisitor::default();
                event.record(&mut visitor);
                let body = visitor.render_body(target);
                if mark_span_error {
                    if let Some(ref ctx) = current_ctx {
                        if let Some(entry) = self.active_spans.lock().get_mut(&ctx.our_id) {
                            entry.status = OtlpSpanStatus::Error(body.clone());
                        }
                    }
                }
                if record_log && !body.is_empty() {
                    let (severity_number, severity_text) = level_to_otlp_severity(level);
                    let mut attributes = visitor.attributes;
                    attributes.push(("log.target".to_string(), target.to_string()));
                    self.collector.push_log(OtlpLogRecord {
                        time_unix_nano: now_unix_nanos_string(),
                        severity_number,
                        severity_text,
                        body,
                        attributes,
                        trace_id: current_ctx.as_ref().map(|c| c.trace_id.clone()),
                        span_id: current_ctx.as_ref().map(|c| c.span_id.clone()),
                    });
                }
            }
        }
        if inner_enabled {
            self.inner.event(event);
        }
    }

    fn enter(&self, span: &Id) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            let ctx = {
                let guard = self.active_spans.lock();
                guard.get(&raw).map(|entry| {
                    (
                        entry.inner_id.clone(),
                        EnteredSpanContext {
                            our_id: raw,
                            trace_id: entry.trace_id.clone(),
                            span_id: entry.span_id.clone(),
                        },
                    )
                })
            };
            match ctx {
                Some((inner_id, entered)) => {
                    ACTIVE_SPAN_STACK.with(|stack| stack.borrow_mut().push(entered));
                    inner_id
                }
                None => span.clone(),
            }
        } else {
            span.clone()
        };
        self.inner.enter(&inner_id);
    }

    fn exit(&self, span: &Id) {
        let raw = span.into_u64();
        let inner_id = if (raw & OWN_SPAN_ID_BIT) != 0 {
            ACTIVE_SPAN_STACK.with(|stack| {
                let mut stack = stack.borrow_mut();
                if let Some(pos) = stack.iter().rposition(|entry| entry.our_id == raw) {
                    stack.remove(pos);
                }
            });
            self.resolve_inner_id(span)
        } else {
            span.clone()
        };
        self.inner.exit(&inner_id);
    }

    fn clone_span(&self, id: &Id) -> Id {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) != 0 {
            let inner_id = {
                let mut guard = self.active_spans.lock();
                guard.get_mut(&raw).map(|entry| {
                    entry.ref_count = entry.ref_count.saturating_add(1);
                    entry.inner_id.clone()
                })
            };
            if let Some(inner_id) = inner_id {
                let _ = self.inner.clone_span(&inner_id);
                return id.clone();
            }
        }
        self.inner.clone_span(id)
    }

    fn try_close(&self, id: Id) -> bool {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) != 0 {
            let maybe_finished = {
                let mut guard = self.active_spans.lock();
                if let Some(entry) = guard.get_mut(&raw) {
                    entry.ref_count = entry.ref_count.saturating_sub(1);
                    if entry.ref_count == 0 {
                        guard
                            .remove(&raw)
                            .map(|done| (done.inner_id.clone(), Some(done)))
                    } else {
                        Some((entry.inner_id.clone(), None))
                    }
                } else {
                    None
                }
            };
            if let Some((inner_id, finished)) = maybe_finished {
                let inner_closed = self.inner.try_close(inner_id);
                if let Some(done) = finished {
                    if self.collector.traces_enabled() {
                        self.collector.push_span(OtlpSpanRecord {
                            trace_id: done.trace_id,
                            span_id: done.span_id,
                            parent_span_id: done.parent_span_id,
                            name: done.name,
                            kind: done.kind,
                            start_time_unix_nano: done.start_time_unix_nano,
                            end_time_unix_nano: now_unix_nanos_string(),
                            attributes: done.attributes,
                            status: done.status,
                        });
                    }
                    return true;
                }
                return inner_closed;
            }
        }
        self.inner.try_close(id)
    }
}

#[derive(Default)]
struct FieldCollectorVisitor {
    message: Option<String>,
    attributes: Vec<(String, String)>,
}

impl FieldCollectorVisitor {
    fn render_body(&self, target: &str) -> String {
        if let Some(ref msg) = self.message {
            if !msg.trim().is_empty() {
                return msg.clone();
            }
        }
        if !self.attributes.is_empty() {
            return self
                .attributes
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ");
        }
        target.to_string()
    }
}

impl Visit for FieldCollectorVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.attributes
                .push((field.name().to_string(), value.to_string()));
        }
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.attributes
            .push((field.name().to_string(), value.to_string()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let rendered = format!("{value:?}");
        if field.name() == "message" {
            self.message = Some(rendered);
        } else {
            self.attributes.push((field.name().to_string(), rendered));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_metrics::{Metric, MetricKind};

    fn headers(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    #[test]
    fn headers_are_read_as_oneuptime_and_the_standard_write_them() {
        // OneUptime's: ';' between headers, each split at its first '=', values as written.
        let read = read_otlp_headers(Some(
            "x-oneuptime-token=abc==; Authorization=Basic dXNlcjpwYXNz=;",
        ));
        assert_eq!(
            read.headers,
            headers(&[
                ("x-oneuptime-token", "abc=="),
                ("Authorization", "Basic dXNlcjpwYXNz="),
            ])
        );
        assert_eq!((read.written, read.unreadable.len()), (2, 0));
        // The standard's: ',' between headers, values percent-decoded.
        let read = read_otlp_headers(Some("x-a=1,x-b=hello%20world"));
        assert_eq!(
            read.headers,
            headers(&[("x-a", "1"), ("x-b", "hello world")])
        );
        // One header whose value holds a ',' that is not a header stays one header.
        let read = read_otlp_headers(Some("x-list=a,b"));
        assert_eq!(read.headers, headers(&[("x-list", "a,b")]));
        // none: send without a header.
        let read = read_otlp_headers(Some(" None "));
        assert!(read.without_headers && read.headers.is_empty());
        assert_eq!(read_otlp_headers(None), OtlpHeaders::default());
    }

    #[test]
    fn a_header_that_cannot_be_sent_is_named_by_its_place_never_by_what_it_holds() {
        let read = read_otlp_headers(Some("x-ok=1;secret-token;bad name=v;x-empty=;x-pad===;=v"));
        assert_eq!(read.headers, headers(&[("x-ok", "1")]));
        assert_eq!(
            read.unreadable,
            vec![
                (2, UnreadableHeader::NoEqualsSign),
                (3, UnreadableHeader::NameNotAllowed),
                (4, UnreadableHeader::NoValue),
                (5, UnreadableHeader::OnlyEqualsSigns),
                (6, UnreadableHeader::NoName),
            ]
        );
        let said = describe_unreadable_otlp_headers(&read).unwrap_or_default();
        assert!(
            said.contains("cannot read headers 2, 3, 4, 5 and 6 of 6"),
            "{said}"
        );
        assert!(
            !said.contains("secret-token") && !said.contains("bad name"),
            "{said}"
        );
        let one = read_otlp_headers(Some("x-ok=1;token"));
        let said = describe_unreadable_otlp_headers(&one).unwrap_or_default();
        assert!(
            said.contains("cannot read header 2 of 2, so it does not send it."),
            "{said}"
        );
        assert!(describe_unreadable_otlp_headers(&read_otlp_headers(Some("x=1"))).is_none());
    }

    #[test]
    fn the_standard_s_own_variable_is_read_as_opentelemetry_reads_it() {
        assert_eq!(
            read_standard_otlp_headers(Some("api-key=a%2Cb ; metadata, x-b = 2 ,broken")),
            headers(&[("api-key", "a,b"), ("x-b", "2")])
        );
        assert!(read_standard_otlp_headers(None).is_empty());
    }

    #[test]
    fn the_prometheus_port_is_a_port_or_nothing_and_says_why() {
        assert_eq!(read_prometheus_port(None), Ok(None));
        assert_eq!(read_prometheus_port(Some("  ")), Ok(None));
        assert_eq!(read_prometheus_port(Some("9464")), Ok(Some(9464)));
        for wrong in ["0", "65536", "94a", "-1", "9464.0"] {
            let said = read_prometheus_port(Some(wrong)).err().unwrap_or_default();
            assert!(
                said.contains("is not a port from 1 to 65535"),
                "{wrong}: {said}"
            );
        }
        let taken = std::io::Error::from(std::io::ErrorKind::AddrInUse);
        assert!(describe_serve_failure(9464, &taken).contains("another process already listens"));
    }

    #[test]
    fn intervals_are_bounded_as_node_bounds_them() {
        let read = |raw: Option<&str>| read_bounded_ms(raw, 60_000, 1_000, 600_000);
        assert_eq!(read(None), Duration::from_secs(60));
        assert_eq!(read(Some("15000")), Duration::from_secs(15));
        assert_eq!(read(Some("10")), Duration::from_secs(1));
        assert_eq!(read(Some("9999999")), Duration::from_secs(600));
        assert_eq!(read(Some("soon")), Duration::from_secs(60));
        assert_eq!(read(Some("-5")), Duration::from_secs(60));
    }

    static SENT_COUNT: Metric = Metric {
        name: "test.own_telemetry.count",
        kind: MetricKind::Counter,
        unit: "1",
        description: "A test counter.",
        attributes: &["outcome"],
        bounds: &[],
    };
    static SENT_DURATION: Metric = Metric {
        name: "test.own_telemetry.duration",
        kind: MetricKind::Histogram,
        unit: "ms",
        description: "A test histogram.",
        attributes: &[],
        bounds: &[10.0, 100.0],
    };

    fn sent(metrics: &[Value], name: &str) -> Option<Value> {
        metrics
            .iter()
            .find(|metric| metric["name"] == name)
            .cloned()
    }

    #[test]
    fn deltas_say_what_happened_since_the_last_send() {
        let mut delta = DeltaTemporality::default();
        SENT_COUNT.add(3.0, &[("outcome", "ok")]);
        SENT_DURATION.record(5.0, &[]);
        let first = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
        let count = sent(&first, "test.own_telemetry.count").unwrap_or_default();
        assert_eq!(count["sum"]["aggregationTemporality"], 1);
        assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 3.0);

        SENT_COUNT.add(2.0, &[("outcome", "ok")]);
        SENT_DURATION.record(50.0, &[]);
        let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
        let count = sent(&second, "test.own_telemetry.count").unwrap_or_default();
        assert_eq!(count["sum"]["dataPoints"][0]["asDouble"], 2.0);
        assert_eq!(count["sum"]["dataPoints"][0]["startTimeUnixNano"], "1000");
        let duration = sent(&second, "test.own_telemetry.duration").unwrap_or_default();
        let point = &duration["histogram"]["dataPoints"][0];
        assert_eq!(duration["histogram"]["aggregationTemporality"], 1);
        assert_eq!(point["count"], "1");
        assert_eq!(point["sum"], 50.0);
        assert_eq!(point["bucketCounts"], json!(["0", "1", "0"]));
        assert!(point.get("min").is_none() && point.get("max").is_none());

        // Nothing new: nothing sent of them.
        let third = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "3000");
        assert!(sent(&third, "test.own_telemetry.count").is_none());
        assert!(sent(&third, "test.own_telemetry.duration").is_none());
    }

    #[test]
    fn an_up_down_counter_stays_a_running_total() {
        static ACTIVE: Metric = Metric {
            name: "test.own_telemetry.active",
            kind: MetricKind::UpDownCounter,
            unit: "1",
            description: "A test up-down counter.",
            attributes: &[],
            bounds: &[],
        };
        let mut delta = DeltaTemporality::default();
        ACTIVE.add(3.0, &[]);
        delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "1000");
        ACTIVE.add(-1.0, &[]);
        let second = delta.deltas(app_metrics::otlp_metrics(SystemTime::now()), "2000");
        let active = sent(&second, "test.own_telemetry.active").unwrap_or_default();
        assert_eq!(active["sum"]["aggregationTemporality"], 2);
        assert_eq!(active["sum"]["isMonotonic"], false);
        assert_eq!(active["sum"]["dataPoints"][0]["asDouble"], 2.0);
    }

    #[test]
    fn a_request_holds_the_resource_and_every_metric_recorded() {
        SENT_COUNT.add(1.0, &[("outcome", "request")]);
        let request = otlp_metrics_request(
            &[("service.name", "api"), ("service.version", "18.8.0")],
            "oneuptime",
            SystemTime::now(),
        );
        let resource = &request["resourceMetrics"][0];
        assert_eq!(
            resource["resource"]["attributes"][0],
            json!({ "key": "service.name", "value": { "stringValue": "api" } })
        );
        assert_eq!(resource["scopeMetrics"][0]["scope"]["name"], "oneuptime");
        let metrics = resource["scopeMetrics"][0]["metrics"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert!(sent(&metrics, "test.own_telemetry.count").is_some());
    }

    #[test]
    fn per_signal_headers_and_missing_signal_warnings_match_node() {
        let own = read_otlp_headers(Some("x-oneuptime-token=own-key; x-shared=own"));
        let resolved = resolve_otlp_signal_headers(
            &own,
            Some("x-shared=common, x-common=1"),
            Some("x-shared=sig, x-sig=2"),
        );
        assert_eq!(
            resolved,
            headers(&[
                ("x-common", "1"),
                ("x-oneuptime-token", "own-key"),
                ("x-shared", "own"),
                ("x-sig", "2"),
            ])
        );
        assert!(exports_otlp_signal(&own, &resolved));

        let none_headers = read_otlp_headers(Some("none"));
        assert!(exports_otlp_signal(&none_headers, &BTreeMap::new()));

        let empty = read_otlp_headers(None);
        assert!(!exports_otlp_signal(&empty, &BTreeMap::new()));

        assert_eq!(describe_signals_exported_without_a_header(&[]), None);
        assert_eq!(
            describe_signals_exported_without_a_header(&OTLP_SIGNALS).as_deref(),
            Some(NOTHING_EXPORTED_WITHOUT_A_HEADER)
        );
        let partial =
            describe_signals_exported_without_a_header(&[OtlpSignal::Traces, OtlpSignal::Logs])
                .unwrap_or_default();
        assert!(
            partial.contains("none of its own traces or logs"),
            "{partial}"
        );
        assert!(
            partial.contains("OTEL_EXPORTER_OTLP_METRICS_HEADERS"),
            "{partial}"
        );
        assert!(
            partial
                .contains("OTEL_EXPORTER_OTLP_TRACES_HEADERS and OTEL_EXPORTER_OTLP_LOGS_HEADERS"),
            "{partial}"
        );
    }

    #[test]
    fn kubernetes_and_service_resource_attributes_match_node() {
        assert_eq!(
            deployment_name_from_pod_name("oneuptime-probe-6d4f8b9c7d-x2k9p").as_deref(),
            Some("oneuptime-probe")
        );
        assert_eq!(deployment_name_from_pod_name("oneuptime-probe-0"), None);

        let host_attrs = service_resource_attributes(
            "probe",
            "18.8.0",
            Some("production"),
            "probe-vm-1",
            &|_| None,
            &|| None,
        );
        assert!(host_attrs.contains(&OtlpResourceAttribute::string("host.name", "probe-vm-1")));
        assert!(host_attrs.contains(&OtlpResourceAttribute::string("service.name", "probe")));
        assert!(host_attrs.contains(&OtlpResourceAttribute::string(
            "deployment.environment",
            "production"
        )));
        assert!(host_attrs.contains(&OtlpResourceAttribute::string(
            "deployment.environment.name",
            "production"
        )));

        let k8s_attrs = service_resource_attributes(
            "probe",
            "18.8.0",
            Some("production"),
            "oneuptime-probe-6d4f8b9c7d-x2k9p",
            &|k| match k {
                "KUBERNETES_SERVICE_HOST" => Some("10.96.0.1".to_string()),
                "NODE_NAME" => Some("worker-node-3".to_string()),
                "POD_UID" => Some("uid-123".to_string()),
                "K8S_CLUSTER_NAME" => Some("prod-east".to_string()),
                _ => None,
            },
            &|| Some("oneuptime-ns\n".to_string()),
        );
        assert!(!k8s_attrs.iter().any(|a| a.key == "host.name"));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
            "k8s.pod.name",
            "oneuptime-probe-6d4f8b9c7d-x2k9p"
        )));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
            "k8s.namespace.name",
            "oneuptime-ns"
        )));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
            "k8s.deployment.name",
            "oneuptime-probe"
        )));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
            "k8s.node.name",
            "worker-node-3"
        )));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string("k8s.pod.uid", "uid-123")));
        assert!(k8s_attrs.contains(&OtlpResourceAttribute::string(
            "k8s.cluster.name",
            "prod-east"
        )));

        let marked = mark_as_self_telemetry(&host_attrs);
        assert!(marked.contains(&OtlpResourceAttribute::bool("oneuptime.self", true)));
    }

    #[test]
    fn self_monitoring_endpoint_answer_and_failure_rate_limit_match_node() {
        for (input, expected) in [
            (
                "https://oneuptime.example.com",
                "https://oneuptime.example.com/otlp",
            ),
            (
                "https://oneuptime.example.com/",
                "https://oneuptime.example.com/otlp",
            ),
            (
                "https://oneuptime.example.com/probe-ingest",
                "https://oneuptime.example.com/otlp",
            ),
            (
                "https://oneuptime.example.com/probe-ingest/",
                "https://oneuptime.example.com/otlp",
            ),
            (
                "https://example.com/oneuptime/probe-ingest",
                "https://example.com/oneuptime/otlp",
            ),
        ] {
            assert_eq!(probe_self_monitoring_endpoint(input), expected);
        }

        assert_eq!(
            read_self_monitoring_from_answer(&json!({
                "selfMonitoring": { "ingestionKey": "  the-key  " }
            }))
            .as_deref(),
            Some("the-key")
        );
        for empty in [
            json!({}),
            json!({ "selfMonitoring": null }),
            json!({ "selfMonitoring": "the-key" }),
            json!({ "selfMonitoring": { "ingestionKey": "   " } }),
        ] {
            assert_eq!(read_self_monitoring_from_answer(&empty), None);
        }

        let target = SelfMonitoringTarget {
            endpoint: "https://oneuptime.example.com/otlp/".to_string(),
            ingestion_key: "secret-key".to_string(),
        };
        assert_eq!(
            target.signal_url(OtlpSignal::Traces),
            "https://oneuptime.example.com/otlp/v1/traces"
        );
        assert_eq!(
            target.headers(),
            headers(&[
                ("x-oneuptime-self-telemetry", "true"),
                ("x-oneuptime-token", "secret-key"),
            ])
        );
        assert!(!format!("{target:?}").contains("secret-key"));

        let reporter = SelfMonitoringFailureReporter::default();
        let t0 = Instant::now();
        let first = reporter
            .record_at(OtlpSignal::Logs, "HTTP 401", t0)
            .unwrap_or_default();
        assert!(first.contains("could not send its own logs"), "{first}");
        // Suppressed within 10 minutes for the same signal, independent per signal.
        assert!(reporter
            .record_at(OtlpSignal::Logs, "HTTP 401", t0 + Duration::from_secs(60))
            .is_none());
        assert!(reporter
            .record_at(
                OtlpSignal::Metrics,
                "HTTP 401",
                t0 + Duration::from_secs(60)
            )
            .is_some());
        assert!(reporter
            .record_at(
                OtlpSignal::Logs,
                "HTTP 503",
                t0 + SELF_MONITORING_FAILURE_REPORT_INTERVAL
            )
            .is_some());
    }

    #[test]
    fn profiling_config_derives_pyroscope_url_and_token_from_otlp_settings() {
        assert_eq!(
            profiling_server_address(Some("https://oneuptime.example.com/otlp/")).as_deref(),
            Some("https://oneuptime.example.com/pyroscope")
        );
        assert_eq!(
            profiling_server_address(Some("https://oneuptime.example.com/")).as_deref(),
            Some("https://oneuptime.example.com/pyroscope")
        );
        assert_eq!(profiling_server_address(Some("   ")), None);

        let own = read_otlp_headers(Some("X-OneUptime-Token=from-own==;x-other=1")).headers;
        let std_h = read_standard_otlp_headers(Some("x-oneuptime-token=from-std"));
        let cfg = ProfilingConfig::build(
            true,
            Some("https://oneuptime.example.com/otlp"),
            &own,
            &std_h,
        );
        assert_eq!(
            cfg.server_address.as_deref(),
            Some("https://oneuptime.example.com/pyroscope")
        );
        assert_eq!(cfg.auth_token.as_deref(), Some("from-own=="));
        assert!(!format!("{cfg:?}").contains("from-own=="));

        let fallback = ProfilingConfig::build(
            true,
            Some("https://oneuptime.example.com/otlp"),
            &BTreeMap::new(),
            &std_h,
        );
        assert_eq!(fallback.auth_token.as_deref(), Some("from-std"));
    }

    #[test]
    fn collector_captures_spans_logs_trace_context_and_info_floor_without_loops() {
        let collector = OwnTelemetryCollector::new();
        let sub = collector.tee_subscriber(Dispatch::none());

        // Inactive: captures nothing.
        tracing::subscriber::with_default(sub.clone(), || {
            let _g = tracing::info_span!("ignored.span").entered();
            tracing::info!("ignored log");
        });
        assert_eq!(collector.pending_logs(), 0);
        assert_eq!(collector.pending_spans(), 0);

        // Self-monitoring mode: INFO+ only, traces enabled.
        collector.configure(true, true, true, 1.0);
        tracing::subscriber::with_default(sub.clone(), || {
            let outer = tracing::info_span!("probe.monitor.check", monitor_type = "Ping");
            let _og = outer.entered();
            tracing::debug!("debug line dropped in self-monitoring");
            tracing::info!("info line kept");
            tracing::warn!(target: OWN_TELEMETRY_INTERNAL_TARGET, "internal export warning never re-queued");
            {
                let inner = tracing::info_span!("probe.ping.attempt", attempt = 1_u64);
                let _ig = inner.entered();
                tracing::error!("ping failed");
            }
        });

        let logs = collector.drain_logs(100);
        assert_eq!(logs.len(), 2, "expected INFO + ERROR only: {logs:?}");
        assert_eq!(logs[0].severity_text, "INFO");
        assert_eq!(logs[0].body, "info line kept");
        assert!(logs[0].trace_id.is_some());
        assert_eq!(logs[1].severity_text, "ERROR");
        assert_eq!(logs[1].body, "ping failed");

        let spans = collector.drain_spans(100);
        assert_eq!(spans.len(), 2, "expected inner + outer spans: {spans:?}");
        let inner = &spans[0];
        let outer = &spans[1];
        assert_eq!(inner.name, "probe.ping.attempt");
        assert_eq!(outer.name, "probe.monitor.check");
        assert_eq!(inner.trace_id, outer.trace_id);
        assert_eq!(
            inner.parent_span_id.as_deref(),
            Some(outer.span_id.as_str())
        );
        assert_eq!(
            inner.status,
            OtlpSpanStatus::Error("ping failed".to_string())
        );
        assert_eq!(logs[1].trace_id.as_deref(), Some(inner.trace_id.as_str()));
        assert_eq!(logs[1].span_id.as_deref(), Some(inner.span_id.as_str()));

        // Serializes valid OTLP/JSON payloads with self-telemetry resource attribute.
        let resource =
            mark_as_self_telemetry(&[OtlpResourceAttribute::string("service.name", "probe")]);
        let logs_req = otlp_logs_request(&resource, "ou-probe", Some("18.8.0"), &logs);
        assert_eq!(
            logs_req["resourceLogs"][0]["resource"]["attributes"][1],
            json!({ "key": "oneuptime.self", "value": { "boolValue": true } })
        );
        assert_eq!(
            logs_req["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0]["severityNumber"],
            9
        );
        let spans_req = otlp_spans_request(&resource, "ou-probe", Some("18.8.0"), &spans);
        assert_eq!(
            spans_req["resourceSpans"][0]["scopeSpans"][0]["spans"][0]["status"]["code"],
            2
        );
    }

    #[test]
    fn traceparent_sampling_propagation_hosts_and_log_queue_full_match_node() {
        let parsed = parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01");
        assert_eq!(
            parsed,
            Some(TraceParent {
                trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
                parent_span_id: "00f067aa0ba902b7".to_string(),
                sampled: true,
            })
        );
        assert_eq!(
            format_traceparent(
                "4bf92f3577b34da6a3ce929d0e0e4736",
                "00f067aa0ba902b7",
                false
            ),
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-00"
        );
        // Reject all-zero ids and version ff.
        assert!(
            parse_traceparent("00-00000000000000000000000000000000-00f067aa0ba902b7-01").is_none()
        );
        assert!(
            parse_traceparent("00-4bf92f3577b34da6a3ce929d0e0e4736-0000000000000000-01").is_none()
        );
        assert!(
            parse_traceparent("ff-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01").is_none()
        );

        // Deterministic TraceIdRatioBasedSampler XOR check.
        assert!(is_trace_id_under_ratio(
            "ffffffffffffffffffffffffffffffff",
            1.0
        ));
        assert!(!is_trace_id_under_ratio(
            "00000000000000000000000000000001",
            0.0
        ));
        assert!(is_trace_id_under_ratio(
            "00000000000000000000000000000001",
            0.5
        ));

        assert!(!should_trace_incoming_request("OPTIONS", "/api/monitor"));
        assert!(!should_trace_incoming_request("HEAD", "/api/monitor"));
        assert!(!should_trace_incoming_request("GET", "/status/ready"));
        assert!(!should_trace_incoming_request("GET", "/metrics"));
        assert!(!should_trace_incoming_request("GET", "/assets/app.js"));
        assert!(should_trace_incoming_request("POST", "/api/monitor"));
        assert!(is_ingest_request_path("/otlp/v1/logs"));
        assert!(is_ingest_request_path("/probe-ingest/alive"));
        assert!(!is_ingest_request_path("/api/incident"));

        let env_map: HashMap<&str, &str> = HashMap::from([
            ("ONEUPTIME_URL", "https://status.example.com:8443/app"),
            ("SERVER_APP_HOSTNAME", "app.internal:3002"),
            ("HOST", "localhost"),
            (
                TRACE_PROPAGATION_HOSTS_SETTING,
                "extra.internal, 127.0.0.1, ::1, worker.internal:4000",
            ),
            ("OTEL_BLRP_MAX_QUEUE_SIZE", "4096"),
            ("OTEL_BLRP_MAX_EXPORT_BATCH_SIZE", "512"),
            ("OTEL_BLRP_SCHEDULE_DELAY", "2500"),
            ("OTEL_BLRP_EXPORT_TIMEOUT", "15000"),
        ]);
        let hosts = resolve_trace_propagation_hosts(&|k| env_map.get(k).map(|v| (*v).to_string()));
        assert!(hosts.contains("status.example.com"));
        assert!(hosts.contains("app.internal"));
        assert!(hosts.contains("extra.internal"));
        assert!(hosts.contains("worker.internal"));
        assert!(!hosts.contains("localhost"));
        assert!(!hosts.contains("127.0.0.1"));
        assert!(!hosts.contains("::1"));
        configure_trace_propagation_hosts(hosts);
        assert!(is_trace_propagation_host("https://app.internal:3002/api"));
        assert!(!is_trace_propagation_host(
            "https://customer.example.org/hook"
        ));

        let limits = LogExportLimits::from_env(&|k| env_map.get(k).map(|v| (*v).to_string()));
        assert_eq!(limits.max_queue_size, 4096);
        assert_eq!(limits.max_export_batch_size, 512);
        assert_eq!(limits.scheduled_delay, Duration::from_millis(2500));
        assert_eq!(limits.export_timeout, Duration::from_millis(15000));

        // Queue-full drop increments otel.sdk.processor.log.processed{error.type="queue_full"}.
        let collector = OwnTelemetryCollector::new();
        collector.set_log_queue_capacity(2);
        let qf_before = app_metrics::health::LOG_PROCESSED.sum_of(&[("error.type", "queue_full")]);
        for i in 0..3 {
            collector.push_log(OtlpLogRecord {
                time_unix_nano: "1".to_string(),
                severity_number: 9,
                severity_text: "INFO",
                body: format!("msg-{i}"),
                attributes: Vec::new(),
                trace_id: None,
                span_id: None,
            });
        }
        assert_eq!(collector.pending_logs(), 2);
        assert_eq!(
            app_metrics::health::LOG_PROCESSED.sum_of(&[("error.type", "queue_full")]),
            qf_before + 1.0
        );

        // Entering a span exposes current_traceparent and propagates to internal hosts only.
        collector.configure(false, true, false, 1.0);
        let sub = collector.tee_subscriber(Dispatch::none());
        tracing::subscriber::with_default(sub, || {
            let span = tracing::info_span!(
                "http.server.request",
                "otel.span_kind" = "server",
                "otel.parent_trace_id" = "4bf92f3577b34da6a3ce929d0e0e4736",
                "otel.parent_span_id" = "00f067aa0ba902b7",
                "otel.parent_sampled" = true,
            );
            let _entered = span.entered();
            let tp = traceparent_for_outbound_url("http://app.internal:3002/api/test");
            assert!(tp.as_deref().is_some_and(|v| v
                .starts_with("00-4bf92f3577b34da6a3ce929d0e0e4736-")
                && v.ends_with("-01")));
            assert!(traceparent_for_outbound_url("https://customer.example.org/hook").is_none());
        });
        let spans = collector.drain_spans(10);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].kind, 2);
        assert_eq!(spans[0].trace_id, "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(spans[0].parent_span_id.as_deref(), Some("00f067aa0ba902b7"));
    }
}
