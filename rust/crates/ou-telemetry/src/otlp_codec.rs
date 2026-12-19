//! Pure-Rust zero-unsafe OTLP Protobuf Wire & JSON Decoder/Encoder and exact
//! ClickHouse `JSONEachRow` row models (`LogItemV3`, `MetricItemV3`,
//! `SpanItemV3`, `ProfileItemV3`, `ProfileSampleItemV3`, `ProfileStackV1`,
//! `ExceptionItemV3`, `SecurityAddressVaultV1`, `SecurityUserVaultV1`,
//! `ScrubRuleValueCountV1`).

use crate::exception::is_reported_exception_event;
use base64::alphabet;
use base64::engine::general_purpose::{
    GeneralPurpose, GeneralPurposeConfig, STANDARD as BASE64_STD,
};
use base64::engine::DecodePaddingMode;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map as JsonMap, Value as JsonValue};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use thiserror::Error;
use uuid::Uuid;

/// OTLP DataPoint flag indicating explicitly missing / stale series value.
pub const FLAG_NO_RECORDED_VALUE: u32 = 1;

/// ClickHouse table names for telemetry signals and sidecar tables.
pub const TABLE_LOG_V3: &str = "LogItemV3";
/// ClickHouse table name for metrics.
pub const TABLE_METRIC_V3: &str = "MetricItemV3";
/// ClickHouse table name for spans.
pub const TABLE_SPAN_V3: &str = "SpanItemV3";
/// ClickHouse table name for profiles.
pub const TABLE_PROFILE_V3: &str = "ProfileItemV3";
/// ClickHouse table name for profile samples.
pub const TABLE_PROFILE_SAMPLE_V3: &str = "ProfileSampleItemV3";
/// ClickHouse table name for deduplicated profile stacks.
pub const TABLE_PROFILE_STACK_V1: &str = "ProfileStackV1";
/// ClickHouse table name for exception occurrences.
pub const TABLE_EXCEPTION_V3: &str = "ExceptionItemV3";
/// ClickHouse sidecar table for hashed IP address vault.
pub const TABLE_SECURITY_ADDRESS_VAULT_V1: &str = "SecurityAddressVaultV1";
/// ClickHouse sidecar table for hashed user vault.
pub const TABLE_SECURITY_USER_VAULT_V1: &str = "SecurityUserVaultV1";
/// ClickHouse sidecar table for scrub rule value counts.
pub const TABLE_SCRUB_RULE_VALUE_COUNT_V1: &str = "ScrubRuleValueCountV1";
/// What changed in a project: deploys, rollbacks, configuration.
pub const TABLE_CHANGE_EVENT_V1: &str = "ChangeEventV1";

/// Errors produced while decoding OTLP protobuf or JSON payloads.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodecError {
    /// Unexpected end of protobuf buffer.
    #[error("unexpected EOF while decoding protobuf")]
    UnexpectedEof,
    /// Malformed varint (> 10 bytes).
    #[error("malformed protobuf varint")]
    MalformedVarint,
    /// Invalid protobuf wire type or field tag 0.
    #[error("invalid protobuf wire type {0}")]
    InvalidWireType(u8),
    /// Invalid UTF-8 string in protobuf message.
    #[error("invalid UTF-8 in protobuf string")]
    InvalidUtf8,
    /// Invalid JSON payload.
    #[error("invalid OTLP JSON: {0}")]
    InvalidJson(String),
    /// Values nested deeper than protobufjs reads (`util.recursionLimit`).
    #[error("maximum nesting depth exceeded")]
    TooDeep,
}

/// How deep protobufjs (`util.recursionLimit`) reads nested messages. A value
/// is counted from the attribute or body that holds it, so a payload Node
/// reads is never refused here, and none is read deep enough to exhaust the
/// stack.
const MAX_NESTING_DEPTH: u32 = 100;

// ============================================================================
// 1. Zero-Unsafe Protobuf Wire Reader & Writer
// ============================================================================

/// Zero-unsafe streaming reader over a protobuf wire slice.
#[derive(Debug, Clone)]
pub struct ProtoReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ProtoReader<'a> {
    /// Creates a new reader over `buf`.
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// Returns `true` when all bytes have been consumed.
    pub fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// Reads the next `(field_number, wire_type)` tag, or `None` at EOF.
    pub fn next_tag(&mut self) -> Result<Option<(u32, u8)>, CodecError> {
        if self.pos >= self.buf.len() {
            return Ok(None);
        }
        let raw = self.read_varint()?;
        let field_num = u32::try_from(raw >> 3).map_err(|_| CodecError::MalformedVarint)?;
        let wire_type = (raw & 0x07) as u8;
        if field_num == 0 {
            return Err(CodecError::InvalidWireType(wire_type));
        }
        Ok(Some((field_num, wire_type)))
    }

    /// Reads an unsigned base-128 varint.
    pub fn read_varint(&mut self) -> Result<u64, CodecError> {
        let mut result = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            if self.pos >= self.buf.len() {
                return Err(CodecError::UnexpectedEof);
            }
            let b = self.buf[self.pos];
            self.pos += 1;
            result |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                return Ok(result);
            }
            shift += 7;
        }
        Err(CodecError::MalformedVarint)
    }

    /// Reads a zigzag-encoded `sint32`.
    pub fn read_sint32(&mut self) -> Result<i32, CodecError> {
        let n = self.read_varint()? as u32;
        Ok(((n >> 1) as i32) ^ -((n & 1) as i32))
    }

    /// Reads a little-endian `fixed32`.
    pub fn read_fixed32(&mut self) -> Result<u32, CodecError> {
        if self.pos + 4 > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let val = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(val)
    }

    /// Reads a little-endian `fixed64`.
    pub fn read_fixed64(&mut self) -> Result<u64, CodecError> {
        if self.pos + 8 > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let val = u64::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
            self.buf[self.pos + 4],
            self.buf[self.pos + 5],
            self.buf[self.pos + 6],
            self.buf[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(val)
    }

    /// Reads a little-endian `sfixed64`.
    pub fn read_sfixed64(&mut self) -> Result<i64, CodecError> {
        Ok(self.read_fixed64()? as i64)
    }

    /// Reads an IEEE-754 little-endian `double`.
    pub fn read_double(&mut self) -> Result<f64, CodecError> {
        Ok(f64::from_bits(self.read_fixed64()?))
    }

    /// Reads a length-delimited byte slice.
    pub fn read_bytes(&mut self) -> Result<&'a [u8], CodecError> {
        let len = usize::try_from(self.read_varint()?).map_err(|_| CodecError::MalformedVarint)?;
        let end = self.pos.checked_add(len).ok_or(CodecError::UnexpectedEof)?;
        if end > self.buf.len() {
            return Err(CodecError::UnexpectedEof);
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    /// Reads a length-delimited UTF-8 string.
    pub fn read_string(&mut self) -> Result<String, CodecError> {
        let bytes = self.read_bytes()?;
        std::str::from_utf8(bytes)
            .map(ToString::to_string)
            .map_err(|_| CodecError::InvalidUtf8)
    }

    /// Skips an unknown field according to its wire type.
    pub fn skip_field(&mut self, wire_type: u8) -> Result<(), CodecError> {
        match wire_type {
            0 => {
                let _ = self.read_varint()?;
                Ok(())
            }
            1 => {
                let _ = self.read_fixed64()?;
                Ok(())
            }
            2 => {
                let _ = self.read_bytes()?;
                Ok(())
            }
            5 => {
                let _ = self.read_fixed32()?;
                Ok(())
            }
            other => Err(CodecError::InvalidWireType(other)),
        }
    }
}

/// Zero-unsafe protobuf wire encoder for tests and gRPC responses.
#[derive(Debug, Default, Clone)]
pub struct ProtoWriter {
    buf: Vec<u8>,
}

impl ProtoWriter {
    /// Creates an empty writer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Consumes the writer and returns the encoded bytes.
    pub fn into_bytes(self) -> Vec<u8> {
        self.buf
    }

    fn write_varint_raw(&mut self, mut val: u64) {
        while val >= 0x80 {
            self.buf.push(((val as u8) & 0x7f) | 0x80);
            val >>= 7;
        }
        self.buf.push(val as u8);
    }

    /// Writes a field tag `(field_number << 3) | wire_type`.
    pub fn write_tag(&mut self, field_number: u32, wire_type: u8) {
        self.write_varint_raw((u64::from(field_number) << 3) | u64::from(wire_type));
    }

    /// Writes a varint field (wire type 0).
    pub fn write_varint(&mut self, field_number: u32, val: u64) {
        self.write_tag(field_number, 0);
        self.write_varint_raw(val);
    }

    /// Writes a zigzag-encoded `sint32` field (wire type 0).
    pub fn write_sint32(&mut self, field_number: u32, val: i32) {
        let zz = ((val << 1) ^ (val >> 31)) as u32;
        self.write_varint(field_number, u64::from(zz));
    }

    /// Writes a `fixed32` field (wire type 5).
    pub fn write_fixed32(&mut self, field_number: u32, val: u32) {
        self.write_tag(field_number, 5);
        self.buf.extend_from_slice(&val.to_le_bytes());
    }

    /// Writes a `fixed64` field (wire type 1).
    pub fn write_fixed64(&mut self, field_number: u32, val: u64) {
        self.write_tag(field_number, 1);
        self.buf.extend_from_slice(&val.to_le_bytes());
    }

    /// Writes an `sfixed64` field (wire type 1).
    pub fn write_sfixed64(&mut self, field_number: u32, val: i64) {
        self.write_fixed64(field_number, val as u64);
    }

    /// Writes a `double` field (wire type 1).
    pub fn write_double(&mut self, field_number: u32, val: f64) {
        self.write_fixed64(field_number, val.to_bits());
    }

    /// Writes a length-delimited bytes/message field (wire type 2).
    pub fn write_bytes(&mut self, field_number: u32, bytes: &[u8]) {
        self.write_tag(field_number, 2);
        self.write_varint_raw(bytes.len() as u64);
        self.buf.extend_from_slice(bytes);
    }

    /// Writes a UTF-8 string field (wire type 2).
    pub fn write_string(&mut self, field_number: u32, s: &str) {
        self.write_bytes(field_number, s.as_bytes());
    }
}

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

    /// Converts `AnyValue` to ClickHouse `Map(String, String)` string representation.
    pub fn to_attr_string(&self) -> String {
        match self {
            Self::Empty => String::new(),
            Self::String(s) => s.clone(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Double(d) => d.to_string(),
            Self::Array(_) | Self::KvList(_) => {
                serde_json::to_string(&self.to_json_value()).unwrap_or_default()
            }
            Self::Bytes(b) => BASE64_STD.encode(b),
        }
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

// ============================================================================
// 3. OTLP Protobuf Decoders
// ============================================================================

/// An id off the protobuf wire in lowercase hex: for the 8- and 16-byte ids
/// OTLP carries, what Node's `Text.convertOtlpIdToHex` makes of the base64
/// protobufjs renders them as. An all-zero id stays zeros, as there.
fn bytes_to_hex(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

/// An `AnyValue` at nesting `depth` (its `ArrayValue` or `KeyValueList` one
/// deeper, their values two).
fn decode_any_value_pb(bytes: &[u8], depth: u32) -> Result<AnyValue, CodecError> {
    if depth > MAX_NESTING_DEPTH {
        return Err(CodecError::TooDeep);
    }
    let mut r = ProtoReader::new(bytes);
    let mut val = AnyValue::Empty;
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => val = AnyValue::String(r.read_string()?),
            (2, 0) => val = AnyValue::Bool(r.read_varint()? != 0),
            (3, 0) => val = AnyValue::Int(r.read_varint()? as i64),
            (4, 1) => val = AnyValue::Double(r.read_double()?),
            (5, 2) => {
                let inner = r.read_bytes()?;
                let mut arr = Vec::new();
                let mut ar = ProtoReader::new(inner);
                while let Some((af, awt)) = ar.next_tag()? {
                    if af == 1 && awt == 2 {
                        arr.push(decode_any_value_pb(ar.read_bytes()?, depth + 2)?);
                    } else {
                        ar.skip_field(awt)?;
                    }
                }
                val = AnyValue::Array(arr);
            }
            (6, 2) => {
                let inner = r.read_bytes()?;
                let mut kvs = Vec::new();
                let mut kr = ProtoReader::new(inner);
                while let Some((kf, kwt)) = kr.next_tag()? {
                    if kf == 1 && kwt == 2 {
                        kvs.push(decode_kv_pb(kr.read_bytes()?, depth + 2)?);
                    } else {
                        kr.skip_field(kwt)?;
                    }
                }
                val = AnyValue::KvList(kvs);
            }
            (7, 2) => val = AnyValue::Bytes(r.read_bytes()?.to_vec()),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(val)
}

/// A `KeyValue` at nesting `depth`.
fn decode_kv_pb(bytes: &[u8], depth: u32) -> Result<KeyValue, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut key = String::new();
    let mut value = AnyValue::Empty;
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => key = r.read_string()?,
            (2, 2) => value = decode_any_value_pb(r.read_bytes()?, depth + 1)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(KeyValue { key, value })
}

fn decode_resource_pb(bytes: &[u8]) -> Result<OtlpResource, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut res = OtlpResource::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => res.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (2, 0) => res.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(res)
}

fn decode_scope_pb(bytes: &[u8]) -> Result<InstrumentationScope, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut scope = InstrumentationScope::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => scope.name = r.read_string()?,
            (2, 2) => scope.version = r.read_string()?,
            (3, 2) => scope.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (4, 0) => scope.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(scope)
}

/// Decodes an OTLP/Protobuf `ExportLogsServiceRequest` (or `LogsData`).
pub fn decode_logs_protobuf(bytes: &[u8]) -> Result<OtlpLogsRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpLogsRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_logs
                .push(decode_resource_logs_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

fn decode_resource_logs_pb(bytes: &[u8]) -> Result<ResourceLogs, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rl = ResourceLogs::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rl.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rl.scope_logs.push(decode_scope_logs_pb(r.read_bytes()?)?),
            (3, 2) => rl.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rl)
}

fn decode_scope_logs_pb(bytes: &[u8]) -> Result<ScopeLogs, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sl = ScopeLogs::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sl.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sl.log_records.push(decode_log_record_pb(r.read_bytes()?)?),
            (3, 2) => sl.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sl)
}

fn decode_log_record_pb(bytes: &[u8]) -> Result<OtlpLogRecord, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rec = OtlpLogRecord::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 1) => rec.time_unix_nano = r.read_fixed64()?,
            (2, 0) => rec.severity_number = r.read_varint()? as i32,
            (3, 2) => rec.severity_text = r.read_string()?,
            (5, 2) => rec.body = Some(decode_any_value_pb(r.read_bytes()?, 0)?),
            (6, 2) => rec.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (7, 0) => rec.dropped_attributes_count = r.read_varint()? as u32,
            (8, 5) => rec.flags = r.read_fixed32()?,
            (9, 2) => rec.trace_id = bytes_to_hex(r.read_bytes()?),
            (10, 2) => rec.span_id = bytes_to_hex(r.read_bytes()?),
            (11, 1) => rec.observed_time_unix_nano = r.read_fixed64()?,
            (12, 2) => rec.event_name = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rec)
}

/// Decodes an OTLP/Protobuf `ExportTraceServiceRequest` (or `TracesData`).
pub fn decode_traces_protobuf(bytes: &[u8]) -> Result<OtlpTracesRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpTracesRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_spans
                .push(decode_resource_spans_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

fn decode_resource_spans_pb(bytes: &[u8]) -> Result<ResourceSpans, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rs = ResourceSpans::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rs.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rs.scope_spans.push(decode_scope_spans_pb(r.read_bytes()?)?),
            (3, 2) => rs.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rs)
}

fn decode_scope_spans_pb(bytes: &[u8]) -> Result<ScopeSpans, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ss = ScopeSpans::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => ss.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => ss.spans.push(decode_span_pb(r.read_bytes()?)?),
            (3, 2) => ss.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ss)
}

fn decode_span_pb(bytes: &[u8]) -> Result<OtlpSpan, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut span = OtlpSpan::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => span.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => span.span_id = bytes_to_hex(r.read_bytes()?),
            (3, 2) => span.trace_state = r.read_string()?,
            (4, 2) => span.parent_span_id = bytes_to_hex(r.read_bytes()?),
            (5, 2) => span.name = r.read_string()?,
            (6, 0) => span.kind = r.read_varint()? as i32,
            (7, 1) => span.start_time_unix_nano = r.read_fixed64()?,
            (8, 1) => span.end_time_unix_nano = r.read_fixed64()?,
            (9, 2) => span.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (10, 0) => span.dropped_attributes_count = r.read_varint()? as u32,
            (11, 2) => span.events.push(decode_span_event_pb(r.read_bytes()?)?),
            (13, 2) => span.links.push(decode_span_link_pb(r.read_bytes()?)?),
            (15, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                while let Some((sf, swt)) = sr.next_tag()? {
                    match (sf, swt) {
                        (2, 2) => span.status_message = sr.read_string()?,
                        (3, 0) => span.status_code = sr.read_varint()? as i32,
                        (_, w) => sr.skip_field(w)?,
                    }
                }
            }
            (16, 5) => span.flags = r.read_fixed32()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(span)
}

fn decode_span_event_pb(bytes: &[u8]) -> Result<OtlpSpanEvent, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ev = OtlpSpanEvent::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 1) => ev.time_unix_nano = r.read_fixed64()?,
            (2, 2) => ev.name = r.read_string()?,
            (3, 2) => ev.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (4, 0) => ev.dropped_attributes_count = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ev)
}

fn decode_span_link_pb(bytes: &[u8]) -> Result<OtlpSpanLink, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut link = OtlpSpanLink::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => link.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => link.span_id = bytes_to_hex(r.read_bytes()?),
            (3, 2) => link.trace_state = r.read_string()?,
            (4, 2) => link.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (5, 0) => link.dropped_attributes_count = r.read_varint()? as u32,
            (6, 5) => link.flags = r.read_fixed32()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(link)
}

/// Decodes an OTLP/Protobuf `ExportMetricsServiceRequest` (or `MetricsData`).
pub fn decode_metrics_protobuf(bytes: &[u8]) -> Result<OtlpMetricsRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpMetricsRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 && wt == 2 {
            req.resource_metrics
                .push(decode_resource_metrics_pb(r.read_bytes()?)?);
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(req)
}

fn decode_resource_metrics_pb(bytes: &[u8]) -> Result<ResourceMetrics, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rm = ResourceMetrics::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rm.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rm
                .scope_metrics
                .push(decode_scope_metrics_pb(r.read_bytes()?)?),
            (3, 2) => rm.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rm)
}

fn decode_scope_metrics_pb(bytes: &[u8]) -> Result<ScopeMetrics, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sm = ScopeMetrics::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sm.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sm.metrics.push(decode_metric_pb(r.read_bytes()?)?),
            (3, 2) => sm.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sm)
}

fn decode_metric_pb(bytes: &[u8]) -> Result<OtlpMetric, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut m = OtlpMetric::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => m.name = r.read_string()?,
            (2, 2) => m.description = r.read_string()?,
            (3, 2) => m.unit = r.read_string()?,
            (5, 2) => {
                let mut gr = ProtoReader::new(r.read_bytes()?);
                let mut pts = Vec::new();
                while let Some((gf, gwt)) = gr.next_tag()? {
                    if gf == 1 && gwt == 2 {
                        pts.push(decode_number_dp_pb(gr.read_bytes()?)?);
                    } else {
                        gr.skip_field(gwt)?;
                    }
                }
                m.data = OtlpMetricData::Gauge(pts);
            }
            (7, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                let mut is_monotonic = false;
                while let Some((sf, swt)) = sr.next_tag()? {
                    match (sf, swt) {
                        (1, 2) => data_points.push(decode_number_dp_pb(sr.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = sr.read_varint()? as i32,
                        (3, 0) => is_monotonic = sr.read_varint()? != 0,
                        (_, w) => sr.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::Sum {
                    data_points,
                    aggregation_temporality,
                    is_monotonic,
                };
            }
            (9, 2) => {
                let mut hr = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                while let Some((hf, hwt)) = hr.next_tag()? {
                    match (hf, hwt) {
                        (1, 2) => data_points.push(decode_histogram_dp_pb(hr.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = hr.read_varint()? as i32,
                        (_, w) => hr.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::Histogram {
                    data_points,
                    aggregation_temporality,
                };
            }
            (10, 2) => {
                let mut er = ProtoReader::new(r.read_bytes()?);
                let mut data_points = Vec::new();
                let mut aggregation_temporality = 0;
                while let Some((ef, ewt)) = er.next_tag()? {
                    match (ef, ewt) {
                        (1, 2) => data_points.push(decode_exp_histogram_dp_pb(er.read_bytes()?)?),
                        (2, 0) => aggregation_temporality = er.read_varint()? as i32,
                        (_, w) => er.skip_field(w)?,
                    }
                }
                m.data = OtlpMetricData::ExponentialHistogram {
                    data_points,
                    aggregation_temporality,
                };
            }
            (11, 2) => {
                let mut sr = ProtoReader::new(r.read_bytes()?);
                let mut pts = Vec::new();
                while let Some((sf, swt)) = sr.next_tag()? {
                    if sf == 1 && swt == 2 {
                        pts.push(decode_summary_dp_pb(sr.read_bytes()?)?);
                    } else {
                        sr.skip_field(swt)?;
                    }
                }
                m.data = OtlpMetricData::Summary(pts);
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(m)
}

fn decode_exemplar_pb(bytes: &[u8]) -> Result<OtlpExemplar, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut ex = OtlpExemplar::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => ex.time_unix_nano = r.read_fixed64()?,
            (3, 1) => ex.value = Some(NumberValue::Double(r.read_double()?)),
            (4, 2) => ex.span_id = bytes_to_hex(r.read_bytes()?),
            (5, 2) => ex.trace_id = bytes_to_hex(r.read_bytes()?),
            (6, 1) => ex.value = Some(NumberValue::Int(r.read_sfixed64()?)),
            (7, 2) => ex
                .filtered_attributes
                .push(decode_kv_pb(r.read_bytes()?, 0)?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(ex)
}

fn decode_number_dp_pb(bytes: &[u8]) -> Result<NumberDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = NumberDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.value = Some(NumberValue::Double(r.read_double()?)),
            (5, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (6, 1) => dp.value = Some(NumberValue::Int(r.read_sfixed64()?)),
            (7, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (8, 0) => dp.flags = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

fn decode_histogram_dp_pb(bytes: &[u8]) -> Result<HistogramDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = HistogramDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = Some(r.read_double()?),
            (6, 1) => dp.bucket_counts.push(r.read_fixed64()?),
            (6, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    dp.bucket_counts.push(pr.read_fixed64()?);
                }
            }
            (7, 1) => dp.explicit_bounds.push(r.read_double()?),
            (7, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    dp.explicit_bounds.push(pr.read_double()?);
                }
            }
            (8, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (9, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (10, 0) => dp.flags = r.read_varint()? as u32,
            (11, 1) => dp.min = Some(r.read_double()?),
            (12, 1) => dp.max = Some(r.read_double()?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

fn decode_exp_buckets_pb(bytes: &[u8]) -> Result<ExponentialBuckets, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut b = ExponentialBuckets::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => b.offset = r.read_sint32()?,
            (2, 0) => b.bucket_counts.push(r.read_varint()?),
            (2, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    b.bucket_counts.push(pr.read_varint()?);
                }
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(b)
}

fn decode_exp_histogram_dp_pb(bytes: &[u8]) -> Result<ExponentialHistogramDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = ExponentialHistogramDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = Some(r.read_double()?),
            (6, 0) => dp.scale = r.read_sint32()?,
            (7, 1) => dp.zero_count = r.read_fixed64()?,
            (8, 2) => dp.positive = decode_exp_buckets_pb(r.read_bytes()?)?,
            (9, 2) => dp.negative = decode_exp_buckets_pb(r.read_bytes()?)?,
            (10, 0) => dp.flags = r.read_varint()? as u32,
            (11, 2) => dp.exemplars.push(decode_exemplar_pb(r.read_bytes()?)?),
            (12, 1) => dp.min = Some(r.read_double()?),
            (13, 1) => dp.max = Some(r.read_double()?),
            (14, 1) => dp.zero_threshold = r.read_double()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

fn decode_summary_dp_pb(bytes: &[u8]) -> Result<SummaryDataPoint, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut dp = SummaryDataPoint::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (2, 1) => dp.start_time_unix_nano = r.read_fixed64()?,
            (3, 1) => dp.time_unix_nano = r.read_fixed64()?,
            (4, 1) => dp.count = r.read_fixed64()?,
            (5, 1) => dp.sum = r.read_double()?,
            (6, 2) => {
                let mut qr = ProtoReader::new(r.read_bytes()?);
                let mut qv = QuantileValue::default();
                while let Some((qf, qwt)) = qr.next_tag()? {
                    match (qf, qwt) {
                        (1, 1) => qv.quantile = qr.read_double()?,
                        (2, 1) => qv.value = qr.read_double()?,
                        (_, w) => qr.skip_field(w)?,
                    }
                }
                dp.quantile_values.push(qv);
            }
            (7, 2) => dp.attributes.push(decode_kv_pb(r.read_bytes()?, 0)?),
            (8, 0) => dp.flags = r.read_varint()? as u32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(dp)
}

/// Decodes an OTLP/Protobuf `ExportProfilesServiceRequest` (or `ProfilesData`).
pub fn decode_profiles_protobuf(bytes: &[u8]) -> Result<OtlpProfilesRequest, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut req = OtlpProfilesRequest::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => req
                .resource_profiles
                .push(decode_resource_profiles_pb(r.read_bytes()?)?),
            (2, 2) => req.dictionary = decode_profiles_dict_pb(r.read_bytes()?)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(req)
}

fn decode_profiles_dict_pb(bytes: &[u8]) -> Result<ProfilesDictionary, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut d = ProfilesDictionary::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => d
                .mapping_table
                .push(decode_profile_mapping_pb(r.read_bytes()?)?),
            (2, 2) => d
                .location_table
                .push(decode_profile_location_pb(r.read_bytes()?)?),
            (3, 2) => d
                .function_table
                .push(decode_profile_function_pb(r.read_bytes()?)?),
            (4, 2) => d.link_table.push(decode_profile_link_pb(r.read_bytes()?)?),
            (5, 2) => d.string_table.push(r.read_string()?),
            (6, 2) => d
                .attribute_table
                .push(decode_profile_kv_unit_pb(r.read_bytes()?)?),
            (7, 2) => d
                .stack_table
                .push(decode_profile_stack_pb(r.read_bytes()?)?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(d)
}

fn read_repeated_i32(
    r: &mut ProtoReader<'_>,
    wt: u8,
    out: &mut Vec<i32>,
) -> Result<(), CodecError> {
    match wt {
        0 => out.push(r.read_varint()? as i32),
        2 => {
            let mut pr = ProtoReader::new(r.read_bytes()?);
            while !pr.is_empty() {
                out.push(pr.read_varint()? as i32);
            }
        }
        other => return Err(CodecError::InvalidWireType(other)),
    }
    Ok(())
}

fn decode_profile_mapping_pb(bytes: &[u8]) -> Result<ProfileMapping, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut m = ProfileMapping::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => m.memory_start = r.read_varint()?,
            (2, 0) => m.memory_limit = r.read_varint()?,
            (3, 0) => m.file_offset = r.read_varint()?,
            (4, 0) => m.filename_strindex = r.read_varint()? as i32,
            (5, w) => read_repeated_i32(&mut r, w, &mut m.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(m)
}

fn decode_profile_stack_pb(bytes: &[u8]) -> Result<ProfileStack, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut s = ProfileStack::default();
    while let Some((field, wt)) = r.next_tag()? {
        if field == 1 {
            read_repeated_i32(&mut r, wt, &mut s.location_indices)?;
        } else {
            r.skip_field(wt)?;
        }
    }
    Ok(s)
}

fn decode_profile_location_pb(bytes: &[u8]) -> Result<ProfileLocation, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut loc = ProfileLocation::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => loc.mapping_index = r.read_varint()? as i32,
            (2, 0) => loc.address = r.read_varint()?,
            (3, 2) => {
                let mut lr = ProtoReader::new(r.read_bytes()?);
                let mut line = ProfileLine::default();
                while let Some((lf, lwt)) = lr.next_tag()? {
                    match (lf, lwt) {
                        (1, 0) => line.function_index = lr.read_varint()? as i32,
                        (2, 0) => line.line = lr.read_varint()? as i64,
                        (3, 0) => line.column = lr.read_varint()? as i64,
                        (_, w) => lr.skip_field(w)?,
                    }
                }
                loc.lines.push(line);
            }
            (4, w) => read_repeated_i32(&mut r, w, &mut loc.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(loc)
}

fn decode_profile_function_pb(bytes: &[u8]) -> Result<ProfileFunction, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut f = ProfileFunction::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => f.name_strindex = r.read_varint()? as i32,
            (2, 0) => f.system_name_strindex = r.read_varint()? as i32,
            (3, 0) => f.filename_strindex = r.read_varint()? as i32,
            (4, 0) => f.start_line = r.read_varint()? as i64,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(f)
}

fn decode_profile_link_pb(bytes: &[u8]) -> Result<ProfileLink, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut l = ProfileLink::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => l.trace_id = bytes_to_hex(r.read_bytes()?),
            (2, 2) => l.span_id = bytes_to_hex(r.read_bytes()?),
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(l)
}

fn decode_profile_kv_unit_pb(bytes: &[u8]) -> Result<ProfileKeyValueAndUnit, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut kv = ProfileKeyValueAndUnit::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => kv.key_strindex = r.read_varint()? as i32,
            (2, 2) => kv.value = Some(decode_any_value_pb(r.read_bytes()?, 0)?),
            (3, 0) => kv.unit_strindex = r.read_varint()? as i32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(kv)
}

fn decode_resource_profiles_pb(bytes: &[u8]) -> Result<ResourceProfiles, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut rp = ResourceProfiles::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => rp.resource = Some(decode_resource_pb(r.read_bytes()?)?),
            (2, 2) => rp
                .scope_profiles
                .push(decode_scope_profiles_pb(r.read_bytes()?)?),
            (3, 2) => rp.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(rp)
}

fn decode_scope_profiles_pb(bytes: &[u8]) -> Result<ScopeProfiles, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut sp = ScopeProfiles::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => sp.scope = Some(decode_scope_pb(r.read_bytes()?)?),
            (2, 2) => sp.profiles.push(decode_profile_pb(r.read_bytes()?)?),
            (3, 2) => sp.schema_url = r.read_string()?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(sp)
}

fn decode_value_type_pb(bytes: &[u8]) -> Result<ProfileValueType, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut vt = ProfileValueType::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => vt.type_strindex = r.read_varint()? as i32,
            (2, 0) => vt.unit_strindex = r.read_varint()? as i32,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(vt)
}

fn decode_profile_pb(bytes: &[u8]) -> Result<OtlpProfile, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut p = OtlpProfile::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 2) => p.sample_type = Some(decode_value_type_pb(r.read_bytes()?)?),
            (2, 2) => p.samples.push(decode_profile_sample_pb(r.read_bytes()?)?),
            (3, 1) => p.time_unix_nano = r.read_fixed64()?,
            (4, 0) => p.duration_nano = r.read_varint()?,
            (5, 2) => p.period_type = Some(decode_value_type_pb(r.read_bytes()?)?),
            (6, 0) => p.period = r.read_varint()? as i64,
            (7, 2) => p.profile_id = bytes_to_hex(r.read_bytes()?),
            (8, 0) => p.dropped_attributes_count = r.read_varint()? as u32,
            (9, 2) => p.original_payload_format = r.read_string()?,
            (11, w) => read_repeated_i32(&mut r, w, &mut p.attribute_indices)?,
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(p)
}

fn decode_profile_sample_pb(bytes: &[u8]) -> Result<OtlpProfileSample, CodecError> {
    let mut r = ProtoReader::new(bytes);
    let mut s = OtlpProfileSample::default();
    while let Some((field, wt)) = r.next_tag()? {
        match (field, wt) {
            (1, 0) => s.stack_index = r.read_varint()? as i32,
            (2, w) => read_repeated_i32(&mut r, w, &mut s.attribute_indices)?,
            (3, 0) => s.link_index = r.read_varint()? as i32,
            (4, 0) => s.values.push(r.read_varint()? as i64),
            (4, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    s.values.push(pr.read_varint()? as i64);
                }
            }
            (5, 1) => s.timestamps_unix_nano.push(r.read_fixed64()?),
            (5, 2) => {
                let mut pr = ProtoReader::new(r.read_bytes()?);
                while !pr.is_empty() {
                    s.timestamps_unix_nano.push(pr.read_fixed64()?);
                }
            }
            (_, w) => r.skip_field(w)?,
        }
    }
    Ok(s)
}

// ============================================================================
// 4. OTLP Protobuf Encoders (Round-Trip & gRPC Testing)
// ============================================================================

fn encode_any_value_pb(val: &AnyValue) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    match val {
        AnyValue::Empty => {}
        AnyValue::String(s) => w.write_string(1, s),
        AnyValue::Bool(b) => w.write_varint(2, u64::from(*b)),
        AnyValue::Int(i) => w.write_varint(3, *i as u64),
        AnyValue::Double(d) => w.write_double(4, *d),
        AnyValue::Array(items) => {
            let mut aw = ProtoWriter::new();
            for item in items {
                aw.write_bytes(1, &encode_any_value_pb(item));
            }
            w.write_bytes(5, &aw.into_bytes());
        }
        AnyValue::KvList(kvs) => {
            let mut kw = ProtoWriter::new();
            for kv in kvs {
                kw.write_bytes(1, &encode_kv_pb(kv));
            }
            w.write_bytes(6, &kw.into_bytes());
        }
        AnyValue::Bytes(b) => w.write_bytes(7, b),
    }
    w.into_bytes()
}

fn encode_kv_pb(kv: &KeyValue) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    w.write_string(1, &kv.key);
    w.write_bytes(2, &encode_any_value_pb(&kv.value));
    w.into_bytes()
}

fn encode_resource_pb(res: &OtlpResource) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for kv in &res.attributes {
        w.write_bytes(1, &encode_kv_pb(kv));
    }
    if res.dropped_attributes_count > 0 {
        w.write_varint(2, u64::from(res.dropped_attributes_count));
    }
    w.into_bytes()
}

fn encode_scope_pb(scope: &InstrumentationScope) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if !scope.name.is_empty() {
        w.write_string(1, &scope.name);
    }
    if !scope.version.is_empty() {
        w.write_string(2, &scope.version);
    }
    for kv in &scope.attributes {
        w.write_bytes(3, &encode_kv_pb(kv));
    }
    w.into_bytes()
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    hex::decode(s).unwrap_or_default()
}

/// Encodes `OtlpLogsRequest` to OTLP/Protobuf wire bytes.
pub fn encode_logs_protobuf(req: &OtlpLogsRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rl in &req.resource_logs {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rl.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sl in &rl.scope_logs {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sl.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for rec in &sl.log_records {
                let mut lw = ProtoWriter::new();
                if rec.time_unix_nano > 0 {
                    lw.write_fixed64(1, rec.time_unix_nano);
                }
                if rec.severity_number != 0 {
                    lw.write_varint(2, rec.severity_number as u64);
                }
                if !rec.severity_text.is_empty() {
                    lw.write_string(3, &rec.severity_text);
                }
                if let Some(body) = &rec.body {
                    lw.write_bytes(5, &encode_any_value_pb(body));
                }
                for kv in &rec.attributes {
                    lw.write_bytes(6, &encode_kv_pb(kv));
                }
                if rec.dropped_attributes_count > 0 {
                    lw.write_varint(7, u64::from(rec.dropped_attributes_count));
                }
                if rec.flags > 0 {
                    lw.write_fixed32(8, rec.flags);
                }
                if !rec.trace_id.is_empty() {
                    lw.write_bytes(9, &hex_to_bytes(&rec.trace_id));
                }
                if !rec.span_id.is_empty() {
                    lw.write_bytes(10, &hex_to_bytes(&rec.span_id));
                }
                if rec.observed_time_unix_nano > 0 {
                    lw.write_fixed64(11, rec.observed_time_unix_nano);
                }
                if !rec.event_name.is_empty() {
                    lw.write_string(12, &rec.event_name);
                }
                sw.write_bytes(2, &lw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

/// Encodes `OtlpTracesRequest` to OTLP/Protobuf wire bytes.
pub fn encode_traces_protobuf(req: &OtlpTracesRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rs in &req.resource_spans {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rs.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for ss in &rs.scope_spans {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &ss.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for sp in &ss.spans {
                let mut spw = ProtoWriter::new();
                if !sp.trace_id.is_empty() {
                    spw.write_bytes(1, &hex_to_bytes(&sp.trace_id));
                }
                if !sp.span_id.is_empty() {
                    spw.write_bytes(2, &hex_to_bytes(&sp.span_id));
                }
                if !sp.trace_state.is_empty() {
                    spw.write_string(3, &sp.trace_state);
                }
                if !sp.parent_span_id.is_empty() {
                    spw.write_bytes(4, &hex_to_bytes(&sp.parent_span_id));
                }
                if !sp.name.is_empty() {
                    spw.write_string(5, &sp.name);
                }
                if sp.kind != 0 {
                    spw.write_varint(6, sp.kind as u64);
                }
                if sp.start_time_unix_nano > 0 {
                    spw.write_fixed64(7, sp.start_time_unix_nano);
                }
                if sp.end_time_unix_nano > 0 {
                    spw.write_fixed64(8, sp.end_time_unix_nano);
                }
                for kv in &sp.attributes {
                    spw.write_bytes(9, &encode_kv_pb(kv));
                }
                for ev in &sp.events {
                    let mut ew = ProtoWriter::new();
                    if ev.time_unix_nano > 0 {
                        ew.write_fixed64(1, ev.time_unix_nano);
                    }
                    ew.write_string(2, &ev.name);
                    for kv in &ev.attributes {
                        ew.write_bytes(3, &encode_kv_pb(kv));
                    }
                    spw.write_bytes(11, &ew.into_bytes());
                }
                for link in &sp.links {
                    let mut lw = ProtoWriter::new();
                    if !link.trace_id.is_empty() {
                        lw.write_bytes(1, &hex_to_bytes(&link.trace_id));
                    }
                    if !link.span_id.is_empty() {
                        lw.write_bytes(2, &hex_to_bytes(&link.span_id));
                    }
                    for kv in &link.attributes {
                        lw.write_bytes(4, &encode_kv_pb(kv));
                    }
                    spw.write_bytes(13, &lw.into_bytes());
                }
                if sp.status_code != 0 || !sp.status_message.is_empty() {
                    let mut stw = ProtoWriter::new();
                    if !sp.status_message.is_empty() {
                        stw.write_string(2, &sp.status_message);
                    }
                    if sp.status_code != 0 {
                        stw.write_varint(3, sp.status_code as u64);
                    }
                    spw.write_bytes(15, &stw.into_bytes());
                }
                if sp.flags > 0 {
                    spw.write_fixed32(16, sp.flags);
                }
                sw.write_bytes(2, &spw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

fn encode_exemplar_pb(ex: &OtlpExemplar) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if ex.time_unix_nano > 0 {
        w.write_fixed64(2, ex.time_unix_nano);
    }
    match ex.value {
        Some(NumberValue::Double(d)) => w.write_double(3, d),
        Some(NumberValue::Int(i)) => w.write_sfixed64(6, i),
        None => {}
    }
    if !ex.span_id.is_empty() {
        w.write_bytes(4, &hex_to_bytes(&ex.span_id));
    }
    if !ex.trace_id.is_empty() {
        w.write_bytes(5, &hex_to_bytes(&ex.trace_id));
    }
    for kv in &ex.filtered_attributes {
        w.write_bytes(7, &encode_kv_pb(kv));
    }
    w.into_bytes()
}

fn encode_number_dp_pb(dp: &NumberDataPoint) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    if dp.start_time_unix_nano > 0 {
        w.write_fixed64(2, dp.start_time_unix_nano);
    }
    if dp.time_unix_nano > 0 {
        w.write_fixed64(3, dp.time_unix_nano);
    }
    match dp.value {
        Some(NumberValue::Double(d)) => w.write_double(4, d),
        Some(NumberValue::Int(i)) => w.write_sfixed64(6, i),
        None => {}
    }
    for ex in &dp.exemplars {
        w.write_bytes(5, &encode_exemplar_pb(ex));
    }
    for kv in &dp.attributes {
        w.write_bytes(7, &encode_kv_pb(kv));
    }
    if dp.flags > 0 {
        w.write_varint(8, u64::from(dp.flags));
    }
    w.into_bytes()
}

/// Encodes `OtlpMetricsRequest` to OTLP/Protobuf wire bytes.
pub fn encode_metrics_protobuf(req: &OtlpMetricsRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rm in &req.resource_metrics {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rm.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sm in &rm.scope_metrics {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sm.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for m in &sm.metrics {
                let mut mw = ProtoWriter::new();
                mw.write_string(1, &m.name);
                if !m.description.is_empty() {
                    mw.write_string(2, &m.description);
                }
                if !m.unit.is_empty() {
                    mw.write_string(3, &m.unit);
                }
                match &m.data {
                    OtlpMetricData::Empty => {}
                    OtlpMetricData::Gauge(pts) => {
                        let mut gw = ProtoWriter::new();
                        for dp in pts {
                            gw.write_bytes(1, &encode_number_dp_pb(dp));
                        }
                        mw.write_bytes(5, &gw.into_bytes());
                    }
                    OtlpMetricData::Sum {
                        data_points,
                        aggregation_temporality,
                        is_monotonic,
                    } => {
                        let mut sumw = ProtoWriter::new();
                        for dp in data_points {
                            sumw.write_bytes(1, &encode_number_dp_pb(dp));
                        }
                        if *aggregation_temporality != 0 {
                            sumw.write_varint(2, *aggregation_temporality as u64);
                        }
                        if *is_monotonic {
                            sumw.write_varint(3, 1);
                        }
                        mw.write_bytes(7, &sumw.into_bytes());
                    }
                    OtlpMetricData::Histogram {
                        data_points,
                        aggregation_temporality,
                    } => {
                        let mut hw = ProtoWriter::new();
                        for dp in data_points {
                            let mut dpw = ProtoWriter::new();
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            if let Some(s) = dp.sum {
                                dpw.write_double(5, s);
                            }
                            for &c in &dp.bucket_counts {
                                dpw.write_fixed64(6, c);
                            }
                            for &b in &dp.explicit_bounds {
                                dpw.write_double(7, b);
                            }
                            for ex in &dp.exemplars {
                                dpw.write_bytes(8, &encode_exemplar_pb(ex));
                            }
                            for kv in &dp.attributes {
                                dpw.write_bytes(9, &encode_kv_pb(kv));
                            }
                            if dp.flags > 0 {
                                dpw.write_varint(10, u64::from(dp.flags));
                            }
                            if let Some(mn) = dp.min {
                                dpw.write_double(11, mn);
                            }
                            if let Some(mx) = dp.max {
                                dpw.write_double(12, mx);
                            }
                            hw.write_bytes(1, &dpw.into_bytes());
                        }
                        if *aggregation_temporality != 0 {
                            hw.write_varint(2, *aggregation_temporality as u64);
                        }
                        mw.write_bytes(9, &hw.into_bytes());
                    }
                    OtlpMetricData::ExponentialHistogram {
                        data_points,
                        aggregation_temporality,
                    } => {
                        let mut ew = ProtoWriter::new();
                        for dp in data_points {
                            let mut dpw = ProtoWriter::new();
                            for kv in &dp.attributes {
                                dpw.write_bytes(1, &encode_kv_pb(kv));
                            }
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            if let Some(s) = dp.sum {
                                dpw.write_double(5, s);
                            }
                            dpw.write_sint32(6, dp.scale);
                            dpw.write_fixed64(7, dp.zero_count);
                            let mut pb = ProtoWriter::new();
                            pb.write_sint32(1, dp.positive.offset);
                            for &c in &dp.positive.bucket_counts {
                                pb.write_varint(2, c);
                            }
                            dpw.write_bytes(8, &pb.into_bytes());
                            let mut nb = ProtoWriter::new();
                            nb.write_sint32(1, dp.negative.offset);
                            for &c in &dp.negative.bucket_counts {
                                nb.write_varint(2, c);
                            }
                            dpw.write_bytes(9, &nb.into_bytes());
                            if dp.flags > 0 {
                                dpw.write_varint(10, u64::from(dp.flags));
                            }
                            for ex in &dp.exemplars {
                                dpw.write_bytes(11, &encode_exemplar_pb(ex));
                            }
                            if let Some(mn) = dp.min {
                                dpw.write_double(12, mn);
                            }
                            if let Some(mx) = dp.max {
                                dpw.write_double(13, mx);
                            }
                            ew.write_bytes(1, &dpw.into_bytes());
                        }
                        if *aggregation_temporality != 0 {
                            ew.write_varint(2, *aggregation_temporality as u64);
                        }
                        mw.write_bytes(10, &ew.into_bytes());
                    }
                    OtlpMetricData::Summary(pts) => {
                        let mut sumw = ProtoWriter::new();
                        for dp in pts {
                            let mut dpw = ProtoWriter::new();
                            if dp.start_time_unix_nano > 0 {
                                dpw.write_fixed64(2, dp.start_time_unix_nano);
                            }
                            if dp.time_unix_nano > 0 {
                                dpw.write_fixed64(3, dp.time_unix_nano);
                            }
                            dpw.write_fixed64(4, dp.count);
                            dpw.write_double(5, dp.sum);
                            for qv in &dp.quantile_values {
                                let mut qw = ProtoWriter::new();
                                qw.write_double(1, qv.quantile);
                                qw.write_double(2, qv.value);
                                dpw.write_bytes(6, &qw.into_bytes());
                            }
                            for kv in &dp.attributes {
                                dpw.write_bytes(7, &encode_kv_pb(kv));
                            }
                            if dp.flags > 0 {
                                dpw.write_varint(8, u64::from(dp.flags));
                            }
                            sumw.write_bytes(1, &dpw.into_bytes());
                        }
                        mw.write_bytes(11, &sumw.into_bytes());
                    }
                }
                sw.write_bytes(2, &mw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    w.into_bytes()
}

/// Encodes `OtlpProfilesRequest` to OTLP/Protobuf wire bytes.
pub fn encode_profiles_protobuf(req: &OtlpProfilesRequest) -> Vec<u8> {
    let mut w = ProtoWriter::new();
    for rp in &req.resource_profiles {
        let mut rw = ProtoWriter::new();
        if let Some(res) = &rp.resource {
            rw.write_bytes(1, &encode_resource_pb(res));
        }
        for sp in &rp.scope_profiles {
            let mut sw = ProtoWriter::new();
            if let Some(sc) = &sp.scope {
                sw.write_bytes(1, &encode_scope_pb(sc));
            }
            for prof in &sp.profiles {
                let mut pw = ProtoWriter::new();
                if let Some(st) = &prof.sample_type {
                    let mut vw = ProtoWriter::new();
                    vw.write_varint(1, st.type_strindex as u64);
                    vw.write_varint(2, st.unit_strindex as u64);
                    pw.write_bytes(1, &vw.into_bytes());
                }
                for sample in &prof.samples {
                    let mut saw = ProtoWriter::new();
                    saw.write_varint(1, sample.stack_index as u64);
                    for &ai in &sample.attribute_indices {
                        saw.write_varint(2, ai as u64);
                    }
                    if sample.link_index != 0 {
                        saw.write_varint(3, sample.link_index as u64);
                    }
                    for &v in &sample.values {
                        saw.write_varint(4, v as u64);
                    }
                    for &ts in &sample.timestamps_unix_nano {
                        saw.write_fixed64(5, ts);
                    }
                    pw.write_bytes(2, &saw.into_bytes());
                }
                if prof.time_unix_nano > 0 {
                    pw.write_fixed64(3, prof.time_unix_nano);
                }
                if prof.duration_nano > 0 {
                    pw.write_varint(4, prof.duration_nano);
                }
                if let Some(pt) = &prof.period_type {
                    let mut vw = ProtoWriter::new();
                    vw.write_varint(1, pt.type_strindex as u64);
                    vw.write_varint(2, pt.unit_strindex as u64);
                    pw.write_bytes(5, &vw.into_bytes());
                }
                if prof.period != 0 {
                    pw.write_varint(6, prof.period as u64);
                }
                if !prof.profile_id.is_empty() {
                    pw.write_bytes(7, &hex_to_bytes(&prof.profile_id));
                }
                if !prof.original_payload_format.is_empty() {
                    pw.write_string(9, &prof.original_payload_format);
                }
                for &ai in &prof.attribute_indices {
                    pw.write_varint(11, ai as u64);
                }
                sw.write_bytes(2, &pw.into_bytes());
            }
            rw.write_bytes(2, &sw.into_bytes());
        }
        w.write_bytes(1, &rw.into_bytes());
    }
    let mut dw = ProtoWriter::new();
    for map in &req.dictionary.mapping_table {
        let mut mw = ProtoWriter::new();
        if map.memory_start != 0 {
            mw.write_varint(1, map.memory_start);
        }
        if map.memory_limit != 0 {
            mw.write_varint(2, map.memory_limit);
        }
        if map.file_offset != 0 {
            mw.write_varint(3, map.file_offset);
        }
        if map.filename_strindex != 0 {
            mw.write_varint(4, map.filename_strindex as u64);
        }
        for &ai in &map.attribute_indices {
            mw.write_varint(5, ai as u64);
        }
        dw.write_bytes(1, &mw.into_bytes());
    }
    for loc in &req.dictionary.location_table {
        let mut lw = ProtoWriter::new();
        lw.write_varint(1, loc.mapping_index as u64);
        lw.write_varint(2, loc.address);
        for line in &loc.lines {
            let mut lnw = ProtoWriter::new();
            lnw.write_varint(1, line.function_index as u64);
            lnw.write_varint(2, line.line as u64);
            lnw.write_varint(3, line.column as u64);
            lw.write_bytes(3, &lnw.into_bytes());
        }
        dw.write_bytes(2, &lw.into_bytes());
    }
    for func in &req.dictionary.function_table {
        let mut fw = ProtoWriter::new();
        fw.write_varint(1, func.name_strindex as u64);
        fw.write_varint(2, func.system_name_strindex as u64);
        fw.write_varint(3, func.filename_strindex as u64);
        fw.write_varint(4, func.start_line as u64);
        dw.write_bytes(3, &fw.into_bytes());
    }
    for link in &req.dictionary.link_table {
        let mut lkw = ProtoWriter::new();
        if !link.trace_id.is_empty() {
            lkw.write_bytes(1, &hex_to_bytes(&link.trace_id));
        }
        if !link.span_id.is_empty() {
            lkw.write_bytes(2, &hex_to_bytes(&link.span_id));
        }
        dw.write_bytes(4, &lkw.into_bytes());
    }
    for s in &req.dictionary.string_table {
        dw.write_string(5, s);
    }
    for kv in &req.dictionary.attribute_table {
        let mut kvw = ProtoWriter::new();
        kvw.write_varint(1, kv.key_strindex as u64);
        if let Some(v) = &kv.value {
            kvw.write_bytes(2, &encode_any_value_pb(v));
        }
        kvw.write_varint(3, kv.unit_strindex as u64);
        dw.write_bytes(6, &kvw.into_bytes());
    }
    for stack in &req.dictionary.stack_table {
        let mut stw = ProtoWriter::new();
        for &li in &stack.location_indices {
            stw.write_varint(1, li as u64);
        }
        dw.write_bytes(7, &stw.into_bytes());
    }
    let dict_bytes = dw.into_bytes();
    if !dict_bytes.is_empty() {
        w.write_bytes(2, &dict_bytes);
    }
    w.into_bytes()
}

// ============================================================================
// 5. OTLP JSON Decoders (camelCase + snake_case + stringified int64)
// ============================================================================

fn json_get<'a>(
    obj: &'a JsonMap<String, JsonValue>,
    camel: &str,
    snake: &str,
) -> Option<&'a JsonValue> {
    obj.get(camel).or_else(|| obj.get(snake))
}

fn json_u64(v: Option<&JsonValue>) -> u64 {
    match v {
        // A negative or fractional number reads as 0.
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0),
        Some(JsonValue::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

fn json_i64(v: Option<&JsonValue>) -> i64 {
    match v {
        Some(JsonValue::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .unwrap_or(0),
        Some(JsonValue::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn json_f64_opt(v: Option<&JsonValue>) -> Option<f64> {
    match v {
        Some(JsonValue::Number(n)) => n.as_f64(),
        Some(JsonValue::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

fn json_string(v: Option<&JsonValue>) -> String {
    v.and_then(JsonValue::as_str).unwrap_or("").to_string()
}

/// Base64 as Node's `Buffer.from(text, "base64")` reads what `Text.isBase64`
/// passes: standard alphabet, padded to a multiple of four, trailing bits
/// ignored.
const BASE64_NODE_ID: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

/// An OTLP/JSON id as Node's `Text.convertOtlpIdToHex` reads it: a 16- or
/// 32-character hex id is lowercased, any other base64 is decoded to hex, and
/// other text is kept as it came. (Node's base64 check also lets a `data:`
/// URI prefix through, which no id carries.)
fn json_id_hex(v: Option<&JsonValue>) -> String {
    let raw = json_string(v);
    if raw.is_empty() {
        return raw;
    }
    if matches!(raw.len(), 16 | 32) && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return raw.to_ascii_lowercase();
    }
    match BASE64_NODE_ID.decode(&raw) {
        Ok(bytes) => hex::encode(bytes),
        Err(_) => raw,
    }
}

fn parse_any_value_json(v: &JsonValue) -> AnyValue {
    let Some(obj) = v.as_object() else {
        return match v {
            JsonValue::String(s) => AnyValue::String(s.clone()),
            JsonValue::Bool(b) => AnyValue::Bool(*b),
            JsonValue::Number(n) => {
                if let Some(i) = n.as_i64() {
                    AnyValue::Int(i)
                } else {
                    AnyValue::Double(n.as_f64().unwrap_or(0.0))
                }
            }
            _ => AnyValue::Empty,
        };
    };
    if let Some(s) = json_get(obj, "stringValue", "string_value").and_then(JsonValue::as_str) {
        return AnyValue::String(s.to_string());
    }
    if let Some(b) = json_get(obj, "boolValue", "bool_value").and_then(JsonValue::as_bool) {
        return AnyValue::Bool(b);
    }
    if let Some(iv) = json_get(obj, "intValue", "int_value") {
        return AnyValue::Int(json_i64(Some(iv)));
    }
    if let Some(dv) = json_get(obj, "doubleValue", "double_value") {
        return AnyValue::Double(json_f64_opt(Some(dv)).unwrap_or(0.0));
    }
    if let Some(arr) = json_get(obj, "arrayValue", "array_value")
        .and_then(JsonValue::as_object)
        .and_then(|a| a.get("values"))
        .and_then(JsonValue::as_array)
    {
        return AnyValue::Array(arr.iter().map(parse_any_value_json).collect());
    }
    if let Some(kvs) = json_get(obj, "kvlistValue", "kvlist_value")
        .and_then(JsonValue::as_object)
        .and_then(|a| a.get("values"))
        .and_then(JsonValue::as_array)
    {
        return AnyValue::KvList(parse_kvs_json(Some(kvs)));
    }
    if let Some(b64) = json_get(obj, "bytesValue", "bytes_value").and_then(JsonValue::as_str) {
        return AnyValue::Bytes(BASE64_STD.decode(b64).unwrap_or_default());
    }
    AnyValue::Empty
}

fn parse_kvs_json(arr: Option<&Vec<JsonValue>>) -> Vec<KeyValue> {
    let Some(items) = arr else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(obj) = item.as_object() {
            let key = json_string(obj.get("key"));
            let value = obj
                .get("value")
                .map(parse_any_value_json)
                .unwrap_or(AnyValue::Empty);
            out.push(KeyValue { key, value });
        }
    }
    out
}

fn parse_resource_json(v: Option<&JsonValue>) -> Option<OtlpResource> {
    let obj = v?.as_object()?;
    Some(OtlpResource {
        attributes: parse_kvs_json(obj.get("attributes").and_then(JsonValue::as_array)),
        dropped_attributes_count: json_u64(json_get(
            obj,
            "droppedAttributesCount",
            "dropped_attributes_count",
        )) as u32,
    })
}

fn parse_scope_json(v: Option<&JsonValue>) -> Option<InstrumentationScope> {
    let obj = v?.as_object()?;
    Some(InstrumentationScope {
        name: json_string(obj.get("name")),
        version: json_string(obj.get("version")),
        attributes: parse_kvs_json(obj.get("attributes").and_then(JsonValue::as_array)),
        dropped_attributes_count: json_u64(json_get(
            obj,
            "droppedAttributesCount",
            "dropped_attributes_count",
        )) as u32,
    })
}

/// Decodes an OTLP/JSON `ExportLogsServiceRequest`.
pub fn decode_logs_json(bytes: &[u8]) -> Result<OtlpLogsRequest, CodecError> {
    let root: JsonValue =
        serde_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
    let obj = root
        .as_object()
        .ok_or_else(|| CodecError::InvalidJson("expected JSON object".to_string()))?;
    let mut req = OtlpLogsRequest::default();
    if let Some(rls) = json_get(obj, "resourceLogs", "resource_logs").and_then(JsonValue::as_array)
    {
        for rl_v in rls {
            let Some(rl_o) = rl_v.as_object() else {
                continue;
            };
            let mut rl = ResourceLogs {
                resource: parse_resource_json(rl_o.get("resource")),
                schema_url: json_string(json_get(rl_o, "schemaUrl", "schema_url")),
                scope_logs: Vec::new(),
            };
            if let Some(sls) =
                json_get(rl_o, "scopeLogs", "scope_logs").and_then(JsonValue::as_array)
            {
                for sl_v in sls {
                    let Some(sl_o) = sl_v.as_object() else {
                        continue;
                    };
                    let mut sl = ScopeLogs {
                        scope: parse_scope_json(sl_o.get("scope")),
                        schema_url: json_string(json_get(sl_o, "schemaUrl", "schema_url")),
                        log_records: Vec::new(),
                    };
                    if let Some(recs) =
                        json_get(sl_o, "logRecords", "log_records").and_then(JsonValue::as_array)
                    {
                        for rec_v in recs {
                            let Some(ro) = rec_v.as_object() else {
                                continue;
                            };
                            sl.log_records.push(OtlpLogRecord {
                                time_unix_nano: json_u64(json_get(
                                    ro,
                                    "timeUnixNano",
                                    "time_unix_nano",
                                )),
                                observed_time_unix_nano: json_u64(json_get(
                                    ro,
                                    "observedTimeUnixNano",
                                    "observed_time_unix_nano",
                                )),
                                severity_number: parse_severity_number_json(json_get(
                                    ro,
                                    "severityNumber",
                                    "severity_number",
                                )),
                                severity_text: json_string(json_get(
                                    ro,
                                    "severityText",
                                    "severity_text",
                                )),
                                body: ro.get("body").map(parse_any_value_json),
                                attributes: parse_kvs_json(
                                    ro.get("attributes").and_then(JsonValue::as_array),
                                ),
                                dropped_attributes_count: json_u64(json_get(
                                    ro,
                                    "droppedAttributesCount",
                                    "dropped_attributes_count",
                                )) as u32,
                                flags: json_u64(ro.get("flags")) as u32,
                                trace_id: json_id_hex(json_get(ro, "traceId", "trace_id")),
                                span_id: json_id_hex(json_get(ro, "spanId", "span_id")),
                                event_name: json_string(json_get(ro, "eventName", "event_name")),
                            });
                        }
                    }
                    rl.scope_logs.push(sl);
                }
            }
            req.resource_logs.push(rl);
        }
    }
    Ok(req)
}

fn parse_severity_number_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_str() {
            "SEVERITY_NUMBER_TRACE" => 1,
            "SEVERITY_NUMBER_DEBUG" => 5,
            "SEVERITY_NUMBER_INFO" => 9,
            "SEVERITY_NUMBER_WARN" => 13,
            "SEVERITY_NUMBER_ERROR" => 17,
            "SEVERITY_NUMBER_FATAL" => 21,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

fn parse_span_kind_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_str() {
            "SPAN_KIND_INTERNAL" => 1,
            "SPAN_KIND_SERVER" => 2,
            "SPAN_KIND_CLIENT" => 3,
            "SPAN_KIND_PRODUCER" => 4,
            "SPAN_KIND_CONSUMER" => 5,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

fn parse_span_status_code_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_str() {
            "STATUS_CODE_OK" => 1,
            "STATUS_CODE_ERROR" => 2,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

/// Decodes an OTLP/JSON `ExportTraceServiceRequest`.
pub fn decode_traces_json(bytes: &[u8]) -> Result<OtlpTracesRequest, CodecError> {
    let root: JsonValue =
        serde_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
    let obj = root
        .as_object()
        .ok_or_else(|| CodecError::InvalidJson("expected JSON object".to_string()))?;
    let mut req = OtlpTracesRequest::default();
    if let Some(rss) =
        json_get(obj, "resourceSpans", "resource_spans").and_then(JsonValue::as_array)
    {
        for rs_v in rss {
            let Some(rs_o) = rs_v.as_object() else {
                continue;
            };
            let mut rs = ResourceSpans {
                resource: parse_resource_json(rs_o.get("resource")),
                schema_url: json_string(json_get(rs_o, "schemaUrl", "schema_url")),
                scope_spans: Vec::new(),
            };
            if let Some(sss) =
                json_get(rs_o, "scopeSpans", "scope_spans").and_then(JsonValue::as_array)
            {
                for ss_v in sss {
                    let Some(ss_o) = ss_v.as_object() else {
                        continue;
                    };
                    let mut ss = ScopeSpans {
                        scope: parse_scope_json(ss_o.get("scope")),
                        schema_url: json_string(json_get(ss_o, "schemaUrl", "schema_url")),
                        spans: Vec::new(),
                    };
                    if let Some(spans) = ss_o.get("spans").and_then(JsonValue::as_array) {
                        for sp_v in spans {
                            let Some(so) = sp_v.as_object() else { continue };
                            let status = so.get("status").and_then(JsonValue::as_object);
                            let events = so
                                .get("events")
                                .and_then(JsonValue::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(JsonValue::as_object)
                                        .map(|eo| OtlpSpanEvent {
                                            time_unix_nano: json_u64(json_get(
                                                eo,
                                                "timeUnixNano",
                                                "time_unix_nano",
                                            )),
                                            name: json_string(eo.get("name")),
                                            attributes: parse_kvs_json(
                                                eo.get("attributes").and_then(JsonValue::as_array),
                                            ),
                                            dropped_attributes_count: json_u64(json_get(
                                                eo,
                                                "droppedAttributesCount",
                                                "dropped_attributes_count",
                                            ))
                                                as u32,
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            let links = so
                                .get("links")
                                .and_then(JsonValue::as_array)
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(JsonValue::as_object)
                                        .map(|lo| OtlpSpanLink {
                                            trace_id: json_id_hex(json_get(
                                                lo, "traceId", "trace_id",
                                            )),
                                            span_id: json_id_hex(json_get(lo, "spanId", "span_id")),
                                            trace_state: json_string(json_get(
                                                lo,
                                                "traceState",
                                                "trace_state",
                                            )),
                                            attributes: parse_kvs_json(
                                                lo.get("attributes").and_then(JsonValue::as_array),
                                            ),
                                            dropped_attributes_count: json_u64(json_get(
                                                lo,
                                                "droppedAttributesCount",
                                                "dropped_attributes_count",
                                            ))
                                                as u32,
                                            flags: json_u64(lo.get("flags")) as u32,
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            ss.spans.push(OtlpSpan {
                                trace_id: json_id_hex(json_get(so, "traceId", "trace_id")),
                                span_id: json_id_hex(json_get(so, "spanId", "span_id")),
                                trace_state: json_string(json_get(so, "traceState", "trace_state")),
                                parent_span_id: json_id_hex(json_get(
                                    so,
                                    "parentSpanId",
                                    "parent_span_id",
                                )),
                                flags: json_u64(so.get("flags")) as u32,
                                name: json_string(so.get("name")),
                                kind: parse_span_kind_json(so.get("kind")),
                                start_time_unix_nano: json_u64(json_get(
                                    so,
                                    "startTimeUnixNano",
                                    "start_time_unix_nano",
                                )),
                                end_time_unix_nano: json_u64(json_get(
                                    so,
                                    "endTimeUnixNano",
                                    "end_time_unix_nano",
                                )),
                                attributes: parse_kvs_json(
                                    so.get("attributes").and_then(JsonValue::as_array),
                                ),
                                dropped_attributes_count: json_u64(json_get(
                                    so,
                                    "droppedAttributesCount",
                                    "dropped_attributes_count",
                                )) as u32,
                                events,
                                links,
                                status_code: status
                                    .map(|s| parse_span_status_code_json(s.get("code")))
                                    .unwrap_or(0),
                                status_message: status
                                    .map(|s| json_string(s.get("message")))
                                    .unwrap_or_default(),
                            });
                        }
                    }
                    rs.scope_spans.push(ss);
                }
            }
            req.resource_spans.push(rs);
        }
    }
    Ok(req)
}

fn parse_temporality_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_str() {
            "AGGREGATION_TEMPORALITY_DELTA" => 1,
            "AGGREGATION_TEMPORALITY_CUMULATIVE" => 2,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

fn parse_exemplars_json(v: Option<&JsonValue>) -> Vec<OtlpExemplar> {
    v.and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_object)
                .map(|eo| {
                    let value = if let Some(d) = json_f64_opt(json_get(eo, "asDouble", "as_double"))
                    {
                        Some(NumberValue::Double(d))
                    } else {
                        json_get(eo, "asInt", "as_int").map(|v| NumberValue::Int(json_i64(Some(v))))
                    };
                    OtlpExemplar {
                        filtered_attributes: parse_kvs_json(
                            json_get(eo, "filteredAttributes", "filtered_attributes")
                                .and_then(JsonValue::as_array),
                        ),
                        time_unix_nano: json_u64(json_get(eo, "timeUnixNano", "time_unix_nano")),
                        value,
                        span_id: json_id_hex(json_get(eo, "spanId", "span_id")),
                        trace_id: json_id_hex(json_get(eo, "traceId", "trace_id")),
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_number_dps_json(v: Option<&JsonValue>) -> Vec<NumberDataPoint> {
    v.and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(JsonValue::as_object)
                .map(|po| {
                    let value = if let Some(d) = json_f64_opt(json_get(po, "asDouble", "as_double"))
                    {
                        Some(NumberValue::Double(d))
                    } else {
                        json_get(po, "asInt", "as_int").map(|v| NumberValue::Int(json_i64(Some(v))))
                    };
                    NumberDataPoint {
                        attributes: parse_kvs_json(
                            po.get("attributes").and_then(JsonValue::as_array),
                        ),
                        start_time_unix_nano: json_u64(json_get(
                            po,
                            "startTimeUnixNano",
                            "start_time_unix_nano",
                        )),
                        time_unix_nano: json_u64(json_get(po, "timeUnixNano", "time_unix_nano")),
                        value,
                        exemplars: parse_exemplars_json(po.get("exemplars")),
                        flags: json_u64(po.get("flags")) as u32,
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Decodes an OTLP/JSON `ExportMetricsServiceRequest`.
pub fn decode_metrics_json(bytes: &[u8]) -> Result<OtlpMetricsRequest, CodecError> {
    let root: JsonValue =
        serde_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
    let obj = root
        .as_object()
        .ok_or_else(|| CodecError::InvalidJson("expected JSON object".to_string()))?;
    let mut req = OtlpMetricsRequest::default();
    if let Some(rms) =
        json_get(obj, "resourceMetrics", "resource_metrics").and_then(JsonValue::as_array)
    {
        for rm_v in rms {
            let Some(rm_o) = rm_v.as_object() else {
                continue;
            };
            let mut rm = ResourceMetrics {
                resource: parse_resource_json(rm_o.get("resource")),
                schema_url: json_string(json_get(rm_o, "schemaUrl", "schema_url")),
                scope_metrics: Vec::new(),
            };
            if let Some(sms) =
                json_get(rm_o, "scopeMetrics", "scope_metrics").and_then(JsonValue::as_array)
            {
                for sm_v in sms {
                    let Some(sm_o) = sm_v.as_object() else {
                        continue;
                    };
                    let mut sm = ScopeMetrics {
                        scope: parse_scope_json(sm_o.get("scope")),
                        schema_url: json_string(json_get(sm_o, "schemaUrl", "schema_url")),
                        metrics: Vec::new(),
                    };
                    if let Some(metrics) = sm_o.get("metrics").and_then(JsonValue::as_array) {
                        for m_v in metrics {
                            let Some(mo) = m_v.as_object() else { continue };
                            let data = if let Some(g) =
                                mo.get("gauge").and_then(JsonValue::as_object)
                            {
                                OtlpMetricData::Gauge(parse_number_dps_json(json_get(
                                    g,
                                    "dataPoints",
                                    "data_points",
                                )))
                            } else if let Some(s) = mo.get("sum").and_then(JsonValue::as_object) {
                                OtlpMetricData::Sum {
                                    data_points: parse_number_dps_json(json_get(
                                        s,
                                        "dataPoints",
                                        "data_points",
                                    )),
                                    aggregation_temporality: parse_temporality_json(json_get(
                                        s,
                                        "aggregationTemporality",
                                        "aggregation_temporality",
                                    )),
                                    is_monotonic: json_get(s, "isMonotonic", "is_monotonic")
                                        .and_then(JsonValue::as_bool)
                                        .unwrap_or(false),
                                }
                            } else if let Some(h) =
                                mo.get("histogram").and_then(JsonValue::as_object)
                            {
                                let dps = json_get(h, "dataPoints", "data_points")
                                    .and_then(JsonValue::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(JsonValue::as_object)
                                            .map(|po| HistogramDataPoint {
                                                attributes: parse_kvs_json(
                                                    po.get("attributes")
                                                        .and_then(JsonValue::as_array),
                                                ),
                                                start_time_unix_nano: json_u64(json_get(
                                                    po,
                                                    "startTimeUnixNano",
                                                    "start_time_unix_nano",
                                                )),
                                                time_unix_nano: json_u64(json_get(
                                                    po,
                                                    "timeUnixNano",
                                                    "time_unix_nano",
                                                )),
                                                count: json_u64(po.get("count")),
                                                sum: json_f64_opt(po.get("sum")),
                                                bucket_counts: json_get(
                                                    po,
                                                    "bucketCounts",
                                                    "bucket_counts",
                                                )
                                                .and_then(JsonValue::as_array)
                                                .map(|a| {
                                                    a.iter().map(|x| json_u64(Some(x))).collect()
                                                })
                                                .unwrap_or_default(),
                                                explicit_bounds: json_get(
                                                    po,
                                                    "explicitBounds",
                                                    "explicit_bounds",
                                                )
                                                .and_then(JsonValue::as_array)
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(|x| json_f64_opt(Some(x)))
                                                        .collect()
                                                })
                                                .unwrap_or_default(),
                                                exemplars: parse_exemplars_json(
                                                    po.get("exemplars"),
                                                ),
                                                flags: json_u64(po.get("flags")) as u32,
                                                min: json_f64_opt(po.get("min")),
                                                max: json_f64_opt(po.get("max")),
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                OtlpMetricData::Histogram {
                                    data_points: dps,
                                    aggregation_temporality: parse_temporality_json(json_get(
                                        h,
                                        "aggregationTemporality",
                                        "aggregation_temporality",
                                    )),
                                }
                            } else if let Some(eh) =
                                json_get(mo, "exponentialHistogram", "exponential_histogram")
                                    .and_then(JsonValue::as_object)
                            {
                                let dps = json_get(eh, "dataPoints", "data_points")
                                    .and_then(JsonValue::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(JsonValue::as_object)
                                            .map(|po| {
                                                let parse_b = |b: Option<&JsonValue>| {
                                                    b.and_then(JsonValue::as_object)
                                                        .map(|bo| ExponentialBuckets {
                                                            offset: json_i64(bo.get("offset"))
                                                                as i32,
                                                            bucket_counts: json_get(
                                                                bo,
                                                                "bucketCounts",
                                                                "bucket_counts",
                                                            )
                                                            .and_then(JsonValue::as_array)
                                                            .map(|a| {
                                                                a.iter()
                                                                    .map(|x| json_u64(Some(x)))
                                                                    .collect()
                                                            })
                                                            .unwrap_or_default(),
                                                        })
                                                        .unwrap_or_default()
                                                };
                                                ExponentialHistogramDataPoint {
                                                    attributes: parse_kvs_json(
                                                        po.get("attributes")
                                                            .and_then(JsonValue::as_array),
                                                    ),
                                                    start_time_unix_nano: json_u64(json_get(
                                                        po,
                                                        "startTimeUnixNano",
                                                        "start_time_unix_nano",
                                                    )),
                                                    time_unix_nano: json_u64(json_get(
                                                        po,
                                                        "timeUnixNano",
                                                        "time_unix_nano",
                                                    )),
                                                    count: json_u64(po.get("count")),
                                                    sum: json_f64_opt(po.get("sum")),
                                                    scale: json_i64(po.get("scale")) as i32,
                                                    zero_count: json_u64(json_get(
                                                        po,
                                                        "zeroCount",
                                                        "zero_count",
                                                    )),
                                                    positive: parse_b(po.get("positive")),
                                                    negative: parse_b(po.get("negative")),
                                                    flags: json_u64(po.get("flags")) as u32,
                                                    exemplars: parse_exemplars_json(
                                                        po.get("exemplars"),
                                                    ),
                                                    min: json_f64_opt(po.get("min")),
                                                    max: json_f64_opt(po.get("max")),
                                                    zero_threshold: json_f64_opt(json_get(
                                                        po,
                                                        "zeroThreshold",
                                                        "zero_threshold",
                                                    ))
                                                    .unwrap_or(0.0),
                                                }
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                OtlpMetricData::ExponentialHistogram {
                                    data_points: dps,
                                    aggregation_temporality: parse_temporality_json(json_get(
                                        eh,
                                        "aggregationTemporality",
                                        "aggregation_temporality",
                                    )),
                                }
                            } else if let Some(smm) =
                                mo.get("summary").and_then(JsonValue::as_object)
                            {
                                let dps = json_get(smm, "dataPoints", "data_points")
                                    .and_then(JsonValue::as_array)
                                    .map(|arr| {
                                        arr.iter()
                                            .filter_map(JsonValue::as_object)
                                            .map(|po| SummaryDataPoint {
                                                attributes: parse_kvs_json(
                                                    po.get("attributes")
                                                        .and_then(JsonValue::as_array),
                                                ),
                                                start_time_unix_nano: json_u64(json_get(
                                                    po,
                                                    "startTimeUnixNano",
                                                    "start_time_unix_nano",
                                                )),
                                                time_unix_nano: json_u64(json_get(
                                                    po,
                                                    "timeUnixNano",
                                                    "time_unix_nano",
                                                )),
                                                count: json_u64(po.get("count")),
                                                sum: json_f64_opt(po.get("sum")).unwrap_or(0.0),
                                                quantile_values: json_get(
                                                    po,
                                                    "quantileValues",
                                                    "quantile_values",
                                                )
                                                .and_then(JsonValue::as_array)
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(JsonValue::as_object)
                                                        .map(|qo| QuantileValue {
                                                            quantile: json_f64_opt(
                                                                qo.get("quantile"),
                                                            )
                                                            .unwrap_or(0.0),
                                                            value: json_f64_opt(qo.get("value"))
                                                                .unwrap_or(0.0),
                                                        })
                                                        .collect()
                                                })
                                                .unwrap_or_default(),
                                                flags: json_u64(po.get("flags")) as u32,
                                            })
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                OtlpMetricData::Summary(dps)
                            } else {
                                OtlpMetricData::Empty
                            };
                            sm.metrics.push(OtlpMetric {
                                name: json_string(mo.get("name")),
                                description: json_string(mo.get("description")),
                                unit: json_string(mo.get("unit")),
                                data,
                            });
                        }
                    }
                    rm.scope_metrics.push(sm);
                }
            }
            req.resource_metrics.push(rm);
        }
    }
    Ok(req)
}

/// Decodes an OTLP/JSON `ExportProfilesServiceRequest`.
pub fn decode_profiles_json(bytes: &[u8]) -> Result<OtlpProfilesRequest, CodecError> {
    let root: JsonValue =
        serde_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
    let obj = root
        .as_object()
        .ok_or_else(|| CodecError::InvalidJson("expected JSON object".to_string()))?;
    let mut req = OtlpProfilesRequest::default();

    if let Some(d) = obj.get("dictionary").and_then(JsonValue::as_object) {
        if let Some(st) = json_get(d, "stringTable", "string_table").and_then(JsonValue::as_array) {
            req.dictionary.string_table = st.iter().map(|v| json_string(Some(v))).collect();
        }
        if let Some(ft) =
            json_get(d, "functionTable", "function_table").and_then(JsonValue::as_array)
        {
            req.dictionary.function_table = ft
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|o| ProfileFunction {
                    name_strindex: json_i64(json_get(o, "nameStrindex", "name_strindex")) as i32,
                    system_name_strindex: json_i64(json_get(
                        o,
                        "systemNameStrindex",
                        "system_name_strindex",
                    )) as i32,
                    filename_strindex: json_i64(json_get(
                        o,
                        "filenameStrindex",
                        "filename_strindex",
                    )) as i32,
                    start_line: json_i64(json_get(o, "startLine", "start_line")),
                })
                .collect();
        }
        if let Some(lt) =
            json_get(d, "locationTable", "location_table").and_then(JsonValue::as_array)
        {
            req.dictionary.location_table = lt
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|o| ProfileLocation {
                    mapping_index: json_i64(json_get(o, "mappingIndex", "mapping_index")) as i32,
                    address: json_u64(o.get("address")),
                    lines: json_get(o, "lines", "line")
                        .and_then(JsonValue::as_array)
                        .map(|a| {
                            a.iter()
                                .filter_map(JsonValue::as_object)
                                .map(|lo| ProfileLine {
                                    function_index: json_i64(json_get(
                                        lo,
                                        "functionIndex",
                                        "function_index",
                                    )) as i32,
                                    line: json_i64(lo.get("line")),
                                    column: json_i64(lo.get("column")),
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    attribute_indices: json_get(o, "attributeIndices", "attribute_indices")
                        .and_then(JsonValue::as_array)
                        .map(|a| a.iter().map(|x| json_i64(Some(x)) as i32).collect())
                        .unwrap_or_default(),
                })
                .collect();
        }
        if let Some(stt) = json_get(d, "stackTable", "stack_table").and_then(JsonValue::as_array) {
            req.dictionary.stack_table = stt
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|o| ProfileStack {
                    location_indices: json_get(o, "locationIndices", "location_indices")
                        .and_then(JsonValue::as_array)
                        .map(|a| a.iter().map(|x| json_i64(Some(x)) as i32).collect())
                        .unwrap_or_default(),
                })
                .collect();
        }
        if let Some(lkt) = json_get(d, "linkTable", "link_table").and_then(JsonValue::as_array) {
            req.dictionary.link_table = lkt
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|o| ProfileLink {
                    trace_id: json_id_hex(json_get(o, "traceId", "trace_id")),
                    span_id: json_id_hex(json_get(o, "spanId", "span_id")),
                })
                .collect();
        }
        if let Some(at) =
            json_get(d, "attributeTable", "attribute_table").and_then(JsonValue::as_array)
        {
            req.dictionary.attribute_table = at
                .iter()
                .filter_map(JsonValue::as_object)
                .map(|o| ProfileKeyValueAndUnit {
                    key_strindex: json_i64(json_get(o, "keyStrindex", "key_strindex")) as i32,
                    value: o.get("value").map(parse_any_value_json),
                    unit_strindex: json_i64(json_get(o, "unitStrindex", "unit_strindex")) as i32,
                })
                .collect();
        }
    }

    if let Some(rps) =
        json_get(obj, "resourceProfiles", "resource_profiles").and_then(JsonValue::as_array)
    {
        for rp_v in rps {
            let Some(rp_o) = rp_v.as_object() else {
                continue;
            };
            let mut rp = ResourceProfiles {
                resource: parse_resource_json(rp_o.get("resource")),
                schema_url: json_string(json_get(rp_o, "schemaUrl", "schema_url")),
                scope_profiles: Vec::new(),
            };
            if let Some(sps) =
                json_get(rp_o, "scopeProfiles", "scope_profiles").and_then(JsonValue::as_array)
            {
                for sp_v in sps {
                    let Some(sp_o) = sp_v.as_object() else {
                        continue;
                    };
                    let mut sp = ScopeProfiles {
                        scope: parse_scope_json(sp_o.get("scope")),
                        schema_url: json_string(json_get(sp_o, "schemaUrl", "schema_url")),
                        profiles: Vec::new(),
                    };
                    if let Some(profs) = sp_o.get("profiles").and_then(JsonValue::as_array) {
                        for p_v in profs {
                            let Some(po) = p_v.as_object() else { continue };
                            let parse_vt = |v: Option<&JsonValue>| {
                                v.and_then(JsonValue::as_object).map(|vo| ProfileValueType {
                                    type_strindex: json_i64(json_get(
                                        vo,
                                        "typeStrindex",
                                        "type_strindex",
                                    )) as i32,
                                    unit_strindex: json_i64(json_get(
                                        vo,
                                        "unitStrindex",
                                        "unit_strindex",
                                    )) as i32,
                                })
                            };
                            let samples = json_get(po, "samples", "sample")
                                .and_then(JsonValue::as_array)
                                .map(|a| {
                                    a.iter()
                                        .filter_map(JsonValue::as_object)
                                        .map(|so| OtlpProfileSample {
                                            stack_index: json_i64(json_get(
                                                so,
                                                "stackIndex",
                                                "stack_index",
                                            ))
                                                as i32,
                                            attribute_indices: json_get(
                                                so,
                                                "attributeIndices",
                                                "attribute_indices",
                                            )
                                            .and_then(JsonValue::as_array)
                                            .map(|x| {
                                                x.iter().map(|i| json_i64(Some(i)) as i32).collect()
                                            })
                                            .unwrap_or_default(),
                                            link_index: json_i64(json_get(
                                                so,
                                                "linkIndex",
                                                "link_index",
                                            ))
                                                as i32,
                                            values: json_get(so, "values", "value")
                                                .and_then(JsonValue::as_array)
                                                .map(|x| {
                                                    x.iter().map(|i| json_i64(Some(i))).collect()
                                                })
                                                .unwrap_or_default(),
                                            timestamps_unix_nano: json_get(
                                                so,
                                                "timestampsUnixNano",
                                                "timestamps_unix_nano",
                                            )
                                            .and_then(JsonValue::as_array)
                                            .map(|x| x.iter().map(|i| json_u64(Some(i))).collect())
                                            .unwrap_or_default(),
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            sp.profiles.push(OtlpProfile {
                                sample_type: parse_vt(json_get(po, "sampleType", "sample_type")),
                                samples,
                                time_unix_nano: json_u64(json_get(
                                    po,
                                    "timeUnixNano",
                                    "time_unix_nano",
                                )),
                                duration_nano: json_u64(json_get(
                                    po,
                                    "durationNano",
                                    "duration_nano",
                                )),
                                period_type: parse_vt(json_get(po, "periodType", "period_type")),
                                period: json_i64(po.get("period")),
                                profile_id: json_id_hex(json_get(po, "profileId", "profile_id")),
                                dropped_attributes_count: json_u64(json_get(
                                    po,
                                    "droppedAttributesCount",
                                    "dropped_attributes_count",
                                )) as u32,
                                original_payload_format: json_string(json_get(
                                    po,
                                    "originalPayloadFormat",
                                    "original_payload_format",
                                )),
                                attribute_indices: json_get(
                                    po,
                                    "attributeIndices",
                                    "attribute_indices",
                                )
                                .and_then(JsonValue::as_array)
                                .map(|x| x.iter().map(|i| json_i64(Some(i)) as i32).collect())
                                .unwrap_or_default(),
                            });
                        }
                    }
                    rp.scope_profiles.push(sp);
                }
            }
            req.resource_profiles.push(rp);
        }
    }
    Ok(req)
}

// ============================================================================
// 6. Exact ClickHouse JSONEachRow Row Models (Schema-IR Compliant)
// ============================================================================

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

/// Exact ClickHouse `LogItemV3` row (26 columns).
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
    /// Sorted list of attribute keys.
    pub attribute_keys: Vec<String>,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Optional 32-char trace ID.
    pub trace_id: Option<String>,
    /// Optional 16-char span ID.
    pub span_id: Option<String>,
    /// Session replay correlation ID (`""` when absent).
    pub session_id: String,
    /// Log body text.
    pub body: Option<String>,
    /// Observed timestamp in Unix nanoseconds.
    pub observed_time_unix_nano: Option<u64>,
    /// Dropped attributes count.
    pub dropped_attributes_count: Option<u32>,
    /// W3C trace flags.
    pub flags: Option<u32>,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// Exact ClickHouse `MetricItemV3` row (41 columns).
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
    /// Sorted list of attribute keys.
    pub attribute_keys: Vec<String>,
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

/// Exact ClickHouse `SpanItemV3` row (52 columns, including all 17 LLM columns).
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
    pub parent_span_id: Option<String>,
    /// Optional W3C trace state.
    pub trace_state: Option<String>,
    /// Flattened string-string attribute map.
    pub attributes: BTreeMap<String, String>,
    /// Sorted list of attribute keys.
    pub attribute_keys: Vec<String>,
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
    pub llm_system: Option<String>,
    /// Operation (`"chat"`, `"embeddings"`, `"execute_tool"`, ...).
    pub llm_operation: Option<String>,
    /// Requested model ID.
    pub llm_request_model: Option<String>,
    /// Served response model ID.
    pub llm_response_model: Option<String>,
    /// Agent name.
    pub llm_agent_name: Option<String>,
    /// Tool name.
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
    pub llm_user_id: Option<String>,
    /// Internal employee user email.
    pub llm_user_email: Option<String>,
    /// Team / cost center.
    pub llm_team: Option<String>,
    /// Call classification (`"answer"`, `"agent"`, `"tool"`, `"embedding"`, `"retrieval"`, `"other"`, or `""`).
    pub llm_call_kind: String,
    /// Answer quality / failure issue tags (`["failed"]`, `["empty"]`, ...).
    pub llm_issues: Vec<String>,
    /// Post-scrub user message preview (max 300 chars).
    pub llm_user_message_preview: String,
    /// TTL retention expiration timestamp.
    pub retention_date: String,
}

/// Exact ClickHouse `ProfileItemV3` row (29 columns).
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
    pub trace_id: Option<String>,
    /// Linked span ID.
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
    pub period_type: Option<String>,
    /// Sampling period.
    pub period: Option<u64>,
    /// Attributes map.
    pub attributes: BTreeMap<String, String>,
    /// Sorted attribute keys.
    pub attribute_keys: Vec<String>,
    /// Membership entity keys.
    pub entity_keys: Vec<String>,
    /// 6 scalar entity key columns.
    #[serde(flatten)]
    pub scalar_entity_keys: ScalarEntityKeys,
    /// Number of samples in this profile.
    pub sample_count: u64,
    /// Original payload format.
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
    pub trace_id: Option<String>,
    /// Optional span ID.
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

/// Exact ClickHouse `ExceptionItemV3` row (32 columns).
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
    pub exception_type: Option<String>,
    /// Post-scrub stack trace text.
    pub stack_trace: Option<String>,
    /// Post-scrub exception message.
    pub message: Option<String>,
    /// Span status code if extracted from a span.
    pub span_status_code: Option<i32>,
    /// Whether the exception escaped the span scope.
    pub escaped: Option<bool>,
    /// Associated trace ID.
    pub trace_id: Option<String>,
    /// Associated span ID.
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
    pub span_name: Option<String>,
    /// Service release / version.
    pub release: Option<String>,
    /// Deployment environment.
    pub environment: Option<String>,
    /// Optional serialized parsed frames JSON.
    pub parsed_frames: Option<String>,
    /// Attributes map.
    pub attributes: BTreeMap<String, String>,
    /// Sorted attribute keys.
    pub attribute_keys: Vec<String>,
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

/// Formats Unix nanoseconds into ClickHouse `DateTime64(6)` UTC string (`YYYY-MM-DD HH:MM:SS.ffffff`).
pub fn format_ch_datetime64(unix_nano: u64, fallback: DateTime<Utc>) -> String {
    let dt = if unix_nano == 0 {
        fallback
    } else {
        let secs = i64::try_from(unix_nano / 1_000_000_000).unwrap_or(fallback.timestamp());
        let nanos = (unix_nano % 1_000_000_000) as u32;
        Utc.timestamp_opt(secs, nanos).single().unwrap_or(fallback)
    };
    dt.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

/// Formats a `DateTime<Utc>` into ClickHouse `DateTime` UTC string (`YYYY-MM-DD HH:MM:SS`).
pub fn format_ch_datetime(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// Computes ClickHouse `retentionDate` string (`now + retention_days`), at most the longest a
/// retention may be set to.
pub fn format_retention_date(now: DateTime<Utc>, retention_days: i64) -> String {
    format_ch_datetime(
        now + ChronoDuration::days(retention_days.clamp(
            1,
            crate::validation::TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS,
        )),
    )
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
/// An explicit positive `severity_number` always wins over `severity_text`; when
/// `severity_number <= 0`, `severity_text` is resolved through the full 35+ spelling +
/// numbered-step + Go `slog` table (`log_severity_number_from_text`).
pub fn normalize_severity_text(severity_text: &str, severity_number: i32) -> (String, i32) {
    let resolved_num = if severity_number > 0 {
        severity_number
    } else {
        log_severity_number_from_text(severity_text)
    };
    let canonical = canonical_severity_text_for_number(resolved_num);
    (canonical.to_string(), resolved_num)
}

fn insert_flattened_any_value(
    map: &mut BTreeMap<String, String>,
    key: String,
    value: &AnyValue,
    depth: usize,
) {
    const MAX_FLATTEN_DEPTH: usize = 8;
    if let AnyValue::KvList(entries) = value {
        // Keep GenAI structured message lists as JSON text so scrub rules & conversation readers reach them.
        let bare_key = key
            .strip_prefix("resource.")
            .or_else(|| key.strip_prefix("scope."))
            .unwrap_or(&key);
        if depth < MAX_FLATTEN_DEPTH
            && !entries.is_empty()
            && !crate::special_logs::is_genai_json_text_attribute(bare_key)
        {
            for child in entries {
                if child.key.is_empty() {
                    continue;
                }
                let child_key = format!("{key}.{}", child.key);
                insert_flattened_any_value(map, child_key, &child.value, depth + 1);
            }
            return;
        }
    }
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
    let mut map = BTreeMap::new();
    if let Some(res) = resource {
        for kv in &res.attributes {
            insert_flattened_any_value(&mut map, format!("resource.{}", kv.key), &kv.value, 0);
        }
    }
    if let Some(sc) = scope {
        if !sc.name.is_empty() {
            map.insert("scope.name".to_string(), sc.name.clone());
        }
        if !sc.version.is_empty() {
            map.insert("scope.version".to_string(), sc.version.clone());
        }
        for kv in &sc.attributes {
            insert_flattened_any_value(&mut map, format!("scope.{}", kv.key), &kv.value, 0);
        }
    }
    for kv in record_attrs {
        insert_flattened_any_value(&mut map, kv.key.clone(), &kv.value, 0);
    }
    map
}

fn merge_resource_stamps(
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
                Some(ex.trace_id.clone()),
                if ex.span_id.is_empty() {
                    None
                } else {
                    Some(ex.span_id.clone())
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
    let mut attributes = flatten_attributes(resource, scope, &rec.attributes);
    merge_resource_stamps(&mut attributes, &ctx.resource_stamps);
    if !rec.event_name.is_empty() {
        attributes
            .entry("event.name".to_string())
            .or_insert_with(|| rec.event_name.clone());
    }
    let attribute_keys: Vec<String> = attributes.keys().cloned().collect();
    let session_id = extract_session_id(&attributes);
    let ts_nano = if rec.time_unix_nano > 0 {
        rec.time_unix_nano
    } else if rec.observed_time_unix_nano > 0 {
        rec.observed_time_unix_nano
    } else {
        ctx.now.timestamp_nanos_opt().unwrap_or(0) as u64
    };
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
        attribute_keys,
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        trace_id: if rec.trace_id.is_empty() {
            None
        } else {
            Some(rec.trace_id.clone())
        },
        span_id: if rec.span_id.is_empty() {
            None
        } else {
            Some(rec.span_id.clone())
        },
        session_id,
        body: rec
            .body
            .as_ref()
            .map(crate::special_logs::log_body_to_stored_string),
        observed_time_unix_nano: if rec.observed_time_unix_nano > 0 {
            Some(rec.observed_time_unix_nano)
        } else {
            None
        },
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
    let mut attributes = flatten_attributes(resource, scope, &sp.attributes);
    merge_resource_stamps(&mut attributes, &ctx.resource_stamps);
    let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

    // Parse & strip OneUptime's W3C `tracestate` member (`oneuptime=sid:...;p:...`):
    // links backend spans to the browser replay session, blanks synthetic browser parent
    // span IDs so entry spans become root spans, and removes `oneuptime=...` from traceState
    // so the session ID lives ONLY in `sessionId` for GDPR erasure.
    let parsed_ts = crate::span_repair::parse_session_trace_state(&sp.trace_state);
    let mut session_id = extract_session_id(&attributes);
    if session_id.is_empty() {
        if let Some(ref st) = parsed_ts.session_trace_state {
            session_id = st.session_id.clone();
        }
    }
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
        Some(sp.parent_span_id.clone())
    };
    let is_root_span = effective_parent_span_id.is_none();
    let kind_str = span_kind_to_str(sp.kind);
    let is_entry_span = compute_is_entry_span(is_root_span, Some(kind_str));
    let duration_unix_nano = sp
        .end_time_unix_nano
        .saturating_sub(sp.start_time_unix_nano);

    let events: Vec<JsonValue> = sp
        .events
        .iter()
        .map(|ev| {
            let ev_attrs: JsonMap<String, JsonValue> = ev
                .attributes
                .iter()
                .map(|kv| (kv.key.clone(), kv.value.to_json_value()))
                .collect();
            serde_json::json!({
                "name": ev.name,
                "time": format_ch_datetime64(ev.time_unix_nano, ctx.now),
                "timeUnixNano": ev.time_unix_nano,
                "attributes": ev_attrs,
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
            let lk_attrs: JsonMap<String, JsonValue> = lk
                .attributes
                .iter()
                .map(|kv| (kv.key.clone(), kv.value.to_json_value()))
                .collect();
            serde_json::json!({
                "traceId": lk.trace_id,
                "spanId": lk.span_id,
                "attributes": lk_attrs,
            })
        })
        .collect();

    SpanItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at: format_ch_datetime(ctx.now),
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        start_time: format_ch_datetime64(sp.start_time_unix_nano, ctx.now),
        end_time: format_ch_datetime64(sp.end_time_unix_nano, ctx.now),
        start_time_unix_nano: sp.start_time_unix_nano,
        duration_unix_nano,
        end_time_unix_nano: sp.end_time_unix_nano,
        trace_id: sp.trace_id.clone(),
        span_id: sp.span_id.clone(),
        session_id,
        parent_span_id: effective_parent_span_id,
        trace_state: if parsed_ts.remaining_trace_state.is_empty() {
            None
        } else {
            Some(parsed_ts.remaining_trace_state)
        },
        attributes,
        attribute_keys,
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
        llm_user_message_preview: String::new(),
        retention_date: format_retention_date(ctx.now, ctx.retention_days),
    }
}

/// Converts all datapoints of an `OtlpMetric` into `MetricItemV3` rows, handling
/// `FLAG_NO_RECORDED_VALUE` stale markers cleanly across all 5 point types.
pub fn metric_to_rows(
    metric: &OtlpMetric,
    resource: Option<&OtlpResource>,
    scope: Option<&InstrumentationScope>,
    ctx: &RowMaterializeContext,
) -> Vec<MetricItemV3> {
    let mut rows = Vec::new();
    let retention_date = format_retention_date(ctx.now, ctx.retention_days);
    let created_at = format_ch_datetime(ctx.now);

    match &metric.data {
        OtlpMetricData::Empty => {}
        OtlpMetricData::Gauge(pts) => {
            for dp in pts {
                let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
                let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
                merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
                let attr_keys = attrs.keys().cloned().collect();
                let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
                rows.push(MetricItemV3 {
                    id: Uuid::now_v7().to_string(),
                    created_at: created_at.clone(),
                    project_id: ctx.project_id.clone(),
                    primary_entity_id: ctx.primary_entity_id.clone(),
                    primary_entity_type: Some(ctx.primary_entity_type.clone()),
                    name: metric.name.clone(),
                    aggregation_temporality: None,
                    metric_point_type: Some("Gauge".to_string()),
                    time: format_ch_datetime64(dp.time_unix_nano, ctx.now),
                    start_time: (dp.start_time_unix_nano > 0)
                        .then(|| format_ch_datetime64(dp.start_time_unix_nano, ctx.now)),
                    time_unix_nano: dp.time_unix_nano,
                    start_time_unix_nano: (dp.start_time_unix_nano > 0)
                        .then_some(dp.start_time_unix_nano),
                    attributes: attrs,
                    attribute_keys: attr_keys,
                    monitor_step_id: String::new(),
                    entity_keys: ctx.entity_keys.clone(),
                    scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                    is_monotonic: None,
                    count: None,
                    sum: None,
                    value: if stale {
                        None
                    } else {
                        dp.value.map(NumberValue::as_f64)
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
                });
            }
        }
        OtlpMetricData::Sum {
            data_points,
            aggregation_temporality,
            is_monotonic,
        } => {
            for dp in data_points {
                let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
                let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
                merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
                let attr_keys = attrs.keys().cloned().collect();
                let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
                rows.push(MetricItemV3 {
                    id: Uuid::now_v7().to_string(),
                    created_at: created_at.clone(),
                    project_id: ctx.project_id.clone(),
                    primary_entity_id: ctx.primary_entity_id.clone(),
                    primary_entity_type: Some(ctx.primary_entity_type.clone()),
                    name: metric.name.clone(),
                    aggregation_temporality: temporality_to_str(*aggregation_temporality),
                    metric_point_type: Some("Sum".to_string()),
                    time: format_ch_datetime64(dp.time_unix_nano, ctx.now),
                    start_time: (dp.start_time_unix_nano > 0)
                        .then(|| format_ch_datetime64(dp.start_time_unix_nano, ctx.now)),
                    time_unix_nano: dp.time_unix_nano,
                    start_time_unix_nano: (dp.start_time_unix_nano > 0)
                        .then_some(dp.start_time_unix_nano),
                    attributes: attrs,
                    attribute_keys: attr_keys,
                    monitor_step_id: String::new(),
                    entity_keys: ctx.entity_keys.clone(),
                    scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                    is_monotonic: Some(*is_monotonic),
                    count: None,
                    sum: None,
                    value: if stale {
                        None
                    } else {
                        dp.value.map(NumberValue::as_f64)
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
                });
            }
        }
        OtlpMetricData::Histogram {
            data_points,
            aggregation_temporality,
        } => {
            for dp in data_points {
                let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
                let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
                merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
                let attr_keys = attrs.keys().cloned().collect();
                let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
                rows.push(MetricItemV3 {
                    id: Uuid::now_v7().to_string(),
                    created_at: created_at.clone(),
                    project_id: ctx.project_id.clone(),
                    primary_entity_id: ctx.primary_entity_id.clone(),
                    primary_entity_type: Some(ctx.primary_entity_type.clone()),
                    name: metric.name.clone(),
                    aggregation_temporality: temporality_to_str(*aggregation_temporality),
                    metric_point_type: Some("Histogram".to_string()),
                    time: format_ch_datetime64(dp.time_unix_nano, ctx.now),
                    start_time: (dp.start_time_unix_nano > 0)
                        .then(|| format_ch_datetime64(dp.start_time_unix_nano, ctx.now)),
                    time_unix_nano: dp.time_unix_nano,
                    start_time_unix_nano: (dp.start_time_unix_nano > 0)
                        .then_some(dp.start_time_unix_nano),
                    attributes: attrs,
                    attribute_keys: attr_keys,
                    monitor_step_id: String::new(),
                    entity_keys: ctx.entity_keys.clone(),
                    scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                    is_monotonic: None,
                    count: if stale { None } else { Some(dp.count) },
                    sum: if stale { None } else { dp.sum },
                    value: if stale { None } else { dp.sum },
                    min: if stale { None } else { dp.min },
                    max: if stale { None } else { dp.max },
                    bucket_counts: if stale {
                        Vec::new()
                    } else {
                        dp.bucket_counts.clone()
                    },
                    explicit_bounds: dp.explicit_bounds.clone(),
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
                });
            }
        }
        OtlpMetricData::ExponentialHistogram {
            data_points,
            aggregation_temporality,
        } => {
            for dp in data_points {
                let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
                let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
                merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
                let attr_keys = attrs.keys().cloned().collect();
                let (trace_id, span_id) = extract_exemplar_ids(&dp.exemplars);
                rows.push(MetricItemV3 {
                    id: Uuid::now_v7().to_string(),
                    created_at: created_at.clone(),
                    project_id: ctx.project_id.clone(),
                    primary_entity_id: ctx.primary_entity_id.clone(),
                    primary_entity_type: Some(ctx.primary_entity_type.clone()),
                    name: metric.name.clone(),
                    aggregation_temporality: temporality_to_str(*aggregation_temporality),
                    metric_point_type: Some("ExponentialHistogram".to_string()),
                    time: format_ch_datetime64(dp.time_unix_nano, ctx.now),
                    start_time: (dp.start_time_unix_nano > 0)
                        .then(|| format_ch_datetime64(dp.start_time_unix_nano, ctx.now)),
                    time_unix_nano: dp.time_unix_nano,
                    start_time_unix_nano: (dp.start_time_unix_nano > 0)
                        .then_some(dp.start_time_unix_nano),
                    attributes: attrs,
                    attribute_keys: attr_keys,
                    monitor_step_id: String::new(),
                    entity_keys: ctx.entity_keys.clone(),
                    scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                    is_monotonic: None,
                    count: if stale { None } else { Some(dp.count) },
                    sum: if stale { None } else { dp.sum },
                    value: if stale { None } else { dp.sum },
                    min: if stale { None } else { dp.min },
                    max: if stale { None } else { dp.max },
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
                });
            }
        }
        OtlpMetricData::Summary(pts) => {
            for dp in pts {
                let stale = (dp.flags & FLAG_NO_RECORDED_VALUE) != 0;
                let mut attrs = flatten_attributes(resource, scope, &dp.attributes);
                merge_resource_stamps(&mut attrs, &ctx.resource_stamps);
                let attr_keys = attrs.keys().cloned().collect();
                let quantiles: Vec<f64> = dp.quantile_values.iter().map(|q| q.quantile).collect();
                let values: Vec<f64> = if stale {
                    Vec::new()
                } else {
                    dp.quantile_values.iter().map(|q| q.value).collect()
                };
                rows.push(MetricItemV3 {
                    id: Uuid::now_v7().to_string(),
                    created_at: created_at.clone(),
                    project_id: ctx.project_id.clone(),
                    primary_entity_id: ctx.primary_entity_id.clone(),
                    primary_entity_type: Some(ctx.primary_entity_type.clone()),
                    name: metric.name.clone(),
                    aggregation_temporality: None,
                    metric_point_type: Some("Summary".to_string()),
                    time: format_ch_datetime64(dp.time_unix_nano, ctx.now),
                    start_time: (dp.start_time_unix_nano > 0)
                        .then(|| format_ch_datetime64(dp.start_time_unix_nano, ctx.now)),
                    time_unix_nano: dp.time_unix_nano,
                    start_time_unix_nano: (dp.start_time_unix_nano > 0)
                        .then_some(dp.start_time_unix_nano),
                    attributes: attrs,
                    attribute_keys: attr_keys,
                    monitor_step_id: String::new(),
                    entity_keys: ctx.entity_keys.clone(),
                    scalar_entity_keys: ctx.scalar_entity_keys.clone(),
                    is_monotonic: None,
                    count: if stale { None } else { Some(dp.count) },
                    sum: if stale { None } else { Some(dp.sum) },
                    value: if stale { None } else { Some(dp.sum) },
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
                    retention_date: retention_date.clone(),
                });
            }
        }
    }

    rows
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
    let attribute_keys: Vec<String> = attributes.keys().cloned().collect();

    let profile_type = prof
        .sample_type
        .as_ref()
        .map(|vt| str_at(vt.type_strindex))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cpu".to_string());
    let unit = prof
        .sample_type
        .as_ref()
        .map(|vt| str_at(vt.unit_strindex))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "nanoseconds".to_string());
    let period_type = prof
        .period_type
        .as_ref()
        .map(|vt| str_at(vt.type_strindex))
        .filter(|s| !s.is_empty());

    let profile_id = if prof.profile_id.is_empty() {
        Uuid::now_v7().simple().to_string()
    } else {
        prof.profile_id.clone()
    };

    let start_nano = if prof.time_unix_nano > 0 {
        prof.time_unix_nano
    } else {
        ctx.now.timestamp_nanos_opt().unwrap_or(0) as u64
    };
    let end_nano = start_nano.saturating_add(prof.duration_nano);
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
                if let Some(loc) = usize::try_from(loc_idx)
                    .ok()
                    .and_then(|i| dict.location_table.get(i))
                {
                    if loc.lines.is_empty() && loc.address > 0 {
                        stacktrace.push(format!("0x{:x}", loc.address));
                        frame_types.push("native".to_string());
                    }
                    for line in &loc.lines {
                        let func_name = usize::try_from(line.function_index)
                            .ok()
                            .and_then(|fi| dict.function_table.get(fi))
                            .map(|f| {
                                let name = str_at(f.name_strindex);
                                let file = str_at(f.filename_strindex);
                                if file.is_empty() {
                                    name
                                } else {
                                    format!("{name}@{file}:{}", line.line)
                                }
                            })
                            .unwrap_or_else(|| format!("0x{:x}", loc.address));
                        stacktrace.push(func_name);
                        frame_types.push("native".to_string());
                    }
                }
            }
        }

        let joined = stacktrace.join("\n");
        let stacktrace_hash = hex::encode(Sha256::digest(joined.as_bytes()));
        if seen_stacks.insert(stacktrace_hash.clone()) {
            stack_rows.push(ProfileStackV1 {
                project_id: ctx.project_id.clone(),
                stacktrace_hash: stacktrace_hash.clone(),
                stacktrace: stacktrace.clone(),
                retention_date: retention_date.clone(),
            });
        }

        let (trace_id, span_id) = usize::try_from(sample.link_index)
            .ok()
            .filter(|&i| i > 0)
            .and_then(|i| dict.link_table.get(i))
            .map(|l| {
                (
                    (!l.trace_id.is_empty()).then(|| l.trace_id.clone()),
                    (!l.span_id.is_empty()).then(|| l.span_id.clone()),
                )
            })
            .unwrap_or((None, None));
        if first_trace_id.is_none() && trace_id.is_some() {
            first_trace_id = trace_id.clone();
            first_span_id = span_id.clone();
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

        let sample_ts = sample
            .timestamps_unix_nano
            .first()
            .copied()
            .filter(|&t| t > 0)
            .unwrap_or(start_nano);
        let value = sample
            .values
            .first()
            .copied()
            .map(|v| v.max(0) as u64)
            .unwrap_or(0);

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

    let profile_row = ProfileItemV3 {
        id: Uuid::now_v7().to_string(),
        created_at,
        project_id: ctx.project_id.clone(),
        primary_entity_id: ctx.primary_entity_id.clone(),
        primary_entity_type: Some(ctx.primary_entity_type.clone()),
        profile_id,
        trace_id: first_trace_id,
        span_id: first_span_id,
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
        attribute_keys,
        entity_keys: ctx.entity_keys.clone(),
        scalar_entity_keys: ctx.scalar_entity_keys.clone(),
        sample_count: sample_rows.len() as u64,
        original_payload_format: (!prof.original_payload_format.is_empty())
            .then(|| prof.original_payload_format.clone()),
        retention_date,
    };

    (profile_row, sample_rows, stack_rows)
}
