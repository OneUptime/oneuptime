//! Telemetry Data Scanner (Node's `TelemetryDataScanner.ts`, `DataSecurityTelemetryScanRule.ts`,
//! and the telemetry scan half of `DataSecurityRunner.ts` at `9d77202ce4e`).
//!
//! Scans each project's ClickHouse logs, traces, exceptions, AI conversations, RUM logs/spans/
//! sessions, and metrics for sensitive data using Data Security's detectors, ensuring one
//! `DataStore` per `(service/RUM app, telemetry kind)`, recording `DataSecurityScan(kind="Telemetry")`
//! and `DataStoreFinding` rows with `sampleRecords`, advancing each service's metric rotation
//! cursor in `DataStore.contentScanState`, marking already-scrubbed findings, and queueing
//! `DataSecurity:EvaluateProject` (and AI re-evaluation on newly created telemetry findings).

use super::sample_record::{
    finding_sample_record_key, to_finding_sample_record, SampleRecordInput,
    MAX_FINDING_SAMPLE_RECORDS,
};
use crate::data_security::content_scan::findings::{record_telemetry_scan, ScanOf};
use crate::data_security::content_scan::sampler::ContentScanResult;
use crate::data_security::content_scan::setup::{scan_setup, ScanSetup};
use crate::data_security::data_type_proving::get_telemetry_shadow_detectors;
use crate::data_security::discovery::{ensure_telemetry_store, TelemetryOwner};
use crate::data_security::integrations::on_new_telemetry_findings;
use crate::data_security::jobs::queue_evaluation;
use crate::data_security::kinds::{kind, telemetry_store_key_owner, TELEMETRY_KINDS};
use crate::data_security::rum_session_places::RUM_SESSION_TAGS_PREFIX;
use crate::data_security::telemetry_scrub_coverage::{
    is_finding_scrubbed, scrub_coverage, ScrubCoverage, TelemetryFindingReference,
};
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::read_scope::{
    restricted_ai_services, PgResourceScopeStore, ResourceScopeStore,
};
use ou_data_classifier::content_fields::{
    DataStoreLocationKind, FindingSampleRecord, LocationFindings,
};
use ou_data_classifier::data_confidence::DataConfidence;
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions};
use ou_data_classifier::field_collector::{FieldCollector, FieldCollectorLimits};
use ou_data_classifier::fingerprint::FingerprintAccumulator;
use ou_data_classifier::js::JsString;
use ou_data_classifier::password_hashes::find_plaintext_password_fields;
use ou_data_classifier::shadow_count::{
    count_shadow_field, shadow_store_key, ShadowCounts, ShadowDetector,
};
use ou_data_classifier::text_scanner::{find_sensitive_values, Scanner, ScannerOptions};
use ou_data_classifier::unplaced_fields::{
    describe_unplaced_field, UnplacedField, MAX_UNPLACED_FIELDS_PER_SCAN,
};
use ou_data_classifier::FieldValue;
use ou_database_agent::js::{is_js_uuid, js_trim, utf16_prefix};
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    SettingValue, Statement, TimeoutOverflowMode,
};
use ou_workers::executors::support::ExecutorDeps;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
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
const MAX_METRIC_ROTATION_POSITION: u64 = (1u64 << 48) - 1;
/// Default byte budget when `maxBytesTotal` is unset.
const DEFAULT_BYTES_PER_SCAN: u64 = 52_428_800;
/// Most switched-off telemetry stores before refusing to scan (`MAX_TELEMETRY_STORES_NOT_SCANNED`).
pub const MAX_TELEMETRY_STORES_NOT_SCANNED: i64 = 50_000;
/// Lookback window for `DataSecurity:ScanTelemetry` project discovery (70 minutes, matching Node).
const TELEMETRY_SEEN_WINDOW_MINUTES: i64 = 70;
/// Pagination size when listing projects (`DISCOVERY_PROJECTS_PAGE_SIZE`).
const PROJECTS_PAGE_SIZE: i64 = 1_000;
/// Active subscription statuses for served projects.
const ACTIVE_SUBSCRIPTION_STATUSES: [&str; 3] = ["active", "trialing", "past_due"];
/// Prefix of attributes stamped by OneUptime itself (skipped except on RUM session tags).
const ONEUPTIME_ATTRIBUTE_PREFIX: &str = "oneuptime.";
/// Maximum cut escape length when closing truncated JSON strings.
const MAX_CUT_ESCAPE_LENGTH: usize = 6;
/// Maximum plaintext password fields kept per store.
const MAX_PLAINTEXT_PASSWORD_FIELDS: usize = 50;
/// Maximum read log entries kept per scan.
const MAX_READ_LOG_ENTRIES: usize = 200;

/// GenAI conversation content attribute keys (`LlmConventions.ts`).
const CONVERSATION_ATTRIBUTE_KEYS: [&str; 14] = [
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
const INDEXED_MESSAGE_CONVENTIONS: [(&str, &str); 4] = [
    ("gen_ai.prompt", "role"),
    ("llm.input_messages", "message.role"),
    ("gen_ai.completion", "role"),
    ("llm.output_messages", "message.role"),
];

/// GenAI conversation event names (`LlmConventions.ts`).
const CONVERSATION_EVENT_NAMES: [&str; 6] = [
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
const SOURCES_LISTED_TOGETHER: &[&[TelemetrySampleSource]] = &[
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

fn is_all_digits(text: &str) -> bool {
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
fn read_count(value: Option<&Value>) -> u64 {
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

fn tuple_parts(value: &Value) -> Vec<&Value> {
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

fn read_attribute_values(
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

fn read_event_values(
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

// ============================================================================
// ClickHouse Statement Builders
// ============================================================================

fn append_window_where(
    statement: &mut Statement,
    source: SourceDefinition,
    window: TelemetryReadWindow,
) {
    statement.push_sql(" WHERE projectId = ");
    statement.push_param(ChParamType::String, window.project_id.to_string());
    statement.push_sql(" AND ");
    statement.push_sql(source.time_column);
    statement.push_sql(" >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.since),
    );
    statement.push_sql(" AND ");
    statement.push_sql(source.time_column);
    statement.push_sql(" <= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(window.until),
    );
    statement.push_sql(" AND retentionDate >= now()");
}

/// Appends owner-type and `isLlmSpan` conditions matching ClickHouse's `idx_service_type` skip
/// index (`PrimaryEntityTypeCondition.ts`).
pub(crate) fn append_owner_condition(statement: &mut Statement, source: SourceDefinition) {
    let mut parts: Vec<&'static str> = Vec::new();
    match source.owner {
        SampleOwner::Service => {
            parts.push("(assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))");
        }
        SampleOwner::Rum => {
            parts.push("assumeNotNull(primaryEntityType) = 'RealUserMonitor'");
        }
        SampleOwner::RumSession => {}
    }
    match source.llm_spans {
        Some(true) => parts.push("isLlmSpan = 1"),
        Some(false) => parts.push("isLlmSpan = 0"),
        None => {}
    }
    if parts.is_empty() {
        statement.push_sql("1");
    } else {
        statement.push_sql("(");
        statement.push_sql(&parts.join(" AND "));
        statement.push_sql(")");
    }
}

pub(crate) fn append_where(
    statement: &mut Statement,
    source: SourceDefinition,
    window: TelemetryReadWindow,
) {
    append_window_where(statement, source, window);
    match source.owner {
        SampleOwner::Service => {
            statement.push_sql(
                " AND (assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry') AND isNotNull(primaryEntityType))",
            );
        }
        SampleOwner::Rum => {
            statement.push_sql(" AND assumeNotNull(primaryEntityType) = 'RealUserMonitor'");
        }
        SampleOwner::RumSession => {}
    }
    match source.llm_spans {
        Some(true) => {
            statement.push_sql(" AND isLlmSpan = 1");
        }
        Some(false) => {
            statement.push_sql(" AND isLlmSpan = 0");
        }
        None => {}
    }
}

pub(crate) fn append_owners_in(
    statement: &mut Statement,
    source: SourceDefinition,
    owner_ids: &[String],
) {
    statement.push_sql(" AND ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" IN ");
    statement.push_text_array_param(owner_ids, ParamOptions::default());
}

fn append_pairs(
    statement: &mut Statement,
    column: &str,
    alias: &str,
    max_pairs: usize,
    max_value_len: usize,
) {
    statement.push_sql(", arrayMap((k, v) -> tuple(substringUTF8(k, 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_KEY_LENGTH.to_string(),
    );
    statement.push_sql("), substringUTF8(v, 1, ");
    statement.push_param(ChParamType::UInt64, max_value_len.max(1).to_string());
    statement.push_sql(")), arraySlice(mapKeys(");
    statement.push_sql(column);
    statement.push_sql("), 1, ");
    statement.push_param(ChParamType::UInt64, max_pairs.max(1).to_string());
    statement.push_sql("), arraySlice(mapValues(");
    statement.push_sql(column);
    statement.push_sql("), 1, ");
    statement.push_param(ChParamType::UInt64, max_pairs.max(1).to_string());
    statement.push_sql(")) AS ");
    statement.push_sql(alias);
}

fn append_events(statement: &mut Statement, caps: TelemetrySampleCaps) {
    statement.push_sql(", arrayMap(e -> tuple(substringUTF8(JSONExtractString(e, 'name'), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH.to_string(),
    );
    statement.push_sql("), arrayMap(kv -> tuple(substringUTF8(tupleElement(kv, 1), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        TELEMETRY_SCAN_MAX_KEY_LENGTH.to_string(),
    );
    statement.push_sql("), substringUTF8(tupleElement(kv, 2), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        caps.attribute_value_length.max(1).to_string(),
    );
    statement.push_sql(")), arraySlice(JSONExtractKeysAndValuesRaw(e, 'attributes'), 1, ");
    statement.push_param(
        ChParamType::UInt64,
        caps.attributes_per_event.max(1).to_string(),
    );
    statement.push_sql("))), arraySlice(JSONExtractArrayRaw(events), 1, ");
    statement.push_param(ChParamType::UInt64, caps.events_per_span.max(1).to_string());
    statement.push_sql(")) AS readEvents");
}

fn append_text(statement: &mut Statement, column: &str, alias: &str, max_len: usize) {
    statement.push_sql(", substringUTF8(");
    statement.push_sql(column);
    statement.push_sql(", 1, ");
    statement.push_param(ChParamType::UInt64, max_len.max(1).to_string());
    statement.push_sql(") AS ");
    statement.push_sql(alias);
}

pub(crate) fn append_sample_record_keys(statement: &mut Statement, source: SourceDefinition) {
    statement.push_sql(", toUnixTimestamp64Milli(toDateTime64(");
    statement.push_sql(source.time_column);
    statement.push_sql(", 3)) AS readRecordTime");
    if source.source.has_traces() {
        statement.push_sql(", traceId AS readTraceId, spanId AS readSpanId");
    }
    if matches!(
        source.source,
        TelemetrySampleSource::RumLogs | TelemetrySampleSource::RumSpans
    ) {
        statement.push_sql(", sessionId AS readSessionId");
    }
    if source.source.has_log_ids() {
        statement.push_sql(", _id AS readLogId");
    }
}

pub(crate) fn append_columns_read(
    statement: &mut Statement,
    source: SourceDefinition,
    caps: TelemetrySampleCaps,
) {
    append_sample_record_keys(statement, source);
    match source.source {
        TelemetrySampleSource::Logs => {
            append_text(statement, "body", "readBody", caps.text_length);
        }
        TelemetrySampleSource::Exceptions => {
            append_text(statement, "message", "readMessage", caps.text_length);
            append_text(statement, "stackTrace", "readStackTrace", caps.text_length);
        }
        TelemetrySampleSource::RumSessions => {
            statement.push_sql(", sessionId AS readSessionId");
            append_pairs(
                statement,
                "tags",
                "readTags",
                caps.attributes_per_record,
                caps.attribute_value_length,
            );
            append_pairs(
                statement,
                "identifiedUserTraits",
                "readTraits",
                caps.attributes_per_record,
                caps.attribute_value_length,
            );
            append_text(
                statement,
                "identifiedUserLabel",
                "readLabel",
                caps.attribute_value_length,
            );
        }
        TelemetrySampleSource::Metrics => {
            append_text(
                statement,
                "name",
                "readMetricName",
                TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
            );
        }
        _ => {}
    }
    append_pairs(
        statement,
        "attributes",
        "readAttributes",
        caps.attributes_per_record,
        caps.attribute_value_length,
    );
    if matches!(
        source.source,
        TelemetrySampleSource::Traces | TelemetrySampleSource::AiConversations
    ) {
        append_events(statement, caps);
    }
}

fn append_newest_times(
    statement: &mut Statement,
    source: SourceDefinition,
    newest_per_owner: usize,
) {
    statement.push_sql("arrayMap(t -> toString(-t), groupArraySorted(");
    statement.push_param(ChParamType::UInt64, newest_per_owner.max(1).to_string());
    statement.push_sql(")(-toUnixTimestamp64Nano(");
    statement.push_sql(source.time_column);
    statement.push_sql("))) AS newestTimes, ");
}

/// Lists the busiest owners of one telemetry source (`buildTelemetryOwnersStatement`).
pub fn build_telemetry_owners_statement(
    window: TelemetryReadWindow,
    source_kind: TelemetrySampleSource,
    excluded_owner_ids: &[String],
    limit: usize,
    newest_per_owner: Option<usize>,
) -> Statement {
    let source = source_kind.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId, ");
    if let Some(n) = newest_per_owner {
        append_newest_times(&mut statement, source, n);
    }
    statement.push_sql(source.count_expression);
    statement.push_sql(" AS records FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    if !excluded_owner_ids.is_empty() {
        statement.push_sql(" AND lower(");
        statement.push_sql(source.owner_column);
        statement.push_sql(") NOT IN ");
        statement.push_text_array_param(excluded_owner_ids, ParamOptions::default());
    }
    statement.push_sql(" GROUP BY ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" ORDER BY records DESC, ownerId ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement
}

/// Lists owners of several mutually-disjoint sources sharing one ClickHouse table in a single pass
/// (`buildTelemetryOwnersOfTableStatement`).
pub fn build_telemetry_owners_of_table_statement(
    window: TelemetryReadWindow,
    sources: &[(TelemetrySampleSource, Vec<String>)],
    limit: usize,
    newest_per_owner: Option<usize>,
) -> Option<Statement> {
    let first = sources.first()?.0.definition();
    let mut statement = Statement::from_sql("SELECT multiIf(");
    for (src, _) in sources {
        let def = src.definition();
        append_owner_condition(&mut statement, def);
        statement.push_sql(", ");
        statement.push_param(ChParamType::String, def.source.as_str());
        statement.push_sql(", ");
    }
    statement.push_sql("'') AS ownerKind, ");
    statement.push_sql(first.owner_column);
    statement.push_sql(" AS ownerId, ");
    if let Some(n) = newest_per_owner {
        append_newest_times(&mut statement, first, n);
    }
    statement.push_sql(first.count_expression);
    statement.push_sql(" AS records FROM ");
    statement.push_sql(first.table);
    append_window_where(&mut statement, first, window);
    statement.push_sql(" AND (");
    for (idx, (src, excluded)) in sources.iter().enumerate() {
        let def = src.definition();
        if idx > 0 {
            statement.push_sql(" OR ");
        }
        statement.push_sql("(");
        append_owner_condition(&mut statement, def);
        if !excluded.is_empty() {
            statement.push_sql(" AND lower(");
            statement.push_sql(def.owner_column);
            statement.push_sql(") NOT IN ");
            statement.push_text_array_param(excluded, ParamOptions::default());
        }
        statement.push_sql(")");
    }
    statement.push_sql(") GROUP BY ownerKind, ");
    statement.push_sql(first.owner_column);
    statement.push_sql(" ORDER BY records DESC, ownerId ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, limit.max(1).to_string());
    statement.push_sql(" BY ownerKind");
    Some(statement)
}

/// Splits rows from [`build_telemetry_owners_of_table_statement`] by source (`splitOwnersBySource`).
pub fn split_owners_by_source(
    rows: &[Value],
    sources: &[TelemetrySampleSource],
) -> HashMap<TelemetrySampleSource, Vec<Map<String, Value>>> {
    let mut by_source: HashMap<TelemetrySampleSource, Vec<Map<String, Value>>> =
        sources.iter().copied().map(|s| (s, Vec::new())).collect();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let Some(src) = TelemetrySampleSource::parse(&read_text(obj.get("ownerKind"))) else {
            continue;
        };
        if let Some(list) = by_source.get_mut(&src) {
            let mut entry = Map::new();
            if let Some(v) = obj.get("ownerId") {
                entry.insert("ownerId".to_string(), v.clone());
            }
            if let Some(v) = obj.get("records") {
                entry.insert("records".to_string(), v.clone());
            }
            if let Some(v) = obj.get("newestTimes") {
                entry.insert("newestTimes".to_string(), v.clone());
            }
            list.push(entry);
        }
    }
    by_source
}

/// Builds the ClickHouse sample query for non-metric telemetry records
/// (`buildTelemetrySampleStatement`).
pub fn build_telemetry_sample_statement(
    window: TelemetryReadWindow,
    source_kind: TelemetrySampleSource,
    owner_ids: &[String],
    per_owner: usize,
    total: usize,
    caps: TelemetrySampleCaps,
    record_times: &[String],
) -> Statement {
    let source = source_kind.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId");
    append_columns_read(&mut statement, source, caps);
    statement.push_sql(" FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    append_owners_in(&mut statement, source, owner_ids);
    if source.reads_keys_first {
        statement.push_sql(" AND ");
        statement.push_sql(source.time_column);
        statement.push_sql(" IN (SELECT fromUnixTimestamp64Nano(toInt64(arrayJoin(");
        statement.push_text_array_param(record_times, ParamOptions::hex());
        statement.push_sql("))))");
    }
    statement.push_sql(" ORDER BY ");
    statement.push_sql(source.time_column);
    statement.push_sql(" DESC LIMIT ");
    statement.push_param(ChParamType::UInt64, per_owner.max(1).to_string());
    statement.push_sql(" BY ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" LIMIT ");
    statement.push_param(ChParamType::UInt64, total.max(1).to_string());
    statement
}

// ============================================================================
// Metrics Rotation, Rollup Listing & Point Sampling
// ============================================================================

/// One metric of one service discovered in ClickHouse (`MetricToRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetricToRead {
    pub owner_id: String,
    pub metric_name: String,
    pub points: u64,
    pub newest_minute: DateTime<Utc>,
    pub newest_minute_points: u64,
    pub first_minute: Option<DateTime<Utc>>,
}

fn start_of_minute(at: DateTime<Utc>) -> DateTime<Utc> {
    let secs = at.timestamp().div_euclid(60) * 60;
    DateTime::<Utc>::from_timestamp(secs, 0).unwrap_or(at)
}

/// Earliest `firstMinute` for a metric to count as newly written (`getNewMetricSince`).
pub fn new_metric_since(until: DateTime<Utc>) -> DateTime<Utc> {
    until - Duration::hours(TELEMETRY_SCAN_NEW_METRIC_WINDOW_IN_HOURS)
}

fn append_rollup_where(
    statement: &mut Statement,
    project_id: Uuid,
    owner_ids: &[String],
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    is_until_included: bool,
) {
    let source = TelemetrySampleSource::Metrics.definition();
    statement.push_sql(" FROM MetricItemAggMV1m WHERE projectId = ");
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND bucketTime >= ");
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(since));
    statement.push_sql(if is_until_included {
        " AND bucketTime <= "
    } else {
        " AND bucketTime < "
    });
    statement.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(until));
    statement.push_sql(" AND retentionDate >= now()");
    append_owners_in(statement, source, owner_ids);
}

/// Lists metrics written in the window per service from `MetricItemAggMV1m` (or `MetricItemV3`
/// fallback when `from_rollup == false`) (`buildTelemetryMetricsStatement`).
pub fn build_telemetry_metrics_statement(
    window: TelemetryReadWindow,
    owner_ids: &[String],
    per_owner: usize,
    total: usize,
    from_rollup: bool,
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let window_start = start_of_minute(window.since);
    let mut statement = Statement::from_sql(
        "SELECT ownerId, metricName, sum(windowPoints) AS points, max(lastMinute) AS newestMinute, max(lastMinutePoints) AS newestMinutePoints, min(firstWrote) AS firstMinute FROM (SELECT ownerId, metricName, sum(minutePoints) AS windowPoints, toUnixTimestamp(max(minute)) AS lastMinute, argMax(minutePoints, minute) AS lastMinutePoints, ",
    );
    if from_rollup {
        statement.push_sql(
            "toUnixTimestamp(min(minute)) AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, bucketTime AS minute, countMerge(valueCountState) AS minutePoints",
        );
        append_rollup_where(
            &mut statement,
            window.project_id,
            owner_ids,
            window_start,
            window.until,
            true,
        );
        statement.push_sql(" GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName");
        let lookback_start = start_of_minute(
            window.until - Duration::hours(TELEMETRY_SCAN_NEW_METRIC_LOOKBACK_IN_HOURS),
        );
        if lookback_start < window_start {
            statement.push_sql(
                " UNION ALL SELECT primaryEntityId AS ownerId, name AS metricName, 0 AS windowPoints, 0 AS lastMinute, 0 AS lastMinutePoints, toUnixTimestamp(min(bucketTime)) AS firstWrote",
            );
            append_rollup_where(
                &mut statement,
                window.project_id,
                owner_ids,
                lookback_start,
                window_start,
                false,
            );
            statement.push_sql(" GROUP BY ownerId, metricName");
        }
    } else {
        statement.push_sql(
            "0 AS firstWrote FROM (SELECT primaryEntityId AS ownerId, name AS metricName, toStartOfMinute(time) AS minute, count() AS minutePoints FROM ",
        );
        statement.push_sql(source.table);
        append_where(&mut statement, source, window);
        append_owners_in(&mut statement, source, owner_ids);
        statement.push_sql(" GROUP BY ownerId, metricName, minute) GROUP BY ownerId, metricName");
    }
    statement.push_sql(") GROUP BY ownerId, metricName HAVING points > 0 ORDER BY firstMinute >= ");
    statement.push_param(
        ChParamType::Int64,
        new_metric_since(window.until).timestamp().to_string(),
    );
    statement.push_sql(" DESC, points DESC, ownerId ASC, metricName ASC LIMIT ");
    statement.push_param(ChParamType::UInt64, per_owner.max(1).to_string());
    statement.push_sql(" BY ownerId LIMIT ");
    statement.push_param(ChParamType::UInt64, total.max(1).to_string());
    statement
}

/// Appends `name = ...` (or plan-hidden `name IN (SELECT ...)` when the metric name holds
/// sensitive text) (`buildMetricNameCondition`).
pub fn append_metric_name_condition(
    statement: &mut Statement,
    metric_name: &str,
    custom_detectors: &[DataTypeDetector],
) {
    if is_metric_name_a_key(metric_name, custom_detectors) {
        statement.push_sql("name = ");
        statement.push_param(ChParamType::String, metric_name);
    } else {
        statement.push_sql("name IN ");
        statement.push_text_array_param(&[metric_name.to_string()], ParamOptions::read_by_index());
    }
}

fn append_newest_minute_of(
    statement: &mut Statement,
    metric: &MetricToRead,
    custom_detectors: &[DataTypeDetector],
) {
    statement.push_sql("(");
    append_metric_name_condition(statement, &metric.metric_name, custom_detectors);
    statement.push_sql(" AND primaryEntityId = ");
    statement.push_param(ChParamType::String, &metric.owner_id);
    statement.push_sql(" AND time >= ");
    statement.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(metric.newest_minute),
    );
    statement.push_sql(")");
}

/// Samples distinct series of ordinary metrics' newest minutes (`buildTelemetryMetricSampleStatement`).
pub fn build_telemetry_metric_sample_statement(
    window: TelemetryReadWindow,
    metrics: &[MetricToRead],
    per_metric: usize,
    caps: TelemetrySampleCaps,
    custom_detectors: &[DataTypeDetector],
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let mut statement = Statement::from_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId");
    append_columns_read(&mut statement, source, caps);
    statement.push_sql(" FROM (SELECT primaryEntityId, name, time, attributes FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, window);
    statement.push_sql(" AND (");
    for (idx, metric) in metrics.iter().enumerate() {
        if idx > 0 {
            statement.push_sql(" OR ");
        }
        append_newest_minute_of(&mut statement, metric, custom_detectors);
    }
    statement.push_sql(") LIMIT 1 BY cityHash64(primaryEntityId, name, attributes)) LIMIT ");
    statement.push_param(ChParamType::UInt64, per_metric.max(1).to_string());
    statement.push_sql(" BY primaryEntityId, name LIMIT ");
    statement.push_param(
        ChParamType::UInt64,
        (per_metric.max(1) * metrics.len().max(1)).to_string(),
    );
    statement
}

/// Samples bounded first points for high-cardinality metrics (`buildTelemetryLargeMetricSampleStatement`).
pub fn build_telemetry_large_metric_sample_statement(
    window: TelemetryReadWindow,
    metrics: &[MetricToRead],
    per_metric: usize,
    caps: TelemetrySampleCaps,
    custom_detectors: &[DataTypeDetector],
) -> Statement {
    let source = TelemetrySampleSource::Metrics.definition();
    let mut statement = Statement::from_sql("SELECT * FROM (");
    for (idx, metric) in metrics.iter().enumerate() {
        statement.push_sql(if idx == 0 { "(" } else { " UNION ALL (" });
        statement.push_sql("SELECT ");
        statement.push_sql(source.owner_column);
        statement.push_sql(" AS ownerId");
        append_columns_read(&mut statement, source, caps);
        statement.push_sql(" FROM ");
        statement.push_sql(source.table);
        append_where(&mut statement, source, window);
        statement.push_sql(" AND ");
        append_newest_minute_of(&mut statement, metric, custom_detectors);
        statement.push_sql(" LIMIT ");
        statement.push_param(ChParamType::UInt64, per_metric.max(1).to_string());
        statement.push_sql(")");
    }
    statement.push_sql(")");
    statement
}

/// 48-bit SHA-256 ring position of a metric name (`getMetricRotationPosition`).
pub fn metric_rotation_position(metric_name: &str) -> u64 {
    let digest = Sha256::digest(metric_name.as_bytes());
    let mut bytes = [0u8; 8];
    bytes[2..8].copy_from_slice(&digest[0..6]);
    u64::from_be_bytes(bytes)
}

/// Reads `metricRotationCursor` defensively from `DataStore.contentScanState`
/// (`readMetricRotationCursor`).
pub fn read_metric_rotation_cursor(state: Option<&Value>) -> Option<u64> {
    let obj = state?.as_object()?;
    let val = obj.get(METRIC_ROTATION_CURSOR_STATE_KEY)?;
    let n = val.as_u64().or_else(|| {
        val.as_f64()
            .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 0.0)
            .map(|f| f as u64)
    })?;
    (n <= MAX_METRIC_ROTATION_POSITION).then_some(n)
}

/// Hour counter used to alternate odd slots across scans (`getMetricTurn`).
pub fn metric_turn(until: DateTime<Utc>) -> u64 {
    u64::try_from((until.timestamp() / 3600).max(0)).unwrap_or(0)
}

/// Maximum in-turn slots that newly written metrics may occupy (`getNewMetricSlots`).
pub fn new_metric_slots(in_turn: usize, turn: u64) -> usize {
    let reads = in_turn as u128;
    let hour = u128::from(turn);
    let slots = ((hour + 1) * reads) / 2 - (hour * reads) / 2;
    usize::try_from(slots).unwrap_or(in_turn)
}

/// Allocates each service's metric budget fairly across the project (`getMetricReadsByOwner`).
pub fn metric_reads_by_owner(
    metrics_by_owner: &HashMap<String, usize>,
    share: usize,
    total: usize,
    turn: u64,
) -> HashMap<String, usize> {
    let mut owners: Vec<&String> = metrics_by_owner.keys().collect();
    owners.sort();
    let mut reads: HashMap<String, usize> = HashMap::new();
    let share = share.max(1);
    let mut spare = total.max(1);

    for owner in &owners {
        let count = metrics_by_owner.get(*owner).copied().unwrap_or(0);
        let own = count.min(share);
        reads.insert((*owner).clone(), own);
        spare = spare.saturating_sub(own);
    }

    if spare == 0 || owners.is_empty() {
        return reads;
    }

    let start = usize::try_from(turn % (owners.len() as u64)).unwrap_or(0);
    let mut any_waiting = true;
    while spare > 0 && any_waiting {
        any_waiting = false;
        for step in 0..owners.len() {
            if spare == 0 {
                break;
            }
            let owner = owners[(start + step) % owners.len()];
            let have = metrics_by_owner.get(owner).copied().unwrap_or(0);
            let cur = reads.get(owner).copied().unwrap_or(0);
            if cur < have {
                reads.insert(owner.clone(), cur + 1);
                spare -= 1;
                any_waiting = true;
            }
        }
    }
    reads
}

/// Planned metric reads plus updated rotation cursors per service (`MetricScanPlan`).
#[derive(Debug, Default)]
pub struct MetricScanPlan {
    pub metrics: Vec<MetricToRead>,
    pub cursors: HashMap<String, u64>,
    pub new_metrics_read: HashMap<String, usize>,
    pub extra_reads: HashMap<String, usize>,
}

/// Plans which metrics to sample per service (busiest half + new metrics + rotation ring)
/// (`planMetricsToRead`).
pub fn plan_metrics_to_read(
    metrics: &[MetricToRead],
    per_owner_cap: usize,
    total: usize,
    turn: u64,
    new_since: Option<DateTime<Utc>>,
    cursors: &HashMap<String, u64>,
) -> MetricScanPlan {
    let mut by_owner: BTreeMap<String, Vec<&MetricToRead>> = BTreeMap::new();
    for m in metrics {
        by_owner
            .entry(m.owner_id.to_lowercase())
            .or_default()
            .push(m);
    }
    let mut plan = MetricScanPlan::default();
    if by_owner.is_empty() {
        return plan;
    }

    let per_owner = (total / by_owner.len()).min(per_owner_cap.max(1)).max(1);
    let metrics_by_owner: HashMap<String, usize> =
        by_owner.iter().map(|(k, v)| (k.clone(), v.len())).collect();
    let reads_by_owner = metric_reads_by_owner(&metrics_by_owner, per_owner, total, turn);

    for (owner, owner_metrics) in &by_owner {
        let previous = cursors.get(owner).copied();
        let reads = reads_by_owner.get(owner).copied().unwrap_or(0);
        let extra = reads.saturating_sub(owner_metrics.len().min(per_owner));
        if let Some(prev) = previous {
            plan.cursors.insert(owner.clone(), prev);
        }
        if extra > 0 {
            plan.extra_reads.insert(owner.clone(), extra);
        }
        if owner_metrics.len() <= reads {
            let mut sorted = owner_metrics.clone();
            sorted.sort_by(|a, b| a.metric_name.cmp(&b.metric_name));
            plan.metrics.extend(sorted.into_iter().cloned());
            continue;
        }

        let mut chosen_names: HashSet<&str> = HashSet::new();
        let mut by_points = owner_metrics.clone();
        by_points.sort_by(|a, b| {
            b.points
                .cmp(&a.points)
                .then_with(|| a.metric_name.cmp(&b.metric_name))
        });
        let busiest_count = per_owner / 2;
        for m in by_points.iter().take(busiest_count) {
            chosen_names.insert(m.metric_name.as_str());
        }

        let share_in_turn = per_owner.saturating_sub(chosen_names.len());
        let in_turn = reads.saturating_sub(chosen_names.len());

        let mut ring: Vec<(&MetricToRead, u64)> = owner_metrics
            .iter()
            .map(|&m| (m, metric_rotation_position(&m.metric_name)))
            .collect();
        ring.sort_by(|a, b| {
            a.1.cmp(&b.1)
                .then_with(|| a.0.metric_name.cmp(&b.0.metric_name))
        });

        if let Some(new_since_at) = new_since {
            let new_ones: Vec<&MetricToRead> = ring
                .iter()
                .map(|(m, _)| *m)
                .filter(|m| {
                    !chosen_names.contains(m.metric_name.as_str())
                        && m.first_minute.is_some_and(|first| first >= new_since_at)
                })
                .collect();
            let slots = new_ones.len().min(new_metric_slots(in_turn, turn));
            let start = if new_ones.is_empty() {
                0
            } else {
                let offset = (u128::from(turn) * (share_in_turn as u128)) / 2;
                usize::try_from(offset % (new_ones.len() as u128)).unwrap_or(0)
            };
            for i in 0..slots {
                chosen_names.insert(new_ones[(start + i) % new_ones.len()].metric_name.as_str());
            }
            plan.new_metrics_read.insert(owner.clone(), slots);
        }

        let in_turn_left = reads.saturating_sub(chosen_names.len());
        let from = match previous {
            Some(prev) => ring.iter().position(|(_, pos)| *pos > prev).unwrap_or(0),
            None => 0,
        };
        let mut taken = 0usize;
        for step in 0..ring.len() {
            if taken >= in_turn_left {
                break;
            }
            let (metric, pos) = ring[(from + step) % ring.len()];
            if chosen_names.contains(metric.metric_name.as_str()) {
                continue;
            }
            chosen_names.insert(metric.metric_name.as_str());
            plan.cursors.insert(owner.clone(), pos);
            taken += 1;
        }

        for m in owner_metrics {
            if chosen_names.contains(m.metric_name.as_str()) {
                plan.metrics.push((*m).clone());
            }
        }
    }

    plan
}

// ============================================================================
// Project & Store Scannability Rules (DataSecurityTelemetryScanRule.ts)
// ============================================================================

/// Owners whose telemetry stores turned content scanning off (`TelemetryOwnersNotScanned`).
pub type TelemetryOwnersNotScanned = HashMap<String, HashSet<String>>;

fn is_owner_not_scanned(
    not_scanned: &TelemetryOwnersNotScanned,
    store_kind: &str,
    owner_id: &str,
) -> bool {
    not_scanned
        .get(store_kind)
        .is_some_and(|set| set.contains(&owner_id.to_lowercase()))
}

fn active_statuses() -> Vec<String> {
    ACTIVE_SUBSCRIPTION_STATUSES
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// Lists every project eligible for `DataSecurity:ScanTelemetry` (`listTelemetryScanProjectIds`).
pub async fn telemetry_scan_projects(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let seen_since = now - Duration::minutes(TELEMETRY_SEEN_WINDOW_MINUTES);
    let statuses = active_statuses();
    let mut after = Uuid::nil();
    let mut projects = Vec::new();
    let mut seen = HashSet::new();

    loop {
        let page: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT p."_id"
               FROM "Project" p
               LEFT JOIN "DataSecuritySetting" s
                 ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
               WHERE p."_id" > $1
                 AND COALESCE(s."isTelemetryScanEnabled", true) = true
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($3::text[]))
                 AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($3::text[]))
                 AND (
                   EXISTS (SELECT 1 FROM "Service" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4)
                   OR EXISTS (SELECT 1 FROM "RumApplication" WHERE "projectId" = p."_id" AND "deletedAt" IS NULL AND "lastSeenAt" >= $4)
                 )
               ORDER BY p."_id" ASC
               LIMIT $2"#,
        )
        .bind(after)
        .bind(PROJECTS_PAGE_SIZE)
        .bind(&statuses)
        .bind(seen_since)
        .fetch_all(pool)
        .await?;

        if page.is_empty() {
            break;
        }
        let mut added = 0usize;
        for id in &page {
            if seen.insert(*id) {
                projects.push(*id);
                added += 1;
            }
        }
        if added == 0 || (page.len() as i64) < PROJECTS_PAGE_SIZE {
            break;
        }
        if let Some(&last) = page.last() {
            after = last;
        } else {
            break;
        }
    }

    Ok(projects)
}

/// Whether a project's telemetry may be scanned now (`isProjectTelemetryScannable`).
pub async fn is_project_telemetry_scannable(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<bool, sqlx::Error> {
    let statuses = active_statuses();
    let found: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT p."_id"
           FROM "Project" p
           LEFT JOIN "DataSecuritySetting" s
             ON s."projectId" = p."_id" AND s."deletedAt" IS NULL
           WHERE p."_id" = $1
             AND COALESCE(s."isTelemetryScanEnabled", true) = true
             AND p."deletedAt" IS NULL
             AND p."isBlocked" = false
             AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($2::text[]))
             AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($2::text[]))"#,
    )
    .bind(project_id)
    .bind(&statuses)
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Returns owners whose telemetry store of a kind has `isContentScanEnabled IS NOT TRUE`
/// (`getTelemetryOwnersNotScanned`). Returns `Err` if unreadable or if `>= 50,000` rows.
pub async fn telemetry_owners_not_scanned(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<TelemetryOwnersNotScanned, String> {
    let kinds: Vec<String> = TELEMETRY_KINDS.iter().map(|k| (*k).to_string()).collect();
    let rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT ds."storeKey", ds."kind"
           FROM "DataStore" ds
           WHERE ds."projectId" = $1
             AND ds."deletedAt" IS NULL
             AND ds."kind" = ANY($2::text[])
             AND (ds."isContentScanEnabled" = true) IS NOT TRUE
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&kinds)
    .bind(MAX_TELEMETRY_STORES_NOT_SCANNED)
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;

    if (rows.len() as i64) >= MAX_TELEMETRY_STORES_NOT_SCANNED {
        return Err(format!(
            "The project has {MAX_TELEMETRY_STORES_NOT_SCANNED} or more telemetry stores whose content scanning is off, so the scan cannot tell which services to leave out."
        ));
    }

    let mut not_scanned: TelemetryOwnersNotScanned = HashMap::new();
    for (store_key, store_kind) in rows {
        let (Some(store_key), Some(store_kind)) = (store_key, store_kind) else {
            continue;
        };
        if !TELEMETRY_KINDS.contains(&store_kind.as_str()) {
            continue;
        }
        if let Some(owner_id) = telemetry_store_key_owner(&store_key) {
            not_scanned
                .entry(store_kind)
                .or_default()
                .insert(owner_id.to_lowercase());
        }
    }
    Ok(not_scanned)
}

/// Reads each service's saved metric rotation cursor (`DataSecurityRunner.readMetricCursors`).
pub async fn read_metric_cursors(pool: &PgPool, project_id: Uuid) -> HashMap<String, u64> {
    type MetricCursorRow = (Option<Uuid>, Option<Value>);
    let mut cursors = HashMap::new();
    let rows: Result<Vec<MetricCursorRow>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "serviceId", "contentScanState"
           FROM "DataStore"
           WHERE "projectId" = $1 AND "kind" = $2 AND "deletedAt" IS NULL
           LIMIT 10000"#,
    )
    .bind(project_id)
    .bind(kind::TELEMETRY_METRICS)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for (service_id, state) in rows {
                if let (Some(service_id), Some(cursor)) =
                    (service_id, read_metric_rotation_cursor(state.as_ref()))
                {
                    cursors.insert(service_id.to_string().to_lowercase(), cursor);
                }
            }
        }
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read where project metrics were read up to; each service's turn starts again"
            );
        }
    }
    cursors
}

// ============================================================================
// Core Telemetry Scanner Engine (`scanProjectTelemetry`)
// ============================================================================

/// Result of scanning one telemetry store of one service/RUM application (`TelemetryStoreScan`).
#[derive(Debug, Clone)]
pub struct TelemetryStoreScan {
    pub service_id: String,
    pub service_name: Option<String>,
    pub kind: &'static str,
    pub result: ContentScanResult,
}

#[derive(Debug)]
struct SourceRead {
    label: &'static str,
    records_in_window: u64,
    records_read: u64,
    metrics_read: Option<usize>,
}

struct StoreSample {
    owner_id: String,
    kind: &'static str,
    is_rum_application: bool,
    collector: FieldCollector,
    location_kinds: HashMap<String, DataStoreLocationKind>,
    value_counts: HashMap<String, usize>,
    records_by_location: HashMap<String, Vec<Option<FindingSampleRecord>>>,
    seen_sessions: HashSet<String>,
    reads: Vec<SourceRead>,
    warnings: Vec<String>,
    rows_read: u64,
    bytes_read: u64,
    is_complete: bool,
    too_many_locations: bool,
    out_of_budget: bool,
    metric_cursor: Option<u64>,
    new_metrics_read: usize,
    extra_metric_reads: usize,
    max_values_per_location: usize,
    is_distinct_values: bool,
    seen_values: HashMap<String, HashSet<String>>,
}

impl StoreSample {
    fn new(
        owner_id: String,
        kind: &'static str,
        is_rum_application: bool,
        max_values_per_location: usize,
        is_distinct_values: bool,
    ) -> Self {
        Self {
            owner_id,
            kind,
            is_rum_application,
            collector: FieldCollector::new(FieldCollectorLimits {
                max_fields: TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE,
                max_values_per_field: max_values_per_location,
                max_value_length: TELEMETRY_SCAN_MAX_CONVERSATION_VALUE_LENGTH,
                ..FieldCollectorLimits::default()
            }),
            location_kinds: HashMap::new(),
            value_counts: HashMap::new(),
            records_by_location: HashMap::new(),
            seen_sessions: HashSet::new(),
            reads: Vec::new(),
            warnings: Vec::new(),
            rows_read: 0,
            bytes_read: 0,
            is_complete: true,
            too_many_locations: false,
            out_of_budget: false,
            metric_cursor: None,
            new_metrics_read: 0,
            extra_metric_reads: 0,
            max_values_per_location,
            is_distinct_values,
            seen_values: HashMap::new(),
        }
    }

    fn warn(&mut self, msg: String) {
        if !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }

    fn add_value(
        &mut self,
        location: &str,
        location_kind: DataStoreLocationKind,
        value: &str,
        bytes_left: &mut u64,
        record: Option<FindingSampleRecord>,
    ) {
        if value.is_empty() {
            return;
        }
        if !self.location_kinds.contains_key(location) {
            if self.location_kinds.len() >= TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE {
                self.too_many_locations = true;
                return;
            }
            self.location_kinds
                .insert(location.to_string(), location_kind);
        }
        if self.is_distinct_values {
            let seen = self.seen_values.entry(location.to_string()).or_default();
            if !seen.insert(value.to_string()) {
                return;
            }
        }
        let count = self.value_counts.get(location).copied().unwrap_or(0);
        if count >= self.max_values_per_location {
            return;
        }
        let value_len = value.encode_utf16().count() as u64;
        if *bytes_left < value_len {
            self.out_of_budget = true;
            *bytes_left = 0;
            return;
        }
        *bytes_left -= value_len;
        self.bytes_read += value_len;
        self.value_counts.insert(location.to_string(), count + 1);
        self.collector
            .add_value(&JsString::from(location), FieldValue::from(value));
        self.records_by_location
            .entry(location.to_string())
            .or_default()
            .push(record);
    }
}

struct ScanState<'a> {
    window: TelemetryReadWindow,
    setup: &'a ScanSetup,
    per_owner_limit: usize,
    max_owners: usize,
    bytes_left: u64,
    stores: Vec<(String, StoreSample)>,
    store_index: HashMap<String, usize>,
    owners_not_scanned: &'a TelemetryOwnersNotScanned,
    metric_names_as_keys: HashMap<String, bool>,
    metric_cursors: &'a HashMap<String, u64>,
    listed_with: HashMap<TelemetrySampleSource, Vec<TelemetrySampleSource>>,
    owners_listed: HashMap<TelemetrySampleSource, Result<Vec<Map<String, Value>>, String>>,
}

impl<'a> ScanState<'a> {
    fn sample_mut(&mut self, source: SourceDefinition, owner_id: &str) -> &mut StoreSample {
        let key = format!("{}|{}", source.store_kind, owner_id.to_lowercase());
        if let Some(&idx) = self.store_index.get(&key) {
            return &mut self.stores[idx].1;
        }
        let sample = StoreSample::new(
            owner_id.to_string(),
            source.store_kind,
            source.owner != SampleOwner::Service,
            self.per_owner_limit,
            source.source == TelemetrySampleSource::Metrics,
        );
        let idx = self.stores.len();
        self.stores.push((key.clone(), sample));
        self.store_index.insert(key, idx);
        &mut self.stores[idx].1
    }

    fn is_metric_key(&mut self, metric_name: &str) -> bool {
        if let Some(&cached) = self.metric_names_as_keys.get(metric_name) {
            return cached;
        }
        let safe = is_metric_name_a_key(metric_name, &self.setup.custom_detectors);
        self.metric_names_as_keys
            .insert(metric_name.to_string(), safe);
        safe
    }
}

fn excluded_owners_for(
    source: SourceDefinition,
    not_scanned: &TelemetryOwnersNotScanned,
    restricted: &HashSet<String>,
) -> Vec<String> {
    let mut excluded: HashSet<String> = not_scanned
        .get(source.store_kind)
        .cloned()
        .unwrap_or_default();
    if source.source.is_service_spans() {
        excluded.extend(restricted.iter().cloned());
    }
    let mut out: Vec<String> = excluded.into_iter().collect();
    out.sort();
    out
}

fn read_newest_times(value: Option<&Value>) -> Vec<String> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.iter()
        .map(|v| read_text(Some(v)))
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .collect()
}

fn per_owner_cap(source: SourceDefinition, per_owner_limit: usize, owner_count: usize) -> usize {
    let max_records = if source.source == TelemetrySampleSource::AiConversations {
        TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ
    } else {
        TELEMETRY_SCAN_MAX_RECORDS_PER_READ
    };
    (max_records / owner_count.max(1))
        .min(per_owner_limit.max(1))
        .max(1)
}

async fn has_rum_applications(pool: &PgPool, project_id: Uuid) -> bool {
    match sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "RumApplication" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    {
        Ok(found) => found.is_some(),
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read whether project has a RUM application; its RUM telemetry is listed all the same"
            );
            true
        }
    }
}

async fn list_owners_for_source(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
    restricted: &HashSet<String>,
) -> Result<Vec<Map<String, Value>>, String> {
    if let Some(cached) = state.owners_listed.remove(&source.source) {
        return cached;
    }

    let settings = telemetry_query_settings();
    if let Some(later) = state.listed_with.get(&source.source).cloned() {
        let mut group = vec![source.source];
        group.extend(later);
        let group_with_exclusions: Vec<(TelemetrySampleSource, Vec<String>)> = group
            .iter()
            .map(|&s| {
                (
                    s,
                    excluded_owners_for(s.definition(), state.owners_not_scanned, restricted),
                )
            })
            .collect();
        let newest = source.reads_keys_first.then_some(state.per_owner_limit);
        if let Some(stmt) = build_telemetry_owners_of_table_statement(
            state.window,
            &group_with_exclusions,
            state.max_owners,
            newest,
        ) {
            match clickhouse
                .query_statement_json_values(&stmt, &settings)
                .await
            {
                Ok(rows) => {
                    let mut split = split_owners_by_source(&rows, &group);
                    let mine = split.remove(&source.source).unwrap_or_default();
                    for (other_src, other_rows) in split {
                        state.owners_listed.insert(other_src, Ok(other_rows));
                    }
                    return Ok(mine);
                }
                Err(error) => {
                    let msg = error.to_string();
                    for &other_src in &group[1..] {
                        state.owners_listed.insert(other_src, Err(msg.clone()));
                    }
                    return Err(msg);
                }
            }
        }
    }

    let excluded = excluded_owners_for(source, state.owners_not_scanned, restricted);
    let newest = source.reads_keys_first.then_some(state.per_owner_limit);
    let stmt = build_telemetry_owners_statement(
        state.window,
        source.source,
        &excluded,
        state.max_owners,
        newest,
    );
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|v| v.as_object().cloned())
        .collect())
}

async fn sample_source(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
    restricted: &HashSet<String>,
) {
    let owners_rows = match list_owners_for_source(clickhouse, source, state, restricted).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                source = source.source.as_str(),
                %error,
                "DataSecurity: could not list telemetry owners"
            );
            return;
        }
    };

    let mut owner_ids: Vec<String> = Vec::new();
    let mut counts_by_owner: HashMap<String, u64> = HashMap::new();
    let mut times_by_owner: HashMap<String, Vec<String>> = HashMap::new();

    for row in &owners_rows {
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(state.owners_not_scanned, source.store_kind, &lower)
            || (source.source.is_service_spans() && restricted.contains(&lower))
        {
            continue;
        }
        let records = read_count(row.get("records"));
        if records == 0 {
            continue;
        }
        owner_ids.push(owner_id.clone());
        counts_by_owner.insert(lower.clone(), records);
        if source.reads_keys_first {
            times_by_owner.insert(lower, read_newest_times(row.get("newestTimes")));
        }
    }

    if owner_ids.is_empty() {
        return;
    }

    let per_owner = per_owner_cap(source, state.per_owner_limit, owner_ids.len());
    let max_records = if source.source == TelemetrySampleSource::AiConversations {
        TELEMETRY_SCAN_MAX_CONVERSATIONS_PER_READ
    } else {
        TELEMETRY_SCAN_MAX_RECORDS_PER_READ
    };
    let mut record_times: Vec<String> = Vec::new();
    if source.reads_keys_first {
        let mut seen_times: HashSet<String> = HashSet::new();
        for owner_id in &owner_ids {
            if let Some(times) = times_by_owner.get(&owner_id.to_lowercase()) {
                for t in times.iter().take(per_owner) {
                    if seen_times.insert(t.clone()) {
                        record_times.push(t.clone());
                    }
                }
            }
        }
        if record_times.is_empty() {
            return;
        }
    }

    let caps = TelemetrySampleCaps::for_source(source.source, None);
    let stmt = build_telemetry_sample_statement(
        state.window,
        source.source,
        &owner_ids,
        per_owner,
        max_records,
        caps,
        &record_times,
    );
    let rows = match clickhouse
        .query_statement_json_values(&stmt, &telemetry_query_settings())
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                source = source.source.as_str(),
                %error,
                "DataSecurity: could not sample telemetry records"
            );
            let warning = format!(
                "Could not read {} during this telemetry scan.",
                source.label
            );
            for owner_id in &owner_ids {
                let sample = state.sample_mut(source, owner_id);
                sample.is_complete = false;
                sample.warn(warning.clone());
            }
            return;
        }
    };

    let mut read_by_owner: HashMap<String, u64> = HashMap::new();
    for val in &rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(state.owners_not_scanned, source.store_kind, &lower)
            || (source.source.is_service_spans() && restricted.contains(&lower))
        {
            continue;
        }
        let record_ref = read_sample_record(row);
        let extracted = read_telemetry_record_values(source.source, row, caps);
        let mut bytes_left = state.bytes_left;
        let sample = state.sample_mut(source, &owner_id);
        if source.source == TelemetrySampleSource::RumSessions {
            let sid = read_text(row.get("readSessionId"));
            if !sid.is_empty() && !sample.seen_sessions.insert(sid) {
                continue;
            }
        }
        sample.rows_read += 1;
        *read_by_owner.entry(lower).or_insert(0) += 1;
        for item in extracted {
            sample.add_value(
                &item.location,
                item.location_kind,
                &item.value,
                &mut bytes_left,
                record_ref.clone(),
            );
        }
        state.bytes_left = bytes_left;
        if state.bytes_left == 0 {
            break;
        }
    }

    for owner_id in &owner_ids {
        let lower = owner_id.to_lowercase();
        let records_in_window = counts_by_owner.get(&lower).copied().unwrap_or(0);
        let records_read = read_by_owner.get(&lower).copied().unwrap_or(0);
        let sample = state.sample_mut(source, owner_id);
        sample.reads.push(SourceRead {
            label: source.label,
            records_in_window,
            records_read,
            metrics_read: None,
        });
    }
}

fn parse_metrics_rows(rows: &[Value], from_rollup: bool) -> Vec<MetricToRead> {
    let mut metrics = Vec::new();
    for val in rows {
        let Some(obj) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(obj.get("ownerId"));
        let metric_name = read_text(obj.get("metricName"));
        if !is_js_uuid(&owner_id) || metric_name.is_empty() {
            continue;
        }
        let points = read_count(obj.get("points"));
        let newest_secs = read_count(obj.get("newestMinute"));
        let newest_minute_points = read_count(obj.get("newestMinutePoints"));
        if points == 0 || newest_secs == 0 {
            continue;
        }
        let Some(newest_minute) = DateTime::<Utc>::from_timestamp(newest_secs as i64, 0) else {
            continue;
        };
        let first_minute = if from_rollup {
            let first_secs = read_count(obj.get("firstMinute"));
            (first_secs > 0)
                .then(|| DateTime::<Utc>::from_timestamp(first_secs as i64, 0))
                .flatten()
        } else {
            None
        };
        metrics.push(MetricToRead {
            owner_id,
            metric_name,
            points,
            newest_minute,
            newest_minute_points,
            first_minute,
        });
    }
    metrics
}

async fn sample_metrics(
    clickhouse: &ClickHouseClient,
    source: SourceDefinition,
    state: &mut ScanState<'_>,
) {
    let excluded = excluded_owners_for(source, state.owners_not_scanned, &HashSet::new());
    let owners_stmt = build_telemetry_owners_statement(
        state.window,
        TelemetrySampleSource::Metrics,
        &excluded,
        state.max_owners,
        None,
    );
    let settings = telemetry_query_settings();
    let owners_rows = match clickhouse
        .query_statement_json_values(&owners_stmt, &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                project_id = %state.window.project_id,
                %error,
                "DataSecurity: could not list metric owners"
            );
            return;
        }
    };

    let mut owner_ids: Vec<String> = Vec::new();
    let mut counts_by_owner: HashMap<String, u64> = HashMap::new();
    for val in &owners_rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(state.owners_not_scanned, source.store_kind, &lower) {
            continue;
        }
        let records = read_count(row.get("records"));
        if records == 0 {
            continue;
        }
        owner_ids.push(owner_id);
        counts_by_owner.insert(lower, records);
    }
    if owner_ids.is_empty() {
        return;
    }

    // Try per-minute rollup first; fall back to MetricItemV3 if rollup is unavailable or empty.
    let rollup_stmt = build_telemetry_metrics_statement(
        state.window,
        &owner_ids,
        TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER,
        TELEMETRY_SCAN_MAX_METRICS_LISTED,
        true,
    );
    let (metrics_list, from_rollup) = match clickhouse
        .query_statement_json_values(&rollup_stmt, &settings)
        .await
    {
        Ok(rows) if !rows.is_empty() => (parse_metrics_rows(&rows, true), true),
        Ok(_) | Err(_) => {
            let fallback_stmt = build_telemetry_metrics_statement(
                state.window,
                &owner_ids,
                TELEMETRY_SCAN_MAX_METRICS_LISTED_PER_OWNER,
                TELEMETRY_SCAN_MAX_METRICS_LISTED,
                false,
            );
            match clickhouse
                .query_statement_json_values(&fallback_stmt, &settings)
                .await
            {
                Ok(rows) => (parse_metrics_rows(&rows, false), false),
                Err(error) => {
                    tracing::error!(
                        project_id = %state.window.project_id,
                        %error,
                        "DataSecurity: could not list metrics for telemetry scan"
                    );
                    return;
                }
            }
        }
    };

    if metrics_list.is_empty() {
        return;
    }

    let plan = plan_metrics_to_read(
        &metrics_list,
        TELEMETRY_SCAN_METRIC_SHARE_PER_OWNER,
        TELEMETRY_SCAN_MAX_METRICS_PER_READ,
        metric_turn(state.window.until),
        from_rollup.then(|| new_metric_since(state.window.until)),
        state.metric_cursors,
    );

    let mut planned_count_by_owner: HashMap<String, usize> = HashMap::new();
    let mut ordinary: Vec<MetricToRead> = Vec::new();
    let mut large: Vec<MetricToRead> = Vec::new();
    for m in plan.metrics {
        *planned_count_by_owner
            .entry(m.owner_id.to_lowercase())
            .or_insert(0) += 1;
        if m.newest_minute_points > TELEMETRY_SCAN_MAX_BATCHED_METRIC_POINTS {
            large.push(m);
        } else {
            ordinary.push(m);
        }
    }

    let caps = TelemetrySampleCaps::for_source(TelemetrySampleSource::Metrics, None);
    let per_metric = TELEMETRY_SCAN_MAX_SERIES_PER_METRIC.min(state.per_owner_limit.max(1));
    let mut read_by_owner: HashMap<String, u64> = HashMap::new();

    for chunk in ordinary.chunks(TELEMETRY_SCAN_METRICS_PER_STATEMENT) {
        if Utc::now() >= state.setup.limits.deadline || state.bytes_left == 0 {
            break;
        }
        let stmt = build_telemetry_metric_sample_statement(
            state.window,
            chunk,
            per_metric,
            caps,
            &state.setup.custom_detectors,
        );
        match clickhouse
            .query_statement_json_values(&stmt, &settings)
            .await
        {
            Ok(rows) => {
                ingest_metric_rows(source, &rows, caps, state, &mut read_by_owner);
            }
            Err(error) => {
                tracing::error!(
                    project_id = %state.window.project_id,
                    %error,
                    "DataSecurity: could not sample metrics batch"
                );
            }
        }
    }

    for chunk in large.chunks(TELEMETRY_SCAN_LARGE_METRICS_PER_STATEMENT) {
        if Utc::now() >= state.setup.limits.deadline || state.bytes_left == 0 {
            break;
        }
        let stmt = build_telemetry_large_metric_sample_statement(
            state.window,
            chunk,
            per_metric,
            caps,
            &state.setup.custom_detectors,
        );
        match clickhouse
            .query_statement_json_values(&stmt, &settings)
            .await
        {
            Ok(rows) => {
                ingest_metric_rows(source, &rows, caps, state, &mut read_by_owner);
            }
            Err(error) => {
                tracing::error!(
                    project_id = %state.window.project_id,
                    %error,
                    "DataSecurity: could not sample large metrics batch"
                );
            }
        }
    }

    for owner_id in &owner_ids {
        let lower = owner_id.to_lowercase();
        let records_in_window = counts_by_owner.get(&lower).copied().unwrap_or(0);
        let records_read = read_by_owner.get(&lower).copied().unwrap_or(0);
        let metrics_read = planned_count_by_owner.get(&lower).copied().unwrap_or(0);
        let cursor = plan.cursors.get(&lower).copied();
        let new_read = plan.new_metrics_read.get(&lower).copied().unwrap_or(0);
        let extra = plan.extra_reads.get(&lower).copied().unwrap_or(0);
        let sample = state.sample_mut(source, owner_id);
        sample.metric_cursor = cursor;
        sample.new_metrics_read = new_read;
        sample.extra_metric_reads = extra;
        sample.reads.push(SourceRead {
            label: source.label,
            records_in_window,
            records_read,
            metrics_read: Some(metrics_read),
        });
    }
}

fn ingest_metric_rows(
    source: SourceDefinition,
    rows: &[Value],
    caps: TelemetrySampleCaps,
    state: &mut ScanState<'_>,
    read_by_owner: &mut HashMap<String, u64>,
) {
    for val in rows {
        let Some(row) = val.as_object() else {
            continue;
        };
        let owner_id = read_text(row.get("ownerId"));
        if !is_js_uuid(&owner_id) {
            continue;
        }
        let lower = owner_id.to_lowercase();
        if is_owner_not_scanned(state.owners_not_scanned, source.store_kind, &lower) {
            continue;
        }
        let mut record_ref = read_sample_record(row);
        let metric_name = read_text(row.get("readMetricName"));
        if !metric_name.is_empty() && !state.is_metric_key(&metric_name) {
            if let Some(rec) = record_ref.as_mut() {
                rec.metric_name = None;
            }
        }
        let extracted = read_telemetry_record_values(TelemetrySampleSource::Metrics, row, caps);
        let mut bytes_left = state.bytes_left;
        let sample = state.sample_mut(source, &owner_id);
        sample.rows_read += 1;
        *read_by_owner.entry(lower).or_insert(0) += 1;
        for item in extracted {
            // Never keep metricName on a finding in the metric's own name.
            let rec = if item.location == METRIC_NAME_LOCATION {
                record_ref.as_ref().map(|r| FindingSampleRecord {
                    metric_name: None,
                    ..r.clone()
                })
            } else {
                record_ref.clone()
            };
            sample.add_value(
                &item.location,
                item.location_kind,
                &item.value,
                &mut bytes_left,
                rec,
            );
        }
        state.bytes_left = bytes_left;
        if state.bytes_left == 0 {
            break;
        }
    }
}

async fn read_owner_names(
    pool: &PgPool,
    project_id: Uuid,
    stores: &[(String, StoreSample)],
) -> HashMap<String, String> {
    let mut service_ids: Vec<Uuid> = Vec::new();
    let mut rum_ids: Vec<Uuid> = Vec::new();
    for (_, sample) in stores {
        let Ok(id) = Uuid::parse_str(&sample.owner_id) else {
            continue;
        };
        if sample.is_rum_application {
            if !rum_ids.contains(&id) {
                rum_ids.push(id);
            }
        } else if !service_ids.contains(&id) {
            service_ids.push(id);
        }
    }

    let mut names = HashMap::new();
    if !service_ids.is_empty() {
        if let Ok(rows) = sqlx::query_as::<_, (Uuid, Option<String>)>(
            r#"SELECT "_id", "name" FROM "Service"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&service_ids)
        .fetch_all(pool)
        .await
        {
            for (id, name) in rows {
                if let Some(name) = name.filter(|s| !s.trim().is_empty()) {
                    names.insert(id.to_string().to_lowercase(), name);
                }
            }
        }
    }
    if !rum_ids.is_empty() {
        if let Ok(rows) = sqlx::query_as::<_, (Uuid, Option<String>)>(
            r#"SELECT "_id", "name" FROM "RumApplication"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&rum_ids)
        .fetch_all(pool)
        .await
        {
            for (id, name) in rows {
                if let Some(name) = name.filter(|s| !s.trim().is_empty()) {
                    names.insert(id.to_string().to_lowercase(), name);
                }
            }
        }
    }
    names
}

fn sample_records_by_data_type(
    classifications: &[ou_data_classifier::FieldClassification],
    records: Option<&[Option<FindingSampleRecord>]>,
    value_count: usize,
) -> BTreeMap<String, Vec<FindingSampleRecord>> {
    let mut by_type = BTreeMap::new();
    let Some(records) = records.filter(|r| r.len() == value_count) else {
        return by_type;
    };
    for classification in classifications {
        let mut kept = Vec::new();
        let mut seen = HashSet::new();
        for &idx in classification
            .matched_value_indexes
            .as_deref()
            .unwrap_or(&[])
        {
            if kept.len() >= MAX_FINDING_SAMPLE_RECORDS {
                break;
            }
            let Some(Some(rec)) = records.get(idx) else {
                continue;
            };
            if seen.insert(finding_sample_record_key(rec)) {
                kept.push(rec.clone());
            }
        }
        by_type.insert(classification.found.data_type_id.clone(), kept);
    }
    by_type
}

const MAX_UNPLACED_ATTRIBUTES_PER_SERVICE: usize = 50;

const TELEMETRY_ATTRIBUTE_BASES: &[&str] = &[
    "attributes.",
    "logs.attributes.",
    "spans.attributes.",
    "sessions.attributes.",
    RUM_SESSION_TAGS_PREFIX,
    "sessions.identifiedUserTraits.",
];

const CONVENTION_ATTRIBUTE_NAMESPACES: &[&str] = &[
    "oneuptime",
    "otel",
    "telemetry",
    "service",
    "deployment",
    "host",
    "os",
    "process",
    "container",
    "k8s",
    "cloud",
    "faas",
    "aws",
    "azure",
    "gcp",
    "heroku",
    "device",
    "browser",
    "webengine",
    "code",
    "thread",
    "log",
    "http",
    "url",
    "net",
    "network",
    "server",
    "client",
    "user_agent",
    "rpc",
    "db",
    "messaging",
    "exception",
    "error",
    "event",
    "gen_ai",
    "feature_flag",
    "tls",
    "dns",
    "system",
    "process_runtime",
    "jvm",
    "nodejs",
    "v8js",
    "go",
    "dotnet",
];

fn get_telemetry_attribute_key(location: &str) -> Option<&str> {
    let mut key: Option<&str> = None;
    for base in TELEMETRY_ATTRIBUTE_BASES {
        if let Some(rest) = location.strip_prefix(base) {
            key = Some(rest);
            break;
        }
    }
    if key.is_none() {
        if let Some(after_events) = location.strip_prefix("events.") {
            if let Some(dot) = after_events.find('.') {
                key = Some(&after_events[dot + 1..]);
            }
        }
    }
    if let Some(k) = key {
        let stripped = k.strip_prefix("resource.").unwrap_or(k);
        if !stripped.is_empty() {
            return Some(stripped);
        }
    }
    None
}

fn is_convention_attribute_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let namespace = lower.split('.').next().unwrap_or("");
    CONVENTION_ATTRIBUTE_NAMESPACES.contains(&namespace)
}

fn describe_unplaced_attribute(
    location: &str,
    location_kind: DataStoreLocationKind,
    values: &[FieldValue],
    neighbours: &[&str],
) -> Option<UnplacedField> {
    let is_attribute = location_kind == DataStoreLocationKind::Attribute
        || (location_kind == DataStoreLocationKind::Field && location != METRIC_NAME_LOCATION);
    if !is_attribute {
        return None;
    }
    if let Some(key) = get_telemetry_attribute_key(location) {
        if is_convention_attribute_key(key) {
            return None;
        }
    }
    describe_unplaced_field(location, values, neighbours, location_kind.as_str())
}

fn share_unplaced_attributes(stores: &[Vec<UnplacedField>], max: usize) -> Vec<Vec<UnplacedField>> {
    let mut queues: Vec<std::collections::VecDeque<UnplacedField>> = stores
        .iter()
        .map(|fields| {
            let mut sorted = fields.clone();
            sorted.sort_by(|a, b| {
                b.value_count
                    .cmp(&a.value_count)
                    .then_with(|| a.location.cmp(&b.location))
            });
            std::collections::VecDeque::from(sorted)
        })
        .collect();
    let mut shared: Vec<Vec<UnplacedField>> = vec![Vec::new(); stores.len()];
    let mut given = 0usize;
    let mut any_left = true;
    while any_left && given < max {
        any_left = false;
        for index in 0..queues.len() {
            if given >= max {
                break;
            }
            let Some(next) = queues[index].pop_front() else {
                continue;
            };
            any_left = true;
            if shared[index].len() < MAX_UNPLACED_FIELDS_PER_SCAN {
                shared[index].push(next);
                given += 1;
            }
        }
    }
    shared
}

fn share_unplaced_attributes_by_owner(scans: &mut [TelemetryStoreScan]) {
    let mut by_owner: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, scan) in scans.iter().enumerate() {
        by_owner
            .entry(scan.service_id.to_lowercase())
            .or_default()
            .push(index);
    }
    for indices in by_owner.values() {
        let inputs: Vec<Vec<UnplacedField>> = indices
            .iter()
            .map(|&idx| scans[idx].result.unplaced_fields.clone())
            .collect();
        let shared = share_unplaced_attributes(&inputs, MAX_UNPLACED_ATTRIBUTES_PER_SERVICE);
        for (&idx, chosen) in indices.iter().zip(shared) {
            scans[idx].result.unplaced_fields = chosen;
        }
    }
}

fn finalize_sample(
    sample: StoreSample,
    setup: &ScanSetup,
    shadow_detectors: &[ShadowDetector],
) -> ContentScanResult {
    let collected = sample.collector.fields();
    let mut locations: Vec<LocationFindings> = Vec::new();
    let mut fingerprints = FingerprintAccumulator::new(&setup.fingerprint_key);
    let mut plaintext_password_fields: Vec<String> = Vec::new();
    let mut shadow_counts = ShadowCounts::new();
    let mut unplaced_fields: Vec<UnplacedField> = Vec::new();
    let neighbour_names_owned: Vec<String> = sample.location_kinds.keys().cloned().collect();
    let neighbour_refs: Vec<&str> = neighbour_names_owned.iter().map(String::as_str).collect();

    let field_options = FieldOptions {
        max_matched_value_indexes: MAX_FINDING_SAMPLE_RECORDS,
        ..FieldOptions::default()
    };

    for field in collected {
        let path = field.path.to_string();
        count_shadow_field(&mut shadow_counts, shadow_detectors, &path, &field.values);
        let classifications =
            classify_field_with(&path, &field.values, &setup.scanner, &field_options);
        if !classifications.is_empty() {
            for classification in &classifications {
                if classification.found.confidence == DataConfidence::High
                    && !classification.is_free_text
                {
                    for val in &field.values {
                        if let FieldValue::Text(text) = val {
                            let raw = text.to_string();
                            fingerprints.add(
                                &classification.found.data_type_id,
                                &raw,
                                classification.found.confidence,
                            );
                        }
                    }
                }
            }
            let location_kind = sample
                .location_kinds
                .get(&path)
                .copied()
                .unwrap_or(DataStoreLocationKind::Attribute);
            let sample_records = sample_records_by_data_type(
                &classifications,
                sample.records_by_location.get(&path).map(Vec::as_slice),
                field.values.len(),
            );
            locations.push(LocationFindings {
                location: path,
                location_kind,
                classifications,
                sample_records: Some(sample_records),
            });
            continue;
        }

        let location_kind = sample
            .location_kinds
            .get(&path)
            .copied()
            .unwrap_or(DataStoreLocationKind::Attribute);
        if let Some(unplaced) =
            describe_unplaced_attribute(&path, location_kind, &field.values, &neighbour_refs)
        {
            unplaced_fields.push(unplaced);
        }
    }

    let password_fields = find_plaintext_password_fields(collected);
    for field in password_fields
        .into_iter()
        .take(MAX_PLAINTEXT_PASSWORD_FIELDS)
    {
        plaintext_password_fields.push(field.to_string());
    }

    let mut read_log: Vec<String> = Vec::new();
    let mut total_window_records = 0u64;
    for r in &sample.reads {
        total_window_records = total_window_records.saturating_add(r.records_in_window);
        if read_log.len() < MAX_READ_LOG_ENTRIES {
            let line = match r.metrics_read {
                Some(m) => format!(
                    "{} {} read across {} metrics ({} in window)",
                    r.records_read, r.label, m, r.records_in_window
                ),
                None => format!(
                    "{} {} read ({} in window)",
                    r.records_read, r.label, r.records_in_window
                ),
            };
            read_log.push(line);
        }
    }

    let mut warnings = sample.warnings;
    let mut is_complete = sample.is_complete;
    if sample.too_many_locations {
        is_complete = false;
        warnings.push(format!(
            "More than {TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE} distinct telemetry attributes were seen; only the first {TELEMETRY_SCAN_MAX_LOCATIONS_PER_STORE} were classified."
        ));
    }
    if sample.out_of_budget {
        is_complete = false;
        warnings.push(
            "The telemetry scan reached its byte budget before every record was read.".to_string(),
        );
    }

    let next_state = sample.metric_cursor.map(|cursor| {
        let mut state = Map::new();
        state.insert(METRIC_ROTATION_CURSOR_STATE_KEY.to_string(), json!(cursor));
        state
    });

    ContentScanResult {
        locations,
        read_log,
        objects_read: sample.reads.len() as u64,
        rows_read: sample.rows_read,
        bytes_read: sample.bytes_read,
        warnings,
        fingerprints: fingerprints.fingerprints(),
        plaintext_password_fields,
        estimated_records: (total_window_records > 0).then_some(total_window_records as i64),
        is_complete,
        next_state,
        posture: None,
        unplaced_fields,
        shadow_counts: if shadow_detectors.is_empty() {
            BTreeMap::new()
        } else {
            shadow_counts
        },
    }
}

/// Scans one project's ClickHouse telemetry over `[since, until]` (`scanProjectTelemetry`).
#[allow(clippy::too_many_arguments)]
pub async fn scan_project_telemetry(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    sample_size: usize,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    setup: &ScanSetup,
    owners_not_scanned: &TelemetryOwnersNotScanned,
    metric_cursors: &HashMap<String, u64>,
) -> Vec<TelemetryStoreScan> {
    let earliest = until - Duration::hours(TELEMETRY_SCAN_MAX_WINDOW_IN_HOURS);
    let effective_since = since.max(earliest);
    if effective_since >= until {
        return Vec::new();
    }

    let per_owner_limit = sample_size
        .max(1)
        .min(if setup.limits.max_rows_per_table > 0 {
            setup.limits.max_rows_per_table
        } else {
            TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER
        })
        .min(TELEMETRY_SCAN_MAX_SAMPLE_PER_OWNER);
    let max_owners = TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL.min(if setup.limits.max_tables > 0 {
        setup.limits.max_tables
    } else {
        TELEMETRY_SCAN_MAX_OWNERS_PER_SIGNAL
    });
    let bytes_left = if setup.limits.max_bytes_total > 0 {
        setup.limits.max_bytes_total
    } else {
        DEFAULT_BYTES_PER_SCAN
    };

    let scope_store = PgResourceScopeStore::new(pool.clone());
    let restricted_services: Option<HashSet<String>> = match scope_store
        .ai_connections(&project_id.to_string())
        .await
    {
        Ok(connections) => Some(
            restricted_ai_services(&connections)
                .into_iter()
                .map(|id| id.to_lowercase())
                .collect(),
        ),
        Err(error) => {
            tracing::warn!(
                %project_id,
                %error,
                "DataSecurity: could not read which AI conversations of project are restricted; its spans are not sampled this time"
            );
            None
        }
    };

    let has_restricted_lookup = restricted_services.is_some();
    let restricted_set = restricted_services.unwrap_or_default();
    let reads_rum = has_rum_applications(pool, project_id).await;
    let is_read = |source: TelemetrySampleSource| -> bool {
        if !reads_rum && source.definition().owner != SampleOwner::Service {
            return false;
        }
        !(!has_restricted_lookup && source.is_service_spans())
    };

    let mut listed_with: HashMap<TelemetrySampleSource, Vec<TelemetrySampleSource>> =
        HashMap::new();
    for group in SOURCES_LISTED_TOGETHER {
        let active: Vec<TelemetrySampleSource> =
            group.iter().copied().filter(|&s| is_read(s)).collect();
        if let Some((&first, later)) = active.split_first() {
            if !later.is_empty() {
                listed_with.insert(first, later.to_vec());
            }
        }
    }

    let mut state = ScanState {
        window: TelemetryReadWindow {
            project_id,
            since: effective_since,
            until,
        },
        setup,
        per_owner_limit,
        max_owners,
        bytes_left,
        stores: Vec::new(),
        store_index: HashMap::new(),
        owners_not_scanned,
        metric_names_as_keys: HashMap::new(),
        metric_cursors,
        listed_with,
        owners_listed: HashMap::new(),
    };

    for source_kind in TelemetrySampleSource::ALL {
        if !is_read(source_kind) {
            continue;
        }
        if Utc::now() >= setup.limits.deadline || state.bytes_left == 0 {
            tracing::warn!(
                %project_id,
                source = source_kind.as_str(),
                "DataSecurity: telemetry scan stopped before reading remaining sources (out of time or bytes)"
            );
            break;
        }
        let def = source_kind.definition();
        if source_kind == TelemetrySampleSource::Metrics {
            sample_metrics(clickhouse, def, &mut state).await;
        } else {
            sample_source(clickhouse, def, &mut state, &restricted_set).await;
        }
    }

    let owner_names = read_owner_names(pool, project_id, &state.stores).await;
    let shadow_detectors_by_store =
        get_telemetry_shadow_detectors(pool, project_id, &setup.allowed_values).await;
    let mut scans: Vec<TelemetryStoreScan> = state
        .stores
        .into_iter()
        .map(|(_, sample)| {
            let service_id = sample.owner_id.clone();
            let store_kind = sample.kind;
            let service_name = owner_names.get(&service_id.to_lowercase()).cloned();
            let store_key = shadow_store_key(store_kind, &service_id);
            let detectors = shadow_detectors_by_store
                .get(&store_key)
                .map_or(&[][..], Vec::as_slice);
            TelemetryStoreScan {
                service_id,
                service_name,
                kind: store_kind,
                result: finalize_sample(sample, setup, detectors),
            }
        })
        .collect();
    share_unplaced_attributes_by_owner(&mut scans);
    scans
}

// ============================================================================
// Job Entrypoint (`DataSecurityRunner.scanTelemetry`)
// ============================================================================

/// Summary returned by [`scan_project_telemetry_job`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryScanOutcome {
    pub stores_scanned: usize,
    pub findings_written: u64,
    pub findings_created: u64,
}

async fn mark_scrubbed(
    pool: &PgPool,
    data_store_id: Uuid,
    store_kind: &str,
    coverage: &ScrubCoverage,
    service_id: &str,
) {
    let rows = match sqlx::query(
        r#"SELECT "_id", "dataTypeId", "location", "isScrubbed", "isFoundByContext", "isFoundByModel"
           FROM "DataStoreFinding"
           WHERE "dataStoreId" = $1 AND "deletedAt" IS NULL
           LIMIT 2000"#,
    )
    .bind(data_store_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::error!(
                %data_store_id,
                %error,
                "DataSecurity: could not read telemetry findings to update scrub status"
            );
            return;
        }
    };

    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let data_type_id = row
            .try_get::<Option<String>, _>("dataTypeId")
            .ok()
            .flatten()
            .unwrap_or_default();
        let location = row
            .try_get::<Option<String>, _>("location")
            .ok()
            .flatten()
            .unwrap_or_default();
        if data_type_id.is_empty() || location.is_empty() {
            continue;
        }
        let was_scrubbed = row
            .try_get::<Option<bool>, _>("isScrubbed")
            .ok()
            .flatten()
            .unwrap_or(false);
        let is_found_by_context = row
            .try_get::<Option<bool>, _>("isFoundByContext")
            .ok()
            .flatten();
        let is_found_by_model = row
            .try_get::<Option<bool>, _>("isFoundByModel")
            .ok()
            .flatten();
        let scrubbed = is_finding_scrubbed(
            coverage,
            &TelemetryFindingReference {
                kind: store_kind,
                data_type_id: &data_type_id,
                location: &location,
                service_id: Some(service_id),
                is_found_by_context,
                is_found_by_model,
            },
        );
        if scrubbed != was_scrubbed {
            if let Err(error) =
                sqlx::query(r#"UPDATE "DataStoreFinding" SET "isScrubbed" = $2 WHERE "_id" = $1"#)
                    .bind(id)
                    .bind(scrubbed)
                    .execute(pool)
                    .await
            {
                tracing::error!(
                    %id,
                    %error,
                    "DataSecurity: could not update isScrubbed on finding"
                );
            }
        }
    }
}

/// Runs `DataSecurity:ScanProjectTelemetry` for one project (`DataSecurityRunner.scanTelemetry`).
pub async fn scan_project_telemetry_job(
    deps: &ExecutorDeps,
    project_id: Uuid,
    started_at: DateTime<Utc>,
) -> Result<TelemetryScanOutcome, String> {
    let Some(clickhouse) = deps.clickhouse.as_ref() else {
        return Ok(TelemetryScanOutcome::default());
    };
    if !is_project_telemetry_scannable(&deps.pool, project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(TelemetryScanOutcome::default());
    }

    let setup = scan_setup(
        &deps.pool,
        project_id,
        deps.service.encryption_secret(),
        started_at,
    )
    .await
    .map_err(|e| e.to_string())?;
    if !setup.is_telemetry_scan_enabled {
        return Ok(TelemetryScanOutcome::default());
    }

    let owners_not_scanned = match telemetry_owners_not_scanned(&deps.pool, project_id).await {
        Ok(map) => map,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not read which telemetry stores turned content scanning off; skipping scan"
            );
            return Ok(TelemetryScanOutcome::default());
        }
    };

    let metric_cursors = read_metric_cursors(&deps.pool, project_id).await;
    let results = scan_project_telemetry(
        &deps.pool,
        clickhouse,
        project_id,
        setup.telemetry_sample_size,
        started_at - Duration::hours(1),
        started_at,
        &setup,
        &owners_not_scanned,
        &metric_cursors,
    )
    .await;

    if results.is_empty() {
        return Ok(TelemetryScanOutcome::default());
    }

    // Re-check switches before writing so anything turned off during the scan wins.
    if !is_project_telemetry_scannable(&deps.pool, project_id)
        .await
        .map_err(|e| e.to_string())?
    {
        return Ok(TelemetryScanOutcome::default());
    }
    let owners_not_scanned_now = match telemetry_owners_not_scanned(&deps.pool, project_id).await {
        Ok(map) => map,
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not re-read switched-off telemetry stores before writing; skipping write"
            );
            return Ok(TelemetryScanOutcome::default());
        }
    };

    let coverage = match scrub_coverage(&deps.pool, project_id).await {
        Ok(cov) => Some(cov),
        Err(error) => {
            tracing::error!(
                %project_id,
                %error,
                "DataSecurity: could not read scrub rules for project; leaving existing isScrubbed marks as they are"
            );
            None
        }
    };

    let mut outcome = TelemetryScanOutcome::default();
    let finished_at = Utc::now();
    let mut should_evaluate = false;

    for item in results {
        let Ok(owner_uuid) = Uuid::parse_str(&item.service_id) else {
            continue;
        };
        if is_owner_not_scanned(&owners_not_scanned_now, item.kind, &item.service_id) {
            continue;
        }
        let owner_name = item.service_name.as_deref().unwrap_or("Service");
        let data_store_id = ensure_telemetry_store(
            &deps.service,
            &deps.pool,
            project_id,
            &TelemetryOwner {
                id: owner_uuid,
                name: owner_name,
            },
            item.kind,
            finished_at,
        )
        .await?;

        let (written, created) = record_telemetry_scan(
            &deps.service,
            &deps.pool,
            ScanOf {
                project_id,
                data_store_id,
                started_at,
            },
            &setup,
            &item.result,
            finished_at,
        )
        .await?;

        outcome.stores_scanned += 1;
        outcome.findings_written += written;
        outcome.findings_created += created;
        should_evaluate = true;

        if let Some(cov) = coverage.as_ref() {
            mark_scrubbed(&deps.pool, data_store_id, item.kind, cov, &item.service_id).await;
        }
        if created > 0 {
            on_new_telemetry_findings(&deps.pool, project_id, data_store_id).await;
        }
    }

    if should_evaluate {
        queue_evaluation(&deps.pool, project_id).await;
    }

    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attribute_keys_fold_numeric_segments_into_brackets() {
        assert_eq!(
            fold_attribute_key("gen_ai.prompt.3.content"),
            "gen_ai.prompt[].content"
        );
        assert_eq!(
            fold_attribute_key("llm.input_messages.0.message.content"),
            "llm.input_messages[].message.content"
        );
        assert_eq!(
            fold_attribute_key("http.request.header.cookie"),
            "http.request.header.cookie"
        );
    }

    #[test]
    fn conversation_content_keys_match_prompt_completion_and_indexed_conventions() {
        assert!(is_conversation_content_key("gen_ai.input.messages"));
        assert!(is_conversation_content_key("gen_ai.prompt.0.content"));
        assert!(!is_conversation_content_key("gen_ai.prompt.0.role"));
        assert!(is_conversation_content_key(
            "llm.output_messages.2.message.content"
        ));
        assert!(!is_conversation_content_key(
            "llm.output_messages.2.message.role"
        ));
        assert!(!is_conversation_content_key("http.method"));
    }

    #[test]
    fn exclusions_match_full_paths_prefixes_and_bare_attribute_keys() {
        let excl = vec!["http.url".to_string(), "attributes.debug".to_string()];
        assert!(is_excluded_location("attributes.http.url", &excl));
        assert!(is_excluded_location(
            "spans.attributes.http.url.query",
            &excl
        ));
        assert!(is_excluded_location("attributes.debug.trace", &excl));
        assert!(!is_excluded_location("attributes.user.email", &excl));
    }

    #[test]
    fn raw_json_value_recovers_truncated_strings() {
        assert_eq!(from_raw_json_value(r#""hello\nworld""#), "hello\nworld");
        assert_eq!(
            from_raw_json_value(r#""cut mid escape\u00"#),
            "cut mid escape"
        );
        assert_eq!(from_raw_json_value("null"), "");
        assert_eq!(from_raw_json_value("42"), "42");
    }

    #[test]
    fn metric_rotation_plan_advances_cursor_round_the_ring() {
        let until = Utc::now();
        let metrics: Vec<MetricToRead> = (0..25)
            .map(|i| MetricToRead {
                owner_id: "00000000-0000-4000-8000-000000000001".to_string(),
                metric_name: format!("app.metric.{i:02}"),
                points: (i + 1) as u64,
                newest_minute: until,
                newest_minute_points: 5,
                first_minute: None,
            })
            .collect();
        let first = plan_metrics_to_read(&metrics, 10, 10, 0, None, &HashMap::new());
        assert_eq!(first.metrics.len(), 10);
        let cursor1 = first
            .cursors
            .get("00000000-0000-4000-8000-000000000001")
            .copied();
        assert!(cursor1.is_some());

        let second = plan_metrics_to_read(&metrics, 10, 10, 1, None, &first.cursors);
        assert_eq!(second.metrics.len(), 10);
        let cursor2 = second
            .cursors
            .get("00000000-0000-4000-8000-000000000001")
            .copied();
        assert_ne!(cursor1, cursor2);
    }

    #[test]
    fn metric_reads_by_owner_redistributes_unused_slots_fairly() {
        let mut counts = HashMap::new();
        counts.insert("svc-a".to_string(), 3);
        counts.insert("svc-b".to_string(), 50);
        let alloc = metric_reads_by_owner(&counts, 10, 20, 0);
        assert_eq!(alloc.get("svc-a"), Some(&3));
        assert_eq!(alloc.get("svc-b"), Some(&17));
    }

    #[test]
    fn telemetry_statements_use_exact_clickhouse_tables_and_conditions() {
        let now = Utc::now();
        let window = TelemetryReadWindow {
            project_id: Uuid::nil(),
            since: now - Duration::hours(1),
            until: now,
        };
        let logs = build_telemetry_owners_statement(
            window,
            TelemetrySampleSource::Logs,
            &[],
            200,
            Some(500),
        );
        assert!(logs.sql.contains("FROM LogItemV3"));
        assert!(logs
            .sql
            .contains("assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry')"));

        let ex = build_telemetry_owners_statement(
            window,
            TelemetrySampleSource::Exceptions,
            &[],
            200,
            Some(500),
        );
        assert!(ex.sql.contains("FROM ExceptionItemV3"));

        let rum = build_telemetry_owners_statement(
            window,
            TelemetrySampleSource::RumSessions,
            &[],
            200,
            None,
        );
        assert!(rum.sql.contains("FROM RumSessionV1"));
        assert!(rum.sql.contains("uniq(sessionId)"));

        let metrics = build_telemetry_metrics_statement(
            window,
            &["00000000-0000-4000-8000-000000000001".to_string()],
            1000,
            20000,
            true,
        );
        assert!(metrics.sql.contains("FROM MetricItemAggMV1m"));
    }
}
