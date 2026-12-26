//! The Logs product's AI section's detector (Node's `LogProblemDetector`): the errors a service
//! logs again and again, the logging it lacks, and the lines that flood its logs
//! ([`super::log_insight`] holds every gate).
//!
//! One look a project an hour, for all three kinds at once:
//!
//! 1. every service's logs over the hour - all of them, the errors and the ones with a trace id
//!    (one read of three columns) - and its spans and failed spans from its traces (served by a
//!    projection), joined by the service;
//! 2. for a few of the services that pass the gates, at most: the messages of three with errors
//!    (and where their lines were logged), the failing operations of three whose failures may go
//!    unlogged (their most recent failed requests, then the service's lines in those requests),
//!    and a sample of up to 100,000 lines of three busy ones. They take turns
//!    ([`super::turns`]), so that every service past a gate is read.
//!
//! Deterministic: no LLM anywhere here. Read as OneUptime with the project pinned, as every
//! detector: the services whose telemetry holds a company AI tool's private chats are left out.
//! A log line holds whatever the code put in it, so no line leaves here as it was logged: a
//! message is kept as its pattern, sanitized as an exception message is before it reaches a model
//! or a pull request, with what is left of tokens masked; its search words only when the
//! sanitizer leaves them as they are; and of a line's attributes only the `code.*` ones that say
//! where it was logged. The lane's three detectors share the look ([`super::lane_look`]).

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{
    ChParamType, ClickHouseClient, ParamOptions, QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_telemetry::{looks_like_stack_trace, LOG_SEVERITY_INFERRED_ATTRIBUTE};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::correlator::hash_hex_64;
use super::exception_text::sanitize_exception_message;
use super::lane_look::LaneLook;
use super::log_insight::{
    build_log_insight_detail, cut, log_insight_fingerprint, log_insight_severity,
    log_insight_title, log_insight_window, mask_log_pattern_tokens, pick_error_log_services,
    pick_error_patterns, pick_no_trace_context_services, pick_noisy_log_services,
    pick_noisy_pattern, pick_silent_failure_services, read_failed_request_logs,
    split_masked_values, to_silent_failure_error, LogCodeLocation, LogInsightEvidence,
    LogInsightKind, LogInsightWindow, LogLoggingGap, LogPatternReading, LogServiceReading,
    LogSilenceVerdict, LOG_INSIGHT_ERROR_PATTERN_ROWS, LOG_INSIGHT_ERROR_SEVERITIES,
    LOG_INSIGHT_FAILED_SAMPLE_SIZE, LOG_INSIGHT_INGEST_GRACE_MINUTES,
    LOG_INSIGHT_MAX_ERROR_SERVICES, LOG_INSIGHT_MAX_NOISY_SERVICES, LOG_INSIGHT_MAX_SERVICES_READ,
    LOG_INSIGHT_MAX_SILENT_FAILURE_SERVICES, LOG_INSIGHT_MAX_TRACE_CONTEXT_SERVICES,
    LOG_INSIGHT_NOISY_PATTERN_ROWS, LOG_INSIGHT_NOISY_SAMPLE_SIZE, LOG_INSIGHT_SAMPLE_TRACE_IDS,
    LOG_INSIGHT_SILENT_OPERATIONS_PER_SERVICE,
};
use super::log_pattern::{push_pattern_equality, push_pattern_expression};
use super::trace_insight::{
    pick_failing_operations, read_failed_spans, FailedSpanSample, TraceFailureVerdict,
    TraceInsightWindow, TraceOperationReading, TRACE_INSIGHT_OPERATION_ROWS,
};
use super::traces::{
    to_failed_span_sample, to_operation_reading, ClickHouseTraceReads, OperationRow, OperationSort,
    ServiceSpanHealth, SpanRow, TraceReads,
};
use super::turns::{services_past, PastGate, Turns};
use super::{clickhouse_time, DetectorContext, InsightCandidate};
use crate::telemetry_ai::lanes::TelemetryAiLane;

/// The fewest characters a message's search words need to narrow a search
/// (`SEARCH_TEXT_MIN_LENGTH`).
const SEARCH_TEXT_MIN_LENGTH: usize = 6;

/// The most characters of a code location kept, as the traces lane does.
const MAX_CODE_TEXT_LENGTH: usize = 500;

/// The attributes a log line records an exception in (`LOG_EXCEPTION_ATTRIBUTE_KEYS`).
pub const LOG_EXCEPTION_ATTRIBUTE_KEYS: [&str; 3] = [
    "exception.type",
    "exception.message",
    "exception.stacktrace",
];

/// The attributes that say where in the code a line was logged, the older and the newer
/// OpenTelemetry names (`LOG_CODE_*_ATTRIBUTE_KEYS`).
pub const LOG_CODE_FILE_ATTRIBUTE_KEYS: [&str; 2] = ["code.filepath", "code.file.path"];
pub const LOG_CODE_FUNCTION_ATTRIBUTE_KEYS: [&str; 2] = ["code.function", "code.function.name"];
pub const LOG_CODE_LINE_ATTRIBUTE_KEYS: [&str; 2] = ["code.lineno", "code.line.number"];

/// The most code locations a message's read returns (`CODE_LOCATION_LIMIT`).
const CODE_LOCATION_LIMIT: u32 = 3;

/// The most traces one trace-log count names (`TRACE_LOG_COUNT_MAX_TRACES`).
const TRACE_LOG_COUNT_MAX_TRACES: usize = 100;

/// The most trace ids and resource ids, and severities, a grouped pattern keeps
/// (`ERROR_PATTERN_SAMPLE_ARRAY_LIMIT`, `ERROR_PATTERN_SEVERITY_ARRAY_LIMIT`).
const ERROR_PATTERN_SAMPLE_ARRAY_LIMIT: u32 = 10;
const ERROR_PATTERN_SEVERITY_ARRAY_LIMIT: u32 = 10;

/// The time limit of the lane's unattended reads (`LOG_INSIGHT_READ_TIME_LIMIT_IN_SECONDS`).
const LOG_INSIGHT_READ_TIME_LIMIT_SECONDS: u32 = 45;

/// A service's logs over the hour (`ServiceLogHealthRow`).
#[derive(Debug, Clone, PartialEq)]
pub struct ServiceLogHealth {
    /// The service (or host, or cluster), lower-cased.
    pub primary_entity_id: String,
    /// Its logs.
    pub log_count: f64,
    /// Of them, at Error or Fatal severity.
    pub error_log_count: f64,
    /// Of them, with a trace id.
    pub traced_log_count: f64,
}

/// One of a service's error messages over the hour (`TopErrorPattern`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TopErrorPattern {
    /// Its pattern, as the expression groups it.
    pub pattern: String,
    /// Its newest line, as it was logged.
    pub sample_body: String,
    /// Its lines.
    pub count: f64,
    /// The severities they were logged at.
    pub severities: Vec<String>,
    /// The traces they were logged in, and a few of them.
    pub trace_count: f64,
    pub sample_trace_ids: Vec<String>,
}

/// Where a message's lines were logged, as their `code.*` attributes say
/// (`ErrorPatternCodeLocation`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ErrorPatternCodeLocation {
    pub file_path: String,
    pub function_name: String,
    pub line_number: String,
}

/// A service's messages over a sample of its lines (`ServiceLogPatterns`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceLogPatterns {
    /// The lines the sample read.
    pub sampled_log_count: f64,
    /// Its messages, the most lines first.
    pub patterns: Vec<TopErrorPattern>,
}

/// What the look reads (Node's `LogAggregationService`, `TraceAggregationService`,
/// `SpanService`, `ServiceService` and `LlmConversationPrivacy` reads), each as OneUptime with
/// the project pinned.
#[async_trait]
pub trait LogReads: Send + Sync {
    /// The project's services whose telemetry holds a company AI tool's private chats,
    /// lower-cased.
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String>;

    /// Every service's logs over the window, busiest first (`getServiceLogHealth`).
    async fn service_log_health(
        &self,
        project_id: Uuid,
        window: LogInsightWindow,
    ) -> Result<Vec<ServiceLogHealth>, String>;

    /// Every service's span counts over the window, busiest first (`getServiceSpanHealth`).
    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: LogInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String>;

    /// The names of the ids that are the project's services, by lower-cased id.
    async fn service_names(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, String>, String>;

    /// One service's error messages over the window, lines that carry an exception left out
    /// (`getTopErrorPatterns`).
    async fn top_error_patterns(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        limit: u32,
    ) -> Result<Vec<TopErrorPattern>, String>;

    /// Where one message's lines were logged, the most lines first
    /// (`getErrorPatternCodeLocations`).
    async fn error_pattern_code_locations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        pattern: &str,
    ) -> Result<Vec<ErrorPatternCodeLocation>, String>;

    /// One service's operations over the window, the most failures first
    /// (`getAnalyticsTable` grouped by name).
    async fn failing_operations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
    ) -> Result<Vec<OperationRow>, String>;

    /// An operation's most recent failed spans that started in `[start, before]`.
    async fn failed_spans(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        start: DateTime<Utc>,
        before: DateTime<Utc>,
    ) -> Result<Vec<SpanRow>, String>;

    /// How many lines one service logged in each of `trace_ids` over the window; a trace with
    /// none is absent (`getServiceLogCountsByTrace`).
    async fn log_counts_by_trace(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        trace_ids: &[String],
    ) -> Result<HashMap<String, f64>, String>;

    /// One service's messages, at every severity, over a sample of its lines in the window
    /// (`getServiceLogPatterns`).
    async fn service_log_patterns(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
    ) -> Result<ServiceLogPatterns, String>;
}

/// `toServiceReadings`: every service's reading - its logs, joined on the service with its spans
/// (none when it sends none, or the trace read failed).
pub fn to_service_readings(
    log_health: &[ServiceLogHealth],
    span_health: &[ServiceSpanHealth],
) -> Vec<LogServiceReading> {
    let spans: HashMap<String, &ServiceSpanHealth> = span_health
        .iter()
        .map(|row| (row.primary_entity_id.trim().to_lowercase(), row))
        .filter(|(id, _)| !id.is_empty())
        .collect();
    log_health
        .iter()
        .map(|row| {
            let service_id = row.primary_entity_id.trim().to_lowercase();
            let span = spans.get(&service_id);
            LogServiceReading {
                log_count: row.log_count,
                error_log_count: row.error_log_count,
                traced_log_count: row.traced_log_count,
                span_count: span.map_or(0.0, |span| span.span_count),
                failed_span_count: span.map_or(0.0, |span| span.failed_span_count),
                service_id,
            }
        })
        .filter(|reading| !reading.service_id.is_empty())
        .collect()
}

/// `sanitizePattern`: a message as the evidence may keep it - its pattern sanitized as an
/// exception message is before it reaches a model or a pull request, with what is left of tokens
/// masked.
pub fn sanitize_pattern(pattern: &str) -> String {
    mask_log_pattern_tokens(&sanitize_exception_message(pattern))
        .trim()
        .to_string()
}

/// Punctuation a masked value leaves at the edges of the words around it (`EDGE_GLUE`).
fn is_edge_glue(character: char) -> bool {
    matches!(
        character,
        ' ' | '\t'
            | '\r'
            | '\n'
            | '"'
            | '\''
            | ':'
            | ','
            | ';'
            | '='
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
    )
}

/// `trimGlue`: a run of words without the glue at its two ends.
fn trim_glue(text: &str) -> &str {
    text.trim_matches(is_edge_glue)
}

/// `getSearchText`: the words a message's lines can be searched by - the longest run of its own
/// words, taken from the sanitized pattern so no value the sanitizer masks is ever searched for
/// in the open, that its newest line holds as written, else the longest single word it holds.
/// "" when none is long enough to narrow a search.
pub fn search_text(pattern: &str, sample_body: &str) -> String {
    let sanitized = sanitize_pattern(pattern);
    let mut candidates: Vec<&str> = Vec::new();
    for segment in split_masked_values(&sanitized) {
        let run = trim_glue(segment);
        if !run.is_empty() {
            candidates.push(run);
        }
        for word in segment.split(char::is_whitespace) {
            let trimmed = trim_glue(word);
            if !trimmed.is_empty() {
                candidates.push(trimmed);
            }
        }
    }
    // Longest first, in UTF-16 units as JavaScript counts them; a stable sort.
    candidates.sort_by_key(|candidate| std::cmp::Reverse(candidate.encode_utf16().count()));
    candidates
        .into_iter()
        .find(|candidate| {
            candidate.encode_utf16().count() >= SEARCH_TEXT_MIN_LENGTH
                && sample_body.contains(candidate)
        })
        .map(str::to_string)
        .unwrap_or_default()
}

/// `LogExceptionExtractor.bodyHoldsStackTrace`: a line that holds a stack trace with at least
/// one frame, which the Exceptions product groups as an exception.
pub fn body_holds_stack_trace(body: &str) -> bool {
    const MAX_PARSE_BODY_LENGTH: usize = 16 * 1024;
    let sliced = super::exception_text::slice_utf16(body, MAX_PARSE_BODY_LENGTH);
    if sliced.is_empty() || !looks_like_stack_trace(sliced) {
        return false;
    }
    !ou_telemetry::parse_stack_trace_all_languages(sliced).is_empty()
}

/// `toErrorPatternReading`: a row of a service's error messages, as the gates read it.
pub fn to_error_pattern_reading(row: &TopErrorPattern) -> LogPatternReading {
    LogPatternReading {
        pattern: sanitize_pattern(&row.pattern),
        count: row.count,
        severities: row.severities.clone(),
        search_text: search_text(&row.pattern, &row.sample_body),
        trace_count: row.trace_count,
        sample_trace_ids: row
            .sample_trace_ids
            .iter()
            .take(LOG_INSIGHT_SAMPLE_TRACE_IDS)
            .cloned()
            .collect(),
        has_exception: body_holds_stack_trace(&row.sample_body),
    }
}

/// `toServicePatternReading`: a row of a service's sampled messages, as the noisy gate reads it.
pub fn to_service_pattern_reading(row: &TopErrorPattern) -> LogPatternReading {
    LogPatternReading {
        pattern: sanitize_pattern(&row.pattern),
        count: row.count,
        severities: row.severities.clone(),
        search_text: search_text(&row.pattern, &row.sample_body),
        trace_count: 0.0,
        sample_trace_ids: Vec::new(),
        has_exception: false,
    }
}

/// `toCodeLocations`: where a message's lines were logged, as the evidence keeps it - each once.
pub fn to_code_locations(rows: &[ErrorPatternCodeLocation]) -> Vec<LogCodeLocation> {
    let mut locations: Vec<LogCodeLocation> = Vec::new();
    for row in rows {
        let file_path = cut(row.file_path.trim(), MAX_CODE_TEXT_LENGTH);
        if file_path.is_empty() {
            continue;
        }
        let line_number = ou_telemetry::inventory::js::js_parse_int(row.line_number.trim())
            .filter(|line| line.is_finite() && *line > 0.0)
            .map(|line| line as i64);
        let function_name = cut(row.function_name.trim(), MAX_CODE_TEXT_LENGTH);
        let location = LogCodeLocation {
            file_path,
            function_name: (!function_name.is_empty()).then_some(function_name),
            line_number,
        };
        if !locations.contains(&location) {
            locations.push(location);
        }
    }
    locations
}

/// `buildCandidate`: the insight a finding becomes.
pub fn build_candidate(
    service_id: &str,
    service_name: &str,
    evidence: &LogInsightEvidence,
) -> InsightCandidate {
    InsightCandidate {
        insight_type: evidence.kind.insight_type(),
        fingerprint: log_insight_fingerprint(
            evidence.kind,
            service_id,
            evidence.pattern.as_deref(),
            evidence.gap,
            evidence.operation_name.as_deref(),
        ),
        title: log_insight_title(evidence, service_name),
        detail_markdown: build_log_insight_detail(service_name, evidence),
        severity: log_insight_severity(evidence),
        evidence: json!({ "log": evidence.to_json() }),
        service_name: Some(service_name.to_string()),
        resource_id: None,
        telemetry_service_id: Uuid::parse_str(service_id).ok(),
        telemetry_exception_id: None,
        trace_id: evidence.trace_id().map(str::to_string),
        metric_name: None,
    }
}

/// `buildNoTraceContextEvidence`: a traced service's logs with no trace context, from its
/// reading.
pub fn no_trace_context_evidence(
    service_id: &str,
    window: LogInsightWindow,
    reading: &LogServiceReading,
) -> LogInsightEvidence {
    LogInsightEvidence {
        gap: Some(LogLoggingGap::NoTraceContext),
        error_log_count: Some(reading.error_log_count),
        traced_log_count: Some(reading.traced_log_count),
        service_span_count: Some(reading.span_count),
        ..LogInsightEvidence::new(
            service_id,
            LogInsightKind::MissingLogging,
            window,
            reading.log_count,
        )
    }
}

/// The look at a project's logs (Node's `LogProblemDetector.lookNow`): every finding of the three
/// kinds in the services whose turn it is, services that cannot be read left out.
pub async fn look_at_logs(
    reads: &dyn LogReads,
    turns: &mut Turns,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<InsightCandidate>, String> {
    let window = log_insight_window(now);
    let excluded: HashSet<String> = reads
        .restricted_service_ids(project_id)
        .await?
        .iter()
        .map(|id| id.trim().to_lowercase())
        .collect();
    let (log_health, span_health) = tokio::join!(
        reads.service_log_health(project_id, window),
        reads.service_span_health(project_id, window)
    );
    let log_health = log_health?;
    // The traces only add what logs cannot say alone: without them the logs' own findings are
    // still read.
    let spans_missing = span_health.is_err();
    let span_health = span_health.unwrap_or_else(|error| {
        tracing::error!(project_id = %project_id, error = %error, "LogProblemDetector: the project's spans could not be read - only what its logs say alone is looked for");
        Vec::new()
    });
    let readings = to_service_readings(&log_health, &span_health);

    let mut gates = [
        PastGate {
            services: pick_error_log_services(&readings, &excluded),
            reads: LOG_INSIGHT_MAX_ERROR_SERVICES,
        },
        PastGate {
            services: pick_silent_failure_services(&readings, &excluded),
            reads: LOG_INSIGHT_MAX_SILENT_FAILURE_SERVICES,
        },
        PastGate {
            services: pick_no_trace_context_services(&readings, &excluded),
            reads: LOG_INSIGHT_MAX_TRACE_CONTEXT_SERVICES,
        },
        PastGate {
            services: pick_noisy_log_services(&readings, &excluded),
            reads: LOG_INSIGHT_MAX_NOISY_SERVICES,
        },
    ];
    // Only ids that are the project's services: a host's id is none, and takes no turn.
    let names = reads
        .service_names(project_id, &services_past(&gates))
        .await?;
    for gate in &mut gates {
        gate.services.retain(|id| names.contains_key(id));
    }
    let [errors, silent, no_trace_context, noisy] = &gates;

    let readings_by_id: HashMap<&str, &LogServiceReading> = readings
        .iter()
        .map(|reading| (reading.service_id.as_str(), reading))
        .collect();
    let mut candidates = Vec::new();
    let mut read: HashMap<String, bool> = HashMap::new();
    for service_id in &turns.whose_turn(&gates) {
        let (Some(name), Some(reading)) = (
            names.get(service_id),
            readings_by_id.get(service_id.as_str()).copied(),
        ) else {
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
            reading,
            has_errors: errors.services.contains(service_id),
            may_fail_silently: silent.services.contains(service_id),
            lacks_trace_context: no_trace_context.services.contains(service_id),
            is_busy: noisy.services.contains(service_id),
        };
        let (found, is_answered) = look_at_service(reads, &look).await;
        candidates.extend(found);
        read.insert(service_id.clone(), is_answered);
    }
    turns.note(now, &gates, &read, spans_missing);
    Ok(candidates)
}

/// One service the look reads closely, and why.
struct ServiceLook<'a> {
    project_id: Uuid,
    service_id: &'a str,
    service_name: &'a str,
    window: LogInsightWindow,
    reading: &'a LogServiceReading,
    has_errors: bool,
    may_fail_silently: bool,
    lacks_trace_context: bool,
    is_busy: bool,
}

/// `lookAtService`: one service's findings - its error logs first, then the logging it lacks,
/// then its noisy log, at most two, one and one. Each kind's read failing leaves the others.
/// And whether every read was answered.
async fn look_at_service(
    reads: &dyn LogReads,
    look: &ServiceLook<'_>,
) -> (Vec<InsightCandidate>, bool) {
    let mut found: Vec<LogInsightEvidence> = Vec::new();
    let mut is_answered = true;
    let mut failed = |kind: &str, error: String| {
        is_answered = false;
        tracing::error!(
            project_id = %look.project_id,
            service_id = %look.service_id,
            error = %error,
            "LogProblemDetector: the {kind} read of a service failed - continuing with its other reads"
        );
    };
    if look.has_errors {
        match read_error_logs(reads, look).await {
            Ok(evidence) => found.extend(evidence),
            Err(error) => failed("error log", error),
        }
    }
    if look.may_fail_silently {
        match read_silent_failure(reads, look).await {
            Ok(evidence) => found.extend(evidence),
            Err(error) => failed("silent failure", error),
        }
    } else if look.lacks_trace_context {
        found.push(no_trace_context_evidence(
            look.service_id,
            look.window,
            look.reading,
        ));
    }
    if look.is_busy {
        match read_noisy_log(reads, look).await {
            Ok(evidence) => found.extend(evidence),
            Err(error) => failed("noisy log", error),
        }
    }
    let candidates = found
        .iter()
        .map(|evidence| build_candidate(look.service_id, look.service_name, evidence))
        .collect();
    (candidates, is_answered)
}

/// `readErrorLogs`: a service's error logs worth filing, each with where its lines were logged.
async fn read_error_logs(
    reads: &dyn LogReads,
    look: &ServiceLook<'_>,
) -> Result<Vec<LogInsightEvidence>, String> {
    let rows = reads
        .top_error_patterns(
            look.project_id,
            look.service_id,
            look.window,
            LOG_INSIGHT_ERROR_PATTERN_ROWS,
        )
        .await?;
    // Each reading beside the pattern its lines are grouped by.
    let readings: Vec<(LogPatternReading, &TopErrorPattern)> = rows
        .iter()
        .map(|row| (to_error_pattern_reading(row), row))
        .collect();
    let picked = pick_error_patterns(
        &readings
            .iter()
            .map(|(reading, _)| reading.clone())
            .collect::<Vec<_>>(),
    );
    let mut evidence = Vec::new();
    for reading in picked {
        let Some((_, row)) = readings.iter().find(|(candidate, _)| *candidate == reading) else {
            continue;
        };
        let code_locations = match reads
            .error_pattern_code_locations(
                look.project_id,
                look.service_id,
                look.window,
                &row.pattern,
            )
            .await
        {
            Ok(rows) => to_code_locations(&rows),
            Err(error) => {
                tracing::debug!(service_id = %look.service_id, error = %error, "LogProblemDetector: where an error log of a service was written could not be read; the finding goes without it");
                Vec::new()
            }
        };
        let mut item = LogInsightEvidence {
            error_log_count: Some(look.reading.error_log_count),
            pattern: Some(reading.pattern.clone()),
            pattern_count: Some(reading.count),
            severities: Some(reading.severities.clone()),
            ..LogInsightEvidence::new(
                look.service_id,
                LogInsightKind::Error,
                look.window,
                look.reading.log_count,
            )
        };
        if !reading.search_text.is_empty() {
            item.search_text = Some(reading.search_text.clone());
        }
        if reading.trace_count > 0.0 {
            item.trace_count = Some(reading.trace_count);
        }
        if !reading.sample_trace_ids.is_empty() {
            item.sample_trace_ids = Some(reading.sample_trace_ids.clone());
        }
        if !code_locations.is_empty() {
            item.code_locations = Some(code_locations);
        }
        evidence.push(item);
    }
    Ok(evidence)
}

/// `readSilentFailure`: the first of the service's failing operations whose most recent failed
/// requests wrote no log line - failures the code meant (a refused request recorded as a fault)
/// left aside - or none.
async fn read_silent_failure(
    reads: &dyn LogReads,
    look: &ServiceLook<'_>,
) -> Result<Option<LogInsightEvidence>, String> {
    let rows = reads
        .failing_operations(look.project_id, look.service_id, look.window)
        .await?;
    let readings: Vec<TraceOperationReading> = rows.iter().map(to_operation_reading).collect();
    let operations: Vec<TraceOperationReading> = pick_failing_operations(&readings)
        .into_iter()
        .take(LOG_INSIGHT_SILENT_OPERATIONS_PER_SERVICE)
        .collect();
    // The newest minutes are left out: a request that failed a moment ago may have logged a line
    // that is not read in yet.
    let failed_before = look.window.end - ChronoDuration::minutes(LOG_INSIGHT_INGEST_GRACE_MINUTES);
    for operation in operations {
        let spans = reads
            .failed_spans(
                look.project_id,
                look.service_id,
                &operation.name,
                look.window.start,
                failed_before,
            )
            .await?;
        let samples: Vec<FailedSpanSample> = spans.iter().map(to_failed_span_sample).collect();
        let failures = read_failed_spans(&samples);
        if matches!(
            failures.verdict,
            TraceFailureVerdict::Expected | TraceFailureVerdict::Unread
        ) {
            continue;
        }
        let failed_trace_ids: Vec<String> = samples
            .iter()
            .map(|sample| sample.trace_id.clone())
            .filter(|trace_id| !trace_id.is_empty())
            .collect();
        let counts = reads
            .log_counts_by_trace(
                look.project_id,
                look.service_id,
                look.window,
                &failed_trace_ids,
            )
            .await?;
        let silence = read_failed_request_logs(&failed_trace_ids, &counts);
        if silence.verdict != LogSilenceVerdict::Silent {
            continue;
        }
        let mut evidence = LogInsightEvidence {
            gap: Some(LogLoggingGap::SilentFailures),
            error_log_count: Some(look.reading.error_log_count),
            traced_log_count: Some(look.reading.traced_log_count),
            operation_name: Some(operation.name.clone()),
            operation_span_count: Some(operation.span_count),
            failed_span_count: Some(operation.failed_span_count),
            failed_sample_size: Some(silence.sample_size as f64),
            sample_trace_id: silence.sample_trace_id.clone(),
            error: to_silent_failure_error(failures.error.as_ref()),
            ..LogInsightEvidence::new(
                look.service_id,
                LogInsightKind::MissingLogging,
                look.window,
                look.reading.log_count,
            )
        };
        if let Some(location) = failures
            .sample
            .as_ref()
            .and_then(|sample| sample.code_location.as_ref())
            .and_then(code_location_of)
        {
            evidence.code_locations = Some(vec![location]);
        }
        return Ok(Some(evidence));
    }
    Ok(None)
}

/// A `code.*` location a failed span carries, as the evidence keeps it.
fn code_location_of(location: &Value) -> Option<LogCodeLocation> {
    let file_path = location.get("filePath")?.as_str()?.to_string();
    Some(LogCodeLocation {
        file_path,
        function_name: location
            .get("functionName")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string),
        line_number: location
            .get("lineNumber")
            .and_then(Value::as_f64)
            .map(|line| line as i64),
    })
}

/// `readNoisyLog`: a busy service's noisy log, from a sample of its lines, or none.
async fn read_noisy_log(
    reads: &dyn LogReads,
    look: &ServiceLook<'_>,
) -> Result<Option<LogInsightEvidence>, String> {
    let sample = reads
        .service_log_patterns(look.project_id, look.service_id, look.window)
        .await?;
    let readings: Vec<LogPatternReading> = sample
        .patterns
        .iter()
        .map(to_service_pattern_reading)
        .collect();
    let Some(finding) =
        pick_noisy_pattern(&readings, sample.sampled_log_count, look.reading.log_count)
    else {
        return Ok(None);
    };
    let mut evidence = LogInsightEvidence {
        error_log_count: Some(look.reading.error_log_count),
        pattern: Some(finding.reading.pattern.clone()),
        pattern_count: Some(finding.estimated_count),
        pattern_percent: Some((finding.percent * 10.0 + 0.5).floor() / 10.0),
        sampled_log_count: Some(sample.sampled_log_count),
        severities: Some(finding.reading.severities.clone()),
        ..LogInsightEvidence::new(
            look.service_id,
            LogInsightKind::Noisy,
            look.window,
            look.reading.log_count,
        )
    };
    if !finding.reading.search_text.is_empty() {
        evidence.search_text = Some(finding.reading.search_text.clone());
    }
    Ok(Some(evidence))
}

/// The Logs lane's look, on the server's databases.
#[derive(Debug, Clone, Copy, Default)]
pub struct LogLook;

#[async_trait]
impl LaneLook for LogLook {
    fn name(&self) -> &'static str {
        "LogProblemDetector"
    }

    async fn look(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let Some(clickhouse) = ctx.clickhouse else {
            return Ok(Vec::new());
        };
        let reads = ClickHouseLogReads {
            pool: ctx.pool,
            clickhouse,
        };
        let mut turns = Turns::load(ctx, TelemetryAiLane::Log).await?;
        let found = look_at_logs(&reads, &mut turns, ctx.project_id, ctx.now).await?;
        if let Some(cache) = ctx.kept {
            turns.keep(cache, ctx.project_id).await;
        }
        Ok(found)
    }
}

/// The look's reads on the server's ClickHouse and Postgres.
#[derive(Clone, Copy)]
pub struct ClickHouseLogReads<'a> {
    /// The server's database.
    pub pool: &'a PgPool,
    /// The telemetry database.
    pub clickhouse: &'a ClickHouseClient,
}

/// The reads are services, not data: nothing of them is printed.
impl std::fmt::Debug for ClickHouseLogReads<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClickHouseLogReads").finish_non_exhaustive()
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

fn texts(row: &Value, key: &str) -> Vec<String> {
    row.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| match item {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                })
                .filter(|item| !item.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The window as the Traces lane's reads take it.
fn trace_window(start: DateTime<Utc>, end: DateTime<Utc>) -> TraceInsightWindow {
    TraceInsightWindow { start, end }
}

/// `getServiceLogHealth`'s grouped rows, one per service - busiest first, then by id - cut to
/// the limit (`toServiceLogHealth`).
pub fn to_service_log_health(rows: &[Value], limit: usize) -> Vec<ServiceLogHealth> {
    let mut by_service: HashMap<String, ServiceLogHealth> = HashMap::new();
    for row in rows {
        let entity_id = text(row, "entityId").trim().to_lowercase();
        let count = number(row, "cnt");
        if entity_id.is_empty() || !count.is_finite() || count <= 0.0 {
            continue;
        }
        let errors = number(row, "errorCnt");
        let traced = number(row, "tracedCnt");
        let health = by_service
            .entry(entity_id)
            .or_insert_with_key(|entity_id| ServiceLogHealth {
                primary_entity_id: entity_id.clone(),
                log_count: 0.0,
                error_log_count: 0.0,
                traced_log_count: 0.0,
            });
        health.log_count += count;
        health.error_log_count += if errors.is_finite() { errors } else { 0.0 };
        health.traced_log_count += if traced.is_finite() { traced } else { 0.0 };
    }
    let mut services: Vec<ServiceLogHealth> = by_service.into_values().collect();
    services.sort_by(|a, b| {
        b.log_count
            .total_cmp(&a.log_count)
            .then_with(|| a.primary_entity_id.cmp(&b.primary_entity_id))
    });
    services.truncate(limit);
    services
}

/// `attributes['a']`, else `attributes['b']`, ... (`firstSetAttribute`): the attribute names are
/// this file's own.
fn first_set_attribute(keys: &[&str]) -> String {
    match keys {
        [] => "''".to_string(),
        [only] => format!("attributes['{only}']"),
        [first, rest @ ..] => format!(
            "if(attributes['{first}'] != '', attributes['{first}'], {})",
            first_set_attribute(rest)
        ),
    }
}

/// The lane's settings for an unattended read: a time limit that stops it with an error rather
/// than an answer about part of the hour (`logInsightQuerySettings`).
fn log_insight_settings() -> QuerySettings {
    QuerySettings {
        max_execution_time_secs: Some(LOG_INSIGHT_READ_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    }
}

/// `appendErrorPatternScope` for one service: the window (closed), retention, a non-empty body,
/// the service, Error and Fatal, and no line that records an exception.
fn push_error_pattern_scope(
    statement: &mut Statement,
    project_id: Uuid,
    service_id: &str,
    window: LogInsightWindow,
) {
    statement
        .push_sql(" WHERE projectId = ")
        .push_param(ChParamType::String, project_id.to_string())
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
        .push_sql(" AND retentionDate >= now()")
        .push_sql(" AND notEmpty(trimBoth(ifNull(body, '')))")
        .push_sql(" AND primaryEntityId IN (")
        .push_param(ChParamType::String, service_id)
        .push_sql(") AND severityText IN (");
    for (index, severity) in LOG_INSIGHT_ERROR_SEVERITIES.iter().enumerate() {
        if index > 0 {
            statement.push_sql(", ");
        }
        statement.push_param(ChParamType::String, *severity);
    }
    statement.push_sql(")");
    // attributeKeys' bloom filter answers these without reading the map.
    statement
        .push_sql(" AND NOT hasAny(attributeKeys, ")
        .push_text_array_param(
            &LOG_EXCEPTION_ATTRIBUTE_KEYS.map(str::to_string),
            ParamOptions::plain(),
        )
        .push_sql(")")
        .push_sql(&format!(
            " AND NOT (has(attributeKeys, '{LOG_SEVERITY_INFERRED_ATTRIBUTE}') \
             AND lowerUTF8(attributes['{LOG_SEVERITY_INFERRED_ATTRIBUTE}']) = 'true')"
        ));
}

impl ClickHouseLogReads<'_> {
    fn traces(&self) -> ClickHouseTraceReads<'_> {
        ClickHouseTraceReads {
            pool: self.pool,
            clickhouse: self.clickhouse,
        }
    }

    async fn rows(&self, statement: &Statement) -> Result<Vec<Value>, String> {
        self.clickhouse
            .query_statement_json_values(statement, &log_insight_settings())
            .await
            .map_err(|error| error.to_string())
    }

    /// The rows of a read that puts a service's lines through the pattern rules, asked under a
    /// name of its own: while ClickHouse still works on what the last scan asked, it is not asked
    /// again. `question` tells the reads of one scan apart.
    async fn pattern_rows(
        &self,
        statement: &Statement,
        question: &str,
        project_id: Uuid,
        service_id: &str,
    ) -> Result<Vec<Value>, String> {
        let database = self.clickhouse.database();
        self.clickhouse
            .query_statement_json_values_unless_running(
                statement,
                &log_insight_settings(),
                &format!("{database}-log-insight-{question}-{project_id}-{service_id}"),
            )
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| {
                "the last scan's read is still running, so it was not started again".to_string()
            })
    }

    /// The rows of a grouped pattern read, as the gates read them.
    fn patterns_of(rows: &[Value]) -> Vec<TopErrorPattern> {
        rows.iter()
            .map(|row| TopErrorPattern {
                pattern: text(row, "pattern"),
                sample_body: text(row, "sampleBody"),
                count: number(row, "cnt"),
                severities: texts(row, "severities"),
                trace_count: number(row, "traceCount"),
                sample_trace_ids: texts(row, "sampleTraceIds"),
            })
            .filter(|row| !row.pattern.is_empty())
            .collect()
    }
}

#[async_trait]
impl LogReads for ClickHouseLogReads<'_> {
    async fn restricted_service_ids(&self, project_id: Uuid) -> Result<HashSet<String>, String> {
        TraceReads::restricted_service_ids(&self.traces(), project_id).await
    }

    async fn service_log_health(
        &self,
        project_id: Uuid,
        window: LogInsightWindow,
    ) -> Result<Vec<ServiceLogHealth>, String> {
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT toString(primaryEntityId) AS entityId, count() AS cnt, countIf(severityText IN (",
        );
        for (index, severity) in LOG_INSIGHT_ERROR_SEVERITIES.iter().enumerate() {
            if index > 0 {
                statement.push_sql(", ");
            }
            statement.push_param(ChParamType::String, *severity);
        }
        statement
            .push_sql(&format!(
                ") AND NOT (has(attributeKeys, '{LOG_SEVERITY_INFERRED_ATTRIBUTE}') \
                 AND lowerUTF8(attributes['{LOG_SEVERITY_INFERRED_ATTRIBUTE}']) = 'true')) \
                 AS errorCnt, countIf(ifNull(traceId, '') != '') AS tracedCnt FROM LogItemV3"
            ))
            .push_sql(" WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(" AND retentionDate >= now() GROUP BY entityId ORDER BY cnt DESC LIMIT ")
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_MAX_SERVICES_READ.to_string(),
            );
        Ok(to_service_log_health(
            &self.rows(&statement).await?,
            LOG_INSIGHT_MAX_SERVICES_READ,
        ))
    }

    async fn service_span_health(
        &self,
        project_id: Uuid,
        window: LogInsightWindow,
    ) -> Result<Vec<ServiceSpanHealth>, String> {
        TraceReads::service_span_health(
            &self.traces(),
            project_id,
            trace_window(window.start, window.end),
        )
        .await
    }

    async fn service_names(
        &self,
        project_id: Uuid,
        service_ids: &[String],
    ) -> Result<HashMap<String, String>, String> {
        TraceReads::service_names(&self.traces(), project_id, service_ids).await
    }

    async fn top_error_patterns(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        limit: u32,
    ) -> Result<Vec<TopErrorPattern>, String> {
        let mut statement = Statement::new();
        statement.push_sql("SELECT ");
        push_pattern_expression(&mut statement);
        // Inlined: the parameters of a parametric aggregate must be constants, and these are
        // this file's own.
        statement.push_sql(&format!(
            " AS pattern, count() AS cnt, argMax(ifNull(body, ''), time) AS sampleBody, \
             groupUniqArray({ERROR_PATTERN_SEVERITY_ARRAY_LIMIT})(toString(severityText)) AS severities, \
             uniqIf(traceId, ifNull(traceId, '') != '') AS traceCount, \
             groupUniqArrayIf({ERROR_PATTERN_SAMPLE_ARRAY_LIMIT})(ifNull(traceId, ''), ifNull(traceId, '') != '') AS sampleTraceIds \
             FROM LogItemV3"
        ));
        push_error_pattern_scope(&mut statement, project_id, service_id, window);
        statement
            .push_sql(" GROUP BY pattern HAVING pattern != '' ORDER BY cnt DESC LIMIT ")
            .push_param(ChParamType::UInt64, limit.max(1).to_string());
        let rows = self
            .pattern_rows(&statement, "errors", project_id, service_id)
            .await?;
        Ok(Self::patterns_of(&rows))
    }

    async fn error_pattern_code_locations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        pattern: &str,
    ) -> Result<Vec<ErrorPatternCodeLocation>, String> {
        let mut statement = Statement::new();
        statement.push_sql(&format!(
            "SELECT {} AS filePath, {} AS functionName, {} AS lineNumber, count() AS cnt FROM LogItemV3",
            first_set_attribute(&LOG_CODE_FILE_ATTRIBUTE_KEYS),
            first_set_attribute(&LOG_CODE_FUNCTION_ATTRIBUTE_KEYS),
            first_set_attribute(&LOG_CODE_LINE_ATTRIBUTE_KEYS),
        ));
        push_error_pattern_scope(&mut statement, project_id, service_id, window);
        push_pattern_equality(&mut statement, pattern);
        statement
            .push_sql(" AND hasAny(attributeKeys, ")
            .push_text_array_param(
                &LOG_CODE_FILE_ATTRIBUTE_KEYS.map(str::to_string),
                ParamOptions::plain(),
            )
            .push_sql(
                ") GROUP BY filePath, functionName, lineNumber HAVING filePath != '' ORDER BY cnt DESC LIMIT ",
            )
            .push_param(ChParamType::UInt64, CODE_LOCATION_LIMIT.to_string());
        let question = format!("places-{}", hash_hex_64(pattern));
        Ok(self
            .pattern_rows(&statement, &question, project_id, service_id)
            .await?
            .iter()
            .map(|row| ErrorPatternCodeLocation {
                file_path: text(row, "filePath"),
                function_name: text(row, "functionName"),
                line_number: text(row, "lineNumber"),
            })
            .filter(|location| !location.file_path.trim().is_empty())
            .collect())
    }

    async fn failing_operations(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
    ) -> Result<Vec<OperationRow>, String> {
        TraceReads::operations(
            &self.traces(),
            project_id,
            service_id,
            trace_window(window.start, window.end),
            OperationSort::ErrorCount,
            TRACE_INSIGHT_OPERATION_ROWS,
        )
        .await
    }

    async fn failed_spans(
        &self,
        project_id: Uuid,
        service_id: &str,
        operation: &str,
        start: DateTime<Utc>,
        before: DateTime<Utc>,
    ) -> Result<Vec<SpanRow>, String> {
        TraceReads::failed_spans(
            &self.traces(),
            project_id,
            service_id,
            operation,
            trace_window(start, before),
            u32::try_from(LOG_INSIGHT_FAILED_SAMPLE_SIZE).unwrap_or(20),
        )
        .await
    }

    async fn log_counts_by_trace(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
        trace_ids: &[String],
    ) -> Result<HashMap<String, f64>, String> {
        let mut ids: Vec<String> = Vec::new();
        for trace_id in trace_ids {
            let id = trace_id.trim();
            if !id.is_empty() && !ids.iter().any(|kept| kept == id) {
                ids.push(id.to_string());
            }
        }
        ids.truncate(TRACE_LOG_COUNT_MAX_TRACES);
        let mut counts = HashMap::new();
        if ids.is_empty() {
            return Ok(counts);
        }
        let mut statement = Statement::new();
        statement
            .push_sql("SELECT traceId, count() AS cnt FROM LogItemV3 WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id)
            .push_sql(" AND traceId IN (");
        for (index, id) in ids.iter().enumerate() {
            if index > 0 {
                statement.push_sql(", ");
            }
            statement.push_text_param(id, ParamOptions::plain());
        }
        statement.push_sql(") AND retentionDate >= now() GROUP BY traceId");
        for row in self.rows(&statement).await? {
            let trace_id = text(&row, "traceId").trim().to_lowercase();
            let count = number(&row, "cnt");
            if !trace_id.is_empty() && count.is_finite() && count > 0.0 {
                *counts.entry(trace_id).or_insert(0.0) += count;
            }
        }
        Ok(counts)
    }

    async fn service_log_patterns(
        &self,
        project_id: Uuid,
        service_id: &str,
        window: LogInsightWindow,
    ) -> Result<ServiceLogPatterns, String> {
        let mut statement = Statement::new();
        statement.push_sql(
            "SELECT pattern, cnt, sampleBody, severities, sum(cnt) OVER () AS sampled FROM (SELECT ",
        );
        push_pattern_expression(&mut statement);
        statement.push_sql(&format!(
            " AS pattern, count() AS cnt, argMax(ifNull(body, ''), time) AS sampleBody, \
             groupUniqArray({ERROR_PATTERN_SEVERITY_ARRAY_LIMIT})(toString(severityText)) AS severities \
             FROM (SELECT body, time, severityText FROM LogItemV3"
        ));
        statement
            .push_sql(" WHERE projectId = ")
            .push_param(ChParamType::String, project_id.to_string())
            .push_sql(" AND time >= ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.start))
            .push_sql(" AND time < ")
            .push_param(ChParamType::DateTime64, clickhouse_time(window.end))
            .push_sql(" AND primaryEntityId = ")
            .push_param(ChParamType::String, service_id)
            .push_sql(" AND retentionDate >= now() AND notEmpty(trimBoth(ifNull(body, ''))) LIMIT ")
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_NOISY_SAMPLE_SIZE.to_string(),
            )
            .push_sql(
                ") GROUP BY pattern) WHERE pattern != '' ORDER BY cnt DESC, pattern ASC LIMIT ",
            )
            .push_param(
                ChParamType::UInt64,
                LOG_INSIGHT_NOISY_PATTERN_ROWS.to_string(),
            );
        let rows = self
            .pattern_rows(&statement, "noise", project_id, service_id)
            .await?;
        let sampled_log_count = rows
            .iter()
            .map(|row| number(row, "sampled"))
            .filter(|sampled| sampled.is_finite())
            .fold(0.0, f64::max);
        Ok(ServiceLogPatterns {
            sampled_log_count,
            patterns: Self::patterns_of(&rows),
        })
    }
}

#[cfg(test)]
#[path = "logs_tests.rs"]
mod coverage_tests;
