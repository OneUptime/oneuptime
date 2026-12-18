//! A trace, and the latest lines of a log search, added to a request in Code (Node's
//! `CodeTaskContextBuilder.buildTrace` and `buildLogs`, with the AI toolbox's `get_trace` and
//! `search_logs`): read now, as the person asking may read them - never as the server may - and
//! kept as a snapshot, redacted and capped.

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{DbError, InteractionProps};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::context::{cap_snapshot, shorten, RECORD_LABEL_LENGTH};
use super::present::{utf16_len, utf16_prefix};
use crate::daily_limits::to_iso_string;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most spans of a trace read (`MAX_TRACE_SPANS`).
const MAX_TRACE_SPANS: u32 = 500;

/// How many of a log search's lines are read, the latest first (`LOG_LINES`).
const LOG_LINES: u32 = 20;

/// The longest field of a line kept, in JavaScript characters (`MAX_FIELD_LENGTH`).
const MAX_FIELD_LENGTH: usize = 4000;

/// A span of a trace, as its line in the tree and a trace's performance patterns need it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TraceSpan {
    /// Its id.
    pub span_id: String,
    /// Its parent's, or nothing.
    pub parent_span_id: String,
    /// Its name.
    pub name: String,
    /// How long it took, in nanoseconds.
    pub duration_unix_nano: f64,
    /// Whether it ended in an error.
    pub is_error: bool,
    /// When it started, in nanoseconds since the epoch.
    pub start_time_unix_nano: f64,
    /// When it ended, in nanoseconds since the epoch.
    pub end_time_unix_nano: f64,
    /// Its attributes, as text (`db.statement`, `code.filepath`, ...).
    pub attributes: HashMap<String, String>,
    /// The service (or host, or cluster) it is of.
    pub primary_entity_id: Option<Uuid>,
}

/// A log line, as the AI is given one.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LogLine {
    /// When it was written.
    pub time: Option<DateTime<Utc>>,
    /// Its severity's name.
    pub severity: String,
    /// What it says.
    pub body: String,
    /// The trace it belongs to, or nothing.
    pub trace_id: String,
    /// The span, or nothing.
    pub span_id: String,
}

/// A log search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSearch {
    /// What the lines' body contains.
    pub text: String,
    /// The service they are from, when one is picked.
    pub service_id: Option<Uuid>,
    /// Since when.
    pub since: DateTime<Utc>,
    /// Until when.
    pub until: DateTime<Utc>,
    /// The most lines, the latest first.
    pub limit: u32,
}

/// Telemetry read as a person may read it: what their role, their labels and what they own let
/// them, held to by the same checks as the Traces and Logs pages. A read they may not make at
/// all is [`DbError::NotAuthorized`].
#[async_trait]
pub trait TelemetryReads: Send + Sync {
    /// The spans of a trace, the earliest first, at most `limit`.
    async fn trace_spans(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        trace_id: &str,
        limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError>;

    /// The lines of a log search.
    async fn log_lines(
        &self,
        props: &InteractionProps,
        project_id: Uuid,
        search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError>;

    /// The kinds of profile a window holds for the services `body` names, as the Profiler's
    /// `POST /telemetry/profiles/profile-types` answers it. A server that reads no profile says
    /// so.
    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Err(refused(PROFILES_NOT_READ_MESSAGE))
    }

    /// The functions a window's time went to, as the Profiler's
    /// `POST /telemetry/profiles/function-list` answers `body` (up to a thousand of them).
    async fn function_list(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Err(refused(PROFILES_NOT_READ_MESSAGE))
    }

    /// One function's part of a window, with who calls it and what it calls, as the Profiler's
    /// `POST /telemetry/profiles/function-focus` answers `body`.
    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Err(refused(PROFILES_NOT_READ_MESSAGE))
    }
}

/// What a read of a profile is told on a server that reads none.
pub const PROFILES_NOT_READ_MESSAGE: &str =
    "This OneUptime server reads no profiles for OneUptime AI.";

impl fmt::Debug for dyn TelemetryReads {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TelemetryReads")
    }
}

/// What a person who may not read it, or asks for what there is none of, is told.
fn refused(message: &str) -> DbError {
    DbError::BadData(message.to_string())
}

fn redacted(text: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(text, RedactionOptions::default()).text
}

/// The trace as a tree of its spans, a line each (`renderSpanTree`): each under its parent,
/// and one whose parent is not among them as a root.
fn span_tree(spans: &[TraceSpan]) -> Vec<String> {
    // The last of two spans with one id is the one its children are under, as a JavaScript Map
    // keeps it.
    let mut by_id: HashMap<&str, usize> = HashMap::new();
    let mut order: Vec<usize> = Vec::new();
    for (index, span) in spans.iter().enumerate() {
        match by_id.insert(span.span_id.as_str(), index) {
            Some(earlier) => {
                for known in order.iter_mut().filter(|known| **known == earlier) {
                    *known = index;
                }
            }
            None => order.push(index),
        }
    }
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for &index in &order {
        let parent = spans
            .get(index)
            .and_then(|span| by_id.get(span.parent_span_id.as_str()))
            .filter(|parent| **parent != index);
        match parent {
            Some(parent) => children.entry(*parent).or_default().push(index),
            None => roots.push(index),
        }
    }
    let mut lines = Vec::with_capacity(order.len());
    let mut left: Vec<(usize, usize)> = roots.into_iter().rev().map(|root| (root, 0)).collect();
    while let Some((index, depth)) = left.pop() {
        let Some(span) = spans.get(index) else {
            continue;
        };
        let duration = (span.duration_unix_nano / 1_000_000.0 * 100.0).round() / 100.0;
        lines.push(format!(
            "{}- {} ({duration}ms){}",
            "  ".repeat(depth),
            span.name,
            if span.is_error { " [ERROR]" } else { "" }
        ));
        let under = children.remove(&index).unwrap_or_default();
        left.extend(under.into_iter().rev().map(|child| (child, depth + 1)));
    }
    lines
}

/// The lines of a log search, a record each (`ToolResultSerializer.serializeRows`): a field
/// with nothing in it left out.
fn log_records(lines: &[LogLine]) -> String {
    lines
        .iter()
        .map(|line| {
            let fields = [
                ("time", line.time.map(to_iso_string).unwrap_or_default()),
                ("severity", line.severity.clone()),
                ("body", line.body.clone()),
                ("traceId", line.trace_id.clone()),
                ("spanId", line.span_id.clone()),
            ];
            let fields: Vec<String> = fields
                .into_iter()
                .filter(|(_, value)| !value.is_empty())
                .map(|(name, value)| {
                    let value = redacted(&value);
                    if utf16_len(&value) <= MAX_FIELD_LENGTH {
                        return format!("{name}={value}");
                    }
                    let kept = utf16_prefix(&value, MAX_FIELD_LENGTH);
                    format!("{name}={kept}… [truncated]")
                })
                .collect();
            format!("- {}", fields.join(" | "))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `buildTrace`: the trace's spans as the person may read them.
pub(crate) async fn trace_item(
    reads: &dyn TelemetryReads,
    props: &InteractionProps,
    project_id: Uuid,
    trace_id: &str,
) -> Result<Value, DbError> {
    const NOT_READ: &str = "That trace could not be read. You may not have access to traces.";
    let spans = reads
        .trace_spans(props, project_id, trace_id, MAX_TRACE_SPANS)
        .await
        .map_err(|error| not_read(error, NOT_READ))?;
    if spans.is_empty() {
        return Err(refused("No spans were found for that trace ID in this project. It may be mistyped, or older than your trace retention."));
    }
    let mut lines = span_tree(&spans);
    if u32::try_from(spans.len()).is_ok_and(|read| read >= MAX_TRACE_SPANS) {
        lines.push(format!("… trace truncated at {MAX_TRACE_SPANS} spans; deeper spans are omitted and some shown here may appear as roots because their parent was cut off."));
    }
    let tree = redacted(&lines.join("\n"));
    Ok(json!({
        "type": "Trace",
        "label": format!("Trace {}…", utf16_prefix(trace_id, 8)),
        "traceId": trace_id,
        "snapshot": cap_snapshot(&format!("Trace {trace_id} (span tree):\n{tree}")),
    }))
}

/// `buildLogs`: the latest lines whose body contains `text`, from the last `hours` hours.
pub(crate) async fn logs_item(
    reads: &dyn TelemetryReads,
    props: &InteractionProps,
    project_id: Uuid,
    (text, hours, service_id): (&str, i64, Option<Uuid>),
) -> Result<Value, DbError> {
    const NOT_READ: &str = "Logs could not be read. You may not have access to logs.";
    let until = Utc::now();
    let search = LogSearch {
        text: text.to_string(),
        service_id,
        since: until - Duration::hours(hours),
        until,
        limit: LOG_LINES,
    };
    let lines = reads
        .log_lines(props, project_id, &search)
        .await
        .map_err(|error| not_read(error, NOT_READ))?;
    let found = if lines.is_empty() {
        "(no matching log lines)".to_string()
    } else {
        log_records(&lines)
    };
    let mut item = Map::from_iter([
        ("type".to_string(), json!("Logs")),
        (
            "label".to_string(),
            json!(shorten(
                &format!("Logs matching \"{text}\""),
                RECORD_LABEL_LENGTH
            )),
        ),
        ("search".to_string(), json!(text)),
        ("hours".to_string(), json!(hours)),
        (
            "snapshot".to_string(),
            json!(cap_snapshot(&format!(
                "The latest log lines whose body contains \"{text}\", from the last {hours} hour(s), newest first:\n{found}"
            ))),
        ),
    ]);
    if let Some(service_id) = service_id {
        item.insert("serviceId".to_string(), json!(service_id));
    }
    Ok(Value::Object(item))
}

/// What a read that failed is told as: what the person may not read in `words`, and a failure
/// of the server's as it is.
pub(crate) fn not_read(error: DbError, words: &str) -> DbError {
    match error {
        DbError::NotAuthorized(_) | DbError::Forbidden(_) | DbError::NotFound(_) => refused(words),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(id: &str, parent: &str, name: &str, nanos: f64) -> TraceSpan {
        TraceSpan {
            span_id: id.to_string(),
            parent_span_id: parent.to_string(),
            name: name.to_string(),
            duration_unix_nano: nanos,
            ..TraceSpan::default()
        }
    }

    #[test]
    fn a_trace_is_drawn_as_a_tree_of_its_spans() {
        let mut failed = span("c", "b", "INSERT order", 1_234_567.0);
        failed.is_error = true;
        let spans = [
            span("a", "", "POST /checkout", 250_000_000.0),
            span("b", "a", "charge", 100_000_000.0),
            failed,
            span("d", "a", "email", 5_000.0),
            span("e", "gone", "worker", 3_000_000.0),
            span("f", "f", "own parent", 0.0),
        ];
        assert_eq!(
            span_tree(&spans),
            [
                "- POST /checkout (250ms)",
                "  - charge (100ms)",
                "    - INSERT order (1.23ms) [ERROR]",
                "  - email (0.01ms)",
                "- worker (3ms)",
                "- own parent (0ms)",
            ]
        );
    }

    #[test]
    fn a_log_line_is_a_record_without_its_secrets() {
        let token = ["ghp", "abcdefghijklmnopqrstuvwxyz0123456789"].join("_");
        let lines = [
            LogLine {
                time: DateTime::parse_from_rfc3339("2026-12-17T10:00:00.5Z")
                    .ok()
                    .map(|at| at.with_timezone(&Utc)),
                severity: "Error".to_string(),
                body: format!("push refused for {token}"),
                trace_id: "4bf92f3577b34da6".to_string(),
                span_id: String::new(),
            },
            LogLine {
                body: "x ".repeat(MAX_FIELD_LENGTH),
                ..LogLine::default()
            },
        ];
        let records = log_records(&lines);
        let (first, second) = records.split_once('\n').unwrap_or_default();
        assert_eq!(
            first,
            "- time=2026-12-17T10:00:00.500Z | severity=Error | body=push refused for [redacted-github-token] | traceId=4bf92f3577b34da6"
        );
        assert!(second.starts_with("- body=x x") && second.ends_with("… [truncated]"));
    }
}
