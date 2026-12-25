//! THE CODE AGENT'S PRODUCTION TELEMETRY TOOLS (Node's `CodeAgentTelemetryTools`).
//!
//! Read-only tools the in-house code agent calls through the server
//! (`/api/ai-agent-data/get-telemetry-tools`, `/api/ai-agent-data/run-telemetry-tool`) while it
//! reviews a pull request or writes a fix:
//!
//! 1. `find_production_exceptions`
//! 2. `query_traces`
//! 3. `get_trace`
//! 4. `search_logs`
//! 5. `query_metrics`
//! 6. `find_production_incidents`
//! 7. `recent_deploys`
//!
//! Every read is held to the run's scope ([`CodeAgentScope`]): its project, its pull request's
//! read audience (#9576), and the services its repository serves. A tool that reads one service
//! takes `serviceId`, refuses any service outside the scope during `prepare` before anything is
//! read or counted, and forces the scoped service ID into every query.

mod exceptions_and_traces;
mod logs_metrics_incidents_deploys;
#[cfg(test)]
mod tests;

use exceptions_and_traces::*;
pub(crate) use logs_metrics_incidents_deploys::QueryClientChangeTelemetry;
use logs_metrics_incidents_deploys::*;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_db_pg::read_audience::ReadAudience;
use ou_db_pg::read_audience_reader::read_readable_ids;
use ou_db_pg::PgService;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::telemetry_scope::{CodeAgentScope, ScopedService};
use crate::code_task::stack_repository::{candidate_paths, paths_with_line_number};
use crate::governance::untrusted_line;
use crate::redaction::SerializedResult;
use crate::toolbox::ClickHouseQueryClient;

/// How far back `find_production_exceptions` reads by default, and at most.
pub const DEFAULT_EXCEPTION_WINDOW_DAYS: i64 = 7;
pub const MAX_EXCEPTION_WINDOW_DAYS: i64 = 30;

/// How far back `find_production_incidents` reads by default, and at most.
pub const DEFAULT_INCIDENT_WINDOW_DAYS: i64 = 90;
pub const MAX_INCIDENT_WINDOW_DAYS: i64 = 365;

/// How far back `recent_deploys` reads by default, and at most.
pub const DEFAULT_DEPLOY_WINDOW_DAYS: i64 = 7;
pub const MAX_DEPLOY_WINDOW_DAYS: i64 = 30;

/// The most repository paths one call matches against (`MAX_PATHS_PER_CALL`).
pub const MAX_PATHS_PER_CALL: usize = 10;

/// The most exception groups read for one searched term (`MAX_EXCEPTION_GROUPS_PER_TERM`).
pub(super) const MAX_EXCEPTION_GROUPS_PER_TERM: i64 = 25;

/// The most frames of one exception a result shows (`MAX_FRAMES_PER_EXCEPTION`).
pub(super) const MAX_FRAMES_PER_EXCEPTION: usize = 5;

/// The stack-trace lines read for frames, and the longest line read.
pub(super) const MAX_STACK_TRACE_LINES: usize = 200;
pub(super) const MAX_STACK_TRACE_LINE_LENGTH: usize = 2_000;

/// The most spans of one trace `get_trace` reads (`MAX_TRACE_SPANS`).
pub(super) const MAX_TRACE_SPANS: usize = 300;

/// The most incidents read before files and text narrow them (`MAX_INCIDENTS_READ`).
pub(super) const MAX_INCIDENTS_READ: i64 = 50;

/// The most of this repository's fix runs read for incidents they fixed (`MAX_FIX_RUNS_READ`).
pub(super) const MAX_FIX_RUNS_READ: i64 = 100;

/// The most metric names listed for a service (`MAX_METRIC_NAMES`).
pub(super) const MAX_METRIC_NAMES: i64 = 100;

/// How many of a scope's services a refusal lists (`MAX_LISTED_SERVICE_CHOICES`).
pub(super) const MAX_LISTED_SERVICE_CHOICES: usize = 20;

/// Timeout for checking which services have uploaded source maps.
pub(super) const SOURCE_MAP_PRESENCE_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum attribute filters in `query_metrics`.
pub(super) const MAX_ATTRIBUTE_FILTERS: usize = 10;
/// Maximum `groupBy` keys in `query_metrics`.
pub(super) const MAX_GROUP_BY_KEYS: usize = 3;
/// Maximum attribute key length.
pub(super) const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
/// Maximum attribute value length.
pub(super) const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1_024;
/// Maximum series returned by a grouped metric query.
pub(super) const MAX_METRIC_SERIES: usize = 10;

/// Ordered names of Node's 7 code-agent production telemetry tools.
pub const CODE_AGENT_TELEMETRY_TOOL_NAMES: [&str; 7] = [
    "find_production_exceptions",
    "query_traces",
    "get_trace",
    "search_logs",
    "query_metrics",
    "find_production_incidents",
    "recent_deploys",
];

/// What one tool call gives the model (`CodeAgentTelemetryToolOutput`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeAgentTelemetryToolOutput {
    pub text: String,
    pub row_count: usize,
    pub citation_label: String,
    pub is_truncated: bool,
}

/// Datastore handles handed to a prepared production telemetry read.
#[derive(Clone)]
pub struct TelemetryToolStores {
    pub pool: Option<PgPool>,
    pub db: Option<Arc<PgService>>,
    pub clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
}

impl fmt::Debug for TelemetryToolStores {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryToolStores")
            .field("has_pool", &self.pool.is_some())
            .field("has_db", &self.db.is_some())
            .field("has_clickhouse", &self.clickhouse.is_some())
            .finish()
    }
}

/// A validated tool call whose arguments were checked against the run's scope (`PreparedTelemetryRead`).
pub type PreparedTelemetryRead = Box<
    dyn FnOnce(
            TelemetryToolStores,
        )
            -> Pin<Box<dyn Future<Output = Result<CodeAgentTelemetryToolOutput, String>> + Send>>
        + Send,
>;

/// A matched stack frame from [`find_matching_frames`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatchedFrame {
    pub frame: String,
    /// `"path"`, `"file name"`, or `"function"`.
    pub match_kind: &'static str,
    pub path: Option<String>,
}

/// One span row used to render an indented span waterfall (`renderSpanTree`).
#[derive(Debug, Clone, PartialEq)]
pub struct TraceSpanRow {
    pub span_id: String,
    pub parent_span_id: String,
    pub name: String,
    pub duration_unix_nano: f64,
    pub status_code: i64,
}

/// Returns the LLM tool definitions for all 7 code-agent production telemetry tools, matching
/// Node's `CodeAgentTelemetryTools.getTools()`.
pub fn tool_definitions() -> Vec<Value> {
    let time_range = || {
        json!({
            "startTime": {
                "type": "string",
                "description": "Start of the time range as an ISO 8601 timestamp. Defaults to one hour before endTime."
            },
            "endTime": {
                "type": "string",
                "description": "End of the time range as an ISO 8601 timestamp. Defaults to now."
            }
        })
    };
    let service_id_prop = json!({
        "type": "string",
        "description": "One of the services this repository serves, by its id or its exact name (they are listed in your instructions). Required when the repository serves more than one; telemetry of any other service cannot be read."
    });
    let optional_service_id_prop = json!({
        "type": "string",
        "description": "Only this one of the services this repository serves (its id or exact name). Defaults to all of them."
    });
    let paths_prop = json!({
        "type": "array",
        "items": { "type": "string" },
        "description": format!("Repository paths of files (relative to the repository root), at most {MAX_PATHS_PER_CALL}: only results that point at these files.")
    });

    let mut traces_props = time_range().as_object().cloned().unwrap_or_default();
    traces_props.insert("serviceId".to_string(), service_id_prop.clone());
    traces_props.insert(
        "groupBy".to_string(),
        json!({
            "type": "string",
            "enum": ["name", "kind", "statusCode", "isRootSpan"],
            "description": "Dimension to group by (default name)."
        }),
    );
    traces_props.insert(
        "metric".to_string(),
        json!({
            "type": "string",
            "enum": [
                "count", "errorCount", "avgDuration", "minDuration", "maxDuration",
                "p50Duration", "p90Duration", "p95Duration", "p99Duration"
            ],
            "description": "Metric to rank the groups by (default p95Duration); every group carries the whole profile."
        }),
    );
    traces_props.insert(
        "nameSearchText".to_string(),
        json!({ "type": "string", "description": "Only spans whose name contains this text." }),
    );
    traces_props.insert(
        "hasException".to_string(),
        json!({ "type": "boolean", "description": "Only spans that recorded an exception." }),
    );
    traces_props.insert(
        "rootOnly".to_string(),
        json!({ "type": "boolean", "description": "Only root spans (whole-request latency)." }),
    );
    traces_props.insert(
        "limit".to_string(),
        json!({ "type": "number", "description": "Maximum groups to return (default 10, max 25)." }),
    );

    let mut logs_props = time_range().as_object().cloned().unwrap_or_default();
    logs_props.insert("serviceId".to_string(), service_id_prop.clone());
    logs_props.insert(
        "severityTexts".to_string(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "description": "Filter by severity, e.g. [\"Error\", \"Fatal\"]."
        }),
    );
    logs_props.insert(
        "bodySearchText".to_string(),
        json!({ "type": "string", "description": "Only logs whose body contains this text." }),
    );
    logs_props.insert(
        "traceId".to_string(),
        json!({ "type": "string", "description": "Only logs of this trace." }),
    );
    logs_props.insert(
        "limit".to_string(),
        json!({ "type": "number", "description": "Maximum log lines to return (default 25, max 50)." }),
    );

    let mut metrics_props = time_range().as_object().cloned().unwrap_or_default();
    metrics_props.insert(
        "attributes".to_string(),
        json!({
            "type": "object",
            "additionalProperties": { "type": "string" },
            "description": "Only data points whose attributes equal these values, e.g. {\"http.route\": \"/checkout\"}. A data point's own attributes are plain keys; its resource's attributes start with \"resource.\"."
        }),
    );
    metrics_props.insert(
        "groupBy".to_string(),
        json!({
            "type": "array",
            "items": { "type": "string" },
            "description": format!("Up to {MAX_GROUP_BY_KEYS} attribute keys to read one series per value of, e.g. [\"state\"] or [\"resource.container.name\"]. At most {MAX_METRIC_SERIES} series come back, the highest peak first, and the result says how many there were.")
        }),
    );
    metrics_props.insert("serviceId".to_string(), service_id_prop);
    metrics_props.insert(
        "metricName".to_string(),
        json!({
            "type": "string",
            "description": "Exact metric name. Leave it out to list the names the service reports."
        }),
    );
    metrics_props.insert(
        "nameSearch".to_string(),
        json!({
            "type": "string",
            "description": "When listing metric names: only names that contain this text."
        }),
    );
    metrics_props.insert(
        "aggregationType".to_string(),
        json!({
            "type": "string",
            "enum": ["Avg", "Max", "Min", "Sum", "Count", "P50", "P75", "P90", "P95", "P99"],
            "description": "How to aggregate (default Avg)."
        }),
    );

    vec![
        json!({
            "name": "find_production_exceptions",
            "description": "Exceptions this repository's services threw in production, grouped by fingerprint: type, message, how often in the window and in all, first and last seen, the release it first appeared in, a recent occurrence's traceId, and the stack frames that run through the files or function you name. Pass paths (repository files) to find exceptions thrown in them, and functionName to narrow to one function. Without either it returns the most frequent exception groups.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": paths_prop.clone(),
                    "functionName": {
                        "type": "string",
                        "description": "A function or method name: only exceptions with a stack frame in it."
                    },
                    "serviceId": optional_service_id_prop.clone(),
                    "days": {
                        "type": "number",
                        "description": format!("Only exceptions seen within this many days (default {DEFAULT_EXCEPTION_WINDOW_DAYS}, max {MAX_EXCEPTION_WINDOW_DAYS}).")
                    },
                    "limit": {
                        "type": "number",
                        "description": "Maximum exception groups to return (default 10, max 20)."
                    }
                }
            }
        }),
        json!({
            "name": "query_traces",
            "description": "Latency and error profile of one of this repository's services from its production spans: count, errorCount and avg/p50/p90/p95/p99 durations in ms, grouped by span name (the operation or endpoint) by default and ranked by p95. Use nameSearchText with a route, an operation or a query the code handles to see how hot and how slow it is. Defaults to the last 24 hours.",
            "inputSchema": {
                "type": "object",
                "properties": traces_props
            }
        }),
        json!({
            "name": "get_trace",
            "description": "The span tree of one production trace by traceId - each span's name, duration and whether it failed - for the spans of this repository's services only (a span whose parent belongs to another service shows as a root). Use it on a recentTraceId from find_production_exceptions, a traceId from search_logs, or the trace a performance finding names.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "traceId": {
                        "type": "string",
                        "description": "The trace ID (required)."
                    },
                    "serviceId": optional_service_id_prop.clone()
                },
                "required": ["traceId"]
            }
        }),
        json!({
            "name": "search_logs",
            "description": "Production log lines of one of this repository's services, newest first: filter by time range, severity, body text or traceId. Defaults to the last hour; pass an explicit window around what you investigate.",
            "inputSchema": {
                "type": "object",
                "properties": logs_props
            }
        }),
        json!({
            "name": "query_metrics",
            "description": "A metric one of this repository's services reports, aggregated over time (Avg, Max, Min, Sum, Count or P50-P99; default Avg over the last 24 hours), filtered by attributes or split with groupBy. Without metricName it lists the metric names the service reports (narrow them with nameSearch).",
            "inputSchema": {
                "type": "object",
                "properties": metrics_props
            }
        }),
        json!({
            "name": "find_production_incidents",
            "description": "Incidents linked to this repository: those that affected one of its services, and those a OneUptime fix in this repository was opened for - newest first, with state, severity, root cause and postmortem. Pass paths (repository files) or searchText to keep only incidents whose title, root cause, remediation or postmortem mention them. Private incidents are never listed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "paths": paths_prop,
                    "searchText": {
                        "type": "string",
                        "description": "Only incidents whose text mentions this (a function, an error, an endpoint)."
                    },
                    "days": {
                        "type": "number",
                        "description": format!("Only incidents declared within this many days (default {DEFAULT_INCIDENT_WINDOW_DAYS}, max {MAX_INCIDENT_WINDOW_DAYS}).")
                    },
                    "limit": {
                        "type": "number",
                        "description": "Maximum incidents to return (default 5, max 10)."
                    }
                }
            }
        }),
        json!({
            "name": "recent_deploys",
            "description": "Deploys, rollouts, config changes and rollbacks recorded for this repository's services, newest first, each with the version and commit when known and whether it hurt its service: OneUptime compares the service's span error rate, p99 latency and exceptions in the 30 minutes before and after each recent change with fixed thresholds, and calls it a suspect only when something measurably got worse (or new exception types appeared with its version).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "serviceId": optional_service_id_prop,
                    "days": {
                        "type": "number",
                        "description": format!("Only changes within this many days (default {DEFAULT_DEPLOY_WINDOW_DAYS}, max {MAX_DEPLOY_WINDOW_DAYS}).")
                    }
                }
            }
        }),
    ]
}

/// Returns whether `name` is one of the 7 code-agent production telemetry tools.
pub fn is_known_tool(name: &str) -> bool {
    CODE_AGENT_TELEMETRY_TOOL_NAMES.contains(&name)
}

/// Refusal message when `tool_name` is not one of the 7 production telemetry tools.
pub fn unknown_tool_message(tool_name: &str) -> String {
    let prefix = crate::code_task::present::utf16_prefix(tool_name, 100);
    format!(
        "\"{prefix}\" is not a production telemetry tool. The tools are: {}.",
        CODE_AGENT_TELEMETRY_TOOL_NAMES.join(", ")
    )
}

/// Validates arguments for `tool_name` against `scope` without performing any I/O
/// (`CodeAgentTelemetryTool.prepare`).
pub fn prepare_tool(
    tool_name: &str,
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    match tool_name {
        "find_production_exceptions" => prepare_find_production_exceptions(args, scope),
        "query_traces" => prepare_query_traces(args, scope),
        "get_trace" => prepare_get_trace(args, scope),
        "search_logs" => prepare_search_logs(args, scope),
        "query_metrics" => prepare_query_metrics(args, scope),
        "find_production_incidents" => prepare_find_production_incidents(args, scope),
        "recent_deploys" => prepare_recent_deploys(args, scope),
        _ => Err(unknown_tool_message(tool_name)),
    }
}

// ----------------------------------------------------------------------------
// Pure helpers (ported 1:1 from CodeAgentTelemetryTools.ts)
// ----------------------------------------------------------------------------

/// Text of any length as one line held to `max_length` (`boundedLine`).
pub fn bounded_line(text: &str, max_length: usize) -> String {
    let cap = max_length.saturating_mul(4);
    let prefix = crate::code_task::present::utf16_prefix(text, cap);
    untrusted_line(prefix, max_length)
}

/// The same, JSON-quoted (`boundedQuotedLine`).
pub fn bounded_quoted_line(text: &str, max_length: usize) -> String {
    serde_json::to_string(&bounded_line(text, max_length)).unwrap_or_else(|_| "\"\"".to_string())
}

pub(super) fn json_quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
}

pub(super) fn describe_service_choices(scope: &CodeAgentScope) -> String {
    let listed: Vec<String> = scope
        .services
        .iter()
        .take(MAX_LISTED_SERVICE_CHOICES)
        .map(|service| format!("{} ({})", service.id, json_quoted(&service.name)))
        .collect();
    let more = scope.services.len().saturating_sub(listed.len());
    if more > 0 {
        format!("{}, and {more} more", listed.join(", "))
    } else {
        listed.join(", ")
    }
}

pub(super) fn arg_string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(super) fn arg_string_array(args: &Map<String, Value>, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| !item.trim().is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn arg_number(
    args: &Map<String, Value>,
    key: &str,
    default_value: i64,
    min: i64,
    max: i64,
) -> i64 {
    let parsed = match args.get(key) {
        Some(Value::Number(num)) => num.as_f64().filter(|n| n.is_finite()),
        Some(Value::String(text)) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                trimmed.parse::<f64>().ok().filter(|n| n.is_finite())
            }
        }
        _ => None,
    };
    let value = parsed.map_or(default_value, |num| num.floor() as i64);
    value.clamp(min, max)
}

pub(super) fn arg_bool(args: &Map<String, Value>, key: &str) -> Option<bool> {
    match args.get(key) {
        Some(Value::Bool(flag)) => Some(*flag),
        Some(Value::String(text)) if text == "true" => Some(true),
        Some(Value::String(text)) if text == "false" => Some(false),
        _ => None,
    }
}

/// The one service a read is for (`pickScopedService`).
pub fn pick_scoped_service(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<ScopedService, String> {
    if let Some(requested) = arg_string(args, "serviceId") {
        let asked = requested.to_lowercase();
        if let Some(by_id) = scope
            .services
            .iter()
            .find(|service| service.id.to_string() == asked)
        {
            return Ok(by_id.clone());
        }
        let by_name: Vec<&ScopedService> = scope
            .services
            .iter()
            .filter(|service| service.name.to_lowercase() == asked)
            .collect();
        if by_name.len() == 1 {
            if let Some(service) = by_name.first() {
                return Ok((*service).clone());
            }
        }
        return Err(format!(
            "{} is not one of the services this repository serves, so its telemetry cannot be read here. Pass one of: {}.",
            bounded_quoted_line(requested, 80),
            describe_service_choices(scope)
        ));
    }
    if scope.services.len() == 1 {
        if let Some(service) = scope.services.first() {
            return Ok(service.clone());
        }
    }
    Err(format!(
        "This repository serves {} services: pass serviceId, one of: {}.",
        scope.services.len(),
        describe_service_choices(scope)
    ))
}

/// The services a read is for: the one asked for, or every one in scope (`pickScopedServices`).
pub fn pick_scoped_services(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<Vec<ScopedService>, String> {
    if arg_string(args, "serviceId").is_some() {
        return Ok(vec![pick_scoped_service(args, scope)?]);
    }
    Ok(scope.services.clone())
}

pub(super) fn service_name_of(scope: &CodeAgentScope, id: Uuid) -> Option<String> {
    scope
        .services
        .iter()
        .find(|service| service.id == id)
        .map(|service| service.name.clone())
}

pub(super) fn describe_services(services: &[ScopedService]) -> String {
    if services.len() == 1 {
        if let Some(first) = services.first() {
            return json_quoted(&first.name);
        }
    }
    format!("the repository's {} services", services.len())
}

/// A repository path normalized for frame matching (`normalizeRepositoryPath`).
pub fn normalize_repository_path(path: &str) -> Option<String> {
    let normalized = path
        .trim()
        .replace('\\', "/")
        .split('/')
        .filter(|segment| !segment.is_empty() && *segment != ".")
        .collect::<Vec<_>>()
        .join("/");
    if normalized.is_empty() || normalized.len() > 400 {
        None
    } else {
        Some(normalized)
    }
}

pub(super) fn read_paths(args: &Map<String, Value>) -> Result<Vec<String>, String> {
    let mut paths: Vec<String> = Vec::new();
    for raw in arg_string_array(args, "paths") {
        if let Some(normalized) = normalize_repository_path(&raw) {
            if !paths.contains(&normalized) {
                paths.push(normalized);
            }
        }
    }
    if paths.len() > MAX_PATHS_PER_CALL {
        return Err(format!(
            "Pass at most {MAX_PATHS_PER_CALL} paths in one call."
        ));
    }
    Ok(paths)
}

pub(super) fn basename_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

pub(super) fn shared_trailing_segments(first: &str, second: &str) -> usize {
    let a: Vec<&str> = first.split('/').collect();
    let b: Vec<&str> = second.split('/').collect();
    let mut shared = 0usize;
    while shared < a.len() && shared < b.len() && a[a.len() - 1 - shared] == b[b.len() - 1 - shared]
    {
        shared += 1;
    }
    shared
}

pub(super) fn is_identifier_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

/// Whether `text` holds `word` as a whole identifier (`containsIdentifier`).
pub fn contains_identifier(text: &str, word: &str) -> bool {
    if word.is_empty() || word.len() > text.len() {
        return false;
    }
    let bytes = text.as_bytes();
    let mut from = 0usize;
    while from <= text.len() - word.len() {
        let Some(rel) = text[from..].find(word) else {
            return false;
        };
        let at = from + rel;
        let before_ok = at == 0 || !is_identifier_byte(bytes[at - 1]);
        let after_idx = at + word.len();
        let after_ok = after_idx >= bytes.len() || !is_identifier_byte(bytes[after_idx]);
        if before_ok && after_ok {
            return true;
        }
        // Advance to next UTF-8 boundary after `at`.
        from = at + text[at..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// A frame line without its file locations (`withoutFileLocations`).
pub fn without_file_locations(line: &str) -> String {
    let mut text = line.to_string();
    for location in paths_with_line_number(line) {
        text = text.replace(location, " ");
    }
    let mut kept = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(open) = rest.find('"') {
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('"') {
            kept.push_str(&rest[..open]);
            kept.push(' ');
            rest = &after_open[close + 1..];
        } else {
            break;
        }
    }
    kept.push_str(rest);
    kept
}

/// Stack frames matching `paths` and/or `function_name` (`findMatchingFrames`).
pub fn find_matching_frames(
    stack_trace: &str,
    paths: &[String],
    function_name: Option<&str>,
) -> Vec<MatchedFrame> {
    let mut frames: Vec<MatchedFrame> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for raw_line in stack_trace.split('\n').take(MAX_STACK_TRACE_LINES) {
        if frames.len() >= MAX_FRAMES_PER_EXCEPTION {
            break;
        }
        let line =
            crate::code_task::present::utf16_prefix(raw_line, MAX_STACK_TRACE_LINE_LENGTH).trim();
        if line.is_empty() || seen.contains(line) {
            continue;
        }
        if let Some(func) = function_name {
            if !contains_identifier(&without_file_locations(line), func) {
                continue;
            }
        }
        if paths.is_empty() {
            if function_name.is_some() {
                seen.insert(line.to_string());
                frames.push(MatchedFrame {
                    frame: bounded_line(line, 300),
                    match_kind: "function",
                    path: None,
                });
            }
            continue;
        }
        let mut best: Option<(usize, &str)> = None;
        for candidate in candidate_paths(line) {
            let candidate_segments = candidate.split('/').count();
            for path in paths {
                let shared = shared_trailing_segments(&candidate, path);
                let shorter = candidate_segments.min(path.split('/').count());
                if shared > 0
                    && shared == shorter
                    && best.is_none_or(|(best_shared, _)| shared > best_shared)
                {
                    best = Some((shared, path.as_str()));
                }
            }
        }
        if let Some((shared, matched_path)) = best {
            seen.insert(line.to_string());
            frames.push(MatchedFrame {
                frame: bounded_line(line, 300),
                match_kind: if shared >= 2 { "path" } else { "file name" },
                path: Some(matched_path.to_string()),
            });
        }
    }
    frames
}

/// First 3 stack frames naming a file (`findTopFrames`).
pub fn find_top_frames(stack_trace: &str) -> Vec<String> {
    let mut frames: Vec<String> = Vec::new();
    for raw_line in stack_trace.split('\n').take(MAX_STACK_TRACE_LINES) {
        if frames.len() >= 3 {
            break;
        }
        let line =
            crate::code_task::present::utf16_prefix(raw_line, MAX_STACK_TRACE_LINE_LENGTH).trim();
        if !line.is_empty() && !candidate_paths(line).is_empty() {
            frames.push(bounded_line(line, 300));
        }
    }
    frames
}

/// Renders spans as an indented tree (`TraceTools.renderSpanTree`).
pub fn render_span_tree(spans: &[TraceSpanRow]) -> Vec<String> {
    let mut index_by_id: HashMap<&str, usize> = HashMap::with_capacity(spans.len());
    let mut ordered_indices: Vec<usize> = Vec::with_capacity(spans.len());
    for (idx, span) in spans.iter().enumerate() {
        let key = span.span_id.as_str();
        if let Some(prev) = index_by_id.insert(key, idx) {
            if let Some(pos) = ordered_indices.iter().position(|&i| i == prev) {
                ordered_indices[pos] = idx;
            }
        } else {
            ordered_indices.push(idx);
        }
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for &idx in &ordered_indices {
        let parent_id = spans[idx].parent_span_id.as_str();
        if let Some(&parent_idx) = index_by_id.get(parent_id) {
            if parent_idx != idx {
                children.entry(parent_idx).or_default().push(idx);
                continue;
            }
        }
        roots.push(idx);
    }

    fn walk(
        idx: usize,
        depth: usize,
        spans: &[TraceSpanRow],
        children: &HashMap<usize, Vec<usize>>,
        visited: &mut HashSet<usize>,
        lines: &mut Vec<String>,
    ) {
        if !visited.insert(idx) {
            return;
        }
        let span = &spans[idx];
        let duration_ms = ((span.duration_unix_nano / 1_000_000.0) * 100.0).round() / 100.0;
        let status = if span.status_code == 2 {
            " [ERROR]"
        } else {
            ""
        };
        let indent = "  ".repeat(depth);
        lines.push(format!("{indent}- {} ({duration_ms}ms){status}", span.name));
        if let Some(kids) = children.get(&idx) {
            for &kid in kids {
                walk(kid, depth + 1, spans, children, visited, lines);
            }
        }
    }

    let mut lines: Vec<String> = Vec::new();
    let mut visited: HashSet<usize> = HashSet::new();
    for root in roots {
        walk(root, 0, spans, &children, &mut visited, &mut lines);
    }
    lines
}

pub(super) fn serialized_output(
    serialized: SerializedResult,
    citation_label: String,
    lead: Option<String>,
) -> CodeAgentTelemetryToolOutput {
    let text = match lead {
        Some(lead) => format!("{lead}\n{}", serialized.text),
        None => serialized.text,
    };
    CodeAgentTelemetryToolOutput {
        text,
        row_count: serialized.row_count,
        citation_label,
        is_truncated: serialized.is_truncated,
    }
}

pub(super) fn ch_escape(text: &str) -> String {
    ou_db_ch::escape_clickhouse_string(text)
}

pub(super) fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(super) fn parse_time_range(
    args: &Map<String, Value>,
    default_hours: i64,
    max_days: i64,
) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let end_time = match arg_string(args, "endTime") {
        Some(raw) => DateTime::parse_from_rfc3339(raw)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!("endTime \"{raw}\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T14:00:00Z).")
            })?,
        None => Utc::now(),
    };
    let mut start_time = match arg_string(args, "startTime") {
        Some(raw) => DateTime::parse_from_rfc3339(raw)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!("startTime \"{raw}\" is not a valid ISO 8601 timestamp (e.g. 2024-01-31T13:00:00Z).")
            })?,
        None => end_time - ChronoDuration::hours(default_hours),
    };
    if start_time >= end_time {
        return Err("startTime must be before endTime.".to_string());
    }
    let max_window = ChronoDuration::days(max_days);
    if end_time - start_time > max_window {
        start_time = end_time - max_window;
    }
    Ok((start_time, end_time))
}

pub(super) fn require_pool(stores: &TelemetryToolStores) -> Result<&PgPool, String> {
    stores.pool.as_ref().ok_or_else(|| {
        "PostgreSQL pool is not configured for telemetry tool execution.".to_string()
    })
}

pub(super) fn require_clickhouse(
    stores: &TelemetryToolStores,
) -> Result<&Arc<dyn ClickHouseQueryClient>, String> {
    stores.clickhouse.as_ref().ok_or_else(|| {
        "ClickHouse query client is not configured for telemetry tool execution.".to_string()
    })
}

pub(super) fn json_number_as_u64(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().and_then(|v| u64::try_from(v).ok()))
            .or_else(|| n.as_f64().map(|v| v.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn json_number_as_f64(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

pub(super) fn json_number_as_i64(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|v| v as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn round_two(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 100.0).round() / 100.0
}

/// Filters candidate IDs through `ReadAudience` when the scope has an audience and `PgService`.
pub(super) async fn filter_ids_for_audience(
    db: Option<&Arc<PgService>>,
    audience: Option<&ReadAudience>,
    table_name: &str,
    ids: &[Uuid],
) -> Result<HashSet<Uuid>, String> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let (Some(db), Some(audience)) = (db, audience) else {
        return Ok(ids.iter().copied().collect());
    };
    let id_strings: Vec<String> = ids.iter().map(ToString::to_string).collect();
    let readable = read_readable_ids(db, table_name, &id_strings, audience)
        .await
        .map_err(|error| error.to_string())?;
    Ok(ids
        .iter()
        .copied()
        .filter(|id| readable.contains(&id.to_string().to_lowercase()))
        .collect())
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod coverage_tests;
