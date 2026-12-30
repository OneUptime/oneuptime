//! Telemetry finding occurrence reader (Node's `TelemetryFindingOccurrences.ts` and
//! `DataSecurityAPI.getFindingOccurrences` / `canReadTelemetryOf` at `9d77202ce4e`).
//!
//! Reads the ClickHouse records carrying a telemetry finding's sensitive data at its exact
//! location — starting with the kept `sampleRecords` milliseconds, falling back to the 75-minute
//! scan window before `lastSeenAt`, or the last 7 days — masking every sensitive value in each
//! excerpt so raw secrets or personal data never leave the server.

use super::excerpt::{
    build_occurrence_excerpt, mask_sensitive_text, BuildExcerptInput, ExcerptOptions,
    OccurrenceExcerpt,
};
use super::sample_record::read_finding_sample_records;
use super::scanner::{
    append_owners_in, append_where, read_telemetry_record_values, read_text, TelemetryReadWindow,
    TelemetryRecordValue, TelemetrySampleCaps, TelemetrySampleSource,
    TELEMETRY_SCAN_MAX_EVENT_NAME_LENGTH, TELEMETRY_SCAN_MAX_KEY_LENGTH,
    TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
};
use crate::data_security::content_scan::model_files::{
    model_rereads_read_async, server_model_rereads_for_setup,
};
use crate::data_security::content_scan::setup::{scan_setup, ScanSetup};
use crate::data_security::kinds::{kind, telemetry_store_key_owner, TELEMETRY_KINDS};
use crate::data_security::rum_session_places::RUM_SESSION_TAGS_PREFIX;
use crate::data_security::telemetry_scrub_target::METRIC_NAME_LOCATION;
use crate::telemetry_reads::service_filter_of;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::AnalyticsApiError;
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_data_classifier::custom_data_type_detector::is_custom_data_type_id;
use ou_data_classifier::detector::DataTypeDetector;
use ou_data_classifier::detector_prefilter::{data_type_prefilter, MAX_PREFILTER_RE2_SIZE};
use ou_data_classifier::detectors::built_in_detectors_of;
use ou_data_classifier::field_classifier::{classify_field_with, FieldOptions, ModelRecognitions};
use ou_data_classifier::field_name_hints::hinted_data_type_ids;
use ou_data_classifier::js::JsString;
use ou_data_classifier::ner_model::ModelRereads;
use ou_data_classifier::query_string_names::QUERY_NAME_DATA_TYPE_ID;
use ou_data_classifier::text_scanner::{Scanner, ScannerOptions};
use ou_data_classifier::FieldValue;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_database_agent::rows::js_date_parse;
use ou_db_ch::{
    format_clickhouse_datetime64, ChParamType, ClickHouseClient, ParamOptions, QuerySettings,
    SettingValue, Statement, TimeoutOverflowMode,
};
use ou_db_pg::{DbError, InteractionProps};
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// How far back the newest records are looked for when no scan has seen the finding
/// (`OCCURRENCE_WINDOW_IN_DAYS`).
pub const OCCURRENCE_WINDOW_IN_DAYS: i64 = 7;
/// Window before `lastSeenAt` for findings from before `sampleRecords` were kept
/// (`SAMPLE_WINDOW_IN_MINUTES`).
pub const SAMPLE_WINDOW_IN_MINUTES: i64 = 75;
/// Rows read per kept record (`SAMPLED_ROWS_PER_RECORD`).
pub const SAMPLED_ROWS_PER_RECORD: usize = 4;
/// Rows read per kept metric point (`SAMPLED_ROWS_PER_METRIC_RECORD`).
pub const SAMPLED_ROWS_PER_METRIC_RECORD: usize = 30;
/// Maximum rows read for non-event occurrence queries (`OCCURRENCE_RECORDS_PER_READ`).
pub const OCCURRENCE_RECORDS_PER_READ: usize = 300;
/// Maximum rows read for span event occurrence queries (`OCCURRENCE_EVENT_RECORDS_PER_READ`).
pub const OCCURRENCE_EVENT_RECORDS_PER_READ: usize = 100;
/// Maximum occurrences returned per finding (`MAX_OCCURRENCES`).
pub const MAX_OCCURRENCES: usize = 10;
/// Maximum span name / exception type length (`OCCURRENCE_MAX_NAME_LENGTH`).
pub const OCCURRENCE_MAX_NAME_LENGTH: usize = 256;
/// Maximum attribute pairs read per record for folded/prefix keys (`OCCURRENCE_MAX_PAIRS_PER_RECORD`).
pub const OCCURRENCE_MAX_PAIRS_PER_RECORD: usize = 64;
/// ClickHouse timeout for occurrence reads (`OCCURRENCE_READ_TIME_LIMIT_IN_SECONDS`).
pub const OCCURRENCE_READ_TIME_LIMIT_IN_SECONDS: u32 = 20;
/// ClickHouse max result bytes for occurrence reads (`OCCURRENCE_MAX_RESULT_BYTES`).
pub const OCCURRENCE_MAX_RESULT_BYTES: u64 = 64 * 1024 * 1024;
/// Resource attribute holding a service's version (`SERVICE_VERSION_ATTRIBUTE_KEY`).
pub const SERVICE_VERSION_ATTRIBUTE_KEY: &str = "resource.service.version";
/// RUM session column holding app version (`SESSION_APP_VERSION_COLUMN`).
pub const SESSION_APP_VERSION_COLUMN: &str = "appVersion";
/// Maximum read length for service/app version (`MAX_OCCURRENCE_VERSION_LENGTH`).
pub const MAX_OCCURRENCE_VERSION_LENGTH: usize = 100;
/// Values handed to the names-and-addresses model per round while looking for occurrences
/// (`MODEL_REREAD_VALUES_PER_ROUND`).
pub const MODEL_REREAD_VALUES_PER_ROUND: usize = 16;

/// Error message when ClickHouse fails to read occurrence records.
pub const OCCURRENCES_READ_FAILED_MESSAGE: &str =
    "Could not read these records just now. Try again in a minute.";

/// Record kind label returned for each occurrence (`DataSecurityOccurrenceRecordKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OccurrenceRecordKind {
    Log,
    Span,
    Exception,
    #[serde(rename = "AI call")]
    AiCall,
    Session,
    Metric,
}

/// Reason occurrences cannot be shown (`DataSecurityOccurrencesUnavailableReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OccurrencesUnavailableReason {
    NoTelemetryAccess,
    SessionReplayNotInPlan,
    UnreadableLocation,
    NoOwner,
    ModelUnavailable,
}

/// Which records an occurrence lookup queried (`DataSecurityOccurrencesSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OccurrencesSource {
    SampledRecords,
    SampleWindow,
    Recent,
}

/// One telemetry record carrying a finding's data (`DataSecurityFindingOccurrence`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingOccurrence {
    pub time: String,
    pub record_kind: OccurrenceRecordKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rum_application_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub span_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub masked_value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<OccurrenceExcerpt>,
}

/// Response payload for `POST /api/data-store-finding/:id/occurrences`
/// (`DataSecurityFindingOccurrences`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindingOccurrences {
    pub occurrences: Vec<FindingOccurrence>,
    pub since: String,
    pub until: String,
    pub records_read: usize,
    pub is_complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<OccurrencesUnavailableReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<OccurrencesSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_values_not_read: Option<usize>,
}

/// Text column read by an [`OccurrencePlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceTextColumn {
    Body,
    Message,
    StackTrace,
    IdentifiedUserLabel,
    Name,
}

impl OccurrenceTextColumn {
    pub const fn column_name(self) -> &'static str {
        match self {
            Self::Body => "body",
            Self::Message => "message",
            Self::StackTrace => "stackTrace",
            Self::IdentifiedUserLabel => "identifiedUserLabel",
            Self::Name => "name",
        }
    }

    pub const fn alias(self) -> &'static str {
        match self {
            Self::Body => "readBody",
            Self::Message => "readMessage",
            Self::StackTrace => "readStackTrace",
            Self::IdentifiedUserLabel => "readLabel",
            Self::Name => "readMetricName",
        }
    }

    pub const fn max_length(self, caps: TelemetrySampleCaps) -> usize {
        match self {
            Self::IdentifiedUserLabel => caps.attribute_value_length,
            Self::Name => TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH,
            Self::Body | Self::Message | Self::StackTrace => caps.text_length,
        }
    }
}

/// Map column read by an [`OccurrencePlan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrencePairsColumn {
    Attributes,
    Tags,
    IdentifiedUserTraits,
}

impl OccurrencePairsColumn {
    pub const fn column_name(self) -> &'static str {
        match self {
            Self::Attributes => "attributes",
            Self::Tags => "tags",
            Self::IdentifiedUserTraits => "identifiedUserTraits",
        }
    }

    pub const fn alias(self) -> &'static str {
        match self {
            Self::Attributes => "readAttributes",
            Self::Tags => "readTags",
            Self::IdentifiedUserTraits => "readTraits",
        }
    }
}

/// What part of each record an occurrence lookup reads (`OccurrenceRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OccurrenceRead {
    Text(OccurrenceTextColumn),
    Pairs {
        column: OccurrencePairsColumn,
        key: String,
    },
    Events {
        needle: String,
    },
}

/// Source + read strategy for a finding's location (`OccurrencePlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrencePlan {
    pub source: TelemetrySampleSource,
    pub read: OccurrenceRead,
}

/// Search window & kept records for an occurrence lookup (`OccurrenceSearch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceSearch {
    pub source: OccurrencesSource,
    pub since: DateTime<Utc>,
    pub until: DateTime<Utc>,
    pub records: Vec<FindingSampleRecord>,
}

/// How an attribute key is matched in ClickHouse (`KeyMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyMatch {
    Exact(String),
    Pattern(String),
    Prefix(String),
}

/// Metric name rendered safely for an occurrence (`ShownMetricName`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownMetricName {
    pub text: String,
    pub is_key: bool,
}

/// Whether `source` belongs to a RUM application rather than a service (`isRumOccurrenceSource`).
pub const fn is_rum_occurrence_source(source: TelemetrySampleSource) -> bool {
    matches!(
        source,
        TelemetrySampleSource::RumLogs
            | TelemetrySampleSource::RumSpans
            | TelemetrySampleSource::RumSessions
    )
}

/// Whether `source` carries a log row `_id` column (`SOURCES_WITH_LOG_IDS`).
pub const fn source_has_log_id(source: TelemetrySampleSource) -> bool {
    matches!(
        source,
        TelemetrySampleSource::Logs | TelemetrySampleSource::RumLogs
    )
}

/// Record kind label for `source` (`RECORD_KIND_OF_SOURCE`).
pub const fn record_kind_of_source(source: TelemetrySampleSource) -> OccurrenceRecordKind {
    match source {
        TelemetrySampleSource::Logs | TelemetrySampleSource::RumLogs => OccurrenceRecordKind::Log,
        TelemetrySampleSource::Traces | TelemetrySampleSource::RumSpans => {
            OccurrenceRecordKind::Span
        }
        TelemetrySampleSource::Exceptions => OccurrenceRecordKind::Exception,
        TelemetrySampleSource::AiConversations => OccurrenceRecordKind::AiCall,
        TelemetrySampleSource::RumSessions => OccurrenceRecordKind::Session,
        TelemetrySampleSource::Metrics => OccurrenceRecordKind::Metric,
    }
}

/// Analytics ClickHouse table name used for RBAC checks (`getOccurrenceModel`).
pub const fn occurrence_table_name(source: TelemetrySampleSource) -> &'static str {
    match source {
        TelemetrySampleSource::Logs | TelemetrySampleSource::RumLogs => "LogItemV3",
        TelemetrySampleSource::Exceptions => "ExceptionItemV3",
        TelemetrySampleSource::RumSessions => "RumSessionV1",
        TelemetrySampleSource::Metrics => "MetricItemV3",
        TelemetrySampleSource::Traces
        | TelemetrySampleSource::AiConversations
        | TelemetrySampleSource::RumSpans => "SpanItemV3",
    }
}

/// Default 7-day lookback window (`getOccurrenceWindow`).
pub fn get_occurrence_window(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    (now - Duration::hours(OCCURRENCE_WINDOW_IN_DAYS * 24), now)
}

/// Plans where and over what time window to search for occurrences (`planOccurrenceSearch`).
pub fn plan_occurrence_search(
    now: DateTime<Utc>,
    sample_records: &[FindingSampleRecord],
    last_seen_at: Option<DateTime<Utc>>,
) -> OccurrenceSearch {
    if !sample_records.is_empty() {
        let times: Vec<i64> = sample_records
            .iter()
            .filter_map(|r| js_date_parse(&r.time))
            .collect();
        if let (Some(&min_ms), Some(&max_ms)) = (times.iter().min(), times.iter().max()) {
            if let (Some(since), Some(until)) = (
                DateTime::<Utc>::from_timestamp_millis(min_ms),
                DateTime::<Utc>::from_timestamp_millis(max_ms.saturating_add(1)),
            ) {
                return OccurrenceSearch {
                    source: OccurrencesSource::SampledRecords,
                    since,
                    until,
                    records: sample_records.to_vec(),
                };
            }
        }
    }

    if let Some(last_seen) = last_seen_at.filter(|dt| dt.timestamp_millis() > 0) {
        return OccurrenceSearch {
            source: OccurrencesSource::SampleWindow,
            since: last_seen - Duration::minutes(SAMPLE_WINDOW_IN_MINUTES),
            until: last_seen,
            records: Vec::new(),
        };
    }

    let (since, until) = get_occurrence_window(now);
    OccurrenceSearch {
        source: OccurrencesSource::Recent,
        since,
        until,
        records: Vec::new(),
    }
}

fn pairs_after(
    source: TelemetrySampleSource,
    location: &str,
    prefix: &str,
    column: OccurrencePairsColumn,
) -> Option<OccurrencePlan> {
    let key = location.strip_prefix(prefix)?;
    if key.is_empty() {
        return None;
    }
    Some(OccurrencePlan {
        source,
        read: OccurrenceRead::Pairs {
            column,
            key: key.to_string(),
        },
    })
}

fn events_of(source: TelemetrySampleSource, location: &str) -> Option<OccurrencePlan> {
    if !location.starts_with("events.") || location.len() <= 7 {
        return None;
    }
    let last_part = location
        .rfind('.')
        .map(|idx| &location[idx + 1..])
        .unwrap_or_default();
    Some(OccurrencePlan {
        source,
        read: OccurrenceRead::Events {
            needle: last_part.replace("[]", ""),
        },
    })
}

/// Maps a telemetry store kind and finding location to the ClickHouse source and column to read
/// (`planOccurrenceRead`).
pub fn plan_occurrence_read(
    store_kind: Option<&str>,
    location: Option<&str>,
) -> Option<OccurrencePlan> {
    let at = js_trim(location.unwrap_or_default());
    if at.is_empty() {
        return None;
    }
    match store_kind? {
        kind::TELEMETRY_LOGS => {
            if at == "body" {
                Some(OccurrencePlan {
                    source: TelemetrySampleSource::Logs,
                    read: OccurrenceRead::Text(OccurrenceTextColumn::Body),
                })
            } else {
                pairs_after(
                    TelemetrySampleSource::Logs,
                    at,
                    "attributes.",
                    OccurrencePairsColumn::Attributes,
                )
            }
        }
        kind::TELEMETRY_TRACES => pairs_after(
            TelemetrySampleSource::Traces,
            at,
            "attributes.",
            OccurrencePairsColumn::Attributes,
        )
        .or_else(|| events_of(TelemetrySampleSource::Traces, at)),
        kind::TELEMETRY_EXCEPTIONS => match at {
            "message" => Some(OccurrencePlan {
                source: TelemetrySampleSource::Exceptions,
                read: OccurrenceRead::Text(OccurrenceTextColumn::Message),
            }),
            "stackTrace" => Some(OccurrencePlan {
                source: TelemetrySampleSource::Exceptions,
                read: OccurrenceRead::Text(OccurrenceTextColumn::StackTrace),
            }),
            _ => pairs_after(
                TelemetrySampleSource::Exceptions,
                at,
                "attributes.",
                OccurrencePairsColumn::Attributes,
            ),
        },
        kind::TELEMETRY_AI_CONVERSATIONS => pairs_after(
            TelemetrySampleSource::AiConversations,
            at,
            "attributes.",
            OccurrencePairsColumn::Attributes,
        )
        .or_else(|| events_of(TelemetrySampleSource::AiConversations, at))
        .or_else(|| {
            Some(OccurrencePlan {
                source: TelemetrySampleSource::AiConversations,
                read: OccurrenceRead::Pairs {
                    column: OccurrencePairsColumn::Attributes,
                    key: at.to_string(),
                },
            })
        }),
        kind::TELEMETRY_SESSION_REPLAYS => {
            if at == "sessions.identifiedUserLabel" {
                return Some(OccurrencePlan {
                    source: TelemetrySampleSource::RumSessions,
                    read: OccurrenceRead::Text(OccurrenceTextColumn::IdentifiedUserLabel),
                });
            }
            pairs_after(
                TelemetrySampleSource::RumLogs,
                at,
                "logs.attributes.",
                OccurrencePairsColumn::Attributes,
            )
            .or_else(|| {
                pairs_after(
                    TelemetrySampleSource::RumSpans,
                    at,
                    "spans.attributes.",
                    OccurrencePairsColumn::Attributes,
                )
            })
            .or_else(|| {
                pairs_after(
                    TelemetrySampleSource::RumSessions,
                    at,
                    "sessions.attributes.",
                    OccurrencePairsColumn::Attributes,
                )
            })
            .or_else(|| {
                pairs_after(
                    TelemetrySampleSource::RumSessions,
                    at,
                    RUM_SESSION_TAGS_PREFIX,
                    OccurrencePairsColumn::Tags,
                )
            })
            .or_else(|| {
                pairs_after(
                    TelemetrySampleSource::RumSessions,
                    at,
                    "sessions.identifiedUserTraits.",
                    OccurrencePairsColumn::IdentifiedUserTraits,
                )
            })
        }
        kind::TELEMETRY_METRICS => {
            if at == METRIC_NAME_LOCATION {
                Some(OccurrencePlan {
                    source: TelemetrySampleSource::Metrics,
                    read: OccurrenceRead::Text(OccurrenceTextColumn::Name),
                })
            } else {
                pairs_after(
                    TelemetrySampleSource::Metrics,
                    at,
                    "attributes.",
                    OccurrencePairsColumn::Attributes,
                )
            }
        }
        _ => None,
    }
}

/// Converts a folded attribute key (`gen_ai.prompt[].content`) into an anchored RE2 pattern
/// (`foldedKeyPattern`).
pub fn folded_key_pattern(folded_key: &str) -> String {
    let mut pattern = String::from("^");
    let bytes = folded_key.as_bytes();
    let mut idx = 0usize;
    while idx < folded_key.len() {
        if folded_key[idx..].starts_with("[]") {
            if idx == 0 {
                pattern.push_str("[0-9]+");
            } else {
                pattern.push_str("\\.[0-9]+");
            }
            idx += 2;
            continue;
        }
        let Some(ch) = folded_key[idx..].chars().next() else {
            break;
        };
        if matches!(
            ch,
            '\\' | '^' | '$' | '.' | '|' | '?' | '*' | '+' | '(' | ')' | '[' | ']' | '{' | '}'
        ) {
            pattern.push('\\');
        }
        pattern.push(ch);
        idx += ch.len_utf8();
        let _ = bytes;
    }
    pattern.push('$');
    pattern
}

/// Determines how a location's attribute key is matched in ClickHouse (`keyMatchOf`).
pub fn key_match_of(key: &str) -> KeyMatch {
    if key.encode_utf16().count() >= TELEMETRY_SCAN_MAX_KEY_LENGTH {
        let prefix = ou_database_agent::js::utf16_prefix(key, TELEMETRY_SCAN_MAX_KEY_LENGTH);
        return KeyMatch::Prefix(prefix.to_string());
    }
    if key.contains("[]") {
        KeyMatch::Pattern(folded_key_pattern(key))
    } else {
        KeyMatch::Exact(key.to_string())
    }
}

/// Maximum rows returned by one occurrence query (`getOccurrenceReadLimit`).
pub fn get_occurrence_read_limit(plan: &OccurrencePlan, records: &[FindingSampleRecord]) -> usize {
    let most = if matches!(plan.read, OccurrenceRead::Events { .. }) {
        OCCURRENCE_EVENT_RECORDS_PER_READ
    } else {
        OCCURRENCE_RECORDS_PER_READ
    };
    let rows_per_record = if plan.source == TelemetrySampleSource::Metrics {
        SAMPLED_ROWS_PER_METRIC_RECORD
    } else {
        SAMPLED_ROWS_PER_RECORD
    };
    if records.is_empty() {
        most
    } else {
        most.min(records.len().saturating_mul(rows_per_record))
            .max(1)
    }
}

/// Whether a kept-record lookup still uses a RE2 prefilter (`isKeptRecordReadNarrowed`).
pub const fn is_kept_record_read_narrowed(plan: &OccurrencePlan) -> bool {
    matches!(plan.source, TelemetrySampleSource::Metrics)
}

/// Computes the ClickHouse RE2 prefilter for a finding search (`getOccurrencePrefilter`).
pub fn get_occurrence_prefilter(
    data_type_id: &str,
    location: &str,
    setup: &ScanSetup,
) -> Option<String> {
    if hinted_data_type_ids(JsString::from(location).as_js(), &setup.extra_hints)
        .iter()
        .any(|id| id == data_type_id)
    {
        return None;
    }
    data_type_prefilter(
        data_type_id,
        &setup.custom_detectors,
        MAX_PREFILTER_RE2_SIZE,
    )
}

/// ClickHouse query settings for occurrence reads (`readSettings`).
pub fn occurrence_query_settings() -> QuerySettings {
    let mut additional = BTreeMap::new();
    additional.insert(
        "max_result_bytes".to_string(),
        SettingValue::Int(OCCURRENCE_MAX_RESULT_BYTES),
    );
    QuerySettings {
        max_execution_time_secs: Some(OCCURRENCE_READ_TIME_LIMIT_IN_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        additional_settings: additional,
        ..QuerySettings::default()
    }
}

/// Parameters for [`build_telemetry_occurrence_statement`].
#[derive(Debug, Clone)]
pub struct OccurrenceStatementInput<'a> {
    pub window: TelemetryReadWindow,
    pub plan: &'a OccurrencePlan,
    pub owner_id: &'a str,
    pub limit: usize,
    pub caps: TelemetrySampleCaps,
    pub records: &'a [FindingSampleRecord],
    pub prefilter: Option<&'a str>,
    pub service_version: Option<&'a str>,
    pub reads_service_version: bool,
}

/// Appends the ClickHouse expression reading a telemetry record's service/app version
/// (`appendRecordVersion`).
pub fn append_record_version(statement: &mut Statement, source: TelemetrySampleSource) {
    if source == TelemetrySampleSource::RumSessions {
        statement.push_sql(SESSION_APP_VERSION_COLUMN);
        return;
    }
    statement.push_sql("attributes[");
    statement.push_text_param(SERVICE_VERSION_ATTRIBUTE_KEY, ParamOptions::plain());
    statement.push_sql("]");
}

fn append_record_keys(statement: &mut Statement, plan: &OccurrencePlan) {
    match plan.source {
        TelemetrySampleSource::Logs | TelemetrySampleSource::RumLogs => {
            statement.push_sql(
                ", traceId AS readTraceId, spanId AS readSpanId, severityText AS readSeverity, _id AS readLogId",
            );
        }
        TelemetrySampleSource::Traces
        | TelemetrySampleSource::AiConversations
        | TelemetrySampleSource::RumSpans => {
            statement.push_sql(
                ", traceId AS readTraceId, spanId AS readSpanId, substringUTF8(name, 1, ",
            );
            statement.push_param(ChParamType::UInt64, OCCURRENCE_MAX_NAME_LENGTH.to_string());
            statement.push_sql(") AS readName");
        }
        TelemetrySampleSource::Exceptions => {
            statement.push_sql(
                ", traceId AS readTraceId, spanId AS readSpanId, fingerprint AS readFingerprint, substringUTF8(exceptionType, 1, ",
            );
            statement.push_param(ChParamType::UInt64, OCCURRENCE_MAX_NAME_LENGTH.to_string());
            statement.push_sql(") AS readName");
        }
        TelemetrySampleSource::Metrics => {
            if !matches!(plan.read, OccurrenceRead::Text(_)) {
                statement.push_sql(", substringUTF8(name, 1, ");
                statement.push_param(
                    ChParamType::UInt64,
                    TELEMETRY_SCAN_MAX_METRIC_NAME_LENGTH.to_string(),
                );
                statement.push_sql(") AS readMetricName");
            }
        }
        TelemetrySampleSource::RumSessions => {}
    }

    if is_rum_occurrence_source(plan.source) {
        statement.push_sql(", sessionId AS readSessionId");
    }
}

fn append_key_condition(statement: &mut Statement, key_match: &KeyMatch, expr: &str) {
    match key_match {
        KeyMatch::Pattern(pattern) => {
            statement.push_sql("match(");
            statement.push_sql(expr);
            statement.push_sql(", ");
            statement.push_text_param(pattern, ParamOptions::plain());
            statement.push_sql(")");
        }
        KeyMatch::Prefix(prefix) => {
            statement.push_sql("startsWith(");
            statement.push_sql(expr);
            statement.push_sql(", ");
            statement.push_text_param(prefix, ParamOptions::plain());
            statement.push_sql(")");
        }
        KeyMatch::Exact(key) => {
            statement.push_sql(expr);
            statement.push_sql(" = ");
            statement.push_text_param(key, ParamOptions::plain());
        }
    }
}

fn append_occurrence_columns(
    statement: &mut Statement,
    read: &OccurrenceRead,
    caps: TelemetrySampleCaps,
) {
    match read {
        OccurrenceRead::Text(col) => {
            statement.push_sql(", substringUTF8(");
            statement.push_sql(col.column_name());
            statement.push_sql(", 1, ");
            statement.push_param(ChParamType::UInt64, col.max_length(caps).max(1).to_string());
            statement.push_sql(") AS ");
            statement.push_sql(col.alias());
        }
        OccurrenceRead::Pairs { column, key } => {
            let key_match = key_match_of(key);
            if let KeyMatch::Exact(exact_key) = key_match {
                statement.push_sql(", [tuple(");
                statement.push_text_param(&exact_key, ParamOptions::plain());
                statement.push_sql(", substringUTF8(");
                statement.push_sql(column.column_name());
                statement.push_sql("[");
                statement.push_text_param(&exact_key, ParamOptions::plain());
                statement.push_sql("], 1, ");
                statement.push_param(
                    ChParamType::UInt64,
                    caps.attribute_value_length.max(1).to_string(),
                );
                statement.push_sql("))] AS ");
                statement.push_sql(column.alias());
            } else {
                statement.push_sql(
                    ", arraySlice(arrayMap(kv -> tuple(substringUTF8(tupleElement(kv, 1), 1, ",
                );
                statement.push_param(
                    ChParamType::UInt64,
                    TELEMETRY_SCAN_MAX_KEY_LENGTH.to_string(),
                );
                statement.push_sql("), substringUTF8(tupleElement(kv, 2), 1, ");
                statement.push_param(
                    ChParamType::UInt64,
                    caps.attribute_value_length.max(1).to_string(),
                );
                statement.push_sql(")), arrayFilter(kv -> ");
                append_key_condition(statement, &key_match, "tupleElement(kv, 1)");
                statement.push_sql(", arrayZip(mapKeys(");
                statement.push_sql(column.column_name());
                statement.push_sql("), mapValues(");
                statement.push_sql(column.column_name());
                statement.push_sql(")))), 1, ");
                statement.push_param(
                    ChParamType::UInt64,
                    OCCURRENCE_MAX_PAIRS_PER_RECORD.to_string(),
                );
                statement.push_sql(") AS ");
                statement.push_sql(column.alias());
            }
        }
        OccurrenceRead::Events { needle } => {
            statement
                .push_sql(", arrayMap(e -> tuple(substringUTF8(JSONExtractString(e, 'name'), 1, ");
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
            statement.push_sql("))), arraySlice(");
            if !needle.is_empty() {
                statement.push_sql("arrayFilter(e -> position(e, ");
                statement.push_text_param(needle, ParamOptions::plain());
                statement.push_sql(") > 0, JSONExtractArrayRaw(events))");
            } else {
                statement.push_sql("JSONExtractArrayRaw(events)");
            }
            statement.push_sql(", 1, ");
            statement.push_param(ChParamType::UInt64, caps.events_per_span.max(1).to_string());
            statement.push_sql(")) AS readEvents");
        }
    }
}

fn append_prefilter(
    statement: &mut Statement,
    write_value: impl FnOnce(&mut Statement),
    max_len: usize,
    prefilter: &str,
) {
    statement.push_sql("match(substringUTF8(");
    write_value(statement);
    statement.push_sql(", 1, ");
    statement.push_param(ChParamType::UInt64, max_len.max(1).to_string());
    statement.push_sql("), ");
    statement.push_text_param(
        prefilter,
        ParamOptions {
            keep_out_of_plan: true,
            ..ParamOptions::plain()
        },
    );
    statement.push_sql(")");
}

fn append_location_filter(
    statement: &mut Statement,
    read: &OccurrenceRead,
    caps: TelemetrySampleCaps,
    prefilter: Option<&str>,
) {
    match read {
        OccurrenceRead::Text(col) => {
            statement.push_sql(" AND ");
            statement.push_sql(col.column_name());
            statement.push_sql(" != ''");
            if let Some(pf) = prefilter {
                statement.push_sql(" AND ");
                append_prefilter(
                    statement,
                    |s| {
                        s.push_sql(col.column_name());
                    },
                    col.max_length(caps),
                    pf,
                );
            }
        }
        OccurrenceRead::Pairs { column, key } => {
            let key_match = key_match_of(key);
            if let KeyMatch::Exact(exact_key) = key_match {
                statement.push_sql(" AND mapContains(");
                statement.push_sql(column.column_name());
                statement.push_sql(", ");
                statement.push_text_param(&exact_key, ParamOptions::plain());
                statement.push_sql(")");
                if let Some(pf) = prefilter {
                    statement.push_sql(" AND ");
                    append_prefilter(
                        statement,
                        |s| {
                            s.push_sql(column.column_name());
                            s.push_sql("[");
                            s.push_text_param(&exact_key, ParamOptions::plain());
                            s.push_sql("]");
                        },
                        caps.attribute_value_length,
                        pf,
                    );
                }
            } else if let Some(pf) = prefilter {
                statement.push_sql(" AND arrayExists((k, v) -> ");
                append_key_condition(statement, &key_match, "k");
                statement.push_sql(" AND ");
                append_prefilter(
                    statement,
                    |s| {
                        s.push_sql("v");
                    },
                    caps.attribute_value_length,
                    pf,
                );
                statement.push_sql(", mapKeys(");
                statement.push_sql(column.column_name());
                statement.push_sql("), mapValues(");
                statement.push_sql(column.column_name());
                statement.push_sql("))");
            } else {
                statement.push_sql(" AND arrayExists(k -> ");
                append_key_condition(statement, &key_match, "k");
                statement.push_sql(", mapKeys(");
                statement.push_sql(column.column_name());
                statement.push_sql("))");
            }
        }
        OccurrenceRead::Events { needle } => {
            if !needle.is_empty() {
                statement.push_sql(" AND position(events, ");
                statement.push_text_param(needle, ParamOptions::plain());
                statement.push_sql(") > 0");
            } else {
                statement.push_sql(" AND events != '' AND events != '[]'");
            }
        }
    }
}

fn append_record_times(
    statement: &mut Statement,
    time_column: &str,
    records: &[FindingSampleRecord],
    source: TelemetrySampleSource,
) {
    let is_metric = source == TelemetrySampleSource::Metrics;
    let is_log_line = source_has_log_id(source);

    let mut written = 0usize;
    for record in records {
        let Some(ms) = js_date_parse(&record.time) else {
            continue;
        };
        let (Some(start_dt), Some(end_dt)) = (
            DateTime::<Utc>::from_timestamp_millis(ms),
            DateTime::<Utc>::from_timestamp_millis(ms.saturating_add(1)),
        ) else {
            continue;
        };
        if written == 0 {
            statement.push_sql(" AND (");
        } else {
            statement.push_sql(" OR ");
        }
        written += 1;
        statement.push_sql("(");

        if is_metric {
            if let Some(metric_name) = record.metric_name.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("name = ");
                statement.push_text_param(metric_name, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }
        if is_log_line {
            if let Some(log_id) = record.log_id.as_deref().filter(|s| !s.is_empty()) {
                statement.push_sql("_id = ");
                statement.push_text_param(log_id, ParamOptions::plain());
                statement.push_sql(" AND ");
            }
        }

        statement.push_sql(time_column);
        statement.push_sql(" >= ");
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(start_dt),
        );
        statement.push_sql(" AND ");
        statement.push_sql(time_column);
        statement.push_sql(" < ");
        statement.push_param(
            ChParamType::DateTime64,
            format_clickhouse_datetime64(end_dt),
        );
        statement.push_sql(")");
    }

    if written > 0 {
        statement.push_sql(")");
    }
}

/// Builds the ClickHouse query reading candidate occurrence rows (`buildTelemetryOccurrenceStatement`).
pub fn build_telemetry_occurrence_statement(input: &OccurrenceStatementInput<'_>) -> Statement {
    let source = input.plan.source.definition();
    let mut statement = Statement::new();
    statement.push_sql("SELECT ");
    statement.push_sql(source.owner_column);
    statement.push_sql(" AS ownerId, toUnixTimestamp64Milli(toDateTime64(");
    statement.push_sql(source.time_column);
    statement.push_sql(", 3)) AS recordTime");
    append_record_keys(&mut statement, input.plan);
    append_occurrence_columns(&mut statement, &input.plan.read, input.caps);

    if input.reads_service_version {
        statement.push_sql(", substringUTF8(");
        append_record_version(&mut statement, input.plan.source);
        statement.push_sql(", 1, ");
        statement.push_param(
            ChParamType::UInt64,
            MAX_OCCURRENCE_VERSION_LENGTH.to_string(),
        );
        statement.push_sql(") AS readServiceVersion");
    }

    statement.push_sql(" FROM ");
    statement.push_sql(source.table);
    append_where(&mut statement, source, input.window);
    append_owners_in(&mut statement, source, &[input.owner_id.to_string()]);

    if let Some(version) = input.service_version.filter(|v| !v.is_empty()) {
        statement.push_sql(" AND ");
        append_record_version(&mut statement, input.plan.source);
        statement.push_sql(" = ");
        statement.push_text_param(version, ParamOptions::plain());
    }

    if !input.records.is_empty() {
        append_record_times(
            &mut statement,
            source.time_column,
            input.records,
            input.plan.source,
        );
    }

    append_location_filter(
        &mut statement,
        &input.plan.read,
        input.caps,
        input.prefilter,
    );
    statement.push_sql(" ORDER BY ");
    statement.push_sql(source.time_column);
    statement.push_sql(" DESC LIMIT ");
    statement.push_param(ChParamType::UInt64, input.limit.max(1).to_string());
    statement
}

/// Builds a closure that returns the masked value when `value` matches `data_type_id` at
/// `location` (`buildOccurrenceMatcher`).
#[cfg(any(test, feature = "testkit"))]
pub fn build_occurrence_matcher<'a>(
    data_type_id: &'a str,
    location: &'a str,
    setup: &'a ScanSetup,
) -> impl Fn(&str) -> Option<String> + 'a {
    build_occurrence_matcher_with_model(data_type_id, location, setup, None)
}

/// Like [`build_occurrence_matcher`], using optional model recognitions for a model-made finding.
pub fn build_occurrence_matcher_with_model<'a>(
    data_type_id: &'a str,
    location: &'a str,
    setup: &'a ScanSetup,
    recognitions: Option<&'a dyn ModelRecognitions>,
) -> impl Fn(&str) -> Option<String> + 'a {
    let detectors: Vec<DataTypeDetector> = if is_custom_data_type_id(data_type_id) {
        setup
            .custom_detectors
            .iter()
            .filter(|d| d.data_type_id() == data_type_id)
            .cloned()
            .collect()
    } else {
        built_in_detectors_of(data_type_id).to_vec()
    };
    let reads_query_string_names = data_type_id == QUERY_NAME_DATA_TYPE_ID;
    let scanner = Scanner::new(ScannerOptions {
        detectors: Some(detectors),
        extra_hints: setup.extra_hints.clone(),
        disabled_data_type_ids: setup.disabled_data_type_ids.clone(),
        allowed_values: setup.allowed_values.clone(),
        reads_query_string_names: Some(reads_query_string_names),
        ..ScannerOptions::default()
    });
    let options = FieldOptions {
        recognitions,
        read_with_model: recognitions.is_some(),
        ..FieldOptions::default()
    };

    move |value: &str| -> Option<String> {
        let sample = [FieldValue::from(value)];
        classify_field_with(location, &sample, &scanner, &options)
            .into_iter()
            .find(|c| c.found.data_type_id == data_type_id && c.values_with_match > 0)
            .and_then(|c| c.found.masked_samples.into_iter().next())
    }
}

/// Distinct values at `location` across `rows` in visit order (`readValuesAtLocation`).
pub fn read_values_at_location(
    source: TelemetrySampleSource,
    rows: &[Map<String, Value>],
    location: &str,
    caps: TelemetrySampleCaps,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut values: Vec<String> = Vec::new();
    for row in rows {
        for value in read_telemetry_record_values(source, row, caps) {
            if value.location == location && seen.insert(value.value.clone()) {
                values.push(value.value);
            }
        }
    }
    values
}

/// Hands `values` to `model` in rounds of [`MODEL_REREAD_VALUES_PER_ROUND`] until `found_so_far`
/// reaches `max`, the model's budget runs out, or every value is read (`readWithModelUntilFound`).
pub async fn read_with_model_until_found<F>(
    mut model: ModelRereads,
    values: &[String],
    found_so_far: F,
    max: usize,
) -> ModelRereads
where
    F: Fn(&ModelRereads) -> usize,
{
    let mut start = 0usize;
    while start < values.len() {
        let end = (start + MODEL_REREAD_VALUES_PER_ROUND).min(values.len());
        model = model_rereads_read_async(model, values[start..end].to_vec()).await;
        if model.is_out_of_time() || !model.is_available() {
            if end < values.len() {
                model = model_rereads_read_async(model, values[end..].to_vec()).await;
            }
            return model;
        }
        if found_so_far(&model) >= max {
            return model;
        }
        start = end;
    }
    model
}

/// Masks a metric's name and reports whether it is safe to use as an explorer link key
/// (`buildMetricNameReader`).
pub fn show_metric_name(
    metric_name: &str,
    custom_detectors: &[DataTypeDetector],
) -> ShownMetricName {
    let (text, is_masked) = mask_sensitive_text(metric_name, custom_detectors);
    ShownMetricName {
        text,
        is_key: !is_masked,
    }
}

fn read_time_iso(value: Option<&Value>) -> Option<String> {
    let millis = match value? {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f > 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }?;
    if millis <= 0 {
        return None;
    }
    let dt = DateTime::<Utc>::from_timestamp_millis(millis)?;
    Some(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

fn build_occurrence(
    source: TelemetrySampleSource,
    row: &Map<String, Value>,
    owner_id: &str,
    time: String,
    masked_value: String,
    excerpt: Option<OccurrenceExcerpt>,
    custom_detectors: &[DataTypeDetector],
) -> FindingOccurrence {
    let opt_field = |column: &str| -> Option<String> {
        let text = js_trim(&read_text(row.get(column))).to_string();
        (!text.is_empty()).then_some(text)
    };
    let mut name = opt_field("readName");
    let mut metric_name = None;
    if source == TelemetrySampleSource::Metrics {
        let raw_metric = read_text(row.get("readMetricName"));
        if !js_trim(&raw_metric).is_empty() {
            let shown = show_metric_name(&raw_metric, custom_detectors);
            name = Some(shown.text);
            if shown.is_key {
                metric_name = Some(raw_metric);
            }
        }
    }
    let log_id = if source_has_log_id(source) {
        opt_field("readLogId").filter(|id| is_js_uuid(id))
    } else {
        None
    };

    FindingOccurrence {
        time,
        record_kind: record_kind_of_source(source),
        service_id: (!is_rum_occurrence_source(source)).then(|| owner_id.to_string()),
        rum_application_id: is_rum_occurrence_source(source).then(|| owner_id.to_string()),
        trace_id: opt_field("readTraceId"),
        span_id: opt_field("readSpanId"),
        name,
        metric_name,
        log_id,
        severity: opt_field("readSeverity"),
        fingerprint: opt_field("readFingerprint"),
        session_id: opt_field("readSessionId"),
        masked_value,
        excerpt,
    }
}

/// Filters and formats candidate ClickHouse rows into at most `max` deduplicated occurrences
/// (`readOccurrenceRows`).
#[allow(clippy::too_many_arguments)]
pub fn read_occurrence_rows<F, E>(
    plan: &OccurrencePlan,
    rows: &[Map<String, Value>],
    location: &str,
    owner_id: &str,
    caps: TelemetrySampleCaps,
    mask_if_found: F,
    excerpt_of: E,
    custom_detectors: &[DataTypeDetector],
    max: usize,
) -> (Vec<FindingOccurrence>, usize)
where
    F: Fn(&str) -> Option<String>,
    E: Fn(&TelemetryRecordValue) -> OccurrenceExcerpt,
{
    let mut occurrences = Vec::new();
    let mut seen_sessions: HashSet<String> = HashSet::new();
    let mut seen_series: HashSet<(String, String)> = HashSet::new();
    let mut records_read = 0usize;

    for row in rows {
        if occurrences.len() >= max {
            break;
        }
        if plan.source == TelemetrySampleSource::RumSessions {
            let session_id = read_text(row.get("readSessionId"));
            if !session_id.is_empty() && seen_sessions.contains(&session_id) {
                continue;
            }
            seen_sessions.insert(session_id);
        }

        records_read += 1;

        let Some(time) = read_time_iso(row.get("recordTime")) else {
            continue;
        };
        let values = read_telemetry_record_values(plan.source, row, caps);
        for val in values {
            if val.location != location {
                continue;
            }
            if plan.source == TelemetrySampleSource::Metrics {
                let series = (read_text(row.get("readMetricName")), val.value.clone());
                if seen_series.contains(&series) {
                    break;
                }
                seen_series.insert(series);
            }
            if let Some(masked_value) = mask_if_found(&val.value) {
                let excerpt = Some(excerpt_of(&val));
                occurrences.push(build_occurrence(
                    plan.source,
                    row,
                    owner_id,
                    time,
                    masked_value,
                    excerpt,
                    custom_detectors,
                ));
                break;
            }
        }
    }

    (occurrences, records_read)
}

/// Resolves the owner ID (service ID, or RUM app ID from `storeKey`) of a telemetry store
/// (`getTelemetryStoreOwnerId`).
pub fn telemetry_store_owner_id(
    store_kind: Option<&str>,
    service_id: Option<Uuid>,
    store_key: Option<&str>,
) -> Option<String> {
    if store_kind != Some(kind::TELEMETRY_SESSION_REPLAYS) {
        return service_id.map(|id| id.to_string());
    }
    let owner = telemetry_store_key_owner(store_key?)?;
    is_js_uuid(owner).then(|| owner.to_string())
}

/// What keeps the caller from `owner_id`'s rows in `plan`'s ClickHouse table, if anything does
/// (`DataSecurityAPI.canReadTelemetryOf`).
async fn what_closes_telemetry_of(
    pool: &PgPool,
    props: &InteractionProps,
    plan: &OccurrencePlan,
    owner_id: &str,
) -> Result<Option<OccurrencesUnavailableReason>, DbError> {
    let table = occurrence_table_name(plan.source);
    let requested = [owner_id.to_string()];
    match service_filter_of(Some(pool), props, table, Some(&requested)).await {
        Ok(filter) if filter.allows(owner_id) => Ok(None),
        Ok(_)
        | Err(
            AnalyticsApiError::NotAuthorized(_)
            | AnalyticsApiError::Refused(ExceptionCode::NotAuthorizedException, _),
        ) => Ok(Some(OccurrencesUnavailableReason::NoTelemetryAccess)),
        // Of all that a finding is looked up in, only the recorded sessions need a plan.
        Err(AnalyticsApiError::Refused(ExceptionCode::PaymentRequiredException, _)) => {
            Ok(Some(OccurrencesUnavailableReason::SessionReplayNotInPlan))
        }
        Err(error) => Err(DbError::Database(error.to_string())),
    }
}

/// Queries ClickHouse for occurrences of a finding (`findTelemetryFindingOccurrences`).
#[allow(clippy::too_many_arguments)]
pub async fn find_telemetry_finding_occurrences(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
    plan: &OccurrencePlan,
    owner_id: &str,
    location: &str,
    data_type_id: &str,
    setup: &ScanSetup,
    sample_records: &[FindingSampleRecord],
    last_seen_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    is_found_by_model: bool,
) -> Result<FindingOccurrences, DbError> {
    let search = plan_occurrence_search(now, sample_records, last_seen_at);
    let last_seen_iso = last_seen_at
        .filter(|dt| dt.timestamp_millis() > 0)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true));

    let mut model = server_model_rereads_for_setup(is_found_by_model, setup).await;

    // Only the local NER model can tell its data: where it cannot run, nothing is read.
    if model.as_ref().is_some_and(|m| !m.is_available()) {
        return Ok(FindingOccurrences {
            occurrences: Vec::new(),
            since: search.since.to_rfc3339_opts(SecondsFormat::Millis, true),
            until: search.until.to_rfc3339_opts(SecondsFormat::Millis, true),
            records_read: 0,
            is_complete: true,
            unavailable_reason: Some(OccurrencesUnavailableReason::ModelUnavailable),
            source: Some(search.source),
            last_seen_at: last_seen_iso,
            model_values_not_read: None,
        });
    }

    let caps =
        TelemetrySampleCaps::for_source(plan.source, Some(setup.limits.max_bytes_per_object));
    let limit = get_occurrence_read_limit(plan, &search.records);
    let prefilter = if model.is_some()
        || (search.source == OccurrencesSource::SampledRecords
            && !is_kept_record_read_narrowed(plan))
    {
        None
    } else {
        get_occurrence_prefilter(data_type_id, location, setup)
    };

    let build_stmt = |pf: Option<&str>| {
        build_telemetry_occurrence_statement(&OccurrenceStatementInput {
            window: TelemetryReadWindow {
                project_id,
                since: search.since,
                until: search.until,
            },
            plan,
            owner_id,
            limit,
            caps,
            records: &search.records,
            prefilter: pf,
            service_version: None,
            reads_service_version: false,
        })
    };

    let settings = occurrence_query_settings();
    let raw_rows: Vec<Value> = match clickhouse
        .query_statement_json_values(&build_stmt(prefilter.as_deref()), &settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(
                %project_id,
                owner_id,
                location,
                %error,
                "DataSecurity: could not read occurrence records"
            );
            if prefilter.is_none() {
                return Err(DbError::BadData(
                    OCCURRENCES_READ_FAILED_MESSAGE.to_string(),
                ));
            }
            match clickhouse
                .query_statement_json_values(&build_stmt(None), &settings)
                .await
            {
                Ok(rows) => rows,
                Err(retry_error) => {
                    tracing::warn!(
                        %project_id,
                        owner_id,
                        location,
                        error = %retry_error,
                        "DataSecurity: fallback occurrence read failed"
                    );
                    return Err(DbError::BadData(
                        OCCURRENCES_READ_FAILED_MESSAGE.to_string(),
                    ));
                }
            }
        }
    };

    let rows: Vec<Map<String, Value>> = raw_rows
        .into_iter()
        .filter_map(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .collect();

    let read_rows_now = |active_model: Option<&ModelRereads>| {
        let matcher = build_occurrence_matcher_with_model(
            data_type_id,
            location,
            setup,
            active_model.map(|m| m as &dyn ModelRecognitions),
        );
        let excerpt_of = |val: &TelemetryRecordValue| {
            let entities = active_model.and_then(|m| m.entities_in(&val.value));
            build_occurrence_excerpt(BuildExcerptInput {
                value: &val.value,
                data_type_id,
                location,
                field: val.field.clone(),
                event: val.event.clone(),
                options: ExcerptOptions {
                    custom_detectors: &setup.custom_detectors,
                    extra_hints: &setup.extra_hints,
                    disabled_data_type_ids: &setup.disabled_data_type_ids,
                    allowed_values: &setup.allowed_values,
                },
                recognized: entities.as_deref(),
            })
        };
        read_occurrence_rows(
            plan,
            &rows,
            location,
            owner_id,
            caps,
            matcher,
            excerpt_of,
            &setup.custom_detectors,
            MAX_OCCURRENCES,
        )
    };

    if let Some(active_model) = model.take() {
        let values = read_values_at_location(plan.source, &rows, location, caps);
        let updated = read_with_model_until_found(
            active_model,
            &values,
            |m| read_rows_now(Some(m)).0.len(),
            MAX_OCCURRENCES,
        )
        .await;
        model = Some(updated);
    }

    let (occurrences, records_read) = read_rows_now(model.as_ref());
    let mut is_complete = rows.len() < limit;
    let mut model_values_not_read = None;
    if let Some(m) = &model {
        if occurrences.len() < MAX_OCCURRENCES {
            let not_read = m.values_not_read();
            if not_read > 0 {
                model_values_not_read = Some(not_read);
                is_complete = false;
            }
        }
    }

    Ok(FindingOccurrences {
        occurrences,
        since: search.since.to_rfc3339_opts(SecondsFormat::Millis, true),
        until: search.until.to_rfc3339_opts(SecondsFormat::Millis, true),
        records_read,
        is_complete,
        unavailable_reason: None,
        source: Some(search.source),
        last_seen_at: last_seen_iso,
        model_values_not_read,
    })
}

/// Top-level route implementation for `POST /api/data-store-finding/:id/occurrences`
/// (`DataSecurityAPI.getFindingOccurrences`).
pub async fn get_finding_occurrences(
    pool: &PgPool,
    clickhouse: Option<&ClickHouseClient>,
    project_id: Uuid,
    finding_id: Uuid,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<FindingOccurrences, DbError> {
    let row = sqlx::query(
        r#"SELECT f."_id", f."dataTypeId", f."location", f."dataStoreId",
                  f."sampleRecords", f."lastSeenAt", f."isFoundByModel",
                  s."kind", s."serviceId", s."storeKey"
           FROM "DataStoreFinding" f
           JOIN "DataStore" s ON s."_id" = f."dataStoreId" AND s."deletedAt" IS NULL
           WHERE f."_id" = $1 AND f."projectId" = $2 AND f."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DbError::Database(e.to_string()))?;

    let Some(row) = row else {
        return Err(DbError::BadData("Finding not found.".to_string()));
    };
    let data_type_id: String = row
        .try_get::<Option<String>, _>("dataTypeId")
        .ok()
        .flatten()
        .unwrap_or_default();
    let location: String = row
        .try_get::<Option<String>, _>("location")
        .ok()
        .flatten()
        .unwrap_or_default();
    let store_kind: String = row
        .try_get::<Option<String>, _>("kind")
        .ok()
        .flatten()
        .unwrap_or_default();

    if data_type_id.is_empty() || location.is_empty() || store_kind.is_empty() {
        return Err(DbError::BadData("Finding not found.".to_string()));
    }
    if !TELEMETRY_KINDS.contains(&store_kind.as_str()) {
        return Err(DbError::BadData(
            "Only a finding in telemetry has records to show; this finding is in a data store."
                .to_string(),
        ));
    }

    let unavailable = |reason: OccurrencesUnavailableReason| {
        let (since, until) = get_occurrence_window(now);
        FindingOccurrences {
            occurrences: Vec::new(),
            since: since.to_rfc3339_opts(SecondsFormat::Millis, true),
            until: until.to_rfc3339_opts(SecondsFormat::Millis, true),
            records_read: 0,
            is_complete: true,
            unavailable_reason: Some(reason),
            source: None,
            last_seen_at: None,
            model_values_not_read: None,
        }
    };

    let Some(plan) = plan_occurrence_read(Some(&store_kind), Some(&location)) else {
        return Ok(unavailable(
            OccurrencesUnavailableReason::UnreadableLocation,
        ));
    };

    let service_id: Option<Uuid> = row.try_get("serviceId").ok().flatten();
    let store_key: Option<String> = row.try_get("storeKey").ok().flatten();
    let Some(owner_id) =
        telemetry_store_owner_id(Some(&store_kind), service_id, store_key.as_deref())
    else {
        return Ok(unavailable(OccurrencesUnavailableReason::NoOwner));
    };

    if let Some(reason) = what_closes_telemetry_of(pool, props, &plan, &owner_id).await? {
        return Ok(unavailable(reason));
    }

    let sample_records_val: Option<Value> = row.try_get("sampleRecords").ok().flatten();
    let sample_records = read_finding_sample_records(sample_records_val.as_ref());
    let last_seen_at: Option<DateTime<Utc>> = row.try_get("lastSeenAt").ok().flatten();
    let is_found_by_model: bool = row
        .try_get::<Option<bool>, _>("isFoundByModel")
        .ok()
        .flatten()
        .unwrap_or(false);

    let Some(ch) = clickhouse else {
        if is_found_by_model {
            let search = plan_occurrence_search(now, &sample_records, last_seen_at);
            return Ok(FindingOccurrences {
                occurrences: Vec::new(),
                since: search.since.to_rfc3339_opts(SecondsFormat::Millis, true),
                until: search.until.to_rfc3339_opts(SecondsFormat::Millis, true),
                records_read: 0,
                is_complete: true,
                unavailable_reason: Some(OccurrencesUnavailableReason::ModelUnavailable),
                source: Some(search.source),
                last_seen_at: last_seen_at
                    .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true)),
                model_values_not_read: None,
            });
        }
        return Err(DbError::BadData(
            OCCURRENCES_READ_FAILED_MESSAGE.to_string(),
        ));
    };

    let setup = scan_setup(pool, project_id, "", now)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

    find_telemetry_finding_occurrences(
        ch,
        project_id,
        &plan,
        &owner_id,
        &location,
        &data_type_id,
        &setup,
        &sample_records,
        last_seen_at,
        now,
        is_found_by_model,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_security::content_scan::model_files::test_helpers::{
        synthetic_test_model_rereads, synthetic_test_scan_setup,
    };
    use serde_json::json;

    #[test]
    fn plans_all_telemetry_sources_and_locations() {
        assert_eq!(
            plan_occurrence_read(Some(kind::TELEMETRY_LOGS), Some("body")),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::Logs,
                read: OccurrenceRead::Text(OccurrenceTextColumn::Body),
            })
        );
        assert_eq!(
            plan_occurrence_read(Some(kind::TELEMETRY_LOGS), Some("attributes.user.email")),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::Logs,
                read: OccurrenceRead::Pairs {
                    column: OccurrencePairsColumn::Attributes,
                    key: "user.email".to_string(),
                },
            })
        );
        assert_eq!(
            plan_occurrence_read(
                Some(kind::TELEMETRY_TRACES),
                Some("events.user.created.email")
            ),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::Traces,
                read: OccurrenceRead::Events {
                    needle: "email".to_string(),
                },
            })
        );
        assert_eq!(
            plan_occurrence_read(
                Some(kind::TELEMETRY_AI_CONVERSATIONS),
                Some("gen_ai.input.messages")
            ),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::AiConversations,
                read: OccurrenceRead::Pairs {
                    column: OccurrencePairsColumn::Attributes,
                    key: "gen_ai.input.messages".to_string(),
                },
            })
        );
        assert_eq!(
            plan_occurrence_read(
                Some(kind::TELEMETRY_SESSION_REPLAYS),
                Some("sessions.tags.user_email")
            ),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::RumSessions,
                read: OccurrenceRead::Pairs {
                    column: OccurrencePairsColumn::Tags,
                    key: "user_email".to_string(),
                },
            })
        );
        assert_eq!(
            plan_occurrence_read(Some(kind::TELEMETRY_METRICS), Some(METRIC_NAME_LOCATION)),
            Some(OccurrencePlan {
                source: TelemetrySampleSource::Metrics,
                read: OccurrenceRead::Text(OccurrenceTextColumn::Name),
            })
        );
        assert_eq!(
            plan_occurrence_read(Some("S3 Bucket"), Some("bucket/file.csv")),
            None
        );
    }

    #[test]
    fn folded_key_pattern_matches_indexed_keys() {
        assert_eq!(
            folded_key_pattern("gen_ai.prompt[].content"),
            "^gen_ai\\.prompt\\.[0-9]+\\.content$"
        );
        assert_eq!(folded_key_pattern("[].email"), "^[0-9]+\\.email$");
    }

    #[test]
    fn occurrence_search_prefers_sampled_records_then_sample_window_then_recent() {
        let now = Utc::now();
        let rec = FindingSampleRecord {
            time: "2026-12-19T12:00:00.123Z".to_string(),
            trace_id: None,
            span_id: None,
            session_id: None,
            log_id: None,
            metric_name: None,
        };
        let s1 = plan_occurrence_search(now, &[rec], Some(now));
        assert_eq!(s1.source, OccurrencesSource::SampledRecords);
        assert_eq!(s1.records.len(), 1);

        let s2 = plan_occurrence_search(now, &[], Some(now));
        assert_eq!(s2.source, OccurrencesSource::SampleWindow);
        assert_eq!(
            s2.until - s2.since,
            Duration::minutes(SAMPLE_WINDOW_IN_MINUTES)
        );

        let s3 = plan_occurrence_search(now, &[], None);
        assert_eq!(s3.source, OccurrencesSource::Recent);
        assert_eq!(
            s3.until - s3.since,
            Duration::hours(OCCURRENCE_WINDOW_IN_DAYS * 24)
        );
    }

    #[test]
    fn occurrence_wire_serialization_matches_node_casings() {
        let payload = FindingOccurrences {
            occurrences: vec![FindingOccurrence {
                time: "2026-12-19T12:00:00.000Z".to_string(),
                record_kind: OccurrenceRecordKind::AiCall,
                service_id: Some("11111111-1111-4111-8111-111111111111".to_string()),
                rum_application_id: None,
                trace_id: None,
                span_id: None,
                name: None,
                metric_name: None,
                log_id: None,
                severity: None,
                fingerprint: None,
                session_id: None,
                masked_value: "a***@example.com".to_string(),
                excerpt: None,
            }],
            since: "2026-12-19T11:00:00.000Z".to_string(),
            until: "2026-12-19T12:00:00.000Z".to_string(),
            records_read: 1,
            is_complete: true,
            unavailable_reason: Some(OccurrencesUnavailableReason::ModelUnavailable),
            source: Some(OccurrencesSource::SampledRecords),
            last_seen_at: None,
            model_values_not_read: None,
        };
        let encoded = serde_json::to_value(&payload).unwrap_or(Value::Null);
        assert_eq!(encoded["occurrences"][0]["recordKind"], json!("AI call"));
        assert_eq!(encoded["unavailableReason"], json!("ModelUnavailable"));
        assert_eq!(encoded["source"], json!("SampledRecords"));
    }

    #[test]
    fn telemetry_store_owner_id_reads_session_replay_from_store_key() {
        let app_id = "22222222-2222-4222-8222-222222222222";
        let store_key = format!("telemetry:{app_id}:Session Replays");
        assert_eq!(
            telemetry_store_owner_id(
                Some(kind::TELEMETRY_SESSION_REPLAYS),
                None,
                Some(&store_key)
            ),
            Some(app_id.to_string())
        );
        let svc_id = Uuid::new_v4();
        assert_eq!(
            telemetry_store_owner_id(Some(kind::TELEMETRY_LOGS), Some(svc_id), None),
            Some(svc_id.to_string())
        );
    }

    #[tokio::test]
    async fn read_with_model_until_found_and_excerpt_masking_use_synthetic_onnx_model(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let setup = synthetic_test_scan_setup(None);
        let model = synthetic_test_model_rereads(60_000.0)?;
        let values = vec![
            "order delivered by support team".to_string(),
            "Ticket for Maria Gonzalez at 14 Calle Mayor, order delivered".to_string(),
            "Ticket for Alice Vance at 22 Avenida Prado, order delivered".to_string(),
        ];

        let updated = read_with_model_until_found(
            model,
            &values,
            |m| {
                let matcher = build_occurrence_matcher_with_model(
                    "person-name",
                    "body",
                    &setup,
                    Some(m as &dyn ModelRecognitions),
                );
                values.iter().filter(|v| matcher(v).is_some()).count()
            },
            MAX_OCCURRENCES,
        )
        .await;

        assert!(updated.is_available());
        assert!(!updated.is_out_of_time());
        assert_eq!(updated.values_not_read(), 0);

        let matcher = build_occurrence_matcher_with_model(
            "person-name",
            "body",
            &setup,
            Some(&updated as &dyn ModelRecognitions),
        );
        assert!(matcher(&values[0]).is_none());
        let matched = matcher(&values[1]).ok_or("expected person-name match")?;
        assert!(!matched.contains("Maria Gonzalez"));

        let entities = updated
            .entities_in(&values[1])
            .ok_or("expected cached model entities")?;
        let excerpt = build_occurrence_excerpt(BuildExcerptInput {
            value: &values[1],
            data_type_id: "person-name",
            location: "body",
            field: None,
            event: None,
            options: ExcerptOptions {
                custom_detectors: &setup.custom_detectors,
                extra_hints: &setup.extra_hints,
                disabled_data_type_ids: &setup.disabled_data_type_ids,
                allowed_values: &setup.allowed_values,
            },
            recognized: Some(entities.as_slice()),
        });
        let rendered: String = excerpt.parts.iter().map(|p| p.text.as_str()).collect();
        assert!(!rendered.contains("Maria Gonzalez"));
        assert!(!rendered.contains("14 Calle Mayor"));

        // Zero-budget rereads report unread values cleanly without panicking or guessing.
        let zero_model = synthetic_test_model_rereads(0.0)?;
        let out = read_with_model_until_found(zero_model, &values, |_| 0, MAX_OCCURRENCES).await;
        assert!(out.is_out_of_time());
        assert_eq!(out.values_not_read(), values.len());
        Ok(())
    }
}
