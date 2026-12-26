use super::spans::{innermost, EnteredSpan, OpenSpan, ACTIVE_SPAN_STACK};
use super::*;
use crate::hidden_values::hide_in_field;
use crate::log_level::OPERATOR_NOTICE;
use crate::log_lines::without_credential;
use tracing_core::span::Current;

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
    pub(super) last_reported: Mutex<HashMap<OtlpSignal, Instant>>,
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
    /// OTLP span kind (`1 = INTERNAL`, `2 = SERVER`, `3 = CLIENT`, `4 = PRODUCER`,
    /// `5 = CONSUMER`).
    pub kind: u8,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: String,
    /// End timestamp in Unix nanoseconds.
    pub end_time_unix_nano: String,
    /// Span attributes.
    pub attributes: Vec<(String, OtlpAttributeValue)>,
    /// The spans of other traces it goes back to: for a job, the request that queued it.
    pub links: Vec<TraceParent>,
    /// What happened in it: an exception.
    pub events: Vec<OtlpSpanEvent>,
    /// Span status.
    pub status: OtlpSpanStatus,
}

/// Attributes as OTLP's JSON has them.
fn otlp_attributes(attributes: &[(String, OtlpAttributeValue)]) -> Vec<Value> {
    attributes
        .iter()
        .map(|(key, value)| json!({ "key": key, "value": value.to_otlp_json() }))
        .collect()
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
                "attributes": otlp_attributes(&span.attributes),
                "status": status,
            });
            if let Some(ref parent) = span.parent_span_id {
                obj["parentSpanId"] = Value::String(parent.clone());
            }
            let links = span.links.iter();
            let links: Vec<Value> = links
                .map(|link| json!({ "traceId": link.trace_id, "spanId": link.parent_span_id }))
                .collect();
            if !links.is_empty() {
                obj["links"] = links.into();
            }
            let events = span.events.iter();
            let events: Vec<Value> = events
                .map(|event| {
                    json!({
                        "timeUnixNano": event.time_unix_nano,
                        "name": event.name,
                        "attributes": otlp_attributes(&event.attributes),
                    })
                })
                .collect();
            if !events.is_empty() {
                obj["events"] = events.into();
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

pub(super) const FLAG_EXPORT_LOGS: u8 = 0b001;
pub(super) const FLAG_EXPORT_TRACES: u8 = 0b010;
pub(super) const FLAG_LOGS_INFO_ONLY: u8 = 0b100;
pub(super) const DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS: usize = 16_384;
pub(super) const NOTIFY_BATCH_THRESHOLD: usize = 64;
/// How often at most the log tells of spans that were lost.
const LOST_SPANS_TOLD_EVERY: Duration = Duration::from_secs(10);
pub(super) const OWN_SPAN_ID_BIT: u64 = 1 << 63;

pub(super) fn now_unix_nanos_string() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
        .to_string()
}

pub(super) fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

pub(super) fn next_nonzero_u64(counter: &AtomicU64) -> u64 {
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

pub(super) fn next_trace_id_hex(counter: &AtomicU64) -> String {
    let hi = next_nonzero_u64(counter);
    let lo = next_nonzero_u64(counter);
    format!("{hi:016x}{lo:016x}")
}

pub(super) fn next_span_id_hex(counter: &AtomicU64) -> String {
    let id = next_nonzero_u64(counter);
    format!("{id:016x}")
}

pub(super) fn level_to_otlp_severity(level: Level) -> (u8, &'static str) {
    match level {
        Level::TRACE => (1, "TRACE"),
        Level::DEBUG => (5, "DEBUG"),
        Level::INFO => (9, "INFO"),
        Level::WARN => (13, "WARN"),
        Level::ERROR => (17, "ERROR"),
    }
}

#[derive(Debug, Default)]
pub(super) struct TelemetryQueues {
    pub(super) logs: VecDeque<OtlpLogRecord>,
    pub(super) spans: VecDeque<OtlpSpanRecord>,
    /// The spans there was no room for that the log has not told of yet.
    lost_spans: u64,
    /// When it last told of any.
    lost_spans_told_at: Option<Instant>,
}

impl TelemetryQueues {
    /// The lost spans the log is to tell of at `now`, if any.
    fn lost_spans_to_tell(&mut self, now: Instant) -> Option<u64> {
        let told_lately = self
            .lost_spans_told_at
            .is_some_and(|at| now.saturating_duration_since(at) < LOST_SPANS_TOLD_EVERY);
        if self.lost_spans == 0 || told_lately {
            return None;
        }
        self.lost_spans_told_at = Some(now);
        Some(std::mem::take(&mut self.lost_spans))
    }
}

/// Shared bounded in-memory collector that captures `tracing` logs and spans whenever OTLP
/// log or trace export (env-configured or dynamic self-monitoring) is active.
///
/// When both signals are inactive, event/span capture short-circuits on a single relaxed atomic
/// load without locking or allocating.
#[derive(Debug, Clone)]
pub struct OwnTelemetryCollector {
    pub(super) flags: Arc<AtomicU8>,
    pub(super) trace_sample_ratio_bits: Arc<AtomicU64>,
    pub(super) ingest_trace_sample_ratio_bits: Arc<AtomicU64>,
    traces_sampler: Arc<RwLock<Option<TracesSampler>>>,
    pub(super) max_log_queue_size: Arc<AtomicUsize>,
    pub(super) id_counter: Arc<AtomicU64>,
    pub(super) queues: Arc<Mutex<TelemetryQueues>>,
    pub(super) notify: Arc<Notify>,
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
            traces_sampler: Arc::new(RwLock::new(None)),
            max_log_queue_size: Arc::new(AtomicUsize::new(DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS)),
            id_counter: Arc::new(AtomicU64::new(1)),
            queues: Arc::new(Mutex::new(TelemetryQueues::default())),
            notify: Arc::new(Notify::new()),
        }
    }

    /// Has `sampler` decide which traces are sent, alone, in place of the two shares given to
    /// [`Self::configure_with_ingest_ratio`]; with `None` those decide.
    pub fn set_traces_sampler(&self, sampler: Option<TracesSampler>) {
        *self.traces_sampler.write() = sampler;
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
                queues.lost_spans = queues.lost_spans.saturating_add(1);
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

    /// Drains up to `max` buffered spans in FIFO order, for whoever sends them. The log tells here
    /// how many were lost, as nothing else explains the holes in their traces.
    pub fn drain_spans(&self, max: usize) -> Vec<OtlpSpanRecord> {
        let (spans, lost) = {
            let mut queues = self.queues.lock();
            let take = queues.spans.len().min(max);
            let spans: Vec<OtlpSpanRecord> = queues.spans.drain(..take).collect();
            (spans, queues.lost_spans_to_tell(Instant::now()))
        };
        if let Some(lost) = lost {
            tracing::warn!(
                target: OWN_TELEMETRY_INTERNAL_TARGET,
                "OneUptime lost {lost} of its own spans: more ended than it could send, and no \
                 more than {DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS} wait. Their traces are missing \
                 those spans. Send a smaller share of the traces ({TRACES_SAMPLE_RATIO_SETTING}), \
                 or find out why they are taken so slowly."
            );
        }
        spans
    }

    /// Number of currently buffered log records.
    pub fn pending_logs(&self) -> usize {
        self.queues.lock().logs.len()
    }

    /// Number of currently buffered spans.
    pub fn pending_spans(&self) -> usize {
        self.queues.lock().spans.len()
    }

    pub(super) fn trace_sample_ratio(&self, is_ingest: bool) -> f64 {
        let bits = if is_ingest {
            self.ingest_trace_sample_ratio_bits.load(Ordering::Relaxed)
        } else {
            self.trace_sample_ratio_bits.load(Ordering::Relaxed)
        };
        f64::from_bits(bits)
    }
}

pub(super) fn is_noisy_library_span_target(target: &str) -> bool {
    target.starts_with("h2")
        || target.starts_with("hyper")
        || target.starts_with("rustls")
        || target.starts_with("mio")
        || target.starts_with("want")
        || target.starts_with("tokio_tungstenite")
        || target.starts_with("tungstenite")
        || target.starts_with("fred")
}

/// A span of `inner`'s that is open while traces are sent.
#[derive(Debug)]
pub(super) struct ActiveSpanEntry {
    pub(super) inner_id: Id,
    pub(super) ref_count: usize,
    pub(super) metadata: &'static Metadata<'static>,
    pub(super) span: Arc<OpenSpan>,
}

/// The field that has a span sent whatever share of the traces is, with what it holds.
const ALWAYS_KEPT: &str = "otel.always_kept";

/// What the fields of a new span say of the span, and what they say of its work.
#[derive(Default)]
struct AskedSpan {
    remote_trace_id: Option<String>,
    remote_span_id: Option<String>,
    is_remote_kept: Option<bool>,
    link: Option<TraceParent>,
    is_ingest: bool,
    /// Whether it is sent whatever share of the traces is.
    is_always_kept: bool,
    kind: u8,
    name: Option<String>,
    attributes: Vec<(String, OtlpAttributeValue)>,
}

impl AskedSpan {
    fn read(attrs: &Attributes<'_>) -> Self {
        let mut visitor = FieldCollectorVisitor::default();
        attrs.record(&mut visitor);
        let mut asked = Self {
            kind: 1,
            attributes: Vec::with_capacity(visitor.attributes.len() + 1),
            ..Self::default()
        };
        for (key, value) in visitor.attributes {
            if !key.starts_with("otel.") {
                asked.attributes.push((key, value));
                continue;
            }
            let said = value.to_string();
            match key.as_str() {
                "otel.parent_trace_id" if is_valid_nonzero_hex(&said, 32) => {
                    asked.remote_trace_id = Some(said.to_ascii_lowercase());
                }
                "otel.parent_span_id" if is_valid_nonzero_hex(&said, 16) => {
                    asked.remote_span_id = Some(said.to_ascii_lowercase());
                }
                "otel.parent_sampled" => asked.is_remote_kept = Some(said == "true"),
                "otel.link" => asked.link = parse_traceparent(&said),
                "otel.is_ingest" => asked.is_ingest = said == "true",
                ALWAYS_KEPT => asked.is_always_kept = said == "true",
                "otel.span_kind" => {
                    asked.kind = match said.as_str() {
                        "server" => 2,
                        "client" => 3,
                        "producer" => 4,
                        "consumer" => 5,
                        _ => 1,
                    };
                }
                "otel.name" if !said.is_empty() => asked.name = Some(said),
                _ => asked.attributes.push((key, value)),
            }
        }
        asked
    }
}

/// `tracing::Subscriber` that tees all events and spans to `inner` while recording OTLP logs
/// and traces into an [`OwnTelemetryCollector`] whenever export is active.
#[derive(Debug, Clone)]
pub struct OwnTelemetryTeeSubscriber {
    pub(super) inner: Dispatch,
    pub(super) collector: OwnTelemetryCollector,
    pub(super) filter_events_by_inner: bool,
    pub(super) next_span_id: Arc<AtomicU64>,
    pub(super) active_spans: Arc<Mutex<HashMap<u64, ActiveSpanEntry>>>,
}

impl OwnTelemetryTeeSubscriber {
    pub(super) fn resolve_inner_id(&self, id: &Id) -> Id {
        let raw = id.into_u64();
        if (raw & OWN_SPAN_ID_BIT) == 0 {
            return id.clone();
        }
        self.active_spans
            .lock()
            .get(&raw)
            .map_or_else(|| id.clone(), |entry| entry.inner_id.clone())
    }

    /// Notes `attributes` in a span that is open, and sends it when they say that it ended.
    fn note_in(&self, open: &OpenSpan, attributes: Vec<(String, OtlpAttributeValue)>) {
        let mut slot = open.record.lock();
        let mut has_ended = false;
        for (key, value) in attributes {
            let Some(record) = slot.as_mut() else {
                return;
            };
            match key.as_str() {
                "otel.ended" => has_ended = true,
                "otel.name" => {
                    let name = value.to_string();
                    if !name.is_empty() {
                        record.name = name;
                    }
                }
                // Without a text it did not fail, whatever it logged on the way.
                "otel.status_error" => {
                    let error = value.to_string();
                    record.status = if error.is_empty() {
                        OtlpSpanStatus::Unset
                    } else {
                        OtlpSpanStatus::Error(error)
                    };
                }
                _ => record.set(key, value),
            }
        }
        if has_ended {
            let record = slot.take();
            drop(slot);
            self.send(record);
        }
    }

    /// Sends the record of a span that ends now.
    fn send(&self, record: Option<OtlpSpanRecord>) {
        if let Some(mut record) = record.filter(|_| self.collector.traces_enabled()) {
            record.end_time_unix_nano = now_unix_nanos_string();
            self.collector.push_span(record);
        }
    }

    /// The trace of a span that is asked for, its parent, and whether it is kept: always, when it
    /// asks for that; as the span that is open here is; as the caller's, whose share is kept too;
    /// as the one it goes back to; or by the share of traces that is sent. A sampler of
    /// OpenTelemetry's settings decides alone, but for a span within another one.
    fn trace_of(
        &self,
        asked: &mut AskedSpan,
        parent: Option<Arc<OpenSpan>>,
    ) -> (String, Option<String>, bool) {
        let sampler = *self.collector.traces_sampler.read();
        let (trace_id, parent, is_kept) = self.sampled_trace_of(asked, parent, sampler);
        let is_kept = is_kept || (asked.is_always_kept && sampler.is_none());
        (trace_id, parent, is_kept)
    }

    fn sampled_trace_of(
        &self,
        asked: &mut AskedSpan,
        parent: Option<Arc<OpenSpan>>,
        sampler: Option<TracesSampler>,
    ) -> (String, Option<String>, bool) {
        if let Some(open) = parent {
            let trace_id = open.trace_id.clone();
            return (trace_id, Some(open.span_id.clone()), open.is_kept);
        }
        let ratio = self.collector.trace_sample_ratio(asked.is_ingest);
        if let Some(trace_id) = asked.remote_trace_id.take() {
            let is_callers_kept = asked.is_remote_kept != Some(false);
            let is_kept = match sampler {
                Some(sampler) => sampler.sends(&trace_id, Some(is_callers_kept)),
                // Honor remote sampled decision AND deterministic ratio (TraceSampling.ts).
                None => is_callers_kept && is_trace_id_under_ratio(&trace_id, ratio),
            };
            return (trace_id, asked.remote_span_id.take(), is_kept);
        }
        let trace_id = next_trace_id_hex(&self.collector.id_counter);
        let is_kept = match (sampler, &asked.link) {
            (Some(sampler), _) => sampler.sends(&trace_id, None),
            (None, Some(link)) => link.sampled,
            (None, None) => is_trace_id_under_ratio(&trace_id, ratio),
        };
        (trace_id, None, is_kept)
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
        let parent = if attrs.is_root() { None } else { innermost() };
        let is_always_kept = || attrs.metadata().fields().field(ALWAYS_KEPT).is_some();
        let span = match parent {
            // Nothing of a trace that is not kept is noted: the mark is enough.
            Some(open) if !open.is_kept && !is_always_kept() => open,
            parent => {
                let mut asked = AskedSpan::read(attrs);
                let (trace_id, parent_span_id, is_kept) = self.trace_of(&mut asked, parent);
                let span_id = next_span_id_hex(&self.collector.id_counter);
                let record = is_kept.then(|| {
                    let mut attributes = asked.attributes;
                    attributes.push(("code.namespace".to_string(), target.into()));
                    let name = attrs.metadata().name();
                    OtlpSpanRecord {
                        trace_id: trace_id.clone(),
                        span_id: span_id.clone(),
                        parent_span_id,
                        name: asked.name.unwrap_or_else(|| name.to_string()),
                        kind: asked.kind,
                        start_time_unix_nano: now_unix_nanos_string(),
                        end_time_unix_nano: String::new(),
                        attributes,
                        links: asked.link.into_iter().collect(),
                        events: Vec::new(),
                        status: OtlpSpanStatus::Unset,
                    }
                });
                Arc::new(OpenSpan {
                    trace_id,
                    span_id,
                    is_kept,
                    record: Mutex::new(record),
                })
            }
        };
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
                metadata: attrs.metadata(),
                span,
            },
        );
        our_id
    }

    fn record(&self, span: &Id, values: &Record<'_>) {
        let raw = span.into_u64();
        let open = {
            let guard = self.active_spans.lock();
            guard
                .get(&raw)
                .map(|entry| (entry.inner_id.clone(), Arc::clone(&entry.span)))
        };
        let Some((inner_id, open)) = open else {
            return self.inner.record(span, values);
        };
        if open.is_kept {
            let mut visitor = FieldCollectorVisitor::default();
            values.record(&mut visitor);
            self.note_in(&open, visitor.attributes);
        }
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
            let open = innermost().filter(|open| open.is_kept);
            let record_log = self.collector.accepts_log_level(level);
            let mark_span_error = level == Level::ERROR && open.is_some();
            if record_log || mark_span_error {
                let mut visitor = FieldCollectorVisitor {
                    of_a_line: true,
                    ..Default::default()
                };
                event.record(&mut visitor);
                let body = visitor.render_body(target);
                if let Some(open) = open.as_ref().filter(|_| mark_span_error) {
                    if let Some(record) = open.record.lock().as_mut() {
                        record.status = OtlpSpanStatus::Error(body.clone());
                    }
                }
                if record_log && !body.is_empty() {
                    let (severity_number, severity_text) = level_to_otlp_severity(level);
                    let attributes = visitor.attributes.into_iter();
                    let mut attributes: Vec<(String, String)> = attributes
                        .map(|(key, value)| (key, value.to_string()))
                        .collect();
                    attributes.push(("log.target".to_string(), target.to_string()));
                    self.collector.push_log(OtlpLogRecord {
                        time_unix_nano: now_unix_nanos_string(),
                        severity_number,
                        severity_text,
                        body,
                        attributes,
                        trace_id: open.as_ref().map(|open| open.trace_id.clone()),
                        span_id: open.as_ref().map(|open| open.span_id.clone()),
                    });
                }
            }
        }
        if inner_enabled {
            self.inner.event(event);
        }
    }

    /// The innermost span this thread is in: what goes on in a task of its own
    /// (`in_current_span`) stays in it.
    fn current_span(&self) -> Current {
        let entered = ACTIVE_SPAN_STACK.with(|stack| {
            let stack = stack.borrow();
            stack
                .last()
                .map(|entered| (entered.our_id, entered.metadata))
        });
        match entered {
            Some((our_id, metadata)) => Current::new(Id::from_u64(our_id), metadata),
            None => self.inner.current_span(),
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
                        EnteredSpan {
                            our_id: raw,
                            metadata: entry.metadata,
                            span: Arc::clone(&entry.span),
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
                    let record = done.span.record.lock().take();
                    self.send(record);
                    return true;
                }
                return inner_closed;
            }
        }
        self.inner.try_close(id)
    }
}

#[derive(Default)]
pub(super) struct FieldCollectorVisitor {
    pub(super) message: Option<String>,
    pub(super) attributes: Vec<(String, OtlpAttributeValue)>,
    /// Whether they are a log line's, in which no credential stands.
    of_a_line: bool,
}

impl FieldCollectorVisitor {
    pub(super) fn render_body(&self, target: &str) -> String {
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

    fn add(&mut self, field: &Field, value: Value) {
        if self.of_a_line && field.name() == OPERATOR_NOTICE {
            return;
        }
        let value = if self.of_a_line {
            without_credential(field.name(), value)
        } else {
            hide_in_field(value)
        };
        let value = OtlpAttributeValue::from(value);
        if field.name() == "message" {
            self.message = Some(value.to_string());
        } else {
            self.attributes.push((field.name().to_string(), value));
        }
    }
}

impl Visit for FieldCollectorVisitor {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.add(field, value.into());
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.add(field, value.into());
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.add(field, value.into());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.add(field, value.into());
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        // Not finite, it is no number of JSON's.
        let number = Number::from_f64(value).map(Value::Number);
        self.add(field, number.unwrap_or_else(|| value.to_string().into()));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.add(field, format!("{value:?}").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::own_telemetry::{
        describe_serve_failure, is_trace_id_under_ratio, is_trace_propagation_host, list_words,
        normalize_propagation_host, notify_self_monitoring_changed, parse_traceparent,
        read_bounded_usize, read_k8s_service_account_namespace, read_otlp_headers,
        read_trace_sample_ratio, service_resource_attributes, DeltaTemporality, LogExportLimits,
        OtlpResourceAttribute, OtlpSignal, UnreadableHeader,
    };
    use crate::testing::PrintedLog;
    use std::io::ErrorKind;
    use tracing_subscriber::layer::SubscriberExt;
    use tracing_subscriber::Layer as _;

    #[test]
    fn own_telemetry_helpers_cover_limits_ratios_headers_and_resources() {
        let limits = LogExportLimits::default();
        assert_eq!(limits.max_queue_size, 16_384);
        assert_eq!(read_bounded_usize(None, 5, 1, 10), 5);
        assert_eq!(read_bounded_usize(Some("nan"), 5, 1, 10), 5);
        assert_eq!(read_bounded_usize(Some("-1"), 5, 1, 10), 5);

        assert_eq!(read_trace_sample_ratio(None, 0.25), 0.25);
        assert_eq!(read_trace_sample_ratio(Some("1.5"), 0.25), 1.0);
        assert_eq!(read_trace_sample_ratio(Some("bad"), 0.25), 0.25);

        assert!(
            parse_traceparent("00-0123456789abcdef0123456789abcdef-0123456789abcdef-01-extra")
                .is_none()
        );
        assert!(
            parse_traceparent("00-0123456789abcdef0123456789abcdef-0123456789abcdef-zz").is_none()
        );
        assert!(!is_trace_id_under_ratio("not-hex", 0.5));

        assert_eq!(normalize_propagation_host("   "), None);
        assert_eq!(
            normalize_propagation_host("[::1]:4318").as_deref(),
            Some("::1")
        );
        assert!(!is_trace_propagation_host(""));

        notify_self_monitoring_changed();

        let bad_hdr = read_otlp_headers(Some("x-test=bad\nvalue"));
        assert!(bad_hdr
            .unreadable
            .iter()
            .any(|(_, why)| *why == UnreadableHeader::ValueNotAllowed));
        assert!(crate::own_telemetry::describe_unreadable_otlp_headers(&bad_hdr).is_some());

        assert!(describe_serve_failure(
            9090,
            &std::io::Error::new(ErrorKind::PermissionDenied, "denied")
        )
        .contains("not allowed"));
        assert!(
            describe_serve_failure(9090, &std::io::Error::other("boom")).contains("cannot listen")
        );

        assert_eq!(OtlpSignal::Metrics.path_suffix(), "/v1/metrics");
        assert_eq!(OtlpSignal::Logs.path_suffix(), "/v1/logs");
        assert_eq!(list_words(&[], "and"), "");

        // Numeric count in DeltaTemporality.
        let mut delta = DeltaTemporality::default();
        let metrics = vec![json!({
            "name": "m",
            "histogram": {
                "aggregationTemporality": 2,
                "dataPoints": [{
                    "attributes": [],
                    "count": 5,
                    "sum": 10.0,
                    "bucketCounts": ["5"],
                    "explicitBounds": []
                }]
            }
        })];
        let out = delta.deltas(metrics, "100");
        assert_eq!(out.len(), 1);

        // K8s & non-k8s resource attributes.
        let k8s_env = |key: &str| -> Option<String> {
            match key {
                "KUBERNETES_SERVICE_HOST" => Some("10.0.0.1".to_string()),
                "POD_NAME" => Some("pod-1".to_string()),
                "POD_NAMESPACE" => Some("ns-1".to_string()),
                "NODE_NAME" => Some("node-1".to_string()),
                "POD_UID" => Some("uid-1".to_string()),
                "K8S_DEPLOYMENT_NAME" => Some("dep-1".to_string()),
                "K8S_CLUSTER_NAME" => Some("cluster-1".to_string()),
                _ => None,
            }
        };
        let no_sa = || None;
        let k8s_attrs = service_resource_attributes(
            "svc",
            "1.0.0",
            Some("prod"),
            "host-ignored",
            &k8s_env,
            &no_sa,
        );
        assert!(k8s_attrs.iter().any(|a| a.key == "k8s.pod.name"));
        assert!(k8s_attrs.iter().any(|a| a.key == "k8s.cluster.name"));
        let empty_env = |_: &str| None;
        let non_k8s =
            service_resource_attributes("svc", "1.0.0", None, "box-1", &empty_env, &no_sa);
        assert!(non_k8s.iter().any(|a| a.key == "host.name"));
        let _ = read_k8s_service_account_namespace();
    }

    #[test]
    fn a_line_for_the_operator_is_sent_without_its_mark() -> Result<(), Box<dyn std::error::Error>>
    {
        let collector = OwnTelemetryCollector::new();
        collector.configure_with_ingest_ratio(true, true, false, 1.0, 1.0);
        let (_switch, filter) = crate::log_level::filter_of_lines("error");
        let printed = tracing_subscriber::fmt::layer().with_writer(std::io::sink);
        let inner = tracing_subscriber::Registry::default().with(printed.with_filter(filter));
        let tee = collector.tee_subscriber_filtering_events_by_inner(inner.into());
        tracing::subscriber::with_default(tee, || {
            tracing::info!(calls = 1, "all is well");
            tracing::info!(operator_notice = true, calls = 2, "calls were refused");
        });
        let sent = collector.drain_logs(10);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].body, "calls were refused");
        let named: Vec<&str> = sent[0]
            .attributes
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(named, ["calls", "log.target"]);
        Ok(())
    }

    /// When more spans end than wait, the log says how many were lost: their traces have holes
    /// that nothing else explains (#19306).
    #[test]
    fn the_log_says_how_many_of_its_own_spans_were_lost() {
        let collector = OwnTelemetryCollector::new();
        let span = OtlpSpanRecord {
            trace_id: "1".repeat(32),
            span_id: "2".repeat(16),
            parent_span_id: None,
            name: "s".to_string(),
            kind: 1,
            start_time_unix_nano: "1".to_string(),
            end_time_unix_nano: "2".to_string(),
            attributes: Vec::new(),
            links: Vec::new(),
            events: Vec::new(),
            status: OtlpSpanStatus::Unset,
        };
        for _ in 0..DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS + 3 {
            collector.push_span(span.clone());
        }
        let printed = PrintedLog::default();
        let listening = printed.listen(None);
        let sent = collector.drain_spans(DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS + 3);
        assert_eq!(sent.len(), DEFAULT_MAX_QUEUED_TELEMETRY_RECORDS);
        assert!(collector.drain_spans(1).is_empty());
        drop(listening);
        let said = printed.lines();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("OneUptime lost 3 of its own spans"),
            "{said:?}"
        );
    }

    #[test]
    fn the_log_tells_of_lost_spans_at_most_every_ten_seconds() {
        let mut queues = TelemetryQueues::default();
        let start = Instant::now();
        assert_eq!(queues.lost_spans_to_tell(start), None);
        queues.lost_spans = 3;
        assert_eq!(queues.lost_spans_to_tell(start), Some(3));
        queues.lost_spans = 2;
        let sooner = start + Duration::from_secs(9);
        assert_eq!(queues.lost_spans_to_tell(sooner), None);
        let later = start + Duration::from_secs(10);
        assert_eq!(queues.lost_spans_to_tell(later), Some(2));
    }

    #[test]
    fn the_lines_it_sends_hold_no_credential() -> Result<(), Box<dyn std::error::Error>> {
        let collector = OwnTelemetryCollector::new();
        collector.configure_with_ingest_ratio(true, true, false, 1.0, 1.0);
        let tee = collector.tee_subscriber(tracing_subscriber::Registry::default().into());
        tracing::subscriber::with_default(tee, || {
            // A span keeps what it was given.
            let _span = tracing::info_span!("chat", cache_read_tokens = 7).entered();
            tracing::error!(
                api_key = "k-93bb",
                code = 493_817,
                tried = 3,
                "https://hooks.example.com/in?token=s3cr3t did not answer"
            );
        });
        let said = "https://hooks.example.com/in?token=[REDACTED] did not answer";
        let line = collector.drain_logs(1).pop().ok_or("no line")?;
        assert_eq!(line.body, said);
        let named = |name: &str| {
            let named = line.attributes.iter().find(|(key, _)| key == name);
            named.map(|(_, value)| value.as_str())
        };
        assert_eq!(named("api_key"), Some("[REDACTED]"));
        assert_eq!(named("code"), Some("[REDACTED]"));
        assert_eq!(named("tried"), Some("3"));

        let span = collector.drain_spans(1).pop().ok_or("no span")?;
        assert_eq!(span.status, OtlpSpanStatus::Error(said.to_string()));
        let counted = ("cache_read_tokens".to_string(), OtlpAttributeValue::Int(7));
        assert!(span.attributes.contains(&counted));
        Ok(())
    }

    #[test]
    fn collector_export_logger_metrics_request_and_tee_subscriber_paths() {
        let logger = SelfMonitoringFailureReporter::default();
        let empty_msg = logger.record(OtlpSignal::Logs, "   ");
        assert!(empty_msg
            .as_deref()
            .unwrap_or("")
            .contains("no reason given"));
        let long_reason = "x".repeat(260);
        let long_msg = logger.record_at(
            OtlpSignal::Metrics,
            &long_reason,
            Instant::now() + Duration::from_secs(120),
        );
        assert!(long_msg.as_deref().unwrap_or("").contains("..."));

        let res = vec![OtlpResourceAttribute::string("service.name", "svc")];
        let mut delta = DeltaTemporality::default();
        let with_delta = otlp_metrics_request_with_attributes(
            &res,
            "scope",
            Some("1.0.0"),
            Vec::new(),
            Some(&mut delta),
            SystemTime::UNIX_EPOCH,
        );
        assert_eq!(
            with_delta["resourceMetrics"][0]["scopeMetrics"][0]["scope"]["version"],
            "1.0.0"
        );
        let without_delta = otlp_metrics_request_with_attributes(
            &res,
            "scope",
            None,
            Vec::new(),
            None,
            SystemTime::UNIX_EPOCH,
        );
        assert!(without_delta["resourceMetrics"].is_array());

        // Collector default, capacity, flags, notify, noisy targets, TeeSubscriber.
        let collector = Arc::new(OwnTelemetryCollector::default());
        assert!(collector.log_queue_capacity() > 0);
        assert!(!collector.logs_info_only());
        let _notify = collector.notify_handle();

        for noisy in [
            "h2::codec",
            "hyper::proto",
            "rustls::conn",
            "mio::poll",
            "want",
            "tokio_tungstenite",
            "tungstenite",
            "fred::router",
        ] {
            assert!(is_noisy_library_span_target(noisy), "{noisy}");
        }
        assert!(!is_noisy_library_span_target("ou_runtime"));

        collector.configure_with_ingest_ratio(true, true, false, 1.0, 1.0);
        assert!(!collector.logs_info_only());

        let inner = tracing_subscriber::Registry::default();
        let tee = collector.tee_subscriber(inner.into());
        tracing::subscriber::with_default(tee, || {
            for kind in ["client", "producer", "consumer", "internal"] {
                let s = tracing::info_span!(
                    "op",
                    otel.kind = kind,
                    otel.status_error = tracing::field::Empty,
                    k = "v1"
                );
                let _enter = s.enter();
                s.record("otel.status_error", "boom");
                s.record("k", "v2");
                let child = tracing::info_span!("child");
                child.follows_from(&s);
            }
            // Noisy target span skipped under filtered tee.
            let _noisy = tracing::info_span!(target: "hyper::client", "req");
            // Events with f64 / debug fields and without explicit message.
            tracing::trace!(ratio = 0.5_f64, "trace line");
            tracing::debug!(flag = true, "debug line");
            tracing::warn!(count = 3_u64);
            tracing::error!(target: "plain_target", detail = ?vec![1, 2]);
        });

        let drained_spans = collector.drain_spans(100);
        assert!(!drained_spans.is_empty());
        let drained_logs = collector.drain_logs(100);
        assert!(!drained_logs.is_empty());

        // Traces disabled path, non-owned span cloning, and ingest ratio.
        assert!((collector.trace_sample_ratio(true) - 1.0).abs() < f64::EPSILON);

        // Filtered inner subscriber (rejecting everything) exercises TeeSubscriber::enabled/register_callsite fallback branches.
        collector.configure(true, true, false, 1.0);
        let silent_inner = tracing_subscriber::Registry::default()
            .with(tracing_subscriber::filter::LevelFilter::OFF);
        let tee_silent = collector.tee_subscriber(silent_inner.into());
        tracing::subscriber::with_default(tee_silent, || {
            let _noisy = tracing::info_span!(target: "hyper::client", "req");
            let _ok = tracing::info_span!(target: "ou_runtime::test", "work");
            tracing::info!(target: "ou_runtime::test", "filtered event");
        });

        collector.configure(false, false, true, 0.0);
        assert!(collector.logs_info_only());
        let tee_off = collector.tee_subscriber(tracing_subscriber::Registry::default().into());
        tracing::subscriber::with_default(tee_off, || {
            let s = tracing::info_span!("untraced");
            let cloned = s.clone();
            drop(cloned);
        });
    }
}
