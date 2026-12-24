//! Services whose exceptions carry no stack trace (Node's `ExceptionMissingStackTraceDetector`
//! and the missing-stack-trace half of `Utils/Exceptions/ExceptionInsight`).
//!
//! A service whose exceptions seen in the last day were recorded with no stack trace at all,
//! and happened [`EXCEPTION_STACK_TRACE_MIN_OCCURRENCES`] or more times together (their
//! occurrence counts, since each was first seen): no frame says which of its code raised them,
//! so neither a person nor OneUptime AI can fix them. The Exceptions product's AI files it.
//!
//! Postgres only: an exception group keeps its stack trace once any occurrence brought one, so
//! a group whose stack trace is still empty never had one. No LLM.
//!
//! Only real failures count, as on the Issues list: groups that are not resolved, not archived,
//! and not a user's error or an expected denial. Only a service's: an exception whose
//! telemetry names a host or a cluster is nobody's code to change. The loudest services first,
//! at most [`EXCEPTION_STACK_TRACE_MAX_SERVICES`] a look, one finding each. The finding names no
//! exception of its own, so the triage's verdict on it - about instrumentation - is never kept
//! on an exception.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_markdown::MarkdownText;
use serde::Serialize;
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

use super::exception_text::{format_count, join_lines, line, plain, sanitize_exception_message};
use super::exceptions::NON_ACTIONABLE_ERROR_CLASSES;
use super::{
    DetectorContext, InsightCandidate, InsightDetector, EXCEPTION_MISSING_STACK_TRACE,
    SEVERITY_LOW, SEVERITY_MEDIUM,
};

/// The day each look reads: the exceptions last seen in it.
pub const EXCEPTION_STACK_TRACE_WINDOW_HOURS: i64 = 24;

/// The fewest times a service's exceptions without a stack trace happened, together, before it
/// is said to record them so: a handful is a one-off.
pub const EXCEPTION_STACK_TRACE_MIN_OCCURRENCES: i64 = 20;

/// The services read on each look, the loudest first.
pub const EXCEPTION_STACK_TRACE_MAX_SERVICES: usize = 3;

/// The exceptions without a stack trace one look reads, the loudest first.
pub const EXCEPTION_STACK_TRACE_GROUP_SCAN_LIMIT: i64 = 200;

/// The exceptions a finding names, the loudest first.
pub const EXCEPTION_STACK_TRACE_GROUPS_KEPT: usize = 5;

/// A finding this loud is Medium; the rest Low: it costs visibility.
pub const EXCEPTION_STACK_TRACE_MEDIUM_OCCURRENCES: i64 = 1000;

/// What every such finding's fingerprint starts with.
pub const EXCEPTION_STACK_TRACE_FINGERPRINT_PREFIX: &str = "exception-missing-stack-trace";

fn read_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// One finding per service: refreshed while it lasts.
pub fn stack_trace_fingerprint(service_id: &str) -> String {
    format!(
        "{EXCEPTION_STACK_TRACE_FINGERPRINT_PREFIX}:{}",
        read_id(service_id)
    )
}

/// One exception of the day with no stack trace, as the detector reads it: its service, its
/// words (sanitized) and how often it happened.
#[derive(Debug, Clone, PartialEq)]
pub struct StackTraceGroupReading {
    /// The exception group's id.
    pub telemetry_exception_id: String,
    /// The service it was raised in.
    pub service_id: String,
    /// Its type, sanitized.
    pub exception_type: String,
    /// Its message, sanitized.
    pub exception_message: String,
    /// How often it happened since it was first seen.
    pub occurrence_count: i64,
    /// When it was last seen (ISO-8601).
    pub last_seen_at: String,
}

/// A service the look picked, with its exceptions without a stack trace.
#[derive(Debug, Clone, PartialEq)]
pub struct StackTraceServicePick {
    /// The service's id, in lower case.
    pub service_id: String,
    /// The loudest first, all of them.
    pub groups: Vec<StackTraceGroupReading>,
    /// Their occurrence counts, summed.
    pub occurrence_count: i64,
}

/// The services whose exceptions without a stack trace happened often enough, together, the
/// loudest first - at most a few, each once (Node's `pickServicesMissingStackTraces`). An
/// exception that names no service is left out.
pub fn pick_services_missing_stack_traces(
    readings: &[StackTraceGroupReading],
) -> Vec<StackTraceServicePick> {
    let mut order: Vec<String> = Vec::new();
    let mut by_service: HashMap<String, StackTraceServicePick> = HashMap::new();
    for reading in readings {
        let service_id = read_id(&reading.service_id);
        if service_id.is_empty() || reading.telemetry_exception_id.is_empty() {
            continue;
        }
        let count = reading.occurrence_count.max(0);
        let pick = by_service.entry(service_id.clone()).or_insert_with(|| {
            order.push(service_id.clone());
            StackTraceServicePick {
                service_id: service_id.clone(),
                groups: Vec::new(),
                occurrence_count: 0,
            }
        });
        if pick
            .groups
            .iter()
            .any(|group| group.telemetry_exception_id == reading.telemetry_exception_id)
        {
            continue;
        }
        pick.groups.push(StackTraceGroupReading {
            service_id,
            occurrence_count: count,
            ..reading.clone()
        });
        pick.occurrence_count += count;
    }

    let mut picks: Vec<StackTraceServicePick> = order
        .into_iter()
        .filter_map(|service_id| by_service.remove(&service_id))
        .filter(|pick| pick.occurrence_count >= EXCEPTION_STACK_TRACE_MIN_OCCURRENCES)
        .map(|mut pick| {
            pick.groups.sort_by(|a, b| {
                b.occurrence_count
                    .cmp(&a.occurrence_count)
                    .then_with(|| a.telemetry_exception_id.cmp(&b.telemetry_exception_id))
            });
            pick
        })
        .collect();
    picks.sort_by(|a, b| {
        b.occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    picks.truncate(EXCEPTION_STACK_TRACE_MAX_SERVICES);
    picks
}

/// One exception a finding names (`ExceptionStackTraceGroupEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTraceGroupEvidence {
    /// The exception group's id.
    pub telemetry_exception_id: String,
    /// Its type, sanitized.
    pub exception_type: String,
    /// Its message, sanitized.
    pub exception_message: String,
    /// How often it happened since it was first seen.
    pub occurrence_count: i64,
    /// When it was last seen (ISO-8601).
    pub last_seen_at: String,
}

/// A finding's evidence, as the insight keeps it under `exceptionStackTrace`
/// (`ExceptionStackTraceInsightEvidence`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StackTraceEvidence {
    /// The service.
    pub service_id: String,
    /// The day read (ISO-8601).
    pub window_start_time: String,
    /// When it was read (ISO-8601).
    pub window_end_time: String,
    /// The loudest of them, loudest first.
    pub exceptions: Vec<StackTraceGroupEvidence>,
    /// How many kinds of exception had no stack trace.
    pub exception_count: usize,
    /// How often they happened since each was first seen.
    pub occurrence_count: i64,
    /// The service's exceptions of the same day that did carry a stack trace.
    pub with_stack_trace_count: i64,
}

impl StackTraceEvidence {
    /// A picked service's evidence (`buildExceptionStackTraceEvidence`).
    pub fn of(
        pick: &StackTraceServicePick,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        with_stack_trace_count: i64,
    ) -> Self {
        Self {
            service_id: pick.service_id.clone(),
            window_start_time: iso(window_start),
            window_end_time: iso(window_end),
            exceptions: pick
                .groups
                .iter()
                .take(EXCEPTION_STACK_TRACE_GROUPS_KEPT)
                .map(|group| StackTraceGroupEvidence {
                    telemetry_exception_id: group.telemetry_exception_id.clone(),
                    exception_type: group.exception_type.clone(),
                    exception_message: group.exception_message.clone(),
                    occurrence_count: group.occurrence_count,
                    last_seen_at: group.last_seen_at.clone(),
                })
                .collect(),
            exception_count: pick.groups.len(),
            occurrence_count: pick.occurrence_count,
            with_stack_trace_count: with_stack_trace_count.max(0),
        }
    }

    /// Whether none of the service's exceptions of the day carried a stack trace.
    fn is_every_exception(&self) -> bool {
        self.with_stack_trace_count == 0
    }

    /// `getExceptionStackTraceSeverity`.
    pub fn severity(&self) -> &'static str {
        if self.occurrence_count >= EXCEPTION_STACK_TRACE_MEDIUM_OCCURRENCES {
            SEVERITY_MEDIUM
        } else {
            SEVERITY_LOW
        }
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// An exception as the finding names it: `TimeoutError: deadline exceeded`
/// (`describeStackTraceGroup`).
pub fn describe_stack_trace_group(group: &StackTraceGroupEvidence) -> String {
    let parts: Vec<&str> = [&group.exception_type, &group.exception_message]
        .into_iter()
        .map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .collect();
    if parts.is_empty() {
        "An exception".to_string()
    } else {
        parts.join(": ")
    }
}

fn count(count: i64) -> String {
    format_count(count as f64)
}

fn times(occurrences: i64) -> String {
    if occurrences == 1 {
        "once".to_string()
    } else {
        format!("{} times", count(occurrences))
    }
}

/// How often exceptions happened, as their occurrence counts say it: since each was first
/// seen, not only on the day read.
fn times_since_first_seen(evidence: &StackTraceEvidence) -> String {
    if evidence.exception_count == 1 {
        format!(
            "{} since it was first seen",
            times(evidence.occurrence_count)
        )
    } else {
        format!(
            "{} since they were first seen",
            times(evidence.occurrence_count)
        )
    }
}

fn exceptions_noun(exceptions: usize) -> &'static str {
    if exceptions == 1 {
        "exception"
    } else {
        "exceptions"
    }
}

/// The insight's title, the service named "in" it (`getExceptionStackTraceTitle`).
pub fn stack_trace_title(evidence: &StackTraceEvidence, service_name: &str) -> String {
    let service = if service_name.is_empty() {
        "a service"
    } else {
        service_name
    };
    if evidence.is_every_exception() {
        format!("Exceptions in {service} have no stack trace")
    } else if evidence.exception_count == 1 {
        format!("An exception in {service} has no stack trace")
    } else {
        format!(
            "{} exceptions in {service} have no stack trace",
            count(evidence.exception_count as i64)
        )
    }
}

/// The evidence as a person reads it on the insight, real numbers only
/// (`buildExceptionStackTraceDetail`). The exceptions' words are the service's, written into
/// Markdown escaped.
pub fn build_stack_trace_detail(service_name: &str, evidence: &StackTraceEvidence) -> String {
    let is_one = evidence.exception_count == 1;
    let exception_count = count(evidence.exception_count as i64);
    let since = times_since_first_seen(evidence);
    let mut lines: Vec<MarkdownText> = vec![
        line(&["**Missing stack traces in ", "**"], &[service_name]),
        plain(""),
        line(
            &["- Seen in the last day: ", " ", " with no stack trace"],
            &[&exception_count, exceptions_noun(evidence.exception_count)],
        ),
        if is_one {
            line(&["- It has happened ", ""], &[&since])
        } else {
            line(&["- Together they have happened ", ""], &[&since])
        },
        if evidence.is_every_exception() {
            plain("- None of its exceptions seen that day carried a stack trace")
        } else {
            let carried = count(evidence.with_stack_trace_count);
            line(
                &[
                    "- ",
                    " of its other exceptions seen that day carried a stack trace",
                ],
                &[&carried],
            )
        },
        plain(if is_one {
            "- Without a stack trace, nothing shows where in its code it was raised"
        } else {
            "- Without a stack trace, nothing shows where in its code they were raised"
        }),
    ];
    if !evidence.exceptions.is_empty() {
        lines.push(plain(""));
        lines.push(plain(
            if evidence.exception_count > evidence.exceptions.len() {
                "**The loudest of them**"
            } else {
                "**The exceptions**"
            },
        ));
        lines.push(plain(""));
        for group in &evidence.exceptions {
            let described = describe_stack_trace_group(group);
            let happened = times(group.occurrence_count);
            lines.push(line(&["- `", "` (", ")"], &[&described, &happened]));
        }
    }
    join_lines(&lines)
}

/// The problem, in sentences: the opening of the request OneUptime writes, and of the
/// person's. The exceptions are the ones seen in the day read; how often they happened is their
/// occurrence count, since each was first seen (`describeExceptionStackTraceProblem`).
pub fn describe_stack_trace_problem(evidence: &StackTraceEvidence, service_name: &str) -> String {
    let service = if service_name.is_empty() {
        "the service"
    } else {
        service_name
    };
    let is_one = evidence.exception_count == 1;
    let loudest = evidence
        .exceptions
        .iter()
        .map(|group| {
            format!(
                "{} ({})",
                describe_stack_trace_group(group),
                times(group.occurrence_count)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    let recorded = format!(
        "In the last day {service} recorded {} {}",
        count(evidence.exception_count as i64),
        exceptions_noun(evidence.exception_count)
    );
    let others = if evidence.with_stack_trace_count == 1 {
        "while 1 other carried one".to_string()
    } else {
        format!(
            "while {} others carried one",
            count(evidence.with_stack_trace_count)
        )
    };
    let opening = if evidence.is_every_exception() {
        let none = if is_one {
            "it carried no stack trace"
        } else {
            "none of them carried a stack trace"
        };
        format!("{recorded}, and {none}.")
    } else {
        format!("{recorded} without a stack trace, {others}.")
    };
    let together = if is_one {
        "It has".to_string()
    } else if evidence.is_every_exception() {
        "Together they have".to_string()
    } else {
        format!(
            "Together those {} have",
            count(evidence.exception_count as i64)
        )
    };
    let raised = if is_one { "it was" } else { "they were" };
    let mut sentences = vec![
        opening,
        format!("{together} happened {}.", times_since_first_seen(evidence)),
        format!("Without one, nobody can tell where in its code {raised} raised."),
    ];
    if !loudest.is_empty() {
        sentences.push(format!("The loudest: {loudest}."));
    }
    sentences.join(" ")
}

/// The request's first line: what to do, and where - the task's title in Code, the service
/// named "in" it as the finding names it (`getExceptionStackTraceRequestTitle`).
pub fn stack_trace_request_title(service_name: &str) -> String {
    let service = if service_name.is_empty() {
        "this service"
    } else {
        service_name
    };
    format!("Record a stack trace with each exception in {service}")
}

/// What the AI is asked to do - and what it must not (`STACK_TRACE_ASK`).
const STACK_TRACE_ASK: &str = "Make the service record a stack trace with every exception it records: raise errors that carry one (an Error object rather than a string, or in Go an error wrapped with its stack), and record each exception where it is caught with the error itself, so its stack trace goes with it (in OpenTelemetry, recordException with the error, and in Go RecordError with trace.WithStackTrace(true)). Do not change what the code does, and record no secrets or personal data. If you find where one of these exceptions comes from, say so.";

/// The leave OneUptime gives the AI on a task nobody waits on (`STACK_TRACE_LEAVE`).
const STACK_TRACE_LEAVE: &str = "If this service records its exceptions somewhere other than this repository, say where and change nothing.";

/// What OneUptime asks the AI, for a finding: the title, what was found, and what to do - said
/// as OneUptime's own, with leave to change nothing, when OneUptime starts the task itself
/// (`buildExceptionStackTraceRequestMessage`).
pub fn build_stack_trace_request_message(
    evidence: &StackTraceEvidence,
    service_name: &str,
    is_started_by_oneuptime: bool,
) -> String {
    let problem = describe_stack_trace_problem(evidence, service_name);
    [
        stack_trace_request_title(service_name),
        String::new(),
        if is_started_by_oneuptime {
            format!("OneUptime found this in the service's exceptions on its own. {problem}")
        } else {
            problem
        },
        String::new(),
        if is_started_by_oneuptime {
            format!("{STACK_TRACE_ASK} {STACK_TRACE_LEAVE}")
        } else {
            STACK_TRACE_ASK.to_string()
        },
    ]
    .join("\n")
}

/// What the task is told OneUptime found, beside the exception it is given: the deterministic
/// evidence, in plain text (`buildExceptionStackTraceEvidenceNote`).
pub fn build_stack_trace_evidence_note(evidence: &StackTraceEvidence) -> String {
    let mut lines = vec![
        format!(
            "Window: {} to {}",
            evidence.window_start_time, evidence.window_end_time
        ),
        format!(
            "Exceptions seen in the window without a stack trace: {}, {}",
            count(evidence.exception_count as i64),
            times_since_first_seen(evidence)
        ),
        format!(
            "Exceptions of the service seen in the window with a stack trace: {}",
            count(evidence.with_stack_trace_count)
        ),
    ];
    if !evidence.exceptions.is_empty() {
        lines.push(String::new());
        for group in &evidence.exceptions {
            lines.push(format!(
                "{} ({}, last seen {})",
                describe_stack_trace_group(group),
                times(group.occurrence_count),
                group.last_seen_at
            ));
        }
    }
    lines.join("\n")
}

/// A whole number the evidence keeps, however JSON wrote it.
fn whole_at(value: &serde_json::Value, key: &str) -> i64 {
    value
        .get(key)
        .and_then(serde_json::Value::as_f64)
        .filter(|number| number.is_finite())
        .map_or(0, |number| number as i64)
}

/// A text the evidence keeps, "" for none.
fn text_at(value: &serde_json::Value, key: &str) -> String {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string()
}

impl StackTraceEvidence {
    /// The evidence an insight keeps under `exceptionStackTrace`, as its fix reads it back:
    /// none when it names no service (`ExceptionInsightFix.getStackTraceEvidence`).
    pub fn from_json(value: &serde_json::Value) -> Option<Self> {
        let service_id = text_at(value, "serviceId");
        if service_id.is_empty() {
            return None;
        }
        let exceptions = value
            .get("exceptions")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter(|group| group.is_object())
            .map(|group| StackTraceGroupEvidence {
                telemetry_exception_id: text_at(group, "telemetryExceptionId"),
                exception_type: text_at(group, "exceptionType"),
                exception_message: text_at(group, "exceptionMessage"),
                occurrence_count: whole_at(group, "occurrenceCount"),
                last_seen_at: text_at(group, "lastSeenAt"),
            })
            .collect();
        Some(Self {
            service_id,
            window_start_time: text_at(value, "windowStartTime"),
            window_end_time: text_at(value, "windowEndTime"),
            exceptions,
            exception_count: usize::try_from(whole_at(value, "exceptionCount")).unwrap_or(0),
            occurrence_count: whole_at(value, "occurrenceCount"),
            with_stack_trace_count: whole_at(value, "withStackTraceCount"),
        })
    }
}

/// The detector (Node's `ExceptionMissingStackTraceDetector`), run by the Exceptions product's
/// AI. Postgres only. What was merged into another exception counts on that one.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExceptionMissingStackTraceDetector;

#[async_trait]
impl InsightDetector for ExceptionMissingStackTraceDetector {
    fn insight_type(&self) -> &'static str {
        EXCEPTION_MISSING_STACK_TRACE
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let window_start = ctx.now - ChronoDuration::hours(EXCEPTION_STACK_TRACE_WINDOW_HOURS);
        let non_actionable: Vec<String> = NON_ACTIONABLE_ERROR_CLASSES
            .iter()
            .map(|class| (*class).to_string())
            .collect();
        // Loudest first, so the groups read at the limit are the same every look.
        let rows = sqlx::query(
            r#"SELECT "_id", "message", "exceptionType", "occuranceCount", "lastSeenAt",
                      "primaryEntityId"
               FROM "TelemetryException"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "mergedIntoTelemetryExceptionId" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NULL
                 AND "lastSeenAt" >= $2
                 AND "isResolved" = FALSE
                 AND "isArchived" = FALSE
                 AND NOT ("errorClass" = ANY($3))
                 AND ("stackTrace" = '' OR "stackTrace" IS NULL)
               ORDER BY "occuranceCount" DESC, "firstSeenAt" ASC
               LIMIT $4"#,
        )
        .bind(ctx.project_id)
        .bind(window_start)
        .bind(&non_actionable)
        .bind(EXCEPTION_STACK_TRACE_GROUP_SCAN_LIMIT)
        .fetch_all(ctx.pool)
        .await
        .map_err(|error| error.to_string())?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let entity_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|row| row.try_get::<Option<Uuid>, _>("primaryEntityId").ok())
            .flatten()
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        let services = service_names(ctx, &entity_ids).await?;

        let mut readings = Vec::with_capacity(rows.len());
        for row in &rows {
            let read = |error: sqlx::Error| error.to_string();
            let id: Uuid = row.try_get("_id").map_err(read)?;
            let Some(service_id) = row
                .try_get::<Option<Uuid>, _>("primaryEntityId")
                .map_err(read)?
                .filter(|id| services.contains_key(id))
            else {
                continue;
            };
            let text = |name: &str| -> Result<String, String> {
                Ok(row
                    .try_get::<Option<String>, _>(name)
                    .map_err(read)?
                    .unwrap_or_default())
            };
            let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt").map_err(read)?;
            readings.push(StackTraceGroupReading {
                telemetry_exception_id: id.to_string(),
                service_id: service_id.to_string(),
                exception_type: sanitize_exception_message(&text("exceptionType")?),
                exception_message: sanitize_exception_message(&text("message")?),
                occurrence_count: i64::from(
                    row.try_get::<Option<i32>, _>("occuranceCount")
                        .map_err(read)?
                        .unwrap_or(0),
                ),
                last_seen_at: iso(last_seen_at.unwrap_or(ctx.now)),
            });
        }

        let mut candidates = Vec::new();
        for pick in pick_services_missing_stack_traces(&readings) {
            let Ok(service_id) = Uuid::parse_str(&pick.service_id) else {
                continue;
            };
            let service_name = services.get(&service_id).cloned().unwrap_or_default();
            let with_stack_trace = count_with_stack_trace(ctx, service_id, window_start).await?;
            let evidence = StackTraceEvidence::of(&pick, window_start, ctx.now, with_stack_trace);
            candidates.push(InsightCandidate {
                insight_type: EXCEPTION_MISSING_STACK_TRACE,
                fingerprint: stack_trace_fingerprint(&pick.service_id),
                title: stack_trace_title(&evidence, &service_name),
                detail_markdown: build_stack_trace_detail(&service_name, &evidence),
                severity: evidence.severity(),
                evidence: json!({ "exceptionStackTrace": evidence }),
                service_name: Some(service_name).filter(|name| !name.is_empty()),
                resource_id: None,
                telemetry_service_id: Some(service_id),
                telemetry_exception_id: None,
                trace_id: None,
                metric_name: None,
            });
        }
        Ok(candidates)
    }
}

/// The names of the entities that are the project's services, by id: a host's or a cluster's
/// id finds none.
async fn service_names(
    ctx: &DetectorContext<'_>,
    entity_ids: &[Uuid],
) -> Result<HashMap<Uuid, String>, String> {
    if entity_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name" FROM "Service"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(ctx.project_id)
    .bind(entity_ids)
    .fetch_all(ctx.pool)
    .await
    .map_err(|error| error.to_string())?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get::<Uuid, _>("_id")?,
                row.try_get::<Option<String>, _>("name")?
                    .unwrap_or_default(),
            ))
        })
        .collect::<Result<HashMap<_, _>, sqlx::Error>>()
        .map_err(|error| error.to_string())
}

/// The service's exceptions of the same day that did carry a stack trace, whatever their
/// status: none says the service records every exception without one.
async fn count_with_stack_trace(
    ctx: &DetectorContext<'_>,
    service_id: Uuid,
    window_start: DateTime<Utc>,
) -> Result<i64, String> {
    sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM "TelemetryException"
           WHERE "projectId" = $1 AND "primaryEntityId" = $2 AND "lastSeenAt" >= $3
             AND "stackTrace" <> '' AND "deletedAt" IS NULL
             AND "mergedIntoTelemetryExceptionId" IS NULL
             AND "formerFingerprintOfTelemetryExceptionId" IS NULL"#,
    )
    .bind(ctx.project_id)
    .bind(service_id)
    .bind(window_start)
    .fetch_one(ctx.pool)
    .await
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(id: &str, service: &str, count: i64) -> StackTraceGroupReading {
        StackTraceGroupReading {
            telemetry_exception_id: id.to_string(),
            service_id: service.to_string(),
            exception_type: "TimeoutError".to_string(),
            exception_message: format!("deadline {id} exceeded"),
            occurrence_count: count,
            last_seen_at: "2026-12-18T10:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn the_loudest_services_with_enough_occurrences_are_picked_each_once() {
        let readings = vec![
            reading("e1", "AAA", 15),
            reading("e2", "aaa ", 10),
            // The same group read twice counts once.
            reading("e2", "aaa", 10),
            reading("e3", "bbb", 19),
            reading("e4", "ccc", 40),
            reading("e5", "ddd", 25),
            reading("e6", "eee", 25),
            // An exception that names no service is nobody's.
            reading("e7", "", 500),
            reading("", "fff", 500),
        ];
        let picks = pick_services_missing_stack_traces(&readings);
        let summary: Vec<(&str, i64, Vec<&str>)> = picks
            .iter()
            .map(|pick| {
                (
                    pick.service_id.as_str(),
                    pick.occurrence_count,
                    pick.groups
                        .iter()
                        .map(|group| group.telemetry_exception_id.as_str())
                        .collect(),
                )
            })
            .collect();
        // bbb's 19 is a one-off; ddd and eee tie, and the one with the lower id goes first;
        // at most three.
        assert_eq!(
            summary,
            vec![
                ("ccc", 40, vec!["e4"]),
                ("aaa", 25, vec!["e1", "e2"]),
                ("ddd", 25, vec!["e5"]),
            ]
        );
        assert!(picks[1]
            .groups
            .iter()
            .all(|group| group.service_id == "aaa"));
    }

    fn evidence(exceptions: usize, occurrences: i64, with_stack_trace: i64) -> StackTraceEvidence {
        let groups: Vec<StackTraceGroupReading> = (0..exceptions)
            .map(|index| {
                reading(
                    &format!("e{index}"),
                    "svc",
                    if index == 0 {
                        occurrences - (exceptions as i64 - 1)
                    } else {
                        1
                    },
                )
            })
            .collect();
        let pick = StackTraceServicePick {
            service_id: "svc".to_string(),
            groups,
            occurrence_count: occurrences,
        };
        let start = DateTime::parse_from_rfc3339("2026-12-17T10:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        StackTraceEvidence::of(
            &pick,
            start,
            start + ChronoDuration::hours(24),
            with_stack_trace,
        )
    }

    #[test]
    fn the_title_and_severity_say_what_was_found() {
        let every = evidence(3, 1_000, 0);
        assert_eq!(
            stack_trace_title(&every, "checkout"),
            "Exceptions in checkout have no stack trace"
        );
        assert_eq!(every.severity(), "Medium");
        let one = evidence(1, 999, 4);
        assert_eq!(
            stack_trace_title(&one, ""),
            "An exception in a service has no stack trace"
        );
        assert_eq!(one.severity(), "Low");
        assert_eq!(
            stack_trace_title(&evidence(1_200, 5_000, 2), "api"),
            "1,200 exceptions in api have no stack trace"
        );
        assert_eq!(evidence(7, 30, 0).exceptions.len(), 5);
        assert_eq!(evidence(7, 30, 0).exception_count, 7);
        assert_eq!(
            stack_trace_fingerprint(" ABC "),
            "exception-missing-stack-trace:abc"
        );
    }

    /// What Node's `buildExceptionStackTraceDetail` writes for the same evidence.
    #[test]
    fn the_detail_names_the_loudest_exceptions_with_their_words_escaped() {
        let mut found = evidence(7, 30, 0);
        found.exceptions[0].exception_message = "the `order` *failed*".to_string();
        found.exceptions[1].exception_type = String::new();
        found.exceptions[1].exception_message = String::new();
        assert_eq!(
            build_stack_trace_detail("check_out *now* [x]", &found),
            [
                "**Missing stack traces in check_out \\*now\\* \\[x\\]**",
                "",
                "- Seen in the last day: 7 exceptions with no stack trace",
                "- Together they have happened 30 times since they were first seen",
                "- None of its exceptions seen that day carried a stack trace",
                "- Without a stack trace, nothing shows where in its code they were raised",
                "",
                "**The loudest of them**",
                "",
                "- `` TimeoutError: the `order` *failed* `` (24 times)",
                "- `An exception` (once)",
                "- `TimeoutError: deadline e2 exceeded` (once)",
                "- `TimeoutError: deadline e3 exceeded` (once)",
                "- `TimeoutError: deadline e4 exceeded` (once)",
            ]
            .join("\n")
        );

        let one = evidence(1, 21, 1);
        assert_eq!(
            build_stack_trace_detail("api", &one),
            [
                "**Missing stack traces in api**",
                "",
                "- Seen in the last day: 1 exception with no stack trace",
                "- It has happened 21 times since it was first seen",
                "- 1 of its other exceptions seen that day carried a stack trace",
                "- Without a stack trace, nothing shows where in its code it was raised",
                "",
                "**The exceptions**",
                "",
                "- `TimeoutError: deadline e0 exceeded` (21 times)",
            ]
            .join("\n")
        );
        assert!(build_stack_trace_detail("", &one).starts_with("**Missing stack traces in **\n\n"));
        let evidence = serde_json::to_value(&one).unwrap_or_default();
        assert_eq!(evidence["windowStartTime"], "2026-12-17T10:00:00.000Z");
        assert_eq!(evidence["withStackTraceCount"], 1);
        assert_eq!(evidence["exceptions"][0]["telemetryExceptionId"], "e0");
        assert_eq!(
            evidence["exceptions"][0]["lastSeenAt"],
            "2026-12-18T10:00:00.000Z"
        );
    }

    /// Node's `stackTraceEvidence()` of the stack-trace texts' tests: payments' two exceptions,
    /// none of the day's with a stack trace.
    fn payments(
        exception_count: usize,
        occurrence_count: i64,
        with_stack_trace_count: i64,
        named: bool,
    ) -> StackTraceEvidence {
        let group =
            |id: &str, kind: &str, message: &str, count: i64, at: &str| StackTraceGroupEvidence {
                telemetry_exception_id: id.to_string(),
                exception_type: kind.to_string(),
                exception_message: message.to_string(),
                occurrence_count: count,
                last_seen_at: at.to_string(),
            };
        StackTraceEvidence {
            service_id: "svc".to_string(),
            window_start_time: "2026-10-23T09:00:00.000Z".to_string(),
            window_end_time: "2026-10-24T09:00:00.000Z".to_string(),
            exceptions: match named {
                true => vec![
                    group(
                        "e1",
                        "TimeoutError",
                        "context deadline exceeded",
                        900,
                        "2026-10-24T08:55:00.000Z",
                    ),
                    group(
                        "e2",
                        "*errors.errorString",
                        "",
                        340,
                        "2026-10-24T08:40:00.000Z",
                    ),
                ],
                false => Vec::new(),
            },
            exception_count,
            occurrence_count,
            with_stack_trace_count,
        }
    }

    #[test]
    fn the_problem_in_sentences_with_the_loudest_exceptions() {
        assert_eq!(
            describe_stack_trace_problem(&payments(2, 1240, 0, true), "payments"),
            "In the last day payments recorded 2 exceptions, and none of them carried a stack trace. Together they have happened 1,240 times since they were first seen. Without one, nobody can tell where in its code they were raised. The loudest: TimeoutError: context deadline exceeded (900 times), *errors.errorString (340 times)."
        );
        assert_eq!(
            describe_stack_trace_problem(&payments(1, 25, 30, false), "payments"),
            "In the last day payments recorded 1 exception without a stack trace, while 30 others carried one. It has happened 25 times since it was first seen. Without one, nobody can tell where in its code it was raised."
        );
        assert_eq!(
            describe_stack_trace_problem(&payments(3, 60, 1, false), "payments"),
            "In the last day payments recorded 3 exceptions without a stack trace, while 1 other carried one. Together those 3 have happened 60 times since they were first seen. Without one, nobody can tell where in its code they were raised."
        );
        assert_eq!(
            describe_stack_trace_problem(&payments(1, 42, 0, false), "payments"),
            "In the last day payments recorded 1 exception, and it carried no stack trace. It has happened 42 times since it was first seen. Without one, nobody can tell where in its code it was raised."
        );
        assert!(
            describe_stack_trace_problem(&payments(2, 1240, 0, false), "")
                .starts_with("In the last day the service recorded 2 exceptions, ")
        );
    }

    #[test]
    fn what_oneuptime_asks_the_ai_about_missing_stack_traces() {
        assert_eq!(
            stack_trace_request_title("payments"),
            "Record a stack trace with each exception in payments"
        );
        assert_eq!(
            stack_trace_request_title(""),
            "Record a stack trace with each exception in this service"
        );
        let own = build_stack_trace_request_message(&payments(2, 1240, 0, true), "payments", true);
        let lines: Vec<&str> = own.split('\n').collect();
        assert_eq!(
            lines[0],
            "Record a stack trace with each exception in payments"
        );
        assert_eq!(lines[1], "");
        assert!(lines[2].starts_with("OneUptime found this in the service's exceptions on its own. In the last day payments recorded 2 exceptions"));
        for asked in [
            "Make the service record a stack trace with every exception it records",
            "trace.WithStackTrace(true)",
            "Do not change what the code does",
            "If this service records its exceptions somewhere other than this repository, say where and change nothing.",
        ] {
            assert!(lines[4].contains(asked), "{asked}");
        }
        let asked =
            build_stack_trace_request_message(&payments(2, 1240, 0, true), "payments", false);
        assert!(!asked.contains("OneUptime found this"));
        assert!(!asked.contains("change nothing"));
        assert!(asked.contains("record no secrets or personal data"));
    }

    #[test]
    fn the_note_names_the_window_the_counts_and_each_exception() {
        assert_eq!(
            build_stack_trace_evidence_note(&payments(2, 1240, 0, true)),
            [
                "Window: 2026-10-23T09:00:00.000Z to 2026-10-24T09:00:00.000Z",
                "Exceptions seen in the window without a stack trace: 2, 1,240 times since they were first seen",
                "Exceptions of the service seen in the window with a stack trace: 0",
                "",
                "TimeoutError: context deadline exceeded (900 times, last seen 2026-10-24T08:55:00.000Z)",
                "*errors.errorString (340 times, last seen 2026-10-24T08:40:00.000Z)",
            ]
            .join("\n")
        );
        assert!(!build_stack_trace_evidence_note(&payments(2, 1240, 0, false)).contains("\n\n"));
    }

    #[test]
    fn the_evidence_an_insight_keeps_reads_back_as_it_was_written() {
        let written = payments(2, 1240, 3, true);
        let json = serde_json::to_value(&written).unwrap_or_default();
        assert_eq!(StackTraceEvidence::from_json(&json), Some(written));
        assert_eq!(
            StackTraceEvidence::from_json(&json!({ "serviceId": "" })),
            None
        );
        assert_eq!(StackTraceEvidence::from_json(&json!(null)), None);
    }
}
