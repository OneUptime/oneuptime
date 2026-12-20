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

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use futures::future::join_all;
use ou_db_pg::read_audience::ReadAudience;
use ou_db_pg::read_audience_reader::read_readable_ids;
use ou_db_pg::{escape_like_literal, PgService};
use ou_telemetry::source_maps::max_bytes_per_resolve;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::telemetry_scope::{CodeAgentScope, ScopedService};
use crate::change_impact::{ChangeImpactVerdict, ChangeWindowStats, NewExceptionType};
use crate::code_task::present::utf16_len;
use crate::code_task::stack_repository::{candidate_paths, paths_with_line_number};
use crate::governance::untrusted_line;
use crate::insight_scan::exception_text::{sanitize_exception_message, sanitize_stack_trace};
use crate::insight_scan::exceptions::group_fingerprints;
use crate::production_review::repository_profile::read_new_exception_types;
use crate::recent_changes::{
    check_impact, describe_change_event_fields, describe_impact, group_recorded_changes,
    ChangeFields, ChangeTelemetry, RecordedChange, IMPACT_CHECK_BUDGET, MAX_CHANGES_READ,
    MAX_LISTED_CHANGES,
};
use crate::redaction::{RedactionOptions, SerializedResult, ToolResultSerializer};
use crate::stack_frame_enricher::{enrich_batch, EnrichInput};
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
const MAX_EXCEPTION_GROUPS_PER_TERM: i64 = 25;

/// The most frames of one exception a result shows (`MAX_FRAMES_PER_EXCEPTION`).
const MAX_FRAMES_PER_EXCEPTION: usize = 5;

/// The stack-trace lines read for frames, and the longest line read.
const MAX_STACK_TRACE_LINES: usize = 200;
const MAX_STACK_TRACE_LINE_LENGTH: usize = 2_000;

/// The most spans of one trace `get_trace` reads (`MAX_TRACE_SPANS`).
const MAX_TRACE_SPANS: usize = 300;

/// The most incidents read before files and text narrow them (`MAX_INCIDENTS_READ`).
const MAX_INCIDENTS_READ: i64 = 50;

/// The most of this repository's fix runs read for incidents they fixed (`MAX_FIX_RUNS_READ`).
const MAX_FIX_RUNS_READ: i64 = 100;

/// The most metric names listed for a service (`MAX_METRIC_NAMES`).
const MAX_METRIC_NAMES: i64 = 100;

/// How many of a scope's services a refusal lists (`MAX_LISTED_SERVICE_CHOICES`).
const MAX_LISTED_SERVICE_CHOICES: usize = 20;

/// Timeout for checking which services have uploaded source maps.
const SOURCE_MAP_PRESENCE_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum attribute filters in `query_metrics`.
const MAX_ATTRIBUTE_FILTERS: usize = 10;
/// Maximum `groupBy` keys in `query_metrics`.
const MAX_GROUP_BY_KEYS: usize = 3;
/// Maximum attribute key length.
const MAX_ATTRIBUTE_KEY_LENGTH: usize = 256;
/// Maximum attribute value length.
const MAX_ATTRIBUTE_VALUE_LENGTH: usize = 1_024;
/// Maximum series returned by a grouped metric query.
const MAX_METRIC_SERIES: usize = 10;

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

fn json_quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| format!("\"{text}\""))
}

fn describe_service_choices(scope: &CodeAgentScope) -> String {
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

fn arg_string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn arg_string_array(args: &Map<String, Value>, key: &str) -> Vec<String> {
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

fn arg_number(args: &Map<String, Value>, key: &str, default_value: i64, min: i64, max: i64) -> i64 {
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

fn arg_bool(args: &Map<String, Value>, key: &str) -> Option<bool> {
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

fn service_name_of(scope: &CodeAgentScope, id: Uuid) -> Option<String> {
    scope
        .services
        .iter()
        .find(|service| service.id == id)
        .map(|service| service.name.clone())
}

fn describe_services(services: &[ScopedService]) -> String {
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

fn read_paths(args: &Map<String, Value>) -> Result<Vec<String>, String> {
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

fn basename_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn shared_trailing_segments(first: &str, second: &str) -> usize {
    let a: Vec<&str> = first.split('/').collect();
    let b: Vec<&str> = second.split('/').collect();
    let mut shared = 0usize;
    while shared < a.len() && shared < b.len() && a[a.len() - 1 - shared] == b[b.len() - 1 - shared]
    {
        shared += 1;
    }
    shared
}

fn is_identifier_byte(byte: u8) -> bool {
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

fn serialized_output(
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

fn ch_escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('\'', "\\'")
}

fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn parse_time_range(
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

fn require_pool(stores: &TelemetryToolStores) -> Result<&PgPool, String> {
    stores.pool.as_ref().ok_or_else(|| {
        "PostgreSQL pool is not configured for telemetry tool execution.".to_string()
    })
}

fn require_clickhouse(
    stores: &TelemetryToolStores,
) -> Result<&Arc<dyn ClickHouseQueryClient>, String> {
    stores.clickhouse.as_ref().ok_or_else(|| {
        "ClickHouse query client is not configured for telemetry tool execution.".to_string()
    })
}

fn json_number_as_u64(value: Option<&Value>) -> u64 {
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

fn json_number_as_f64(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        _ => 0.0,
    }
}

fn json_number_as_i64(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_f64().map(|v| v as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn round_two(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value * 100.0).round() / 100.0
}

/// Filters candidate IDs through `ReadAudience` when the scope has an audience and `PgService`.
async fn filter_ids_for_audience(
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

// ----------------------------------------------------------------------------
// Tool 1: find_production_exceptions
// ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ExceptionGroupRow {
    id: Uuid,
    primary_entity_id: Option<Uuid>,
    message: String,
    exception_type: String,
    stack_trace: String,
    fingerprint: Option<String>,
    occurrence_count: i64,
    first_seen_at: Option<DateTime<Utc>>,
    last_seen_at: Option<DateTime<Utc>>,
    first_seen_in_release: Option<String>,
    last_seen_in_release: Option<String>,
    is_resolved: bool,
    unhandled: bool,
}

fn prepare_find_production_exceptions(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let paths = read_paths(args)?;
    let function_name = arg_string(args, "functionName").map(ToString::to_string);
    if function_name
        .as_deref()
        .is_some_and(|name| utf16_len(name) > 200)
    {
        return Err("functionName is too long.".to_string());
    }
    let days = arg_number(
        args,
        "days",
        DEFAULT_EXCEPTION_WINDOW_DAYS,
        1,
        MAX_EXCEPTION_WINDOW_DAYS,
    );
    let limit = usize::try_from(arg_number(args, "limit", 10, 1, 20)).unwrap_or(10);
    let services = pick_scoped_services(args, scope)?;
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_find_production_exceptions(
                &stores,
                &scope,
                &services,
                &paths,
                function_name.as_deref(),
                days,
                limit,
            )
            .await
        })
    }))
}

async fn read_exception_groups(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
    since: DateTime<Utc>,
    stack_trace_term: Option<&str>,
    limit: i64,
) -> Result<Vec<ExceptionGroupRow>, String> {
    if service_ids.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = stack_trace_term.map(|term| format!("%{}%", escape_like_literal(term)));
    let rows = sqlx::query(
        r#"SELECT "_id", "primaryEntityId", "message", "exceptionType", "stackTrace",
                  "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
                  "firstSeenInRelease", "lastSeenInRelease", "isResolved", "unhandled"
           FROM "TelemetryException"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND "mergedIntoTelemetryExceptionId" IS NULL
             AND "primaryEntityId" = ANY($2)
             AND "lastSeenAt" >= $3
             AND ($4::text IS NULL OR CAST("stackTrace" AS TEXT) ILIKE $4 ESCAPE '\')
           ORDER BY "occuranceCount" DESC NULLS LAST
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(service_ids)
    .bind(since)
    .bind(pattern)
    .bind(limit)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        out.push(ExceptionGroupRow {
            id,
            primary_entity_id: row.try_get("primaryEntityId").ok().flatten(),
            message: row
                .try_get::<Option<String>, _>("message")
                .ok()
                .flatten()
                .unwrap_or_default(),
            exception_type: row
                .try_get::<Option<String>, _>("exceptionType")
                .ok()
                .flatten()
                .unwrap_or_default(),
            stack_trace: row
                .try_get::<Option<String>, _>("stackTrace")
                .ok()
                .flatten()
                .unwrap_or_default(),
            fingerprint: row
                .try_get::<Option<String>, _>("fingerprint")
                .ok()
                .flatten()
                .filter(|fp| !fp.is_empty()),
            occurrence_count: row
                .try_get::<Option<i64>, _>("occuranceCount")
                .ok()
                .flatten()
                .or_else(|| {
                    row.try_get::<Option<i32>, _>("occuranceCount")
                        .ok()
                        .flatten()
                        .map(i64::from)
                })
                .unwrap_or(0),
            first_seen_at: row.try_get("firstSeenAt").ok().flatten(),
            last_seen_at: row.try_get("lastSeenAt").ok().flatten(),
            first_seen_in_release: row
                .try_get::<Option<String>, _>("firstSeenInRelease")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            last_seen_in_release: row
                .try_get::<Option<String>, _>("lastSeenInRelease")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            is_resolved: row
                .try_get::<Option<bool>, _>("isResolved")
                .ok()
                .flatten()
                .unwrap_or(false),
            unhandled: row
                .try_get::<Option<bool>, _>("unhandled")
                .ok()
                .flatten()
                .unwrap_or(false),
        });
    }
    Ok(out)
}

async fn services_with_source_maps(
    pool: &PgPool,
    project_id: Uuid,
    service_ids: &[Uuid],
) -> Vec<Uuid> {
    if service_ids.is_empty() {
        return Vec::new();
    }
    let query = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT DISTINCT "serviceId" FROM "TelemetrySourceMap"
           WHERE "projectId" = $1 AND "serviceId" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(service_ids)
    .fetch_all(pool);
    match tokio::time::timeout(SOURCE_MAP_PRESENCE_TIMEOUT, query).await {
        Ok(Ok(ids)) => ids,
        _ => Vec::new(),
    }
}

async fn read_exception_occurrences(
    pool: &PgPool,
    clickhouse: Option<&Arc<dyn ClickHouseQueryClient>>,
    scope: &CodeAgentScope,
    groups: &[&ExceptionGroupRow],
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> HashMap<Uuid, (Option<u64>, Option<String>)> {
    let mut out: HashMap<Uuid, (Option<u64>, Option<String>)> = HashMap::new();
    let Some(clickhouse) = clickhouse else {
        return out;
    };
    let eligible: Vec<(&ExceptionGroupRow, Uuid, &str)> = groups
        .iter()
        .filter_map(|group| {
            Some((
                *group,
                group.primary_entity_id?,
                group.fingerprint.as_deref()?,
            ))
        })
        .collect();
    if eligible.is_empty() {
        return out;
    }

    let asked: Vec<(Uuid, String)> = eligible
        .iter()
        .map(|(g, _, fp)| (g.id, (*fp).to_string()))
        .collect();
    let fingerprints = group_fingerprints(pool, scope.project_id, &asked).await;

    let fps_of = |group: &ExceptionGroupRow, fp: &str| -> Vec<String> {
        fingerprints
            .get(&group.id)
            .cloned()
            .filter(|list| !list.is_empty())
            .unwrap_or_else(|| vec![fp.to_string()])
    };
    let since_str = clickhouse_time(since);
    let now_str = clickhouse_time(now);

    let count_futs = eligible.iter().map(|(group, service_id, fp)| {
        let fps = fps_of(group, fp);
        let group_id = group.id;
        let project_id = scope.project_id;
        let service_id = *service_id;
        let since_str = since_str.clone();
        let now_str = now_str.clone();
        async move {
            let quoted_fps: Vec<String> =
                fps.iter().map(|f| format!("'{}'", ch_escape(f))).collect();
            let fp_clause = if quoted_fps.len() == 1 {
                format!("fingerprint = {}", quoted_fps[0])
            } else {
                format!("fingerprint IN ({})", quoted_fps.join(", "))
            };
            let sql = format!(
                "SELECT count() AS cnt FROM ExceptionItemV3 \
                 WHERE projectId = '{project_id}' AND primaryEntityId = '{service_id}' \
                   AND {fp_clause} \
                   AND time >= parseDateTime64BestEffort('{since_str}') \
                   AND time <= parseDateTime64BestEffort('{now_str}')"
            );
            let count = clickhouse
                .query_json_rows(&sql)
                .await
                .ok()
                .and_then(|rows| rows.first().map(|r| json_number_as_u64(r.get("cnt"))));
            (group_id, count)
        }
    });
    for (group_id, count) in join_all(count_futs).await {
        if let Some(count) = count {
            out.insert(group_id, (Some(count), None));
        }
    }

    let all_services: Vec<String> = eligible
        .iter()
        .map(|(_, sid, _)| format!("'{sid}'"))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let all_fps: Vec<String> = eligible
        .iter()
        .flat_map(|(g, _, fp)| fps_of(g, fp))
        .map(|f| format!("'{}'", ch_escape(&f)))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !all_services.is_empty() && !all_fps.is_empty() {
        let sql = format!(
            "SELECT fingerprint, traceId, time FROM ExceptionItemV3 \
             WHERE projectId = '{}' \
               AND primaryEntityId IN ({}) \
               AND fingerprint IN ({}) \
               AND time >= parseDateTime64BestEffort('{since_str}') \
               AND time <= parseDateTime64BestEffort('{now_str}') \
             ORDER BY time DESC LIMIT 200",
            scope.project_id,
            all_services.join(", "),
            all_fps.join(", ")
        );
        if let Ok(recent) = clickhouse.query_json_rows(&sql).await {
            for (group, _, fp) in &eligible {
                let fps = fps_of(group, fp);
                let trace_id = recent.iter().find_map(|row| {
                    let row_fp = row.get("fingerprint").and_then(Value::as_str)?;
                    if !fps.iter().any(|candidate| candidate == row_fp) {
                        return None;
                    }
                    row.get("traceId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(ToString::to_string)
                });
                if let Some(trace_id) = trace_id {
                    let entry = out.entry(group.id).or_insert((None, None));
                    entry.1 = Some(trace_id);
                }
            }
        }
    }

    out
}

async fn run_find_production_exceptions(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    services: &[ScopedService],
    paths: &[String],
    function_name: Option<&str>,
    days: i64,
    limit: usize,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let now = Utc::now();
    let since = now - ChronoDuration::days(days);
    let service_ids: Vec<Uuid> = services.iter().map(|s| s.id).collect();

    let terms: Vec<String> = if !paths.is_empty() {
        let mut seen = HashSet::new();
        paths
            .iter()
            .map(|p| basename_of(p).to_string())
            .filter(|t| seen.insert(t.clone()))
            .collect()
    } else if let Some(func) = function_name {
        vec![func.to_string()]
    } else {
        Vec::new()
    };

    let mut groups_by_id: HashMap<Uuid, ExceptionGroupRow> = HashMap::new();
    if terms.is_empty() {
        let limit_i64 = i64::try_from(limit).unwrap_or(10);
        for group in
            read_exception_groups(pool, scope.project_id, &service_ids, since, None, limit_i64)
                .await?
        {
            groups_by_id.insert(group.id, group);
        }
    } else {
        let reads = join_all(terms.iter().map(|term| {
            read_exception_groups(
                pool,
                scope.project_id,
                &service_ids,
                since,
                Some(term.as_str()),
                MAX_EXCEPTION_GROUPS_PER_TERM,
            )
        }))
        .await;
        for read in reads {
            for group in read? {
                groups_by_id.insert(group.id, group);
            }
        }

        let mapped_services = services_with_source_maps(pool, scope.project_id, &service_ids).await;
        if !mapped_services.is_empty() {
            if let Ok(mapped_groups) = read_exception_groups(
                pool,
                scope.project_id,
                &mapped_services,
                since,
                None,
                MAX_EXCEPTION_GROUPS_PER_TERM,
            )
            .await
            {
                for group in mapped_groups {
                    groups_by_id.insert(group.id, group);
                }
            }
        }
    }

    let raw_ids: Vec<Uuid> = groups_by_id.keys().copied().collect();
    let allowed_ids = filter_ids_for_audience(
        stores.db.as_ref(),
        scope.read_audience.as_ref(),
        "TelemetryException",
        &raw_ids,
    )
    .await?;
    let candidate_groups: Vec<ExceptionGroupRow> = groups_by_id
        .into_values()
        .filter(|g| allowed_ids.contains(&g.id))
        .collect();

    let enrichable: Vec<(usize, String)> = candidate_groups
        .iter()
        .enumerate()
        .filter_map(|(idx, g)| {
            let sid = g.primary_entity_id?;
            if g.stack_trace.is_empty()
                || (g.last_seen_in_release.is_none() && g.first_seen_in_release.is_none())
            {
                return None;
            }
            Some((idx, sid.to_string()))
        })
        .collect();

    let mut enriched_by_index: HashMap<usize, String> = HashMap::new();
    if !enrichable.is_empty() {
        let inputs: Vec<EnrichInput<'_>> = enrichable
            .iter()
            .map(|(idx, sid)| {
                let g = &candidate_groups[*idx];
                EnrichInput {
                    project_id: scope.project_id,
                    service_id: Some(sid.as_str()),
                    service_version: g.last_seen_in_release.as_deref(),
                    fallback_service_version: g.first_seen_in_release.as_deref(),
                    stack_trace: &g.stack_trace,
                    include_snippets: false,
                }
            })
            .collect();
        let results = enrich_batch(Some(pool), &inputs, max_bytes_per_resolve()).await;
        for ((idx, _), result) in enrichable.iter().zip(results) {
            if result.is_resolved() && !result.enriched_stack_trace.is_empty() {
                enriched_by_index.insert(*idx, result.enriched_stack_trace);
            }
        }
    }

    let mut matched: Vec<(&ExceptionGroupRow, Vec<String>)> = Vec::new();
    for (idx, group) in candidate_groups.iter().enumerate() {
        let trace_source = enriched_by_index
            .get(&idx)
            .map(String::as_str)
            .unwrap_or(group.stack_trace.as_str());
        let stack_trace = sanitize_stack_trace(trace_source);
        if !paths.is_empty() || function_name.is_some() {
            let frames = find_matching_frames(&stack_trace, paths, function_name);
            if frames.is_empty() {
                continue;
            }
            let rendered: Vec<String> = frames
                .into_iter()
                .map(|frame| match frame.path {
                    Some(path) => format!("{} [{}: {path}]", frame.frame, frame.match_kind),
                    None => format!("{} [{}]", frame.frame, frame.match_kind),
                })
                .collect();
            matched.push((group, rendered));
        } else {
            matched.push((group, find_top_frames(&stack_trace)));
        }
    }

    matched.sort_by_key(|(a, _)| Reverse(a.occurrence_count));
    matched.truncate(limit);

    let listed_groups: Vec<&ExceptionGroupRow> = matched.iter().map(|(g, _)| *g).collect();
    let occurrences = read_exception_occurrences(
        pool,
        stores.clickhouse.as_ref(),
        scope,
        &listed_groups,
        since,
        now,
    )
    .await;

    let window_key = format!("occurrencesInLast{days}Days");
    let rows: Vec<Vec<(String, Value)>> = matched
        .iter()
        .map(|(group, frames)| {
            let (window_count, recent_trace_id) =
                occurrences.get(&group.id).cloned().unwrap_or((None, None));
            let msg_prefix = crate::code_task::present::utf16_prefix(&group.message, 4_000);
            let sanitized_msg = sanitize_exception_message(msg_prefix);
            let service_name = group
                .primary_entity_id
                .and_then(|sid| service_name_of(scope, sid));
            vec![
                ("exceptionId".to_string(), json!(group.id.to_string())),
                ("service".to_string(), json!(service_name)),
                (
                    "type".to_string(),
                    json!(bounded_quoted_line(
                        if group.exception_type.is_empty() {
                            "Exception"
                        } else {
                            &group.exception_type
                        },
                        120
                    )),
                ),
                (
                    "message".to_string(),
                    json!(bounded_quoted_line(&sanitized_msg, 300)),
                ),
                (window_key.clone(), json!(window_count)),
                (
                    "occurrencesAllTime".to_string(),
                    json!(group.occurrence_count),
                ),
                (
                    "firstSeenAt".to_string(),
                    json!(group
                        .first_seen_at
                        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))),
                ),
                (
                    "lastSeenAt".to_string(),
                    json!(group
                        .last_seen_at
                        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))),
                ),
                (
                    "firstSeenInRelease".to_string(),
                    json!(group
                        .first_seen_in_release
                        .as_deref()
                        .map(|v| bounded_line(v, 80))),
                ),
                (
                    "lastSeenInRelease".to_string(),
                    json!(group
                        .last_seen_in_release
                        .as_deref()
                        .map(|v| bounded_line(v, 80))),
                ),
                (
                    "resolved".to_string(),
                    if group.is_resolved {
                        json!("yes")
                    } else {
                        Value::Null
                    },
                ),
                (
                    "unhandled".to_string(),
                    if group.unhandled {
                        json!("yes")
                    } else {
                        Value::Null
                    },
                ),
                ("recentTraceId".to_string(), json!(recent_trace_id)),
                ("frames".to_string(), json!(frames.join(" \u{23ce} "))),
            ]
        })
        .collect();

    let where_clause = if !paths.is_empty() {
        format!(" in {}", paths.join(", "))
    } else if let Some(func) = function_name {
        format!(" in {func}")
    } else {
        String::new()
    };
    let services_desc = describe_services(services);
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!("No exception of {services_desc} seen in the last {days} days{where_clause}.")
    });
    Ok(serialized_output(
        serialized,
        format!(
            "Exceptions of {services_desc}{where_clause}, last {days} days ({row_count} found)"
        ),
        lead,
    ))
}

// ----------------------------------------------------------------------------
// Tool 2: query_traces
// ----------------------------------------------------------------------------

const VALID_TRACE_GROUP_BY: [&str; 4] = ["name", "kind", "statusCode", "isRootSpan"];
const VALID_TRACE_METRICS: [&str; 9] = [
    "count",
    "errorCount",
    "avgDuration",
    "minDuration",
    "maxDuration",
    "p50Duration",
    "p90Duration",
    "p95Duration",
    "p99Duration",
];

fn prepare_query_traces(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let args = args.clone();
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_query_traces(&stores, project_id, &service, &args).await })
    }))
}

async fn run_query_traces(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 24, 30) {
        Ok(window) => window,
        Err(message) => {
            return Ok(tool_error_for_service("query_traces", service, &message));
        }
    };
    let metric = arg_string(args, "metric").unwrap_or("p95Duration");
    if !VALID_TRACE_METRICS.contains(&metric) {
        return Ok(tool_error_for_service(
            "query_traces",
            service,
            &format!("Invalid metric: {metric}"),
        ));
    }
    let group_by = arg_string(args, "groupBy").unwrap_or("name");
    if !VALID_TRACE_GROUP_BY.contains(&group_by) {
        return Ok(tool_error_for_service(
            "query_traces",
            service,
            &format!("Invalid groupBy: {group_by}"),
        ));
    }
    let limit = arg_number(args, "limit", 10, 1, 25);

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!(
            "startTime >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "startTime <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    if let Some(search) = arg_string(args, "nameSearchText") {
        conds.push(format!(
            "positionCaseInsensitive(name, '{}') > 0",
            ch_escape(search)
        ));
    }
    if arg_bool(args, "hasException") == Some(true) {
        conds.push("hasException = true".to_string());
    }
    if arg_bool(args, "rootOnly") == Some(true) {
        conds.push("isRootSpan = true".to_string());
    }

    let order_expr = match metric {
        "count" => "cnt",
        "errorCount" => "errCnt",
        "avgDuration" => "avgMs",
        "minDuration" => "minMs",
        "maxDuration" => "maxMs",
        "p50Duration" => "p50Ms",
        "p90Duration" => "p90Ms",
        "p99Duration" => "p99Ms",
        _ => "p95Ms",
    };

    let sql = format!(
        "SELECT toString({group_by}) AS grp, \
                count() AS cnt, \
                countIf(statusCode = 2) AS errCnt, \
                avg(durationUnixNano) / 1000000.0 AS avgMs, \
                min(durationUnixNano) / 1000000.0 AS minMs, \
                max(durationUnixNano) / 1000000.0 AS maxMs, \
                quantile(0.50)(durationUnixNano) / 1000000.0 AS p50Ms, \
                quantile(0.90)(durationUnixNano) / 1000000.0 AS p90Ms, \
                quantile(0.95)(durationUnixNano) / 1000000.0 AS p95Ms, \
                quantile(0.99)(durationUnixNano) / 1000000.0 AS p99Ms \
         FROM SpanItemV3 \
         WHERE {} \
         GROUP BY grp \
         ORDER BY {order_expr} DESC \
         LIMIT {limit}",
        conds.join(" AND ")
    );

    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            vec![
                (
                    group_by.to_string(),
                    json!(row.get("grp").and_then(Value::as_str).unwrap_or_default()),
                ),
                (
                    "count".to_string(),
                    json!(json_number_as_u64(row.get("cnt"))),
                ),
                (
                    "errorCount".to_string(),
                    json!(json_number_as_u64(row.get("errCnt"))),
                ),
                (
                    "avgMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("avgMs")))),
                ),
                (
                    "minMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("minMs")))),
                ),
                (
                    "maxMs".to_string(),
                    json!(round_two(json_number_as_f64(row.get("maxMs")))),
                ),
                (
                    "p50Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p50Ms")))),
                ),
                (
                    "p90Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p90Ms")))),
                ),
                (
                    "p95Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p95Ms")))),
                ),
                (
                    "p99Ms".to_string(),
                    json!(round_two(json_number_as_f64(row.get("p99Ms")))),
                ),
            ]
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Traces ({group_by}, {} groups)", serialized.row_count);
    Ok(CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\n{}",
            json_quoted(&service.name),
            service.id,
            serialized.text
        ),
        row_count: serialized.row_count,
        citation_label: format!("{base_label} \u{00b7} {}", service.name),
        is_truncated: serialized.is_truncated,
    })
}

fn tool_error_for_service(
    tool_name: &str,
    service: &ScopedService,
    message: &str,
) -> CodeAgentTelemetryToolOutput {
    CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\nTool error: {message}",
            json_quoted(&service.name),
            service.id
        ),
        row_count: 0,
        citation_label: format!("{tool_name} \u{00b7} {}", service.name),
        is_truncated: false,
    }
}

// ----------------------------------------------------------------------------
// Tool 3: get_trace
// ----------------------------------------------------------------------------

fn prepare_get_trace(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let Some(trace_id) = arg_string(args, "traceId") else {
        return Err("traceId is required.".to_string());
    };
    if utf16_len(trace_id) > 128 {
        return Err("traceId is required.".to_string());
    }
    let trace_id = trace_id.to_string();
    let services = pick_scoped_services(args, scope)?;
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_get_trace(&stores, project_id, &services, &trace_id).await })
    }))
}

async fn run_get_trace(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    services: &[ScopedService],
    trace_id: &str,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let quoted_services: Vec<String> = services.iter().map(|s| format!("'{}'", s.id)).collect();
    let sql = format!(
        "SELECT spanId, parentSpanId, name, startTimeUnixNano, durationUnixNano, statusCode, kind \
         FROM SpanItemV3 \
         WHERE projectId = '{project_id}' \
           AND traceId = '{}' \
           AND primaryEntityId IN ({}) \
         ORDER BY startTimeUnixNano ASC \
         LIMIT {MAX_TRACE_SPANS}",
        ch_escape(trace_id),
        quoted_services.join(", ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let spans: Vec<TraceSpanRow> = raw_rows
        .iter()
        .map(|row| TraceSpanRow {
            span_id: row
                .get("spanId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            parent_span_id: row
                .get("parentSpanId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            duration_unix_nano: json_number_as_f64(row.get("durationUnixNano")),
            status_code: json_number_as_i64(row.get("statusCode")),
        })
        .collect();

    let mut lines = render_span_tree(&spans);
    let is_span_limit_hit = spans.len() >= MAX_TRACE_SPANS;
    if is_span_limit_hit {
        lines.push(format!(
            "… trace truncated at {MAX_TRACE_SPANS} spans; deeper spans are omitted."
        ));
    }
    let services_desc = describe_services(services);
    let serialized = if spans.is_empty() {
        ToolResultSerializer::serialize_text(
            &format!(
                "No span of {services_desc} in trace {trace_id}: it may be past retention, or belong only to other services."
            ),
            0,
        )
    } else {
        ToolResultSerializer::serialize_text(&lines.join("\n"), spans.len())
    };
    let plus = if is_span_limit_hit { "+" } else { "" };
    Ok(serialized_output(
        serialized,
        format!(
            "Trace {trace_id} ({}{plus} spans of {services_desc})",
            spans.len()
        ),
        None,
    ))
}

// ----------------------------------------------------------------------------
// Tool 4: search_logs
// ----------------------------------------------------------------------------

fn prepare_search_logs(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let args = args.clone();
    let project_id = scope.project_id;
    Ok(Box::new(move |stores| {
        Box::pin(async move { run_search_logs(&stores, project_id, &service, &args).await })
    }))
}

async fn run_search_logs(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 1, 30) {
        Ok(window) => window,
        Err(message) => {
            return Ok(tool_error_for_service("search_logs", service, &message));
        }
    };
    let limit = arg_number(args, "limit", 25, 1, 50);

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!(
            "time >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "time <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    let severities = arg_string_array(args, "severityTexts");
    if !severities.is_empty() {
        let quoted: Vec<String> = severities
            .iter()
            .map(|sev| format!("'{}'", ch_escape(sev.trim())))
            .collect();
        conds.push(format!("severityText IN ({})", quoted.join(", ")));
    }
    if let Some(body) = arg_string(args, "bodySearchText") {
        conds.push(format!(
            "positionCaseInsensitive(body, '{}') > 0",
            ch_escape(body)
        ));
    }
    if let Some(trace_id) = arg_string(args, "traceId") {
        conds.push(format!("traceId = '{}'", ch_escape(trace_id)));
    }

    let sql = format!(
        "SELECT time, severityText, traceId, spanId, body \
         FROM LogItemV3 \
         WHERE {} \
         ORDER BY time DESC \
         LIMIT {limit}",
        conds.join(" AND ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            vec![
                (
                    "time".to_string(),
                    row.get("time").cloned().unwrap_or(Value::Null),
                ),
                (
                    "severity".to_string(),
                    row.get("severityText").cloned().unwrap_or(Value::Null),
                ),
                (
                    "traceId".to_string(),
                    row.get("traceId").cloned().unwrap_or(Value::Null),
                ),
                (
                    "body".to_string(),
                    row.get("body").cloned().unwrap_or(Value::Null),
                ),
            ]
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Logs ({} lines)", serialized.row_count);
    Ok(CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\n{}",
            json_quoted(&service.name),
            service.id,
            serialized.text
        ),
        row_count: serialized.row_count,
        citation_label: format!("{base_label} \u{00b7} {}", service.name),
        is_truncated: serialized.is_truncated,
    })
}

// ----------------------------------------------------------------------------
// Tool 5: query_metrics
// ----------------------------------------------------------------------------

fn prepare_query_metrics(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let service = pick_scoped_service(args, scope)?;
    let metric_name = arg_string(args, "metricName").map(ToString::to_string);
    let name_search = arg_string(args, "nameSearch").map(ToString::to_string);
    let args = args.clone();
    let scope = scope.clone();

    if let Some(metric_name) = metric_name {
        return Ok(Box::new(move |stores| {
            Box::pin(async move {
                run_query_metric_values(&stores, scope.project_id, &service, &metric_name, &args)
                    .await
            })
        }));
    }

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_list_service_metric_names(&stores, &scope, &service, name_search.as_deref()).await
        })
    }))
}

async fn run_list_service_metric_names(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    service: &ScopedService,
    name_search: Option<&str>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let pattern = name_search.map(|search| format!("%{}%", escape_like_literal(search)));
    let raw_rows = sqlx::query(
        r#"SELECT m."_id", m."name", m."unit"
           FROM "MetricType" m
           WHERE m."projectId" = $1
             AND m."deletedAt" IS NULL
             AND EXISTS (
               SELECT 1 FROM "MetricTypeService" j
               WHERE j."metricTypeId" = m."_id" AND j."serviceId" = $2
             )
             AND ($3::text IS NULL OR CAST(m."name" AS TEXT) ILIKE $3 ESCAPE '\')
           ORDER BY m."name" ASC
           LIMIT $4"#,
    )
    .bind(scope.project_id)
    .bind(service.id)
    .bind(pattern)
    .bind(MAX_METRIC_NAMES)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;

    let raw_ids: Vec<Uuid> = raw_rows
        .iter()
        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
        .collect();
    let allowed = filter_ids_for_audience(
        stores.db.as_ref(),
        scope.read_audience.as_ref(),
        "MetricType",
        &raw_ids,
    )
    .await?;

    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .filter_map(|row| {
            let id: Uuid = row.try_get("_id").ok()?;
            if !allowed.contains(&id) {
                return None;
            }
            let name = row.try_get::<Option<String>, _>("name").ok().flatten()?;
            let unit = row
                .try_get::<Option<String>, _>("unit")
                .ok()
                .flatten()
                .filter(|u| !u.is_empty());
            Some(vec![
                ("name".to_string(), json!(name)),
                ("unit".to_string(), json!(unit)),
            ])
        })
        .collect();

    let count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    Ok(serialized_output(
        serialized,
        format!(
            "Metric names of {} ({count} found)",
            json_quoted(&service.name)
        ),
        Some(format!(
            "Metrics {} ({}) reports - pass one as metricName:",
            json_quoted(&service.name),
            service.id
        )),
    ))
}

fn read_metric_attributes(args: &Map<String, Value>) -> Result<Vec<(String, String)>, String> {
    let Some(raw) = args.get("attributes") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(map) = raw.as_object() else {
        return Err(
            "attributes must be an object of attribute keys and values, e.g. {\"state\": \"idle\"}."
                .to_string(),
        );
    };
    let mut pairs: Vec<(String, String)> = Vec::new();
    for (raw_key, raw_val) in map {
        let key = raw_key.trim();
        if key.is_empty() {
            continue;
        }
        if key.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key \"{}…\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                crate::code_task::present::utf16_prefix(key, 40)
            ));
        }
        let val = match raw_val {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            _ => {
                return Err(format!(
                    "Attribute value for \"{key}\" must be a string, number, or boolean."
                ));
            }
        };
        if val.len() > MAX_ATTRIBUTE_VALUE_LENGTH {
            return Err(format!(
                "Attribute value for \"{key}\" is longer than {MAX_ATTRIBUTE_VALUE_LENGTH} characters."
            ));
        }
        pairs.push((key.to_string(), val));
    }
    if pairs.len() > MAX_ATTRIBUTE_FILTERS {
        return Err(format!(
            "Pass at most {MAX_ATTRIBUTE_FILTERS} attribute filters."
        ));
    }
    Ok(pairs)
}

fn read_metric_group_by(args: &Map<String, Value>) -> Result<Vec<String>, String> {
    let Some(raw) = args.get("groupBy") else {
        return Ok(Vec::new());
    };
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let Some(arr) = raw.as_array() else {
        return Err("groupBy must be an array of attribute keys.".to_string());
    };
    let mut keys: Vec<String> = Vec::new();
    for item in arr {
        let Some(text) = item.as_str() else {
            return Err("Each groupBy key must be a string.".to_string());
        };
        let key = text.trim();
        if key.is_empty() {
            continue;
        }
        if key.len() > MAX_ATTRIBUTE_KEY_LENGTH {
            return Err(format!(
                "Attribute key \"{}…\" is longer than {MAX_ATTRIBUTE_KEY_LENGTH} characters.",
                crate::code_task::present::utf16_prefix(key, 40)
            ));
        }
        if !keys.iter().any(|existing| existing == key) {
            keys.push(key.to_string());
        }
    }
    if keys.len() > MAX_GROUP_BY_KEYS {
        return Err(format!(
            "groupBy accepts at most {MAX_GROUP_BY_KEYS} attribute keys."
        ));
    }
    Ok(keys)
}

async fn run_query_metric_values(
    stores: &TelemetryToolStores,
    project_id: Uuid,
    service: &ScopedService,
    metric_name: &str,
    args: &Map<String, Value>,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let (start_time, end_time) = match parse_time_range(args, 24, 30) {
        Ok(window) => window,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };
    let attributes = match read_metric_attributes(args) {
        Ok(attrs) => attrs,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };
    let group_by = match read_metric_group_by(args) {
        Ok(keys) => keys,
        Err(message) => return Ok(tool_error_for_service("query_metrics", service, &message)),
    };

    let agg_name = arg_string(args, "aggregationType").unwrap_or("Avg");
    let agg_sql = match agg_name {
        "Avg" => "avg(value)",
        "Max" => "max(value)",
        "Min" => "min(value)",
        "Sum" => "sum(value)",
        "Count" => "count()",
        "P50" => "quantile(0.50)(value)",
        "P75" => "quantile(0.75)(value)",
        "P90" => "quantile(0.90)(value)",
        "P95" => "quantile(0.95)(value)",
        "P99" => "quantile(0.99)(value)",
        other => {
            return Ok(tool_error_for_service(
                "query_metrics",
                service,
                &format!("Invalid aggregationType: {other}"),
            ));
        }
    };

    let mut conds = vec![
        format!("projectId = '{project_id}'"),
        format!("primaryEntityId = '{}'", service.id),
        format!("name = '{}'", ch_escape(metric_name)),
        format!(
            "time >= parseDateTime64BestEffort('{}')",
            clickhouse_time(start_time)
        ),
        format!(
            "time <= parseDateTime64BestEffort('{}')",
            clickhouse_time(end_time)
        ),
    ];
    for (key, value) in &attributes {
        conds.push(format!(
            "attributes['{}'] = '{}'",
            ch_escape(key),
            ch_escape(value)
        ));
    }

    let sql = if group_by.is_empty() {
        format!(
            "SELECT {agg_sql} AS aggVal, count() AS sampleCount, min(value) AS minVal, max(value) AS maxVal \
             FROM MetricItemV3 \
             WHERE {} \
             HAVING sampleCount > 0",
            conds.join(" AND ")
        )
    } else {
        let select_keys: Vec<String> = group_by
            .iter()
            .enumerate()
            .map(|(i, key)| format!("attributes['{}'] AS g{i}", ch_escape(key)))
            .collect();
        let group_aliases: Vec<String> = (0..group_by.len()).map(|i| format!("g{i}")).collect();
        format!(
            "SELECT {}, {agg_sql} AS aggVal, count() AS sampleCount, min(value) AS minVal, max(value) AS maxVal \
             FROM MetricItemV3 \
             WHERE {} \
             GROUP BY {} \
             ORDER BY aggVal DESC \
             LIMIT {MAX_METRIC_SERIES}",
            select_keys.join(", "),
            conds.join(" AND "),
            group_aliases.join(", ")
        )
    };

    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let rows: Vec<Vec<(String, Value)>> = raw_rows
        .iter()
        .map(|row| {
            let mut fields = vec![("metric".to_string(), json!(metric_name))];
            for (i, key) in group_by.iter().enumerate() {
                let alias = format!("g{i}");
                fields.push((
                    key.clone(),
                    json!(row.get(&alias).and_then(Value::as_str).unwrap_or_default()),
                ));
            }
            fields.push((
                agg_name.to_lowercase(),
                json!(round_two(json_number_as_f64(row.get("aggVal")))),
            ));
            fields.push((
                "min".to_string(),
                json!(round_two(json_number_as_f64(row.get("minVal")))),
            ));
            fields.push((
                "max".to_string(),
                json!(round_two(json_number_as_f64(row.get("maxVal")))),
            ));
            fields.push((
                "samples".to_string(),
                json!(json_number_as_u64(row.get("sampleCount"))),
            ));
            fields
        })
        .collect();

    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let base_label = format!("Metric {metric_name} ({agg_name})");
    Ok(CodeAgentTelemetryToolOutput {
        text: format!(
            "Service {} ({}):\n{}",
            json_quoted(&service.name),
            service.id,
            serialized.text
        ),
        row_count: serialized.row_count,
        citation_label: format!("{base_label} \u{00b7} {}", service.name),
        is_truncated: serialized.is_truncated,
    })
}

// ----------------------------------------------------------------------------
// Tool 6: find_production_incidents
// ----------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct IncidentRecordRow {
    id: Uuid,
    title: String,
    root_cause: Option<String>,
    remediation_notes: Option<String>,
    postmortem_note: Option<String>,
    incident_number: Option<i64>,
    incident_number_with_prefix: Option<String>,
    created_at: DateTime<Utc>,
    state_name: Option<String>,
    severity_name: Option<String>,
    service_ids: Vec<Uuid>,
}

fn prepare_find_production_incidents(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let paths = read_paths(args)?;
    let search_text = arg_string(args, "searchText").map(ToString::to_string);
    if search_text
        .as_deref()
        .is_some_and(|text| utf16_len(text) > 200)
    {
        return Err("searchText is too long.".to_string());
    }
    let days = arg_number(
        args,
        "days",
        DEFAULT_INCIDENT_WINDOW_DAYS,
        1,
        MAX_INCIDENT_WINDOW_DAYS,
    );
    let limit = usize::try_from(arg_number(args, "limit", 5, 1, 10)).unwrap_or(5);
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move {
            run_find_production_incidents(
                &stores,
                &scope,
                &paths,
                search_text.as_deref(),
                days,
                limit,
            )
            .await
        })
    }))
}

async fn read_non_private_incidents(
    pool: &PgPool,
    db: Option<&Arc<PgService>>,
    audience: Option<&ReadAudience>,
    project_id: Uuid,
    since: DateTime<Utc>,
    filter_service_ids: Option<&[Uuid]>,
    filter_incident_ids: Option<&[Uuid]>,
) -> Result<Vec<IncidentRecordRow>, String> {
    let rows = if let Some(service_ids) = filter_service_ids {
        if service_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query(
            r#"SELECT i."_id", i."title", i."rootCause", i."remediationNotes", i."postmortemNote",
                      i."incidentNumber", i."incidentNumberWithPrefix", i."createdAt",
                      st."name" AS "stateName", sev."name" AS "severityName",
                      ARRAY(SELECT s."serviceId" FROM "IncidentService" s WHERE s."incidentId" = i."_id") AS "serviceIds"
               FROM "Incident" i
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."createdAt" >= $2
                 AND (i."isPrivate" IS NULL OR i."isPrivate" = FALSE)
                 AND EXISTS (SELECT 1 FROM "IncidentService" s
                             WHERE s."incidentId" = i."_id" AND s."serviceId" = ANY($3))
               ORDER BY i."createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(since)
        .bind(service_ids)
        .bind(MAX_INCIDENTS_READ)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?
    } else if let Some(incident_ids) = filter_incident_ids {
        if incident_ids.is_empty() {
            return Ok(Vec::new());
        }
        sqlx::query(
            r#"SELECT i."_id", i."title", i."rootCause", i."remediationNotes", i."postmortemNote",
                      i."incidentNumber", i."incidentNumberWithPrefix", i."createdAt",
                      st."name" AS "stateName", sev."name" AS "severityName",
                      ARRAY(SELECT s."serviceId" FROM "IncidentService" s WHERE s."incidentId" = i."_id") AS "serviceIds"
               FROM "Incident" i
               LEFT JOIN "IncidentState" st ON st."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE i."projectId" = $1
                 AND i."deletedAt" IS NULL
                 AND i."createdAt" >= $2
                 AND (i."isPrivate" IS NULL OR i."isPrivate" = FALSE)
                 AND i."_id" = ANY($3)
               ORDER BY i."createdAt" DESC
               LIMIT $4"#,
        )
        .bind(project_id)
        .bind(since)
        .bind(incident_ids)
        .bind(MAX_INCIDENTS_READ)
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?
    } else {
        return Ok(Vec::new());
    };

    let raw_ids: Vec<Uuid> = rows
        .iter()
        .filter_map(|row| row.try_get::<Uuid, _>("_id").ok())
        .collect();
    let allowed = filter_ids_for_audience(db, audience, "Incident", &raw_ids).await?;

    let mut out = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        if !allowed.contains(&id) {
            continue;
        }
        let created_at: DateTime<Utc> = row
            .try_get("createdAt")
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let incident_number = row
            .try_get::<Option<i64>, _>("incidentNumber")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<i32>, _>("incidentNumber")
                    .ok()
                    .flatten()
                    .map(i64::from)
            });
        out.push(IncidentRecordRow {
            id,
            title: row
                .try_get::<Option<String>, _>("title")
                .ok()
                .flatten()
                .unwrap_or_default(),
            root_cause: row
                .try_get::<Option<String>, _>("rootCause")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            remediation_notes: row
                .try_get::<Option<String>, _>("remediationNotes")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            postmortem_note: row
                .try_get::<Option<String>, _>("postmortemNote")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            incident_number,
            incident_number_with_prefix: row
                .try_get::<Option<String>, _>("incidentNumberWithPrefix")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            created_at,
            state_name: row
                .try_get::<Option<String>, _>("stateName")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            severity_name: row
                .try_get::<Option<String>, _>("severityName")
                .ok()
                .flatten()
                .filter(|v| !v.is_empty()),
            service_ids: row
                .try_get::<Vec<Uuid>, _>("serviceIds")
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

async fn run_find_production_incidents(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    paths: &[String],
    search_text: Option<&str>,
    days: i64,
    limit: usize,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let pool = require_pool(stores)?;
    let since = Utc::now() - ChronoDuration::days(days);

    // Search terms: each path, its basename, and searchText, lowercased and deduplicated.
    let mut terms: Vec<String> = Vec::new();
    for raw in paths
        .iter()
        .map(String::as_str)
        .chain(paths.iter().map(|p| basename_of(p)))
        .chain(search_text)
    {
        let lowered = raw.to_lowercase();
        if !lowered.is_empty() && !terms.contains(&lowered) {
            terms.push(lowered);
        }
    }

    // Code-fix runs opened in this repository for an incident.
    let fix_incident_ids: Vec<Uuid> = sqlx::query_scalar::<_, Option<Uuid>>(
        r#"SELECT "triggeredByIncidentId"
           FROM "AIRun"
           WHERE "projectId" = $1
             AND "runType" = 'CodeFix'
             AND "codeRepositoryId" = $2
             AND "triggeredByIncidentId" IS NOT NULL
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT $3"#,
    )
    .bind(scope.project_id)
    .bind(scope.code_repository_id)
    .bind(MAX_FIX_RUNS_READ)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?
    .into_iter()
    .flatten()
    .collect();
    let fixed_set: HashSet<Uuid> = fix_incident_ids.iter().copied().collect();
    let unique_fixed_ids: Vec<Uuid> = fixed_set.iter().copied().collect();
    let scope_service_ids: Vec<Uuid> = scope.services.iter().map(|s| s.id).collect();

    let (by_service, by_fix) = tokio::try_join!(
        read_non_private_incidents(
            pool,
            stores.db.as_ref(),
            scope.read_audience.as_ref(),
            scope.project_id,
            since,
            Some(&scope_service_ids),
            None,
        ),
        read_non_private_incidents(
            pool,
            stores.db.as_ref(),
            scope.read_audience.as_ref(),
            scope.project_id,
            since,
            None,
            Some(&unique_fixed_ids),
        ),
    )?;

    let mut linked: HashMap<Uuid, (IncidentRecordRow, String)> = HashMap::new();
    for incident in by_service.into_iter().chain(by_fix) {
        if linked.contains_key(&incident.id) {
            continue;
        }
        // Only the repository's own services are named, never another's.
        let affected: Vec<String> = incident
            .service_ids
            .iter()
            .filter_map(|sid| service_name_of(scope, *sid))
            .collect();
        let mut reasons: Vec<String> = Vec::new();
        if !affected.is_empty() {
            reasons.push(format!("affected {}", affected.join(", ")));
        }
        if fixed_set.contains(&incident.id) {
            reasons.push("a OneUptime fix in this repository was opened for it".to_string());
        }
        let linked_by = if reasons.is_empty() {
            "affected a service of this repository".to_string()
        } else {
            reasons.join("; ")
        };
        linked.insert(incident.id, (incident, linked_by));
    }

    let mut ordered: Vec<(IncidentRecordRow, String)> = linked.into_values().collect();
    ordered.sort_by_key(|(a, _)| Reverse(a.created_at));

    let mut rows: Vec<Vec<(String, Value)>> = Vec::new();
    for (incident, linked_by) in ordered {
        if rows.len() >= limit {
            break;
        }
        let mut mentions: Vec<String> = Vec::new();
        if !terms.is_empty() {
            let fields: [(&str, Option<&str>); 4] = [
                ("title", Some(incident.title.as_str())),
                ("rootCause", incident.root_cause.as_deref()),
                ("remediationNotes", incident.remediation_notes.as_deref()),
                ("postmortemNote", incident.postmortem_note.as_deref()),
            ];
            for (field_name, field_value) in fields {
                let lowered = field_value.unwrap_or_default().to_lowercase();
                if let Some(found) = terms.iter().find(|term| lowered.contains(term.as_str())) {
                    mentions.push(format!("{field_name} mentions {found}"));
                }
            }
            if mentions.is_empty() {
                continue;
            }
        }

        let number_label = incident
            .incident_number_with_prefix
            .clone()
            .or_else(|| incident.incident_number.map(|n| format!("#{n}")));
        rows.push(vec![
            ("incident".to_string(), json!(number_label)),
            ("incidentId".to_string(), json!(incident.id.to_string())),
            (
                "title".to_string(),
                json!(bounded_quoted_line(&incident.title, 200)),
            ),
            ("state".to_string(), json!(incident.state_name)),
            ("severity".to_string(), json!(incident.severity_name)),
            (
                "declaredAt".to_string(),
                json!(incident
                    .created_at
                    .to_rfc3339_opts(SecondsFormat::Millis, true)),
            ),
            ("linkedBy".to_string(), json!(linked_by)),
            (
                "mentions".to_string(),
                if mentions.is_empty() {
                    Value::Null
                } else {
                    json!(mentions.join("; "))
                },
            ),
            (
                "rootCause".to_string(),
                json!(incident.root_cause.as_deref().map(|v| bounded_line(v, 800))),
            ),
            (
                "remediationNotes".to_string(),
                json!(incident
                    .remediation_notes
                    .as_deref()
                    .map(|v| bounded_line(v, 400))),
            ),
            (
                "postmortemNote".to_string(),
                json!(incident
                    .postmortem_note
                    .as_deref()
                    .map(|v| bounded_line(v, 800))),
            ),
        ]);
    }

    let about = if !terms.is_empty() {
        let mut display: Vec<&str> = paths.iter().map(String::as_str).collect();
        if let Some(text) = search_text {
            display.push(text);
        }
        format!(" mentioning {}", display.join(", "))
    } else {
        String::new()
    };
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!(
            "No incident linked to {}{about} was declared in the last {days} days.",
            scope.repository_full_name
        )
    });
    Ok(serialized_output(
        serialized,
        format!(
            "Incidents linked to {}{about}, last {days} days ({row_count} found)",
            scope.repository_full_name
        ),
        lead,
    ))
}

// ----------------------------------------------------------------------------
// Tool 7: recent_deploys
// ----------------------------------------------------------------------------

fn prepare_recent_deploys(
    args: &Map<String, Value>,
    scope: &CodeAgentScope,
) -> Result<PreparedTelemetryRead, String> {
    let services = pick_scoped_services(args, scope)?;
    let days = arg_number(
        args,
        "days",
        DEFAULT_DEPLOY_WINDOW_DAYS,
        1,
        MAX_DEPLOY_WINDOW_DAYS,
    );
    let scope = scope.clone();

    Ok(Box::new(move |stores| {
        Box::pin(async move { run_recent_deploys(&stores, &scope, &services, days).await })
    }))
}

/// ClickHouse + PG [`ChangeTelemetry`] backed by [`ClickHouseQueryClient`].
struct QueryClientChangeTelemetry {
    clickhouse: Arc<dyn ClickHouseQueryClient>,
    pool: Option<PgPool>,
}

#[async_trait]
impl ChangeTelemetry for QueryClientChangeTelemetry {
    async fn window_stats(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        let start_str = clickhouse_time(start);
        let end_str = clickhouse_time(end);
        let spans_sql = format!(
            "SELECT count() AS cnt, countIf(statusCode = 2) AS err_cnt, \
                    quantile(0.99)(durationUnixNano) / 1000000.0 AS p99_ms \
             FROM SpanItemV3 \
             WHERE projectId = '{project_id}' \
               AND primaryEntityId = '{service_id}' \
               AND startTime >= parseDateTime64BestEffort('{start_str}') \
               AND startTime <= parseDateTime64BestEffort('{end_str}')"
        );
        let exc_sql = format!(
            "SELECT count() AS cnt FROM ExceptionItemV3 \
             WHERE projectId = '{project_id}' \
               AND primaryEntityId = '{service_id}' \
               AND time >= parseDateTime64BestEffort('{start_str}') \
               AND time <= parseDateTime64BestEffort('{end_str}')"
        );
        let (spans, exceptions) = tokio::join!(
            self.clickhouse.query_json_rows(&spans_sql),
            self.clickhouse.query_json_rows(&exc_sql),
        );
        let spans = spans?;
        let exceptions = exceptions?;
        let span = spans.first();
        Ok(ChangeWindowStats {
            duration_minutes: (end - start).num_milliseconds().max(0) as f64 / 60_000.0,
            span_count: span.map_or(0, |r| json_number_as_u64(r.get("cnt"))),
            error_span_count: span.map_or(0, |r| json_number_as_u64(r.get("err_cnt"))),
            p99_ms: span.map_or(0.0, |r| json_number_as_f64(r.get("p99_ms"))),
            exception_count: exceptions
                .first()
                .map_or(0, |r| json_number_as_u64(r.get("cnt"))),
        })
    }

    async fn new_exception_types(
        &self,
        project_id: Uuid,
        service_id: Uuid,
        version: &str,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        let Some(pool) = &self.pool else {
            return Ok(Vec::new());
        };
        read_new_exception_types(pool, project_id, service_id, version, from, to).await
    }
}

async fn run_recent_deploys(
    stores: &TelemetryToolStores,
    scope: &CodeAgentScope,
    services: &[ScopedService],
    days: i64,
) -> Result<CodeAgentTelemetryToolOutput, String> {
    let clickhouse = require_clickhouse(stores)?;
    let now = Utc::now();
    let since = now - ChronoDuration::days(days);
    let quoted_services: Vec<String> = services.iter().map(|s| format!("'{}'", s.id)).collect();
    let sql = format!(
        "SELECT _id, time, eventType, title, primaryEntityId, attributes \
         FROM ChangeEventV1 \
         WHERE projectId = '{}' \
           AND time >= parseDateTime64BestEffort('{}') \
           AND time <= parseDateTime64BestEffort('{}') \
           AND primaryEntityId IN ({}) \
         ORDER BY time DESC \
         LIMIT {MAX_CHANGES_READ}",
        scope.project_id,
        clickhouse_time(since),
        clickhouse_time(now),
        quoted_services.join(", ")
    );
    let raw_rows = clickhouse.query_json_rows(&sql).await?;
    let recorded: Vec<RecordedChange> = raw_rows
        .iter()
        .filter_map(|row| {
            let time = ou_db_ch::parse_datetime_value(row.get("time")?).ok()?;
            let attributes = row
                .get("attributes")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let event_type = row
                .get("eventType")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or("change")
                .to_string();
            let service_id = row
                .get("primaryEntityId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s.trim()).ok());
            Some(RecordedChange {
                id: row
                    .get("_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                time,
                event_type,
                title: row
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                service_id,
                fields: ChangeFields::read(&attributes),
            })
        })
        .collect();

    // One deploy's events folded into one change, newest first, up to MAX_LISTED_CHANGES.
    let mut changes = group_recorded_changes(&recorded);
    changes.reverse();
    changes.truncate(MAX_LISTED_CHANGES);

    let telemetry: Arc<dyn ChangeTelemetry> = Arc::new(QueryClientChangeTelemetry {
        clickhouse: Arc::clone(clickhouse),
        pool: stores.pool.clone(),
    });
    check_impact(
        telemetry,
        scope.project_id,
        &mut changes,
        now,
        IMPACT_CHECK_BUDGET,
    )
    .await;

    let rows: Vec<Vec<(String, Value)>> = changes
        .iter()
        .map(|change| {
            let facts = describe_change_event_fields(&change.fields);
            let title = change
                .titles
                .iter()
                .take(2)
                .map(|t| bounded_quoted_line(t, 200))
                .collect::<Vec<_>>()
                .join(" and ");
            let verdict = match &change.impact {
                Some(impact) => match impact.verdict {
                    ChangeImpactVerdict::Suspect => "SUSPECT",
                    other => other.as_str(),
                },
                None => "not checked",
            };
            let service_name = change
                .service_id
                .and_then(|sid| service_name_of(scope, sid));
            vec![
                (
                    "at".to_string(),
                    json!(change.time.to_rfc3339_opts(SecondsFormat::Millis, true)),
                ),
                ("service".to_string(), json!(service_name)),
                ("change".to_string(), json!(change.event_type)),
                ("title".to_string(), json!(title)),
                (
                    "facts".to_string(),
                    if facts.is_empty() {
                        Value::Null
                    } else {
                        json!(bounded_line(&facts, 300))
                    },
                ),
                ("verdict".to_string(), json!(verdict)),
                ("impact".to_string(), json!(describe_impact(change))),
                ("changeId".to_string(), json!(change.id)),
            ]
        })
        .collect();

    let services_desc = describe_services(services);
    let row_count = rows.len();
    let serialized = ToolResultSerializer::serialize_rows(&rows, None, RedactionOptions::default());
    let lead = (row_count == 0).then(|| {
        format!("No deploy or change of {services_desc} was recorded in the last {days} days.")
    });
    Ok(serialized_output(
        serialized,
        format!("Changes to {services_desc}, last {days} days ({row_count} listed)"),
        lead,
    ))
}

#[cfg(test)]
mod tests {
    use ou_code_host::task_type::CodeFixTaskType;

    use super::*;

    fn test_scope(services: Vec<(Uuid, &str)>) -> CodeAgentScope {
        CodeAgentScope {
            project_id: Uuid::from_u128(0x1111),
            ai_run_id: Uuid::from_u128(0x2222),
            task_type: CodeFixTaskType::FixException,
            code_repository_id: Uuid::from_u128(0x3333),
            repository_full_name: "acme/checkout".to_string(),
            services: services
                .into_iter()
                .map(|(id, name)| ScopedService {
                    id,
                    name: name.to_string(),
                    method: "stack-trace",
                    evidence: "Matched".to_string(),
                    path_in_repository: None,
                })
                .collect(),
            read_audience: None,
        }
    }

    #[test]
    fn all_seven_tools_are_defined_in_nodes_order() {
        let defs = tool_definitions();
        let names: Vec<&str> = defs
            .iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names, CODE_AGENT_TELEMETRY_TOOL_NAMES);
        assert!(is_known_tool("find_production_exceptions"));
        assert!(!is_known_tool("drop_table"));
        assert_eq!(
            unknown_tool_message("drop_table"),
            "\"drop_table\" is not a production telemetry tool. The tools are: find_production_exceptions, query_traces, get_trace, search_logs, query_metrics, find_production_incidents, recent_deploys."
        );
    }

    #[test]
    fn pick_scoped_service_enforces_scope_and_matches_by_id_or_exact_name() {
        let svc_a = Uuid::from_u128(0xaaaa);
        let svc_b = Uuid::from_u128(0xbbbb);
        let single = test_scope(vec![(svc_a, "cart-api")]);
        assert_eq!(
            pick_scoped_service(&Map::new(), &single).map(|s| s.id),
            Ok(svc_a)
        );
        let mut by_name = Map::new();
        by_name.insert("serviceId".to_string(), json!("CART-API"));
        assert_eq!(
            pick_scoped_service(&by_name, &single).map(|s| s.id),
            Ok(svc_a)
        );

        let multi = test_scope(vec![(svc_a, "cart-api"), (svc_b, "billing-api")]);
        let missing_err = pick_scoped_service(&Map::new(), &multi)
            .err()
            .unwrap_or_default();
        assert!(missing_err.starts_with("This repository serves 2 services: pass serviceId"));

        let mut foreign = Map::new();
        foreign.insert("serviceId".to_string(), json!("payments-secret"));
        let refused = pick_scoped_service(&foreign, &multi)
            .err()
            .unwrap_or_default();
        assert!(refused.contains("is not one of the services this repository serves"));
    }

    #[test]
    fn path_normalization_and_frame_matching_match_node() {
        assert_eq!(
            normalize_repository_path("./services\\checkout/./src/cart/total.ts"),
            Some("services/checkout/src/cart/total.ts".to_string())
        );
        assert_eq!(normalize_repository_path("  ./  "), None);

        assert!(contains_identifier(
            "at chargeCard (/app/a.ts:1:1)",
            "chargeCard"
        ));
        assert!(!contains_identifier(
            "at chargeCardNow (/app/a.ts:1:1)",
            "chargeCard"
        ));

        assert!(!contains_identifier(
            &without_file_locations("at handle (/app/src/cart/total.ts:12:5)"),
            "total"
        ));
        assert!(contains_identifier(
            &without_file_locations("at total (/app/src/cart/total.ts:12:5)"),
            "total"
        ));

        let trace = "TypeError: boom\n    at total (/app/src/cart/total.ts:12:5)\n    at handle (/app/src/server.ts:40:3)";
        let matched = find_matching_frames(
            trace,
            &["services/checkout/src/cart/total.ts".to_string()],
            Some("total"),
        );
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].match_kind, "path");
        assert_eq!(
            matched[0].path.as_deref(),
            Some("services/checkout/src/cart/total.ts")
        );

        let top = find_top_frames(trace);
        assert_eq!(top.len(), 2);
    }

    #[test]
    fn render_span_tree_formats_hierarchy_and_errors() {
        let spans = vec![
            TraceSpanRow {
                span_id: "s1".to_string(),
                parent_span_id: String::new(),
                name: "GET /checkout".to_string(),
                duration_unix_nano: 125_456_000.0,
                status_code: 0,
            },
            TraceSpanRow {
                span_id: "s2".to_string(),
                parent_span_id: "s1".to_string(),
                name: "SELECT items".to_string(),
                duration_unix_nano: 42_100_000.0,
                status_code: 2,
            },
            TraceSpanRow {
                span_id: "s3".to_string(),
                parent_span_id: "external-parent".to_string(),
                name: "POST /webhook".to_string(),
                duration_unix_nano: 10_000_000.0,
                status_code: 0,
            },
        ];
        assert_eq!(
            render_span_tree(&spans),
            vec![
                "- GET /checkout (125.46ms)".to_string(),
                "  - SELECT items (42.1ms) [ERROR]".to_string(),
                "- POST /webhook (10ms)".to_string(),
            ]
        );
    }

    #[test]
    fn prepare_rejects_bad_arguments_before_running() {
        let scope = test_scope(vec![(Uuid::from_u128(0xaaaa), "cart-api")]);
        assert_eq!(
            prepare_tool("get_trace", &Map::new(), &scope).err(),
            Some("traceId is required.".to_string())
        );

        let mut too_many_paths = Map::new();
        too_many_paths.insert(
            "paths".to_string(),
            json!((0..11).map(|i| format!("src/f{i}.ts")).collect::<Vec<_>>()),
        );
        assert_eq!(
            prepare_tool("find_production_exceptions", &too_many_paths, &scope).err(),
            Some("Pass at most 10 paths in one call.".to_string())
        );

        let mut long_fn = Map::new();
        long_fn.insert("functionName".to_string(), json!("a".repeat(201)));
        assert_eq!(
            prepare_tool("find_production_exceptions", &long_fn, &scope).err(),
            Some("functionName is too long.".to_string())
        );

        let mut long_search = Map::new();
        long_search.insert("searchText".to_string(), json!("b".repeat(201)));
        assert_eq!(
            prepare_tool("find_production_incidents", &long_search, &scope).err(),
            Some("searchText is too long.".to_string())
        );
    }
}
