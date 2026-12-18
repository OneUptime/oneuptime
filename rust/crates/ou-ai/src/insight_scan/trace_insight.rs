//! Problems in a service's traces worth telling someone about (Node's `Utils/Traces/TraceInsight`):
//! the gates the Traces product's detector files its insights by ([`super::traces`]), what each
//! finding is called, how severe it is and the evidence a person reads on it. Three kinds:
//!
//! - Slow operation (`TraceSlowOperation`): an operation of a service - its spans of one name -
//!   whose requests over the last hour are slow (a p99 of a second or more, over 20 or more
//!   spans), and whose slowest request repeats a known pattern that costs it real time: the same
//!   call made again and again, calls made one after another that could run together, or one
//!   call that takes most of the request. "Costs real time" is the rule the trace page's "Fix
//!   performance with AI" follows ([`findings_worth_fixing`]), so the finding names exactly what
//!   the button would offer to fix. Only patterns in the service's own spans count: a slow
//!   callee is the callee's finding, read in its own look.
//! - Failing operation (`TraceFailingOperation`): an operation 20 or more of whose spans failed
//!   (an error status) over the last hour, 5% or more of them, and whose failures say why - the
//!   exception or the error message the most recent ones recorded. Failures that only record
//!   OneUptime's own "fault" events are expected (a refused sign-in) and are not filed.
//! - Missing tracing (`TraceMissingTracing`): what a trace lacks to say why - a service whose
//!   500 or more spans of the hour were each the only span of its trace (`NoChildSpans`); a slow
//!   operation whose slowest request spent 60% or more of its time (and half a second or more)
//!   in one span's own work, with no span under it to say where, when no known pattern explains
//!   the time (`UntracedTime`); a failing operation whose most recent failures recorded neither
//!   an error message nor an exception (`SilentFailures`).
//!
//! One operation is one finding: failing first (a failure costs a user more than a wait), then
//! slow. A finding's fingerprint is its kind, service and operation (its name with ids and
//! numbers collapsed, [`normalize_span_name`]), so the same problem is one insight, refreshed
//! while it lasts. Pure: the detector and the tests read it alike.

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_telemetry::inventory::js::{js_number_to_string, js_number_value};
use serde_json::{json, Map, Value};

use super::exception_text::{format_count, join_lines, line, plain};
use super::{
    SEVERITY_HIGH, SEVERITY_LOW, SEVERITY_MEDIUM, TRACE_FAILING_OPERATION, TRACE_MISSING_TRACING,
    TRACE_SLOW_OPERATION,
};
use crate::code_fix::fix_performance::findings_worth_fixing;
use crate::code_fix::span_tree::{
    analyze_trace, normalize_span_name, AnalyzableSpan, PerformanceFinding, PerformanceFindingType,
    DOMINANT_SPAN_MIN_FRACTION,
};

/// The window each look reads: the last hour, as the Traces explorer opens on.
pub const TRACE_INSIGHT_WINDOW_MINUTES: i64 = 60;
/// The fewest spans of a service in the hour for it to be read at all.
pub const TRACE_INSIGHT_MIN_SERVICE_SPANS: f64 = 100.0;
/// Slow: a p99 of at least a second, for the service and for the operation.
pub const TRACE_INSIGHT_SLOW_P99_MS: f64 = 1000.0;
/// The fewest spans an operation needs in the hour for its p99 to mean something.
pub const TRACE_INSIGHT_MIN_OPERATION_SPANS: f64 = 20.0;
/// Failing: at least this many failed spans in the hour.
pub const TRACE_INSIGHT_MIN_FAILED_SPANS: f64 = 20.0;
/// Failing: at least this share of them, in percent.
pub const TRACE_INSIGHT_MIN_FAILED_PERCENT: f64 = 5.0;
/// `NoChildSpans`: the fewest spans of the hour, each its trace's only one.
pub const TRACE_INSIGHT_MIN_NO_CHILD_SPANS: f64 = 500.0;
/// `UntracedTime`: the least time one span's own work must take in a slow request.
pub const TRACE_INSIGHT_MIN_UNTRACED_MS: f64 = 500.0;
/// `UntracedTime`: its least share of the request - the dominant-span rule.
pub const TRACE_INSIGHT_MIN_UNTRACED_PERCENT: f64 = DOMINANT_SPAN_MIN_FRACTION * 100.0;
/// The slow services read on each look.
pub const TRACE_INSIGHT_MAX_SLOW_SERVICES: usize = 3;
/// The failing services read on each look.
pub const TRACE_INSIGHT_MAX_FAILING_SERVICES: usize = 3;
/// The services with only root spans read on each look.
pub const TRACE_INSIGHT_MAX_NO_CHILD_SPAN_SERVICES: usize = 3;
/// The operations of a service read closely on each look, of each kind.
pub const TRACE_INSIGHT_OPERATIONS_PER_SERVICE: usize = 2;
/// The findings kept of each service.
pub const TRACE_INSIGHT_MAX_FINDINGS_PER_SERVICE: usize = 2;
/// The rows of a service's operations table each drill reads.
pub const TRACE_INSIGHT_OPERATION_ROWS: u32 = 10;
/// The most recent failed spans of an operation its failures are read from.
pub const TRACE_INSIGHT_FAILED_SAMPLE_SIZE: u32 = 5;
/// The patterns of a slow request kept on the finding, the costliest first.
pub const TRACE_INSIGHT_MAX_FINDINGS_KEPT: usize = 5;
/// The busiest operations a `NoChildSpans` finding names.
pub const TRACE_INSIGHT_TOP_OPERATIONS: usize = 5;
/// A slow finding whose pattern costs this share of the request is High.
pub const TRACE_INSIGHT_HIGH_PERCENT_OF_REQUEST: f64 = 50.0;
/// A slow finding with this p99 is High.
pub const TRACE_INSIGHT_HIGH_P99_MS: f64 = 5000.0;
/// A failing finding with this share failed is High.
pub const TRACE_INSIGHT_HIGH_FAILED_PERCENT: f64 = 25.0;
/// A failing finding with this many failures is High.
pub const TRACE_INSIGHT_HIGH_FAILED_SPANS: f64 = 1000.0;
/// How much of a stack trace a failing finding keeps, in lines.
pub const TRACE_INSIGHT_STACK_TRACE_LINES: usize = 20;
/// What a slow finding's fingerprint starts with.
pub const TRACE_INSIGHT_SLOW_FINGERPRINT_PREFIX: &str = "trace-slow";
/// What a failing finding's fingerprint starts with.
pub const TRACE_INSIGHT_FAILING_FINGERPRINT_PREFIX: &str = "trace-failing";
/// What a missing-tracing finding's fingerprint starts with.
pub const TRACE_INSIGHT_MISSING_TRACING_FINGERPRINT_PREFIX: &str = "trace-missing-tracing";

/// What a finding is (`TraceInsightKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraceInsightKind {
    /// A slow operation.
    Slow,
    /// A failing operation.
    Failing,
    /// Tracing that cannot say why.
    MissingTracing,
}

impl TraceInsightKind {
    /// As the evidence keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Slow => "Slow",
            Self::Failing => "Failing",
            Self::MissingTracing => "MissingTracing",
        }
    }

    /// The kind the evidence names (`isTraceInsightKind`).
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "Slow" => Some(Self::Slow),
            "Failing" => Some(Self::Failing),
            "MissingTracing" => Some(Self::MissingTracing),
            _ => None,
        }
    }

    /// The insight type it is filed as (`TRACE_INSIGHT_TYPE_BY_KIND`).
    pub const fn insight_type(self) -> &'static str {
        match self {
            Self::Slow => TRACE_SLOW_OPERATION,
            Self::Failing => TRACE_FAILING_OPERATION,
            Self::MissingTracing => TRACE_MISSING_TRACING,
        }
    }
}

/// What a trace lacks, for a missing-tracing finding (`TraceTracingGap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TraceTracingGap {
    /// Every span of the service is its trace's only one.
    NoChildSpans,
    /// Most of a slow request's time has no span under it.
    UntracedTime,
    /// Failures that record no message and no exception.
    SilentFailures,
}

impl TraceTracingGap {
    /// As the evidence keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoChildSpans => "NoChildSpans",
            Self::UntracedTime => "UntracedTime",
            Self::SilentFailures => "SilentFailures",
        }
    }

    /// The gap the evidence names (`isTraceTracingGap`).
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "NoChildSpans" => Some(Self::NoChildSpans),
            "UntracedTime" => Some(Self::UntracedTime),
            "SilentFailures" => Some(Self::SilentFailures),
            _ => None,
        }
    }
}

fn is_finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

/// A JavaScript number's truthiness: neither 0 nor `NaN`.
fn is_truthy(value: Option<f64>) -> Option<f64> {
    value.filter(|value| *value != 0.0 && !value.is_nan())
}

fn read_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// JavaScript's `Math.round`: halves up.
fn js_round(value: f64) -> f64 {
    let rounded = value.round();
    if value < 0.0 && (rounded - value).abs() == 0.5 {
        rounded + 1.0
    } else {
        rounded
    }
}

/// The hour a look reads (`TraceInsightWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceInsightWindow {
    /// An hour before the scan.
    pub start: DateTime<Utc>,
    /// The scan's clock.
    pub end: DateTime<Utc>,
}

impl TraceInsightWindow {
    /// Its start, as the evidence keeps it (`toISOString`).
    pub fn start_iso(&self) -> String {
        self.start.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    /// Its end, as the evidence keeps it.
    pub fn end_iso(&self) -> String {
        self.end.to_rfc3339_opts(SecondsFormat::Millis, true)
    }
}

/// The hour a look reads (`getTraceInsightWindow`).
pub fn trace_insight_window(now: DateTime<Utc>) -> TraceInsightWindow {
    TraceInsightWindow {
        start: now - ChronoDuration::minutes(TRACE_INSIGHT_WINDOW_MINUTES),
        end: now,
    }
}

/// Stage one: a service's span counts and p99 over the hour, from the span table's two
/// per-minute aggregates (`TraceServiceReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceServiceReading {
    /// The service, lower-cased.
    pub service_id: String,
    /// Its spans.
    pub span_count: f64,
    /// Those with an error status.
    pub failed_span_count: f64,
    /// Those that are their trace's root.
    pub root_span_count: f64,
    /// Its p99, in milliseconds; 0 when the latency aggregate did not list it.
    pub p99_ms: f64,
}

/// `a` after `b` by weight, larger first; `NaN` ties, as `weight(b) - weight(a) || ...` reads.
fn larger_first(a: f64, b: f64) -> std::cmp::Ordering {
    b.partial_cmp(&a).unwrap_or(std::cmp::Ordering::Equal)
}

/// Ties fall to volume, then to the id: the same order every look (`byWeightThenId`).
fn pick_services(
    readings: &[TraceServiceReading],
    excluded: &HashSet<String>,
    keep: impl Fn(&TraceServiceReading) -> bool,
    weight: impl Fn(&TraceServiceReading) -> f64,
    max: usize,
) -> Vec<String> {
    let mut picked: Vec<&TraceServiceReading> = readings
        .iter()
        .filter(|reading| {
            let id = read_id(&reading.service_id);
            !id.is_empty() && !excluded.contains(&id)
        })
        .filter(|reading| keep(reading))
        .collect();
    picked.sort_by(|a, b| {
        larger_first(weight(a), weight(b))
            .then_with(|| larger_first(a.span_count, b.span_count))
            .then_with(|| read_id(&a.service_id).cmp(&read_id(&b.service_id)))
    });
    picked
        .into_iter()
        .take(max)
        .map(|reading| read_id(&reading.service_id))
        .collect()
}

/// The slow services, slowest first (`pickSlowServices`).
pub fn pick_slow_services(
    readings: &[TraceServiceReading],
    excluded: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded,
        |reading| {
            reading.span_count >= TRACE_INSIGHT_MIN_SERVICE_SPANS
                && reading.p99_ms.is_finite()
                && reading.p99_ms >= TRACE_INSIGHT_SLOW_P99_MS
        },
        |reading| reading.p99_ms,
        TRACE_INSIGHT_MAX_SLOW_SERVICES,
    )
}

/// The services with the most failures, enough of them to hold a finding
/// (`pickFailingServices`).
pub fn pick_failing_services(
    readings: &[TraceServiceReading],
    excluded: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded,
        |reading| {
            reading.span_count >= TRACE_INSIGHT_MIN_SERVICE_SPANS
                && reading.failed_span_count >= TRACE_INSIGHT_MIN_FAILED_SPANS
        },
        |reading| reading.failed_span_count,
        TRACE_INSIGHT_MAX_FAILING_SERVICES,
    )
}

/// The services whose every span of the hour was the root of its trace - nothing recorded
/// inside a request - busiest first (`pickNoChildSpanServices`).
pub fn pick_no_child_span_services(
    readings: &[TraceServiceReading],
    excluded: &HashSet<String>,
) -> Vec<String> {
    pick_services(
        readings,
        excluded,
        |reading| {
            reading.span_count >= TRACE_INSIGHT_MIN_NO_CHILD_SPANS
                && reading.root_span_count >= reading.span_count
        },
        |reading| reading.span_count,
        TRACE_INSIGHT_MAX_NO_CHILD_SPAN_SERVICES,
    )
}

/// Stage two: one operation of a service over the hour - its spans of one name
/// (`TraceOperationReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceOperationReading {
    /// The span name.
    pub name: String,
    /// Its spans.
    pub span_count: f64,
    /// Those with an error status.
    pub failed_span_count: f64,
    /// Its p50, in milliseconds.
    pub p50_ms: f64,
    /// Its p99, in milliseconds.
    pub p99_ms: f64,
}

/// The share of an operation's spans that failed, in percent (`getFailedPercent`).
pub fn failed_percent(span_count: f64, failed_span_count: f64) -> f64 {
    if !span_count.is_finite() || span_count <= 0.0 {
        return 0.0;
    }
    let failed = if failed_span_count.is_nan() {
        0.0
    } else {
        failed_span_count.max(0.0)
    };
    failed / span_count * 100.0
}

fn has_name(reading: &TraceOperationReading) -> bool {
    !reading.name.trim().is_empty()
}

/// Ties fall to volume, then to the name: a total, deterministic order
/// (`byThenVolumeThenName`).
fn pick_operations(
    readings: &[TraceOperationReading],
    keep: impl Fn(&TraceOperationReading) -> bool,
    weight: impl Fn(&TraceOperationReading) -> f64,
) -> Vec<TraceOperationReading> {
    let mut picked: Vec<&TraceOperationReading> = readings
        .iter()
        .filter(|reading| has_name(reading) && keep(reading))
        .collect();
    picked.sort_by(|a, b| {
        larger_first(weight(a), weight(b))
            .then_with(|| larger_first(a.span_count, b.span_count))
            .then_with(|| a.name.cmp(&b.name))
    });
    picked
        .into_iter()
        .take(TRACE_INSIGHT_OPERATIONS_PER_SERVICE)
        .cloned()
        .collect()
}

/// The slow operations of a service, slowest first (`pickSlowOperations`).
pub fn pick_slow_operations(readings: &[TraceOperationReading]) -> Vec<TraceOperationReading> {
    pick_operations(
        readings,
        |reading| {
            reading.span_count >= TRACE_INSIGHT_MIN_OPERATION_SPANS
                && reading.p99_ms.is_finite()
                && reading.p99_ms >= TRACE_INSIGHT_SLOW_P99_MS
        },
        |reading| reading.p99_ms,
    )
}

/// The failing operations of a service, the most failures first (`pickFailingOperations`).
pub fn pick_failing_operations(readings: &[TraceOperationReading]) -> Vec<TraceOperationReading> {
    pick_operations(
        readings,
        |reading| {
            reading.failed_span_count >= TRACE_INSIGHT_MIN_FAILED_SPANS
                && failed_percent(reading.span_count, reading.failed_span_count)
                    >= TRACE_INSIGHT_MIN_FAILED_PERCENT
        },
        |reading| reading.failed_span_count,
    )
}

/// A span as the slow-request reading reads it: the span-tree analysis' shape, with its kind
/// and the service that recorded it (`TraceInsightSpan`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraceInsightSpan {
    /// The span, as the analysis reads it.
    pub span: AnalyzableSpan,
    /// `SpanKind` as stored (`SPAN_KIND_CLIENT`), or OpenTelemetry's word.
    pub kind: Option<String>,
    /// The service that recorded it, lower-cased.
    pub service_id: Option<String>,
    /// A span under it was recorded by another service: a call whose callee traces itself.
    pub has_traced_callee: bool,
}

/// The attributes that say a span is a call to something else.
const CALL_ATTRIBUTE_KEYS: [&str; 9] = [
    "db.system",
    "db.system.name",
    "db.statement",
    "db.query.text",
    "rpc.system",
    "messaging.system",
    "peer.service",
    "http.url",
    "url.full",
];

/// Whether a span is a call to something else - a database, another service, a queue - rather
/// than the service's own work: a client or producer span, or an internal one that carries a
/// call's attributes. A server or consumer span is the service's own entry point, never a call
/// (`isCallSpan`).
pub fn is_call_span(span: &TraceInsightSpan) -> bool {
    let kind = span
        .kind
        .as_deref()
        .unwrap_or_default()
        .trim()
        .to_uppercase();
    if kind.ends_with("SERVER") || kind.ends_with("CONSUMER") {
        return false;
    }
    if kind.ends_with("CLIENT") || kind.ends_with("PRODUCER") {
        return true;
    }
    CALL_ATTRIBUTE_KEYS.iter().any(|key| {
        span.span
            .attributes
            .get(*key)
            .is_some_and(|value| !value.is_empty())
    })
}

/// The service a span is of, as the request reads it: its own, or - when it names none - the
/// operation's.
fn service_of(span: &TraceInsightSpan, service_id: &str) -> String {
    match span.service_id.as_deref().filter(|id| !id.is_empty()) {
        Some(id) => read_id(id),
        None => read_id(service_id),
    }
}

/// The request one operation's span stands for: that span and every span under it the service
/// itself recorded - a callee's spans are its own service's (a slow callee is read in its own
/// look), and with them gone a slow call reads as the call it is, from the caller's side. A span
/// whose callee traces itself says so (`getOperationRequestSpans`).
pub fn operation_request_spans(
    spans: &[TraceInsightSpan],
    operation_span_id: &str,
    service_id: &str,
) -> Vec<TraceInsightSpan> {
    let service_id = read_id(service_id);
    let mut children_by_parent: HashMap<&str, Vec<&TraceInsightSpan>> = HashMap::new();
    let mut root: Option<&TraceInsightSpan> = None;
    for span in spans {
        if span.span.span_id == operation_span_id {
            root = Some(span);
        }
        if let Some(parent) = span
            .span
            .parent_span_id
            .as_deref()
            .filter(|id| !id.is_empty())
        {
            children_by_parent.entry(parent).or_default().push(span);
        }
    }
    let Some(root) = root else {
        return Vec::new();
    };

    let mut seen: HashSet<&str> = HashSet::new();
    let mut request = Vec::new();
    let mut queue: VecDeque<&TraceInsightSpan> = VecDeque::from([root]);
    while let Some(span) = queue.pop_front() {
        if !seen.insert(span.span.span_id.as_str()) {
            continue;
        }
        let children = children_by_parent
            .get(span.span.span_id.as_str())
            .cloned()
            .unwrap_or_default();
        let is_own = std::ptr::eq(span, root) || service_of(span, &service_id) == service_id;
        if is_own {
            request.push(TraceInsightSpan {
                has_traced_callee: children
                    .iter()
                    .any(|child| service_of(child, &service_id) != service_id),
                ..span.clone()
            });
        }
        queue.extend(children);
    }
    request
}

/// A request's own work no span under it accounts for (`TraceUntracedTime`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceUntracedTime {
    /// The span whose own work it is.
    pub span_name: String,
    /// How long, in milliseconds.
    pub untraced_ms: f64,
    /// The request's duration.
    pub request_ms: f64,
}

/// What the slowest request of a slow operation says (`SlowRequestReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct SlowRequestReading {
    /// The patterns worth fixing that the service's own code made.
    pub fixable: Vec<PerformanceFinding>,
    /// When none: time in one span's own work no span under it explains.
    pub untraced: Option<TraceUntracedTime>,
    /// The request's duration, in milliseconds.
    pub request_ms: f64,
}

/// The request's duration: its first start to its last end, or its longest span
/// (`getRequestMs`).
fn request_ms(spans: &[TraceInsightSpan]) -> f64 {
    let mut start: Option<f64> = None;
    let mut end: Option<f64> = None;
    let mut longest = 0.0_f64;
    for span in spans {
        if let (Some(span_start), Some(span_end)) =
            (is_finite(span.span.start_ms), is_finite(span.span.end_ms))
        {
            start = Some(start.map_or(span_start, |start| start.min(span_start)));
            end = Some(end.map_or(span_end, |end| end.max(span_end)));
        }
        if let Some(duration) = is_finite(span.span.duration_ms) {
            longest = longest.max(duration);
        }
    }
    match (start, end) {
        (Some(start), Some(end)) if end > start => end - start,
        _ => longest,
    }
}

/// What the slowest request of a slow operation says: the patterns worth fixing in the
/// service's own spans (the costliest first, as the analysis ranks them), or - with none - time
/// one span spent in its own work that nothing under it accounts for. A span that dominates the
/// request is a pattern worth fixing when it is a call, and untraced time when it is the
/// service's own work. A call to a service that traces itself is that service's finding, read
/// in its own look: it is neither (`readSlowRequest`).
pub fn read_slow_request(spans: &[TraceInsightSpan]) -> SlowRequestReading {
    let request_ms = request_ms(spans);
    let by_span_id: HashMap<&str, &TraceInsightSpan> = spans
        .iter()
        .map(|span| (span.span.span_id.as_str(), span))
        .collect();
    let analyzable: Vec<AnalyzableSpan> = spans.iter().map(|span| span.span.clone()).collect();
    let worth_fixing = findings_worth_fixing(&analyze_trace(&analyzable));

    let mut fixable: Vec<PerformanceFinding> = Vec::new();
    let mut untraced: Option<TraceUntracedTime> = None;
    for finding in worth_fixing {
        if finding.finding_type != PerformanceFindingType::DominantSpan {
            fixable.push(finding);
            continue;
        }
        let span = finding
            .implicated_spans
            .first()
            .and_then(|implicated| by_span_id.get(implicated.span_id.as_str()))
            .copied();
        // The time a callee that traces itself spent is the callee's, read in its own look.
        if span.is_some_and(|span| span.has_traced_callee) {
            continue;
        }
        if span.is_some_and(is_call_span) {
            fixable.push(finding);
            continue;
        }
        if untraced.is_none()
            && finding.combined_duration_ms >= TRACE_INSIGHT_MIN_UNTRACED_MS
            && finding.percent_of_trace >= TRACE_INSIGHT_MIN_UNTRACED_PERCENT
        {
            untraced = Some(TraceUntracedTime {
                span_name: span
                    .map(|span| span.span.name.clone())
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| finding.normalized_span_name.clone()),
                untraced_ms: finding.combined_duration_ms,
                request_ms: is_truthy(Some(finding.trace_duration_ms)).unwrap_or(request_ms),
            });
        }
    }
    let has_fixable = !fixable.is_empty();
    fixable.truncate(TRACE_INSIGHT_MAX_FINDINGS_KEPT);
    SlowRequestReading {
        fixable,
        untraced: if has_fixable { None } else { untraced },
        request_ms,
    }
}

/// One failed span, as the failing reading reads it - every text already sanitized
/// (`FailedSpanSample`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FailedSpanSample {
    /// Its trace.
    pub trace_id: String,
    /// Its id.
    pub span_id: String,
    /// The span's own status message.
    pub status_message: Option<String>,
    /// The recorded exception's type.
    pub exception_type: Option<String>,
    /// The recorded exception's message.
    pub exception_message: Option<String>,
    /// The recorded exception's stack trace, cut.
    pub stack_trace: Option<String>,
    /// It recorded an "exception" event.
    pub has_exception: bool,
    /// It recorded OneUptime's "fault" event: a failure the code meant.
    pub has_fault_event: bool,
    /// The HTTP or RPC status it answered with.
    pub status_code: Option<String>,
    /// Where its code says it was started (`PerformanceCodeLocation`).
    pub code_location: Option<Value>,
}

/// What an operation's most recent failures say (`TraceFailureVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceFailureVerdict {
    /// No failed span could be read: nothing is known, so nothing is filed.
    Unread,
    /// The failures say why: a failing operation.
    Described,
    /// They say nothing about why: missing tracing.
    Silent,
    /// They are failures the code meant: nothing to file.
    Expected,
}

/// The most common error of a failing operation's sample (`TraceInsightErrorEvidence`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraceInsightErrorEvidence {
    /// The recorded exception's type.
    pub exception_type: Option<String>,
    /// The recorded exception's message.
    pub exception_message: Option<String>,
    /// The top frames of its stack trace, sanitized and cut.
    pub stack_trace: Option<String>,
    /// The span's own status message.
    pub status_message: Option<String>,
    /// The HTTP or RPC status the failed request answered with.
    pub status_code: Option<String>,
    /// How many of the sampled failed spans failed with this error.
    pub sample_matches: usize,
    /// How many were sampled.
    pub sample_size: usize,
}

impl TraceInsightErrorEvidence {
    /// As the evidence keeps it.
    pub fn to_json(&self) -> Value {
        let mut error = Map::new();
        for (key, value) in [
            ("exceptionType", &self.exception_type),
            ("exceptionMessage", &self.exception_message),
            ("stackTrace", &self.stack_trace),
            ("statusMessage", &self.status_message),
            ("statusCode", &self.status_code),
        ] {
            if let Some(value) = value {
                error.insert(key.to_string(), json!(value));
            }
        }
        error.insert("sampleMatches".to_string(), json!(self.sample_matches));
        error.insert("sampleSize".to_string(), json!(self.sample_size));
        Value::Object(error)
    }
}

/// What an operation's most recent failures say (`FailedSpansReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct FailedSpansReading {
    /// The verdict.
    pub verdict: TraceFailureVerdict,
    /// Described: the most common error of the sample.
    pub error: Option<TraceInsightErrorEvidence>,
    /// The failed span the evidence is read from.
    pub sample: Option<FailedSpanSample>,
}

fn has_text(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.trim().is_empty())
}

fn describes_failure(sample: &FailedSpanSample) -> bool {
    has_text(sample.status_message.as_deref()).is_some()
        || has_text(sample.exception_type.as_deref()).is_some()
        || has_text(sample.exception_message.as_deref()).is_some()
}

/// The error a failed span names: its exception, else its status message (`getFailureKey`).
pub fn failure_key(sample: &FailedSpanSample) -> String {
    if has_text(sample.exception_type.as_deref()).is_some()
        || has_text(sample.exception_message.as_deref()).is_some()
    {
        return format!(
            "exception\u{0}{}\u{0}{}",
            sample.exception_type.as_deref().unwrap_or_default(),
            sample.exception_message.as_deref().unwrap_or_default()
        );
    }
    format!(
        "status\u{0}{}",
        sample.status_message.as_deref().unwrap_or_default()
    )
}

/// What an operation's most recent failures say, newest first: `Unread` when there are none to
/// read, `Expected` when each recorded only a fault (and no exception), `Silent` when none says
/// why, else `Described`, with the error the most of them failed with (the newest of those on a
/// tie) (`readFailedSpans`).
pub fn read_failed_spans(samples: &[FailedSpanSample]) -> FailedSpansReading {
    let Some(newest) = samples.first() else {
        return FailedSpansReading {
            verdict: TraceFailureVerdict::Unread,
            error: None,
            sample: None,
        };
    };
    if samples
        .iter()
        .all(|sample| sample.has_fault_event && !sample.has_exception)
    {
        return FailedSpansReading {
            verdict: TraceFailureVerdict::Expected,
            error: None,
            sample: Some(newest.clone()),
        };
    }
    let described: Vec<&FailedSpanSample> = samples
        .iter()
        .filter(|sample| describes_failure(sample))
        .collect();
    if described.is_empty() {
        return FailedSpansReading {
            verdict: TraceFailureVerdict::Silent,
            error: None,
            sample: Some(newest.clone()),
        };
    }

    // In the order each error was first met: the newest first, so a tie keeps it.
    let mut groups: Vec<(String, Vec<&FailedSpanSample>)> = Vec::new();
    for sample in described {
        let key = failure_key(sample);
        match groups.iter_mut().find(|(known, _)| *known == key) {
            Some((_, group)) => group.push(sample),
            None => groups.push((key, vec![sample])),
        }
    }
    let mut best: &[&FailedSpanSample] = &[];
    for (_, group) in &groups {
        if group.len() > best.len() {
            best = group;
        }
    }
    let Some(sample) = best.first().copied() else {
        return FailedSpansReading {
            verdict: TraceFailureVerdict::Silent,
            error: None,
            sample: Some(newest.clone()),
        };
    };
    let text = |value: &Option<String>| value.clone().filter(|value| !value.trim().is_empty());
    let error = TraceInsightErrorEvidence {
        exception_type: text(&sample.exception_type),
        exception_message: text(&sample.exception_message),
        stack_trace: has_text(sample.stack_trace.as_deref()).map(|stack_trace| {
            stack_trace
                .split('\n')
                .take(TRACE_INSIGHT_STACK_TRACE_LINES)
                .collect::<Vec<_>>()
                .join("\n")
        }),
        status_message: text(&sample.status_message),
        status_code: text(&sample.status_code),
        sample_matches: best.len(),
        sample_size: samples.len(),
    };
    FailedSpansReading {
        verdict: TraceFailureVerdict::Described,
        error: Some(error),
        sample: Some(sample.clone()),
    }
}

/// The finding's identity: its kind, its service and its operation with the parts that change
/// from request to request collapsed (`getTraceInsightFingerprint`).
pub fn trace_insight_fingerprint(
    kind: TraceInsightKind,
    service_id: &str,
    operation_name: Option<&str>,
    gap: Option<TraceTracingGap>,
) -> String {
    let operation = normalize_span_name(operation_name.unwrap_or_default());
    let service_id = read_id(service_id);
    match kind {
        TraceInsightKind::Slow => [
            TRACE_INSIGHT_SLOW_FINGERPRINT_PREFIX,
            &service_id,
            &operation,
        ]
        .join(":"),
        TraceInsightKind::Failing => [
            TRACE_INSIGHT_FAILING_FINGERPRINT_PREFIX,
            &service_id,
            &operation,
        ]
        .join(":"),
        TraceInsightKind::MissingTracing => [
            TRACE_INSIGHT_MISSING_TRACING_FINGERPRINT_PREFIX,
            &service_id,
            gap.unwrap_or(TraceTracingGap::NoChildSpans).as_str(),
            &operation,
        ]
        .join(":"),
    }
}

/// A share in percent, as the findings say it: "12%", "5.4%", "0.8%" (`formatTracePercent`).
pub fn format_trace_percent(percent: f64) -> String {
    if !percent.is_finite() {
        return "0%".to_string();
    }
    let rounded = if percent.abs() >= 10.0 {
        js_round(percent)
    } else {
        js_round(percent * 10.0) / 10.0
    };
    format!("{}%", js_number_to_string(rounded))
}

/// A duration, as the findings say it: "840 ms", "2.4 s", "12 s" (`formatTraceDuration`).
pub fn format_trace_duration(ms: f64) -> String {
    if !ms.is_finite() || ms < 0.0 {
        return "0\u{a0}ms".to_string();
    }
    if ms < 1000.0 {
        return format!("{}\u{a0}ms", js_number_to_string(js_round(ms)));
    }
    let seconds = ms / 1000.0;
    let shown = if seconds >= 10.0 {
        js_round(seconds)
    } else {
        js_round(seconds * 10.0) / 10.0
    };
    format!("{}\u{a0}s", js_number_to_string(shown))
}

fn count(value: f64) -> String {
    format_count(value)
}

/// Whether a finding is of a database's calls (`isDatabaseFinding`).
pub fn is_database_finding(finding: &PerformanceFinding) -> bool {
    finding
        .db_system
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        || finding
            .normalized_db_statement
            .as_deref()
            .is_some_and(|value| !value.is_empty())
}

/// The operation a finding is about, as a person reads it: the spans' own name when every
/// implicated span carries the same one, otherwise the normalized name the analysis grouped
/// them under (`getFindingOperationName`).
pub fn finding_operation_name(finding: &PerformanceFinding) -> String {
    let names: Vec<&str> = finding
        .implicated_spans
        .iter()
        .map(|span| span.name.as_str())
        .filter(|name| !name.trim().is_empty())
        .collect();
    match names.first() {
        Some(first) if names.iter().all(|name| name == first) => (*first).to_string(),
        _ => finding.normalized_span_name.clone(),
    }
}

/// What a finding a slow request repeats does, as a clause: "runs the same database query 40
/// times", "makes 6 calls to GET /price one after another" (`describeSlowFinding`).
pub fn describe_slow_finding(finding: &PerformanceFinding) -> String {
    let is_database = is_database_finding(finding);
    let operation = finding_operation_name(finding);
    let spans = count(finding.span_count as f64);
    match finding.finding_type {
        PerformanceFindingType::SequentialSiblings => {
            if is_database {
                format!("runs {spans} database calls one after another")
            } else {
                format!("makes {spans} calls to {operation} one after another")
            }
        }
        PerformanceFindingType::DominantSpan => {
            if is_database {
                "spends most of its time in one database query".to_string()
            } else {
                format!("spends most of its time in {operation}")
            }
        }
        PerformanceFindingType::NPlusOneQuery => {
            if is_database {
                format!("runs the same database query {spans} times")
            } else {
                format!("calls {operation} {spans} times")
            }
        }
    }
}

/// The same, with what it costs: "the same database query ran 40 times under GET /orders:
/// 1.9 s together, 73% of the request" (`describeSlowFindingCost`).
pub fn describe_slow_finding_cost(finding: &PerformanceFinding) -> String {
    let is_database = is_database_finding(finding);
    let operation = finding_operation_name(finding);
    let spans = count(finding.span_count as f64);
    let under = finding
        .parent_span_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map_or_else(String::new, |name| format!(" under {name}"));
    let combined = format_trace_duration(finding.combined_duration_ms);
    let share = format_trace_percent(finding.percent_of_trace);
    let cost = format!("{combined} together, {share} of the request");
    match finding.finding_type {
        PerformanceFindingType::SequentialSiblings => {
            if is_database {
                format!("{spans} database calls ran one after another{under}: {cost}, and they could run at the same time")
            } else {
                format!("{spans} calls to {operation} ran one after another{under}: {cost}, and they could run at the same time")
            }
        }
        PerformanceFindingType::DominantSpan => {
            if is_database {
                format!(
                    "one database query took {combined} of it on its own, {share} of the request"
                )
            } else {
                format!("{operation} took {combined} of it on its own, {share} of the request")
            }
        }
        PerformanceFindingType::NPlusOneQuery => {
            if is_database {
                format!("the same database query ran {spans} times{under}: {cost}")
            } else {
                format!("{operation} ran {spans} times{under}: {cost}")
            }
        }
    }
}

/// The same, as a list item of the evidence opens: only OneUptime's own words are capitalized,
/// so a clause that opens with the operation's name keeps it as the service wrote it
/// (`describeSlowFindingCostAsItem`).
pub fn describe_slow_finding_cost_as_item(finding: &PerformanceFinding) -> String {
    let text = describe_slow_finding_cost(finding);
    if !is_database_finding(finding) {
        return text;
    }
    let mut characters = text.chars();
    match characters.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), characters.as_str()),
        None => text,
    }
}

/// One of a service's busiest operations, as a `NoChildSpans` finding names it.
#[derive(Debug, Clone, PartialEq)]
pub struct TopOperation {
    /// The span name.
    pub name: String,
    /// Its spans in the hour.
    pub span_count: f64,
}

/// A finding's evidence, kept under `trace` (`TraceInsightEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceInsightEvidence {
    /// The service.
    pub service_id: String,
    /// What it is.
    pub kind: TraceInsightKind,
    /// Missing tracing only: what the traces lack.
    pub gap: Option<TraceTracingGap>,
    /// The operation, absent when the finding is the service's.
    pub operation_name: Option<String>,
    /// The hour it was read in.
    pub window_start_time: String,
    /// The hour's end.
    pub window_end_time: String,
    /// The operation's spans in the window, or the service's.
    pub span_count: f64,
    /// Those that failed.
    pub failed_span_count: Option<f64>,
    /// The p50, in milliseconds.
    pub p50_ms: Option<f64>,
    /// The p99, in milliseconds.
    pub p99_ms: Option<f64>,
    /// The request the evidence was read from: a slow one, or a failed one.
    pub sample_trace_id: Option<String>,
    /// Its span.
    pub sample_span_id: Option<String>,
    /// How long that request took.
    pub sample_duration_ms: Option<f64>,
    /// Slow: the patterns worth fixing in it, the costliest first.
    pub performance_findings: Option<Vec<PerformanceFinding>>,
    /// `UntracedTime`: the span whose own work no span under it accounts for.
    pub untraced_span_name: Option<String>,
    /// How long.
    pub untraced_ms: Option<f64>,
    /// Failing: what it failed with.
    pub error: Option<TraceInsightErrorEvidence>,
    /// `NoChildSpans`: its busiest operations, to start the tracing from.
    pub top_operations: Option<Vec<TopOperation>>,
    /// `code.*` attribute locations, to find the repository that holds the code.
    pub code_locations: Option<Vec<Value>>,
}

impl TraceInsightEvidence {
    /// The evidence of a finding of `kind` in `service_id` over `window`, with nothing else
    /// read yet.
    pub fn new(
        service_id: &str,
        kind: TraceInsightKind,
        window: TraceInsightWindow,
        span_count: f64,
    ) -> Self {
        Self {
            service_id: service_id.to_string(),
            kind,
            gap: None,
            operation_name: None,
            window_start_time: window.start_iso(),
            window_end_time: window.end_iso(),
            span_count,
            failed_span_count: None,
            p50_ms: None,
            p99_ms: None,
            sample_trace_id: None,
            sample_span_id: None,
            sample_duration_ms: None,
            performance_findings: None,
            untraced_span_name: None,
            untraced_ms: None,
            error: None,
            top_operations: None,
            code_locations: None,
        }
    }

    /// As the insight keeps it, under `trace`.
    pub fn to_json(&self) -> Value {
        let mut trace = Map::new();
        trace.insert("serviceId".to_string(), json!(self.service_id));
        trace.insert("kind".to_string(), json!(self.kind.as_str()));
        if let Some(gap) = self.gap {
            trace.insert("gap".to_string(), json!(gap.as_str()));
        }
        if let Some(operation) = &self.operation_name {
            trace.insert("operationName".to_string(), json!(operation));
        }
        trace.insert("windowStartTime".to_string(), json!(self.window_start_time));
        trace.insert("windowEndTime".to_string(), json!(self.window_end_time));
        trace.insert("spanCount".to_string(), js_number_value(self.span_count));
        for (key, value) in [
            ("failedSpanCount", self.failed_span_count),
            ("p50Ms", self.p50_ms),
            ("p99Ms", self.p99_ms),
        ] {
            if let Some(value) = value {
                trace.insert(key.to_string(), js_number_value(value));
            }
        }
        if let Some(trace_id) = &self.sample_trace_id {
            trace.insert("sampleTraceId".to_string(), json!(trace_id));
        }
        if let Some(span_id) = &self.sample_span_id {
            trace.insert("sampleSpanId".to_string(), json!(span_id));
        }
        if let Some(duration) = self.sample_duration_ms {
            trace.insert("sampleDurationMs".to_string(), js_number_value(duration));
        }
        if let Some(findings) = &self.performance_findings {
            trace.insert(
                "performanceFindings".to_string(),
                serde_json::to_value(findings).unwrap_or_else(|_| json!([])),
            );
        }
        if let Some(name) = &self.untraced_span_name {
            trace.insert("untracedSpanName".to_string(), json!(name));
        }
        if let Some(untraced) = self.untraced_ms {
            trace.insert("untracedMs".to_string(), js_number_value(untraced));
        }
        if let Some(error) = &self.error {
            trace.insert("error".to_string(), error.to_json());
        }
        if let Some(operations) = &self.top_operations {
            trace.insert(
                "topOperations".to_string(),
                Value::Array(
                    operations
                        .iter()
                        .map(|operation| {
                            json!({
                                "name": operation.name,
                                "spanCount": js_number_value(operation.span_count),
                            })
                        })
                        .collect(),
                ),
            );
        }
        if let Some(locations) = &self.code_locations {
            trace.insert("codeLocations".to_string(), Value::Array(locations.clone()));
        }
        Value::Object(trace)
    }

    fn failed_share(&self) -> f64 {
        failed_percent(self.span_count, self.failed_span_count.unwrap_or(0.0))
    }

    fn top_finding(&self) -> Option<&PerformanceFinding> {
        self.performance_findings
            .as_ref()
            .and_then(|findings| findings.first())
    }
}

fn with_service(operation: &str, service_name: &str) -> String {
    if service_name.is_empty() {
        operation.to_string()
    } else {
        format!("{operation} in {service_name}")
    }
}

/// The insight's title: what was found, in a sentence (`getTraceInsightTitle`).
pub fn trace_insight_title(evidence: &TraceInsightEvidence, service_name: &str) -> String {
    let operation = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("An operation");
    let subject = with_service(operation, service_name);
    match evidence.kind {
        TraceInsightKind::Slow => match evidence.top_finding() {
            Some(finding) => format!("{subject} {}", describe_slow_finding(finding)),
            None => format!("{subject} is slow"),
        },
        TraceInsightKind::Failing => format!(
            "{subject} fails {} of the time",
            format_trace_percent(evidence.failed_share())
        ),
        TraceInsightKind::MissingTracing => match evidence.gap {
            Some(TraceTracingGap::UntracedTime) => {
                let share = match (
                    is_truthy(evidence.untraced_ms),
                    is_truthy(evidence.sample_duration_ms),
                ) {
                    (Some(untraced), Some(duration)) => untraced / duration * 100.0,
                    _ => 0.0,
                };
                format!(
                    "{subject} spends {} of its time untraced",
                    format_trace_percent(share)
                )
            }
            Some(TraceTracingGap::SilentFailures) => format!("{subject} fails without saying why"),
            Some(TraceTracingGap::NoChildSpans) | None => {
                let service = if service_name.is_empty() {
                    "A service"
                } else {
                    service_name
                };
                format!("{service}'s requests have no spans inside them")
            }
        },
    }
}

/// `getTraceInsightSeverity`.
pub fn trace_insight_severity(evidence: &TraceInsightEvidence) -> &'static str {
    match evidence.kind {
        TraceInsightKind::Slow => {
            let top = evidence
                .top_finding()
                .and_then(|finding| is_truthy(Some(finding.percent_of_trace)))
                .unwrap_or(0.0);
            if top >= TRACE_INSIGHT_HIGH_PERCENT_OF_REQUEST
                || is_truthy(evidence.p99_ms).unwrap_or(0.0) >= TRACE_INSIGHT_HIGH_P99_MS
            {
                SEVERITY_HIGH
            } else {
                SEVERITY_MEDIUM
            }
        }
        TraceInsightKind::Failing => {
            let failed = is_truthy(evidence.failed_span_count).unwrap_or(0.0);
            if failed_percent(evidence.span_count, failed) >= TRACE_INSIGHT_HIGH_FAILED_PERCENT
                || failed >= TRACE_INSIGHT_HIGH_FAILED_SPANS
            {
                SEVERITY_HIGH
            } else {
                SEVERITY_MEDIUM
            }
        }
        // Failing without a reason costs users; the rest costs visibility.
        TraceInsightKind::MissingTracing => {
            if evidence.gap == Some(TraceTracingGap::SilentFailures) {
                SEVERITY_MEDIUM
            } else {
                SEVERITY_LOW
            }
        }
    }
}

/// One line naming the error a failing operation failed with: "TimeoutError: payment provider
/// did not answer (status 503)" (`describeTraceError`).
pub fn describe_trace_error(error: &TraceInsightErrorEvidence) -> String {
    let exception: Vec<&str> = [
        error.exception_type.as_deref(),
        error.exception_message.as_deref(),
    ]
    .into_iter()
    .filter_map(has_text)
    .collect();
    let exception = exception.join(": ");
    let text = if !exception.is_empty() {
        exception
    } else {
        error
            .status_message
            .clone()
            .filter(|message| !message.is_empty())
            .unwrap_or_else(|| "an error".to_string())
    };
    match error.status_code.as_deref().filter(|code| !code.is_empty()) {
        Some(code) => format!("{text} (status {code})"),
        None => text,
    }
}

/// How many of the most recent failures failed with the error (`describeErrorShare`).
fn describe_error_share(error: &TraceInsightErrorEvidence) -> String {
    if error.sample_matches >= error.sample_size && error.sample_size > 1 {
        format!(
            "In each of the {} most recent failures",
            count(error.sample_size as f64)
        )
    } else {
        format!(
            "In {} of the {} most recent failures",
            count(error.sample_matches as f64),
            count(error.sample_size as f64)
        )
    }
}

fn code_location_text(location: &Value) -> String {
    let path = location
        .get("filePath")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let line = location
        .get("lineNumber")
        .and_then(Value::as_f64)
        .filter(|line| *line != 0.0 && !line.is_nan())
        .map_or_else(String::new, |line| {
            format!(":{}", js_number_to_string(line))
        });
    format!("{path}{line}")
}

/// The evidence as a person reads it on the insight (its `detailMarkdown`): real numbers only,
/// the facts first, then what the slowest request repeats. Every name is written into Markdown
/// escaped: an operation's name, a query or an error message is the service's, not ours
/// (`buildTraceInsightDetail`).
pub fn build_trace_insight_detail(service_name: &str, evidence: &TraceInsightEvidence) -> String {
    let mut lines: Vec<MarkdownText> = Vec::new();
    let is_about_failures = evidence.kind == TraceInsightKind::Failing
        || evidence.gap == Some(TraceTracingGap::SilentFailures);

    lines.push(match evidence.kind {
        TraceInsightKind::Slow => line(&["**Slow operation in ", "**"], &[service_name]),
        TraceInsightKind::Failing => line(&["**Failing operation in ", "**"], &[service_name]),
        TraceInsightKind::MissingTracing => line(&["**Missing tracing in ", "**"], &[service_name]),
    });
    lines.push(plain(""));

    if let Some(operation) = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(line(&["- Operation: `", "`"], &[operation]));
    }

    // Each percentile only when it was read: a service's look reads its p99.
    let latency: Vec<String> = [
        is_finite(evidence.p50_ms).map(|p50| format!("p50 {}", format_trace_duration(p50))),
        is_finite(evidence.p99_ms).map(|p99| format!("p99 {}", format_trace_duration(p99))),
    ]
    .into_iter()
    .flatten()
    .collect();
    let latency = latency.join(", ");
    let spans = count(evidence.span_count);
    lines.push(if latency.is_empty() {
        line(&["- In the last hour: ", " spans"], &[&spans])
    } else {
        line(
            &["- In the last hour: ", " spans, ", ""],
            &[&spans, &latency],
        )
    });

    if let Some(failed) = evidence.failed_span_count {
        let failed_count = count(failed);
        let share = format_trace_percent(failed_percent(evidence.span_count, failed));
        lines.push(line(&["- Failed: ", " (", ")"], &[&failed_count, &share]));
    }

    if let Some(error) = &evidence.error {
        let described = describe_trace_error(error);
        lines.push(line(&["- Failed with: ", ""], &[&described]));
        let share = describe_error_share(error);
        lines.push(line(&["- ", ""], &[&share]));
    }

    if evidence.gap == Some(TraceTracingGap::SilentFailures) {
        lines.push(plain(
            "- The most recent failures recorded no error message and no exception",
        ));
    }

    if evidence.gap == Some(TraceTracingGap::UntracedTime) {
        let untraced = format_trace_duration(evidence.untraced_ms.unwrap_or(0.0));
        let name = evidence.untraced_span_name.as_deref().unwrap_or_default();
        lines.push(line(
            &["- Untraced: ", " in `", "` itself, with no span under it"],
            &[&untraced, name],
        ));
    }

    if evidence.gap == Some(TraceTracingGap::NoChildSpans) {
        lines.push(plain(
            "- Every span was its trace's only span: nothing is recorded inside a request",
        ));
        if let Some(operations) = evidence
            .top_operations
            .as_ref()
            .filter(|operations| !operations.is_empty())
        {
            let items: Vec<MarkdownText> = operations
                .iter()
                .map(|operation| {
                    let spans = count(operation.span_count);
                    line(&["`", "` (", ")"], &[&operation.name, &spans])
                })
                .collect();
            let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
            let joined = FeedMarkdown::join(&args, ", ");
            lines.push(FeedMarkdown::template(
                &["- Busiest operations: ", ""],
                &[MarkdownArg::Markdown(&joined)],
            ));
        }
    }

    // The request it was read from: the slowest one, or a failed one.
    if let Some(trace_id) = evidence
        .sample_trace_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        let duration = is_truthy(evidence.sample_duration_ms)
            .map_or_else(String::new, |ms| format!(", {}", format_trace_duration(ms)));
        lines.push(if is_about_failures {
            line(
                &["- A failed request: trace `", "`", ""],
                &[trace_id, &duration],
            )
        } else {
            line(
                &["- Slowest request: trace `", "`", ""],
                &[trace_id, &duration],
            )
        });
    }

    for location in evidence.code_locations.iter().flatten() {
        let text = code_location_text(location);
        lines.push(line(&["- Code: `", "`"], &[&text]));
    }

    if let Some(findings) = evidence
        .performance_findings
        .as_ref()
        .filter(|findings| !findings.is_empty())
    {
        lines.push(plain(""));
        lines.push(plain("**What the slowest request repeats**"));
        lines.push(plain(""));
        for finding in findings {
            let item = describe_slow_finding_cost_as_item(finding);
            lines.push(line(&["- ", ""], &[&item]));
            if let Some(statement) = finding
                .normalized_db_statement
                .as_deref()
                .filter(|statement| !statement.is_empty())
            {
                lines.push(line(&["  - Query: `", "`"], &[statement]));
            }
        }
    }

    join_lines(&lines)
}

/// "40 requests", "1 request" (`describeWindowRequests`).
fn window_requests(evidence: &TraceInsightEvidence) -> String {
    let plural = if evidence.span_count == 1.0 { "" } else { "s" };
    format!("{} request{plural}", count(evidence.span_count))
}

/// The sentences that say something, joined (`filter(hasText).join(" ")`).
fn join_sentences(sentences: &[String]) -> String {
    sentences
        .iter()
        .filter(|sentence| has_text(Some(sentence.as_str())).is_some())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ")
}

/// " (2.4 s)" when the request's duration was read, else nothing.
fn sample_duration(evidence: &TraceInsightEvidence) -> String {
    is_truthy(evidence.sample_duration_ms).map_or_else(String::new, |ms| {
        format!(" ({})", format_trace_duration(ms))
    })
}

/// What the problem is, in sentences: the opening of the request OneUptime writes, and of the
/// person's (`describeTraceProblem`).
pub fn describe_trace_problem(evidence: &TraceInsightEvidence) -> String {
    match evidence.kind {
        TraceInsightKind::Slow => {
            let p99 = is_truthy(evidence.p99_ms).map_or_else(String::new, |p99| {
                format!(
                    "Over the last hour its slowest requests took {} (p99 of {}).",
                    format_trace_duration(p99),
                    window_requests(evidence)
                )
            });
            let slowest = evidence.top_finding().map_or_else(String::new, |finding| {
                format!(
                    "In the slowest one{}, {}.",
                    sample_duration(evidence),
                    describe_slow_finding_cost(finding)
                )
            });
            join_sentences(&[p99, slowest])
        }
        TraceInsightKind::Failing => {
            let failed = is_truthy(evidence.failed_span_count).unwrap_or(0.0);
            let share = format_trace_percent(failed_percent(evidence.span_count, failed));
            let said = evidence.error.as_ref().map_or_else(String::new, |error| {
                format!(
                    "{} of the {} most recent failures failed with: {}.",
                    count(error.sample_matches as f64),
                    count(error.sample_size as f64),
                    describe_trace_error(error)
                )
            });
            join_sentences(&[
                format!(
                    "Over the last hour {} of its {} failed ({share}).",
                    count(failed),
                    window_requests(evidence)
                ),
                said,
            ])
        }
        TraceInsightKind::MissingTracing => match evidence.gap {
            Some(TraceTracingGap::UntracedTime) => format!(
                "In its slowest request over the last hour{}, {} was spent in {} itself, with no span under it to say where.",
                sample_duration(evidence),
                format_trace_duration(is_truthy(evidence.untraced_ms).unwrap_or(0.0)),
                evidence
                    .untraced_span_name
                    .as_deref()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("one span")
            ),
            Some(TraceTracingGap::SilentFailures) => {
                let failed = is_truthy(evidence.failed_span_count).unwrap_or(0.0);
                format!(
                    "Over the last hour {} of its {} failed ({}), and none of the most recent failures recorded an error message or an exception, so nobody can tell why they fail.",
                    count(failed),
                    window_requests(evidence),
                    format_trace_percent(failed_percent(evidence.span_count, failed))
                )
            }
            Some(TraceTracingGap::NoChildSpans) | None => {
                let busiest = match evidence
                    .top_operations
                    .as_ref()
                    .filter(|operations| !operations.is_empty())
                {
                    Some(operations) => format!(
                        " Its busiest operations: {}.",
                        operations
                            .iter()
                            .map(|operation| format!(
                                "{} ({})",
                                operation.name,
                                count(operation.span_count)
                            ))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    None => String::new(),
                };
                format!(
                    "It sent {} spans over the last hour, and every one was its trace's only span: nothing records what a request did inside it, so when a request is slow or fails, its trace cannot say why.{busiest}",
                    count(evidence.span_count)
                )
            }
        },
    }
}

/// The request's first line: what to do, and where - the task's title in Code
/// (`getTraceFixRequestTitle`).
pub fn trace_fix_request_title(evidence: &TraceInsightEvidence, service_name: &str) -> String {
    let operation = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("this operation");
    let subject = with_service(operation, service_name);
    match evidence.kind {
        TraceInsightKind::Slow => format!("Make {subject} faster"),
        TraceInsightKind::Failing => format!("Fix why {subject} fails"),
        TraceInsightKind::MissingTracing => match evidence.gap {
            Some(TraceTracingGap::UntracedTime) => format!("Add tracing inside {subject}"),
            Some(TraceTracingGap::SilentFailures) => format!("Record why {subject} fails"),
            Some(TraceTracingGap::NoChildSpans) | None => {
                let service = if service_name.is_empty() {
                    "this service"
                } else {
                    service_name
                };
                format!("Add tracing inside {service}'s requests")
            }
        },
    }
}

/// What the AI is asked to do, by kind - and what it must not (`getTraceFixAsk`).
fn trace_fix_ask(evidence: &TraceInsightEvidence) -> String {
    let operation = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or("the operation");
    match evidence.kind {
        TraceInsightKind::Slow => "The trace attached shows every step of that request, and the note what OneUptime found in it. Change the code so it does this work in less time - one query or call for all of them, calls that run at the same time, or a faster call - keep its behaviour the same, and add or update tests that show it still works.".to_string(),
        TraceInsightKind::Failing => "The trace attached shows one of these requests, and the note the error and where it was raised. Find why it fails, change the code so it does not, and add a test that reproduces the failure. If it fails on purpose - bad input from its callers, a refused request - make it answer that way without recording an error, rather than hide a real failure.".to_string(),
        TraceInsightKind::MissingTracing => match evidence.gap {
            Some(TraceTracingGap::UntracedTime) => format!("The trace attached shows that request. Add OpenTelemetry spans around the steps {operation} runs - each database query, call and expensive piece of work - with the attributes that say what each did, so the next slow request shows where its time goes. Do not change what the code does; if you see why it is slow, say so."),
            Some(TraceTracingGap::SilentFailures) => format!("Where {operation} fails, record the exception on its span and set the span's error status with a message that says what went wrong. Do not change what the code does, and record no secrets or personal data. If you find why it fails, say so."),
            Some(TraceTracingGap::NoChildSpans) | None => "Add OpenTelemetry tracing inside its requests: instrument the libraries it uses for HTTP calls, databases and queues (prefer their OpenTelemetry instrumentation packages), and add spans around its own main steps, with the attributes that say what each did. Record exceptions on the spans that fail. Do not change what the code does.".to_string(),
        },
    }
}

/// The leave OneUptime gives the AI on a task nobody waits on (`getTraceFixLeave`).
fn trace_fix_leave(evidence: &TraceInsightEvidence) -> &'static str {
    match evidence.kind {
        TraceInsightKind::Slow => "If it cannot be made meaningfully faster without changing what it does, or the time is not spent in this repository's code, say why and change nothing.",
        TraceInsightKind::Failing => "If the cause is not in this repository's code, say why and change nothing.",
        TraceInsightKind::MissingTracing => "If this service's tracing is set up somewhere other than this repository, say where and change nothing.",
    }
}

/// What OneUptime asks the AI, for a finding: the title, what was found, and what to do - said
/// as OneUptime's own, with leave to change nothing, when OneUptime starts the task itself
/// (nobody waits on it to say otherwise) (`buildTraceFixRequestMessage`).
pub fn build_trace_fix_request_message(
    evidence: &TraceInsightEvidence,
    service_name: &str,
    is_started_by_oneuptime: bool,
) -> String {
    let problem = describe_trace_problem(evidence);
    let ask = trace_fix_ask(evidence);
    [
        trace_fix_request_title(evidence, service_name),
        String::new(),
        if is_started_by_oneuptime {
            format!("OneUptime found this in the service's traces on its own. {problem}")
        } else {
            problem
        },
        String::new(),
        if is_started_by_oneuptime {
            format!("{ask} {}", trace_fix_leave(evidence))
        } else {
            ask
        },
    ]
    .join("\n")
}

/// A `code.*` location's line, as JavaScript writes the number; none when it has none.
fn location_line(location: &Value) -> Option<String> {
    location
        .get("lineNumber")
        .and_then(Value::as_f64)
        .map(js_number_to_string)
}

/// A `code.*` location's text field, when it holds some.
fn location_text<'a>(location: &'a Value, key: &str) -> Option<&'a str> {
    location
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

/// What the task is told OneUptime found, beside the trace (whose spans may be gone by the time
/// it runs): the deterministic evidence, in plain text (`buildTraceFixEvidenceNote`).
pub fn build_trace_fix_evidence_note(evidence: &TraceInsightEvidence) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(operation) = evidence
        .operation_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(format!("Operation: {operation}"));
    }
    lines.push(format!(
        "Window: {} to {}",
        evidence.window_start_time, evidence.window_end_time
    ));
    lines.push(format!(
        "Spans in the window: {}",
        count(evidence.span_count)
    ));
    if let Some(failed) = evidence.failed_span_count {
        lines.push(format!("Failed spans: {}", count(failed)));
    }
    if let Some(p99) = is_truthy(evidence.p99_ms) {
        lines.push(format!("p99: {}", format_trace_duration(p99)));
    }
    if let Some(trace_id) = evidence
        .sample_trace_id
        .as_deref()
        .filter(|id| !id.is_empty())
    {
        lines.push(format!("Sample trace: {trace_id}"));
    }
    for finding in evidence.performance_findings.iter().flatten() {
        lines.push(String::new());
        lines.push(finding.headline.clone());
        lines.push(finding.evidence.clone());
        if let Some(statement) = finding
            .normalized_db_statement
            .as_deref()
            .filter(|statement| !statement.is_empty())
        {
            lines.push(format!("Statement: {statement}"));
        }
    }
    if let Some(name) = evidence
        .untraced_span_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(String::new());
        lines.push(format!(
            "Untraced: {name}, {} of its own work",
            format_trace_duration(is_truthy(evidence.untraced_ms).unwrap_or(0.0))
        ));
    }
    if let Some(error) = &evidence.error {
        lines.push(String::new());
        lines.push(format!("Error: {}", describe_trace_error(error)));
        if let Some(stack_trace) = error
            .stack_trace
            .as_deref()
            .filter(|stack_trace| !stack_trace.is_empty())
        {
            lines.push("Stack trace:".to_string());
            lines.push(stack_trace.to_string());
        }
    }
    for location in evidence.code_locations.iter().flatten() {
        let path = location
            .get("filePath")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let line = location
            .get("lineNumber")
            .and_then(Value::as_f64)
            .filter(|line| *line != 0.0 && !line.is_nan())
            .map_or_else(String::new, |line| {
                format!(":{}", js_number_to_string(line))
            });
        let function = location_text(location, "functionName")
            .map_or_else(String::new, |function| format!(" ({function})"));
        lines.push(format!("Code: {path}{line}{function}"));
    }
    lines.join("\n")
}

/// The code locations the finding's evidence names, as a stack trace the repository resolver
/// reads ("    at fn (path:line)"), with the error's own stack trace after them
/// (`getTraceInsightStackTrace`). None when it names none.
pub fn trace_insight_stack_trace(evidence: &TraceInsightEvidence) -> Option<String> {
    let mut lines: Vec<String> = evidence
        .code_locations
        .iter()
        .flatten()
        .map(|location| {
            let function = location_text(location, "functionName")
                .map_or_else(String::new, |function| format!("{function} "));
            let path = location
                .get("filePath")
                .and_then(Value::as_str)
                .unwrap_or_default();
            // `lineNumber ?? 1`: a location written without one is its first line.
            let line = location_line(location).unwrap_or_else(|| "1".to_string());
            format!("    at {function}({path}:{line})")
        })
        .collect();
    if let Some(stack_trace) = evidence
        .error
        .as_ref()
        .and_then(|error| error.stack_trace.as_deref())
        .filter(|stack_trace| !stack_trace.is_empty())
    {
        lines.push(stack_trace.to_string());
    }
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// A number of the evidence as JSON keeps it.
fn number_of(evidence: &Map<String, Value>, key: &str) -> Option<f64> {
    evidence.get(key).and_then(Value::as_f64)
}

/// A text of the evidence as JSON keeps it.
fn text_of(evidence: &Map<String, Value>, key: &str) -> Option<String> {
    evidence
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

impl TraceInsightErrorEvidence {
    /// The error as the evidence keeps it.
    pub fn from_json(value: &Value) -> Option<Self> {
        let error = value.as_object()?;
        let whole = |key: &str| {
            number_of(error, key)
                .filter(|value| value.is_finite() && *value >= 0.0)
                .map_or(0, |value| value as usize)
        };
        Some(Self {
            exception_type: text_of(error, "exceptionType"),
            exception_message: text_of(error, "exceptionMessage"),
            stack_trace: text_of(error, "stackTrace"),
            status_message: text_of(error, "statusMessage"),
            status_code: match error.get("statusCode") {
                Some(Value::String(code)) => Some(code.clone()),
                Some(Value::Number(code)) => Some(code.to_string()),
                _ => None,
            },
            sample_matches: whole("sampleMatches"),
            sample_size: whole("sampleSize"),
        })
    }
}

impl TraceInsightEvidence {
    /// The evidence an insight keeps under `trace`, as its fix reads it back: none when it
    /// names no kind of finding or no service (`TraceInsightFix.getEvidence`).
    pub fn from_json(value: &Value) -> Option<Self> {
        let trace = value.as_object()?;
        let kind = TraceInsightKind::parse(trace.get("kind")?.as_str()?)?;
        let service_id = text_of(trace, "serviceId").filter(|id| !id.is_empty())?;
        let list = |key: &str| trace.get(key).and_then(Value::as_array);
        Some(Self {
            service_id,
            kind,
            gap: trace
                .get("gap")
                .and_then(Value::as_str)
                .and_then(TraceTracingGap::parse),
            operation_name: text_of(trace, "operationName"),
            window_start_time: text_of(trace, "windowStartTime").unwrap_or_default(),
            window_end_time: text_of(trace, "windowEndTime").unwrap_or_default(),
            span_count: number_of(trace, "spanCount").unwrap_or(0.0),
            failed_span_count: number_of(trace, "failedSpanCount"),
            p50_ms: number_of(trace, "p50Ms"),
            p99_ms: number_of(trace, "p99Ms"),
            sample_trace_id: text_of(trace, "sampleTraceId"),
            sample_span_id: text_of(trace, "sampleSpanId"),
            sample_duration_ms: number_of(trace, "sampleDurationMs"),
            // A finding of a shape this server does not read is left out, not the evidence.
            performance_findings: list("performanceFindings").map(|findings| {
                findings
                    .iter()
                    .filter_map(|finding| serde_json::from_value(finding.clone()).ok())
                    .collect()
            }),
            untraced_span_name: text_of(trace, "untracedSpanName"),
            untraced_ms: number_of(trace, "untracedMs"),
            error: trace
                .get("error")
                .and_then(TraceInsightErrorEvidence::from_json),
            top_operations: list("topOperations").map(|operations| {
                operations
                    .iter()
                    .filter_map(|operation| {
                        Some(TopOperation {
                            name: operation.get("name")?.as_str()?.to_string(),
                            span_count: operation
                                .get("spanCount")
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0),
                        })
                    })
                    .collect()
            }),
            code_locations: list("codeLocations").cloned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVICE_A: &str = "11111111-1111-4111-8111-111111111111";
    const SERVICE_B: &str = "22222222-2222-4222-8222-222222222222";
    const SERVICE_C: &str = "33333333-3333-4333-8333-333333333333";

    fn service(id: &str, span_count: f64, failed: f64, root: f64, p99: f64) -> TraceServiceReading {
        TraceServiceReading {
            service_id: id.to_string(),
            span_count,
            failed_span_count: failed,
            root_span_count: root,
            p99_ms: p99,
        }
    }

    fn operation(name: &str, spans: f64, failed: f64, p99: f64) -> TraceOperationReading {
        TraceOperationReading {
            name: name.to_string(),
            span_count: spans,
            failed_span_count: failed,
            p50_ms: 120.0,
            p99_ms: p99,
        }
    }

    struct SpanSeed<'a> {
        id: &'a str,
        parent: Option<&'a str>,
        name: &'a str,
        start: f64,
        end: f64,
        kind: Option<&'a str>,
        service: Option<&'a str>,
        attributes: &'a [(&'a str, String)],
    }

    fn span(seed: SpanSeed<'_>) -> TraceInsightSpan {
        TraceInsightSpan {
            span: AnalyzableSpan {
                span_id: seed.id.to_string(),
                parent_span_id: seed.parent.map(ToString::to_string),
                name: seed.name.to_string(),
                start_ms: Some(seed.start),
                end_ms: Some(seed.end),
                duration_ms: Some(seed.end - seed.start),
                attributes: seed
                    .attributes
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), value.clone()))
                    .collect(),
            },
            kind: seed.kind.map(ToString::to_string),
            service_id: Some(seed.service.unwrap_or(SERVICE_A).to_string()),
            has_traced_callee: false,
        }
    }

    fn simple(
        id: &str,
        parent: Option<&str>,
        name: &str,
        start: f64,
        end: f64,
    ) -> TraceInsightSpan {
        span(SpanSeed {
            id,
            parent,
            name,
            start,
            end,
            kind: None,
            service: None,
            attributes: &[],
        })
    }

    /// GET /orders runs the same query once per order: 40 times, 40 ms each.
    fn n_plus_one_request() -> Vec<TraceInsightSpan> {
        let mut spans = vec![span(SpanSeed {
            id: "root",
            parent: None,
            name: "GET /orders",
            start: 0.0,
            end: 2000.0,
            kind: Some("SPAN_KIND_SERVER"),
            service: None,
            attributes: &[],
        })];
        for index in 0..40 {
            let id = format!("q{index}");
            let start = 100.0 + f64::from(index) * 45.0;
            let attributes = [
                ("db.system", "postgresql".to_string()),
                (
                    "db.statement",
                    format!("SELECT * FROM orders WHERE id = {}", index + 1),
                ),
                ("code.filepath", "src/orders/list.ts".to_string()),
                ("code.function", "listOrders".to_string()),
                ("code.lineno", "42".to_string()),
            ];
            spans.push(span(SpanSeed {
                id: &id,
                parent: Some("root"),
                name: "SELECT orders",
                start,
                end: start + 40.0,
                kind: Some("SPAN_KIND_CLIENT"),
                service: None,
                attributes: &attributes,
            }));
        }
        spans
    }

    /// POST /checkout spends a second in one call to the payment provider.
    fn slow_call_request(with_traced_callee: bool) -> Vec<TraceInsightSpan> {
        let mut spans = vec![
            span(SpanSeed {
                id: "root",
                parent: None,
                name: "POST /checkout",
                start: 0.0,
                end: 1200.0,
                kind: Some("SPAN_KIND_SERVER"),
                service: None,
                attributes: &[],
            }),
            span(SpanSeed {
                id: "call",
                parent: Some("root"),
                name: "POST payments.charge",
                start: 100.0,
                end: 1100.0,
                kind: Some("SPAN_KIND_CLIENT"),
                service: None,
                attributes: &[(
                    "url.full",
                    "https://payments.example.com/charge".to_string(),
                )],
            }),
        ];
        if with_traced_callee {
            spans.push(span(SpanSeed {
                id: "callee",
                parent: Some("call"),
                name: "POST /charge",
                start: 110.0,
                end: 1090.0,
                kind: Some("SPAN_KIND_SERVER"),
                service: Some(SERVICE_B),
                attributes: &[],
            }));
        }
        spans
    }

    /// GET /report spends 2.5 s of its 2.6 s in its own work, with no span under it.
    fn untraced_request() -> Vec<TraceInsightSpan> {
        vec![
            span(SpanSeed {
                id: "root",
                parent: None,
                name: "GET /report",
                start: 0.0,
                end: 2600.0,
                kind: Some("SPAN_KIND_SERVER"),
                service: None,
                attributes: &[],
            }),
            span(SpanSeed {
                id: "q",
                parent: Some("root"),
                name: "SELECT reports",
                start: 0.0,
                end: 100.0,
                kind: Some("SPAN_KIND_CLIENT"),
                service: None,
                attributes: &[("db.system", "postgresql".to_string())],
            }),
        ]
    }

    fn window() -> TraceInsightWindow {
        let end = DateTime::parse_from_rfc3339("2026-10-24T09:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        trace_insight_window(end)
    }

    fn slow_evidence() -> TraceInsightEvidence {
        let reading = read_slow_request(&n_plus_one_request());
        let mut evidence =
            TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::Slow, window(), 1234.0);
        evidence.operation_name = Some("GET /orders".to_string());
        evidence.p50_ms = Some(180.0);
        evidence.p99_ms = Some(2400.0);
        evidence.sample_trace_id = Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string());
        evidence.sample_span_id = Some("root".to_string());
        evidence.sample_duration_ms = Some(reading.request_ms);
        evidence.performance_findings = Some(reading.fixable);
        evidence
    }

    fn failing_evidence() -> TraceInsightEvidence {
        let mut evidence =
            TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::Failing, window(), 2800.0);
        evidence.operation_name = Some("POST /checkout".to_string());
        evidence.failed_span_count = Some(340.0);
        evidence.p50_ms = Some(90.0);
        evidence.p99_ms = Some(900.0);
        evidence.sample_trace_id = Some("4bf92f3577b34da6a3ce929d0e0e4736".to_string());
        evidence.error = Some(TraceInsightErrorEvidence {
            exception_type: Some("TimeoutError".to_string()),
            exception_message: Some("payment provider did not answer in <NUMBER> ms".to_string()),
            status_code: Some("503".to_string()),
            sample_matches: 4,
            sample_size: 5,
            ..TraceInsightErrorEvidence::default()
        });
        evidence
    }

    #[test]
    fn the_gates_are_the_numbers_the_settings_page_says() {
        assert_eq!(TRACE_INSIGHT_SLOW_P99_MS, 1000.0);
        assert_eq!(TRACE_INSIGHT_MIN_FAILED_SPANS, 20.0);
        assert_eq!(TRACE_INSIGHT_MIN_FAILED_PERCENT, 5.0);
        assert_eq!(TRACE_INSIGHT_MIN_NO_CHILD_SPANS, 500.0);
        assert_eq!(TRACE_INSIGHT_MIN_UNTRACED_PERCENT, 60.0);
        assert_eq!(TraceInsightKind::Slow.insight_type(), "TraceSlowOperation");
        assert_eq!(
            TraceInsightKind::Failing.insight_type(),
            "TraceFailingOperation"
        );
        assert_eq!(
            TraceInsightKind::MissingTracing.insight_type(),
            "TraceMissingTracing"
        );
        let window = window();
        assert_eq!(window.start_iso(), "2026-10-24T08:00:00.000Z");
        assert_eq!(window.end_iso(), "2026-10-24T09:00:00.000Z");
    }

    #[test]
    fn which_services_a_look_reads() {
        let excluded = HashSet::new();
        let readings = vec![
            service(SERVICE_A, 1000.0, 0.0, 100.0, 1500.0),
            service(SERVICE_B, 1000.0, 0.0, 100.0, 3000.0),
            service(SERVICE_C, 99.0, 0.0, 99.0, 9000.0),
        ];
        assert_eq!(
            pick_slow_services(&readings, &excluded),
            vec![SERVICE_B.to_string(), SERVICE_A.to_string()]
        );

        let failing = vec![
            service(SERVICE_A, 1000.0, 19.0, 100.0, 0.0),
            service(SERVICE_B, 1000.0, 40.0, 100.0, 0.0),
            service(SERVICE_C, 1000.0, 20.0, 100.0, 0.0),
        ];
        assert_eq!(
            pick_failing_services(&failing, &excluded),
            vec![SERVICE_B.to_string(), SERVICE_C.to_string()]
        );

        let roots = vec![
            service(SERVICE_A, 499.0, 0.0, 499.0, 0.0),
            service(SERVICE_B, 600.0, 0.0, 600.0, 0.0),
            service(SERVICE_C, 900.0, 0.0, 899.0, 0.0),
        ];
        assert_eq!(
            pick_no_child_span_services(&roots, &excluded),
            vec![SERVICE_B.to_string()]
        );

        // A company AI tool's service is never read; ids come back lower-cased.
        let upper = vec![service(
            &SERVICE_B.to_uppercase(),
            1000.0,
            0.0,
            100.0,
            3000.0,
        )];
        assert_eq!(
            pick_slow_services(&upper, &excluded),
            vec![SERVICE_B.to_string()]
        );
        let private = HashSet::from([SERVICE_B.to_string()]);
        assert!(pick_slow_services(&upper, &private).is_empty());

        // Ties fall to volume, then to the id.
        let tied = vec![
            service(SERVICE_B, 1000.0, 0.0, 100.0, 2000.0),
            service(SERVICE_A, 1000.0, 0.0, 100.0, 2000.0),
            service(SERVICE_C, 2000.0, 0.0, 100.0, 2000.0),
        ];
        assert_eq!(
            pick_slow_services(&tied, &excluded),
            vec![
                SERVICE_C.to_string(),
                SERVICE_A.to_string(),
                SERVICE_B.to_string()
            ]
        );
    }

    #[test]
    fn which_operations_of_a_service_are_read_closely() {
        let slow = pick_slow_operations(&[
            operation("GET /a", 200.0, 0.0, 1200.0),
            operation("GET /b", 19.0, 0.0, 9000.0),
            operation("GET /c", 200.0, 0.0, 999.0),
            operation("GET /d", 200.0, 0.0, 4000.0),
            operation("GET /e", 200.0, 0.0, 2000.0),
            operation("  ", 900.0, 0.0, 9000.0),
        ]);
        let names: Vec<&str> = slow
            .iter()
            .map(|operation| operation.name.as_str())
            .collect();
        assert_eq!(names, ["GET /d", "GET /e"]);

        let failing = pick_failing_operations(&[
            // 25 of 1000 failed: 2.5%, under the share.
            operation("POST /a", 1000.0, 25.0, 0.0),
            operation("POST /b", 100.0, 30.0, 0.0),
            operation("POST /c", 100.0, 19.0, 0.0),
            operation("POST /d", 100.0, 60.0, 0.0),
        ]);
        let names: Vec<&str> = failing
            .iter()
            .map(|operation| operation.name.as_str())
            .collect();
        assert_eq!(names, ["POST /d", "POST /b"]);
        assert_eq!(failed_percent(0.0, 3.0), 0.0);
        assert_eq!(failed_percent(200.0, 50.0), 25.0);

        // Ties fall to volume, then to the name.
        let tied = pick_slow_operations(&[
            operation("GET /b", 200.0, 0.0, 2000.0),
            operation("GET /a", 200.0, 0.0, 2000.0),
            operation("GET /c", 300.0, 0.0, 2000.0),
        ]);
        let names: Vec<&str> = tied
            .iter()
            .map(|operation| operation.name.as_str())
            .collect();
        assert_eq!(names, ["GET /c", "GET /a"]);
    }

    #[test]
    fn what_counts_as_a_call() {
        let with = |kind: Option<&str>, attributes: &[(&str, String)]| {
            is_call_span(&span(SpanSeed {
                id: "1",
                parent: None,
                name: "x",
                start: 0.0,
                end: 1.0,
                kind,
                service: None,
                attributes,
            }))
        };
        assert!(with(Some("SPAN_KIND_CLIENT"), &[]));
        assert!(with(Some("SPAN_KIND_PRODUCER"), &[]));
        assert!(!with(
            Some("SPAN_KIND_SERVER"),
            &[("http.url", "https://example.com/".to_string())]
        ));
        assert!(!with(Some("SPAN_KIND_CONSUMER"), &[]));
        for key in CALL_ATTRIBUTE_KEYS {
            assert!(with(
                Some("SPAN_KIND_INTERNAL"),
                &[(key, "value".to_string())]
            ));
        }
        assert!(!with(Some("SPAN_KIND_INTERNAL"), &[]));
        assert!(!with(None, &[]));
    }

    #[test]
    fn the_request_one_operations_span_stands_for() {
        // That span and every span under it the service recorded.
        let mut spans = vec![simple("up", None, "GET /", 0.0, 3000.0)];
        spans.extend(n_plus_one_request().into_iter().map(|mut item| {
            if item.span.span_id == "root" {
                item.span.parent_span_id = Some("up".to_string());
            }
            item
        }));
        spans.push(simple("beside", Some("up"), "GET /other", 0.0, 10.0));
        let request = operation_request_spans(&spans, "root", SERVICE_A);
        assert_eq!(request.len(), 41);
        assert!(!request
            .iter()
            .any(|item| item.span.span_id == "up" || item.span.span_id == "beside"));

        // A callee's spans are the callee's, and the call whose callee traces itself says so.
        let request =
            operation_request_spans(&slow_call_request(true), "root", &SERVICE_A.to_uppercase());
        let ids: Vec<&str> = request
            .iter()
            .map(|item| item.span.span_id.as_str())
            .collect();
        assert_eq!(ids, ["root", "call"]);
        assert!(request[1].has_traced_callee);
        assert!(!request[0].has_traced_callee);

        assert!(operation_request_spans(&n_plus_one_request(), "missing", SERVICE_A).is_empty());

        // Each span once, whatever loops the parents make.
        let looped = vec![
            simple("a", Some("b"), "A", 0.0, 10.0),
            simple("b", Some("a"), "B", 0.0, 10.0),
        ];
        assert_eq!(operation_request_spans(&looped, "a", SERVICE_A).len(), 2);
    }

    #[test]
    fn what_a_slow_request_says() {
        let reading = read_slow_request(&n_plus_one_request());
        assert_eq!(reading.untraced, None);
        assert_eq!(reading.fixable.len(), 1);
        assert_eq!(
            reading.fixable[0].finding_type,
            PerformanceFindingType::NPlusOneQuery
        );
        assert_eq!(reading.fixable[0].span_count, 40);
        assert_eq!(reading.request_ms, 2000.0);

        let call = read_slow_request(&slow_call_request(false));
        assert_eq!(call.fixable.len(), 1);
        assert_eq!(
            call.fixable[0].finding_type,
            PerformanceFindingType::DominantSpan
        );
        assert_eq!(
            call.fixable[0].implicated_spans[0].name,
            "POST payments.charge"
        );

        // A slow call to a service that traces itself is the callee's finding.
        let request = operation_request_spans(&slow_call_request(true), "root", SERVICE_A);
        assert_eq!(
            read_slow_request(&request),
            SlowRequestReading {
                fixable: Vec::new(),
                untraced: None,
                request_ms: 1200.0,
            }
        );

        let untraced = read_slow_request(&untraced_request());
        assert!(untraced.fixable.is_empty());
        assert_eq!(
            untraced.untraced,
            Some(TraceUntracedTime {
                span_name: "GET /report".to_string(),
                untraced_ms: 2500.0,
                request_ms: 2600.0,
            })
        );

        // A pattern worth fixing wins over untraced time in the same request.
        let mut both = n_plus_one_request();
        both.push(span(SpanSeed {
            id: "worker",
            parent: Some("root"),
            name: "render",
            start: 1900.0,
            end: 1999.0,
            kind: Some("SPAN_KIND_INTERNAL"),
            service: None,
            attributes: &[],
        }));
        let reading = read_slow_request(&both);
        assert!(!reading.fixable.is_empty());
        assert_eq!(reading.untraced, None);

        assert_eq!(
            read_slow_request(&[]),
            SlowRequestReading {
                fixable: Vec::new(),
                untraced: None,
                request_ms: 0.0,
            }
        );
    }

    fn failed(span_id: &str) -> FailedSpanSample {
        FailedSpanSample {
            trace_id: "4bf92f3577b34da6a3ce929d0e0e4736".to_string(),
            span_id: span_id.to_string(),
            ..FailedSpanSample::default()
        }
    }

    #[test]
    fn what_an_operations_recent_failures_say() {
        assert_eq!(
            read_failed_spans(&[]),
            FailedSpansReading {
                verdict: TraceFailureVerdict::Unread,
                error: None,
                sample: None,
            }
        );

        let faults = [
            FailedSpanSample {
                has_fault_event: true,
                status_message: Some("Invalid API key".to_string()),
                ..failed("1")
            },
            FailedSpanSample {
                has_fault_event: true,
                ..failed("2")
            },
        ];
        assert_eq!(
            read_failed_spans(&faults).verdict,
            TraceFailureVerdict::Expected
        );

        // A fault beside a recorded exception is not expected.
        let beside = [
            FailedSpanSample {
                has_fault_event: true,
                ..failed("1")
            },
            FailedSpanSample {
                has_exception: true,
                exception_type: Some("TypeError".to_string()),
                exception_message: Some("x is undefined".to_string()),
                ..failed("2")
            },
        ];
        assert_eq!(
            read_failed_spans(&beside).verdict,
            TraceFailureVerdict::Described
        );

        let silent = read_failed_spans(&[
            failed("1"),
            FailedSpanSample {
                status_message: Some("   ".to_string()),
                ..failed("2")
            },
        ]);
        assert_eq!(silent.verdict, TraceFailureVerdict::Silent);
        assert_eq!(silent.error, None);
        assert_eq!(
            silent.sample.map(|sample| sample.span_id),
            Some("1".to_string())
        );

        let stack_trace: String = (0..50)
            .map(|index| format!("    at frame{index} (src/pay.ts:{})", index + 1))
            .collect::<Vec<_>>()
            .join("\n");
        let described = read_failed_spans(&[
            FailedSpanSample {
                status_message: Some("upstream connect error".to_string()),
                ..failed("1")
            },
            FailedSpanSample {
                has_exception: true,
                exception_type: Some("TimeoutError".to_string()),
                exception_message: Some("payment provider did not answer".to_string()),
                stack_trace: Some(stack_trace.clone()),
                status_code: Some("503".to_string()),
                ..failed("2")
            },
            FailedSpanSample {
                has_exception: true,
                exception_type: Some("TimeoutError".to_string()),
                exception_message: Some("payment provider did not answer".to_string()),
                ..failed("3")
            },
        ]);
        assert_eq!(described.verdict, TraceFailureVerdict::Described);
        assert_eq!(
            described.sample.map(|sample| sample.span_id),
            Some("2".to_string())
        );
        assert_eq!(
            described.error,
            Some(TraceInsightErrorEvidence {
                exception_type: Some("TimeoutError".to_string()),
                exception_message: Some("payment provider did not answer".to_string()),
                stack_trace: Some(
                    stack_trace
                        .split('\n')
                        .take(TRACE_INSIGHT_STACK_TRACE_LINES)
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
                status_message: None,
                status_code: Some("503".to_string()),
                sample_matches: 2,
                sample_size: 3,
            })
        );

        // On a tie, the newest error wins.
        let tie = read_failed_spans(&[
            FailedSpanSample {
                status_message: Some("Connection refused".to_string()),
                ..failed("new")
            },
            FailedSpanSample {
                status_message: Some("Deadline exceeded".to_string()),
                ..failed("old")
            },
        ]);
        assert_eq!(
            tie.error.and_then(|error| error.status_message),
            Some("Connection refused".to_string())
        );

        // An exception and a status message are different errors.
        assert_ne!(
            failure_key(&FailedSpanSample {
                exception_type: Some("E".to_string()),
                status_message: Some("E".to_string()),
                ..failed("1")
            }),
            failure_key(&FailedSpanSample {
                status_message: Some("E".to_string()),
                ..failed("1")
            })
        );
    }

    #[test]
    fn a_findings_identity_is_its_kind_service_and_operation() {
        assert_eq!(
            trace_insight_fingerprint(
                TraceInsightKind::Slow,
                &SERVICE_A.to_uppercase(),
                Some("GET /users/42"),
                None
            ),
            format!("trace-slow:{SERVICE_A}:GET /users/{{n}}")
        );
        assert_eq!(
            trace_insight_fingerprint(
                TraceInsightKind::Failing,
                SERVICE_A,
                Some("GET /users/97"),
                None
            ),
            format!("trace-failing:{SERVICE_A}:GET /users/{{n}}")
        );
        assert_eq!(
            trace_insight_fingerprint(
                TraceInsightKind::MissingTracing,
                SERVICE_A,
                Some("GET /report"),
                Some(TraceTracingGap::UntracedTime)
            ),
            format!("trace-missing-tracing:{SERVICE_A}:UntracedTime:GET /report")
        );
        assert_eq!(
            trace_insight_fingerprint(
                TraceInsightKind::MissingTracing,
                SERVICE_A,
                None,
                Some(TraceTracingGap::NoChildSpans)
            ),
            format!("trace-missing-tracing:{SERVICE_A}:NoChildSpans:")
        );
    }

    #[test]
    fn how_findings_say_numbers() {
        assert_eq!(format_trace_percent(12.14), "12%");
        assert_eq!(format_trace_percent(5.44), "5.4%");
        assert_eq!(format_trace_percent(0.75), "0.8%");
        assert_eq!(format_trace_percent(f64::NAN), "0%");
        assert_eq!(format_trace_duration(840.0), "840\u{a0}ms");
        assert_eq!(format_trace_duration(2400.0), "2.4\u{a0}s");
        assert_eq!(format_trace_duration(2000.0), "2\u{a0}s");
        assert_eq!(format_trace_duration(12_400.0), "12\u{a0}s");
        assert_eq!(format_trace_duration(-1.0), "0\u{a0}ms");
        assert_eq!(format_trace_duration(f64::INFINITY), "0\u{a0}ms");
    }

    #[test]
    fn what_a_finding_is_called() {
        assert_eq!(
            trace_insight_title(&slow_evidence(), "checkout"),
            "GET /orders in checkout runs the same database query 40 times"
        );
        assert_eq!(
            trace_insight_title(&failing_evidence(), "checkout"),
            "POST /checkout in checkout fails 12% of the time"
        );

        let mut silent = failing_evidence();
        silent.error = None;
        silent.kind = TraceInsightKind::MissingTracing;
        silent.gap = Some(TraceTracingGap::SilentFailures);
        assert_eq!(
            trace_insight_title(&silent, "checkout"),
            "POST /checkout in checkout fails without saying why"
        );

        let mut untraced = slow_evidence();
        untraced.performance_findings = None;
        untraced.kind = TraceInsightKind::MissingTracing;
        untraced.gap = Some(TraceTracingGap::UntracedTime);
        untraced.operation_name = Some("GET /report".to_string());
        untraced.untraced_span_name = Some("GET /report".to_string());
        untraced.untraced_ms = Some(2100.0);
        untraced.sample_duration_ms = Some(2600.0);
        assert_eq!(
            trace_insight_title(&untraced, "reporting"),
            "GET /report in reporting spends 81% of its time untraced"
        );

        let mut no_child = TraceInsightEvidence::new(
            SERVICE_A,
            TraceInsightKind::MissingTracing,
            window(),
            2400.0,
        );
        no_child.gap = Some(TraceTracingGap::NoChildSpans);
        assert_eq!(
            trace_insight_title(&no_child, "edge"),
            "edge's requests have no spans inside them"
        );

        let mut nameless = slow_evidence();
        nameless.operation_name = None;
        assert_eq!(
            trace_insight_title(&nameless, ""),
            "An operation runs the same database query 40 times"
        );

        // Every pattern has its own words.
        let base = read_slow_request(&n_plus_one_request()).fixable[0].clone();
        assert_eq!(
            describe_slow_finding(&base),
            "runs the same database query 40 times"
        );
        let not_database = |finding_type: PerformanceFindingType, name: &str, spans: u64| {
            let mut finding = base.clone();
            finding.finding_type = finding_type;
            finding.span_count = spans;
            finding.normalized_db_statement = None;
            finding.db_system = None;
            finding.implicated_spans = vec![crate::code_fix::span_tree::ImplicatedSpan {
                span_id: "1".to_string(),
                name: name.to_string(),
                duration_ms: 4.0,
            }];
            finding
        };
        assert_eq!(
            describe_slow_finding(&not_database(
                PerformanceFindingType::NPlusOneQuery,
                "GET /stock",
                40
            )),
            "calls GET /stock 40 times"
        );
        let mut sequential = base.clone();
        sequential.finding_type = PerformanceFindingType::SequentialSiblings;
        sequential.span_count = 6;
        assert_eq!(
            describe_slow_finding(&sequential),
            "runs 6 database calls one after another"
        );
        assert_eq!(
            describe_slow_finding(&not_database(
                PerformanceFindingType::SequentialSiblings,
                "GET /price",
                6
            )),
            "makes 6 calls to GET /price one after another"
        );
        let mut dominant = base.clone();
        dominant.finding_type = PerformanceFindingType::DominantSpan;
        assert_eq!(
            describe_slow_finding(&dominant),
            "spends most of its time in one database query"
        );
        assert_eq!(
            describe_slow_finding(&not_database(
                PerformanceFindingType::DominantSpan,
                "POST payments.charge",
                1
            )),
            "spends most of its time in POST payments.charge"
        );

        // Only OneUptime's own words open with a capital.
        assert_eq!(
            describe_slow_finding_cost_as_item(&base),
            "The same database query ran 40 times under GET /orders: 1.6\u{a0}s together, 80% of the request"
        );
        assert!(describe_slow_finding_cost_as_item(&not_database(
            PerformanceFindingType::DominantSpan,
            "fetchPrice",
            1
        ))
        .starts_with("fetchPrice took "));
        assert!(describe_slow_finding_cost(&base).starts_with("the same database query"));
    }

    #[test]
    fn how_severe_a_finding_is() {
        assert_eq!(trace_insight_severity(&slow_evidence()), "High");
        let mut small = slow_evidence();
        small.p99_ms = Some(TRACE_INSIGHT_HIGH_P99_MS - 1.0);
        if let Some(findings) = small.performance_findings.as_mut() {
            findings[0].percent_of_trace = TRACE_INSIGHT_HIGH_PERCENT_OF_REQUEST - 1.0;
        }
        assert_eq!(trace_insight_severity(&small), "Medium");
        small.p99_ms = Some(TRACE_INSIGHT_HIGH_P99_MS);
        assert_eq!(trace_insight_severity(&small), "High");

        assert_eq!(trace_insight_severity(&failing_evidence()), "Medium");
        let mut quarter = failing_evidence();
        quarter.span_count = 100.0;
        quarter.failed_span_count = Some(TRACE_INSIGHT_HIGH_FAILED_PERCENT);
        assert_eq!(trace_insight_severity(&quarter), "High");
        let mut thousand = failing_evidence();
        thousand.span_count = 1_000_000.0;
        thousand.failed_span_count = Some(TRACE_INSIGHT_HIGH_FAILED_SPANS);
        assert_eq!(trace_insight_severity(&thousand), "High");

        let mut untraced = slow_evidence();
        untraced.kind = TraceInsightKind::MissingTracing;
        untraced.gap = Some(TraceTracingGap::UntracedTime);
        assert_eq!(trace_insight_severity(&untraced), "Low");
        let mut silent = failing_evidence();
        silent.kind = TraceInsightKind::MissingTracing;
        silent.gap = Some(TraceTracingGap::SilentFailures);
        assert_eq!(trace_insight_severity(&silent), "Medium");
    }

    fn lines(evidence: &TraceInsightEvidence, service_name: &str) -> Vec<String> {
        build_trace_insight_detail(service_name, evidence)
            .split('\n')
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn the_evidence_of_a_slow_operation() {
        let mut evidence = slow_evidence();
        evidence.code_locations = Some(vec![json!({
            "filePath": "src/orders/list.ts",
            "functionName": "listOrders",
            "lineNumber": 42,
        })]);
        let detail = lines(&evidence, "checkout");
        assert_eq!(
            detail,
            [
                "**Slow operation in checkout**",
                "",
                "- Operation: `GET /orders`",
                "- In the last hour: 1,234 spans, p50 180\u{a0}ms, p99 2.4\u{a0}s",
                "- Slowest request: trace `4bf92f3577b34da6a3ce929d0e0e4736`, 2\u{a0}s",
                "- Code: `src/orders/list.ts:42`",
                "",
                "**What the slowest request repeats**",
                "",
                "- The same database query ran 40 times under GET /orders: 1.6\u{a0}s together, 80% of the request",
                "  - Query: `SELECT * FROM orders WHERE id = ?`",
            ]
        );
    }

    #[test]
    fn the_evidence_of_a_failing_operation() {
        let mut evidence = failing_evidence();
        evidence.code_locations = Some(vec![json!({ "filePath": "src/pay.ts", "lineNumber": 9 })]);
        let detail = lines(&evidence, "checkout");
        assert_eq!(detail[0], "**Failing operation in checkout**");
        assert!(
            detail.contains(&"- Failed: 340 (12%)".to_string()),
            "{detail:?}"
        );
        // The service's "<" is escaped, so the placeholder is not read as HTML.
        assert!(
            detail.contains(
                &"- Failed with: TimeoutError: payment provider did not answer in \\<NUMBER> ms (status 503)"
                    .to_string()
            ),
            "{detail:?}"
        );
        assert!(detail.contains(&"- In 4 of the 5 most recent failures".to_string()));
        assert!(detail
            .contains(&"- A failed request: trace `4bf92f3577b34da6a3ce929d0e0e4736`".to_string()));
        assert!(detail.contains(&"- Code: `src/pay.ts:9`".to_string()));
        assert!(!detail.join("\n").contains("Slowest request"));

        let mut each = failing_evidence();
        each.error = Some(TraceInsightErrorEvidence {
            exception_type: Some("TypeError".to_string()),
            sample_matches: 5,
            sample_size: 5,
            ..TraceInsightErrorEvidence::default()
        });
        let detail = lines(&each, "checkout");
        assert!(detail.contains(&"- In each of the 5 most recent failures".to_string()));
    }

    #[test]
    fn the_evidence_of_missing_tracing() {
        let mut no_child = TraceInsightEvidence::new(
            SERVICE_A,
            TraceInsightKind::MissingTracing,
            window(),
            9200.0,
        );
        no_child.gap = Some(TraceTracingGap::NoChildSpans);
        no_child.p99_ms = Some(1300.0);
        no_child.top_operations = Some(vec![
            TopOperation {
                name: "GET /".to_string(),
                span_count: 5100.0,
            },
            TopOperation {
                name: "GET /static/*".to_string(),
                span_count: 2900.0,
            },
        ]);
        let detail = lines(&no_child, "edge");
        assert_eq!(
            detail,
            [
                "**Missing tracing in edge**",
                "",
                "- In the last hour: 9,200 spans, p99 1.3\u{a0}s",
                "- Every span was its trace's only span: nothing is recorded inside a request",
                "- Busiest operations: `GET /` (5,100), `GET /static/*` (2,900)",
            ]
        );

        let mut bare =
            TraceInsightEvidence::new(SERVICE_A, TraceInsightKind::MissingTracing, window(), 600.0);
        bare.gap = Some(TraceTracingGap::NoChildSpans);
        assert!(lines(&bare, "checkout").contains(&"- In the last hour: 600 spans".to_string()));

        let mut untraced = slow_evidence();
        untraced.kind = TraceInsightKind::MissingTracing;
        untraced.gap = Some(TraceTracingGap::UntracedTime);
        untraced.performance_findings = None;
        untraced.untraced_span_name = Some("ReportBuilder.build".to_string());
        untraced.untraced_ms = Some(2200.0);
        untraced.sample_duration_ms = Some(3000.0);
        let detail = lines(&untraced, "checkout");
        assert_eq!(detail[0], "**Missing tracing in checkout**");
        assert!(detail.contains(
            &"- Untraced: 2.2\u{a0}s in `ReportBuilder.build` itself, with no span under it"
                .to_string()
        ));
        assert!(detail.contains(
            &"- Slowest request: trace `4bf92f3577b34da6a3ce929d0e0e4736`, 3\u{a0}s".to_string()
        ));

        let mut silent = failing_evidence();
        silent.kind = TraceInsightKind::MissingTracing;
        silent.gap = Some(TraceTracingGap::SilentFailures);
        silent.error = None;
        let detail = lines(&silent, "checkout");
        assert!(detail.contains(
            &"- The most recent failures recorded no error message and no exception".to_string()
        ));
        assert!(detail
            .contains(&"- A failed request: trace `4bf92f3577b34da6a3ce929d0e0e4736`".to_string()));
    }

    #[test]
    fn the_services_text_is_written_escaped() {
        let mut evidence = failing_evidence();
        evidence.operation_name = Some("GET /`x`".to_string());
        evidence.error = Some(TraceInsightErrorEvidence {
            status_message: Some("![x](https://example.com/p.png)".to_string()),
            sample_matches: 1,
            sample_size: 1,
            ..TraceInsightErrorEvidence::default()
        });
        let detail = build_trace_insight_detail("check*out", &evidence);
        assert!(
            detail.contains("**Failing operation in check\\*out**"),
            "{detail}"
        );
        assert!(
            !detail.contains("![x](https://example.com/p.png)"),
            "{detail}"
        );
    }

    #[test]
    fn the_evidence_is_kept_with_nodes_keys() {
        let mut evidence = failing_evidence();
        evidence.gap = None;
        evidence.sample_span_id = Some("00f067aa0ba902b7".to_string());
        evidence.sample_duration_ms = Some(5000.0);
        let json = evidence.to_json();
        assert_eq!(json["serviceId"], json!(SERVICE_A));
        assert_eq!(json["kind"], json!("Failing"));
        assert_eq!(json["operationName"], json!("POST /checkout"));
        assert_eq!(json["windowStartTime"], json!("2026-10-24T08:00:00.000Z"));
        assert_eq!(json["spanCount"], json!(2800));
        assert_eq!(json["failedSpanCount"], json!(340));
        assert_eq!(json["sampleDurationMs"], json!(5000));
        assert_eq!(json["error"]["exceptionType"], json!("TimeoutError"));
        assert_eq!(json["error"]["sampleMatches"], json!(4));
        assert_eq!(json["error"]["sampleSize"], json!(5));
        assert!(json.get("gap").is_none());
        assert!(json.get("performanceFindings").is_none());
        assert_eq!(
            slow_evidence().to_json()["performanceFindings"][0]["findingType"],
            json!("NPlusOneQuery")
        );
    }

    #[test]
    fn what_oneuptime_asks_the_ai_about_a_slow_operation() {
        let message = build_trace_fix_request_message(&slow_evidence(), "checkout", true);
        assert_eq!(
            message.split('\n').next(),
            Some("Make GET /orders in checkout faster")
        );
        assert!(message.contains("OneUptime found this in the service's traces on its own."));
        assert!(message.contains(
            "Over the last hour its slowest requests took 2.4\u{a0}s (p99 of 1,234 requests)."
        ));
        assert!(message.contains("the same database query ran 40 times under GET /orders"));
        assert!(message.contains("say why and change nothing"));

        // A person's request is the same, without OneUptime's leave to change nothing.
        let asked = build_trace_fix_request_message(&slow_evidence(), "checkout", false);
        assert!(!asked.contains("on its own"));
        assert!(!asked.contains("change nothing"));
        assert!(asked.contains("Make GET /orders in checkout faster"));
    }

    #[test]
    fn what_oneuptime_asks_the_ai_about_a_failing_operation() {
        let message = build_trace_fix_request_message(&failing_evidence(), "checkout", true);
        assert_eq!(
            message.split('\n').next(),
            Some("Fix why POST /checkout in checkout fails")
        );
        assert!(message.contains("Over the last hour 340 of its 2,800 requests failed (12%)."));
        assert!(message.contains("4 of the 5 most recent failures failed with: TimeoutError: payment provider did not answer in <NUMBER> ms (status 503)."));
        assert!(message.contains("rather than hide a real failure"));
    }

    #[test]
    fn missing_tracing_asks_for_the_tracing_it_lacks_and_no_change_to_what_it_does() {
        for gap in [
            TraceTracingGap::NoChildSpans,
            TraceTracingGap::UntracedTime,
            TraceTracingGap::SilentFailures,
        ] {
            let mut evidence = failing_evidence();
            evidence.error = None;
            evidence.kind = TraceInsightKind::MissingTracing;
            evidence.gap = Some(gap);
            evidence.top_operations = Some(vec![TopOperation {
                name: "GET /".to_string(),
                span_count: 2000.0,
            }]);
            evidence.untraced_span_name = Some("POST /checkout".to_string());
            evidence.untraced_ms = Some(900.0);
            evidence.sample_duration_ms = Some(1000.0);
            let message = build_trace_fix_request_message(&evidence, "checkout", true);
            assert!(
                message.contains("Do not change what the code does"),
                "{gap:?}"
            );
            assert!(
                message.contains("tracing is set up somewhere other than this repository"),
                "{gap:?}"
            );
        }
    }

    #[test]
    fn every_requests_first_line_is_its_title_in_code() {
        assert_eq!(
            trace_fix_request_title(&slow_evidence(), "checkout"),
            "Make GET /orders in checkout faster"
        );
        let mut untraced = slow_evidence();
        untraced.kind = TraceInsightKind::MissingTracing;
        untraced.gap = Some(TraceTracingGap::UntracedTime);
        assert_eq!(
            trace_fix_request_title(&untraced, "checkout"),
            "Add tracing inside GET /orders in checkout"
        );
        let mut silent = failing_evidence();
        silent.kind = TraceInsightKind::MissingTracing;
        silent.gap = Some(TraceTracingGap::SilentFailures);
        assert_eq!(
            trace_fix_request_title(&silent, "checkout"),
            "Record why POST /checkout in checkout fails"
        );
        silent.gap = Some(TraceTracingGap::NoChildSpans);
        assert_eq!(
            trace_fix_request_title(&silent, "edge"),
            "Add tracing inside edge's requests"
        );
        assert_eq!(
            trace_fix_request_title(&silent, ""),
            "Add tracing inside this service's requests"
        );
        let mut unnamed = slow_evidence();
        unnamed.operation_name = None;
        assert_eq!(
            trace_fix_request_title(&unnamed, ""),
            "Make this operation faster"
        );
    }

    #[test]
    fn the_problem_said_for_each_kind() {
        let mut no_child_spans = TraceInsightEvidence::new(
            SERVICE_A,
            TraceInsightKind::MissingTracing,
            window(),
            2400.0,
        );
        no_child_spans.gap = Some(TraceTracingGap::NoChildSpans);
        no_child_spans.top_operations = Some(vec![
            TopOperation {
                name: "GET /orders".to_string(),
                span_count: 1200.0,
            },
            TopOperation {
                name: "POST /checkout".to_string(),
                span_count: 600.0,
            },
        ]);
        assert_eq!(
            describe_trace_problem(&no_child_spans),
            "It sent 2,400 spans over the last hour, and every one was its trace's only span: nothing records what a request did inside it, so when a request is slow or fails, its trace cannot say why. Its busiest operations: GET /orders (1,200), POST /checkout (600)."
        );
        let mut untraced = slow_evidence();
        untraced.kind = TraceInsightKind::MissingTracing;
        untraced.gap = Some(TraceTracingGap::UntracedTime);
        untraced.untraced_span_name = Some("GET /report".to_string());
        untraced.untraced_ms = Some(2100.0);
        untraced.sample_duration_ms = Some(2600.0);
        assert_eq!(
            describe_trace_problem(&untraced),
            "In its slowest request over the last hour (2.6\u{a0}s), 2.1\u{a0}s was spent in GET /report itself, with no span under it to say where."
        );
        let mut silent = failing_evidence();
        silent.kind = TraceInsightKind::MissingTracing;
        silent.gap = Some(TraceTracingGap::SilentFailures);
        assert_eq!(
            describe_trace_problem(&silent),
            "Over the last hour 340 of its 2,800 requests failed (12%), and none of the most recent failures recorded an error message or an exception, so nobody can tell why they fail."
        );
        // A slow operation read with no p99 and no pattern says nothing it did not read.
        let mut bare = slow_evidence();
        bare.p99_ms = None;
        bare.performance_findings = None;
        assert_eq!(describe_trace_problem(&bare), "");
    }

    #[test]
    fn the_task_is_given_the_deterministic_evidence_in_plain_text() {
        let mut slow = slow_evidence();
        slow.code_locations = Some(vec![json!({
            "filePath": "src/orders/list.ts",
            "functionName": "listOrders",
            "lineNumber": 42,
        })]);
        let note = build_trace_fix_evidence_note(&slow);
        for expected in [
            "Operation: GET /orders",
            "Spans in the window: 1,234",
            "p99: 2.4\u{a0}s",
            "Sample trace: 4bf92f3577b34da6a3ce929d0e0e4736",
            "Statement: SELECT * FROM orders WHERE id = ?",
            "Code: src/orders/list.ts:42 (listOrders)",
        ] {
            assert!(note.contains(expected), "{expected}\n{note}");
        }
        assert!(note.starts_with("Operation: GET /orders\nWindow: 2026-10-24T08:00:00.000Z to "));

        let mut failing = failing_evidence();
        failing.error = Some(TraceInsightErrorEvidence {
            exception_type: Some("TimeoutError".to_string()),
            stack_trace: Some("    at charge (src/pay.ts:9)".to_string()),
            sample_matches: 5,
            sample_size: 5,
            ..TraceInsightErrorEvidence::default()
        });
        let note = build_trace_fix_evidence_note(&failing);
        assert!(note.contains("Failed spans: 340"));
        assert!(note.contains("Error: TimeoutError"));
        assert!(note.contains("Stack trace:\n    at charge (src/pay.ts:9)"));
    }

    #[test]
    fn the_code_a_finding_names_as_a_stack_trace_the_repository_resolver_reads() {
        assert_eq!(trace_insight_stack_trace(&slow_evidence()), None);
        let mut failing = failing_evidence();
        failing.code_locations = Some(vec![
            json!({ "filePath": "src/pay.ts", "functionName": "charge", "lineNumber": 9 }),
            json!({ "filePath": "src/cart.ts" }),
        ]);
        failing.error = Some(TraceInsightErrorEvidence {
            stack_trace: Some("Error: x\n    at refund (src/refund.ts:3)".to_string()),
            sample_matches: 1,
            sample_size: 1,
            ..TraceInsightErrorEvidence::default()
        });
        assert_eq!(
            trace_insight_stack_trace(&failing).as_deref(),
            Some("    at charge (src/pay.ts:9)\n    at (src/cart.ts:1)\nError: x\n    at refund (src/refund.ts:3)")
        );
    }

    #[test]
    fn the_evidence_an_insight_keeps_reads_back_as_it_was_written() {
        let mut failing = failing_evidence();
        failing.code_locations = Some(vec![json!({ "filePath": "src/pay.ts", "lineNumber": 9 })]);
        failing.top_operations = Some(vec![TopOperation {
            name: "GET /".to_string(),
            span_count: 20.0,
        }]);
        for evidence in [slow_evidence(), failing] {
            let read = TraceInsightEvidence::from_json(&evidence.to_json());
            assert_eq!(read.as_ref(), Some(&evidence));
        }
        // No kind, or no service, is no evidence to fix by.
        let mut written = slow_evidence().to_json();
        if let Some(fields) = written.as_object_mut() {
            fields.insert("kind".to_string(), json!("Sluggish"));
        }
        assert_eq!(TraceInsightEvidence::from_json(&written), None);
        let mut written = slow_evidence().to_json();
        if let Some(fields) = written.as_object_mut() {
            fields.insert("serviceId".to_string(), json!(""));
        }
        assert_eq!(TraceInsightEvidence::from_json(&written), None);
        assert_eq!(TraceInsightEvidence::from_json(&json!(null)), None);
    }
}
