//! Telemetry Data Scanner (Node's `TelemetryDataScanner.ts`, `DataSecurityTelemetryScanRule.ts`,
//! and the telemetry scan half of `DataSecurityRunner.ts` at `9d77202ce4e`).
//!
//! Scans each project's ClickHouse logs, traces, exceptions, AI conversations, RUM logs/spans/
//! sessions, and metrics for sensitive data using Data Security's detectors, ensuring one
//! `DataStore` per `(service/RUM app, telemetry kind)`, recording `DataSecurityScan(kind="Telemetry")`
//! and `DataStoreFinding` rows with `sampleRecords`, advancing each service's metric rotation
//! cursor in `DataStore.contentScanState`, marking already-scrubbed findings, and queueing
//! `DataSecurity:EvaluateProject` (and AI re-evaluation on newly created telemetry findings).

mod finalize;
mod sampling;
mod statements;
#[cfg(test)]
mod tests;
mod warnings;

pub use finalize::*;
pub use sampling::*;
pub use statements::*;

use crate::data_security::kinds::kind;
use crate::data_security::rum_session_places::RUM_SESSION_TAGS_PREFIX;
use crate::data_security::telemetry::sample_record::{to_finding_sample_record, SampleRecordInput};
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use chrono::{DateTime, Utc};
use ou_data_classifier::content_fields::{DataStoreLocationKind, FindingSampleRecord};
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::text_scanner::{find_sensitive_values, Scanner, ScannerOptions};
use ou_database_agent::js::{js_trim, utf16_prefix};
use ou_db_ch::{QuerySettings, SettingValue, TimeoutOverflowMode};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

// ============================================================================
// Constants (exact parity with TelemetryDataScanner.ts & DataSecurityTelemetryScanRule.ts)
// ============================================================================

/// Most hours one telemetry scan window may cover (`TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS`).
pub const TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS: i64 = 24;
/// Most owners (services / RUM apps) sampled per signal (`TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL`).
pub const TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL: usize = 200;
/// Most records sampled per owner (`TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER`).
pub const TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER: usize = 1_000;
/// Most records read in one ClickHouse statement (`TELEMETRY_SCAN_MAX_RECORDS_PER_READ`).
pub const TELEMETRY_SCAN_MAX_RECORDS_PER_READ: usize = 5_000;
/// Most AI conversation spans read in one statement (`TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ`).
pub const TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ: usize = 500;
/// Most UTF-8 characters of a log body / exception text (`TELEMETRY_SCAN_MAX_TEXT_LENGTH`).
pub const TELEMETRY_SCAN_MAX_TEXT_LENGTH: usize = 8_192;
/// Most UTF-8 characters of an attribute value (`TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH`).
pub const TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH: usize = 4_096;
/// Most UTF-8 characters of an AI conversation attribute (`TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH`).
pub const TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH: usize = 16_384;
/// Most attributes read per record (`TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD`).
pub const TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD: usize = 128;
/// Most attributes read per AI conversation span (`TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD`).
pub const TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD: usize = 64;
/// Most UTF-8 characters of an attribute key (`TELEMETRY_SCAN_MAX_KEY_LENGTH`).
pub const TELEMETRY_SCAN_MAX_KEY_LENGTH: usize = 256;
/// Most events read per span (`TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN`).
pub const TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN: usize = 16;
/// Most attributes read per span event (`TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT`).
pub const TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT: usize = 32;
/// Most UTF-8 characters of a span event name (`TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH`).
pub const TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH: usize = 128;
/// Most distinct locations classified per telemetry store (`TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE`).
pub const TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE: usize = 500;
/// Base share of metrics read per service per hour (`TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER`).
pub const TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER: usize = 10;
/// Total metrics read per scan across all services (`TELEMETRY_SCAN_MAX_METRICS_PER_READ`).
pub const TELEMETRY_SCAN_MAX_METRICS_PER_READ: usize = 100;
/// Most metrics listed per service (`TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER`).
pub const TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER: usize = 1_000;
/// Most metrics listed across the project (`TELEMETRY_SCAN_MAX_METRICS_LISTED`).
pub const TELEMETRY_SCAN_MAX_METRICS_LISTED: usize = 20_000;
/// Window in which a metric is considered newly written (`TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS`).
pub const TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS: i64 = 2;
/// Rollup lookback for detecting newly written metrics (`TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS`).
pub const TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS: i64 = 24;
/// Most series sampled per metric (`TELEMETRY_SCAN_MAX_SERIES_PER_METRIC`).
pub const TELEMETRY_SCAN_MAX_SERIES_PER_METRIC: usize = 100;
/// Threshold above which a metric is read with bounded `UNION ALL` branches (`TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS`).
pub const TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS: u64 = 16_384;
/// Metrics per normal ClickHouse batch (`TELEMETRY_SCAN_METRICS_PER_STATEMENT`).
pub const TELEMETRY_SCAN_METRICS_PER_STATEMENT: usize = 100;
/// Large metrics per ClickHouse batch (`TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT`).
pub const TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT: usize = 20;
/// Maximum metric name length (`TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH`).
pub const TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH: usize = 1_024;
/// ClickHouse query execution timeout (`TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS`).
pub const TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS: u32 = 30;
/// ClickHouse max result bytes (`TELEMETRY_SCAN_MAX_RESULT_BYTES`).
pub const TELEMETRY_SCAN_MAX_RESULT_BYTES: u64 = 128 * 1024 * 1024;
/// Key under `DataStore.contentScanState` storing the metric rotation ring position.
pub const METRIC_ROTATION_CURSOR_STATE_KEY: &str = "metricRotationCursor";
/// Maximum value of a 48-bit metric rotation ring position (`2^48 - 1`).
pub(super) const MAX_METRIC_ROTATION_POSITION: u64 = (1u64 << 48) - 1;
/// Default byte budget when `maxBytesTotal` is unset.
pub(super) const DEFAULT_BYTES_PER_SCAN: u64 = 52_428_800;
/// Most switched-off telemetry stores before refusing to scan (`MAX_TELEMETRY_STORES_NOT_SCANNED`).
pub const MAX_TELEMETRY_STORES_NOT_SCANNED: i64 = 50_000;
/// Lookback window for `DataSecurity:ScanTelemetry` project discovery (70 minutes, matching Node).
pub(super) const TELEMETRY_SEEN_WINDOW_MINUTES: i64 = 70;
/// Pagination size when listing projects (`DISCOVERY_PROJECTS_PAGE_SIZE`).
pub(super) const PROJECTS_PAGE_SIZE: i64 = 1_000;
/// Active subscription statuses for served projects.
pub(super) const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];
/// Prefix of attributes stamped by OneUptime itself (skipped except on RUM session tags).
pub(super) const ONEUPTIME_ATTRIBUTE_PREFIX: &str = "oneuptime.";
/// Maximum cut escape length when closing truncated JSON strings.
pub(super) const MAX_CUT_ESCAPE_LENGTH: usize = 6;
/// Maximum plaintext password fields kept per store.
pub(super) const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
/// Maximum read log entries kept per scan.
pub(super) const MAX_READ_LOG_ENTRIES: usize = 200;

/// GenAI conversation content attribute keys (`LlmConventions.ts`).
pub(super) const CONVERSATION_ATTRIBUTE_KEYS: [&str; 14] = [
    "gen_ai.input.messages",
    "gen_ai.prompt",
    "ai.prompt.messages",
    "input.value",
    "gen_ai.output.messages",
    "gen_ai.completion",
    "ai.response.text",
    "output.value",
    "gen_ai.system_instructions",
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "gen_ai.tool.call.result",
    "ai.toolCall.result",
    "ai.response.toolCalls",
];

/// GenAI indexed prompt/completion conventions: `(prefix, role_suffix)`.
pub(super) const INDEXED_MESSAGE_CONVENTIONS: [(&str, &str); 4] = [
    ("gen_ai.prompt", "role"),
    ("llm.input_messages", "message.role"),
    ("gen_ai.completion", "role"),
    ("llm.output_messages", "message.role"),
];

/// GenAI conversation event names (`LlmConventions.ts`).
pub(super) const CONVERSATION_EVENT_NAMES: [&str; 6] = [
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
    "gen_ai.choice",
    "gen_ai.client.inference.operation.details",
];

// ============================================================================
// Telemetry Sources & Metadata
// ============================================================================

/// One telemetry signal sampled by the scanner (`TelemetrySampleSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TelemetrySampleSource {
    Logs,
    Traces,
    Exceptions,
    AiConversations,
    RumLogs,
    RumSpans,
    RumSessions,
    Metrics,
}

/// Owner kind of a telemetry source (`SampleOwner`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleOwner {
    Service,
    Rum,
    RumSession,
}

/// Definition of how one telemetry source is queried in ClickHouse (`SourceDefinition`).
#[derive(Debug, Clone, Copy)]
pub struct SourceDefinition {
    pub source: TelemetrySampleSource,
    pub store_kind: &'static str,
    pub label: &'static str,
    pub table: &'static str,
    pub time_column: &'static str,
    pub owner_column: &'static str,
    pub owner: SampleOwner,
    pub llm_spans: Option<bool>,
    pub count_expression: &'static str,
    pub reads_keys_first: bool,
}

impl TelemetrySampleSource {
    /// All eight sources in exact scan order (`TELEMETRY_SAMPLE_SOURCES`).
    pub const ALL: [Self; 8] = [
        Self::Logs,
        Self::Traces,
        Self::Exceptions,
        Self::AiConversations,
        Self::RumLogs,
        Self::RumSpans,
        Self::RumSessions,
        Self::Metrics,
    ];

    /// Node's string identifier for combined-table `ownerKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Exceptions => "exceptions",
            Self::AiConversations => "ai-conversations",
            Self::RumLogs => "rum-logs",
            Self::RumSpans => "rum-spans",
            Self::RumSessions => "rum-sessions",
            Self::Metrics => "metrics",
        }
    }

    /// Parses `ownerKind` returned by ClickHouse.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "logs" => Some(Self::Logs),
            "traces" => Some(Self::Traces),
            "exceptions" => Some(Self::Exceptions),
            "ai-conversations" => Some(Self::AiConversations),
            "rum-logs" => Some(Self::RumLogs),
            "rum-spans" => Some(Self::RumSpans),
            "rum-sessions" => Some(Self::RumSessions),
            "metrics" => Some(Self::Metrics),
            _ => None,
        }
    }

    /// Definition for this source (`getTelemetrySource`).
    pub const fn definition(self) -> SourceDefinition {
        match self {
            Self::Logs => SourceDefinition {
                source: Self::Logs,
                store_kind: kind::TELEMETRY_LOGS,
                label: "logs",
                table: "LogItemV3",
                time_column: "time",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Service,
                llm_spans: None,
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::Traces => SourceDefinition {
                source: Self::Traces,
                store_kind: kind::TELEMETRY_TRACES,
                label: "spans",
                table: "SpanItemV3",
                time_column: "startTime",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Service,
                llm_spans: Some(false),
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::Exceptions => SourceDefinition {
                source: Self::Exceptions,
                store_kind: kind::TELEMETRY_EXCEPTIONS,
                label: "exceptions",
                table: "ExceptionItemV3",
                time_column: "time",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Service,
                llm_spans: None,
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::AiConversations => SourceDefinition {
                source: Self::AiConversations,
                store_kind: kind::TELEMETRY_AI_CONVERSATIONS,
                label: "AI calls",
                table: "SpanItemV3",
                time_column: "startTime",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Service,
                llm_spans: Some(true),
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::RumLogs => SourceDefinition {
                source: Self::RumLogs,
                store_kind: kind::TELEMETRY_SESSION_REPLAYS,
                label: "logs",
                table: "LogItemV3",
                time_column: "time",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Rum,
                llm_spans: None,
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::RumSpans => SourceDefinition {
                source: Self::RumSpans,
                store_kind: kind::TELEMETRY_SESSION_REPLAYS,
                label: "spans",
                table: "SpanItemV3",
                time_column: "startTime",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Rum,
                llm_spans: None,
                count_expression: "count()",
                reads_keys_first: true,
            },
            Self::RumSessions => SourceDefinition {
                source: Self::RumSessions,
                store_kind: kind::TELEMETRY_SESSION_REPLAYS,
                label: "sessions",
                table: "RumSessionV1",
                time_column: "startTime",
                owner_column: "rumApplicationId",
                owner: SampleOwner::RumSession,
                llm_spans: None,
                count_expression: "uniq(sessionId)",
                reads_keys_first: false,
            },
            Self::Metrics => SourceDefinition {
                source: Self::Metrics,
                store_kind: kind::TELEMETRY_METRICS,
                label: "data points",
                table: "MetricItemV3",
                time_column: "time",
                owner_column: "primaryEntityId",
                owner: SampleOwner::Service,
                llm_spans: None,
                count_expression: "count()",
                reads_keys_first: false,
            },
        }
    }

    /// Whether records carry `traceId` and `spanId`.
    pub const fn has_traces(self) -> bool {
        matches!(
            self,
            Self::Logs
                | Self::Traces
                | Self::Exceptions
                | Self::AiConversations
                | Self::RumLogs
                | Self::RumSpans
        )
    }

    /// Whether records carry `_id` as `readLogId`.
    pub const fn has_log_ids(self) -> bool {
        matches!(self, Self::Logs | Self::RumLogs)
    }

    /// Whether this source is service spans subject to `LlmConversationPrivacy`.
    pub const fn is_service_spans(self) -> bool {
        matches!(self, Self::Traces | Self::AiConversations)
    }
}

/// Sources sharing one ClickHouse table that are listed together in a single query.
pub(super) const SOURCES_LISTED_TOGETHER: &[&[TelemetrySampleSource]] = &[
    &[TelemetrySampleSource::Logs, TelemetrySampleSource::RumLogs],
    &[
        TelemetrySampleSource::Traces,
        TelemetrySampleSource::AiConversations,
        TelemetrySampleSource::RumSpans,
    ],
];

/// Time window for a ClickHouse telemetry read (`TelemetryReadWindow`).
#[derive(Debug, Clone, Copy)]
pub struct TelemetryReadWindow {
    pub project_id: Uuid,
    pub since: DateTime<Utc>,
    pub until: DateTime<Utc>,
}

/// Per-record truncation limits (`TelemetrySampleCaps`).
#[derive(Debug, Clone, Copy)]
pub struct TelemetrySampleCaps {
    pub text_length: usize,
    pub attribute_value_length: usize,
    pub attributes_per_record: usize,
    pub events_per_span: usize,
    pub attributes_per_event: usize,
}

impl TelemetrySampleCaps {
    /// Computes caps for `source` bounded by optional `max_bytes_per_object` (`capsOf`).
    pub fn for_source(source: TelemetrySampleSource, max_bytes_per_object: Option<usize>) -> Self {
        let per_object = max_bytes_per_object
            .filter(|&v| v > 0)
            .unwrap_or(TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH);
        let is_conversation = source == TelemetrySampleSource::AiConversations;
        Self {
            text_length: TELEMETRY_SCAN_MAX_TEXT_LENGTH.min(per_object),
            attribute_value_length: if is_conversation {
                TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH
            } else {
                TELEMETRY_SCAN_MAX_ATTRIBUTE_VALUE_LENGTH
            }
            .min(per_object),
            attributes_per_record: if is_conversation {
                TELEMETRY_SCAN_MAX_CONVERSATION_ATTRIBUTES_PER_RECORD
            } else {
                TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_RECORD
            },
            events_per_span: TELEMETRY_SCAN_MAX_EVENTS_PER_SPAN,
            attributes_per_event: TELEMETRY_SCAN_MAX_ATTRIBUTES_PER_EVENT,
        }
    }
}

/// One extracted value from a telemetry record (`TelemetryRecordValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryRecordValue {
    pub location: String,
    pub location_kind: DataStoreLocationKind,
    pub value: String,
    pub field: Option<String>,
    pub event: Option<String>,
}

/// ClickHouse query settings matching Node's `readSettings()`.
pub fn telemetry_query_settings() -> QuerySettings {
    let mut additional = BTreeMap::new();
    additional.insert(
        "max_result_bytes".to_string(),
        SettingValue::Int(TELEMETRY_SCAN_MAX_RESULT_BYTES),
    );
    QuerySettings {
        max_execution_time_secs: Some(TELEMETRY_SCAN_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        additional_settings: additional,
        ..QuerySettings::background()
    }
}

// ============================================================================
// Pure Key / Value / Exclusion Helpers
// ============================================================================

pub(super) fn is_all_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// Folds numeric segments of a dotted attribute key into `[]` (`foldAttributeKey`).
/// Example: `gen_ai.prompt.3.content` -> `gen_ai.prompt[].content`.
pub fn fold_attribute_key(key: &str) -> String {
    let mut folded = String::with_capacity(key.len());
    for part in key.split('.') {
        if is_all_digits(part) {
            folded.push_str("[]");
        } else {
            if !folded.is_empty() {
                folded.push('.');
            }
            folded.push_str(part);
        }
    }
    folded
}

/// Whether an AI call attribute carries prompt/completion/tool conversation content
/// (`isConversationContentKey`).
pub fn is_conversation_content_key(key: &str) -> bool {
    if CONVERSATION_ATTRIBUTE_KEYS.contains(&key) {
        return true;
    }
    for (prefix, role_suffix) in INDEXED_MESSAGE_CONVENTIONS {
        let Some(rest) = key.strip_prefix(prefix).and_then(|s| s.strip_prefix('.')) else {
            continue;
        };
        if let Some((idx, suffix)) = rest.split_once('.') {
            if is_all_digits(idx) {
                return suffix != role_suffix;
            }
        }
    }
    false
}

/// Whether a span event name carries LLM conversation content (`isConversationEventName`).
pub fn is_conversation_event_name(name: &str) -> bool {
    CONVERSATION_EVENT_NAMES.contains(&name)
}

/// Whether `location` is excluded by `exclusions` (`isExcludedLocation`).
pub fn is_excluded_location(location: &str, exclusions: &[String]) -> bool {
    if exclusions.is_empty() {
        return false;
    }
    let key = location
        .find("attributes.")
        .map(|pos| &location[pos + "attributes.".len()..])
        .unwrap_or("");
    for raw in exclusions {
        let excl = js_trim(raw);
        if excl.is_empty() {
            continue;
        }
        for candidate in [location, key] {
            if candidate.is_empty() {
                continue;
            }
            if candidate == excl
                || candidate
                    .strip_prefix(excl)
                    .is_some_and(|rest| rest.starts_with('.') || rest.starts_with("[]"))
            {
                return true;
            }
        }
    }
    false
}

/// Unescapes a raw JSON value string that ClickHouse may have truncated mid-escape
/// (`fromRawJsonValue`).
pub fn from_raw_json_value(raw: &str) -> String {
    let text = js_trim(raw);
    if text == "null" {
        return String::new();
    }
    if !text.starts_with('"') {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for cut in 0..=MAX_CUT_ESCAPE_LENGTH {
        let candidate = if cut == 0 {
            text.to_string()
        } else {
            let keep = chars.len().saturating_sub(cut - 1);
            if keep < 2 {
                break;
            }
            let mut s: String = chars[..keep].iter().collect();
            s.push('"');
            s
        };
        if let Ok(Value::String(parsed)) = serde_json::from_str::<Value>(&candidate) {
            return parsed;
        }
    }
    text.strip_prefix('"').unwrap_or(text).to_string()
}

/// Reads a ClickHouse JSON cell as text (`readText`).
pub fn read_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

/// Reads a ClickHouse JSON cell as a non-negative integer count (`readCount`).
pub(super) fn read_count(value: Option<&Value>) -> u64 {
    match value {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().filter(|&v| v > 0).map(|v| v as u64))
            .or_else(|| {
                n.as_f64()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v.trunc() as u64)
            })
            .unwrap_or(0),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .ok()
            .or_else(|| {
                s.trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite() && *v > 0.0)
                    .map(|v| v.trunc() as u64)
            })
            .unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn tuple_parts(value: &Value) -> Vec<&Value> {
    match value {
        Value::Array(arr) => arr.iter().collect(),
        Value::Object(map) => map.values().collect(),
        _ => Vec::new(),
    }
}

/// Reads a ClickHouse array-of-tuples or object map as `(key, value)` pairs (`readPairs`).
pub fn read_pairs(value: Option<&Value>) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    match value {
        Some(Value::Array(arr)) => {
            for item in arr {
                let parts = tuple_parts(item);
                let key = read_text(parts.first().copied());
                if !key.is_empty() {
                    let val = read_text(parts.get(1).copied());
                    pairs.push((key, val));
                }
            }
        }
        Some(Value::Object(map)) => {
            for (k, v) in map {
                pairs.push((k.clone(), read_text(Some(v))));
            }
        }
        _ => {}
    }
    pairs
}

/// One span event parsed from ClickHouse (`ReadEvent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadEvent {
    pub name: String,
    pub attributes: Vec<(String, String)>,
}

/// Reads ClickHouse `readEvents` array of `(name, [(key, rawJsonValue)])` (`readEvents`).
pub fn read_events(value: Option<&Value>) -> Vec<ReadEvent> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for item in arr {
        let parts = tuple_parts(item);
        if parts.len() >= 2 {
            events.push(ReadEvent {
                name: read_text(parts.first().copied()),
                attributes: read_pairs(parts.get(1).copied()),
            });
        }
    }
    events
}

/// Extracts a [`FindingSampleRecord`] reference from a ClickHouse row (`readSampleRecord`).
pub fn read_sample_record(row: &Map<String, Value>) -> Option<FindingSampleRecord> {
    let time_str = read_text(row.get("readRecordTime"));
    let time_ms = time_str.trim().parse::<i64>().ok();
    let trace_id = read_text(row.get("readTraceId"));
    let span_id = read_text(row.get("readSpanId"));
    let session_id = read_text(row.get("readSessionId"));
    let log_id = read_text(row.get("readLogId"));
    let metric_name = read_text(row.get("readMetricName"));
    to_finding_sample_record(SampleRecordInput {
        time_ms,
        time_text: None,
        trace_id: (!trace_id.is_empty()).then_some(trace_id.as_str()),
        span_id: (!span_id.is_empty()).then_some(span_id.as_str()),
        session_id: (!session_id.is_empty()).then_some(session_id.as_str()),
        log_id: (!log_id.is_empty()).then_some(log_id.as_str()),
        metric_name: (!metric_name.is_empty()).then_some(metric_name.as_str()),
    })
}

/// Whether a metric name holds no sensitive value and is therefore safe to keep as a sample key
/// or constant SQL literal (`isMetricNameAKey`).
pub fn is_metric_name_a_key(metric_name: &str, custom_detectors: &[DataTypeDetector]) -> bool {
    if metric_name.is_empty() {
        return false;
    }
    let scanner = if custom_detectors.is_empty() {
        Scanner::built_in().clone()
    } else {
        Scanner::new(ScannerOptions {
            custom_detectors: custom_detectors.to_vec(),
            ..ScannerOptions::default()
        })
    };
    find_sensitive_values(metric_name, &scanner).is_empty()
}

pub(super) fn read_attribute_values(
    base: &str,
    pairs: &[(String, String)],
    caps: TelemetrySampleCaps,
    is_conversation: bool,
    skip_oneuptime_prefix: bool,
    out: &mut Vec<TelemetryRecordValue>,
) {
    for (key, value) in pairs.iter().take(caps.attributes_per_record) {
        let bounded_key = utf16_prefix(key, TELEMETRY_SCAN_MAX_KEY_LENGTH);
        if skip_oneuptime_prefix && bounded_key.starts_with(ONEUPTIME_ATTRIBUTE_PREFIX) {
            continue;
        }
        let folded_key = fold_attribute_key(bounded_key);
        let bounded_value = utf16_prefix(value, caps.attribute_value_length).to_string();
        if is_conversation && is_conversation_content_key(bounded_key) {
            out.push(TelemetryRecordValue {
                location: folded_key,
                location_kind: DataStoreLocationKind::Body,
                value: bounded_value,
                field: Some(bounded_key.to_string()),
                event: None,
            });
            continue;
        }
        out.push(TelemetryRecordValue {
            location: format!("{base}{folded_key}"),
            location_kind: DataStoreLocationKind::Attribute,
            value: bounded_value,
            field: Some(bounded_key.to_string()),
            event: None,
        });
    }
}

pub(super) fn read_event_values(
    events: &[ReadEvent],
    caps: TelemetrySampleCaps,
    is_conversation: bool,
    out: &mut Vec<TelemetryRecordValue>,
) {
    for event in events.iter().take(caps.events_per_span) {
        let event_name = utf16_prefix(&event.name, TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH);
        let folded_event = fold_attribute_key(event_name);
        let location = format!(
            "events.{}",
            if folded_event.is_empty() {
                "event"
            } else {
                &folded_event
            }
        );
        let is_conv_event = is_conversation && is_conversation_event_name(event_name);
        for (key, raw) in event.attributes.iter().take(caps.attributes_per_event) {
            let bounded_key = utf16_prefix(key, TELEMETRY_SCAN_MAX_KEY_LENGTH);
            let unescaped = from_raw_json_value(utf16_prefix(raw, caps.attribute_value_length + 2));
            let value = utf16_prefix(&unescaped, caps.attribute_value_length).to_string();
            let is_content =
                is_conv_event || (is_conversation && is_conversation_content_key(bounded_key));
            out.push(TelemetryRecordValue {
                location: format!("{location}.{}", fold_attribute_key(bounded_key)),
                location_kind: if is_content {
                    DataStoreLocationKind::Body
                } else {
                    DataStoreLocationKind::Attribute
                },
                value,
                field: Some(bounded_key.to_string()),
                event: Some(event_name.to_string()),
            });
        }
    }
}

/// Extracts every scannable value and its finding location from one ClickHouse telemetry row
/// (`readTelemetryRecordValues`). Empty values are filtered out.
pub fn read_telemetry_record_values(
    source: TelemetrySampleSource,
    row: &Map<String, Value>,
    caps: TelemetrySampleCaps,
) -> Vec<TelemetryRecordValue> {
    let mut values = Vec::new();
    let attributes = read_pairs(row.get("readAttributes"));
    match source {
        TelemetrySampleSource::Logs => {
            let body = read_text(row.get("readBody"));
            values.push(TelemetryRecordValue {
                location: "body".to_string(),
                location_kind: DataStoreLocationKind::Body,
                value: utf16_prefix(&body, caps.text_length).to_string(),
                field: None,
                event: None,
            });
            read_attribute_values("attributes.", &attributes, caps, false, true, &mut values);
        }
        TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations => {
            let is_conversation = source == TelemetrySampleSource::AiConversations;
            read_attribute_values(
                "attributes.",
                &attributes,
                caps,
                is_conversation,
                true,
                &mut values,
            );
            let events = read_events(row.get("readEvents"));
            read_event_values(&events, caps, is_conversation, &mut values);
        }
        TelemetrySampleSource::Exceptions => {
            let message = read_text(row.get("readMessage"));
            values.push(TelemetryRecordValue {
                location: "message".to_string(),
                location_kind: DataStoreLocationKind::Body,
                value: utf16_prefix(&message, caps.text_length).to_string(),
                field: None,
                event: None,
            });
            let stack_trace = read_text(row.get("readStackTrace"));
            values.push(TelemetryRecordValue {
                location: "stackTrace".to_string(),
                location_kind: DataStoreLocationKind::Body,
                value: utf16_prefix(&stack_trace, caps.text_length).to_string(),
                field: None,
                event: None,
            });
            read_attribute_values("attributes.", &attributes, caps, false, true, &mut values);
        }
        TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans => {
            let base = if source == TelemetrySampleSource::RumLogs {
                "logs.attributes."
            } else {
                "spans.attributes."
            };
            read_attribute_values(base, &attributes, caps, false, true, &mut values);
        }
        TelemetrySampleSource::RumSessions => {
            read_attribute_values(
                "sessions.attributes.",
                &attributes,
                caps,
                false,
                true,
                &mut values,
            );
            let tags = read_pairs(row.get("readTags"));
            read_attribute_values(
                RUM_SESSION_TAGS_PREFIX,
                &tags,
                caps,
                false,
                false,
                &mut values,
            );
            let traits = read_pairs(row.get("readTraits"));
            read_attribute_values(
                "sessions.identifiedUserTraits.",
                &traits,
                caps,
                false,
                true,
                &mut values,
            );
            let label = read_text(row.get("readLabel"));
            values.push(TelemetryRecordValue {
                location: "sessions.identifiedUserLabel".to_string(),
                location_kind: DataStoreLocationKind::Field,
                value: utf16_prefix(&label, caps.attribute_value_length).to_string(),
                field: None,
                event: None,
            });
        }
        TelemetrySampleSource::Metrics => {
            let metric_name = read_text(row.get("readMetricName"));
            values.push(TelemetryRecordValue {
                location: METRIC_NAME_LOCATION.to_string(),
                location_kind: DataStoreLocationKind::Field,
                value: utf16_prefix(&metric_name, TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH)
                    .to_string(),
                field: None,
                event: None,
            });
            read_attribute_values("attributes.", &attributes, caps, false, true, &mut values);
        }
    }
    values.retain(|v| !v.value.is_empty());
    values
}
