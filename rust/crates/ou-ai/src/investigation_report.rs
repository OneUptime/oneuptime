//! What an incident's or alert's AI investigation card is built from, without a database:
//! the structured evidence of a report (Node's `InvestigationEvidence`), whether a report is
//! still being written (`isAnalysisPendingForRun`), why an investigation did not start
//! (`InvestigationEligibility.buildReason`), and the report a run posts
//! (`AIInvestigationEngine.buildBrandedMarkdown`).

use chrono::{DateTime, Utc};
use ou_markdown::escape::{FeedMarkdown, MarkdownText};
use ou_markdown::utf16_len;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::daily_limits::to_en_us;
use crate::incident_follow_up::CHECKED_AGAIN;
use crate::toolbox::build_all_tool_metadata;
use crate::usage::AutonomousBudgetStatus;

/// The most of a run's events the card reads (`InvestigationPanelRead.MAX_EVENTS`).
pub const MAX_INVESTIGATION_EVENTS: usize = 500;

/// How long after a run completed its report may still be on its way
/// (`ANALYSIS_FINALIZATION_TIMEOUT_MS`).
const ANALYSIS_FINALIZATION_TIMEOUT_MS: i64 = 10 * 60 * 1000;

/// How far the database's and the server's clocks may differ around the Completed write
/// (`ANALYSIS_COMPLETION_CLOCK_SKEW_MS`).
const ANALYSIS_COMPLETION_CLOCK_SKEW_MS: i64 = 60 * 1000;

/// The heading of a report a run posts (`AI_ROOT_CAUSE_REPORT_HEADING`).
pub const AI_ROOT_CAUSE_REPORT_HEADING: &str = "Automated Root Cause Analysis";

/// What a report posted before reports named their run carries (`AI_ROOT_CAUSE_HEADING`).
pub const AI_ROOT_CAUSE_HEADING: &str = "AI — Automated Root Cause Analysis";

/// Tools whose evidence is never loaded again (`EVIDENCE_EXCLUDED_TOOL_NAMES`).
const EVIDENCE_EXCLUDED_TOOL_NAMES: [&str; 2] = ["get_ai_investigation", "start_investigation"];

/// The most arguments of a tool call the card is sent (`MAX_EVIDENCE_ARGUMENT_KEYS`).
const MAX_EVIDENCE_ARGUMENT_KEYS: usize = 25;
/// The most items of an argument's list it is sent (`MAX_EVIDENCE_ARGUMENT_ARRAY_ITEMS`).
const MAX_EVIDENCE_ARGUMENT_ARRAY_ITEMS: usize = 20;
/// The most characters of an argument it is sent (`MAX_EVIDENCE_ARGUMENT_STRING_LENGTH`).
const MAX_EVIDENCE_ARGUMENT_STRING_LENGTH: usize = 300;
/// The longest argument name it is sent (`MAX_EVIDENCE_ARGUMENT_KEY_LENGTH`).
const MAX_EVIDENCE_ARGUMENT_KEY_LENGTH: usize = 100;
/// The longest evidence label (`MAX_EVIDENCE_LABEL_LENGTH`).
const MAX_EVIDENCE_LABEL_LENGTH: usize = 500;
/// How OneUptime's own heading of a report opens: the first ones had no emoji.
const HEADING_OPENINGS: [&str; 2] = ["## 🧠 AI — ", "## AI — "];
/// The longest line that says why an incident was checked again (`MAX_FOLLOW_UP_LEAD_LENGTH`): a
/// longer paragraph that starts like one is the model's.
const MAX_FOLLOW_UP_LEAD_LENGTH: usize = 1_000;

/// Names that could reach an object's prototype in Node (`UNSAFE_ARGUMENT_KEYS`).
const UNSAFE_ARGUMENT_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// The citation targets the Dashboard opens (`AIChatCitationTargetType`).
const CITATION_TARGET_TYPES: [&str; 46] = [
    "Logs",
    "Traces",
    "TraceView",
    "Metrics",
    "Exceptions",
    "Incidents",
    "IncidentView",
    "Alerts",
    "AlertView",
    "Monitors",
    "MonitorView",
    "ScheduledMaintenanceEvents",
    "ScheduledMaintenanceView",
    "OnCallPolicies",
    "OnCallPolicyView",
    "StatusPages",
    "StatusPageView",
    "Slos",
    "SloView",
    "Runbooks",
    "RunbookView",
    "Workflows",
    "WorkflowView",
    "WorkflowBuilder",
    "Probes",
    "Teams",
    "SecurityEvents",
    "SecurityCases",
    "SecurityCaseView",
    "ThreatIntel",
    "SecurityPlaybooks",
    "RumApplications",
    "RumApplicationView",
    "TelemetryResources",
    "TelemetryResourceView",
    "ServiceView",
    "Profiles",
    "DataStores",
    "DataStoreView",
    "DataSecurityIssues",
    "DataSecurityIssueView",
    "DataSecurityAccess",
    "DataTableView",
    "DataTableLineageView",
    "DocsPage",
    "DashboardPage",
];

/// One of a run's events, as the card reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationEvent {
    /// The event's id.
    pub id: Uuid,
    /// Its place in the run.
    pub sequence: i32,
    /// `AIRunEventType`.
    pub event_type: String,
    /// The tool it is about, if any.
    pub tool_name: Option<String>,
    /// What it says.
    pub result_summary: Option<Value>,
    /// When it was written.
    pub created_at: DateTime<Utc>,
    /// The citation a completed tool call minted (`C1`…), read for evidence only.
    pub citation_id: Option<String>,
    /// The tool call's arguments, read for evidence only.
    pub tool_arguments: Option<Value>,
}

impl InvestigationEvent {
    /// The event as `BaseModel.toJSON` writes the columns read, without its tool arguments or
    /// citation (the activity of a thread's answer, `InvestigationThreadService.getView`).
    pub fn to_json(&self) -> Value {
        json!({
            "_id": self.id.to_string(),
            "sequence": self.sequence,
            "eventType": self.event_type,
            "toolName": self.tool_name,
            "resultSummary": self.result_summary.clone().unwrap_or(Value::Null),
            "createdAt": json_date(self.created_at),
        })
    }

    /// The event as the card is sent it (`toClientEventJson`): no tool arguments, no
    /// citation, and none of the citation's label or target.
    pub fn to_client_json(&self) -> Value {
        let mut event = self.to_json();
        if let Some(Value::Object(summary)) = event.get_mut("resultSummary") {
            summary.remove("citationLabel");
            summary.remove("citationTarget");
        }
        event
    }
}

/// A date as `BaseModel.toJSON` writes it.
pub fn json_date(at: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) })
}

/// A date as JavaScript's `toISOString` writes it.
pub fn iso_date(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Whether `id` is an 8-4-4-4-12 UUID in either case (`ObjectID.isValidUUID`).
pub fn is_uuid(id: &str) -> bool {
    id.len() == 36
        && id.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// The most of a refused value a refusal quotes (`MAX_REFUSED_VALUE_LENGTH`).
const MAX_REFUSED_VALUE_LENGTH: usize = 80;

/// `refusedValue`: `text` when it is at most 80 UTF-16 units, else that many and `…`.
pub fn refused_value(text: &str) -> String {
    if text.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return text.to_string();
    }
    let mut units = 0;
    let kept: String = text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}\u{2026}")
}

/// `ObjectID.validateUUID`'s refusal of `id`.
pub fn invalid_id_message(id: &str) -> String {
    format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )
}

/// The number of a citation marker `C1`…`C999` (`getCitationNumber`), else none.
pub fn citation_number(citation_id: &str) -> Option<u32> {
    let digits = citation_id.strip_prefix('C')?;
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Whether a citation's query may be run again for a viewer (`isRerunnableEvidenceTool`): a
/// read-only tool of the toolbox, not one that reads or starts AI runs, and not one that only
/// runs inside an AI run (a kubectl or infrastructure command).
pub fn is_rerunnable_evidence_tool(tool_name: &str) -> bool {
    if tool_name.is_empty() || EVIDENCE_EXCLUDED_TOOL_NAMES.contains(&tool_name) {
        return false;
    }
    build_all_tool_metadata()
        .iter()
        .any(|tool| tool.name == tool_name && !tool.is_mutation && !tool.run_only)
}

/// The tool's input schema, for the evidence route's time pinning.
pub fn tool_input_properties(tool_name: &str) -> Map<String, Value> {
    build_all_tool_metadata()
        .into_iter()
        .find(|tool| tool.name == tool_name)
        .and_then(|tool| tool.input_schema.get("properties").cloned())
        .and_then(|properties| match properties {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default()
}

/// A citation's arguments for running it again, pinned to when it was investigated
/// (`pinEvidenceArgumentsToInvestigationTime`): an `endTime` or `atTime` the tool takes and the
/// call left out is set to that time. Whether the query is pinned to a time.
pub fn pin_evidence_arguments_to_investigation_time(
    tool_name: &str,
    raw_arguments: &Map<String, Value>,
    investigated_at: Option<DateTime<Utc>>,
) -> (Map<String, Value>, bool) {
    let properties = tool_input_properties(tool_name);
    let mut args = raw_arguments.clone();
    let has = |args: &Map<String, Value>, key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| !value.trim().is_empty())
    };
    let mut is_pinned = false;
    for time_key in ["endTime", "atTime"] {
        if !properties.contains_key(time_key) {
            continue;
        }
        if !has(&args, time_key) {
            if let Some(at) = investigated_at {
                args.insert(time_key.to_string(), Value::String(iso_date(at)));
            }
        }
        if has(&args, time_key) {
            is_pinned = true;
        }
    }
    (args, is_pinned)
}

/// A readable name for a tool (`humanizeToolName`): `query_metrics` is "Metrics query".
pub fn humanize_tool_name(tool_name: &str) -> String {
    let words: Vec<String> = tool_name
        .split(|c: char| c == '_' || c.is_whitespace())
        .map(|word| word.trim().to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    let Some(first) = words.first() else {
        return "Query".to_string();
    };
    let verb_noun = match first.as_str() {
        "query" => Some("query"),
        "search" => Some("search"),
        "get" | "find" | "lookup" => Some("lookup"),
        "list" => Some("list"),
        "read" => Some("read"),
        _ => None,
    };
    let phrase_words: Vec<String> = match verb_noun {
        Some(noun) if words.len() > 1 => words[1..]
            .iter()
            .cloned()
            .chain(std::iter::once(noun.to_string()))
            .collect(),
        _ => words.clone(),
    };
    let cased: Vec<String> = phrase_words
        .into_iter()
        .map(|word| match word.as_str() {
            "ai" => "AI".to_string(),
            "slo" => "SLO".to_string(),
            "slos" => "SLOs".to_string(),
            _ => word,
        })
        .collect();
    let phrase = replace_on_call(&cased.join(" "));
    let mut chars = phrase.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// `.replace(/\bon call\b/g, "on-call")`.
fn replace_on_call(phrase: &str) -> String {
    let words: Vec<&str> = phrase.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut index = 0;
    while index < words.len() {
        if words[index] == "on" && words.get(index + 1) == Some(&"call") {
            out.push("on-call".to_string());
            index += 2;
        } else {
            out.push(words[index].to_string());
            index += 1;
        }
    }
    out.join(" ")
}

fn read_string<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn read_uuid<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    read_string(args, key).filter(|value| is_uuid(value))
}

fn view_or_list(id: Option<&str>, param: &str, view: &str, list: &str) -> Value {
    match id {
        Some(id) => json!({ "type": view, "params": { param: id } }),
        None => json!({ "type": list }),
    }
}

fn is_trace_id(value: &str) -> bool {
    (16..=64).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The page a tool's citation opens, for runs that did not record one
/// (`deriveCitationTarget`).
pub fn derive_citation_target(tool_name: &str, args: &Map<String, Value>) -> Option<Value> {
    let target = match tool_name {
        "query_incidents" | "get_incident_timeline" => view_or_list(
            read_uuid(args, "incidentId"),
            "incidentId",
            "IncidentView",
            "Incidents",
        ),
        "search_incidents" => json!({ "type": "Incidents" }),
        "search_alerts" => json!({ "type": "Alerts" }),
        "query_alerts" | "get_alert_timeline" => {
            view_or_list(read_uuid(args, "alertId"), "alertId", "AlertView", "Alerts")
        }
        "query_monitors" => view_or_list(
            read_uuid(args, "monitorId"),
            "monitorId",
            "MonitorView",
            "Monitors",
        ),
        "get_trace" => view_or_list(
            read_string(args, "traceId").filter(|id| is_trace_id(id)),
            "traceId",
            "TraceView",
            "Traces",
        ),
        "query_traces" => json!({ "type": "Traces" }),
        "get_profile_hotspots" | "compare_profiles" | "get_profile_function" => {
            match read_uuid(args, "serviceId") {
                Some(service_id) => {
                    json!({ "type": "Profiles", "params": { "serviceId": service_id } })
                }
                None => json!({ "type": "Profiles" }),
            }
        }
        "search_logs" | "log_histogram" => json!({ "type": "Logs" }),
        "query_metrics" | "baseline_anomaly" => json!({ "type": "Metrics" }),
        "top_exceptions" | "find_code_for_exception" => json!({ "type": "Exceptions" }),
        "query_scheduled_maintenance" => view_or_list(
            read_uuid(args, "scheduledMaintenanceId"),
            "scheduledMaintenanceId",
            "ScheduledMaintenanceView",
            "ScheduledMaintenanceEvents",
        ),
        "query_probes" => json!({ "type": "Probes" }),
        "search_security_events" | "security_event_summary" => {
            json!({ "type": "SecurityEvents" })
        }
        "query_on_call_policies" | "get_on_call_status" | "query_on_call_pages" => view_or_list(
            read_uuid(args, "onCallPolicyId"),
            "onCallDutyPolicyId",
            "OnCallPolicyView",
            "OnCallPolicies",
        ),
        "query_status_pages" | "query_status_page_announcements" => view_or_list(
            read_uuid(args, "statusPageId"),
            "statusPageId",
            "StatusPageView",
            "StatusPages",
        ),
        "query_slos" => view_or_list(read_uuid(args, "sloId"), "sloId", "SloView", "Slos"),
        "query_runbooks" => view_or_list(
            read_uuid(args, "runbookId"),
            "runbookId",
            "RunbookView",
            "Runbooks",
        ),
        "query_workflows" => view_or_list(
            read_uuid(args, "workflowId"),
            "workflowId",
            "WorkflowView",
            "Workflows",
        ),
        "query_teams" => json!({ "type": "Teams" }),
        _ => return None,
    };
    Some(target)
}

/// JavaScript's `String.prototype.substring(0, n)`, in UTF-16 units, as Node clips.
fn clip_utf16(text: &str, max_units: usize) -> String {
    if text.encode_utf16().count() <= max_units {
        return text.to_string();
    }
    let units: Vec<u16> = text.encode_utf16().take(max_units).collect();
    String::from_utf16_lossy(&units)
}

fn sanitize_argument_primitive(value: &Value) -> Option<Value> {
    match value {
        Value::String(text) => Some(Value::String(clip_utf16(
            text,
            MAX_EVIDENCE_ARGUMENT_STRING_LENGTH,
        ))),
        Value::Number(number) => number
            .as_f64()
            .filter(|n| n.is_finite())
            .map(|_| Value::Number(number.clone())),
        Value::Bool(flag) => Some(Value::Bool(*flag)),
        _ => None,
    }
}

/// The arguments of a cited tool call as every viewer is sent them
/// (`sanitizeEvidenceArguments`): primitives and lists of at most 20 of them, text clipped to
/// 300 characters, at most 25 names.
pub fn sanitize_evidence_arguments(args: &Map<String, Value>) -> Map<String, Value> {
    let mut sanitized = Map::new();
    for (key, value) in args {
        if sanitized.len() >= MAX_EVIDENCE_ARGUMENT_KEYS {
            break;
        }
        if key.is_empty()
            || key.encode_utf16().count() > MAX_EVIDENCE_ARGUMENT_KEY_LENGTH
            || UNSAFE_ARGUMENT_KEYS.contains(&key.as_str())
        {
            continue;
        }
        if let Value::Array(values) = value {
            let mut items = Vec::new();
            for item in values {
                if let Some(item) = sanitize_argument_primitive(item) {
                    items.push(item);
                }
                if items.len() >= MAX_EVIDENCE_ARGUMENT_ARRAY_ITEMS {
                    break;
                }
            }
            if items.is_empty() && !values.is_empty() {
                continue;
            }
            sanitized.insert(key.clone(), Value::Array(items));
            continue;
        }
        if let Some(value) = sanitize_argument_primitive(value) {
            sanitized.insert(key.clone(), value);
        }
    }
    sanitized
}

/// A recorded citation target, kept only with a known type and text params
/// (`readPersistedTarget`).
fn read_persisted_target(value: Option<&Value>) -> Option<Value> {
    let candidate = value?.as_object()?;
    let target_type = candidate.get("type")?.as_str()?;
    if !CITATION_TARGET_TYPES.contains(&target_type) {
        return None;
    }
    let mut target = Map::new();
    target.insert("type".to_string(), Value::String(target_type.to_string()));
    if let Some(params) = candidate.get("params").and_then(Value::as_object) {
        let kept: Map<String, Value> = params
            .iter()
            .filter(|(key, value)| {
                value.as_str().is_some_and(|text| !text.is_empty())
                    && !UNSAFE_ARGUMENT_KEYS.contains(&key.as_str())
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if !kept.is_empty() {
            target.insert("params".to_string(), Value::Object(kept));
        }
    }
    Some(Value::Object(target))
}

fn read_non_negative(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n >= 0.0)
}

/// A whole number as JSON writes it, a fraction kept as one.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        // A whole number below 2^53 is exact as an integer.
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

fn clip_label(label: &str) -> String {
    if label.encode_utf16().count() > MAX_EVIDENCE_LABEL_LENGTH {
        format!(
            "{}\u{2026}",
            clip_utf16(label, MAX_EVIDENCE_LABEL_LENGTH - 1)
        )
    } else {
        label.to_string()
    }
}

/// The events of the attempt that wrote the report: those after the latest `RunStarted`
/// (`getLatestAttemptEvents`).
fn latest_attempt_events(events: &[InvestigationEvent]) -> &[InvestigationEvent] {
    let start = events
        .iter()
        .rposition(|event| event.event_type == "RunStarted")
        .map_or(0, |index| index + 1);
    &events[start..]
}

/// The labels of a report's "Evidence checked" list, by citation: the list the server writes
/// under the report (`**Evidence checked**`, then `- **[C1]** label — outcome`), the last one
/// in it (`parseInvestigationReport(...).evidenceChecked`, as the server writes it).
pub fn evidence_checked_labels(markdown: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = markdown.lines().collect();
    let Some(start) = lines
        .iter()
        .rposition(|line| line.trim() == "**Evidence checked**")
    else {
        return Vec::new();
    };
    let mut labels = Vec::new();
    for line in &lines[start + 1..] {
        let Some(rest) = line.trim().strip_prefix("- **[") else {
            break;
        };
        let Some((citation_id, rest)) = rest.split_once("]** ") else {
            break;
        };
        if citation_number(citation_id).is_none() {
            break;
        }
        let label = rest
            .rsplit_once(" — ")
            .map_or(rest, |(label, _)| label)
            .trim();
        labels.push((citation_id.to_string(), label.to_string()));
    }
    labels
}

/// One cited tool call of a run: what the card is sent of it, and what re-running it needs
/// (`InvestigationToolCallRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationToolCall {
    /// The evidence item the card is sent.
    pub item: Map<String, Value>,
    /// The citation, `C1`….
    pub citation_id: String,
    /// The tool.
    pub tool_name: String,
    /// The label it is shown with.
    pub label: String,
    /// The call's arguments, as the run recorded them: never sent.
    pub raw_arguments: Map<String, Value>,
    /// When the call started, when the run recorded its start.
    pub started_at: Option<DateTime<Utc>>,
    /// When it ran: its start, else its completion.
    pub executed_at: Option<DateTime<Utc>>,
}

/// Every cited tool call of the run's latest attempt, by citation number
/// (`collectInvestigationToolCalls`). A completed or failed call takes the latest start of
/// the same tool not yet taken; only a completed call with a citation counts.
pub fn collect_investigation_tool_calls(
    events: &[InvestigationEvent],
    analysis_markdown: Option<&str>,
) -> Vec<InvestigationToolCall> {
    let mut unpaired_starts: Vec<&InvestigationEvent> = Vec::new();
    let mut records: Vec<InvestigationToolCall> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut evidence_checked: Option<Vec<(String, String)>> = None;

    for event in latest_attempt_events(events) {
        if event.event_type == "ToolCallStarted" {
            unpaired_starts.push(event);
            continue;
        }
        if event.event_type != "ToolCallCompleted" && event.event_type != "ToolCallFailed" {
            continue;
        }
        let tool_name = event.tool_name.clone().unwrap_or_default();
        let started = unpaired_starts
            .iter()
            .rposition(|start| start.tool_name.as_deref().unwrap_or_default() == tool_name)
            .map(|index| unpaired_starts.remove(index));
        if event.event_type != "ToolCallCompleted" {
            continue;
        }
        let citation_id = event
            .citation_id
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        if tool_name.is_empty()
            || citation_number(&citation_id).is_none()
            || seen.contains(&citation_id)
        {
            continue;
        }
        seen.push(citation_id.clone());

        let summary = event
            .result_summary
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let raw_arguments = event
            .tool_arguments
            .as_ref()
            .and_then(Value::as_object)
            .or_else(|| {
                started
                    .and_then(|start| start.tool_arguments.as_ref())
                    .and_then(Value::as_object)
            })
            .cloned()
            .unwrap_or_default();
        let started_at = started.map(|start| start.created_at);
        let executed_at = started_at.or(Some(event.created_at));

        let persisted_label = summary
            .get("citationLabel")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let label = if persisted_label.is_empty() {
            let checked = evidence_checked.get_or_insert_with(|| {
                analysis_markdown
                    .map(evidence_checked_labels)
                    .unwrap_or_default()
            });
            checked
                .iter()
                .find(|(id, _)| *id == citation_id)
                .map(|(_, label)| label.trim().to_string())
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| humanize_tool_name(&tool_name))
        } else {
            persisted_label
        };
        let label = clip_label(&label);
        let target = read_persisted_target(summary.get("citationTarget"))
            .or_else(|| derive_citation_target(&tool_name, &raw_arguments));
        let row_count = read_non_negative(summary.get("rowCount"))
            .unwrap_or(0.0)
            .floor();

        let mut item = Map::new();
        item.insert("citationId".to_string(), Value::String(citation_id.clone()));
        item.insert("toolName".to_string(), Value::String(tool_name.clone()));
        item.insert("label".to_string(), Value::String(label.clone()));
        item.insert("rowCount".to_string(), js_number(row_count));
        item.insert(
            "queryArguments".to_string(),
            Value::Object(sanitize_evidence_arguments(&raw_arguments)),
        );
        item.insert(
            "canLoadRows".to_string(),
            Value::Bool(is_rerunnable_evidence_tool(&tool_name)),
        );
        if let Some(duration) = read_non_negative(summary.get("durationInMs")) {
            item.insert("durationInMs".to_string(), js_number(duration));
        }
        if let Some(target) = target {
            item.insert("target".to_string(), target);
        }
        if let Some(executed_at) = executed_at {
            item.insert(
                "executedAt".to_string(),
                Value::String(iso_date(executed_at)),
            );
        }
        records.push(InvestigationToolCall {
            item,
            citation_id,
            tool_name,
            label,
            raw_arguments,
            started_at,
            executed_at,
        });
    }
    records.sort_by_key(|record| citation_number(&record.citation_id).unwrap_or(0));
    records
}

/// The evidence of a report (`buildInvestigationEvidence`).
pub fn build_investigation_evidence(
    events: &[InvestigationEvent],
    analysis_markdown: &str,
) -> Vec<Value> {
    collect_investigation_tool_calls(events, Some(analysis_markdown))
        .into_iter()
        .map(|record| Value::Object(record.item))
        .collect()
}

/// Whether a completed run's report may still be on its way (`isAnalysisPendingForRun`): it
/// completed less than ten minutes ago, has no report, and its latest attempt has not ended.
pub fn is_analysis_pending(
    status: &str,
    completed_at: Option<DateTime<Utc>>,
    events: &[InvestigationEvent],
    has_analysis: bool,
    now: DateTime<Utc>,
) -> bool {
    let Some(completed_at) = completed_at else {
        return false;
    };
    if status != "Completed" || has_analysis {
        return false;
    }
    if latest_attempt_events(events)
        .iter()
        .any(|event| event.event_type == "RunCompleted" || event.event_type == "RunFailed")
    {
        return false;
    }
    let since = (now - completed_at).num_milliseconds();
    (-ANALYSIS_COMPLETION_CLOCK_SKEW_MS..ANALYSIS_FINALIZATION_TIMEOUT_MS).contains(&since)
}

/// The run statuses of a run that is over (`AIRunStatusHelper.terminalStatuses`).
pub const TERMINAL_RUN_STATUSES: [&str; 5] =
    ["Completed", "NoFixFound", "Error", "Cancelled", "Stale"];

/// Whether a run ended without its answer (`AIRunStatusHelper.didNotFinish`).
pub fn did_not_finish(status: &str) -> bool {
    matches!(status, "Error" | "Stale" | "Cancelled")
}

/// The whole minutes a rule's wait lasts, from when the record was created
/// (`getInvestigationWaitMinutes`): at most a day, 0 for none.
pub fn investigation_wait_minutes(created_at: DateTime<Utc>, wait_until: DateTime<Utc>) -> i64 {
    let millis = (wait_until - created_at).num_milliseconds();
    // `Math.round` of the minutes: halves round up.
    let minutes = (millis + 30_000).div_euclid(60_000);
    if minutes <= 0 {
        0
    } else {
        minutes.min(24 * 60)
    }
}

/// Where a reason why an investigation did not start comes from (`InvestigationNotStartedReason.source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasonSource {
    /// Decided when the record was created, and recorded on it.
    Recorded,
    /// What the project's settings say now.
    CurrentConfiguration,
}

/// What a reason names when it is known (`InvestigationGateDetails`, and the lane's token
/// limit as it was read).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotStartedDetails {
    /// The record's severity.
    pub severity_name: Option<String>,
    /// The minimum severity it did not meet.
    pub minimum_severity_name: Option<String>,
    /// The re-investigation cooldown, in minutes.
    pub cooldown_window_minutes: Option<i64>,
    /// How many rules that investigate were checked.
    pub rules_checked: Option<usize>,
    /// The wait an AI rule made the record keep before this was decided, in minutes.
    pub wait_minutes: Option<i64>,
    /// The lane's daily token limit, and today's use of it.
    pub budget: Option<AutonomousBudgetStatus>,
    /// The number of the alert whose investigation covers this one.
    pub covering_alert_number: Option<String>,
}

impl NotStartedDetails {
    /// The facts the Dashboard words itself, in the reader's language (`getFacts`).
    fn facts(&self) -> Map<String, Value> {
        let mut facts = Map::new();
        for (name, value) in [
            ("severityName", &self.severity_name),
            ("minimumSeverityName", &self.minimum_severity_name),
            ("coveringAlertNumber", &self.covering_alert_number),
        ] {
            if let Some(value) = value.as_deref().filter(|value| !value.trim().is_empty()) {
                facts.insert(name.to_string(), json!(value));
            }
        }
        if let Some(minutes) = self.cooldown_window_minutes.filter(|minutes| *minutes >= 0) {
            facts.insert("cooldownWindowMinutes".to_string(), json!(minutes));
        }
        // A limit below 0 pauses the work as 0 does.
        if let Some(limit) = self
            .budget
            .as_ref()
            .and_then(|budget| budget.limit_in_tokens)
        {
            facts.insert("dailyTokenLimit".to_string(), json!(limit.max(0)));
        }
        facts
    }
}

struct NotStartedCopyContext<'a> {
    kind: &'a str,
    recorded: bool,
    after_wait: Option<i64>,
    wait_duration: String,
    limit_in_tokens: Option<i64>,
    is_paused: bool,
    checked_when: &'static str,
    ai_settings_page: &'static str,
    more_settings: String,
    ai_logs_page: &'static str,
    investigate_switch: String,
    token_limit_name: String,
    at_decision: &'static str,
    when_decided: String,
    when_decided_at_start: String,
    cooldown_window: String,
}

impl NotStartedCopyContext<'_> {
    fn pick(&self, recorded_text: String, current_text: String) -> String {
        if self.recorded {
            recorded_text
        } else {
            current_text
        }
    }
}

fn not_started_copy(
    code: &str,
    ctx: &NotStartedCopyContext<'_>,
    details: &NotStartedDetails,
) -> (String, String, String) {
    let kind = ctx.kind;
    let at_decision = ctx.at_decision;
    let when_decided = &ctx.when_decided;
    let when_decided_at_start = &ctx.when_decided_at_start;
    let ai_settings_page = ctx.ai_settings_page;
    let more_settings = &ctx.more_settings;
    let ai_logs_page = ctx.ai_logs_page;
    let investigate_switch = &ctx.investigate_switch;
    let token_limit_name = &ctx.token_limit_name;
    let wait_duration = &ctx.wait_duration;
    let checked_when = ctx.checked_when;
    let cooldown_window = &ctx.cooldown_window;
    let after_wait = ctx.after_wait;

    match code {
        "ai_disabled" => (
            ctx.pick(
                format!("Project AI was turned off {at_decision}"),
                "Project AI is currently turned off".to_string(),
            ),
            ctx.pick(
                format!("AI was disabled for this project {when_decided}, so its automatic investigation did not start."),
                "AI is currently disabled for this project, so new automatic investigations cannot start.".to_string(),
            ),
            ctx.pick(
                "Review the Enable AI switch under Project Settings → AI → AI Features for new records. Existing records are not automatically retried when AI is enabled.".to_string(),
                "Turn on Enable AI under Project Settings → AI → AI Features to investigate new records. Existing records are not automatically retried.".to_string(),
            ),
        ),
        "automatic_investigation_disabled" => (
            ctx.pick(
                format!("Automatic {kind} investigation was off {at_decision}"),
                format!("Automatic {kind} investigation is currently turned off"),
            ),
            format!(
                "{} Alerts and incidents have separate investigation settings.",
                ctx.pick(
                    format!("Automatic investigation was not enabled for {kind}s {when_decided}."),
                    format!("Automatic investigation is not currently enabled for {kind}s."),
                )
            ),
            ctx.pick(
                format!("Review the {investigate_switch} switch under {ai_settings_page} for new {kind}s. Turning it on later does not automatically retry this {kind}."),
                format!("Turn on {investigate_switch} under {ai_settings_page} for new {kind}s. Existing records are not automatically retried."),
            ),
        ),
        "provider_missing" => (
            ctx.pick(
                format!("No LLM provider was available {at_decision}"),
                "No LLM provider is currently available".to_string(),
            ),
            ctx.pick(
                format!("Automatic investigation was enabled {when_decided}, but the project had no LLM provider OneUptime AI could use to run it."),
                "Automatic investigation is currently enabled, but this project has no LLM provider OneUptime AI can use to run new investigations.".to_string(),
            ),
            ctx.pick(
                "Review the project's LLM providers under Project Settings → AI → LLM Providers for new investigations. Setting one up later does not automatically retry existing records.".to_string(),
                "Set up an LLM provider for the project under Project Settings → AI → LLM Providers. New eligible records can then be investigated; existing records are not automatically retried.".to_string(),
            ),
        ),
        "insufficient_ai_balance" => (
            ctx.pick(
                format!("The project was out of AI credits {at_decision}"),
                "The project is currently out of AI credits".to_string(),
            ),
            ctx.pick(
                format!("This project had no AI credits left {when_decided}, so its automatic investigation did not start."),
                "This project is currently out of AI credits, so new automatic investigations cannot start.".to_string(),
            ),
            ctx.pick(
                format!("Review AI credits under Project Settings → AI → AI Credits. Adding credits later does not retry this {kind}."),
                format!("New {kind}s can be investigated once AI credits are added under Project Settings → AI → AI Credits. Existing records are not automatically retried."),
            ),
        ),
        "project_daily_limit_reached" => (
            ctx.pick(
                format!("The project's daily AI limit had been reached {at_decision}"),
                "The project's daily AI limit is currently reached".to_string(),
            ),
            ctx.pick(
                format!("This project had reached one of its own daily AI limits {when_decided}, so its automatic investigation did not start."),
                "This project has reached one of its own daily AI limits today, so new automatic investigations cannot start.".to_string(),
            ),
            ctx.pick(
                format!("OneUptime AI investigates this {kind} after the limit resets at midnight UTC, if it is still open then, or as soon as the limit is raised or removed under Project Settings → AI → AI Features → More settings."),
                "Raise or remove the limit under Project Settings → AI → AI Features → More settings, or wait for midnight UTC, when usage resets. Existing records are not automatically retried.".to_string(),
            ),
        ),
        "severity_below_threshold" => (
            ctx.pick(
                format!("Severity was below the minimum for AI investigation {at_decision}"),
                "Severity is currently below the minimum for AI investigation".to_string(),
            ),
            format!(
                "{}{} severity {} the minimum severity for AI investigation{}.",
                ctx.pick(format!("{when_decided_at_start}, its"), format!("This {kind}'s")),
                details
                    .severity_name
                    .as_ref()
                    .map(|name| format!(" {name}"))
                    .unwrap_or_default(),
                ctx.pick("did not meet".to_string(), "does not meet".to_string()),
                details
                    .minimum_severity_name
                    .as_ref()
                    .map(|name| format!(" ({name})"))
                    .unwrap_or_default(),
            ),
            format!("Review the minimum severity for AI investigation under {more_settings}. Changes apply to new records and do not retry this record."),
        ),
        "monitor_cooldown" => (
            ctx.pick(
                "Skipped during the re-investigation cooldown".to_string(),
                "A monitor is currently within its re-investigation cooldown".to_string(),
            ),
            ctx.pick(
                format!("Another {kind} investigation was already queued or started for an affected monitor within the {cooldown_window} re-investigation cooldown. This repeat {kind} did not start another investigation."),
                format!("An investigation for an affected monitor was queued or started within the current {cooldown_window} re-investigation cooldown, which prevents another automatic {kind} investigation right now."),
            ),
            format!("Review recent investigations for the affected monitor, or shorten or clear the re-investigation cooldown under {more_settings} for new records. An earlier run may still be queued, running, or may have failed."),
        ),
        "no_investigation_rule_matched" => (
            ctx.pick(
                format!("This {kind} was outside the AI rules that investigate {at_decision}"),
                format!("This {kind} is currently outside the AI rules that investigate"),
            ),
            match (after_wait, details.rules_checked) {
                (Some(_), checked) => format!(
                    "An AI rule made OneUptime AI wait{wait_duration} before investigating this {kind}, and when the wait ended it matched none of {} any more: the {kind} or the rules had changed. Only the {kind}s that match one are investigated automatically.",
                    match checked.filter(|checked| *checked > 0) {
                        Some(1) => "the 1 AI rule that investigates".to_string(),
                        Some(checked) => format!("the {checked} AI rules that investigate"),
                        None => "the AI rules that investigate".to_string(),
                    }
                ),
                (None, checked) => format!(
                    "{} {} none of {}. Only the {kind}s that match one are investigated automatically.",
                    ctx.pick(
                        format!("When this {kind} was created, AI rules that investigate were set up for {kind}s, and it"),
                        format!("AI rules that investigate are set up for {kind}s, and this {kind}"),
                    ),
                    ctx.pick("matched".to_string(), "matches".to_string()),
                    match checked.filter(|checked| *checked > 0) {
                        Some(1) => "the 1 rule".to_string(),
                        Some(checked) => format!("the {checked} rules"),
                        None => "them".to_string(),
                    }
                ),
            },
            ctx.pick(
                format!("Review the AI rules under {more_settings}. Changing them does not retry this {kind}; to look into it anyway, ask OneUptime AI below."),
                format!("Review the AI rules under {more_settings}. Existing records are not automatically retried."),
            ),
        ),
        "created_resolved" => (
            format!("This {kind} was created already resolved"),
            "It was already resolved when it was created, so OneUptime AI did not investigate it automatically.".to_string(),
            "To look into it anyway, ask OneUptime AI below.".to_string(),
        ),
        "resolved_before_investigation" => (
            "Resolved before the investigation started".to_string(),
            format!("An AI rule made OneUptime AI wait{wait_duration} to see whether this {kind} would still be open. It was resolved first, so it was not investigated."),
            format!("To look into it anyway, ask OneUptime AI below. The wait is set on the AI rules under {more_settings}."),
        ),
        "covered_by_investigation" => (
            format!("Covered by the investigation of another {kind}"),
            format!(
                "When this {kind} was created, OneUptime AI was already investigating {} of the same monitor and criteria, or of the same episode. This {kind} joined that investigation instead of starting its own, and its report is posted on this {kind}'s timeline too.",
                match &details.covering_alert_number {
                    Some(number) => format!("{kind} {number}"),
                    None => format!("another {kind}"),
                }
            ),
            format!("To look into this {kind} on its own, ask OneUptime AI below."),
        ),
        "daily_budget_exhausted" if ctx.is_paused => (
            ctx.pick(
                "Automatic investigation was paused by its token limit".to_string(),
                "Automatic investigation is currently paused by its token limit".to_string(),
            ),
            ctx.pick(
                format!("The {token_limit_name} was set to 0 when checked {checked_when}, which pauses automatic AI work for {kind}s. No investigation was queued."),
                format!("The {token_limit_name} is set to 0, which pauses automatic AI work for {kind}s, so new investigations cannot start."),
            ),
            format!("Raise the {token_limit_name} above 0 under {more_settings}, or clear it. Records skipped meanwhile are not automatically retried."),
        ),
        "daily_budget_exhausted" => (
            ctx.pick(
                "The daily AI token limit had been reached".to_string(),
                "The daily AI token limit is currently reached".to_string(),
            ),
            match (&details.budget, ctx.limit_in_tokens) {
                (Some(budget), Some(limit)) => format!(
                    "AI work for {kind}s {} {} tokens of its {token_limit_name} of {} {}",
                    ctx.pick("had used".to_string(), "has used".to_string()),
                    to_en_us(budget.used_tokens_today),
                    to_en_us(limit.unsigned_abs()),
                    ctx.pick(
                        format!("when checked {checked_when}. No investigation was queued."),
                        "today. The current limit does not permit a new investigation.".to_string(),
                    ),
                ),
                _ => format!(
                    "The {token_limit_name} {}",
                    ctx.pick(
                        format!(
                            "had been reached when this record{}, so no investigation was queued.",
                            if after_wait.is_some() { "'s wait ended" } else { " was created" }
                        ),
                        "is currently reached, so new investigations cannot start.".to_string(),
                    )
                ),
            },
            format!("Review the {token_limit_name} under {more_settings}. Usage resets at midnight UTC; skipped records are not automatically retried after the reset."),
        ),
        "budget_check_failed" => (
            ctx.pick(
                "The daily AI token limit could not be checked".to_string(),
                "The daily AI token limit cannot currently be checked".to_string(),
            ),
            ctx.pick(
                "The system could not check the daily AI token limit, so it did not queue an investigation that might go over it.".to_string(),
                "The daily AI token limit cannot currently be checked, so eligibility for a new investigation cannot be confirmed.".to_string(),
            ),
            "Ask a Project Admin to check service health and AI settings. This record was not queued for automatic retry.".to_string(),
        ),
        "enqueue_failed" => (
            ctx.pick(
                "The investigation could not be queued".to_string(),
                "Investigation queue availability could not be verified".to_string(),
            ),
            ctx.pick(
                "The system could not save an investigation to the queue, so no investigation started for this record.".to_string(),
                "The service could not confirm whether a new investigation can currently be saved to the queue.".to_string(),
            ),
            "Ask a Project Admin to check service health and server logs. This record was not queued for automatic retry.".to_string(),
        ),
        "no_run_recorded" => (
            "No investigation was recorded".to_string(),
            format!("This {kind} passes the current automatic investigation checks, but no investigation or original skip decision was found. Settings may have changed since it was created, or automatic investigation may not have started when this record was created."),
            format!("Automatic investigations are triggered when a record is created, so enabling investigation later under {ai_settings_page} does not backfill existing records. Check the AI Logs under {ai_logs_page} and service health if new eligible records are also missing investigations."),
        ),
        // `eligibility_check_failed`, and a code this server does not know.
        _ => (
            ctx.pick(
                "Investigation eligibility could not be verified".to_string(),
                "Current investigation eligibility cannot be verified".to_string(),
            ),
            ctx.pick(
                "The system could not complete the checks required to start an automatic investigation.".to_string(),
                "The current checks required to start an automatic investigation could not be completed.".to_string(),
            ),
            "Ask a Project Admin to check service health and AI settings. No automatic retry is scheduled for this record.".to_string(),
        ),
    }
}

/// Why an investigation did not start, as the card is sent it
/// (`InvestigationEligibility.buildReason`).
pub fn not_started_reason(
    code: &str,
    kind: &str,
    source: ReasonSource,
    evaluated_at: DateTime<Utc>,
    details: &NotStartedDetails,
) -> Value {
    let recorded = source == ReasonSource::Recorded;
    let wait_minutes = details.wait_minutes.filter(|minutes| *minutes > 0);
    let after_wait = wait_minutes.filter(|_| recorded);
    // " 10 minutes", " 1 minute", or nothing without a wait.
    let wait_duration = match wait_minutes {
        Some(1) => " 1 minute".to_string(),
        Some(minutes) => format!(" {minutes} minutes"),
        None => String::new(),
    };
    let limit_in_tokens = details
        .budget
        .as_ref()
        .and_then(|budget| budget.limit_in_tokens);
    // A limit of 0 or below pauses the work.
    let is_paused = limit_in_tokens.is_some_and(|limit| limit <= 0);
    let checked_when = match after_wait {
        Some(_) => "as its wait ended",
        None => "at creation",
    };
    let ai_settings_page = if kind == "alert" {
        "Alerts → AI → Settings"
    } else {
        "Incidents → AI → Settings"
    };
    let more_settings = format!("{ai_settings_page} → More settings");
    let ai_logs_page = if kind == "alert" {
        "Alerts → AI → Activity"
    } else {
        "Incidents → AI → Activity"
    };
    let investigate_switch = format!("Investigate new {kind}s");
    let token_limit_name = format!(
        "Daily {} AI Token Limit",
        if kind == "alert" { "Alert" } else { "Incident" }
    );
    let (at_decision, when_decided) = match after_wait {
        Some(minutes) => (
            "when the wait ended",
            format!("when this {kind}'s {minutes}-minute wait ended"),
        ),
        None => ("at creation", format!("when this {kind} was created")),
    };
    let when_decided_at_start = format!("W{}", when_decided.trim_start_matches('w'));
    let cooldown_window = match details.cooldown_window_minutes {
        Some(minutes) => format!("{minutes}-minute"),
        None => "configured".to_string(),
    };
    let ctx = NotStartedCopyContext {
        kind,
        recorded,
        after_wait,
        wait_duration,
        limit_in_tokens,
        is_paused,
        checked_when,
        ai_settings_page,
        more_settings,
        ai_logs_page,
        investigate_switch,
        token_limit_name,
        at_decision,
        when_decided,
        when_decided_at_start,
        cooldown_window,
    };
    let (title, description, next_step) = not_started_copy(code, &ctx, details);
    let description = if recorded {
        description
    } else {
        format!("{description} These are the current conditions; the original decision was not recorded, so they do not confirm why this record was skipped at creation.")
    };
    let mut reason = json!({
        "code": code,
        "title": title,
        "description": description,
        "nextStep": next_step,
        "source": if recorded { "recorded" } else { "current_configuration" },
        "evaluatedAt": iso_date(evaluated_at),
    });
    let facts = details.facts();
    if let Value::Object(map) = &mut reason {
        if let Some(minutes) = after_wait {
            map.insert("decidedAfterWaitMinutes".to_string(), json!(minutes));
        }
        if !facts.is_empty() {
            map.insert("facts".to_string(), Value::Object(facts));
        }
    }
    reason
}

/// What the card says when the decision cannot be read and the current checks were not all
/// made (Node's fallback of `getNotStartedReason`).
pub fn unknown_not_started_reason(kind: &str, evaluated_at: DateTime<Utc>) -> Value {
    let mut reason = not_started_reason(
        "eligibility_check_failed",
        kind,
        ReasonSource::Recorded,
        evaluated_at,
        &NotStartedDetails::default(),
    );
    if let Value::Object(map) = &mut reason {
        map.insert(
            "description".to_string(),
            Value::String(
                "No investigation was found. The original decision or current eligibility checks could not be loaded.".to_string(),
            ),
        );
        map.insert("source".to_string(), Value::String("unknown".to_string()));
    }
    reason
}

/// A decision this server recorded before it recorded Node's shape (`{ code, reason, at }`),
/// as the card reads a decision: Node's sentences for its code, its own reason as what
/// happened. A Node-shaped decision is sent as it is.
pub fn recorded_decision_for_card(decision: &Value, kind: &str) -> Option<Value> {
    let map = decision.as_object()?;
    if map.contains_key("title") && map.contains_key("nextStep") {
        return Some(decision.clone());
    }
    let code = map.get("code").and_then(Value::as_str)?;
    // Recorded by this server under another name before it used Node's.
    let code = if code == "not_matched_by_investigation_rule" {
        "no_investigation_rule_matched"
    } else {
        code
    };
    let at = map
        .get("at")
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map_or_else(Utc::now, |at| at.with_timezone(&Utc));
    Some(not_started_reason(
        code,
        kind,
        ReasonSource::Recorded,
        at,
        &NotStartedDetails::default(),
    ))
}

/// One tool call a run cites in its report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportCitation {
    /// `C1`….
    pub id: String,
    /// The tool.
    pub tool_name: String,
    /// What it read.
    pub label: String,
    /// How many rows it read; of a command that ran, whether it succeeded: 1, or 0.
    pub row_count: u64,
}

impl ReportCitation {
    /// What the call came to, in its own terms (`describeClusterCitationOutcome`): the dashboard
    /// reads these back beside the counts of the report's last line (`InvestigationReport.ts`).
    fn outcome(&self) -> String {
        let rows = self.row_count;
        match self.tool_name.as_str() {
            RUN_KUBECTL_TOOL_NAME | RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME if rows > 0 => {
                "succeeded".to_string()
            }
            RUN_KUBECTL_TOOL_NAME => "kubectl returned an error".to_string(),
            RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME => "command returned an error".to_string(),
            LIST_COMMAND_TARGETS_TOOL_NAME => format!("{rows} resource(s)"),
            _ => format!("{rows} row(s)"),
        }
    }
}

/// How many calls of a run asked for something on its infrastructure, whatever came of them: no
/// queries of its telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct InfrastructureCalls {
    /// On the Kubernetes clusters.
    pub clusters: u64,
    /// On anything else.
    pub others: u64,
    /// For what commands may look at, of either kind.
    pub lists: u64,
}

impl InfrastructureCalls {
    /// Counts a call of `tool_name`, when it is one of them.
    pub(crate) fn count(&mut self, tool_name: &str) {
        match tool_name {
            RUN_KUBECTL_TOOL_NAME => self.clusters += 1,
            RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME => self.others += 1,
            LIST_COMMAND_TARGETS_TOOL_NAME => self.lists += 1,
            _ => {}
        }
    }
}

/// The tool that runs kubectl on a cluster (`RUN_KUBECTL_TOOL_NAME`).
const RUN_KUBECTL_TOOL_NAME: &str = "run_kubectl";
/// The tool that runs a command on infrastructure (`RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME`).
const RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME: &str = "run_infrastructure_command";
/// The tool that names what those two may look at.
const LIST_COMMAND_TARGETS_TOOL_NAME: &str = "list_command_targets";

/// The report a run posts to its incident or alert (`buildBrandedMarkdown`): the heading,
/// the model's analysis with nothing in it acting on its own, the note of a limit that
/// stopped the run, the evidence it checked and how it was investigated, with
/// `tool_call_count` calls in all, `on_infrastructure` among them.
pub fn build_branded_report(
    analysis: &str,
    stop_note_markdown: Option<&str>,
    citations: &[ReportCitation],
    tool_call_count: u64,
    on_infrastructure: InfrastructureCalls,
    model_name: Option<&str>,
) -> String {
    build_report(
        AI_ROOT_CAUSE_REPORT_HEADING,
        None,
        analysis,
        stop_note_markdown,
        citations,
        tool_call_count,
        on_infrastructure,
        model_name,
    )
}

/// [`build_branded_report`] of a run that is no root cause analysis: under a `heading` of its
/// own, with the Markdown `lead` OneUptime writes between that and the analysis, when it has one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_report(
    heading: &str,
    lead: Option<&str>,
    analysis: &str,
    stop_note_markdown: Option<&str>,
    citations: &[ReportCitation],
    tool_call_count: u64,
    on_infrastructure: InfrastructureCalls,
    model_name: Option<&str>,
) -> String {
    let mut markdown = format!("## 🧠 AI — {heading}");
    if let Some(lead) = lead.filter(|lead| !lead.trim().is_empty()) {
        markdown.push_str("\n\n");
        markdown.push_str(lead);
    }
    if !analysis.trim().is_empty() {
        markdown.push_str("\n\n");
        markdown.push_str(FeedMarkdown::ai_written(analysis).as_str());
    }
    if let Some(stop_note) = stop_note_markdown.filter(|note| !note.trim().is_empty()) {
        markdown.push_str("\n\n");
        markdown.push_str(stop_note);
    }
    if !citations.is_empty() {
        markdown.push_str("\n\n**Evidence checked**");
        for citation in citations.iter().take(15) {
            markdown.push_str(&format!(
                "\n- **[{}]** {} — {}",
                citation.id,
                FeedMarkdown::text_with_code(&citation.label),
                citation.outcome()
            ));
        }
    }
    let kubectl = citations
        .iter()
        .filter(|citation| citation.tool_name == RUN_KUBECTL_TOOL_NAME)
        .count() as u64;
    let infrastructure = citations
        .iter()
        .filter(|citation| citation.tool_name == RUN_INFRASTRUCTURE_COMMAND_TOOL_NAME)
        .count() as u64;
    // Only commands that ran are cited, so only they are "run"; no call for one is a query.
    let InfrastructureCalls {
        clusters,
        others,
        lists,
    } = on_infrastructure;
    let telemetry = tool_call_count.saturating_sub(clusters + others + lists);
    let mut counts: Vec<String> = Vec::new();
    if telemetry > 0 || clusters + others + lists == 0 {
        counts.push(format!(
            "{telemetry} quer{} run across your own telemetry",
            if telemetry == 1 { "y" } else { "ies" }
        ));
    }
    if kubectl > 0 {
        counts.push(format!(
            "{kubectl} kubectl {} run on your Kubernetes clusters",
            if kubectl == 1 { "command" } else { "commands" }
        ));
    }
    if infrastructure > 0 {
        counts.push(format!(
            "{infrastructure} infrastructure {} run on your infrastructure",
            if infrastructure == 1 {
                "command"
            } else {
                "commands"
            }
        ));
    }
    if counts.is_empty() {
        counts.push(
            match (clusters, others, lists) {
                (_, 0, 0) => "no telemetry queries or kubectl commands run",
                (0, _, 0) => "no telemetry queries or infrastructure commands run",
                _ => "no telemetry queries, kubectl commands or infrastructure commands run",
            }
            .to_string(),
        );
    }
    if counts.len() > 2 {
        let last = counts.pop().unwrap_or_default();
        counts = vec![counts.join(", "), last];
    }
    let model = model_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| format!(" using {name}"))
        .unwrap_or_default();
    markdown.push_str(&format!(
        "\n\n---\n*Investigated automatically by OneUptime AI — read-only, {}{model}. This is an AI-generated first pass; verify before acting.*",
        counts.join(" and ")
    ));
    markdown
}

/// A report [`build_branded_report`] built, with a line of OneUptime's own under its heading.
pub(crate) fn with_lead(report: &str, lead: &MarkdownText) -> String {
    let lead = lead.as_str();
    match report.split_once("\n\n") {
        Some((heading, analysis)) => format!("{heading}\n\n{lead}\n\n{analysis}"),
        None => format!("{lead}\n\n{report}"),
    }
}

/// What the model wrote of a report [`build_branded_report`] built: without its heading, why it
/// checked an incident again, the evidence checked and its last line
/// (`parseInvestigationReport(...).bodyMarkdown`). A text without the heading is returned as it
/// is.
pub(crate) fn analysis_of(report: &str) -> &str {
    let body = match report.trim_start().split_once('\n') {
        Some((heading, body))
            if HEADING_OPENINGS
                .iter()
                .any(|opening| heading.starts_with(opening)) =>
        {
            body
        }
        _ => return report,
    };
    let body = match body.trim_start().split_once("\n\n") {
        Some((lead, analysis))
            if lead.starts_with(CHECKED_AGAIN) && utf16_len(lead) <= MAX_FOLLOW_UP_LEAD_LENGTH =>
        {
            analysis
        }
        _ => body,
    };
    let body = body
        .rfind("\n\n---\n*Investigated automatically by OneUptime AI")
        .map_or(body, |end| &body[..end]);
    // The list itself, not a heading of the model's with the same words.
    let is_list = |at: &usize| {
        let mut lines = body[*at..].trim_start().lines().skip(1);
        lines.all(|line| line.starts_with("- **[C"))
    };
    body.rfind("\n\n**Evidence checked**\n")
        .filter(is_list)
        .map_or(body, |end| &body[..end])
        .trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_is_run_again_at_the_time_it_was_investigated() {
        let at = DateTime::parse_from_rfc3339("2026-12-01T10:00:00Z")
            .map(|at| at.with_timezone(&Utc))
            .ok();
        let mut given = Map::new();
        given.insert("metricName".to_string(), json!("cpu"));
        let (args, pinned) =
            pin_evidence_arguments_to_investigation_time("baseline_anomaly", &given, at);
        assert!(pinned);
        assert_eq!(args.get("atTime"), Some(&json!("2026-12-01T10:00:00.000Z")));
        assert_eq!(args.get("endTime"), None);

        given.insert("endTime".to_string(), json!("2026-11-30T00:00:00Z"));
        let (args, pinned) =
            pin_evidence_arguments_to_investigation_time("query_rum_web_vitals", &given, at);
        assert!(pinned);
        assert_eq!(args.get("endTime"), Some(&json!("2026-11-30T00:00:00Z")));

        let (args, pinned) =
            pin_evidence_arguments_to_investigation_time("query_monitors", &Map::new(), at);
        assert!(!pinned);
        assert!(args.is_empty());
        let (_, pinned) =
            pin_evidence_arguments_to_investigation_time("baseline_anomaly", &Map::new(), None);
        assert!(!pinned);
    }

    fn event(sequence: i32, event_type: &str, tool: Option<&str>) -> InvestigationEvent {
        InvestigationEvent {
            id: Uuid::new_v4(),
            sequence,
            event_type: event_type.to_string(),
            tool_name: tool.map(ToString::to_string),
            result_summary: None,
            created_at: Utc::now(),
            citation_id: None,
            tool_arguments: None,
        }
    }

    #[test]
    fn tool_names_read_as_node_words_them() {
        assert_eq!(humanize_tool_name("query_metrics"), "Metrics query");
        assert_eq!(humanize_tool_name("get_trace"), "Trace lookup");
        assert_eq!(humanize_tool_name("search_logs"), "Logs search");
        assert_eq!(humanize_tool_name("query_slos"), "SLOs query");
        assert_eq!(
            humanize_tool_name("get_on_call_status"),
            "On-call status lookup"
        );
        assert_eq!(
            humanize_tool_name("get_ai_investigation"),
            "AI investigation lookup"
        );
        assert_eq!(humanize_tool_name(""), "Query");
        assert_eq!(humanize_tool_name("baseline_anomaly"), "Baseline anomaly");
    }

    #[test]
    fn only_c1_to_c999_are_citations() {
        assert_eq!(citation_number("C1"), Some(1));
        assert_eq!(citation_number("C999"), Some(999));
        assert_eq!(citation_number("C1000"), None);
        assert_eq!(citation_number("c1"), None);
        assert_eq!(citation_number("C"), None);
        assert_eq!(citation_number("C1a"), None);
    }

    #[test]
    fn arguments_are_sanitized_as_node_sanitizes_them() {
        let mut args = Map::new();
        args.insert("query".to_string(), json!("x".repeat(400)));
        args.insert("__proto__".to_string(), json!("bad"));
        args.insert("nested".to_string(), json!({ "a": 1 }));
        args.insert("list".to_string(), json!([1, "a", {"b": 2}, null]));
        args.insert("onlyObjects".to_string(), json!([{"a": 1}]));
        args.insert("flag".to_string(), json!(true));
        args.insert("none".to_string(), Value::Null);
        let sanitized = sanitize_evidence_arguments(&args);
        assert_eq!(
            sanitized.get("query").and_then(Value::as_str).map(str::len),
            Some(300)
        );
        assert!(!sanitized.contains_key("__proto__"));
        assert!(!sanitized.contains_key("nested"));
        assert!(!sanitized.contains_key("onlyObjects"));
        assert!(!sanitized.contains_key("none"));
        assert_eq!(sanitized.get("list"), Some(&json!([1, "a"])));
        assert_eq!(sanitized.get("flag"), Some(&json!(true)));
    }

    #[test]
    fn evidence_is_the_cited_calls_of_the_latest_attempt() {
        let mut old = event(1, "ToolCallCompleted", Some("query_metrics"));
        old.citation_id = Some("C1".to_string());
        let mut start = event(3, "ToolCallStarted", Some("query_incidents"));
        let incident = Uuid::new_v4().to_string();
        start.tool_arguments = Some(json!({ "incidentId": incident }));
        let mut done = event(4, "ToolCallCompleted", Some("query_incidents"));
        done.citation_id = Some("C2".to_string());
        done.result_summary = Some(json!({ "rowCount": 3, "durationInMs": 12 }));
        let mut first = event(5, "ToolCallCompleted", Some("search_logs"));
        first.citation_id = Some("C1".to_string());
        first.result_summary =
            Some(json!({ "rowCount": 2.7, "citationLabel": "Errors in checkout" }));
        let mut duplicate = event(6, "ToolCallCompleted", Some("search_logs"));
        duplicate.citation_id = Some("C1".to_string());
        let events = vec![
            event(0, "RunStarted", None),
            old,
            event(2, "RunStarted", None),
            start,
            done,
            first,
            duplicate,
        ];
        let evidence = build_investigation_evidence(&events, "");
        assert_eq!(evidence.len(), 2);
        assert_eq!(evidence[0]["citationId"], json!("C1"));
        assert_eq!(evidence[0]["label"], json!("Errors in checkout"));
        assert_eq!(evidence[0]["rowCount"], json!(2));
        assert_eq!(evidence[0]["target"], json!({ "type": "Logs" }));
        assert_eq!(evidence[0]["canLoadRows"], json!(true));
        assert_eq!(evidence[1]["citationId"], json!("C2"));
        assert_eq!(evidence[1]["label"], json!("Incidents query"));
        assert_eq!(evidence[1]["durationInMs"], json!(12));
        assert_eq!(
            evidence[1]["target"],
            json!({ "type": "IncidentView", "params": { "incidentId": incident } })
        );
        assert_eq!(
            evidence[1]["queryArguments"],
            json!({ "incidentId": incident })
        );
    }

    #[test]
    fn a_legacy_label_is_read_from_the_reports_evidence_checked_list() {
        let mut done = event(1, "ToolCallCompleted", Some("query_metrics"));
        done.citation_id = Some("C1".to_string());
        let report = "## 🧠 AI — Automated Root Cause Analysis\n\nCause.\n\n**Evidence checked**\n- **[C1]** p95 latency of checkout — 4 row(s)\n\n---\n*footer*";
        let evidence = build_investigation_evidence(&[done], report);
        assert_eq!(evidence[0]["label"], json!("p95 latency of checkout"));
    }

    #[test]
    fn a_report_is_pending_only_for_ten_minutes_after_completion() {
        let now = Utc::now();
        let completed = Some(now - chrono::Duration::minutes(2));
        assert!(is_analysis_pending("Completed", completed, &[], false, now));
        assert!(!is_analysis_pending("Completed", completed, &[], true, now));
        assert!(!is_analysis_pending("Running", completed, &[], false, now));
        assert!(!is_analysis_pending(
            "Completed",
            Some(now - chrono::Duration::minutes(11)),
            &[],
            false,
            now
        ));
        let ended = vec![event(0, "RunStarted", None), event(1, "RunCompleted", None)];
        assert!(!is_analysis_pending(
            "Completed",
            completed,
            &ended,
            false,
            now
        ));
        let retried = vec![event(0, "RunFailed", None), event(1, "RunStarted", None)];
        assert!(is_analysis_pending(
            "Completed",
            completed,
            &retried,
            false,
            now
        ));
    }

    #[test]
    fn a_wait_is_whole_minutes_from_creation() {
        let created = Utc::now();
        assert_eq!(
            investigation_wait_minutes(created, created + chrono::Duration::seconds(10 * 60 + 29)),
            10
        );
        assert_eq!(
            investigation_wait_minutes(created, created + chrono::Duration::seconds(10 * 60 + 30)),
            11
        );
        assert_eq!(investigation_wait_minutes(created, created), 0);
        assert_eq!(
            investigation_wait_minutes(created, created + chrono::Duration::days(3)),
            24 * 60
        );
    }

    #[test]
    fn a_decision_recorded_in_this_servers_old_shape_reads_as_nodes() -> Result<(), String> {
        let old = json!({
            "code": "not_matched_by_investigation_rule",
            "reason": "Did not match any enabled AI investigation rule.",
            "at": "2026-12-01T10:00:00+00:00",
        });
        let reason = recorded_decision_for_card(&old, "incident").ok_or("no reason")?;
        assert_eq!(reason["code"], json!("no_investigation_rule_matched"));
        assert_eq!(reason["source"], json!("recorded"));
        assert_eq!(reason["evaluatedAt"], json!("2026-12-01T10:00:00.000Z"));
        for key in ["title", "description", "nextStep"] {
            assert!(reason[key].as_str().is_some_and(|text| !text.is_empty()));
        }
        let node = json!({ "code": "ai_disabled", "title": "t", "description": "d", "nextStep": "n", "source": "recorded", "evaluatedAt": "2026-12-01T10:00:00.000Z" });
        assert_eq!(recorded_decision_for_card(&node, "alert"), Some(node));
        Ok(())
    }

    #[test]
    fn the_report_carries_the_heading_evidence_and_footer() {
        let report = build_branded_report(
            "The pool was exhausted.",
            Some("_Stopped after 1 tool call._"),
            &[ReportCitation {
                id: "C1".to_string(),
                tool_name: "query_metrics".to_string(),
                label: "Metrics query".to_string(),
                row_count: 4,
            }],
            1,
            InfrastructureCalls::default(),
            Some("gpt-4o-mini"),
        );
        assert!(report
            .starts_with("## 🧠 AI — Automated Root Cause Analysis\n\nThe pool was exhausted."));
        assert!(report.contains(AI_ROOT_CAUSE_HEADING));
        assert!(report.contains("\n\n_Stopped after 1 tool call._"));
        assert!(report.contains("**Evidence checked**\n- **[C1]** Metrics query — 4 row(s)"));
        assert!(report.ends_with("*Investigated automatically by OneUptime AI — read-only, 1 query run across your own telemetry using gpt-4o-mini. This is an AI-generated first pass; verify before acting.*"));
    }
}

#[cfg(test)]
#[path = "investigation_report_tests.rs"]
mod investigation_report_tests;
