//! OTLP decoded signal structures.

use super::*;
use ou_config::js::number_to_string;
use std::borrow::Cow;

// ============================================================================
// 2. OTLP Decoded Signal Structures
// ============================================================================

/// OpenTelemetry `AnyValue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnyValue {
    /// Empty / unset value.
    Empty,
    /// UTF-8 string.
    String(String),
    /// Boolean.
    Bool(bool),
    /// Signed 64-bit integer.
    Int(i64),
    /// IEEE-754 double.
    Double(f64),
    /// Array of values.
    Array(Vec<AnyValue>),
    /// Nested key-value list.
    KvList(Vec<KeyValue>),
    /// Raw bytes.
    Bytes(Vec<u8>),
}

impl AnyValue {
    /// Converts `AnyValue` to a `serde_json::Value`.
    pub fn to_json_value(&self) -> JsonValue {
        match self {
            Self::Empty => JsonValue::Null,
            Self::String(s) => JsonValue::String(s.clone()),
            Self::Bool(b) => JsonValue::Bool(*b),
            Self::Int(i) => JsonValue::Number((*i).into()),
            Self::Double(d) => serde_json::Number::from_f64(*d)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null),
            Self::Array(items) => JsonValue::Array(items.iter().map(Self::to_json_value).collect()),
            Self::KvList(kvs) => {
                let mut map = JsonMap::new();
                for kv in kvs {
                    map.insert(kv.key.clone(), kv.value.to_json_value());
                }
                JsonValue::Object(map)
            }
            Self::Bytes(b) => JsonValue::String(BASE64_STD.encode(b)),
        }
    }

    /// The text a row's `Map(String, String)` stores for it, as the rows of the last Node
    /// servers have it, so that a filter finds both: a number as JavaScript writes it, a list
    /// as the text of its JSON.
    pub fn to_attr_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::String(s) => s.clone(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Double(d) => number_to_string(*d),
            Self::Array(_) | Self::KvList(_) => self.plain_list().unwrap_or_else(|| {
                serde_json::to_string(&self.to_json_value()).unwrap_or_default()
            }),
            Self::Bytes(b) => BASE64_STD.encode(b),
        }
    }

    /// The JSON of a list of texts, numbers and flags, in which Node wrote a whole number as
    /// the text of its digits; none of a list that holds a map.
    fn plain_list(&self) -> Option<String> {
        let Self::Array(items) = self else {
            return None;
        };
        let items: Option<Vec<String>> = items
            .iter()
            .map(|item| match item {
                Self::Empty => Some("null".to_string()),
                Self::String(text) => serde_json::to_string(text).ok(),
                Self::Int(number) => Some(format!("\"{number}\"")),
                Self::Double(number) if number.is_finite() => Some(number_to_string(*number)),
                Self::Double(_) => Some("null".to_string()),
                Self::Bool(flag) => Some(flag.to_string()),
                Self::Array(_) => item.plain_list(),
                Self::KvList(_) | Self::Bytes(_) => None,
            })
            .collect();
        Some(format!("[{}]", items?.join(",")))
    }
}

/// OpenTelemetry `KeyValue`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeyValue {
    /// Attribute key.
    pub key: String,
    /// Attribute value.
    pub value: AnyValue,
}

/// OpenTelemetry `Resource`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpResource {
    /// Resource attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
}

/// OpenTelemetry `InstrumentationScope`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct InstrumentationScope {
    /// Scope name.
    pub name: String,
    /// Scope version.
    pub version: String,
    /// Scope attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
}

/// Decoded `ExportLogsServiceRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpLogsRequest {
    /// Resource logs batches.
    pub resource_logs: Vec<ResourceLogs>,
}

/// Decoded `ResourceLogs`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceLogs {
    /// Resource metadata.
    pub resource: Option<OtlpResource>,
    /// Scope logs batches.
    pub scope_logs: Vec<ScopeLogs>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `ScopeLogs`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScopeLogs {
    /// Instrumentation scope.
    pub scope: Option<InstrumentationScope>,
    /// Log records.
    pub log_records: Vec<OtlpLogRecord>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `LogRecord`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpLogRecord {
    /// Event timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Observed timestamp in Unix nanoseconds.
    pub observed_time_unix_nano: u64,
    /// OTel severity number (0..=24).
    pub severity_number: i32,
    /// Severity text (e.g. `"INFO"`, `"ERROR"`).
    pub severity_text: String,
    /// Structured or string body.
    pub body: Option<AnyValue>,
    /// Record attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
    /// W3C trace flags.
    pub flags: u32,
    /// Trace ID hex (32 lowercase hex chars, or empty).
    pub trace_id: String,
    /// Span ID hex (16 lowercase hex chars, or empty).
    pub span_id: String,
    /// Optional event name.
    pub event_name: String,
}

/// Decoded `ExportTraceServiceRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpTracesRequest {
    /// Resource spans batches.
    pub resource_spans: Vec<ResourceSpans>,
}

/// Decoded `ResourceSpans`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceSpans {
    /// Resource metadata.
    pub resource: Option<OtlpResource>,
    /// Scope spans batches.
    pub scope_spans: Vec<ScopeSpans>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `ScopeSpans`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScopeSpans {
    /// Instrumentation scope.
    pub scope: Option<InstrumentationScope>,
    /// Spans.
    pub spans: Vec<OtlpSpan>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `Span`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpSpan {
    /// 32-char lowercase hex trace ID.
    pub trace_id: String,
    /// 16-char lowercase hex span ID.
    pub span_id: String,
    /// W3C trace state.
    pub trace_state: String,
    /// 16-char lowercase hex parent span ID (empty for root spans).
    pub parent_span_id: String,
    /// W3C flags.
    pub flags: u32,
    /// Operation name.
    pub name: String,
    /// Span kind enum integer (0..=5).
    pub kind: i32,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// End timestamp in Unix nanoseconds.
    pub end_time_unix_nano: u64,
    /// Span attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
    /// Span events.
    pub events: Vec<OtlpSpanEvent>,
    /// Span links.
    pub links: Vec<OtlpSpanLink>,
    /// Status code (0 = Unset, 1 = Ok, 2 = Error).
    pub status_code: i32,
    /// Status message.
    pub status_message: String,
}

/// Decoded `Span.Event`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpSpanEvent {
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Event name (e.g. `"exception"`, `"fault"`).
    pub name: String,
    /// Event attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
}

/// Decoded `Span.Link`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpSpanLink {
    /// Linked trace ID hex.
    pub trace_id: String,
    /// Linked span ID hex.
    pub span_id: String,
    /// Trace state.
    pub trace_state: String,
    /// Link attributes.
    pub attributes: Vec<KeyValue>,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
    /// Flags.
    pub flags: u32,
}

/// Decoded `ExportMetricsServiceRequest`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpMetricsRequest {
    /// Resource metrics batches.
    pub resource_metrics: Vec<ResourceMetrics>,
}

/// Decoded `ResourceMetrics`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceMetrics {
    /// Resource metadata.
    pub resource: Option<OtlpResource>,
    /// Scope metrics batches.
    pub scope_metrics: Vec<ScopeMetrics>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `ScopeMetrics`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScopeMetrics {
    /// Instrumentation scope.
    pub scope: Option<InstrumentationScope>,
    /// Metrics.
    pub metrics: Vec<OtlpMetric>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `Metric`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpMetric {
    /// Metric name.
    pub name: String,
    /// Metric description.
    pub description: String,
    /// UCUM unit string.
    pub unit: String,
    /// Metric data payload.
    pub data: OtlpMetricData,
}

/// OTLP metric aggregation data variants.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum OtlpMetricData {
    /// No data variant set.
    #[default]
    Empty,
    /// Gauge points.
    Gauge(Vec<NumberDataPoint>),
    /// Sum points with temporality and monotonicity.
    Sum {
        /// Data points.
        data_points: Vec<NumberDataPoint>,
        /// Aggregation temporality (0 = Unspecified, 1 = Delta, 2 = Cumulative).
        aggregation_temporality: i32,
        /// Monotonic counter flag.
        is_monotonic: bool,
    },
    /// Explicit bucket histogram.
    Histogram {
        /// Data points.
        data_points: Vec<HistogramDataPoint>,
        /// Aggregation temporality.
        aggregation_temporality: i32,
    },
    /// Exponential histogram.
    ExponentialHistogram {
        /// Data points.
        data_points: Vec<ExponentialHistogramDataPoint>,
        /// Aggregation temporality.
        aggregation_temporality: i32,
    },
    /// Summary quantiles.
    Summary(Vec<SummaryDataPoint>),
}

impl OtlpMetricData {
    /// The points that each hold one number; none for a distribution.
    pub fn number_points(&self) -> &[NumberDataPoint] {
        match self {
            Self::Gauge(points)
            | Self::Sum {
                data_points: points,
                ..
            } => points,
            Self::Empty
            | Self::Histogram { .. }
            | Self::ExponentialHistogram { .. }
            | Self::Summary(_) => &[],
        }
    }

    /// When each of its points was taken, in nanoseconds since the epoch; 0 for one that does
    /// not say.
    pub fn times_unix_nano(&self) -> Vec<u64> {
        match self {
            Self::Empty => Vec::new(),
            Self::Gauge(points)
            | Self::Sum {
                data_points: points,
                ..
            } => points.iter().map(|point| point.time_unix_nano).collect(),
            Self::Histogram { data_points, .. } => data_points
                .iter()
                .map(|point| point.time_unix_nano)
                .collect(),
            Self::ExponentialHistogram { data_points, .. } => data_points
                .iter()
                .map(|point| point.time_unix_nano)
                .collect(),
            Self::Summary(points) => points.iter().map(|point| point.time_unix_nano).collect(),
        }
    }

    /// Hands the attributes of each of its points to `change`.
    pub(crate) fn each_attributes_mut(&mut self, mut change: impl FnMut(&mut Vec<KeyValue>)) {
        match self {
            Self::Empty => {}
            Self::Gauge(points)
            | Self::Sum {
                data_points: points,
                ..
            } => points
                .iter_mut()
                .for_each(|point| change(&mut point.attributes)),
            Self::Histogram { data_points, .. } => data_points
                .iter_mut()
                .for_each(|point| change(&mut point.attributes)),
            Self::ExponentialHistogram { data_points, .. } => data_points
                .iter_mut()
                .for_each(|point| change(&mut point.attributes)),
            Self::Summary(points) => points
                .iter_mut()
                .for_each(|point| change(&mut point.attributes)),
        }
    }

    /// How many points it holds.
    pub fn point_count(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Gauge(points)
            | Self::Sum {
                data_points: points,
                ..
            } => points.len(),
            Self::Histogram { data_points, .. } => data_points.len(),
            Self::ExponentialHistogram { data_points, .. } => data_points.len(),
            Self::Summary(points) => points.len(),
        }
    }
}

/// Numeric value in a `NumberDataPoint` or `Exemplar`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum NumberValue {
    /// Double precision floating point.
    Double(f64),
    /// Signed 64-bit integer.
    Int(i64),
}

impl NumberValue {
    /// Converts numeric value to `f64`.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Double(d) => d,
            Self::Int(i) => i as f64,
        }
    }
}

/// Decoded `Exemplar`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpExemplar {
    /// Filtered attributes.
    pub filtered_attributes: Vec<KeyValue>,
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Exemplar value.
    pub value: Option<NumberValue>,
    /// Span ID hex.
    pub span_id: String,
    /// Trace ID hex.
    pub trace_id: String,
}

/// Decoded `NumberDataPoint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NumberDataPoint {
    /// Point attributes.
    pub attributes: Vec<KeyValue>,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Recorded value.
    pub value: Option<NumberValue>,
    /// Exemplars.
    pub exemplars: Vec<OtlpExemplar>,
    /// DataPoint flags bitmask (`FLAG_NO_RECORDED_VALUE = 1`).
    pub flags: u32,
}

/// Decoded `HistogramDataPoint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HistogramDataPoint {
    /// Point attributes.
    pub attributes: Vec<KeyValue>,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Total observation count.
    pub count: u64,
    /// Optional sum.
    pub sum: Option<f64>,
    /// Bucket counts.
    pub bucket_counts: Vec<u64>,
    /// Explicit upper bounds.
    pub explicit_bounds: Vec<f64>,
    /// Exemplars.
    pub exemplars: Vec<OtlpExemplar>,
    /// DataPoint flags bitmask.
    pub flags: u32,
    /// Optional minimum.
    pub min: Option<f64>,
    /// Optional maximum.
    pub max: Option<f64>,
}

/// Decoded `ExponentialHistogramDataPoint.Buckets`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExponentialBuckets {
    /// Signed bucket offset.
    pub offset: i32,
    /// Bucket counts.
    pub bucket_counts: Vec<u64>,
}

/// Decoded `ExponentialHistogramDataPoint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExponentialHistogramDataPoint {
    /// Point attributes.
    pub attributes: Vec<KeyValue>,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Total observation count.
    pub count: u64,
    /// Optional sum.
    pub sum: Option<f64>,
    /// Scale exponent.
    pub scale: i32,
    /// Zero bucket count.
    pub zero_count: u64,
    /// Positive bucket counts.
    pub positive: ExponentialBuckets,
    /// Negative bucket counts.
    pub negative: ExponentialBuckets,
    /// DataPoint flags bitmask.
    pub flags: u32,
    /// Exemplars.
    pub exemplars: Vec<OtlpExemplar>,
    /// Optional minimum.
    pub min: Option<f64>,
    /// Optional maximum.
    pub max: Option<f64>,
    /// Optional zero threshold.
    pub zero_threshold: f64,
}

/// Decoded `SummaryDataPoint.ValueAtQuantile`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuantileValue {
    /// Quantile in `[0.0, 1.0]`.
    pub quantile: f64,
    /// Value at quantile.
    pub value: f64,
}

/// Decoded `SummaryDataPoint`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SummaryDataPoint {
    /// Point attributes.
    pub attributes: Vec<KeyValue>,
    /// Start timestamp in Unix nanoseconds.
    pub start_time_unix_nano: u64,
    /// Timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Observation count.
    pub count: u64,
    /// Observation sum.
    pub sum: f64,
    /// Quantile values.
    pub quantile_values: Vec<QuantileValue>,
    /// DataPoint flags bitmask.
    pub flags: u32,
}

/// Decoded `ExportProfilesServiceRequest` (`profiles.v1development`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpProfilesRequest {
    /// Resource profiles batches.
    pub resource_profiles: Vec<ResourceProfiles>,
    /// Shared dictionary referenced by all profiles in the request.
    pub dictionary: ProfilesDictionary,
}

/// Decoded `ProfilesDictionary`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfilesDictionary {
    /// Mapping table.
    pub mapping_table: Vec<ProfileMapping>,
    /// Location table.
    pub location_table: Vec<ProfileLocation>,
    /// Function table.
    pub function_table: Vec<ProfileFunction>,
    /// Trace link table.
    pub link_table: Vec<ProfileLink>,
    /// String interning table.
    pub string_table: Vec<String>,
    /// Attribute table.
    pub attribute_table: Vec<ProfileKeyValueAndUnit>,
    /// Stack table.
    pub stack_table: Vec<ProfileStack>,
}

/// Decoded `ResourceProfiles`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ResourceProfiles {
    /// Resource metadata.
    pub resource: Option<OtlpResource>,
    /// Scope profiles.
    pub scope_profiles: Vec<ScopeProfiles>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `ScopeProfiles`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ScopeProfiles {
    /// Instrumentation scope.
    pub scope: Option<InstrumentationScope>,
    /// Profiles.
    pub profiles: Vec<OtlpProfile>,
    /// Schema URL.
    pub schema_url: String,
}

/// Decoded `Profile.ValueType`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileValueType {
    /// String table index for type name.
    pub type_strindex: i32,
    /// String table index for unit.
    pub unit_strindex: i32,
}

/// Decoded `Profile`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OtlpProfile {
    /// Sample value type & unit.
    pub sample_type: Option<ProfileValueType>,
    /// Samples.
    pub samples: Vec<OtlpProfileSample>,
    /// Start timestamp in Unix nanoseconds.
    pub time_unix_nano: u64,
    /// Profile duration in nanoseconds.
    pub duration_nano: u64,
    /// Period type.
    pub period_type: Option<ProfileValueType>,
    /// Sampling period.
    pub period: i64,
    /// Profile ID hex.
    pub profile_id: String,
    /// Dropped attributes count.
    pub dropped_attributes_count: u32,
    /// Original payload format (e.g. `"pprof"`).
    pub original_payload_format: String,
    /// Attribute indices into `dictionary.attribute_table`.
    pub attribute_indices: Vec<i32>,
}

/// Decoded `Profile.Sample`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtlpProfileSample {
    /// Index into `dictionary.stack_table`.
    pub stack_index: i32,
    /// Indices into `dictionary.attribute_table`.
    pub attribute_indices: Vec<i32>,
    /// Index into `dictionary.link_table`.
    pub link_index: i32,
    /// Sample values.
    pub values: Vec<i64>,
    /// Sample timestamps in Unix nanoseconds.
    pub timestamps_unix_nano: Vec<u64>,
}

/// Decoded `Mapping`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMapping {
    /// Memory start address.
    pub memory_start: u64,
    /// Memory limit address.
    pub memory_limit: u64,
    /// File offset.
    pub file_offset: u64,
    /// Filename string table index.
    pub filename_strindex: i32,
    /// Attribute indices.
    pub attribute_indices: Vec<i32>,
}

/// Decoded `Stack`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileStack {
    /// Location indices (leaf first).
    pub location_indices: Vec<i32>,
}

/// Decoded `Location`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLocation {
    /// Mapping index.
    pub mapping_index: i32,
    /// Instruction address.
    pub address: u64,
    /// Inlined source lines.
    pub lines: Vec<ProfileLine>,
    /// Attribute indices.
    pub attribute_indices: Vec<i32>,
}

/// Decoded `Line`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLine {
    /// Function index.
    pub function_index: i32,
    /// Source line number.
    pub line: i64,
    /// Source column number.
    pub column: i64,
}

/// Decoded `Function`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileFunction {
    /// Name string index.
    pub name_strindex: i32,
    /// System name string index.
    pub system_name_strindex: i32,
    /// Filename string index.
    pub filename_strindex: i32,
    /// Start line number.
    pub start_line: i64,
}

/// Decoded `Link`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileLink {
    /// Trace ID hex.
    pub trace_id: String,
    /// Span ID hex.
    pub span_id: String,
}

/// Decoded `KeyValueAndUnit`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProfileKeyValueAndUnit {
    /// Key string index.
    pub key_strindex: i32,
    /// Attribute value.
    pub value: Option<AnyValue>,
    /// Unit string index.
    pub unit_strindex: i32,
}

/// What stores a request takes it as its own, or lent: then it copies the request where it has to
/// change something of it.
macro_rules! owned_or_lent {
    ($($request:ty),+ $(,)?) => {$(
        impl From<$request> for Cow<'_, $request> {
            fn from(request: $request) -> Self {
                Cow::Owned(request)
            }
        }

        impl<'a> From<&'a $request> for Cow<'a, $request> {
            fn from(request: &'a $request) -> Self {
                Cow::Borrowed(request)
            }
        }
    )+};
}

owned_or_lent!(
    OtlpLogsRequest,
    OtlpTracesRequest,
    OtlpMetricsRequest,
    OtlpProfilesRequest,
);
