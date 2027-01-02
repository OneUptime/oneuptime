//! ClickHouse V3 row models and OTLP conversion helpers.

use super::*;
use crate::kept_names::kept_name;
use crate::kept_times::{is_point_left_out, kept_unix_nano, say_original_time};
use ou_config::each_once;
use ou_config::js::json_number;

// ============================================================================
// 6. Exact ClickHouse JSONEachRow Row Models (Schema-IR Compliant)
// ============================================================================

/// A column that a row has nothing for is stored as an empty text or `0`. `NULL` is neither equal
/// nor unequal to anything, so a filter for all that is not of one trace, model or release would
/// leave out what has none (#18918).
mod nothing {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub(super) fn serialize<T, S>(value: &Option<T>, row: S) -> Result<S::Ok, S::Error>
    where
        T: Default + Serialize,
        S: Serializer,
    {
        match value {
            Some(value) => value.serialize(row),
            None => T::default().serialize(row),
        }
    }

    pub(super) fn deserialize<'de, T, D>(row: D) -> Result<Option<T>, D::Error>
    where
        T: Default + Deserialize<'de> + PartialEq,
        D: Deserializer<'de>,
    {
        let value = Option::<T>::deserialize(row)?;
        Ok(value.filter(|value| *value != T::default()))
    }
}

/// The 6 scalar denormalized entity key columns shared by every V3 telemetry table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScalarEntityKeys {
    /// Service entity key (16 hex chars or `""`).
    pub service_entity_key: String,
    /// Host entity key (16 hex chars or `""`).
    pub host_entity_key: String,
    /// Kubernetes Pod entity key (16 hex chars or `""`).
    pub k8s_pod_entity_key: String,
    /// Kubernetes Node entity key (16 hex chars or `""`).
    pub k8s_node_entity_key: String,
    /// Kubernetes Cluster entity key (16 hex chars or `""`).
    pub k8s_cluster_entity_key: String,
    /// Container entity key (16 hex chars or `""`).
    pub container_entity_key: String,
}

/// What an attribute was sent as when it was no text: a row keeps the text of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SentAs {
    /// A whole number: a row keeps its digits.
    WholeNumber,
    /// A number that may have decimals.
    Decimal,
    /// True or false.
    Flag,
    /// A list or a map, kept as its JSON text.
    Nested {
        /// Whether each text of digits in that JSON is a whole number: it is kept as a text there.
        digits_are_numbers: bool,
    },
}

impl SentAs {
    /// None of a text.
    fn of(value: &AnyValue) -> Option<Self> {
        match value {
            AnyValue::Int(_) => Some(Self::WholeNumber),
            AnyValue::Double(_) => Some(Self::Decimal),
            AnyValue::Bool(_) => Some(Self::Flag),
            AnyValue::Array(_) | AnyValue::KvList(_) => Some(Self::Nested {
                digits_are_numbers: digits_are_numbers(value),
            }),
            AnyValue::Empty | AnyValue::String(_) | AnyValue::Bytes(_) => None,
        }
    }
}

/// What the attributes of a row were sent as. A scrub rule that reads keys hides the texts under
/// them, and keeps numbers, true and false, and the shape of a list or a map. No column.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SentAttributes {
    /// The row's own attributes that were sent as something else than a text.
    pub own: BTreeMap<String, SentAs>,
    /// For each of a span's events, the attributes in which digits are whole numbers. Its JSON
    /// keeps those as texts, and tells all else by itself.
    pub numbers_of_events: Vec<BTreeSet<String>>,
    /// The same for each of a span's links.
    pub numbers_of_links: Vec<BTreeSet<String>>,
}

impl SentAttributes {
    /// Whether one of the row's own attributes was sent as a list or a map.
    pub fn is_nested(&self, key: &str) -> bool {
        matches!(self.own.get(key), Some(SentAs::Nested { .. }))
    }
}

/// Whether a text is the digits of a whole number.
pub(crate) fn is_whole_number(text: &str) -> bool {
    text.parse::<i64>().is_ok()
}

/// Whether `value` holds a whole number, and no text that reads as one: each text of digits in
/// what a row keeps of it is a number then. A mixed value answers no, and its digits are texts.
fn digits_are_numbers(value: &AnyValue) -> bool {
    let mut holds_a_number = false;
    let mut to_read = vec![value];
    while let Some(value) = to_read.pop() {
        match value {
            AnyValue::Int(_) => holds_a_number = true,
            AnyValue::String(text) if is_whole_number(text) => return false,
            AnyValue::Bytes(_) => return false,
            AnyValue::Array(items) => to_read.extend(items),
            AnyValue::KvList(entries) => to_read.extend(entries.iter().map(|entry| &entry.value)),
            AnyValue::Empty | AnyValue::String(_) | AnyValue::Bool(_) | AnyValue::Double(_) => {}
        }
    }
    holds_a_number
}

/// A row of ClickHouse's `LogItemV3`, which works out `attributeKeys` itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Log event timestamp (DateTime64).
    pub time: String,
    /// Log event timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Normalized severity text.
    pub severity_text: String,
    /// OTel severity number (0..=24).
    pub severity_number: i32,
    /// Flattened string-string attribute map.
    pub attributes: BTreeMap<String, String>,
    /// What the attributes were sent as, of which `attributes` holds the texts. No column.
    #[serde(skip)]
    pub sent: SentAttributes,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Optional 32-char trace ID.
    #[serde(default, with = "nothing")]
    pub trace_id: Option<String>,
    /// Optional 16-char span ID.
    #[serde(default, with = "nothing")]
    pub span_id: Option<String>,
    /// Session replay correlation ID (`""` when absent).
    pub session_id: String,
    /// Log body text.
    #[serde(default, with = "nothing")]
    pub body: Option<String>,
    /// Observed timestamp in Unix nanoseconds.
    #[serde(default, with = "nothing")]
    pub observed_time_unix_nano: Option<u64>,
    /// Dropped attributes count.
    pub dropped_attributes_count: Option<u32>,
    /// W3C trace flags.
    pub flags: Option<u32>,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// A row of ClickHouse's `MetricItemV3`, which works out `attributeKeys` itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Metric name.
    pub name: String,
    /// Aggregation temporality (`"Delta"`, `"Cumulative"`, or `None`).
    pub aggregation_temporality: Option<String>,
    /// Point type (`"Sum"`, `"Gauge"`, `"Histogram"`, `"ExponentialHistogram"`, `"Summary"`).
    pub metric_point_type: Option<String>,
    /// Point timestamp (DateTime64).
    pub time: String,
    /// Optional interval start timestamp (DateTime64).
    pub start_time: Option<String>,
    /// Point timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Optional interval start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: Option<u64>,
    /// Flattened attribute map.
    pub attributes: BTreeMap<String, String>,
    /// Monitor step ID (`""` for OTLP metrics).
    pub monitor_step_id: String,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Monotonicity flag for Sums.
    pub is_monotonic: Option<bool>,
    /// Observation count (`None` on `FLAG_NO_RECORDED_VALUE` stale markers).
    pub count: Option<u64>,
    /// Observation sum (`None` on stale markers).
    pub sum: Option<f64>,
    /// Scalar gauge/sum value (`None` on stale markers).
    pub value: Option<f64>,
    /// Minimum observed value (`None` on stale markers).
    pub min: Option<f64>,
    /// Maximum observed value (`None` on stale markers).
    pub max: Option<f64>,
    /// Histogram bucket counts (`[]` on stale markers).
    pub bucket_counts: Vec<u64>,
    /// Histogram explicit upper bounds (kept on stale markers to name series).
    pub explicit_bounds: Vec<f64>,
    /// Exponential histogram scale.
    pub scale: Option<i32>,
    /// Exponential histogram zero bucket count (`0` on stale markers).
    pub zero_count: Option<u64>,
    /// Exponential histogram positive bucket offset.
    pub positive_offset: Option<i32>,
    /// Exponential histogram positive bucket counts (`[]` on stale markers).
    pub positive_bucket_counts: Vec<u64>,
    /// Exponential histogram negative bucket offset.
    pub negative_offset: Option<i32>,
    /// Exponential histogram negative bucket counts (`[]` on stale markers).
    pub negative_bucket_counts: Vec<u64>,
    /// Summary quantiles (kept on stale markers to name series).
    pub summary_quantiles: Vec<f64>,
    /// Summary values (`[]` on stale markers).
    pub summary_values: Vec<f64>,
    /// First exemplar trace ID.
    pub trace_id: Option<String>,
    /// First exemplar span ID.
    pub span_id: Option<String>,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// A row of ClickHouse's `SpanItemV3`, which works out `attributeKeys` itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpanItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Span start time (DateTime64).
    pub start_time: String,
    /// Span end time (DateTime64).
    pub end_time: String,
    /// Span start time in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Span duration in nanoseconds.
    pub duration_unix_nano: u64,
    /// Span end time in Unix nanoseconds.
    pub end_time_unix_nano: u64,
    /// 32-char lowercase hex trace ID.
    pub trace_id: String,
    /// 16-char lowercase hex span ID.
    pub span_id: String,
    /// Session replay session ID (`""` when absent).
    pub session_id: String,
    /// Optional parent span ID.
    #[serde(default, with = "nothing")]
    pub parent_span_id: Option<String>,
    /// Optional W3C trace state.
    #[serde(default, with = "nothing")]
    pub trace_state: Option<String>,
    /// Flattened string-string attribute map.
    pub attributes: BTreeMap<String, String>,
    /// What the attributes were sent as, of which `attributes` holds the texts. No column.
    #[serde(skip)]
    pub sent: SentAttributes,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Span events JSON array.
    pub events: Vec<JsonValue>,
    /// Span links JSON array.
    pub links: Vec<JsonValue>,
    /// Status code (0 = Unset, 1 = Ok, 2 = Error).
    pub status_code: Option<i32>,
    /// Status message.
    pub status_message: Option<String>,
    /// Span operation name.
    pub name: Option<String>,
    /// Span kind string (`SPAN_KIND_SERVER`, `SPAN_KIND_CLIENT`, ...).
    pub kind: Option<String>,
    /// Whether this span carries at least one `"exception"` event.
    pub has_exception: bool,
    /// Whether this span has no parent span ID.
    pub is_root_span: bool,
    /// Whether this span is a root, SERVER, or CONSUMER span.
    pub is_entry_span: bool,
    // --- All 17 GenAI / LLM columns ---
    /// True when this span is an LLM/GenAI/agent operation.
    pub is_llm_span: bool,
    /// Normalized provider (`"openai"`, `"anthropic"`, `"azure.ai.openai"`, ...).
    #[serde(default, with = "nothing")]
    pub llm_system: Option<String>,
    /// Operation (`"chat"`, `"embeddings"`, `"execute_tool"`, ...).
    #[serde(default, with = "nothing")]
    pub llm_operation: Option<String>,
    /// Requested model ID.
    #[serde(default, with = "nothing")]
    pub llm_request_model: Option<String>,
    /// Served response model ID.
    #[serde(default, with = "nothing")]
    pub llm_response_model: Option<String>,
    /// Agent name.
    #[serde(default, with = "nothing")]
    pub llm_agent_name: Option<String>,
    /// Tool name.
    #[serde(default, with = "nothing")]
    pub llm_tool_name: Option<String>,
    /// Input token count (including cache read & write tokens).
    pub llm_input_tokens: i32,
    /// Output token count.
    pub llm_output_tokens: i32,
    /// Total token count.
    pub llm_total_tokens: i32,
    /// Call cost in USD (reported or catalog-estimated).
    pub llm_cost: f64,
    /// Conversation/session ID grouping LLM calls.
    pub llm_conversation_id: String,
    /// Internal employee user ID (never downstream customer!).
    #[serde(default, with = "nothing")]
    pub llm_user_id: Option<String>,
    /// Internal employee user email.
    #[serde(default, with = "nothing")]
    pub llm_user_email: Option<String>,
    /// Team / cost center.
    #[serde(default, with = "nothing")]
    pub llm_team: Option<String>,
    /// Call classification (`"answer"`, `"agent"`, `"tool"`, `"embedding"`, `"retrieval"`, `"other"`, or `""`).
    pub llm_call_kind: String,
    /// Answer quality / failure issue tags (`["failed"]`, `["empty"]`, ...).
    pub llm_issues: Vec<String>,
    /// Whether the call says it failed whatever its status says, which a pipeline can change
    /// after the call was judged. No column.
    #[serde(skip)]
    pub llm_failed_without_status: bool,
    /// Post-scrub user message preview (max 300 chars).
    pub llm_user_message_preview: String,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// A row of ClickHouse's `ProfileItemV3`, which works out `attributeKeys` itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Profile ID hex.
    pub profile_id: String,
    /// Linked trace ID.
    #[serde(default, with = "nothing")]
    pub trace_id: Option<String>,
    /// Linked span ID.
    #[serde(default, with = "nothing")]
    pub span_id: Option<String>,
    /// Profile start time.
    pub start_time: String,
    /// Profile end time.
    pub end_time: String,
    /// Profile start time in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Profile end time in Unix nanoseconds.
    pub end_time_unix_nano: u64,
    /// Duration in nanoseconds.
    pub duration_nano: u64,
    /// Profile sample type (e.g. `"cpu"`, `"samples"`).
    pub profile_type: String,
    /// Sample unit (e.g. `"nanoseconds"`, `"count"`).
    pub unit: String,
    /// Period type.
    #[serde(default, with = "nothing")]
    pub period_type: Option<String>,
    /// Sampling period.
    #[serde(default, with = "nothing")]
    pub period: Option<u64>,
    /// Attributes map.
    pub attributes: BTreeMap<String, String>,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Number of samples in this profile.
    pub sample_count: u64,
    /// Original payload format.
    #[serde(default, with = "nothing")]
    pub original_payload_format: Option<String>,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// Exact ClickHouse `ProfileSampleItemV3` row (24 columns).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSampleItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Parent profile ID.
    pub profile_id: String,
    /// Optional trace ID.
    #[serde(default, with = "nothing")]
    pub trace_id: Option<String>,
    /// Optional span ID.
    #[serde(default, with = "nothing")]
    pub span_id: Option<String>,
    /// Sample timestamp.
    pub time: String,
    /// Sample timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Resolved frame strings (leaf to root).
    pub stacktrace: Vec<String>,
    /// SHA-256 hex digest of the stacktrace.
    pub stacktrace_hash: String,
    /// Frame type tags.
    pub frame_types: Vec<String>,
    /// Sample value.
    pub value: u64,
    /// Profile type.
    pub profile_type: String,
    /// Sample labels.
    pub labels: BTreeMap<String, String>,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// Exact ClickHouse `ProfileStackV1` row (4 columns).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileStackV1 {
    /// Tenant project ID.
    pub project_id: String,
    /// SHA-256 hex digest of `stacktrace`.
    pub stacktrace_hash: String,
    /// Resolved stack frames.
    pub stacktrace: Vec<String>,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// A row of ClickHouse's `ExceptionItemV3`, which works out `attributeKeys` itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionItemV3 {
    /// Row UUIDv7 (`_id`).
    #[serde(rename = "_id")]
    pub id: String,
    /// Insertion timestamp.
    pub created_at: String,
    /// Tenant project ID.
    pub project_id: String,
    /// Primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity discriminator.
    pub primary_entity_type: Option<String>,
    /// Occurrence timestamp.
    pub time: String,
    /// Occurrence timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Exception class / type name.
    #[serde(default, with = "nothing")]
    pub exception_type: Option<String>,
    /// Post-scrub stack trace text.
    #[serde(default, with = "nothing")]
    pub stack_trace: Option<String>,
    /// Post-scrub exception message.
    #[serde(default, with = "nothing")]
    pub message: Option<String>,
    /// Span status code if extracted from a span.
    #[serde(default, with = "nothing")]
    pub span_status_code: Option<i32>,
    /// Whether the exception escaped the span scope.
    pub escaped: Option<bool>,
    /// Associated trace ID.
    #[serde(default, with = "nothing")]
    pub trace_id: Option<String>,
    /// Associated span ID.
    #[serde(default, with = "nothing")]
    pub span_id: Option<String>,
    /// Session replay session ID (`""` when absent).
    pub session_id: String,
    /// End-user ID (`""` when absent).
    pub user_id: String,
    /// Duplicate-of fingerprint (`""` when canonical).
    pub duplicate_of: String,
    /// Resolved group fingerprint (64 lowercase hex chars).
    pub fingerprint: String,
    /// Span name if extracted from a span.
    #[serde(default, with = "nothing")]
    pub span_name: Option<String>,
    /// Service release / version.
    #[serde(default, with = "nothing")]
    pub release: Option<String>,
    /// Deployment environment.
    #[serde(default, with = "nothing")]
    pub environment: Option<String>,
    /// Optional serialized parsed frames JSON.
    #[serde(default, with = "nothing")]
    pub parsed_frames: Option<String>,
    /// Attributes map.
    pub attributes: BTreeMap<String, String>,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// Sidecar ClickHouse `SecurityAddressVaultV1` row (5 columns).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityAddressVaultV1 {
    /// Project ID.
    pub project_id: String,
    /// Scrub hash token (`[HASHED:<16-hex>]`).
    pub token: String,
    /// Canonical IP address.
    pub address: String,
    /// First seen timestamp.
    pub first_seen_at: String,
    /// Last seen timestamp.
    pub last_seen_at: String,
}

/// Sidecar ClickHouse `SecurityUserVaultV1` row (5 columns).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityUserVaultV1 {
    /// Project ID.
    pub project_id: String,
    /// Scrub hash token (`[HASHED:<16-hex>]`).
    pub token: String,
    /// Original user value.
    pub user_value: String,
    /// First seen timestamp.
    pub first_seen_at: String,
    /// Last seen timestamp.
    pub last_seen_at: String,
}

/// Sidecar ClickHouse `ScrubRuleValueCountV1` row (8 columns).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScrubRuleValueCountV1 {
    /// Project ID.
    pub project_id: String,
    /// Scrub rule ID.
    pub scrub_rule_id: String,
    /// Signal (`"logs"` or `"traces"`).
    pub signal: String,
    /// Service / primary entity ID.
    pub service_id: String,
    /// Service version (`""` if absent).
    pub service_version: String,
    /// Truncated hour timestamp.
    pub hour: String,
    /// Number of values modified by the rule.
    pub value_count: u64,
    /// Timestamp of last modification.
    pub last_changed_at: String,
}

// ============================================================================
// 7. Conversion Helpers (OTLP -> ClickHouse V3 Rows)
// ============================================================================

/// Largest Unix nanosecond timestamp storable in ClickHouse `DateTime64(9)` (`i64::MAX`,
/// `2262-04-11T23:47:16.854775807Z`, matching Node's `MAX_STORABLE_LOG_UNIX_NANO_DIGITS`).
pub const MAX_STORABLE_UNIX_NANO: u64 = i64::MAX as u64;

/// Returns `Some(unix_nano)` when `unix_nano` is non-zero and fits within ClickHouse's
/// `DateTime64(9)` ceiling (`<= i64::MAX`), or `None` when unset or out of storable range.
pub fn storable_unix_nano(unix_nano: u64) -> Option<u64> {
    (unix_nano > 0 && unix_nano <= MAX_STORABLE_UNIX_NANO).then_some(unix_nano)
}

/// The time `unix_nano` says; `fallback` when it says none or lies past ClickHouse's
/// `DateTime64(9)` ceiling (the year 2262).
fn utc_time(unix_nano: u64, fallback: DateTime<Utc>) -> DateTime<Utc> {
    let Some(unix_nano) = storable_unix_nano(unix_nano) else {
        return fallback;
    };
    let secs = i64::try_from(unix_nano / 1_000_000_000).unwrap_or(fallback.timestamp());
    let nanos = (unix_nano % 1_000_000_000) as u32;
    Utc.timestamp_opt(secs, nanos).single().unwrap_or(fallback)
}

/// Formats Unix nanoseconds into ClickHouse `DateTime64(6)` UTC string (`YYYY-MM-DD HH:MM:SS.ffffff`).
pub fn format_ch_datetime64(unix_nano: u64, fallback: DateTime<Utc>) -> String {
    utc_time(unix_nano, fallback)
        .format("%Y-%m-%d %H:%M:%S%.6f")
        .to_string()
}

/// Formats a `DateTime<Utc>` into ClickHouse `DateTime` UTC string (`YYYY-MM-DD HH:MM:SS`).
pub fn format_ch_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Until when a row is kept (`now + retention_days`), at most the longest a retention may be set
/// to.
pub(crate) fn retention_date(now: DateTime<Utc>, retention_days: i64) -> DateTime<Utc> {
    now + ChronoDuration::days(retention_days.clamp(
        1,
        crate::validation::TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
    ))
}

/// Computes ClickHouse `retentionDate` string ([`retention_date`]).
pub fn format_retention_date(now: DateTime<Utc>, retention_days: i64) -> String {
    format_ch_datetime(retention_date(now, retention_days))
}

/// Maps OTLP SpanKind integer to ClickHouse stored enum string.
pub fn span_kind_to_str(kind: i32) -> &'static str {
    match kind {
        2 => "SPAN_KIND_SERVER",
        3 => "SPAN_KIND_CLIENT",
        4 => "SPAN_KIND_PRODUCER",
        5 => "SPAN_KIND_CONSUMER",
        _ => "SPAN_KIND_INTERNAL",
    }
}

/// Returns `true` if a span is an entry span (`isRootSpan || SERVER || CONSUMER`).
pub fn compute_is_entry_span(is_root_span: bool, kind: Option<&str>) -> bool {
    is_root_span || matches!(kind, Some("SPAN_KIND_SERVER" | "SPAN_KIND_CONSUMER"))
}

/// Maps OTLP `AggregationTemporality` integer to ClickHouse string.
pub fn temporality_to_str(t: i32) -> Option<String> {
    match t {
        1 => Some("Delta".to_string()),
        2 => Some("Cumulative".to_string()),
        _ => None,
    }
}

/// Maps an OTel `severity_number` (`0..=24`) to OneUptime's 7 canonical severity words.
pub fn canonical_severity_text_for_number(severity_number: i32) -> &'static str {
    match severity_number {
        1..=4 => "Trace",
        5..=8 => "Debug",
        9..=12 => "Information",
        13..=16 => "Warning",
        17..=20 => "Error",
        21..=24 => "Fatal",
        _ => "Unspecified",
    }
}

/// Resolves a log severity text string (any case/whitespace) to an OTel severity number (`0..=24`).
pub fn log_severity_number_from_text(severity_text: &str) -> i32 {
    let trimmed = severity_text.trim();
    if trimmed.is_empty() {
        return 0;
    }
    crate::pipelines::log_severity_number_from_text(&trimmed.to_ascii_uppercase())
}

/// Normalizes log severity to OneUptime's 7 canonical words (`Fatal`, `Error`,
/// `Warning`, `Information`, `Debug`, `Trace`, `Unspecified`) and its OTel `severity_number`
/// (matching `packages/Common/Types/Log/LogSeverity.ts` & `OtelLogsIngestService.ts`).
///
/// A `severity_number` of OpenTelemetry's (1 to 24) wins over `severity_text`. Without one, as
/// where a logger sends a level of its own such as 50, `severity_text` is resolved through the
/// full 35+ spelling + numbered-step + Go `slog` table (`log_severity_number_from_text`).
pub fn normalize_severity_text(severity_text: &str, severity_number: i32) -> (String, i32) {
    let resolved_num = match severity_number {
        1..=24 => severity_number,
        _ => log_severity_number_from_text(severity_text),
    };
    let canonical = canonical_severity_text_for_number(resolved_num);
    (canonical.to_string(), resolved_num)
}

/// How deep a map in an attribute is flattened under its key; one nested deeper stays whole.
const MAX_FLATTEN_DEPTH: usize = 8;

fn insert_flattened_any_value(
    map: &mut BTreeMap<String, String>,
    sent: &mut BTreeMap<String, SentAs>,
    key: String,
    value: &AnyValue,
    depth: usize,
) {
    if let AnyValue::KvList(entries) = value {
        // Keep GenAI structured message lists as JSON text so scrub rules & conversation readers reach them.
        // A map numbered as a list is not one: its messages are read under `gen_ai.prompt.0.role`.
        let bare_key = key
            .strip_prefix("resource.")
            .or_else(|| key.strip_prefix("scope."))
            .unwrap_or(&key);
        let is_numbered = entries
            .iter()
            .all(|entry| entry.key.bytes().all(|byte| byte.is_ascii_digit()));
        if depth < MAX_FLATTEN_DEPTH
            && !entries.is_empty()
            && (is_numbered || !crate::special_logs::is_genai_json_text_attribute(bare_key))
        {
            for child in entries {
                if child.key.is_empty() {
                    continue;
                }
                let child_key = format!("{key}.{}", child.key);
                insert_flattened_any_value(map, sent, child_key, &child.value, depth + 1);
            }
            return;
        }
    }
    match SentAs::of(value) {
        Some(sent_as) => sent.insert(key.clone(), sent_as),
        None => sent.remove(&key),
    };
    map.insert(key, value.to_attr_string());
}

/// Flattens resource, scope, and record attributes into a single `BTreeMap<String, String>`
/// with `resource.` and `scope.` prefixes and recursive dotted flattening of nested
/// `KvList` maps matching OneUptime's ClickHouse storage convention (`Telemetry.ts:600-790`).
pub fn flatten_attributes(
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    record_attrs: &[KeyValue],
) -> BTreeMap<String, String> {
    flatten_attributes_as_sent(resource, scope, record_attrs).0
}

/// [`flatten_attributes`], and what they were sent as.
fn flatten_attributes_as_sent(
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    record_attrs: &[KeyValue],
) -> (BTreeMap<String, String>, SentAttributes) {
    let mut map = BTreeMap::new();
    let mut sent = BTreeMap::new();
    if let Some(res) = resource {
        for kv in &res.attributes {
            let key = format!("resource.{}", kv.key);
            insert_flattened_any_value(&mut map, &mut sent, key, &kv.value, 0);
        }
    }
    for kv in record_attrs {
        insert_flattened_any_value(&mut map, &mut sent, kv.key.clone(), &kv.value, 0);
    }
    // Last, so that no attribute of a record stands for its scope.
    if let Some(sc) = scope {
        if !sc.name.is_empty() {
            map.insert("scope.name".to_string(), sc.name.clone());
        }
        if !sc.version.is_empty() {
            map.insert("scope.version".to_string(), sc.version.clone());
        }
        for kv in &sc.attributes {
            let key = format!("scope.{}", kv.key);
            insert_flattened_any_value(&mut map, &mut sent, key, &kv.value, 0);
        }
    }
    let sent = SentAttributes {
        own: sent,
        ..SentAttributes::default()
    };
    (map, sent)
}

/// The attributes of a span's event or link as Node wrote them (`TelemetryUtil.getAttributes`):
/// flat as the span's own, each map in them under dotted keys, and a whole number as its digits.
/// With them the keys under which digits are whole numbers ([`digits_are_numbers`]).
fn flat_json_attributes(attributes: &[KeyValue]) -> (JsonMap<String, JsonValue>, BTreeSet<String>) {
    fn json_of(value: &AnyValue) -> JsonValue {
        match value {
            AnyValue::Int(whole) => JsonValue::String(whole.to_string()),
            AnyValue::Double(number) => json_number(*number),
            AnyValue::Array(items) => items.iter().map(json_of).collect(),
            AnyValue::KvList(entries) => entries
                .iter()
                .map(|entry| (entry.key.clone(), json_of(&entry.value)))
                .collect(),
            other => other.to_json_value(),
        }
    }
    fn insert(
        flat: &mut JsonMap<String, JsonValue>,
        numbers: &mut BTreeSet<String>,
        key: String,
        value: &AnyValue,
        depth: usize,
    ) {
        match value {
            AnyValue::KvList(entries) if depth < MAX_FLATTEN_DEPTH => {
                for entry in entries.iter().filter(|entry| !entry.key.is_empty()) {
                    let entry_key = format!("{key}.{}", entry.key);
                    insert(flat, numbers, entry_key, &entry.value, depth + 1);
                }
            }
            _ => {
                if digits_are_numbers(value) {
                    numbers.insert(key.clone());
                } else {
                    numbers.remove(&key);
                }
                flat.insert(key, json_of(value));
            }
        }
    }
    let mut flat = JsonMap::new();
    let mut numbers = BTreeSet::new();
    for attribute in attributes.iter().filter(|kv| !kv.key.is_empty()) {
        let key = attribute.key.clone();
        insert(&mut flat, &mut numbers, key, &attribute.value, 0);
    }
    (flat, numbers)
}

pub(super) fn merge_resource_stamps(
    attributes: &mut BTreeMap<String, String>,
    stamps: &BTreeMap<String, String>,
) {
    for (k, v) in stamps {
        if !k.is_empty() && !v.is_empty() {
            attributes.insert(k.clone(), v.clone());
        }
    }
}

/// Extracts session replay correlation ID from flattened attributes.
pub fn extract_session_id(attrs: &BTreeMap<String, String>) -> String {
    for key in [
        "session.id",
        "resource.session.id",
        "rum.session.id",
        "resource.rum.session.id",
    ] {
        if let Some(val) = attrs.get(key) {
            if !val.trim().is_empty() {
                return val.trim().to_string();
            }
        }
    }
    String::new()
}

/// Extracts first non-empty exemplar `(trace_id, span_id)` pair.
pub fn extract_exemplar_ids(exemplars: &[OtlpExemplar]) -> (Option<String>, Option<String>) {
    for ex in exemplars {
        if !ex.trace_id.is_empty() {
            return (
                Some(kept_name(&ex.trace_id).to_string()),
                if ex.span_id.is_empty() {
                    None
                } else {
                    Some(kept_name(&ex.span_id).to_string())
                },
            );
        }
    }
    (None, None)
}

/// Context required to materialize ClickHouse rows for a resource block.
#[derive(Debug, Clone)]
pub struct RowMaterializeContext {
    /// Owning project ID.
    pub project_id: String,
    /// Resolved primary entity ID.
    pub primary_entity_id: String,
    /// Primary entity type discriminator (Node's `ServiceType`, e.g. `"OpenTelemetry"`).
    pub primary_entity_type: String,
    /// Resource-level entity keys.
    pub entity_keys: Vec<String>,
    /// Resource-level scalar entity keys.
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Cross-cutting OneUptime resource ID/name attributes (`oneuptime.service.*`,
    /// `oneuptime.host.*`, `oneuptime.docker.host.*`, `oneuptime.podman.host.*`,
    /// `oneuptime.kubernetes.cluster.*`, `oneuptime.database.server.*`) stamped
    /// onto every row (`Telemetry.ts:525-596`).
    pub resource_stamps: BTreeMap<String, String>,
    /// Retention days for TTL calculation.
    pub retention_days: i64,
    /// Ingestion timestamp.
    pub now: DateTime<Utc>,
}

/// Converts a single `OtlpLogRecord` to a `LogItemV3` row.
pub fn log_record_to_row(
    rec: &OtlpLogRecord,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
) -> LogItemV3 {
    let (mut attributes, sent) = flatten_attributes_as_sent(resource, scope, &rec.attributes);
    merge_resource_stamps(&mut attributes, &ctx.resource_stamps);
    say_original_time(&mut attributes, rec.time_unix_nano, ctx.now);
    if !rec.event_name.is_empty() {
        attributes
            .entry("event.name".to_string())
            .or_insert_with(|| rec.event_name.clone());
    }
    let session_id = extract_session_id(&attributes);
    let ts_nano = kept_unix_nano(rec.time_unix_nano, ctx.now)
        .unwrap_or_else(|| point_time(rec.observed_time_unix_nano, ctx));
    let (severity_text, severity_number) =
        normalize_severity_text(&rec.severity_text, rec.severity_number);

    LogItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(ctx.now),
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        time: format_ch_datetime64(ts_nano, ctx.now),
        time_unix_nano: ts_nano,
        severity_text,
        severity_number,
        attributes,
        sent,
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        trace_id: if rec.trace_id.is_empty() {
            None
        } else {
            Some(kept_name(&rec.trace_id).to_string())
        },
        span_id: if rec.span_id.is_empty() {
            None
        } else {
            Some(kept_name(&rec.span_id).to_string())
        },
        session_id,
        body: rec
            .body
            .as_ref()
            .map(crate::special_logs::log_body_to_stored_string),
        observed_time_unix_nano: storable_unix_nano(rec.observed_time_unix_nano),
        dropped_attributes_count: Some(rec.dropped_attributes_count),
        flags: Some(rec.flags),
        retention_date: format_retention_date(ctx.now, ctx.retention_days),
    }
}

/// Converts a single `OtlpSpan` to a `SpanItemV3` row (before pipeline/LLM enrichment).
pub fn span_to_row(
    sp: &OtlpSpan,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
) -> SpanItemV3 {
    let (mut attributes, mut sent) = flatten_attributes_as_sent(resource, scope, &sp.attributes);
    merge_resource_stamps(&mut attributes, &ctx.resource_stamps);
    say_original_time(&mut attributes, sp.start_time_unix_nano, ctx.now);

    // Parse & strip OneUptime's W3C `tracestate` member (`oneuptime=sid:...;p:...`):
    // links backend spans to the browser replay session, blanks synthetic browser parent
    // span IDs so entry spans become root spans, and removes `oneuptime=...` from traceState
    // so the session ID lives ONLY in `sessionId` for GDPR erasure.
    let parsed_ts = crate::span_repair::parse_session_trace_state(&sp.trace_state);
    // The recording's id outranks a `session.id` that the span has itself: that is also where
    // several LLM SDKs keep the id of a conversation (#18714).
    let session_id = match &parsed_ts.session_trace_state {
        Some(member) => member.session_id.clone(),
        None => extract_session_id(&attributes),
    };
    let parent_is_synthetic = parsed_ts
        .session_trace_state
        .as_ref()
        .and_then(|st| st.synthetic_parent_span_id.as_deref())
        .is_some_and(|syn| {
            !sp.parent_span_id.is_empty() && sp.parent_span_id.eq_ignore_ascii_case(syn)
        });
    let effective_parent_span_id = if sp.parent_span_id.is_empty() || parent_is_synthetic {
        None
    } else {
        Some(kept_name(&sp.parent_span_id).to_string())
    };
    let is_root_span = effective_parent_span_id.is_none();
    let kind_str = span_kind_to_str(sp.kind);
    let is_entry_span = compute_is_entry_span(is_root_span, Some(kind_str));
    let start_time_unix_nano = point_time(sp.start_time_unix_nano, ctx);
    // A span that is stored as of its arrival took as long all the same, and each of its events
    // happened as long after it began.
    let is_moved = sp.start_time_unix_nano > 0 && start_time_unix_nano != sp.start_time_unix_nano;
    let moved_with_span = |unix_nano: u64| {
        if !is_moved {
            return point_time(unix_nano, ctx);
        }
        let after = unix_nano.saturating_sub(sp.start_time_unix_nano);
        let moved = start_time_unix_nano.checked_add(after);
        moved
            .and_then(storable_unix_nano)
            .unwrap_or(start_time_unix_nano)
    };
    let end_time_unix_nano = moved_with_span(sp.end_time_unix_nano);

    let events: Vec<JsonValue> = sp
        .events
        .iter()
        .map(|ev| {
            // The time as JSON says one, with its zone, and all its digits as text: a reader's
            // number would round them.
            let unix_nano = moved_with_span(ev.time_unix_nano);
            let time = utc_time(unix_nano, ctx.now);
            let (attributes, numbers) = flat_json_attributes(&ev.attributes);
            sent.numbers_of_events.push(numbers);
            serde_json::json!({
                "name": ev.name,
                "time": time.to_rfc3339_opts(SecondsFormat::Millis, true),
                "timeUnixNano": unix_nano.to_string(),
                "attributes": attributes,
            })
        })
        .collect();
    // An exception its emitter declared no defect (`error.class`) is none (Node's
    // `getSpanEvents`): the span files no Issue for it, and drop filters read it so.
    let has_exception = events.iter().any(is_reported_exception_event);

    let links: Vec<JsonValue> = sp
        .links
        .iter()
        .map(|lk| {
            let (attributes, numbers) = flat_json_attributes(&lk.attributes);
            sent.numbers_of_links.push(numbers);
            serde_json::json!({
                "traceId": kept_name(&lk.trace_id),
                "spanId": kept_name(&lk.span_id),
                "attributes": attributes,
            })
        })
        .collect();

    SpanItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(ctx.now),
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        start_time: format_ch_datetime64(start_time_unix_nano, ctx.now),
        end_time: format_ch_datetime64(end_time_unix_nano, ctx.now),
        start_time_unix_nano,
        duration_unix_nano: end_time_unix_nano.saturating_sub(start_time_unix_nano),
        end_time_unix_nano,
        trace_id: kept_name(&sp.trace_id).to_string(),
        span_id: kept_name(&sp.span_id).to_string(),
        session_id,
        parent_span_id: effective_parent_span_id,
        trace_state: if parsed_ts.remaining_trace_state.is_empty() {
            None
        } else {
            Some(parsed_ts.remaining_trace_state)
        },
        attributes,
        sent,
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        events,
        links,
        status_code: Some(sp.status_code),
        status_message: Some(sp.status_message.clone()),
        name: Some(sp.name.clone()),
        kind: Some(kind_str.to_string()),
        has_exception,
        is_root_span,
        is_entry_span,
        is_llm_span: false,
        llm_system: None,
        llm_operation: None,
        llm_request_model: None,
        llm_response_model: None,
        llm_agent_name: None,
        llm_tool_name: None,
        llm_input_tokens: 0,
        llm_output_tokens: 0,
        llm_total_tokens: 0,
        llm_cost: 0.0,
        llm_conversation_id: String::new(),
        llm_user_id: None,
        llm_user_email: None,
        llm_team: None,
        llm_call_kind: String::new(),
        llm_issues: Vec::new(),
        llm_failed_without_status: false,
        llm_user_message_preview: String::new(),
        retention_date: format_retention_date(ctx.now, ctx.retention_days),
    }
}

/// When a data point was taken, a span began or ended, or an event of it happened, in nanoseconds:
/// when it arrived, for one that does not say, or says a time that nothing is stored under
/// ([`crate::kept_times`]). Its other columns of that time say the same.
fn point_time(time_unix_nano: u64, ctx: &RowMaterializeContext) -> u64 {
    kept_unix_nano(time_unix_nano, ctx.now)
        .unwrap_or_else(|| ctx.now.timestamp_nanos_opt().unwrap_or(0) as u64)
}

/// When a data point was taken, as [`point_time`] says, or none if nothing is stored of it.
fn stored_point_time(time_unix_nano: u64, ctx: &RowMaterializeContext) -> Option<u64> {
    (!is_point_left_out(time_unix_nano, ctx.now)).then(|| point_time(time_unix_nano, ctx))
}

/// The rows of a metric's points, all at once.
pub fn metric_to_rows(
    metric: &OtlpMetric,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
) -> Vec<MetricItemV3> {
    metric_rows(metric, resource, scope, ctx).collect()
}

/// Converts the datapoints of an `OtlpMetric` into `MetricItemV3` rows, each when it is asked for,
/// handling `FLAG_NO_RECORDED_VALUE` stale markers cleanly across all 5 point types. None is made of
/// a point that is left out for its time ([`crate::kept_times::is_metric_left_out`]).
pub(crate) fn metric_rows<'a>(
    metric: &'a OtlpMetric,
    resource: Option<&'a OtlpResource>,
    scope: Option<&'a InstrumentationScope>,
    ctx: &'a RowMaterializeContext,
) -> Box<dyn Iterator<Item = MetricItemV3> + Send + 'a> {
    let retention_date = format_retention_date(ctx.now, ctx.retention_days);
    let created_at = format_ch_datetime(ctx.now);

    match &metric.data {
        OtlpMetricData::Empty => Box::new(std::iter::empty()),
        OtlpMetricData::Gauge(pts) => Box::new(pts.iter().filter_map(move |dp| {
            let taken_at = stored_point_time(dp.time_unix_nano, ctx)?;
            let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
            let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
            merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
            let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
            Some(MetricItemV3 {
                id: Uuid::now_v7().to_string(),
                created_at: created_at.clone(),
                project_id: ctx.project_id.clone(),
                primary_entity_id: ctx.primary_entity_id.clone(),
                primary_entity_type: Some(ctx.primary_entity_type.clone()),
                name: kept_name(&metric.name).to_string(),
                aggregation_temporality: None,
                metric_point_type: Some("Gauge".to_string()),
                time: format_ch_datetime64(taken_at, ctx.now),
                start_time: storable_unix_nano(dp.start_time_unix_nano)
                    .map(|ns| format_ch_datetime64(ns, ctx.now)),
                time_unix_nano: taken_at,
                start_time_unix_nano: storable_unix_nano(dp.start_time_unix_nano),
                attributes: attrs,
                monitor_step_id: String::new(),
                entity_keys: ctx.entity_keys.clone(),
                scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                is_monotonic: None,
                count: None,
                sum: None,
                value: if stale {
                    None
                } else {
                    finite_f64(dp.value.map(NumberValue::as_f64))
                },
                min: None,
                max: None,
                bucket_counts: Vec::new(),
                explicit_bounds: Vec::new(),
                scale: Some(0),
                zero_count: Some(0),
                positive_offset: Some(0),
                positive_bucket_counts: Vec::new(),
                negative_offset: Some(0),
                negative_bucket_counts: Vec::new(),
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id,
                span_id,
                retention_date: retention_date.clone(),
            })
        })),
        OtlpMetricData::Sum {
            data_points,
            aggregation_temporality,
            is_monotonic,
        } => Box::new(data_points.iter().filter_map(move |dp| {
            let taken_at = stored_point_time(dp.time_unix_nano, ctx)?;
            let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
            let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
            merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
            let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
            Some(MetricItemV3 {
                id: Uuid::now_v7().to_string(),
                created_at: created_at.clone(),
                project_id: ctx.project_id.clone(),
                primary_entity_id: ctx.primary_entity_id.clone(),
                primary_entity_type: Some(ctx.primary_entity_type.clone()),
                name: kept_name(&metric.name).to_string(),
                aggregation_temporality: temporality_to_str(*aggregation_temporality),
                metric_point_type: Some("Sum".to_string()),
                time: format_ch_datetime64(taken_at, ctx.now),
                start_time: storable_unix_nano(dp.start_time_unix_nano)
                    .map(|ns| format_ch_datetime64(ns, ctx.now)),
                time_unix_nano: taken_at,
                start_time_unix_nano: storable_unix_nano(dp.start_time_unix_nano),
                attributes: attrs,
                monitor_step_id: String::new(),
                entity_keys: ctx.entity_keys.clone(),
                scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                is_monotonic: Some(*is_monotonic),
                count: None,
                sum: None,
                value: if stale {
                    None
                } else {
                    finite_f64(dp.value.map(NumberValue::as_f64))
                },
                min: None,
                max: None,
                bucket_counts: Vec::new(),
                explicit_bounds: Vec::new(),
                scale: Some(0),
                zero_count: Some(0),
                positive_offset: Some(0),
                positive_bucket_counts: Vec::new(),
                negative_offset: Some(0),
                negative_bucket_counts: Vec::new(),
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id,
                span_id,
                retention_date: retention_date.clone(),
            })
        })),
        OtlpMetricData::Histogram {
            data_points,
            aggregation_temporality,
        } => Box::new(data_points.iter().filter_map(move |dp| {
            let taken_at = stored_point_time(dp.time_unix_nano, ctx)?;
            let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
            let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
            merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
            let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
            Some(MetricItemV3 {
                id: Uuid::now_v7().to_string(),
                created_at: created_at.clone(),
                project_id: ctx.project_id.clone(),
                primary_entity_id: ctx.primary_entity_id.clone(),
                primary_entity_type: Some(ctx.primary_entity_type.clone()),
                name: kept_name(&metric.name).to_string(),
                aggregation_temporality: temporality_to_str(*aggregation_temporality),
                metric_point_type: Some("Histogram".to_string()),
                time: format_ch_datetime64(taken_at, ctx.now),
                start_time: storable_unix_nano(dp.start_time_unix_nano)
                    .map(|ns| format_ch_datetime64(ns, ctx.now)),
                time_unix_nano: taken_at,
                start_time_unix_nano: storable_unix_nano(dp.start_time_unix_nano),
                attributes: attrs,
                monitor_step_id: String::new(),
                entity_keys: ctx.entity_keys.clone(),
                scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                is_monotonic: None,
                count: if stale { None } else { Some(dp.count) },
                sum: if stale { None } else { finite_f64(dp.sum) },
                value: if stale { None } else { finite_f64(dp.sum) },
                min: if stale { None } else { finite_f64(dp.min) },
                max: if stale { None } else { finite_f64(dp.max) },
                bucket_counts: if stale {
                    Vec::new()
                } else {
                    dp.bucket_counts.clone()
                },
                explicit_bounds: dp
                    .explicit_bounds
                    .iter()
                    .copied()
                    .filter(|b| b.is_finite())
                    .collect(),
                scale: Some(0),
                zero_count: Some(0),
                positive_offset: Some(0),
                positive_bucket_counts: Vec::new(),
                negative_offset: Some(0),
                negative_bucket_counts: Vec::new(),
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id,
                span_id,
                retention_date: retention_date.clone(),
            })
        })),
        OtlpMetricData::ExponentialHistogram {
            data_points,
            aggregation_temporality,
        } => Box::new(data_points.iter().filter_map(move |dp| {
            let taken_at = stored_point_time(dp.time_unix_nano, ctx)?;
            let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
            let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
            merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
            let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
            Some(MetricItemV3 {
                id: Uuid::now_v7().to_string(),
                created_at: created_at.clone(),
                project_id: ctx.project_id.clone(),
                primary_entity_id: ctx.primary_entity_id.clone(),
                primary_entity_type: Some(ctx.primary_entity_type.clone()),
                name: kept_name(&metric.name).to_string(),
                aggregation_temporality: temporality_to_str(*aggregation_temporality),
                metric_point_type: Some("ExponentialHistogram".to_string()),
                time: format_ch_datetime64(taken_at, ctx.now),
                start_time: storable_unix_nano(dp.start_time_unix_nano)
                    .map(|ns| format_ch_datetime64(ns, ctx.now)),
                time_unix_nano: taken_at,
                start_time_unix_nano: storable_unix_nano(dp.start_time_unix_nano),
                attributes: attrs,
                monitor_step_id: String::new(),
                entity_keys: ctx.entity_keys.clone(),
                scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                is_monotonic: None,
                count: if stale { None } else { Some(dp.count) },
                sum: if stale { None } else { finite_f64(dp.sum) },
                value: if stale { None } else { finite_f64(dp.sum) },
                min: if stale { None } else { finite_f64(dp.min) },
                max: if stale { None } else { finite_f64(dp.max) },
                bucket_counts: Vec::new(),
                explicit_bounds: Vec::new(),
                scale: Some(dp.scale),
                zero_count: Some(if stale { 0 } else { dp.zero_count }),
                positive_offset: Some(dp.positive.offset),
                positive_bucket_counts: if stale {
                    Vec::new()
                } else {
                    dp.positive.bucket_counts.clone()
                },
                negative_offset: Some(dp.negative.offset),
                negative_bucket_counts: if stale {
                    Vec::new()
                } else {
                    dp.negative.bucket_counts.clone()
                },
                summary_quantiles: Vec::new(),
                summary_values: Vec::new(),
                trace_id,
                span_id,
                retention_date: retention_date.clone(),
            })
        })),
        OtlpMetricData::Summary(pts) => Box::new(pts.iter().filter_map(move |dp| {
            summary_metric_row(
                dp,
                metric,
                resource,
                scope,
                ctx,
                &created_at,
                &retention_date,
            )
        })),
    }
}

fn summary_metric_row(
    dp: &SummaryDataPoint,
    metric: &OtlpMetric,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
    created_at: &str,
    retention_date: &str,
) -> Option<MetricItemV3> {
    let taken_at = stored_point_time(dp.time_unix_nano, ctx)?;
    let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
    let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
    merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
    let of_a_quantile = dp
        .quantile_values
        .iter()
        .filter(|qv| qv.quantile.is_finite());
    let (mut quantiles, mut values): (Vec<f64>, Vec<f64>) = of_a_quantile
        .clone()
        .filter(|qv| qv.value.is_finite())
        .map(|qv| (qv.quantile, qv.value))
        .unzip();
    if stale {
        // Every quantile names a series the marker ends, whatever its value.
        values.clear();
        let all = quantiles
            .into_iter()
            .chain(of_a_quantile.map(|qv| qv.quantile));
        let all = each_once(all.map(f64::to_bits));
        quantiles = all.into_iter().map(f64::from_bits).collect();
    }
    Some(MetricItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: created_at.to_string(),
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        name: kept_name(&metric.name).to_string(),
        aggregation_temporality: None,
        metric_point_type: Some("Summary".to_string()),
        time: format_ch_datetime64(taken_at, ctx.now),
        start_time: storable_unix_nano(dp.start_time_unix_nano)
            .map(|ns| format_ch_datetime64(ns, ctx.now)),
        time_unix_nano: taken_at,
        start_time_unix_nano: storable_unix_nano(dp.start_time_unix_nano),
        attributes: attrs,
        monitor_step_id: String::new(),
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        is_monotonic: None,
        count: if stale { None } else { Some(dp.count) },
        sum: if stale {
            None
        } else {
            finite_f64(Some(dp.sum))
        },
        value: if stale {
            None
        } else {
            finite_f64(Some(dp.sum))
        },
        min: None,
        max: None,
        bucket_counts: Vec::new(),
        explicit_bounds: Vec::new(),
        scale: Some(0),
        zero_count: Some(0),
        positive_offset: Some(0),
        positive_bucket_counts: Vec::new(),
        negative_offset: Some(0),
        negative_bucket_counts: Vec::new(),
        summary_quantiles: quantiles,
        summary_values: values,
        trace_id: None,
        span_id: None,
        retention_date: retention_date.to_string(),
    })
}

pub(crate) const PROFILE_STACK_FRAME_SEPARATOR: &str = "|";

const PROFILE_TRACE_ID_KEYS: &[&str] = &[
    "trace_id",
    "traceId",
    "trace.id",
    "profile.trace_id",
    "profile.traceId",
    "resource.trace_id",
    "resource.traceId",
    "resource.trace.id",
];

const PROFILE_SPAN_ID_KEYS: &[&str] = &[
    "span_id",
    "spanId",
    "span.id",
    "profile.span_id",
    "profile.spanId",
    "resource.span_id",
    "resource.spanId",
    "resource.span.id",
];

fn finite_f64(value: Option<f64>) -> Option<f64> {
    value.filter(|v| v.is_finite())
}

fn is_empty_hex_id(value: &str) -> bool {
    value.is_empty() || value.bytes().all(|b| b == b'0')
}

fn non_empty_hex_id(value: &str) -> Option<String> {
    let trimmed = value.trim();
    (!is_empty_hex_id(trimmed)).then(|| kept_name(trimmed).to_string())
}

fn find_profile_correlation_id(attrs: &BTreeMap<String, String>, keys: &[&str]) -> Option<String> {
    for &key in keys {
        if let Some(raw) = attrs.get(key) {
            if let Some(id) = non_empty_hex_id(raw) {
                return Some(id);
            }
        }
    }
    None
}

/// Converts an `OtlpProfile` plus shared `ProfilesDictionary` into
/// `(ProfileItemV3, Vec<ProfileSampleItemV3>, Vec<ProfileStackV1>)`.
pub fn profile_to_rows(
    prof: &OtlpProfile,
    dict: &ProfilesDictionary,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
) -> (ProfileItemV3, Vec<ProfileSampleItemV3>, Vec<ProfileStackV1>) {
    let str_at = |idx: i32| -> String {
        usize::try_from(idx)
            .ok()
            .and_then(|i| dict.string_table.get(i))
            .cloned()
            .unwrap_or_default()
    };

    let mut attributes = flatten_attributes(resource, scope, &[]);
    merge_resource_stamps(&mut attributes, &ctx.resource_stamps);
    for &idx in &prof.attribute_indices {
        if let Some(kv) = usize::try_from(idx)
            .ok()
            .and_then(|i| dict.attribute_table.get(i))
        {
            let k = str_at(kv.key_strindex);
            if !k.is_empty() {
                let v = kv
                    .value
                    .as_ref()
                    .map(AnyValue::to_attr_string)
                    .unwrap_or_default();
                attributes.insert(k, v);
            }
        }
    }
    say_original_time(&mut attributes, prof.time_unix_nano, ctx.now);

    // What does not say what it measures is no CPU time.
    let profile_type = prof
        .sample_type
        .as_ref()
        .map(|vt| kept_name(&str_at(vt.type_strindex)).to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let unit = prof
        .sample_type
        .as_ref()
        .map(|vt| str_at(vt.unit_strindex))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let period_type = prof
        .period_type
        .as_ref()
        .map(|vt| str_at(vt.type_strindex))
        .filter(|s| !s.is_empty());

    let profile_id = if prof.profile_id.is_empty() {
        Uuid::now_v7().simple().to_string()
    } else {
        kept_name(&prof.profile_id).to_string()
    };

    let start_nano = point_time(prof.time_unix_nano, ctx);
    let end_nano = start_nano
        .checked_add(prof.duration_nano)
        .and_then(storable_unix_nano)
        .unwrap_or(start_nano);
    let retention_date = format_retention_date(ctx.now, ctx.retention_days);
    let created_at = format_ch_datetime(ctx.now);

    let mut sample_rows = Vec::with_capacity(prof.samples.len());
    let mut stack_rows = Vec::new();
    let mut seen_stacks = std::collections::HashSet::new();
    let mut first_trace_id: Option<String> = None;
    let mut first_span_id: Option<String> = None;

    for sample in &prof.samples {
        let mut stacktrace = Vec::new();
        let mut frame_types = Vec::new();
        if let Some(stack) = usize::try_from(sample.stack_index)
            .ok()
            .and_then(|i| dict.stack_table.get(i))
        {
            for &loc_idx in &stack.location_indices {
                let Some(loc) = usize::try_from(loc_idx)
                    .ok()
                    .and_then(|i| dict.location_table.get(i))
                else {
                    stacktrace.push("<unknown>".to_string());
                    frame_types.push("unknown".to_string());
                    continue;
                };

                let mut loc_frame_type = "unknown".to_string();
                for &attr_idx in &loc.attribute_indices {
                    if let Some(kv) = usize::try_from(attr_idx)
                        .ok()
                        .and_then(|i| dict.attribute_table.get(i))
                    {
                        if str_at(kv.key_strindex) != "profile.frame.type" {
                            continue;
                        }
                        if let Some(AnyValue::String(s)) = kv.value.as_ref() {
                            if !s.is_empty() {
                                loc_frame_type = s.clone();
                            }
                        }
                        break;
                    }
                }

                if loc.lines.is_empty() {
                    stacktrace.push(format!("0x{:x}", loc.address));
                    frame_types.push(loc_frame_type);
                } else {
                    for line in &loc.lines {
                        let (func_name, file_name) = usize::try_from(line.function_index)
                            .ok()
                            .and_then(|fi| dict.function_table.get(fi))
                            .map(|f| {
                                let name = str_at(f.name_strindex);
                                let func = if name.is_empty() {
                                    "<unknown>".to_string()
                                } else {
                                    name
                                };
                                (func, str_at(f.filename_strindex))
                            })
                            .unwrap_or_else(|| ("<unknown>".to_string(), String::new()));

                        let mut frame = func_name;
                        if !file_name.is_empty() {
                            frame.push('@');
                            frame.push_str(&file_name);
                            if line.line > 0 {
                                frame.push(':');
                                frame.push_str(&line.line.to_string());
                            }
                        }
                        stacktrace.push(frame);
                        frame_types.push(loc_frame_type.clone());
                    }
                }
            }
        }

        let joined = stacktrace.join(PROFILE_STACK_FRAME_SEPARATOR);
        let stacktrace_hash = hex::encode(Sha256::digest(joined.as_bytes()));
        if seen_stacks.insert(stacktrace_hash.clone()) {
            stack_rows.push(ProfileStackV1 {
                project_id: ctx.project_id.clone(),
                stacktrace_hash: stacktrace_hash.clone(),
                stacktrace: stacktrace.clone(),
                retention_date: retention_date.clone(),
            });
        }

        let mut labels = BTreeMap::new();
        for &ai in &sample.attribute_indices {
            if let Some(kv) = usize::try_from(ai)
                .ok()
                .and_then(|i| dict.attribute_table.get(i))
            {
                let k = str_at(kv.key_strindex);
                if !k.is_empty() {
                    labels.insert(
                        k,
                        kv.value
                            .as_ref()
                            .map(AnyValue::to_attr_string)
                            .unwrap_or_default(),
                    );
                }
            }
        }

        let (mut trace_id, mut span_id) = usize::try_from(sample.link_index)
            .ok()
            .filter(|&i| i > 0)
            .and_then(|i| dict.link_table.get(i))
            .map(|l| (non_empty_hex_id(&l.trace_id), non_empty_hex_id(&l.span_id)))
            .unwrap_or((None, None));
        if trace_id.is_none() {
            trace_id = find_profile_correlation_id(&labels, PROFILE_TRACE_ID_KEYS);
        }
        if span_id.is_none() {
            span_id = find_profile_correlation_id(&labels, PROFILE_SPAN_ID_KEYS);
        }
        if first_trace_id.is_none() && trace_id.is_some() {
            first_trace_id = trace_id.clone();
            first_span_id = span_id.clone();
        }

        let sample_ts = sample
            .timestamps_unix_nano
            .first()
            .copied()
            .and_then(|unix_nano| kept_unix_nano(unix_nano, ctx.now))
            .unwrap_or(start_nano);
        // An OTLP v1development sample may carry multiple values (one per event/timestamp
        // for the same stack, e.g. off-CPU waits). Sum all non-negative values (#21761).
        let value = if !sample.values.is_empty() {
            sample
                .values
                .iter()
                .fold(0u64, |acc, &v| acc.saturating_add(v.max(0) as u64))
        } else {
            sample.timestamps_unix_nano.len().max(1) as u64
        };

        sample_rows.push(ProfileSampleItemV3 {
            id: Uuid::now_v7().to_string(),
            created_at: created_at.clone(),
            project_id: ctx.project_id.clone(),
            primary_entity_id: ctx.primary_entity_id.clone(),
            primary_entity_type: Some(ctx.primary_entity_type.clone()),
            profile_id: profile_id.clone(),
            trace_id,
            span_id,
            time: format_ch_datetime64(sample_ts, ctx.now),
            time_unix_nano: sample_ts,
            stacktrace,
            stacktrace_hash,
            frame_types,
            value,
            profile_type: profile_type.clone(),
            labels,
            entity_keys: ctx.entity_keys.clone(),
            scalar_entity_keys: ctx.scalar_entity_keys.clone(),
            retention_date: retention_date.clone(),
        });
    }

    let mut profile_trace_id = first_trace_id;
    let mut profile_span_id = first_span_id;
    if profile_trace_id.is_none() {
        for link in dict.link_table.iter().skip(1) {
            let candidate_trace = non_empty_hex_id(&link.trace_id);
            let candidate_span = non_empty_hex_id(&link.span_id);
            if candidate_trace.is_some() || candidate_span.is_some() {
                profile_trace_id = candidate_trace;
                profile_span_id = candidate_span;
                break;
            }
        }
    }
    if profile_trace_id.is_none() {
        profile_trace_id = find_profile_correlation_id(&attributes, PROFILE_TRACE_ID_KEYS);
    }
    if profile_span_id.is_none() {
        profile_span_id = find_profile_correlation_id(&attributes, PROFILE_SPAN_ID_KEYS);
    }

    let profile_row = ProfileItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at,
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        profile_id,
        trace_id: profile_trace_id,
        span_id: profile_span_id,
        start_time: format_ch_datetime64(start_nano, ctx.now),
        end_time: format_ch_datetime64(end_nano, ctx.now),
        start_time_unix_nano: start_nano,
        end_time_unix_nano: end_nano,
        duration_nano: prof.duration_nano,
        profile_type,
        unit,
        period_type,
        period: (prof.period > 0).then_some(prof.period as u64),
        attributes,
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        sample_count: sample_rows.len() as u64,
        original_payload_format: (!prof.original_payload_format.is_empty())
            .then(|| prof.original_payload_format.clone()),
        retention_date,
    };

    (profile_row, sample_rows, stack_rows)
}
