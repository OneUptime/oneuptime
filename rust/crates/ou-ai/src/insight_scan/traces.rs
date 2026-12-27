//! The Traces product's AI section's detector (Node's `TraceProblemDetector`): slow operations,
//! failing operations, and the operations and services whose traces cannot say why
//! ([`super::trace_insight`] holds every gate).
//!
//! One look a project an hour, for all three kinds at once, so the same reads serve them and an
//! operation is one finding of the kind that fits it best:
//!
//! 1. every service's span counts and p99 over the hour, from the span table's two per-minute
//!    aggregates - served by projections, cheap whatever the project sends;
//! 2. for a few of the services that pass the gates - three with failures, three slow ones, three
//!    whose spans are all roots - their operations over the hour (one table read of one service),
//!    then, for at most two operations each, their most recent failed spans or their slowest
//!    request's trace (500 spans at most). They take turns ([`super::turns`]), so that every
//!    service past a gate is read.
//!
//! Deterministic: no LLM anywhere here. Read as OneUptime with the project pinned, as every
//! detector: the services whose telemetry holds a company AI tool's private chats are left out,
//! since an insight is read by people who may not read those. The lane's three detectors share
//! the look ([`super::lane_look`]), so it runs once a scan, not three times.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use async_trait::async_trait;
use ou_db_ch::{
    ChParamType, ClickHouseClient, ClickHouseError, ParamOptions, QuerySettings, Statement,
    TimeoutOverflowMode,
};
use ou_telemetry::inventory::js::js_parse_int;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::exception_text::{sanitize_exception_message, sanitize_stack_trace, slice_utf16};
use super::lane_look::LaneLook;
use super::trace_insight::{
    build_trace_insight_detail, operation_request_spans, pick_failing_operations,
    pick_failing_services, pick_no_child_span_services, pick_slow_operations, pick_slow_services,
    read_failed_spans, read_slow_request, trace_insight_fingerprint, trace_insight_severity,
    trace_insight_title, trace_insight_window, FailedSpanSample, TopOperation, TraceFailureVerdict,
    TraceInsightEvidence, TraceInsightKind, TraceInsightSpan, TraceInsightWindow,
    TraceOperationReading, TraceServiceReading, TraceTracingGap, TRACE_INSIGHT_FAILED_SAMPLE_SIZE,
    TRACE_INSIGHT_MAX_FAILING_SERVICES, TRACE_INSIGHT_MAX_FINDINGS_PER_SERVICE,
    TRACE_INSIGHT_MAX_NO_CHILD_SPAN_SERVICES, TRACE_INSIGHT_MAX_SLOW_SERVICES,
    TRACE_INSIGHT_MIN_FAILED_PERCENT, TRACE_INSIGHT_MIN_FAILED_SPANS,
    TRACE_INSIGHT_MIN_OPERATION_SPANS, TRACE_INSIGHT_OPERATION_ROWS,
    TRACE_INSIGHT_STACK_TRACE_LINES, TRACE_INSIGHT_TOP_OPERATIONS,
};
use super::turns::{services_past, PastGate, Turns};
use super::{clickhouse_time, restricted_service_ids, DetectorContext, InsightCandidate};
use crate::code_fix::fix_performance::{code_locations, MAX_ANALYZED_TRACE_SPANS};
use crate::code_fix::span_tree::{normalize_span_name, AnalyzableSpan};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// What a failed span's attributes say it answered with, newest names first.
const STATUS_CODE_ATTRIBUTE_KEYS: [&str; 3] = [
    "http.response.status_code",
    "http.status_code",
    "rpc.grpc.status_code",
];
const FILE_PATH_ATTRIBUTE_KEYS: [&str; 2] = ["code.filepath", "code.file.path"];
const FUNCTION_ATTRIBUTE_KEYS: [&str; 2] = ["code.function", "code.function.name"];
const LINE_ATTRIBUTE_KEYS: [&str; 2] = ["code.lineno", "code.line.number"];

/// Text read off a span is cut before it is sanitized or stored: an error message or a stack
/// trace is whatever the failing code wrote, and may be long.
const MAX_ERROR_TEXT_LENGTH: usize = 2000;
const MAX_STACK_LINE_LENGTH: usize = 500;

/// The services the stage-one reads list, busiest first (`MAX_SERVICES_READ`). The project's
/// hosts and clusters are among them, so there is room for many more than it has services.
pub const MAX_SERVICES_READ: u32 = 10_000;

/// The most rows the span health read groups: a service's spans fall in at most six (three
/// statuses, root or not) (`SPAN_HEALTH_MAX_ROWS`).
const SPAN_HEALTH_MAX_ROWS: u32 = 6 * MAX_SERVICES_READ;

/// The time limit of the two aggregate reads (`LATENCY_PROFILE_MAX_EXECUTION_SECONDS`), and the
/// share of it a latency read that may have been cut short is taken for
/// (`LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO`).
const LATENCY_PROFILE_MAX_EXECUTION_SECONDS: u32 = 45;
const LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO: f64 = 0.9;

/// The time limit of an operations table read (`INTERACTIVE_READ_TIME_LIMIT`).
const INTERACTIVE_READ_TIME_LIMIT_SECONDS: u32 = 45;

/// A service's span counts over the hour (`ServiceSpanHealthRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceSpanHealth {
    /// The service (or host, or cluster), lower-cased.
    pub primary_entity_id: String,
    /// Its spans.
    pub span_count: f64,
    /// Those with an error status.
    pub failed_span_count: f64,
    /// Those that are their trace's root.
    pub root_span_count: f64,
}

/// A service's p99 over the hour (`ServiceLatencyProfileRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceLatency {
    /// The service.
    pub primary_entity_id: String,
    /// Its spans.
    pub count: f64,
    /// Its p99, in milliseconds.
    pub p99_ms: f64,
}

/// Every service's p99 (`ServiceLatencyProfile`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LatencyProfile {
    /// The services, busiest first.
    pub rows: Vec<ServiceLatency>,
    /// The read may have been cut short: a p99 over part of the hour is wrong, not smaller.
    pub is_partial: bool,
}

/// A row of a service's operations table (`TraceAnalyticsTableRow`), as the look reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct OperationRow {
    /// The span name.
    pub name: String,
    /// Its spans.
    pub count: f64,
    /// Those with an error status.
    pub error_count: f64,
    /// Its p50, in milliseconds.
    pub p50_ms: f64,
    /// Its p99, in milliseconds.
    pub p99_ms: f64,
}

/// What a service's operations table is ordered by (`tableSort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationSort {
    /// The slowest first, of those with spans enough for their p99 to mean something.
    P99,
    /// The most failures first, of those that fail often enough to be filed.
    ErrorCount,
    /// The busiest first.
    Count,
}

impl OperationSort {
    /// Its `ORDER BY` (`getAnalyticsTableOrderBy`).
    fn order_by(self) -> &'static str {
        match self {
            Self::P99 => "p99_ms DESC, cnt DESC",
            Self::ErrorCount => "err_cnt DESC, cnt DESC",
            Self::Count => "cnt DESC",
        }
    }

    /// Which operations it lists: the table's few rows are none that a gate leaves out anyway.
    fn having(self) -> String {
        match self {
            Self::P99 => format!(" HAVING cnt >= {TRACE_INSIGHT_MIN_OPERATION_SPANS}"),
            Self::ErrorCount => format!(
                " HAVING err_cnt >= {TRACE_INSIGHT_MIN_FAILED_SPANS} \
                 AND err_cnt * 100 >= cnt * {TRACE_INSIGHT_MIN_FAILED_PERCENT}"
            ),
            Self::Count => String::new(),
        }
    }
}

/// A span, as the look reads it (`Span`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SpanRow {
    /// Its trace.
    pub trace_id: String,
    /// Its id.
    pub span_id: String,
    /// Its parent's id.
    pub parent_span_id: Option<String>,
    /// Its name.
    pub name: String,
    /// Its kind, as stored.
    pub kind: Option<String>,
    /// The service (or host, or cluster) it is of.
    pub primary_entity_id: String,
    /// When it started, in nanoseconds.
    pub start_time_unix_nano: f64,
    /// When it ended.
    pub end_time_unix_nano: f64,
    /// How long it took.
    pub duration_unix_nano: f64,
    /// Its status message.
    pub status_message: Option<String>,
    /// It recorded an exception.
    pub has_exception: bool,
    /// Its events: `name`, `attributes`.
    pub events: Vec<Value>,
    /// Its attributes, as text.
    pub attributes: HashMap<String, String>,
}

/// What the look reads (Node's `TraceAggregationService`, `SpanService`, `ServiceService` and
/// `LlmConversationPrivacy` reads), each as OneUptime with the project pinned.
#[async_trait]
pub trait TraceReads: Send + Sync {
    /// The project's services whose telemetry holds a company AI tool's private chats,
    /// lower-cased.
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String>;

    /// Every service's span counts over the window, busiest first (`getServiceSpanHealth`).
    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: TraceInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String>;

    /// Every service's p99 over the window (`getServiceLatencyProfile`).
    async fn service_latency_profile(
        &self,
        project_id: Uuid,
        window: TraceInsightWindow,
    ) -> Result<LatencyProfile, String>;

    /// The names of the ids that are the project's services, by lower-cased id.
    async fn service_names(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, String>, String>;

    /// One service's operations over the window (`getAnalyticsTable` grouped by name).
    async fn operations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: TraceInsightWindow,
        sort: OperationSort,
        limit: u32,
    ) -> Result<Vec<OperationRow>, String>;

    /// An operation's most recent failed spans in the window.
    async fn failed_spans(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        window: TraceInsightWindow,
        limit: u32,
    ) -> Result<Vec<SpanRow>, String>;

    /// An operation's slowest span in the window.
    async fn slowest_span(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        window: TraceInsightWindow,
    ) -> Result<Option<SpanRow>, String>;

    /// A trace's spans, the earliest first.
    async fn trace_spans(
        &self,
        project_id: Uuid,
        trace_id: &str,
        limit: u32,
    ) -> Result<Vec<SpanRow>, String>;
}

/// Every service's reading from the two aggregates, joined on the service. A latency profile
/// that may be partial is not used: no service is slow this look (`toServiceReadings`).
pub fn to_service_readings(
    health: &[ServiceSpanHealth],
    latency: Option<&[ServiceLatency]>,
) -> Vec<TraceServiceReading> {
    let mut p99_by_service: HashMap<String, f64> = HashMap::new();
    for row in latency.unwrap_or_default() {
        if !row.primary_entity_id.is_empty() {
            p99_by_service.insert(row.primary_entity_id.trim().to_lowercase(), row.p99_ms);
        }
    }
    health
        .iter()
        .map(|row| {
            let service_id = row.primary_entity_id.trim().to_lowercase();
            TraceServiceReading {
                p99_ms: p99_by_service
                    .get(&service_id)
                    .copied()
                    .filter(|p99| *p99 != 0.0 && !p99.is_nan())
                    .unwrap_or(0.0),
                service_id,
                span_count: row.span_count,
                failed_span_count: row.failed_span_count,
                root_span_count: row.root_span_count,
            }
        })
        .collect()
}

/// A row of a service's operations table, as the gates read it (`toOperationReading`).
pub fn to_operation_reading(row: &OperationRow) -> TraceOperationReading {
    TraceOperationReading {
        name: row.name.clone(),
        span_count: row.count,
        failed_span_count: row.error_count,
        p50_ms: row.p50_ms,
        p99_ms: row.p99_ms,
    }
}

/// A value as JavaScript's `String(value).trim()` reads it: empty for null.
fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.trim().to_string(),
        other => other.to_string().trim().to_string(),
    }
}

fn first_attribute(attributes: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .map(|key| attributes.get(*key).map(value_text).unwrap_or_default())
        .find(|value| !value.is_empty())
}

fn first_text_attribute(attributes: &HashMap<String, String>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .map(|key| {
            attributes
                .get(*key)
                .map(|value| value.trim().to_string())
                .unwrap_or_default()
        })
        .find(|value| !value.is_empty())
}

/// `text`, cut to `length` UTF-16 units as JavaScript's `substring` cuts (`cut`).
fn cut(text: &str, length: usize) -> String {
    slice_utf16(text, length).to_string()
}

/// One failed span, as the failing reading reads it: sanitized, cut (`toFailedSpanSample`).
pub fn to_failed_span_sample(span: &SpanRow) -> FailedSpanSample {
    let event_named = |name: &str| {
        span.events
            .iter()
            .find(|event| event.get("name").and_then(Value::as_str) == Some(name))
    };
    let exception = event_named("exception");
    let has_fault_event = event_named("fault").is_some();
    let empty = Map::new();
    let exception_attributes = exception
        .and_then(|event| event.get("attributes"))
        .and_then(Value::as_object)
        .unwrap_or(&empty);

    let mut sample = FailedSpanSample {
        trace_id: span.trace_id.clone(),
        span_id: span.span_id.clone(),
        has_exception: exception.is_some() || span.has_exception,
        has_fault_event,
        ..FailedSpanSample::default()
    };

    let status_message = span.status_message.as_deref().unwrap_or_default().trim();
    if !status_message.is_empty() {
        sample.status_message = Some(sanitize_exception_message(&cut(
            status_message,
            MAX_ERROR_TEXT_LENGTH,
        )));
    }
    if let Some(exception_type) = first_attribute(exception_attributes, &["exception.type"]) {
        sample.exception_type = Some(cut(&exception_type, MAX_ERROR_TEXT_LENGTH));
    }
    if let Some(message) = first_attribute(exception_attributes, &["exception.message"]) {
        sample.exception_message = Some(sanitize_exception_message(&cut(
            &message,
            MAX_ERROR_TEXT_LENGTH,
        )));
    }
    if let Some(stack_trace) = first_attribute(exception_attributes, &["exception.stacktrace"]) {
        // Cut before anything reads it: a stack trace can be very long.
        let lines: Vec<String> = cut(
            &stack_trace,
            MAX_STACK_LINE_LENGTH * TRACE_INSIGHT_STACK_TRACE_LINES,
        )
        .split('\n')
        .take(TRACE_INSIGHT_STACK_TRACE_LINES)
        .map(|line| cut(line, MAX_STACK_LINE_LENGTH))
        .collect();
        sample.stack_trace = Some(sanitize_stack_trace(&lines.join("\n")));
    }
    if let Some(status_code) = first_text_attribute(&span.attributes, &STATUS_CODE_ATTRIBUTE_KEYS) {
        sample.status_code = Some(cut(&status_code, 32));
    }
    if let Some(file_path) = first_text_attribute(&span.attributes, &FILE_PATH_ATTRIBUTE_KEYS) {
        let mut location = Map::from_iter([("filePath".to_string(), json!(cut(&file_path, 500)))]);
        if let Some(function) = first_text_attribute(&span.attributes, &FUNCTION_ATTRIBUTE_KEYS) {
            location.insert("functionName".to_string(), json!(cut(&function, 500)));
        }
        let line = first_text_attribute(&span.attributes, &LINE_ATTRIBUTE_KEYS)
            .and_then(|line| js_parse_int(&line));
        if let Some(line) = line.filter(|line| line.is_finite()) {
            location.insert("lineNumber".to_string(), json!(line as i64));
        }
        sample.code_location = Some(Value::Object(location));
    }
    sample
}

/// A trace's spans, as the slow-request reading reads them (`toTraceInsightSpans`).
pub fn to_trace_insight_spans(spans: &[SpanRow]) -> Vec<TraceInsightSpan> {
    spans
        .iter()
        .map(|span| TraceInsightSpan {
            span: AnalyzableSpan {
                span_id: span.span_id.clone(),
                parent_span_id: span.parent_span_id.clone().filter(|id| !id.is_empty()),
                name: span.name.clone(),
                start_ms: Some(span.start_time_unix_nano / 1_000_000.0),
                end_ms: Some(span.end_time_unix_nano / 1_000_000.0),
                duration_ms: Some(span.duration_unix_nano / 1_000_000.0),
                attributes: span.attributes.clone(),
            },
            kind: span.kind.clone().filter(|kind| !kind.is_empty()),
            service_id: Some(span.primary_entity_id.to_lowercase()).filter(|id| !id.is_empty()),
            has_traced_callee: false,
        })
        .collect()
}

/// The insight a finding becomes (`buildCandidate`).
pub fn build_candidate(
    service_id: &str,
    service_name: &str,
    evidence: &TraceInsightEvidence,
) -> InsightCandidate {
    InsightCandidate {
        insight_type: evidence.kind.insight_type(),
        fingerprint: trace_insight_fingerprint(
            evidence.kind,
            service_id,
            evidence.operation_name.as_deref(),
            evidence.gap,
        ),
        title: trace_insight_title(evidence, service_name),
        detail_markdown: build_trace_insight_detail(service_name, evidence),
        severity: trace_insight_severity(evidence),
        evidence: json!({ "trace": evidence.to_json() }),
        service_name: Some(service_name.to_string()),
        resource_id: None,
        telemetry_service_id: Uuid::parse_str(service_id).ok(),
        telemetry_exception_id: None,
        trace_id: evidence.sample_trace_id.clone(),
        metric_name: None,
    }
}

/// The look at a project's traces (Node's `TraceProblemDetector.lookNow`): every finding of the
/// three kinds in the services whose turn it is, services that cannot be read left out.
pub async fn look_at_traces(
    reads: &dyn TraceReads,
    turns: &mut Turns,
    project_id: Uuid,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<Vec<InsightCandidate>, String> {
    let window = trace_insight_window(now);
    let excluded: HashSet<String> = reads
        .restricted_service_ids(project_id)
        .await?
        .iter()
        .map(|id| id.trim().to_lowercase())
        .collect();

    let (health, latency) = tokio::join!(
        reads.service_span_health(project_id, window),
        reads.service_latency_profile(project_id, window)
    );
    let (health, latency) = (health?, latency?);
    if latency.is_partial {
        tracing::info!(
            project_id = %project_id,
            "TraceProblemDetector: the latency profile may be partial this look - no service is read as slow"
        );
    }
    let readings = to_service_readings(
        &health,
        (!latency.is_partial).then_some(latency.rows.as_slice()),
    );

    let no_child_spans = pick_no_child_span_services(&readings, &excluded);
    // A service that records nothing inside its requests: that says it all.
    let slow = pick_slow_services(&readings, &excluded)
        .into_iter()
        .filter(|id| !no_child_spans.contains(id))
        .collect();
    let mut gates = [
        PastGate {
            services: pick_failing_services(&readings, &excluded),
            reads: TRACE_INSIGHT_MAX_FAILING_SERVICES,
        },
        PastGate {
            services: slow,
            reads: TRACE_INSIGHT_MAX_SLOW_SERVICES,
        },
        PastGate {
            services: no_child_spans,
            reads: TRACE_INSIGHT_MAX_NO_CHILD_SPAN_SERVICES,
        },
    ];
    // Only ids that are the project's services: a host's id is none, and takes no turn.
    let names = reads
        .service_names(project_id, &services_past(&gates))
        .await?;
    for gate in &mut gates {
        gate.services.retain(|id| names.contains_key(id));
    }
    let [failing, slow, no_child_spans] = &gates;

    let readings_by_id: HashMap<&str, &TraceServiceReading> = readings
        .iter()
        .map(|reading| (reading.service_id.as_str(), reading))
        .collect();

    let mut candidates = Vec::new();
    let mut read: HashMap<String, bool> = HashMap::new();
    for service_id in &turns.whose_turn(&gates) {
        let Some(name) = names.get(service_id) else {
            continue;
        };
        let look = ServiceLook {
            project_id,
            service_id,
            service_name: if name.is_empty() {
                "this service"
            } else {
                name
            },
            window,
            reading: readings_by_id.get(service_id.as_str()).copied(),
            is_failing: failing.services.contains(service_id),
            is_slow: slow.services.contains(service_id),
            has_no_child_spans: no_child_spans.services.contains(service_id),
        };
        let found = look_at_service(reads, &look).await;
        read.insert(service_id.clone(), found.is_ok());
        match found {
            Ok(found) => candidates.extend(found),
            Err(error) => tracing::error!(
                project_id = %project_id,
                service_id = %service_id,
                error = %error,
                "TraceProblemDetector: a service could not be read; continuing with the others"
            ),
        }
    }
    turns.note(now, &gates, &read, latency.is_partial);
    Ok(candidates)
}

/// One service the look reads closely, and why.
struct ServiceLook<'a> {
    project_id: Uuid,
    service_id: &'a str,
    service_name: &'a str,
    window: TraceInsightWindow,
    reading: Option<&'a TraceServiceReading>,
    is_failing: bool,
    is_slow: bool,
    has_no_child_spans: bool,
}

/// One service's findings: its failing operations first, then its slow ones, then - when its
/// spans are all roots - that. At most two, and one per operation (`lookAtService`).
async fn look_at_service(
    reads: &dyn TraceReads,
    look: &ServiceLook<'_>,
) -> Result<Vec<InsightCandidate>, String> {
    let mut found: Vec<InsightCandidate> = Vec::new();
    let mut operations_found: HashSet<String> = HashSet::new();
    let keep = |evidence: TraceInsightEvidence,
                found: &mut Vec<InsightCandidate>,
                operations_found: &mut HashSet<String>| {
        if found.len() >= TRACE_INSIGHT_MAX_FINDINGS_PER_SERVICE {
            return;
        }
        let operation = normalize_span_name(evidence.operation_name.as_deref().unwrap_or_default());
        let named = evidence
            .operation_name
            .as_deref()
            .is_some_and(|name| !name.is_empty());
        if named && operations_found.contains(&operation) {
            return;
        }
        operations_found.insert(operation);
        found.push(build_candidate(
            look.service_id,
            look.service_name,
            &evidence,
        ));
    };

    if look.is_failing {
        for evidence in read_failing_operations(reads, look).await? {
            keep(evidence, &mut found, &mut operations_found);
        }
    }
    if look.is_slow && found.len() < TRACE_INSIGHT_MAX_FINDINGS_PER_SERVICE {
        for evidence in read_slow_operations(reads, look, &operations_found).await? {
            keep(evidence, &mut found, &mut operations_found);
        }
    }
    if look.has_no_child_spans && found.len() < TRACE_INSIGHT_MAX_FINDINGS_PER_SERVICE {
        if let Some(reading) = look.reading {
            let evidence = read_no_child_spans(reads, look, reading).await?;
            keep(evidence, &mut found, &mut operations_found);
        }
    }
    Ok(found)
}

async fn read_operations(
    reads: &dyn TraceReads,
    look: &ServiceLook<'_>,
    sort: OperationSort,
    limit: u32,
) -> Result<Vec<TraceOperationReading>, String> {
    Ok(reads
        .operations(look.project_id, look.service_id, look.window, sort, limit)
        .await?
        .iter()
        .map(to_operation_reading)
        .collect())
}

fn operation_evidence(
    look: &ServiceLook<'_>,
    kind: TraceInsightKind,
    operation: &TraceOperationReading,
) -> TraceInsightEvidence {
    let mut evidence =
        TraceInsightEvidence::new(look.service_id, kind, look.window, operation.span_count);
    evidence.operation_name = Some(operation.name.clone());
    evidence.p50_ms = Some(operation.p50_ms);
    evidence.p99_ms = Some(operation.p99_ms);
    evidence
}

async fn read_failing_operations(
    reads: &dyn TraceReads,
    look: &ServiceLook<'_>,
) -> Result<Vec<TraceInsightEvidence>, String> {
    let operations = pick_failing_operations(
        &read_operations(
            reads,
            look,
            OperationSort::ErrorCount,
            TRACE_INSIGHT_OPERATION_ROWS,
        )
        .await?,
    );
    let mut found = Vec::new();
    for operation in operations {
        let failed = reads
            .failed_spans(
                look.project_id,
                look.service_id,
                &operation.name,
                look.window,
                TRACE_INSIGHT_FAILED_SAMPLE_SIZE,
            )
            .await?;
        let samples: Vec<FailedSpanSample> = failed.iter().map(to_failed_span_sample).collect();
        let reading = read_failed_spans(&samples);
        if matches!(
            reading.verdict,
            TraceFailureVerdict::Expected | TraceFailureVerdict::Unread
        ) {
            continue;
        }
        let silent = reading.verdict == TraceFailureVerdict::Silent;
        let sample_span = reading
            .sample
            .as_ref()
            .and_then(|sample| failed.iter().find(|span| span.span_id == sample.span_id));

        let mut evidence = operation_evidence(
            look,
            if silent {
                TraceInsightKind::MissingTracing
            } else {
                TraceInsightKind::Failing
            },
            &operation,
        );
        evidence.failed_span_count = Some(operation.failed_span_count);
        if silent {
            evidence.gap = Some(TraceTracingGap::SilentFailures);
        }
        if let Some(sample) = reading
            .sample
            .as_ref()
            .filter(|sample| !sample.trace_id.is_empty())
        {
            evidence.sample_trace_id = Some(sample.trace_id.clone());
            evidence.sample_span_id = Some(sample.span_id.clone());
        }
        if let Some(span) = sample_span
            .filter(|span| span.duration_unix_nano != 0.0 && !span.duration_unix_nano.is_nan())
        {
            evidence.sample_duration_ms = Some(span.duration_unix_nano / 1_000_000.0);
        }
        evidence.error = reading.error;
        if let Some(location) = reading.sample.and_then(|sample| sample.code_location) {
            evidence.code_locations = Some(vec![location]);
        }
        found.push(evidence);
    }
    Ok(found)
}

async fn read_slow_operations(
    reads: &dyn TraceReads,
    look: &ServiceLook<'_>,
    // Operations already found failing: one finding each.
    skip: &HashSet<String>,
) -> Result<Vec<TraceInsightEvidence>, String> {
    let operations: Vec<TraceOperationReading> = pick_slow_operations(
        &read_operations(
            reads,
            look,
            OperationSort::P99,
            TRACE_INSIGHT_OPERATION_ROWS,
        )
        .await?,
    )
    .into_iter()
    .filter(|operation| !skip.contains(&normalize_span_name(&operation.name)))
    .collect();

    let mut found = Vec::new();
    for operation in operations {
        // Its slowest span in the hour: the request worth reading.
        let slowest = reads
            .slowest_span(
                look.project_id,
                look.service_id,
                &operation.name,
                look.window,
            )
            .await?;
        let (trace_id, span_id) = slowest
            .map(|span| (span.trace_id, span.span_id))
            .unwrap_or_default();
        if trace_id.is_empty() || span_id.is_empty() {
            continue;
        }
        let trace = reads
            .trace_spans(look.project_id, &trace_id, MAX_ANALYZED_TRACE_SPANS)
            .await?;
        let request =
            operation_request_spans(&to_trace_insight_spans(&trace), &span_id, look.service_id);
        if request.is_empty() {
            continue;
        }
        let reading = read_slow_request(&request);
        if reading.fixable.is_empty() && reading.untraced.is_none() {
            continue;
        }

        let mut evidence = operation_evidence(
            look,
            if reading.fixable.is_empty() {
                TraceInsightKind::MissingTracing
            } else {
                TraceInsightKind::Slow
            },
            &operation,
        );
        evidence.sample_trace_id = Some(trace_id);
        evidence.sample_span_id = Some(span_id);
        evidence.sample_duration_ms = Some(reading.request_ms);
        if !reading.fixable.is_empty() {
            let analyzable: Vec<AnalyzableSpan> =
                request.iter().map(|span| span.span.clone()).collect();
            let locations = code_locations(&analyzable, &reading.fixable);
            evidence.performance_findings = Some(reading.fixable);
            if !locations.is_empty() {
                evidence.code_locations = Some(locations);
            }
        } else if let Some(untraced) = reading.untraced {
            evidence.gap = Some(TraceTracingGap::UntracedTime);
            evidence.untraced_span_name = Some(untraced.span_name);
            evidence.untraced_ms = Some(untraced.untraced_ms);
            evidence.sample_duration_ms = Some(untraced.request_ms);
        }
        found.push(evidence);
    }
    Ok(found)
}

async fn read_no_child_spans(
    reads: &dyn TraceReads,
    look: &ServiceLook<'_>,
    reading: &TraceServiceReading,
) -> Result<TraceInsightEvidence, String> {
    let busiest = read_operations(
        reads,
        look,
        OperationSort::Count,
        u32::try_from(TRACE_INSIGHT_TOP_OPERATIONS).unwrap_or(5),
    )
    .await?;
    let mut evidence = TraceInsightEvidence::new(
        look.service_id,
        TraceInsightKind::MissingTracing,
        look.window,
        reading.span_count,
    );
    evidence.gap = Some(TraceTracingGap::NoChildSpans);
    if reading.p99_ms > 0.0 {
        evidence.p99_ms = Some(reading.p99_ms);
    }
    let top_operations: Vec<TopOperation> = busiest
        .iter()
        .filter(|operation| !operation.name.is_empty())
        .take(TRACE_INSIGHT_TOP_OPERATIONS)
        .map(|operation| TopOperation {
            name: operation.name.clone(),
            span_count: operation.span_count,
        })
        .collect();
    if !top_operations.is_empty() {
        evidence.top_operations = Some(top_operations);
    }
    Ok(evidence)
}

/// The Traces lane's look, as the scan runs it: on the server's ClickHouse and Postgres.
#[derive(Debug, Clone, Copy, Default)]
pub struct TraceLook;

#[async_trait]
impl LaneLook for TraceLook {
    fn name(&self) -> &'static str {
        "TraceProblemDetector"
    }

    async fn look(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let reads = ClickHouseTraceReads {
            pool: ctx.pool,
            clickhouse,
        };
        let mut turns = Turns::load(ctx, TelemetryAiLane::Trace).await?;
        let found = look_at_traces(&reads, &mut turns, ctx.project_id, ctx.now).await?;
        if let Some(cache) = ctx.kept {
            turns.keep(cache, ctx.project_id).await;
        }
        Ok(found)
    }
}

/// The look's reads on the server's ClickHouse and Postgres.
#[derive(Clone, Copy)]
pub struct ClickHouseTraceReads<'a> {
    /// The server's database.
    pub pool: &'a PgPool,
    /// The telemetry database.
    pub clickhouse: &'a ClickHouseClient,
}

/// The reads are services, not data: nothing of them is printed.
impl std::fmt::Debug for ClickHouseTraceReads<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseTraceReads")
            .finish_non_exhaustive()
    }
}

fn number(row: &Value, key: &str) -> f64 {
    match row.get(key) {
        Some(Value::Number(number)) => number.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn text(row: &Value, key: &str) -> String {
    match row.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

/// ClickHouse's `Bool` as JSON writes it: `true`, `1`, `"1"` or `"true"`.
fn is_true(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64() == Some(1.0),
        Some(Value::String(text)) => text == "1" || text == "true",
        _ => false,
    }
}

/// The span's `events` column: JSON text of an array, or the array.
fn events_of(row: &Value) -> Vec<Value> {
    match row.get("events") {
        Some(Value::Array(events)) => events.clone(),
        Some(Value::String(text)) => serde_json::from_str::<Vec<Value>>(text).unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn attributes_of(row: &Value) -> HashMap<String, String> {
    row.get("attributes")
        .and_then(Value::as_object)
        .map(|attributes| {
            attributes
                .iter()
                .filter(|(_, value)| !value.is_null())
                .map(|(key, value)| {
                    let text = match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    (key.clone(), text)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn span_of(row: &Value) -> SpanRow {
    SpanRow {
        trace_id: text(row, "traceId"),
        span_id: text(row, "spanId"),
        parent_span_id: Some(text(row, "parentSpanId")).filter(|id| !id.is_empty()),
        name: text(row, "name"),
        kind: Some(text(row, "kind")).filter(|kind| !kind.is_empty()),
        primary_entity_id: text(row, "primaryEntityId"),
        start_time_unix_nano: number(row, "startTimeUnixNano"),
        end_time_unix_nano: number(row, "endTimeUnixNano"),
        duration_unix_nano: number(row, "durationUnixNano"),
        status_message: Some(text(row, "statusMessage")).filter(|message| !message.is_empty()),
        has_exception: is_true(row.get("hasException")),
        events: events_of(row),
        attributes: attributes_of(row),
    }
}

/// The grouped rows, summed per service - busiest first, then by id - and cut to the limit
/// (`toServiceSpanHealth`).
pub fn to_service_span_health(rows: &[Value], limit: usize) -> Vec<ServiceSpanHealth> {
    let mut by_service: HashMap<String, ServiceSpanHealth> = HashMap::new();
    for row in rows {
        let entity_id = text(row, "primaryEntityId").trim().to_lowercase();
        if entity_id.is_empty() {
            continue;
        }
        let count = number(row, "cnt");
        if !count.is_finite() || count <= 0.0 {
            continue;
        }
        let health =
            by_service
                .entry(entity_id)
                .or_insert_with_key(|entity_id| ServiceSpanHealth {
                    primary_entity_id: entity_id.clone(),
                    span_count: 0.0,
                    failed_span_count: 0.0,
                    root_span_count: 0.0,
                });
        health.span_count += count;
        if number(row, "statusCode") == 2.0 {
            health.failed_span_count += count;
        }
        if is_true(row.get("isRootSpan")) {
            health.root_span_count += count;
        }
    }
    let mut services: Vec<ServiceSpanHealth> = by_service.into_values().collect();
    services.sort_by(|a, b| {
        b.span_count
            .total_cmp(&a.span_count)
            .then_with(|| a.primary_entity_id.cmp(&b.primary_entity_id))
    });
    services.truncate(limit);
    services
}

/// The window's time predicates as the per-minute projections read them: half-open, over
/// `toStartOfMinute(startTime)`, so the projection serves the read.
fn push_minute_window(statement: &mut Statement, project_id: Uuid, window: TraceInsightWindow) {
    statement
        .push_sql(" WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND toStartOfMinute(startTime) >= toStartOfMinute(")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
        .push_sql(") AND toStartOfMinute(startTime) < toStartOfMinute(")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
        .push_sql(")");
}

/// A service's spans in the window.
fn push_service_spans(
    statement: &mut Statement,
    project_id: Uuid,
    service_id: &str,
    window: TraceInsightWindow,
) {
    statement
        .push_sql(" FROM SpanItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND primaryEntityId = ")
        .push_param(ChParamType::String, service_id)
        .push_sql(" AND startTime >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
        .push_sql(" AND startTime <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
        .push_sql(" AND retentionDate >= now()");
}

/// An operation's spans in the window, as `SpanService.findBy` reads them.
fn push_operation_spans(
    statement: &mut Statement,
    project_id: Uuid,
    service_id: &str,
    operation: &str,
    window: TraceInsightWindow,
) {
    push_service_spans(statement, project_id, service_id, window);
    statement
        .push_sql(" AND name = ")
        .push_text_param(operation, ParamOptions::plain());
}

impl ClickHouseTraceReads<'_> {
    /// Every service's p99 over the window - or one service's - the busiest `limit`
    /// (`getServiceLatencyProfile`).
    pub(crate) async fn latency_profile(
        &self,
        project_id: Uuid,
        window: TraceInsightWindow,
        limit: u32,
        service_id: Option<&str>,
    ) -> Result<LatencyProfile, String> {
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT primaryEntityId, count() AS cnt, quantile(0.99)(durationUnixNano) AS p99_ns FROM SpanItemV3",
        );
        push_minute_window(&mut statement, project_id, window);
        if let Some(service_id) = service_id {
            statement
                .push_sql(" AND primaryEntityId IN (")
                .push_param(ChParamType::String, service_id)
                .push_sql(")");
        }
        // Ranked by volume: a slow request on the busiest services is the one that hurts.
        statement
            .push_sql(" GROUP BY primaryEntityId ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        let started = Instant::now();
        let rows = match self
            .rows(
                &statement,
                &Self::projection_settings(TimeoutOverflowMode::Break),
            )
            .await
        {
            Ok(rows) => rows,
            // A body cut short cannot be read: that is a partial profile, never "no traffic".
            Err(ClickHouseError::Protocol(error)) => {
                tracing::warn!(error = %error, "the service latency profile could not be read; it is taken as partial");
                return Ok(LatencyProfile {
                    rows: Vec::new(),
                    is_partial: true,
                });
            }
            Err(error) => return Err(error.to_string()),
        };
        // A read that ran (very nearly) to its time limit may hold part of the hour only.
        let is_partial = started.elapsed().as_secs_f64()
            >= f64::from(LATENCY_PROFILE_MAX_EXECUTION_SECONDS)
                * LATENCY_PROFILE_PARTIAL_ELAPSED_RATIO;
        Ok(LatencyProfile {
            rows: rows
                .iter()
                .map(|row| ServiceLatency {
                    primary_entity_id: text(row, "primaryEntityId"),
                    count: number(row, "cnt"),
                    p99_ms: number(row, "p99_ns") / 1_000_000.0,
                })
                .filter(|row| !row.primary_entity_id.is_empty())
                .collect(),
            is_partial,
        })
    }

    /// How many requests, by their traces, a service spent `at_least_ms` or longer on in one of its
    /// spans.
    pub(crate) async fn slow_request_count(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: TraceInsightWindow,
        at_least_ms: f64,
    ) -> Result<f64, String> {
        let mut statement = Statement::new();
        statement.push_sql("SELECT uniq(traceId) AS cnt");
        push_service_spans(&mut statement, project_id, service_id, window);
        statement.push_sql(" AND durationUnixNano >= ").push_param(
            ChParamType::Int128,
            format!("{:.0}", at_least_ms * 1_000_000.0),
        );
        let rows = self
            .rows(&statement, &QuerySettings::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.first().map_or(0.0, |row| number(row, "cnt")))
    }

    async fn rows(
        &self,
        statement: &Statement,
        settings: &QuerySettings,
    ) -> Result<Vec<Value>, ClickHouseError> {
        self.clickhouse
            .query_statement_json_values(statement, settings)
            .await
    }

    fn projection_settings(overflow: TimeoutOverflowMode) -> QuerySettings {
        QuerySettings {
            max_execution_time_secs: Some(LATENCY_PROFILE_MAX_EXECUTION_SECONDS),
            timeout_overflow_mode: Some(overflow),
            optimize_use_projections: Some(true),
            ..QuerySettings::default()
        }
    }
}

#[async_trait]
impl TraceReads for ClickHouseTraceReads<'_> {
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String> {
        restricted_service_ids(self.pool, project_id).await
    }

    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: TraceInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String> {
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT primaryEntityId, statusCode, isRootSpan, count() AS cnt FROM SpanItemV3",
        );
        push_minute_window(&mut statement, project_id, window);
        statement
            .push_sql(" GROUP BY primaryEntityId, statusCode, isRootSpan LIMIT ")
            .push_param(ChParamType::UInt64, SPAN_HEALTH_MAX_ROWS.to_string());
        // It stops with an error at its time limit rather than answer with part of the counts.
        let rows = self
            .rows(
                &statement,
                &Self::projection_settings(TimeoutOverflowMode::Throw),
            )
            .await
            .map_err(|error| error.to_string())?;
        Ok(to_service_span_health(
            &rows,
            usize::try_from(MAX_SERVICES_READ).unwrap_or(usize::MAX),
        ))
    }

    async fn service_latency_profile(
        &self,
        project_id: Uuid,
        window: TraceInsightWindow,
    ) -> Result<LatencyProfile, String> {
        self.latency_profile(project_id, window, MAX_SERVICES_READ, None)
            .await
    }

    async fn service_names(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, String>, String> {
        let ids: Vec<Uuid> = service_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name" FROM "Service"
                WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&ids)
        .fetch_all(self.pool)
        .await
        .map_err(|error| error.to_string())?;
        rows.iter()
            .map(|row| {
                let id: Uuid = row.try_get("_id")?;
                let name: Option<String> = row.try_get("name")?;
                Ok((id.to_string(), name.unwrap_or_default()))
            })
            .collect::<Result<HashMap<String, String>, sqlx::Error>>()
            .map_err(|error| error.to_string())
    }

    async fn operations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: TraceInsightWindow,
        sort: OperationSort,
        limit: u32,
    ) -> Result<Vec<OperationRow>, String> {
        // The trace table's statement, grouped by the span's name, of the aggregates the gates
        // read: a name is selected under an alias no column of a span has (#12543).
        let mut statement = Statement::new();
        statement
            .push_sql(
                "SELECT count() AS cnt, countIf(statusCode = 2) AS err_cnt, \
                 quantile(0.5)(durationUnixNano) / 1000000 AS p50_ms, \
                 quantile(0.99)(durationUnixNano) / 1000000 AS p99_ms, \
                 toString(name) AS dim_0_name FROM SpanItemV3 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND startTime >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND startTime <= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(" AND retentionDate >= now() AND primaryEntityId IN (")
            .push_param(ChParamType::String, service_id)
            .push_sql(") GROUP BY dim_0_name")
            .push_sql(&sort.having())
            .push_sql(" ORDER BY ")
            .push_sql(sort.order_by())
            .push_sql(" LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        let settings = QuerySettings {
            max_execution_time_secs: Some(INTERACTIVE_READ_TIME_LIMIT_SECONDS),
            timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
            tier: Some(ou_db_ch::QueryGuardrailTier::Interactive),
            bound_scan_memory: true,
            ..QuerySettings::default()
        };
        let rows = self
            .rows(&statement, &settings)
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows
            .iter()
            .map(|row| OperationRow {
                name: text(row, "dim_0_name"),
                count: number(row, "cnt"),
                error_count: number(row, "err_cnt"),
                p50_ms: number(row, "p50_ms"),
                p99_ms: number(row, "p99_ms"),
            })
            .collect())
    }

    async fn failed_spans(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        window: TraceInsightWindow,
        limit: u32,
    ) -> Result<Vec<SpanRow>, String> {
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT traceId, spanId, statusMessage, hasException, events, attributes, durationUnixNano",
        );
        push_operation_spans(&mut statement, project_id, service_id, operation, window);
        statement
            .push_sql(" AND statusCode = 2 ORDER BY startTime DESC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        let rows = self
            .rows(&statement, &QuerySettings::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.iter().map(span_of).collect())
    }

    async fn slowest_span(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        window: TraceInsightWindow,
    ) -> Result<Option<SpanRow>, String> {
        let mut statement = Statement::new();
        // Each column under its own name: an alias that spells a column would be what ORDER BY
        // reads in its place (#12543).
        statement.push_sql("SELECT traceId, spanId, durationUnixNano");
        push_operation_spans(&mut statement, project_id, service_id, operation, window);
        statement.push_sql(" ORDER BY durationUnixNano DESC LIMIT 1");
        let rows = self
            .rows(&statement, &QuerySettings::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.first().map(span_of))
    }

    async fn trace_spans(
        &self,
        project_id: Uuid,
        trace_id: &str,
        limit: u32,
    ) -> Result<Vec<SpanRow>, String> {
        let mut statement = Statement::new();
        statement
            .push_sql(
                "SELECT spanId, parentSpanId, name, kind, primaryEntityId, startTimeUnixNano, \
                 endTimeUnixNano, durationUnixNano, attributes FROM SpanItemV3 WHERE projectId = ",
            )
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND traceId = ")
            .push_param(ChParamType::String, trace_id)
            .push_sql(" AND retentionDate >= now() ORDER BY startTimeUnixNano ASC LIMIT ")
            .push_param(ChParamType::UInt64, limit.to_string());
        let rows = self
            .rows(&statement, &QuerySettings::default())
            .await
            .map_err(|error| error.to_string())?;
        Ok(rows.iter().map(span_of).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Duration, SecondsFormat, Utc};
    use parking_lot::Mutex;

    const PROJECT_ID: Uuid = Uuid::from_u128(0x5229_aaaa_0000_4000_8000_0000_0000_0001);
    const CHECKOUT: &str = "5229aaaa-0000-4000-8000-000000000002";
    const REPORTING: &str = "5229aaaa-0000-4000-8000-000000000003";
    const EDGE: &str = "5229aaaa-0000-4000-8000-000000000004";
    const PAYMENTS: &str = "5229aaaa-0000-4000-8000-000000000005";
    const HOST: &str = "5229aaaa-0000-4000-8000-000000000006";
    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const MS: f64 = 1_000_000.0;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-10-24T09:00:04Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn health(id: &str, spans: f64, failed: f64, roots: f64) -> ServiceSpanHealth {
        ServiceSpanHealth {
            primary_entity_id: id.to_string(),
            span_count: spans,
            failed_span_count: failed,
            root_span_count: roots,
        }
    }

    fn latency(id: &str, p99: f64) -> ServiceLatency {
        ServiceLatency {
            primary_entity_id: id.to_string(),
            count: 3000.0,
            p99_ms: p99,
        }
    }

    fn table_row(name: &str, count: f64, errors: f64, p99: f64) -> OperationRow {
        OperationRow {
            name: name.to_string(),
            count,
            error_count: errors,
            p50_ms: 90.0,
            p99_ms: p99,
        }
    }

    struct SpanSeed<'a> {
        id: &'a str,
        parent: Option<&'a str>,
        name: &'a str,
        start: f64,
        end: f64,
        kind: &'a str,
        service: &'a str,
        attributes: Vec<(&'a str, String)>,
    }

    fn make_span(seed: SpanSeed<'_>) -> SpanRow {
        SpanRow {
            trace_id: TRACE.to_string(),
            span_id: seed.id.to_string(),
            parent_span_id: seed.parent.map(ToString::to_string),
            name: seed.name.to_string(),
            kind: Some(seed.kind.to_string()),
            primary_entity_id: seed.service.to_string(),
            start_time_unix_nano: seed.start * MS,
            end_time_unix_nano: seed.end * MS,
            duration_unix_nano: (seed.end - seed.start) * MS,
            attributes: seed
                .attributes
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
            ..SpanRow::default()
        }
    }

    /// GET /orders in checkout: the same query once per order, 40 times.
    fn n_plus_one_trace() -> Vec<SpanRow> {
        let mut spans = vec![make_span(SpanSeed {
            id: "root",
            parent: None,
            name: "GET /orders",
            start: 0.0,
            end: 2000.0,
            kind: "SPAN_KIND_SERVER",
            service: CHECKOUT,
            attributes: Vec::new(),
        })];
        for index in 0..40 {
            let id = format!("q{index}");
            let start = 100.0 + f64::from(index) * 45.0;
            spans.push(make_span(SpanSeed {
                id: &id,
                parent: Some("root"),
                name: "SELECT orders",
                start,
                end: start + 40.0,
                kind: "SPAN_KIND_CLIENT",
                service: CHECKOUT,
                attributes: vec![
                    ("db.system", "postgresql".to_string()),
                    (
                        "db.statement",
                        format!("SELECT * FROM orders WHERE id = {index}"),
                    ),
                    ("code.filepath", "src/orders/list.ts".to_string()),
                    ("code.function", "listOrders".to_string()),
                    ("code.lineno", "42".to_string()),
                ],
            }));
        }
        spans
    }

    /// GET /report in reporting: 2.5 s of its own work, nothing under it.
    fn untraced_trace() -> Vec<SpanRow> {
        vec![
            make_span(SpanSeed {
                id: "report",
                parent: None,
                name: "GET /report",
                start: 0.0,
                end: 2600.0,
                kind: "SPAN_KIND_SERVER",
                service: REPORTING,
                attributes: Vec::new(),
            }),
            make_span(SpanSeed {
                id: "reports-query",
                parent: Some("report"),
                name: "SELECT reports",
                start: 0.0,
                end: 100.0,
                kind: "SPAN_KIND_CLIENT",
                service: REPORTING,
                attributes: vec![("db.system", "postgresql".to_string())],
            }),
        ]
    }

    #[derive(Default)]
    struct FailedSeed<'a> {
        span_id: &'a str,
        status_message: &'a str,
        exception_type: &'a str,
        exception_message: &'a str,
        stack_trace: &'a str,
        fault: bool,
        attributes: Vec<(&'a str, &'a str)>,
    }

    fn failed_span(seed: FailedSeed<'_>) -> SpanRow {
        let mut events = Vec::new();
        if !seed.exception_type.is_empty() || !seed.exception_message.is_empty() {
            events.push(json!({
                "name": "exception",
                "attributes": {
                    "exception.type": seed.exception_type,
                    "exception.message": seed.exception_message,
                    "exception.stacktrace": seed.stack_trace,
                },
            }));
        }
        if seed.fault {
            events
                .push(json!({ "name": "fault", "attributes": { "error.type": "InvalidApiKey" } }));
        }
        SpanRow {
            trace_id: format!("trace-{}", seed.span_id),
            span_id: seed.span_id.to_string(),
            status_message: Some(seed.status_message.to_string()).filter(|m| !m.is_empty()),
            duration_unix_nano: 5000.0 * MS,
            has_exception: !events.is_empty() && !seed.exception_type.is_empty(),
            events,
            attributes: seed
                .attributes
                .into_iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect(),
            ..SpanRow::default()
        }
    }

    #[derive(Default)]
    struct FakeReads {
        /// When the look is.
        now: DateTime<Utc>,
        restricted: HashSet<String>,
        health: Vec<ServiceSpanHealth>,
        latency: LatencyProfile,
        tables: HashMap<String, Vec<OperationRow>>,
        failed: HashMap<String, Vec<SpanRow>>,
        traces: HashMap<String, Vec<SpanRow>>,
        services: HashMap<String, String>,
        broken_service: Option<String>,
        health_fails: bool,
        reads: Mutex<Vec<String>>,
    }

    impl FakeReads {
        fn new() -> Self {
            Self {
                now: now(),
                services: [
                    (CHECKOUT, "checkout"),
                    (REPORTING, "reporting"),
                    (EDGE, "edge"),
                    (PAYMENTS, "payments"),
                ]
                .into_iter()
                .map(|(id, name)| (id.to_string(), name.to_string()))
                .collect(),
                ..Self::default()
            }
        }

        fn read(&self, what: String) {
            self.reads.lock().push(what);
        }

        fn reads_of(&self, prefix: &str) -> usize {
            self.reads
                .lock()
                .iter()
                .filter(|read| read.starts_with(prefix))
                .count()
        }

        fn slow_checkout(&mut self) {
            self.health = vec![health(CHECKOUT, 3000.0, 0.0, 400.0)];
            self.latency.rows = vec![latency(CHECKOUT, 2400.0)];
            self.tables.insert(
                format!("{CHECKOUT}:P99"),
                vec![table_row("GET /orders", 1234.0, 0.0, 2400.0)],
            );
            self.traces
                .insert(format!("{CHECKOUT}:GET /orders"), n_plus_one_trace());
            self.traces.insert(TRACE.to_string(), n_plus_one_trace());
        }

        fn failing_checkout(&mut self, spans: Vec<SpanRow>) {
            self.health = vec![health(CHECKOUT, 3000.0, 340.0, 400.0)];
            self.tables.insert(
                format!("{CHECKOUT}:ErrorCount"),
                vec![table_row("POST /checkout", 2800.0, 340.0, 900.0)],
            );
            self.failed
                .insert(format!("{CHECKOUT}:POST /checkout"), spans);
        }
    }

    #[async_trait]
    impl TraceReads for FakeReads {
        async fn restricted_service_ids(
            &self,
            project_id: Uuid,
        ) -> Result<HashSet<String>, String> {
            assert_eq!(project_id, PROJECT_ID);
            Ok(self.restricted.clone())
        }

        async fn service_span_health(
            &self,
            project_id: Uuid,
            window: TraceInsightWindow,
        ) -> Result<Vec<ServiceSpanHealth>, String> {
            assert_eq!(project_id, PROJECT_ID);
            // The hour before the look.
            let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
            assert_eq!(window.start_iso(), iso(self.now - Duration::hours(1)));
            assert_eq!(window.end_iso(), iso(self.now));
            self.read("health".to_string());
            if self.health_fails {
                return Err("ClickHouse is down".to_string());
            }
            Ok(self.health.clone())
        }

        async fn service_latency_profile(
            &self,
            _project_id: Uuid,
            _window: TraceInsightWindow,
        ) -> Result<LatencyProfile, String> {
            Ok(self.latency.clone())
        }

        async fn service_names(
            &self,
            _project_id: Uuid,
            service_ids: &[String],
        ) -> Result<HashMap<String, String>, String> {
            Ok(service_ids
                .iter()
                .filter_map(|id| self.services.get(id).map(|name| (id.clone(), name.clone())))
                .collect())
        }

        async fn operations(
            &self,
            _project_id: Uuid,
            service_id: &str,
            _window: TraceInsightWindow,
            sort: OperationSort,
            _limit: u32,
        ) -> Result<Vec<OperationRow>, String> {
            self.read(format!("table:{service_id}:{sort:?}"));
            if self.broken_service.as_deref() == Some(service_id) {
                return Err("too slow".to_string());
            }
            Ok(self
                .tables
                .get(&format!("{service_id}:{sort:?}"))
                .cloned()
                .unwrap_or_default())
        }

        async fn failed_spans(
            &self,
            _project_id: Uuid,
            service_id: &str,
            operation: &str,
            _window: TraceInsightWindow,
            limit: u32,
        ) -> Result<Vec<SpanRow>, String> {
            assert_eq!(limit, 5);
            self.read(format!("failed:{service_id}:{operation}"));
            Ok(self
                .failed
                .get(&format!("{service_id}:{operation}"))
                .cloned()
                .unwrap_or_default())
        }

        async fn slowest_span(
            &self,
            _project_id: Uuid,
            service_id: &str,
            operation: &str,
            _window: TraceInsightWindow,
        ) -> Result<Option<SpanRow>, String> {
            self.read(format!("slowest:{service_id}:{operation}"));
            // The slowest span of an operation: its trace's root.
            Ok(self
                .traces
                .get(&format!("{service_id}:{operation}"))
                .and_then(|trace| trace.first().cloned()))
        }

        async fn trace_spans(
            &self,
            _project_id: Uuid,
            trace_id: &str,
            limit: u32,
        ) -> Result<Vec<SpanRow>, String> {
            assert_eq!(limit, 500);
            self.read(format!("trace:{trace_id}"));
            Ok(self.traces.get(trace_id).cloned().unwrap_or_default())
        }
    }

    async fn look(reads: &FakeReads) -> Vec<InsightCandidate> {
        let mut turns = Turns::new(TelemetryAiLane::Trace);
        look_at_traces(reads, &mut turns, PROJECT_ID, reads.now)
            .await
            .unwrap_or_default()
    }

    /// Ten services and three hosts slower than any of them: the hosts take no service's turn.
    #[tokio::test]
    async fn every_slow_service_is_read_in_its_turn_and_no_host() -> Result<(), String> {
        let ids = |from: u128, count: u128| -> Vec<String> {
            (from..from + count)
                .map(|id| Uuid::from_u128(id).to_string())
                .collect()
        };
        let (services, hosts) = (ids(1, 10), ids(100, 3));
        let mut reads = FakeReads::new();
        let mut p99 = 2000.0;
        for id in services.iter().chain(&hosts) {
            p99 += 100.0;
            reads.health.push(health(id, 3000.0, 0.0, 400.0));
            reads.latency.rows.push(latency(id, p99));
        }
        reads.services = services
            .iter()
            .map(|id| (id.clone(), "a service".to_string()))
            .collect();

        let mut turns = Turns::new(TelemetryAiLane::Trace);
        let mut read_after_each = Vec::new();
        for hour in 0..4 {
            reads.now = now() + Duration::hours(hour);
            look_at_traces(&reads, &mut turns, PROJECT_ID, reads.now).await?;
            let is_read = |id: &&String| reads.reads_of(&format!("table:{id}:P99")) > 0;
            read_after_each.push(services.iter().filter(is_read).count());
            assert_eq!(hosts.iter().filter(is_read).count(), 0);
        }
        assert_eq!(read_after_each, [3, 6, 9, 10]);
        Ok(())
    }

    #[test]
    fn a_services_operations_are_those_a_gate_may_keep() {
        assert_eq!(OperationSort::P99.having(), " HAVING cnt >= 20");
        assert_eq!(
            OperationSort::ErrorCount.having(),
            " HAVING err_cnt >= 20 AND err_cnt * 100 >= cnt * 5"
        );
        assert_eq!(OperationSort::Count.having(), "");
    }

    #[tokio::test]
    async fn a_slow_operation_whose_slowest_request_runs_the_same_query_40_times() {
        let mut reads = FakeReads::new();
        reads.slow_checkout();
        let found = look(&reads).await;
        assert_eq!(found.len(), 1);
        let candidate = &found[0];
        let evidence = &candidate.evidence["trace"];
        assert_eq!(candidate.insight_type, "TraceSlowOperation");
        assert_eq!(
            candidate.title,
            "GET /orders in checkout runs the same database query 40 times"
        );
        assert_eq!(
            candidate.fingerprint,
            format!("trace-slow:{CHECKOUT}:GET /orders")
        );
        assert_eq!(candidate.severity, "High");
        assert_eq!(candidate.service_name.as_deref(), Some("checkout"));
        assert_eq!(
            candidate.telemetry_service_id.map(|id| id.to_string()),
            Some(CHECKOUT.to_string())
        );
        assert_eq!(candidate.trace_id.as_deref(), Some(TRACE));
        assert_eq!(evidence["serviceId"], json!(CHECKOUT));
        assert_eq!(evidence["kind"], json!("Slow"));
        assert_eq!(evidence["operationName"], json!("GET /orders"));
        assert_eq!(evidence["spanCount"], json!(1234));
        assert_eq!(evidence["p99Ms"], json!(2400));
        assert_eq!(evidence["sampleSpanId"], json!("root"));
        assert_eq!(evidence["sampleDurationMs"], json!(2000));
        assert_eq!(
            evidence["windowStartTime"],
            json!("2026-10-24T08:00:04.000Z")
        );
        assert_eq!(evidence["windowEndTime"], json!("2026-10-24T09:00:04.000Z"));
        assert_eq!(
            evidence["performanceFindings"][0]["findingType"],
            json!("NPlusOneQuery")
        );
        assert_eq!(
            evidence["codeLocations"],
            json!([{ "filePath": "src/orders/list.ts", "functionName": "listOrders", "lineNumber": 42 }])
        );
        assert!(candidate
            .detail_markdown
            .contains("**Slow operation in checkout**"));
        assert!(candidate
            .detail_markdown
            .contains("- The same database query ran 40 times under GET /orders"));
    }

    #[tokio::test]
    async fn slow_with_no_known_pattern_but_the_time_in_its_own_work_is_missing_tracing() {
        let mut reads = FakeReads::new();
        reads.health = vec![health(REPORTING, 3000.0, 0.0, 400.0)];
        reads.latency.rows = vec![latency(REPORTING, 2600.0)];
        reads.tables.insert(
            format!("{REPORTING}:P99"),
            vec![table_row("GET /report", 300.0, 0.0, 2600.0)],
        );
        reads
            .traces
            .insert(format!("{REPORTING}:GET /report"), untraced_trace());
        reads.traces.insert(TRACE.to_string(), untraced_trace());

        let found = look(&reads).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].insight_type, "TraceMissingTracing");
        assert_eq!(
            found[0].title,
            "GET /report in reporting spends 96% of its time untraced"
        );
        assert_eq!(found[0].severity, "Low");
        let evidence = &found[0].evidence["trace"];
        assert_eq!(evidence["kind"], json!("MissingTracing"));
        assert_eq!(evidence["gap"], json!("UntracedTime"));
        assert_eq!(evidence["untracedSpanName"], json!("GET /report"));
        assert_eq!(evidence["untracedMs"], json!(2500));
        assert_eq!(evidence["sampleDurationMs"], json!(2600));
        assert_eq!(
            found[0].fingerprint,
            format!("trace-missing-tracing:{REPORTING}:UntracedTime:GET /report")
        );
    }

    #[tokio::test]
    async fn a_failing_operation_that_says_why_has_its_error_as_the_evidence() {
        let mut reads = FakeReads::new();
        reads.failing_checkout(vec![
            failed_span(FailedSeed {
                span_id: "f1",
                exception_type: "TimeoutError",
                exception_message: "payment provider did not answer for ada@example.com",
                stack_trace: "TimeoutError: x\n    at charge (src/pay.ts:9)",
                attributes: vec![("http.response.status_code", "503")],
                ..FailedSeed::default()
            }),
            failed_span(FailedSeed {
                span_id: "f2",
                exception_type: "TimeoutError",
                exception_message: "payment provider did not answer for ada@example.com",
                ..FailedSeed::default()
            }),
            failed_span(FailedSeed {
                span_id: "f3",
                status_message: "upstream reset",
                ..FailedSeed::default()
            }),
        ]);

        let found = look(&reads).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].insight_type, "TraceFailingOperation");
        assert_eq!(
            found[0].title,
            "POST /checkout in checkout fails 12% of the time"
        );
        assert_eq!(found[0].trace_id.as_deref(), Some("trace-f1"));
        let evidence = &found[0].evidence["trace"];
        let error = &evidence["error"];
        assert_eq!(error["exceptionType"], json!("TimeoutError"));
        let message = error["exceptionMessage"].as_str().unwrap_or_default();
        assert!(
            message.contains("payment provider did not answer"),
            "{message}"
        );
        // Sanitized: a person's address is not kept.
        assert!(!message.contains("ada@example.com"), "{message}");
        assert_eq!(error["statusCode"], json!("503"));
        assert_eq!(error["sampleMatches"], json!(2));
        assert_eq!(error["sampleSize"], json!(3));
        assert_eq!(evidence["failedSpanCount"], json!(340));
        assert_eq!(evidence["sampleDurationMs"], json!(5000));
    }

    #[tokio::test]
    async fn failures_that_say_nothing_about_why_are_missing_tracing() {
        let mut reads = FakeReads::new();
        reads.failing_checkout(vec![
            failed_span(FailedSeed {
                span_id: "f1",
                ..FailedSeed::default()
            }),
            failed_span(FailedSeed {
                span_id: "f2",
                ..FailedSeed::default()
            }),
        ]);
        let found = look(&reads).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].insight_type, "TraceMissingTracing");
        assert_eq!(
            found[0].title,
            "POST /checkout in checkout fails without saying why"
        );
        assert_eq!(found[0].severity, "Medium");
        assert_eq!(found[0].evidence["trace"]["gap"], json!("SilentFailures"));
    }

    #[tokio::test]
    async fn failures_the_code_meant_are_never_filed() {
        let mut reads = FakeReads::new();
        reads.failing_checkout(vec![
            failed_span(FailedSeed {
                span_id: "f1",
                fault: true,
                status_message: "Invalid key",
                ..FailedSeed::default()
            }),
            failed_span(FailedSeed {
                span_id: "f2",
                fault: true,
                ..FailedSeed::default()
            }),
        ]);
        assert!(look(&reads).await.is_empty());
    }

    #[tokio::test]
    async fn an_operation_both_slow_and_failing_is_one_finding_the_failure() {
        let mut reads = FakeReads::new();
        reads.slow_checkout();
        reads.health = vec![health(CHECKOUT, 3000.0, 340.0, 400.0)];
        reads.tables.insert(
            format!("{CHECKOUT}:ErrorCount"),
            vec![table_row("GET /orders", 1234.0, 300.0, 2400.0)],
        );
        reads.failed.insert(
            format!("{CHECKOUT}:GET /orders"),
            vec![failed_span(FailedSeed {
                span_id: "f1",
                status_message: "statement timeout",
                ..FailedSeed::default()
            })],
        );
        let kinds: Vec<&str> = look(&reads)
            .await
            .iter()
            .map(|candidate| candidate.insight_type)
            .collect();
        assert_eq!(kinds, ["TraceFailingOperation"]);
    }

    #[tokio::test]
    async fn a_service_whose_every_span_is_its_traces_only_one() {
        let mut reads = FakeReads::new();
        reads.health = vec![health(EDGE, 2400.0, 0.0, 2400.0)];
        reads.latency.rows = vec![latency(EDGE, 3000.0)];
        reads.tables.insert(
            format!("{EDGE}:Count"),
            vec![
                table_row("GET /", 2000.0, 0.0, 900.0),
                table_row("POST /login", 400.0, 0.0, 900.0),
            ],
        );
        let found = look(&reads).await;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "edge's requests have no spans inside them");
        let evidence = &found[0].evidence["trace"];
        assert_eq!(evidence["gap"], json!("NoChildSpans"));
        assert_eq!(evidence["spanCount"], json!(2400));
        assert_eq!(evidence["p99Ms"], json!(3000));
        assert_eq!(
            evidence["topOperations"],
            json!([
                { "name": "GET /", "spanCount": 2000 },
                { "name": "POST /login", "spanCount": 400 }
            ])
        );
        // The slow drill is not run for it: the finding says it all.
        assert_eq!(reads.reads_of(&format!("table:{EDGE}:P99")), 0);
    }

    #[tokio::test]
    async fn a_latency_profile_that_may_be_partial_reads_no_service_as_slow() {
        let mut reads = FakeReads::new();
        reads.slow_checkout();
        reads.latency.is_partial = true;
        assert!(look(&reads).await.is_empty());
    }

    #[tokio::test]
    async fn a_company_ai_tools_service_is_never_read() {
        let mut reads = FakeReads::new();
        reads.slow_checkout();
        reads.restricted = HashSet::from([CHECKOUT.to_uppercase()]);
        assert!(look(&reads).await.is_empty());
        assert_eq!(reads.reads_of("table:"), 0);
    }

    #[tokio::test]
    async fn an_entity_that_is_not_one_of_the_projects_services_is_never_read() {
        let mut reads = FakeReads::new();
        reads.health = vec![health(HOST, 3000.0, 900.0, 400.0)];
        reads.tables.insert(
            format!("{HOST}:ErrorCount"),
            vec![table_row("GET /", 2800.0, 900.0, 900.0)],
        );
        assert!(look(&reads).await.is_empty());
        assert_eq!(reads.reads_of("table:"), 0);
    }

    #[tokio::test]
    async fn nothing_over_the_gates_reads_nothing_past_the_aggregates() {
        let mut reads = FakeReads::new();
        reads.health = vec![health(CHECKOUT, 3000.0, 3.0, 400.0)];
        reads.latency.rows = vec![latency(CHECKOUT, 400.0)];
        assert!(look(&reads).await.is_empty());
        assert_eq!(reads.reads.lock().clone(), vec!["health".to_string()]);
    }

    #[tokio::test]
    async fn one_service_failing_to_read_does_not_stop_the_others() {
        let mut reads = FakeReads::new();
        reads.slow_checkout();
        reads.health.push(health(PAYMENTS, 3000.0, 500.0, 400.0));
        reads.broken_service = Some(PAYMENTS.to_string());
        let names: Vec<Option<String>> = look(&reads)
            .await
            .into_iter()
            .map(|candidate| candidate.service_name)
            .collect();
        assert_eq!(names, vec![Some("checkout".to_string())]);
    }

    #[tokio::test]
    async fn a_look_that_fails_says_so() {
        let mut reads = FakeReads::new();
        reads.health_fails = true;
        let mut turns = Turns::new(TelemetryAiLane::Trace);
        assert!(look_at_traces(&reads, &mut turns, PROJECT_ID, now())
            .await
            .is_err());
    }

    #[test]
    fn a_failed_spans_exception_fault_status_and_code_sanitized_and_cut() {
        let stack_trace: String = (0..80)
            .map(|index| format!("    at f{index} (src/a.ts:{index})"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_message = "x".repeat(5000);
        let span = failed_span(FailedSeed {
            span_id: "f1",
            status_message: "user 123e4567-e89b-42d3-a456-426614174000 failed",
            exception_type: "TypeError",
            exception_message: &long_message,
            stack_trace: &stack_trace,
            fault: true,
            attributes: vec![
                ("rpc.grpc.status_code", "14"),
                ("code.filepath", "src/pay.ts"),
                ("code.function", "charge"),
                ("code.lineno", "9"),
            ],
        });
        let sample = to_failed_span_sample(&span);
        assert!(sample.has_exception);
        assert!(sample.has_fault_event);
        let status = sample.status_message.unwrap_or_default();
        assert!(
            !status.contains("123e4567-e89b-42d3-a456-426614174000"),
            "{status}"
        );
        assert_eq!(sample.exception_type.as_deref(), Some("TypeError"));
        assert!(sample.exception_message.unwrap_or_default().len() <= 2000);
        assert!(sample.stack_trace.unwrap_or_default().split('\n').count() <= 20);
        assert_eq!(sample.status_code.as_deref(), Some("14"));
        assert_eq!(
            sample.code_location,
            Some(json!({ "filePath": "src/pay.ts", "functionName": "charge", "lineNumber": 9 }))
        );

        // A span that recorded nothing reads as nothing.
        let bare = SpanRow {
            trace_id: "t".to_string(),
            span_id: "s".to_string(),
            ..SpanRow::default()
        };
        assert_eq!(
            to_failed_span_sample(&bare),
            FailedSpanSample {
                trace_id: "t".to_string(),
                span_id: "s".to_string(),
                ..FailedSpanSample::default()
            }
        );
    }

    #[test]
    fn the_two_aggregates_join_on_the_service_ids_lower_cased() {
        assert_eq!(
            to_service_readings(
                &[health(&CHECKOUT.to_uppercase(), 3000.0, 0.0, 400.0)],
                Some(&[ServiceLatency {
                    primary_entity_id: CHECKOUT.to_uppercase(),
                    count: 3000.0,
                    p99_ms: 1200.0,
                }]),
            ),
            vec![TraceServiceReading {
                service_id: CHECKOUT.to_string(),
                span_count: 3000.0,
                failed_span_count: 0.0,
                root_span_count: 400.0,
                p99_ms: 1200.0,
            }]
        );
        assert_eq!(
            to_service_readings(&[health(CHECKOUT, 3000.0, 0.0, 400.0)], None)[0].p99_ms,
            0.0
        );
    }

    #[test]
    fn the_span_counts_are_summed_per_service_busiest_first() {
        let rows = vec![
            json!({ "primaryEntityId": CHECKOUT.to_uppercase(), "statusCode": 2, "isRootSpan": true, "cnt": "30" }),
            json!({ "primaryEntityId": CHECKOUT, "statusCode": 0, "isRootSpan": false, "cnt": "70" }),
            json!({ "primaryEntityId": EDGE, "statusCode": null, "isRootSpan": 1, "cnt": 500 }),
            json!({ "primaryEntityId": "", "statusCode": 2, "isRootSpan": true, "cnt": "9" }),
            json!({ "primaryEntityId": PAYMENTS, "statusCode": 2, "isRootSpan": "true", "cnt": "0" }),
        ];
        assert_eq!(
            to_service_span_health(&rows, 200),
            vec![
                health(EDGE, 500.0, 0.0, 500.0),
                health(CHECKOUT, 100.0, 30.0, 30.0),
            ]
        );
        assert_eq!(to_service_span_health(&rows, 1).len(), 1);
    }

    #[test]
    fn a_traces_spans_keep_their_kind_and_their_service() {
        let spans = to_trace_insight_spans(&n_plus_one_trace()[..2]);
        assert_eq!(spans[0].span.span_id, "root");
        assert_eq!(spans[0].kind.as_deref(), Some("SPAN_KIND_SERVER"));
        assert_eq!(spans[0].service_id.as_deref(), Some(CHECKOUT));
        assert_eq!(spans[0].span.duration_ms, Some(2000.0));
        assert_eq!(spans[1].span.parent_span_id.as_deref(), Some("root"));
        assert_eq!(spans[1].kind.as_deref(), Some("SPAN_KIND_CLIENT"));
    }

    #[test]
    fn a_spans_events_are_read_from_their_json_text() {
        let row = json!({
            "traceId": TRACE,
            "spanId": "s1",
            "statusMessage": null,
            "hasException": true,
            "events": "[{\"name\":\"exception\",\"attributes\":{\"exception.type\":\"TypeError\"}}]",
            "attributes": { "http.status_code": "500", "missing": null },
            "durationUnixNano": "2500000000",
        });
        let span = span_of(&row);
        assert_eq!(span.events.len(), 1);
        assert_eq!(span.duration_unix_nano, 2_500_000_000.0);
        assert_eq!(span.status_message, None);
        assert_eq!(span.attributes.len(), 1);
        let sample = to_failed_span_sample(&span);
        assert_eq!(sample.exception_type.as_deref(), Some("TypeError"));
        assert_eq!(sample.status_code.as_deref(), Some("500"));
    }
}
