//! Problems in a service's metrics worth telling someone about (Node's
//! `Utils/Metrics/MetricInsight`): the gates the Metrics product's detector files its insights by
//! ([`super::metrics`]), what each finding is called, how severe it is and the evidence a person
//! reads on it. Four kinds:
//!
//! - High cardinality (`MetricHighCardinality`), in one of two shapes - `Attribute`: one of the
//!   project's busiest metrics, in a service, has an attribute its code sets that took 1,000 or
//!   more values in the hour (ids, full URLs, timestamps); `Name`: 50 or more of a service's
//!   metric names sent in the hour are one name once the ids in them are collapsed.
//! - Wrong histogram buckets (`MetricHistogramBuckets`): one of the busiest metrics is a histogram
//!   that recorded 1,000 or more values, 90% or more of them in its smallest bucket or above its
//!   largest one - or it has no buckets at all.
//! - Missing metrics (`MetricMissingMetrics`): a service that sent 1,000 or more spans in the
//!   hour but has never sent a metric.
//! - Missing request metrics (`MetricMissingRequestMetrics`): a service that sent 1,000 or more
//!   spans in the hour, and metrics too, but has never sent a request metric for what its entry
//!   spans serve.
//!
//! Each look reads the hour that ended last, on the clock, which the metrics' hourly rollup
//! holds whole. An attribute's values are never kept: only its key, how many values it took and
//! what they look like. Pure.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use serde_json::{json, Map, Value};

use super::exception_text::{format_count, join_lines, line, plain};
use super::{SEVERITY_HIGH, SEVERITY_LOW, SEVERITY_MEDIUM};

/// The window each look reads: one whole hour, as the hourly rollup holds it.
pub const METRIC_INSIGHT_WINDOW_MINUTES: i64 = 60;
/// How many of the hour's busiest metrics a look reads closely, and the fewest data points one
/// needs in the hour to be read at all.
pub const METRIC_INSIGHT_METRICS_READ: usize = 10;
pub const METRIC_INSIGHT_MIN_DATA_POINTS: f64 = 1000.0;
/// High cardinality by an attribute: the fewest values one attribute must take in the hour.
pub const METRIC_INSIGHT_MIN_ATTRIBUTE_VALUES: f64 = 1000.0;
/// High cardinality by the names: the fewest names one pattern must cover.
pub const METRIC_INSIGHT_MIN_NAME_VARIANTS: f64 = 50.0;
/// Wrong histogram buckets: the fewest values, and the share in one bucket.
pub const METRIC_INSIGHT_MIN_HISTOGRAM_VALUES: f64 = 1000.0;
pub const METRIC_INSIGHT_MIN_BUCKET_SHARE: f64 = 90.0;
/// Missing metrics: the fewest spans a service must send in the hour, and the services found on
/// each look.
pub const METRIC_INSIGHT_MIN_SERVICE_SPANS: f64 = 1000.0;
pub const METRIC_INSIGHT_MAX_MISSING_METRICS_SERVICES: usize = 3;
/// Missing request metrics: the services found on each look, how many entry spans of a service
/// are read to tell what it serves, the fewest of them one kind of request needs in that sample,
/// and how many services' entry spans a look reads at most.
pub const METRIC_INSIGHT_MAX_MISSING_REQUEST_METRICS_SERVICES: usize = 3;
pub const METRIC_INSIGHT_SERVED_SPAN_SAMPLE_SIZE: u32 = 1000;
pub const METRIC_INSIGHT_MIN_SERVED_SPANS: f64 = 100.0;
pub const METRIC_INSIGHT_MAX_SERVED_SPAN_READS: usize = 6;
/// The busy services the metric catalog is asked about on each look, the busiest first.
pub const METRIC_INSIGHT_MAX_CATALOG_READS: usize = 20;
/// The metrics a missing-request-metrics finding names of the ones it sent.
pub const METRIC_INSIGHT_SENT_METRIC_NAMES: usize = 3;
/// The findings kept of each service on each look.
pub const METRIC_INSIGHT_MAX_FINDINGS_PER_SERVICE: usize = 2;
/// The name patterns a look reads, the most names first.
pub const METRIC_INSIGHT_MAX_NAME_PATTERNS: usize = 20;
/// The busiest operations a missing-metrics finding names.
pub const METRIC_INSIGHT_TOP_OPERATIONS: usize = 5;
/// The other high-cardinality attributes of a metric its finding names.
pub const METRIC_INSIGHT_MAX_OTHER_ATTRIBUTES: usize = 3;
/// How many of an attribute's values are read to tell what they look like, and the longest
/// value read.
pub const METRIC_INSIGHT_VALUE_SAMPLE_SIZE: usize = 100;
pub const METRIC_INSIGHT_MAX_VALUE_LENGTH: usize = 200;
/// A finding this large is High; the rest Medium (missing metrics: Low).
pub const METRIC_INSIGHT_HIGH_ATTRIBUTE_VALUES: f64 = 10_000.0;
pub const METRIC_INSIGHT_HIGH_NAME_VARIANTS: f64 = 500.0;
/// The attributes a service's code does not set on its data points.
pub const METRIC_INSIGHT_IGNORED_ATTRIBUTE_PREFIXES: [&str; 3] =
    ["resource.", "scope.", "oneuptime."];
/// The attribute an SDK puts on the one series it folds new series into past its limit.
pub const OTEL_METRIC_OVERFLOW_ATTRIBUTE: &str = "otel.metric.overflow";
/// The SDKs' default explicit bucket bounds - made for milliseconds - and the ones the semantic
/// conventions recommend for a duration in seconds.
pub const OTEL_DEFAULT_HISTOGRAM_BOUNDS: [f64; 15] = [
    0.0, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1000.0, 2500.0, 5000.0, 7500.0,
    10_000.0,
];
pub const OTEL_SECONDS_HISTOGRAM_BOUNDS: [&str; 14] = [
    "0.005", "0.01", "0.025", "0.05", "0.075", "0.1", "0.25", "0.5", "0.75", "1", "2.5", "5",
    "7.5", "10",
];
/// The parts of a metric name that are ids, as JavaScript and ClickHouse read them.
pub const METRIC_NAME_ID_PATTERN: &str =
    "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|[0-9a-f]{16,}|[0-9]{2,}";
pub const METRIC_NAME_ID_PLACEHOLDER: &str = "{id}";
/// What each kind's fingerprint starts with.
pub const METRIC_HIGH_CARDINALITY_FINGERPRINT_PREFIX: &str = "metric-high-cardinality";
pub const METRIC_HISTOGRAM_BUCKETS_FINGERPRINT_PREFIX: &str = "metric-histogram-buckets";
pub const METRIC_MISSING_METRICS_FINGERPRINT_PREFIX: &str = "metric-missing-metrics";
pub const METRIC_MISSING_REQUEST_METRICS_FINGERPRINT_PREFIX: &str =
    "metric-missing-request-metrics";
/// The share of a sample one value shape must hold to say the values look like it.
pub const METRIC_INSIGHT_DOMINANT_SHAPE_SHARE: f64 = 0.6;
/// The span metrics' namespace a collector records them under (`SPAN_METRICS_NAMESPACE`).
const SPAN_METRICS_NAMESPACE: &str = "traces.span.metrics";

/// What a finding is (`MetricInsightKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricInsightKind {
    HighCardinality,
    HistogramBuckets,
    MissingMetrics,
    MissingRequestMetrics,
}

impl MetricInsightKind {
    /// As the evidence keeps it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HighCardinality => "HighCardinality",
            Self::HistogramBuckets => "HistogramBuckets",
            Self::MissingMetrics => "MissingMetrics",
            Self::MissingRequestMetrics => "MissingRequestMetrics",
        }
    }

    /// The kind the evidence names (`isMetricInsightKind`).
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::HighCardinality,
            Self::HistogramBuckets,
            Self::MissingMetrics,
            Self::MissingRequestMetrics,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == text)
    }

    /// The insight type it is filed as (`METRIC_INSIGHT_TYPE_BY_KIND`).
    pub const fn insight_type(self) -> &'static str {
        match self {
            Self::HighCardinality => super::METRIC_HIGH_CARDINALITY,
            Self::HistogramBuckets => super::METRIC_HISTOGRAM_BUCKETS,
            Self::MissingMetrics => super::METRIC_MISSING_METRICS,
            Self::MissingRequestMetrics => super::METRIC_MISSING_REQUEST_METRICS,
        }
    }
}

/// What a service's requests are, as its entry spans say (`MetricServedProtocol`), in the order a
/// finding names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricServedProtocol {
    Http,
    Rpc,
    Messaging,
}

/// Every protocol, in order (`METRIC_INSIGHT_SERVED_PROTOCOLS`).
pub const METRIC_INSIGHT_SERVED_PROTOCOLS: [MetricServedProtocol; 3] = [
    MetricServedProtocol::Http,
    MetricServedProtocol::Rpc,
    MetricServedProtocol::Messaging,
];

impl MetricServedProtocol {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "Http",
            Self::Rpc => "Rpc",
            Self::Messaging => "Messaging",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        METRIC_INSIGHT_SERVED_PROTOCOLS
            .into_iter()
            .find(|protocol| protocol.as_str() == text)
    }

    /// The entry span's kind and the attributes that say it is one (`METRIC_INSIGHT_SERVED_SPANS`).
    pub const fn served_span(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Http => ("SPAN_KIND_SERVER", &["http.request.method", "http.method"]),
            Self::Rpc => ("SPAN_KIND_SERVER", &["rpc.system.name", "rpc.system"]),
            Self::Messaging => ("SPAN_KIND_CONSUMER", &["messaging.system"]),
        }
    }

    /// The request metric to add (`METRIC_INSIGHT_REQUEST_METRIC_BY_PROTOCOL`).
    pub const fn request_metric(self) -> &'static str {
        match self {
            Self::Http => "http.server.request.duration",
            Self::Rpc => "rpc.server.call.duration",
            Self::Messaging => "messaging.process.duration",
        }
    }

    /// The attributes it is recorded with (`METRIC_INSIGHT_REQUEST_METRIC_ATTRIBUTES`).
    pub const fn request_metric_attributes(self) -> [&'static str; 3] {
        match self {
            Self::Http => [
                "http.request.method",
                "http.route",
                "http.response.status_code",
            ],
            Self::Rpc => ["rpc.system.name", "rpc.method", "rpc.response.status_code"],
            Self::Messaging => [
                "messaging.system",
                "messaging.destination.name",
                "messaging.operation.name",
            ],
        }
    }

    /// What its requests are called (`SERVED_PROTOCOL_PHRASES`).
    const fn phrase(self) -> &'static str {
        match self {
            Self::Http => "HTTP requests",
            Self::Rpc => "RPC calls",
            Self::Messaging => "messages",
        }
    }
}

/// The names a request metric goes by, as lower-case prefixes
/// (`METRIC_INSIGHT_REQUEST_METRIC_PREFIXES`).
pub fn request_metric_prefixes() -> Vec<String> {
    let mut prefixes: Vec<String> = [
        "http.server.",
        "http_server_",
        "http.request",
        "http_request",
        "rpc.server.",
        "rpc_server_",
        "grpc.server.",
        "grpc_server_",
        "messaging.process.",
        "messaging_process_",
        "messaging.receive.",
        "messaging_receive_",
        "messaging.client.consumed.",
        "messaging_client_consumed_",
        "messaging.client.operation.",
        "messaging_client_operation_",
    ]
    .iter()
    .map(|prefix| (*prefix).to_string())
    .collect();
    prefixes.push(format!("{SPAN_METRICS_NAMESPACE}."));
    prefixes.push(format!("{}_", SPAN_METRICS_NAMESPACE.replace('.', "_")));
    prefixes.push("traces.spanmetrics.".to_string());
    prefixes.push("traces_spanmetrics_".to_string());
    prefixes
}

/// `isRequestMetricName`: whether a metric's name is one a request metric goes by.
pub fn is_request_metric_name(name: &str) -> bool {
    let lowered = name.trim().to_lowercase();
    !lowered.is_empty()
        && request_metric_prefixes()
            .iter()
            .any(|prefix| lowered.starts_with(prefix.as_str()))
}

/// What carries a high-cardinality metric's values (`MetricCardinalityShape`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricCardinalityShape {
    Attribute,
    Name,
}

impl MetricCardinalityShape {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Attribute => "Attribute",
            Self::Name => "Name",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "Attribute" => Some(Self::Attribute),
            "Name" => Some(Self::Name),
            _ => None,
        }
    }
}

/// Where a histogram's values fall that its buckets cannot tell apart (`MetricBucketProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricBucketProblem {
    BelowSmallestBucket,
    AboveLargestBucket,
    NoBuckets,
}

impl MetricBucketProblem {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BelowSmallestBucket => "BelowSmallestBucket",
            Self::AboveLargestBucket => "AboveLargestBucket",
            Self::NoBuckets => "NoBuckets",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::BelowSmallestBucket,
            Self::AboveLargestBucket,
            Self::NoBuckets,
        ]
        .into_iter()
        .find(|problem| problem.as_str() == text)
    }
}

/// What an attribute's values look like (`MetricValueShape`), in Node's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetricValueShape {
    Number,
    Uuid,
    HexId,
    UrlWithIds,
    Email,
    Timestamp,
    Text,
    Mixed,
}

const METRIC_VALUE_SHAPES: [MetricValueShape; 8] = [
    MetricValueShape::Number,
    MetricValueShape::Uuid,
    MetricValueShape::HexId,
    MetricValueShape::UrlWithIds,
    MetricValueShape::Email,
    MetricValueShape::Timestamp,
    MetricValueShape::Text,
    MetricValueShape::Mixed,
];

impl MetricValueShape {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Number => "Number",
            Self::Uuid => "Uuid",
            Self::HexId => "HexId",
            Self::UrlWithIds => "UrlWithIds",
            Self::Email => "Email",
            Self::Timestamp => "Timestamp",
            Self::Text => "Text",
            Self::Mixed => "Mixed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        METRIC_VALUE_SHAPES
            .into_iter()
            .find(|shape| shape.as_str() == text)
    }
}

fn read_id(id: &str) -> String {
    id.trim().to_lowercase()
}

/// The hour a look reads (`MetricInsightWindow`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetricInsightWindow {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

impl MetricInsightWindow {
    pub fn start_iso(&self) -> String {
        self.start.to_rfc3339_opts(SecondsFormat::Millis, true)
    }

    pub fn end_iso(&self) -> String {
        self.end.to_rfc3339_opts(SecondsFormat::Millis, true)
    }
}

/// `getMetricInsightWindow`: the whole clock hour before the one `now` is in (UTC).
pub fn metric_insight_window(now: DateTime<Utc>) -> MetricInsightWindow {
    let hour_ms = 60 * 60 * 1000;
    let end_ms = now.timestamp_millis().div_euclid(hour_ms) * hour_ms;
    let end = Utc.timestamp_millis_opt(end_ms).single().unwrap_or(now);
    MetricInsightWindow {
        start: end - ChronoDuration::minutes(METRIC_INSIGHT_WINDOW_MINUTES),
        end,
    }
}

/// `isCodeSetMetricAttribute`: an attribute a service's code sets on its data points.
pub fn is_code_set_metric_attribute(key: &str) -> bool {
    let lowered = key.trim().to_lowercase();
    !lowered.is_empty()
        && lowered != OTEL_METRIC_OVERFLOW_ATTRIBUTE
        && !METRIC_INSIGHT_IGNORED_ATTRIBUTE_PREFIXES
            .iter()
            .any(|prefix| lowered.starts_with(prefix))
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// The id at `start` of a lower-cased name, as `METRIC_NAME_ID_PATTERN` matches it leftmost-first:
/// its byte length.
fn name_id_at(bytes: &[u8], start: usize) -> Option<usize> {
    // A UUID: 8-4-4-4-12 lower-case hex.
    let groups = [8, 4, 4, 4, 12];
    let mut index = start;
    let mut is_uuid = true;
    for (position, length) in groups.iter().enumerate() {
        if position > 0 {
            if bytes.get(index) != Some(&b'-') {
                is_uuid = false;
                break;
            }
            index += 1;
        }
        for _ in 0..*length {
            if !bytes.get(index).is_some_and(|byte| is_lower_hex(*byte)) {
                is_uuid = false;
                break;
            }
            index += 1;
        }
        if !is_uuid {
            break;
        }
    }
    if is_uuid {
        return Some(index - start);
    }
    // A run of 16 or more hex characters.
    let hex = bytes[start..]
        .iter()
        .take_while(|byte| is_lower_hex(**byte))
        .count();
    if hex >= 16 {
        return Some(hex);
    }
    // A number of two digits or more.
    let digits = bytes[start..]
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    (digits >= 2).then_some(digits)
}

/// `getMetricNamePattern`: a metric name with its ids collapsed ("job.8812.duration" is
/// "job.{id}.duration").
pub fn metric_name_pattern(name: &str) -> String {
    let lowered = name.trim().to_lowercase();
    let bytes = lowered.as_bytes();
    let mut out = String::with_capacity(lowered.len());
    let mut index = 0;
    while index < bytes.len() {
        if let Some(length) = name_id_at(bytes, index) {
            out.push_str(METRIC_NAME_ID_PLACEHOLDER);
            index += length;
            continue;
        }
        let character = lowered[index..].chars().next().unwrap_or(' ');
        out.push(character);
        index += character.len_utf8();
    }
    out
}

/// `hasMetricNameId`: whether a name pattern collapsed an id.
pub fn has_metric_name_id(pattern: &str) -> bool {
    pattern.contains(METRIC_NAME_ID_PLACEHOLDER)
}

/// Whether a value holds an id anywhere, case aside (`VALUE_ID_REGEX`).
fn holds_id(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    let bytes = lowered.as_bytes();
    (0..bytes.len()).any(|index| name_id_at(bytes, index).is_some())
}

fn is_number_value(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = match digits.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (digits, None),
    };
    !whole.is_empty()
        && whole.bytes().all(|byte| byte.is_ascii_digit())
        && fraction.is_none_or(|fraction| {
            !fraction.is_empty() && fraction.bytes().all(|byte| byte.is_ascii_digit())
        })
}

fn is_uuid_value(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    lowered.len() == 36 && name_id_at(lowered.as_bytes(), 0) == Some(36)
}

fn is_hex_value(value: &str) -> bool {
    value.len() >= 16 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn is_timestamp_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    let digit = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);
    bytes.len() >= 16
        && (0..4).all(digit)
        && bytes[4] == b'-'
        && (5..7).all(digit)
        && bytes[7] == b'-'
        && (8..10).all(digit)
        && (bytes[10] == b'T' || bytes[10] == b' ')
        && (11..13).all(digit)
        && bytes[13] == b':'
        && (14..16).all(digit)
}

/// `getMetricValueShape`: what one value looks like, cut before it is read.
pub fn metric_value_shape(raw_value: &str) -> MetricValueShape {
    let trimmed = raw_value.trim();
    let value = super::exception_text::slice_utf16(trimmed, METRIC_INSIGHT_MAX_VALUE_LENGTH);
    if is_number_value(value) {
        return MetricValueShape::Number;
    }
    if is_uuid_value(value) {
        return MetricValueShape::Uuid;
    }
    if is_hex_value(value) {
        return MetricValueShape::HexId;
    }
    if is_timestamp_value(value) {
        return MetricValueShape::Timestamp;
    }
    if let (Some(at), Some(last)) = (value.find('@'), value.rfind('@')) {
        let dot_after = value[at..].find('.').map(|dot| dot + at);
        if at > 0
            && at == last
            && dot_after.is_some_and(|dot| dot > at + 1)
            && !value.chars().any(char::is_whitespace)
        {
            return MetricValueShape::Email;
        }
    }
    if (value.starts_with('/') || value.contains("://")) && holds_id(value) {
        return MetricValueShape::UrlWithIds;
    }
    MetricValueShape::Text
}

/// `getDominantMetricValueShape`: the shape 60% or more of a sample of values have, else Mixed.
pub fn dominant_metric_value_shape(values: &[String]) -> MetricValueShape {
    let mut counts: HashMap<MetricValueShape, usize> = HashMap::new();
    let mut read = 0;
    for value in values.iter().take(METRIC_INSIGHT_VALUE_SAMPLE_SIZE) {
        if value.trim().is_empty() {
            continue;
        }
        *counts.entry(metric_value_shape(value)).or_insert(0) += 1;
        read += 1;
    }
    if read == 0 {
        return MetricValueShape::Mixed;
    }
    let (mut best, mut best_count) = (MetricValueShape::Mixed, 0);
    for shape in METRIC_VALUE_SHAPES {
        let count = counts.get(&shape).copied().unwrap_or(0);
        if count > best_count {
            best = shape;
            best_count = count;
        }
    }
    if best_count as f64 / read as f64 >= METRIC_INSIGHT_DOMINANT_SHAPE_SHARE {
        best
    } else {
        MetricValueShape::Mixed
    }
}

/// Stage one: a metric of the hour, by what it was sent for (`MetricVolumeReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricVolumeReading {
    pub metric_name: String,
    /// The primary entity it was sent for: a service's id, or another's.
    pub service_id: String,
    pub data_point_count: f64,
}

/// `pickMetricsToRead`: the project's own services' busiest metrics of the hour, with enough data
/// points, busiest first.
pub fn pick_metrics_to_read(
    readings: &[MetricVolumeReading],
    service_ids: &HashSet<String>,
    excluded_service_ids: &HashSet<String>,
) -> Vec<MetricVolumeReading> {
    let mut kept: Vec<MetricVolumeReading> = readings
        .iter()
        .filter(|reading| {
            let service_id = read_id(&reading.service_id);
            !reading.metric_name.trim().is_empty()
                && service_ids.contains(&service_id)
                && !excluded_service_ids.contains(&service_id)
                && reading.data_point_count.is_finite()
                && reading.data_point_count >= METRIC_INSIGHT_MIN_DATA_POINTS
        })
        .map(|reading| MetricVolumeReading {
            service_id: read_id(&reading.service_id),
            ..reading.clone()
        })
        .collect();
    kept.sort_by(|a, b| {
        b.data_point_count
            .total_cmp(&a.data_point_count)
            .then_with(|| a.metric_name.cmp(&b.metric_name))
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    kept.truncate(METRIC_INSIGHT_METRICS_READ);
    kept
}

/// A service's metric names of the hour that share one pattern (`MetricNamePatternReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricNamePatternReading {
    pub service_id: String,
    pub name_pattern: String,
    pub name_count: f64,
    pub data_point_count: f64,
}

/// `pickExplodedNamePatterns`: the project's own services' name patterns with an id collapsed
/// in them and enough names, the most names first.
pub fn pick_exploded_name_patterns(
    readings: &[MetricNamePatternReading],
    service_ids: &HashSet<String>,
    excluded_service_ids: &HashSet<String>,
) -> Vec<MetricNamePatternReading> {
    let mut kept: Vec<MetricNamePatternReading> = readings
        .iter()
        .filter(|reading| {
            let service_id = read_id(&reading.service_id);
            service_ids.contains(&service_id)
                && !excluded_service_ids.contains(&service_id)
                && has_metric_name_id(&reading.name_pattern)
                && reading.name_count.is_finite()
                && reading.name_count >= METRIC_INSIGHT_MIN_NAME_VARIANTS
        })
        .map(|reading| MetricNamePatternReading {
            service_id: read_id(&reading.service_id),
            ..reading.clone()
        })
        .collect();
    kept.sort_by(|a, b| {
        b.name_count
            .total_cmp(&a.name_count)
            .then_with(|| a.name_pattern.cmp(&b.name_pattern))
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    kept.truncate(METRIC_INSIGHT_MAX_NAME_PATTERNS);
    kept
}

/// One attribute of a metric read closely (`MetricAttributeReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricAttributeReading {
    pub key: String,
    pub value_count: f64,
    /// A sample of its values, read only to tell what they look like.
    pub sample_values: Vec<String>,
}

/// An attribute as the evidence keeps it (`MetricInsightAttributeEvidence`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricAttributeEvidence {
    pub key: String,
    pub value_count: f64,
}

impl MetricAttributeEvidence {
    fn to_json(&self) -> Value {
        json!({ "key": self.key, "valueCount": number(self.value_count) })
    }

    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            key: value.get("key")?.as_str()?.to_string(),
            value_count: value
                .get("valueCount")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
        })
    }
}

/// What makes a metric high cardinality (`MetricHighCardinalityReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricHighCardinalityReading {
    pub attribute: MetricAttributeEvidence,
    pub value_shape: MetricValueShape,
    pub other_attributes: Vec<MetricAttributeEvidence>,
}

/// `readHighCardinalityAttributes`: the attribute its code sets that took the most values past
/// the gate, and the others past it too; none when none is.
pub fn read_high_cardinality_attributes(
    readings: &[MetricAttributeReading],
) -> Option<MetricHighCardinalityReading> {
    let mut past: Vec<&MetricAttributeReading> = readings
        .iter()
        .filter(|reading| {
            is_code_set_metric_attribute(&reading.key)
                && reading.value_count.is_finite()
                && reading.value_count >= METRIC_INSIGHT_MIN_ATTRIBUTE_VALUES
        })
        .collect();
    past.sort_by(|a, b| {
        b.value_count
            .total_cmp(&a.value_count)
            .then_with(|| a.key.cmp(&b.key))
    });
    let worst = past.first()?;
    Some(MetricHighCardinalityReading {
        attribute: MetricAttributeEvidence {
            key: worst.key.clone(),
            value_count: worst.value_count,
        },
        value_shape: dominant_metric_value_shape(&worst.sample_values),
        other_attributes: past
            .iter()
            .skip(1)
            .take(METRIC_INSIGHT_MAX_OTHER_ATTRIBUTES)
            .map(|reading| MetricAttributeEvidence {
                key: reading.key.clone(),
                value_count: reading.value_count,
            })
            .collect(),
    })
}

/// One metric's data points of one kind over the hour (`MetricShapeReading`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricShapeReading {
    /// "Gauge", "Sum", "Histogram", "ExponentialHistogram" or "Summary".
    pub point_type: String,
    /// "Delta" or "Cumulative" (or empty).
    pub temporality: String,
    pub bounds: Vec<f64>,
    pub bucket_counts: Vec<f64>,
    /// The points' counts summed, and the largest one.
    pub count_sum: f64,
    pub count_max: f64,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub data_point_count: f64,
    /// Points carrying `otel.metric.overflow`.
    pub overflow_data_point_count: f64,
}

/// `getHistogramValueCount`: a delta point counts what was recorded since the one before it, so
/// their sum; a cumulative point everything since its series started, so the largest of them.
pub fn histogram_value_count(reading: &MetricShapeReading) -> f64 {
    let count = if reading.temporality == "Delta" {
        reading.count_sum
    } else {
        reading.count_max
    };
    if count.is_finite() && count > 0.0 {
        count
    } else {
        0.0
    }
}

/// A histogram's buckets that cannot tell its values apart (`MetricHistogramBucketsReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricHistogramBucketsReading {
    pub problem: MetricBucketProblem,
    /// 0-100.
    pub share: f64,
    pub value_count: f64,
    pub bound_count: usize,
    pub smallest_bound: Option<f64>,
    pub largest_bound: Option<f64>,
    pub has_default_bounds: bool,
}

fn is_same_bounds(bounds: &[f64], expected: &[f64]) -> bool {
    bounds.len() == expected.len()
        && bounds
            .iter()
            .zip(expected)
            .all(|(bound, expected)| (bound - expected).abs() < 1e-9)
}

/// `readHistogramBuckets`: whether a histogram's buckets cannot tell its values apart - enough
/// values, and 90% or more of them in its smallest bucket (the first one above zero) or above its
/// largest, or no buckets at all. None when they fit, when it is not a histogram with explicit
/// buckets, or when its points do not hold together.
pub fn read_histogram_buckets(
    reading: &MetricShapeReading,
) -> Option<MetricHistogramBucketsReading> {
    if reading.point_type != "Histogram" {
        return None;
    }
    let value_count = histogram_value_count(reading);
    if value_count < METRIC_INSIGHT_MIN_HISTOGRAM_VALUES {
        return None;
    }
    let (bounds, counts) = (&reading.bounds, &reading.bucket_counts);
    if bounds
        .iter()
        .chain(counts)
        .any(|number| !number.is_finite())
    {
        return None;
    }
    if bounds.is_empty() {
        return Some(MetricHistogramBucketsReading {
            problem: MetricBucketProblem::NoBuckets,
            share: 100.0,
            value_count,
            bound_count: 0,
            smallest_bound: None,
            largest_bound: None,
            has_default_bounds: false,
        });
    }
    let is_ascending = bounds.windows(2).all(|pair| pair[1] > pair[0]);
    if !is_ascending || counts.len() != bounds.len() + 1 || counts.iter().any(|count| *count < 0.0)
    {
        return None;
    }
    let total: f64 = counts.iter().sum();
    if total <= 0.0 {
        return None;
    }
    // The first bucket whose upper bound is above zero.
    let smallest_index = bounds
        .iter()
        .position(|bound| *bound > 0.0)
        .unwrap_or(bounds.len() - 1);
    let smallest_share = counts[smallest_index] / total * 100.0;
    let largest_share = counts[bounds.len()] / total * 100.0;
    let base = |problem: MetricBucketProblem, share: f64| MetricHistogramBucketsReading {
        problem,
        share,
        value_count,
        bound_count: bounds.len(),
        smallest_bound: Some(bounds[smallest_index]),
        largest_bound: bounds.last().copied(),
        has_default_bounds: is_same_bounds(bounds, &OTEL_DEFAULT_HISTOGRAM_BOUNDS),
    };
    if largest_share >= METRIC_INSIGHT_MIN_BUCKET_SHARE {
        return Some(base(MetricBucketProblem::AboveLargestBucket, largest_share));
    }
    if smallest_share >= METRIC_INSIGHT_MIN_BUCKET_SHARE {
        return Some(base(
            MetricBucketProblem::BelowSmallestBucket,
            smallest_share,
        ));
    }
    None
}

/// `pickHistogramReading`: of a metric's readings by kind, the histogram one with the most data
/// points (a metric's bounds can change with a deploy).
pub fn pick_histogram_reading(readings: &[MetricShapeReading]) -> Option<&MetricShapeReading> {
    let mut histograms: Vec<&MetricShapeReading> = readings
        .iter()
        .filter(|reading| reading.point_type == "Histogram")
        .collect();
    // A stable sort, as JavaScript's: the first of equals is kept.
    histograms.sort_by(|a, b| b.data_point_count.total_cmp(&a.data_point_count));
    histograms.first().copied()
}

/// `hasMetricOverflow`: whether any of a metric's points carried the SDK's overflow attribute.
pub fn has_metric_overflow(readings: &[MetricShapeReading]) -> bool {
    readings.iter().any(|reading| {
        reading.overflow_data_point_count.is_finite() && reading.overflow_data_point_count > 0.0
    })
}

/// Stage three: a service's spans in the hour (`MetricServiceTraffic`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricServiceTraffic {
    pub service_id: String,
    pub span_count: f64,
    pub failed_span_count: f64,
}

/// `pickServicesMissingMetrics`: the project's own services, busy enough, that sent no data
/// point of their own in the hour, busiest first.
pub fn pick_services_missing_metrics(
    traffic: &[MetricServiceTraffic],
    service_ids: &HashSet<String>,
    services_with_metrics: &HashSet<String>,
    excluded_service_ids: &HashSet<String>,
) -> Vec<MetricServiceTraffic> {
    let mut kept: Vec<MetricServiceTraffic> = traffic
        .iter()
        .map(|reading| MetricServiceTraffic {
            service_id: read_id(&reading.service_id),
            ..reading.clone()
        })
        .filter(|reading| {
            service_ids.contains(&reading.service_id)
                && !services_with_metrics.contains(&reading.service_id)
                && !excluded_service_ids.contains(&reading.service_id)
                && reading.span_count.is_finite()
                && reading.span_count >= METRIC_INSIGHT_MIN_SERVICE_SPANS
        })
        .collect();
    kept.sort_by(|a, b| {
        b.span_count
            .total_cmp(&a.span_count)
            .then_with(|| a.service_id.cmp(&b.service_id))
    });
    kept
}

/// A service that sends metrics, but perhaps none for its requests
/// (`MetricRequestMetricsCandidate`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricRequestMetricsCandidate {
    pub traffic: MetricServiceTraffic,
    /// The metrics it sent in the hour, its busiest first - a name with an id by the pattern its
    /// names share, so no id is ever kept.
    pub metric_names: Vec<String>,
    /// How many different metrics it sent in the hour.
    pub metric_count: usize,
}

/// `pickServicesMissingRequestMetrics`: the project's own services, busy enough, that sent
/// metrics of their own in the hour - none of them a request metric - busiest first.
pub fn pick_services_missing_request_metrics(
    traffic: &[MetricServiceTraffic],
    service_ids: &HashSet<String>,
    readings: &[MetricVolumeReading],
    excluded_service_ids: &HashSet<String>,
) -> Vec<MetricRequestMetricsCandidate> {
    let mut by_service: HashMap<String, Vec<&MetricVolumeReading>> = HashMap::new();
    for reading in readings {
        let service_id = read_id(&reading.service_id);
        if service_id.is_empty() || reading.metric_name.trim().is_empty() {
            continue;
        }
        by_service.entry(service_id).or_default().push(reading);
    }
    let mut candidates = Vec::new();
    for traffic in traffic {
        let service_id = read_id(&traffic.service_id);
        let metrics = by_service.get(&service_id).cloned().unwrap_or_default();
        if !service_ids.contains(&service_id)
            || excluded_service_ids.contains(&service_id)
            || !traffic.span_count.is_finite()
            || traffic.span_count < METRIC_INSIGHT_MIN_SERVICE_SPANS
            || metrics.is_empty()
            || metrics
                .iter()
                .any(|reading| is_request_metric_name(&reading.metric_name))
        {
            continue;
        }
        let mut sorted = metrics.clone();
        sorted.sort_by(|a, b| {
            b.data_point_count
                .total_cmp(&a.data_point_count)
                .then_with(|| a.metric_name.cmp(&b.metric_name))
        });
        let mut metric_names: Vec<String> = Vec::new();
        for reading in sorted {
            let pattern = metric_name_pattern(&reading.metric_name);
            let name = if has_metric_name_id(&pattern) {
                pattern
            } else {
                reading.metric_name.clone()
            };
            if !metric_names.contains(&name) {
                metric_names.push(name);
            }
        }
        let metric_count = metrics
            .iter()
            .map(|reading| reading.metric_name.as_str())
            .collect::<HashSet<_>>()
            .len();
        candidates.push(MetricRequestMetricsCandidate {
            traffic: MetricServiceTraffic {
                service_id,
                ..traffic.clone()
            },
            metric_names,
            metric_count,
        });
    }
    candidates.sort_by(|a, b| {
        b.traffic
            .span_count
            .total_cmp(&a.traffic.span_count)
            .then_with(|| a.traffic.service_id.cmp(&b.traffic.service_id))
    });
    candidates
}

/// A sample of a service's entry spans of the hour (`MetricServedSpansReading`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MetricServedSpansReading {
    pub sampled_span_count: f64,
    pub http_server_span_count: f64,
    pub rpc_server_span_count: f64,
    pub messaging_consumer_span_count: f64,
}

/// `readServedProtocols`: each kind of request with 100 or more spans in the sample, in order.
pub fn read_served_protocols(
    reading: Option<&MetricServedSpansReading>,
) -> Vec<MetricServedProtocol> {
    let Some(reading) = reading else {
        return Vec::new();
    };
    METRIC_INSIGHT_SERVED_PROTOCOLS
        .into_iter()
        .filter(|protocol| {
            let count = match protocol {
                MetricServedProtocol::Http => reading.http_server_span_count,
                MetricServedProtocol::Rpc => reading.rpc_server_span_count,
                MetricServedProtocol::Messaging => reading.messaging_consumer_span_count,
            };
            count.is_finite() && count >= METRIC_INSIGHT_MIN_SERVED_SPANS
        })
        .collect()
}

/// `getMissingRequestMetricNames`: the request metrics a service that serves these lacks.
pub fn missing_request_metric_names(protocols: &[MetricServedProtocol]) -> Vec<&'static str> {
    METRIC_INSIGHT_SERVED_PROTOCOLS
        .into_iter()
        .filter(|protocol| protocols.contains(protocol))
        .map(MetricServedProtocol::request_metric)
        .collect()
}

/// `listInWords`: "a", "a and b", "a, b and c".
fn list_in_words(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// `describeServedProtocols`: what a service handles, in a phrase - "requests" when none.
pub fn describe_served_protocols(protocols: &[MetricServedProtocol]) -> String {
    let phrases: Vec<String> = METRIC_INSIGHT_SERVED_PROTOCOLS
        .into_iter()
        .filter(|protocol| protocols.contains(protocol))
        .map(|protocol| protocol.phrase().to_string())
        .collect();
    if phrases.is_empty() {
        "requests".to_string()
    } else {
        list_in_words(&phrases)
    }
}

/// `getMetricInsightFingerprint`: its kind, its service, and its metric - or the pattern names
/// with ids share; a service's missing metrics, and its missing request metrics, are one each.
pub fn metric_insight_fingerprint(
    kind: MetricInsightKind,
    service_id: &str,
    shape: Option<MetricCardinalityShape>,
    metric_name: Option<&str>,
    name_pattern: Option<&str>,
) -> String {
    let service_id = read_id(service_id);
    let metric = metric_name.unwrap_or_default().trim().to_lowercase();
    match kind {
        MetricInsightKind::HighCardinality => {
            if shape == Some(MetricCardinalityShape::Name) {
                [
                    METRIC_HIGH_CARDINALITY_FINGERPRINT_PREFIX,
                    &service_id,
                    "name",
                    name_pattern.unwrap_or_default(),
                ]
                .join(":")
            } else {
                [
                    METRIC_HIGH_CARDINALITY_FINGERPRINT_PREFIX,
                    &service_id,
                    "attribute",
                    &metric,
                ]
                .join(":")
            }
        }
        MetricInsightKind::HistogramBuckets => [
            METRIC_HISTOGRAM_BUCKETS_FINGERPRINT_PREFIX,
            &service_id,
            &metric,
        ]
        .join(":"),
        MetricInsightKind::MissingRequestMetrics => {
            format!("{METRIC_MISSING_REQUEST_METRICS_FINGERPRINT_PREFIX}:{service_id}")
        }
        MetricInsightKind::MissingMetrics => {
            format!("{METRIC_MISSING_METRICS_FINGERPRINT_PREFIX}:{service_id}")
        }
    }
}

fn count(value: f64) -> String {
    format_count(value)
}

/// JavaScript's `Math.round`: halves up.
fn js_round(value: f64) -> f64 {
    (value + 0.5).floor()
}

/// `formatMetricPercent`: "98%", "5.4%".
pub fn format_metric_percent(percent: f64) -> String {
    if !percent.is_finite() {
        return "0%".to_string();
    }
    let rounded = if percent.abs() >= 10.0 {
        js_round(percent)
    } else {
        js_round(percent * 10.0) / 10.0
    };
    format!(
        "{}%",
        ou_telemetry::inventory::js::js_number_to_string(rounded)
    )
}

/// `formatMetricNumber`: "10,000", "2.5", "0.005" - three significant digits below one, two
/// decimals at most above it.
pub fn format_metric_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let magnitude = value.abs();
    if magnitude >= 1000.0 {
        return count(js_round(value));
    }
    let shown = if magnitude >= 1.0 || magnitude == 0.0 {
        js_round(value * 100.0) / 100.0
    } else {
        // `Number(value.toPrecision(3))`.
        let digits = 2 - magnitude.log10().floor() as i32;
        let factor = 10f64.powi(digits);
        (value * factor).round() / factor
    };
    ou_telemetry::inventory::js::js_number_to_string(shown)
}

/// `describeMetricValueShape`: what an attribute's values look like, in a phrase.
pub fn describe_metric_value_shape(shape: Option<MetricValueShape>) -> &'static str {
    match shape {
        Some(MetricValueShape::Number) => "numbers, such as IDs",
        Some(MetricValueShape::Uuid) => "UUIDs",
        Some(MetricValueShape::HexId) => "hex IDs",
        Some(MetricValueShape::UrlWithIds) => "URLs or paths with IDs in them",
        Some(MetricValueShape::Email) => "email addresses",
        Some(MetricValueShape::Timestamp) => "timestamps",
        Some(MetricValueShape::Text) => "free text",
        Some(MetricValueShape::Mixed) | None => "a mix of kinds",
    }
}

fn with_service(subject: &str, service_name: &str) -> String {
    if service_name.is_empty() {
        subject.to_string()
    } else {
        format!("{subject} in {service_name}")
    }
}

/// `describeTelemetrySdkLanguage`: the language a service's telemetry SDK reported, as people
/// name it.
pub fn describe_telemetry_sdk_language(language: &str) -> String {
    let sent = language.trim();
    match sent.to_lowercase().as_str() {
        "java" => "Java",
        "dotnet" => ".NET",
        "nodejs" => "Node.js",
        "python" => "Python",
        "go" => "Go",
        "ruby" => "Ruby",
        "php" => "PHP",
        "rust" => "Rust",
        "erlang" => "Erlang / Elixir",
        "swift" => "Swift",
        "cpp" => "C++",
        "webjs" => "Browser JS",
        _ => return sent.to_string(),
    }
    .to_string()
}

/// One of a service's busiest operations (`topOperations`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricTopOperation {
    pub name: String,
    pub span_count: f64,
}

/// A finding's evidence, kept under `metric` (`MetricInsightEvidence`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MetricInsightEvidence {
    pub service_id: String,
    pub kind: Option<MetricInsightKind>,
    pub shape: Option<MetricCardinalityShape>,
    pub window_start_time: String,
    pub window_end_time: String,
    pub metric_name: Option<String>,
    pub unit: Option<String>,
    pub data_point_count: Option<f64>,
    pub attribute_key: Option<String>,
    pub attribute_value_count: Option<f64>,
    pub value_shape: Option<MetricValueShape>,
    pub other_attributes: Option<Vec<MetricAttributeEvidence>>,
    pub has_overflow: Option<bool>,
    pub name_pattern: Option<String>,
    pub name_count: Option<f64>,
    pub bucket_problem: Option<MetricBucketProblem>,
    pub bucket_share: Option<f64>,
    pub value_count: Option<f64>,
    pub bound_count: Option<f64>,
    pub smallest_bound: Option<f64>,
    pub largest_bound: Option<f64>,
    pub has_default_bounds: Option<bool>,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    pub span_count: Option<f64>,
    pub failed_span_count: Option<f64>,
    pub top_operations: Option<Vec<MetricTopOperation>>,
    pub sdk_language: Option<String>,
    pub served_protocols: Option<Vec<MetricServedProtocol>>,
    pub sent_metric_names: Option<Vec<String>>,
    pub sent_metric_count: Option<f64>,
}

/// A JavaScript number as JSON writes it.
fn number(value: f64) -> Value {
    ou_telemetry::inventory::js::js_number_value(value)
}

impl MetricInsightEvidence {
    /// The evidence of a finding of `kind` in `service_id` over `window`, with nothing else read.
    pub fn new(service_id: &str, kind: MetricInsightKind, window: MetricInsightWindow) -> Self {
        Self {
            service_id: service_id.to_string(),
            kind: Some(kind),
            window_start_time: window.start_iso(),
            window_end_time: window.end_iso(),
            ..Self::default()
        }
    }

    fn kind(&self) -> MetricInsightKind {
        self.kind.unwrap_or(MetricInsightKind::MissingMetrics)
    }

    /// `getEvidenceServedProtocols`: the protocols it names, in order.
    pub fn served_protocols(&self) -> Vec<MetricServedProtocol> {
        let named = self.served_protocols.clone().unwrap_or_default();
        METRIC_INSIGHT_SERVED_PROTOCOLS
            .into_iter()
            .filter(|protocol| named.contains(protocol))
            .collect()
    }

    /// As the insight keeps it, under `metric`.
    pub fn to_json(&self) -> Value {
        let mut metric = Map::new();
        metric.insert("serviceId".to_string(), json!(self.service_id));
        metric.insert("kind".to_string(), json!(self.kind().as_str()));
        if let Some(shape) = self.shape {
            metric.insert("shape".to_string(), json!(shape.as_str()));
        }
        metric.insert("windowStartTime".to_string(), json!(self.window_start_time));
        metric.insert("windowEndTime".to_string(), json!(self.window_end_time));
        for (key, value) in [
            ("metricName", &self.metric_name),
            ("unit", &self.unit),
            ("attributeKey", &self.attribute_key),
            ("namePattern", &self.name_pattern),
            ("sdkLanguage", &self.sdk_language),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value.as_ref()?)))
        {
            metric.insert(key.to_string(), json!(value));
        }
        for (key, value) in [
            ("dataPointCount", self.data_point_count),
            ("attributeValueCount", self.attribute_value_count),
            ("nameCount", self.name_count),
            ("bucketShare", self.bucket_share),
            ("valueCount", self.value_count),
            ("boundCount", self.bound_count),
            ("smallestBound", self.smallest_bound),
            ("largestBound", self.largest_bound),
            ("minValue", self.min_value),
            ("maxValue", self.max_value),
            ("spanCount", self.span_count),
            ("failedSpanCount", self.failed_span_count),
            ("sentMetricCount", self.sent_metric_count),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        {
            metric.insert(key.to_string(), number(value));
        }
        if let Some(shape) = self.value_shape {
            metric.insert("valueShape".to_string(), json!(shape.as_str()));
        }
        if let Some(attributes) = &self.other_attributes {
            metric.insert(
                "otherAttributes".to_string(),
                Value::Array(
                    attributes
                        .iter()
                        .map(MetricAttributeEvidence::to_json)
                        .collect(),
                ),
            );
        }
        for (key, value) in [
            ("hasOverflow", self.has_overflow),
            ("hasDefaultBounds", self.has_default_bounds),
        ]
        .into_iter()
        .filter_map(|(key, value)| Some((key, value?)))
        {
            metric.insert(key.to_string(), json!(value));
        }
        if let Some(problem) = self.bucket_problem {
            metric.insert("bucketProblem".to_string(), json!(problem.as_str()));
        }
        if let Some(operations) = &self.top_operations {
            metric.insert(
                "topOperations".to_string(),
                Value::Array(
                    operations
                        .iter()
                        .map(|operation| {
                            json!({ "name": operation.name, "spanCount": number(operation.span_count) })
                        })
                        .collect(),
                ),
            );
        }
        if let Some(protocols) = &self.served_protocols {
            metric.insert(
                "servedProtocols".to_string(),
                json!(protocols
                    .iter()
                    .map(|protocol| protocol.as_str())
                    .collect::<Vec<_>>()),
            );
        }
        if let Some(names) = &self.sent_metric_names {
            metric.insert("sentMetricNames".to_string(), json!(names));
        }
        Value::Object(metric)
    }

    /// The evidence an insight keeps under `metric`, as its fix reads it back: none when it names
    /// no kind of finding or no service.
    pub fn from_json(value: &Value) -> Option<Self> {
        let metric = value.as_object()?;
        let kind = MetricInsightKind::parse(metric.get("kind")?.as_str()?)?;
        let text = |key: &str| metric.get(key).and_then(Value::as_str).map(str::to_string);
        let figure = |key: &str| metric.get(key).and_then(Value::as_f64);
        let flag = |key: &str| metric.get(key).and_then(Value::as_bool);
        let service_id = text("serviceId").filter(|id| !id.is_empty())?;
        Some(Self {
            service_id,
            kind: Some(kind),
            shape: metric
                .get("shape")
                .and_then(Value::as_str)
                .and_then(MetricCardinalityShape::parse),
            window_start_time: text("windowStartTime").unwrap_or_default(),
            window_end_time: text("windowEndTime").unwrap_or_default(),
            metric_name: text("metricName"),
            unit: text("unit"),
            data_point_count: figure("dataPointCount"),
            attribute_key: text("attributeKey"),
            attribute_value_count: figure("attributeValueCount"),
            value_shape: metric
                .get("valueShape")
                .and_then(Value::as_str)
                .and_then(MetricValueShape::parse),
            other_attributes: metric.get("otherAttributes").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(MetricAttributeEvidence::from_json)
                        .collect()
                },
            ),
            has_overflow: flag("hasOverflow"),
            name_pattern: text("namePattern"),
            name_count: figure("nameCount"),
            bucket_problem: metric
                .get("bucketProblem")
                .and_then(Value::as_str)
                .and_then(MetricBucketProblem::parse),
            bucket_share: figure("bucketShare"),
            value_count: figure("valueCount"),
            bound_count: figure("boundCount"),
            smallest_bound: figure("smallestBound"),
            largest_bound: figure("largestBound"),
            has_default_bounds: flag("hasDefaultBounds"),
            min_value: figure("minValue"),
            max_value: figure("maxValue"),
            span_count: figure("spanCount"),
            failed_span_count: figure("failedSpanCount"),
            top_operations: metric
                .get("topOperations")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| {
                            Some(MetricTopOperation {
                                name: item.get("name")?.as_str()?.to_string(),
                                span_count: item
                                    .get("spanCount")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0),
                            })
                        })
                        .collect()
                }),
            sdk_language: text("sdkLanguage"),
            served_protocols: metric.get("servedProtocols").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .filter_map(MetricServedProtocol::parse)
                        .collect()
                },
            ),
            sent_metric_names: metric.get("sentMetricNames").and_then(Value::as_array).map(
                |items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                },
            ),
            sent_metric_count: figure("sentMetricCount"),
        })
    }
}

fn finite(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite())
}

fn text_or<'a>(value: Option<&'a str>, fallback: &'a str) -> &'a str {
    value.filter(|value| !value.is_empty()).unwrap_or(fallback)
}

/// `getMetricInsightTitle`: what was found, in a sentence.
pub fn metric_insight_title(evidence: &MetricInsightEvidence, service_name: &str) -> String {
    let metric = text_or(evidence.metric_name.as_deref(), "A metric");
    let service = text_or(Some(service_name), "A service");
    let in_service = with_service(metric, service_name);
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                format!(
                    "{service} sends {} metrics named like {}",
                    count(evidence.name_count.unwrap_or(0.0)),
                    text_or(evidence.name_pattern.as_deref(), "this")
                )
            } else {
                format!(
                    "{in_service} records {} different {} values an hour",
                    count(evidence.attribute_value_count.unwrap_or(0.0)),
                    text_or(evidence.attribute_key.as_deref(), "attribute")
                )
            }
        }
        MetricInsightKind::HistogramBuckets => {
            let share = format_metric_percent(evidence.bucket_share.unwrap_or(0.0));
            match evidence.bucket_problem {
                Some(MetricBucketProblem::NoBuckets) => {
                    format!("{in_service} is a histogram with no buckets")
                }
                Some(MetricBucketProblem::AboveLargestBucket) => {
                    format!("{in_service} puts {share} of its values above its largest bucket")
                }
                _ => format!("{in_service} puts {share} of its values in its smallest bucket"),
            }
        }
        MetricInsightKind::MissingRequestMetrics => format!(
            "{service} sends no metrics for the {} it handles",
            describe_served_protocols(&evidence.served_protocols())
        ),
        MetricInsightKind::MissingMetrics => format!("{service} sends traces but no metrics"),
    }
}

/// `getMetricInsightSeverity`.
pub fn metric_insight_severity(evidence: &MetricInsightEvidence) -> &'static str {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            let high = if evidence.shape == Some(MetricCardinalityShape::Name) {
                evidence.name_count.unwrap_or(0.0) >= METRIC_INSIGHT_HIGH_NAME_VARIANTS
            } else {
                // Past the SDK's own limit its numbers are wrong, not only costly.
                evidence.has_overflow == Some(true)
                    || evidence.attribute_value_count.unwrap_or(0.0)
                        >= METRIC_INSIGHT_HIGH_ATTRIBUTE_VALUES
            };
            if high {
                SEVERITY_HIGH
            } else {
                SEVERITY_MEDIUM
            }
        }
        // Every chart and monitor on it reads the same number.
        MetricInsightKind::HistogramBuckets => SEVERITY_MEDIUM,
        // Nothing is wrong yet; what it costs is visibility.
        MetricInsightKind::MissingRequestMetrics | MetricInsightKind::MissingMetrics => {
            SEVERITY_LOW
        }
    }
}

/// `describeBounds`: "15 bounds, from 5 to 10,000".
fn describe_bounds(evidence: &MetricInsightEvidence) -> String {
    let bound_count = evidence.bound_count.unwrap_or(0.0);
    if bound_count == 0.0 || bound_count.is_nan() {
        return String::new();
    }
    let bounds = if bound_count == 1.0 {
        "1 bound".to_string()
    } else {
        format!("{} bounds", count(bound_count))
    };
    let smallest = format_metric_number(evidence.smallest_bound.unwrap_or(0.0));
    let largest = format_metric_number(evidence.largest_bound.unwrap_or(0.0));
    if smallest == largest {
        format!("{bounds}, up to {largest}")
    } else {
        format!("{bounds}, from {smallest} to {largest}")
    }
}

fn describe_value_range(evidence: &MetricInsightEvidence) -> String {
    match (finite(evidence.min_value), finite(evidence.max_value)) {
        (Some(min), Some(max)) => format!(
            "from {} to {}",
            format_metric_number(min),
            format_metric_number(max)
        ),
        _ => String::new(),
    }
}

fn describe_bucket_problem(evidence: &MetricInsightEvidence) -> String {
    let share = format_metric_percent(evidence.bucket_share.unwrap_or(0.0));
    match evidence.bucket_problem {
        Some(MetricBucketProblem::NoBuckets) => {
            "It records every value into one bucket: it has no bucket bounds at all".to_string()
        }
        Some(MetricBucketProblem::AboveLargestBucket) => format!(
            "{share} of its values were above {}, its largest bucket's bound",
            format_metric_number(evidence.largest_bound.unwrap_or(0.0))
        ),
        _ => format!(
            "{share} of its values were at or below {}, its smallest bucket's bound",
            format_metric_number(evidence.smallest_bound.unwrap_or(0.0))
        ),
    }
}

/// `describeBusiestOperations`: " Its busiest operations: GET /orders (2,000), POST /checkout
/// (900)." - nothing when the evidence names none.
fn describe_busiest_operations(evidence: &MetricInsightEvidence, lead: &str) -> String {
    match evidence.top_operations.as_deref() {
        Some(operations) if !operations.is_empty() => format!(
            " {lead}: {}.",
            operations
                .iter()
                .map(|operation| format!("{} ({})", operation.name, count(operation.span_count)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => String::new(),
    }
}

/// `describeMetricProblem`: what the problem is, in sentences - the opening of the request.
pub fn describe_metric_problem(evidence: &MetricInsightEvidence) -> String {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                return format!(
                    "Over the last hour it sent {} metrics whose names differ only by an ID, all named like {} ({} data points together). Each ID makes a metric of its own.",
                    count(evidence.name_count.unwrap_or(0.0)),
                    text_or(evidence.name_pattern.as_deref(), "this"),
                    count(evidence.data_point_count.unwrap_or(0.0))
                );
            }
            let overflow = if evidence.has_overflow == Some(true) {
                format!(" The SDK already folds its new series into one overflow series ({OTEL_METRIC_OVERFLOW_ATTRIBUTE}), so its numbers are wrong as well as costly.")
            } else {
                String::new()
            };
            format!(
                "Over the last hour its attribute {} took {} different values, which look like {}. Every value makes a series of its own, so the metric costs more to store and its charts and monitors slow down.{overflow}",
                evidence.attribute_key.as_deref().unwrap_or_default(),
                count(evidence.attribute_value_count.unwrap_or(0.0)),
                describe_metric_value_shape(evidence.value_shape)
            )
        }
        MetricInsightKind::HistogramBuckets => {
            let range = describe_value_range(evidence);
            let unreadable = "its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were.";
            let opening = if evidence.bucket_problem == Some(MetricBucketProblem::NoBuckets) {
                format!("It has no bucket bounds, so every value it recorded over the last hour went into one bucket and {unreadable}")
            } else {
                format!(
                    "Over the last hour {}, so {unreadable}",
                    describe_bucket_problem(evidence)
                )
            };
            let ranged = if range.is_empty() {
                String::new()
            } else {
                format!("The values it recorded ranged {range}.")
            };
            let default_bounds = if evidence.has_default_bounds == Some(true) {
                "Its buckets are the OpenTelemetry SDKs' default ones, made for milliseconds."
            } else {
                ""
            };
            [opening.as_str(), ranged.as_str(), default_bounds]
                .into_iter()
                .filter(|part| !part.trim().is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        }
        MetricInsightKind::MissingRequestMetrics => {
            let protocols = evidence.served_protocols();
            let sent = match finite(evidence.sent_metric_count) {
                Some(sent) => format!(
                    "{} {}",
                    count(sent),
                    if sent == 1.0 { "metric" } else { "metrics" }
                ),
                None => "metrics".to_string(),
            };
            let missing = missing_request_metric_names(&protocols);
            let named = if missing.is_empty() {
                String::new()
            } else {
                format!(" ({})", missing.join(", "))
            };
            format!(
                "It sent {} spans over the last hour, and {sent} of its own, but has never sent a request metric for the {} it handles: none of the ones OpenTelemetry's semantic conventions name{named}, nor span metrics recorded from its traces. So nothing charts or alerts on its request rate, errors or latency over time without reading every span.{}",
                count(evidence.span_count.unwrap_or(0.0)),
                describe_served_protocols(&protocols),
                describe_busiest_operations(evidence, "Its busiest requests")
            )
        }
        MetricInsightKind::MissingMetrics => format!(
            "It sent {} spans over the last hour and has never sent a metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span.{}",
            count(evidence.span_count.unwrap_or(0.0)),
            describe_busiest_operations(evidence, "Its busiest operations")
        ),
    }
}

/// A list of names as code spans, joined: "`a` (1), `b` (2)".
fn code_list<'a>(items: impl Iterator<Item = (&'a str, Option<f64>)>) -> MarkdownText {
    let spans: Vec<MarkdownText> = items
        .map(|(name, figure)| match figure {
            Some(figure) => line(&["`", "` (", ")"], &[name, &count(figure)]),
            None => line(&["`", "`"], &[name]),
        })
        .collect();
    let args: Vec<MarkdownArg<'_>> = spans.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, ", ")
}

fn lead_with(lead: &str, list: &MarkdownText) -> MarkdownText {
    FeedMarkdown::template(&[lead, ""], &[MarkdownArg::Markdown(list)])
}

/// `buildMetricInsightDetail`: the evidence as a person reads it on the insight - real numbers
/// only, every name escaped (a metric's name or an attribute's key is the service's, not ours).
pub fn build_metric_insight_detail(service_name: &str, evidence: &MetricInsightEvidence) -> String {
    let kind = evidence.kind();
    let is_name = evidence.shape == Some(MetricCardinalityShape::Name);
    let mut lines: Vec<MarkdownText> = vec![match kind {
        MetricInsightKind::HighCardinality if is_name => {
            line(&["**Metric names with IDs in ", "**"], &[service_name])
        }
        MetricInsightKind::HighCardinality => {
            line(&["**High-cardinality metric in ", "**"], &[service_name])
        }
        MetricInsightKind::HistogramBuckets => line(
            &["**Histogram buckets that do not fit in ", "**"],
            &[service_name],
        ),
        MetricInsightKind::MissingRequestMetrics => {
            line(&["**Missing request metrics in ", "**"], &[service_name])
        }
        MetricInsightKind::MissingMetrics => {
            line(&["**Missing metrics in ", "**"], &[service_name])
        }
    }];
    lines.push(plain(""));

    if let Some(metric) = evidence
        .metric_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(line(&["- Metric: `", "`"], &[metric]));
    }
    if let Some(unit) = evidence.unit.as_deref().filter(|unit| !unit.is_empty()) {
        lines.push(line(&["- Unit: `", "`"], &[unit]));
    }
    let data_points = count(evidence.data_point_count.unwrap_or(0.0));

    if kind == MetricInsightKind::HighCardinality {
        if is_name {
            lines.push(line(
                &["- Names like: `", "`"],
                &[evidence.name_pattern.as_deref().unwrap_or_default()],
            ));
            lines.push(line(
                &["- In the last hour: ", " such names, ", " data points"],
                &[&count(evidence.name_count.unwrap_or(0.0)), &data_points],
            ));
            lines.push(plain(
                "- An ID in a metric's name makes a new metric for each value",
            ));
        } else {
            lines.push(line(
                &["- In the last hour: ", " data points"],
                &[&data_points],
            ));
            lines.push(line(
                &["- Attribute: `", "`, ", " different values"],
                &[
                    evidence.attribute_key.as_deref().unwrap_or_default(),
                    &count(evidence.attribute_value_count.unwrap_or(0.0)),
                ],
            ));
            lines.push(line(
                &["- Its values look like: ", ""],
                &[describe_metric_value_shape(evidence.value_shape)],
            ));
            if let Some(others) = evidence
                .other_attributes
                .as_deref()
                .filter(|others| !others.is_empty())
            {
                let list = code_list(
                    others
                        .iter()
                        .map(|attribute| (attribute.key.as_str(), Some(attribute.value_count))),
                );
                lines.push(lead_with("- Also with many values: ", &list));
            }
            if evidence.has_overflow == Some(true) {
                lines.push(line(
                    &[
                        "- The SDK already folds new series into one overflow series (`",
                        "`): its numbers are wrong",
                    ],
                    &[OTEL_METRIC_OVERFLOW_ATTRIBUTE],
                ));
            }
            lines.push(plain("- Every value makes a series of its own: it costs more to store, and its charts and monitors slow down"));
        }
    }

    if kind == MetricInsightKind::HistogramBuckets {
        lines.push(line(
            &["- In the last hour: ", " data points"],
            &[&data_points],
        ));
        lines.push(line(&["- ", ""], &[&describe_bucket_problem(evidence)]));
        let range = describe_value_range(evidence);
        if !range.is_empty() {
            lines.push(line(&["- Values recorded: ", ""], &[&range]));
        }
        let bounds = describe_bounds(evidence);
        if !bounds.is_empty() {
            lines.push(if evidence.has_default_bounds == Some(true) {
                line(
                    &[
                        "- Buckets: ",
                        " - the OpenTelemetry SDKs' default ones, made for milliseconds",
                    ],
                    &[&bounds],
                )
            } else {
                line(&["- Buckets: ", ""], &[&bounds])
            });
        }
        lines.push(plain(
            "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
        ));
    }

    if matches!(
        kind,
        MetricInsightKind::MissingMetrics | MetricInsightKind::MissingRequestMetrics
    ) {
        let failed = finite(evidence.failed_span_count)
            .map(|failed| format!(", {} failed", count(failed)))
            .unwrap_or_default();
        lines.push(line(
            &["- In the last hour: ", " spans", ""],
            &[&count(evidence.span_count.unwrap_or(0.0)), &failed],
        ));
        let protocols = evidence.served_protocols();
        if kind == MetricInsightKind::MissingMetrics {
            lines.push(plain("- No metric has ever arrived from this service"));
        } else {
            lines.push(line(
                &["- It handles: ", ""],
                &[&describe_served_protocols(&protocols)],
            ));
            let sent_names = evidence.sent_metric_names.as_deref().unwrap_or_default();
            if !sent_names.is_empty() {
                let named = code_list(sent_names.iter().map(|name| (name.as_str(), None)));
                lines.push(match finite(evidence.sent_metric_count) {
                    None => lead_with("- Metrics it sent in the last hour include ", &named),
                    Some(sent) if sent > sent_names.len() as f64 => FeedMarkdown::template(
                        &["- Metrics it sent in the last hour: ", ", such as ", ""],
                        &[
                            MarkdownArg::Text(&count(sent)),
                            MarkdownArg::Markdown(&named),
                        ],
                    ),
                    Some(_) => lead_with("- Metrics it sent in the last hour: ", &named),
                });
            }
            let missing = missing_request_metric_names(&protocols);
            if !missing.is_empty() {
                let list = code_list(missing.iter().map(|name| (*name, None)));
                lines.push(if missing.len() == 1 {
                    lead_with("- Request metric it has never sent: ", &list)
                } else {
                    lead_with("- Request metrics it has never sent: ", &list)
                });
            }
        }
        if let Some(operations) = evidence
            .top_operations
            .as_deref()
            .filter(|operations| !operations.is_empty())
        {
            let list = code_list(
                operations
                    .iter()
                    .map(|operation| (operation.name.as_str(), Some(operation.span_count))),
            );
            lines.push(lead_with(
                if kind == MetricInsightKind::MissingMetrics {
                    "- Busiest operations: "
                } else {
                    "- Busiest requests: "
                },
                &list,
            ));
        }
        if let Some(language) = evidence
            .sdk_language
            .as_deref()
            .filter(|language| !language.is_empty())
        {
            lines.push(line(
                &["- Telemetry SDK: ", ""],
                &[&describe_telemetry_sdk_language(language)],
            ));
        }
        lines.push(plain(if kind == MetricInsightKind::MissingMetrics {
            "- Without metrics, nothing charts or alerts on its request rate, errors or latency over time"
        } else {
            "- Without request metrics, nothing charts or alerts on its request rate, errors or latency over time"
        }));
    }

    join_lines(&lines)
}

/// `getMetricFixRequestTitle`: what to do, and where - the task's title in Code.
pub fn metric_fix_request_title(evidence: &MetricInsightEvidence, service_name: &str) -> String {
    let service = text_or(Some(service_name), "this service");
    let metric = with_service(
        text_or(evidence.metric_name.as_deref(), "this metric"),
        service_name,
    );
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                format!(
                    "Take the IDs out of {service}'s metric names like {}",
                    text_or(evidence.name_pattern.as_deref(), "these")
                )
            } else {
                format!(
                    "Stop recording {} on {metric}",
                    text_or(evidence.attribute_key.as_deref(), "this attribute")
                )
            }
        }
        MetricInsightKind::HistogramBuckets => format!("Fix the buckets of {metric}"),
        MetricInsightKind::MissingRequestMetrics => format!("Add request metrics to {service}"),
        MetricInsightKind::MissingMetrics => format!("Add metrics to {service}"),
    }
}

/// `describeRequestMetricsToRecord`: "http.server.request.duration for its HTTP requests (with
/// http.request.method, http.route and http.response.status_code)" - an HTTP server's when the
/// evidence names none.
fn describe_request_metrics_to_record(protocols: &[MetricServedProtocol]) -> String {
    let named: Vec<MetricServedProtocol> = if protocols.is_empty() {
        vec![MetricServedProtocol::Http]
    } else {
        protocols.to_vec()
    };
    let parts: Vec<String> = METRIC_INSIGHT_SERVED_PROTOCOLS
        .into_iter()
        .filter(|protocol| named.contains(protocol))
        .map(|protocol| {
            let attributes: Vec<String> = protocol
                .request_metric_attributes()
                .iter()
                .map(|attribute| (*attribute).to_string())
                .collect();
            format!(
                "{} for its {} (with {})",
                protocol.request_metric(),
                protocol.phrase(),
                list_in_words(&attributes)
            )
        })
        .collect();
    list_in_words(&parts)
}

/// `getAttributeReplacement`: what a high-cardinality attribute's values could be replaced with.
fn attribute_replacement(shape: Option<MetricValueShape>) -> &'static str {
    match shape {
        Some(MetricValueShape::UrlWithIds) => {
            "record the route template (http.route) instead of the URL"
        }
        Some(MetricValueShape::Timestamp) => "drop it, since every data point already has its time",
        Some(
            MetricValueShape::Number
            | MetricValueShape::Uuid
            | MetricValueShape::HexId
            | MetricValueShape::Email,
        ) => "drop it, or record a value with a few possible values in its place (a tier, a type or a region rather than an ID)",
        _ => "drop it, or bucket it into a few possible values",
    }
}

/// `getMetricFixAsk`: what the AI is asked to do, by kind - and what it must not.
fn metric_fix_ask(evidence: &MetricInsightEvidence) -> String {
    match evidence.kind() {
        MetricInsightKind::HighCardinality => {
            if evidence.shape == Some(MetricCardinalityShape::Name) {
                return "Find where the code builds these metric names and use one fixed name in their place. If the part of the name that changes says something worth grouping by, record it as an attribute with a few possible values (a job's type, not its ID) - never the ID itself. Update the dashboards, alerts and tests in this repository that read the old names.".to_string();
            }
            format!(
                "Find where the code records this metric and stop putting {} on it: {}. If the value helps when debugging, put it on the span or the log line instead, where one value per request costs nothing. Keep the metric's name and its other attributes as they are, and update the tests that check its attributes.",
                text_or(evidence.attribute_key.as_deref(), "this attribute"),
                attribute_replacement(evidence.value_shape)
            )
        }
        MetricInsightKind::HistogramBuckets => {
            if evidence.bucket_problem == Some(MetricBucketProblem::NoBuckets) {
                "Find where the code creates this histogram, or the view that sets its aggregation, and give it explicit bucket boundaries that spread the values it records over its buckets. Keep the metric's name, unit and attributes as they are.".to_string()
            } else {
                format!(
                    "Find where the code creates this histogram, or the view that sets its aggregation, and give it bucket boundaries that fit the values it records - for a duration in seconds, the OpenTelemetry semantic conventions' boundaries ({}). If the values are recorded in another unit than the buckets were made for, fix that instead, so the metric's unit, its values and its buckets agree. Keep the metric's name and attributes as they are.",
                    OTEL_SECONDS_HISTOGRAM_BOUNDS.join(", ")
                )
            }
        }
        MetricInsightKind::MissingRequestMetrics => format!(
            "This service already exports metrics to OneUptime, but none for its requests. Record the request metrics OpenTelemetry's semantic conventions name for what it handles, each a histogram in seconds, recorded for every request: {}. Prefer the OpenTelemetry instrumentation package for the framework that handles them, which records these, or turn on the metrics of the instrumentation it already uses. Export them the way its other metrics are exported now. Give attributes only values with a few possible values (a route template, a method, a status code), never IDs or full URLs. Do not change what the code does.",
            describe_request_metrics_to_record(&evidence.served_protocols())
        ),
        MetricInsightKind::MissingMetrics => "Set up the OpenTelemetry metrics SDK in this service and export its metrics to OneUptime the way its traces are exported now (the same endpoint, headers and service.name). Record the request count, the error count and the request duration (a histogram, in seconds) of its busiest operations, following the OpenTelemetry semantic conventions - prefer the instrumentation packages for the frameworks it uses. Give attributes only values with a few possible values (a route template, a method, a status code), never IDs or full URLs. Do not change what the code does.".to_string(),
    }
}

/// `getMetricFixLeave`: the leave OneUptime gives the AI on a task nobody waits on.
fn metric_fix_leave(evidence: &MetricInsightEvidence) -> &'static str {
    match evidence.kind() {
        MetricInsightKind::MissingMetrics => "If this service's metrics are recorded somewhere other than this repository, or reach OneUptime another way, say where and change nothing.",
        MetricInsightKind::MissingRequestMetrics => "If this service's request metrics are recorded somewhere other than this repository - a collector's span metrics, an agent, a proxy in front of it - or reach OneUptime under another service, say where and change nothing.",
        _ => "If this metric is recorded by a library, an agent or a collector configured outside this repository, say where and change nothing.",
    }
}

/// `buildMetricFixRequestMessage`: the title, what was found, and what to do - said as
/// OneUptime's own, with leave to change nothing, when OneUptime starts the task itself.
pub fn build_metric_fix_request_message(
    evidence: &MetricInsightEvidence,
    service_name: &str,
    is_started_by_oneuptime: bool,
) -> String {
    let problem = describe_metric_problem(evidence);
    let ask = metric_fix_ask(evidence);
    [
        metric_fix_request_title(evidence, service_name),
        String::new(),
        if is_started_by_oneuptime {
            format!("OneUptime found this in the service's metrics on its own. {problem}")
        } else {
            problem
        },
        String::new(),
        if is_started_by_oneuptime {
            format!("{ask} {}", metric_fix_leave(evidence))
        } else {
            ask
        },
    ]
    .join("\n")
}

/// `buildMetricFixEvidenceNote`: the deterministic evidence, in plain text (the metric's data
/// points may be gone by the time the task runs).
pub fn build_metric_fix_evidence_note(evidence: &MetricInsightEvidence) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(metric) = evidence
        .metric_name
        .as_deref()
        .filter(|name| !name.is_empty())
    {
        lines.push(format!("Metric: {metric}"));
    }
    if let Some(unit) = evidence.unit.as_deref().filter(|unit| !unit.is_empty()) {
        lines.push(format!("Unit: {unit}"));
    }
    lines.push(format!(
        "Window: {} to {}",
        evidence.window_start_time, evidence.window_end_time
    ));
    if let Some(points) = finite(evidence.data_point_count) {
        lines.push(format!("Data points in the window: {}", count(points)));
    }
    if let Some(key) = evidence
        .attribute_key
        .as_deref()
        .filter(|key| !key.is_empty())
    {
        lines.push(format!(
            "Attribute: {key}, {} different values, which look like {}",
            count(evidence.attribute_value_count.unwrap_or(0.0)),
            describe_metric_value_shape(evidence.value_shape)
        ));
    }
    for attribute in evidence.other_attributes.as_deref().unwrap_or_default() {
        lines.push(format!(
            "Also many values: {} ({})",
            attribute.key,
            count(attribute.value_count)
        ));
    }
    if evidence.has_overflow == Some(true) {
        lines.push(format!(
            "The SDK folds new series into its overflow series ({OTEL_METRIC_OVERFLOW_ATTRIBUTE})."
        ));
    }
    if let Some(pattern) = evidence
        .name_pattern
        .as_deref()
        .filter(|pattern| !pattern.is_empty())
    {
        lines.push(format!(
            "Names like: {pattern} ({} names; {{id}} stands for the part that changes)",
            count(evidence.name_count.unwrap_or(0.0))
        ));
    }
    let kind = evidence.kind();
    if kind == MetricInsightKind::HistogramBuckets {
        lines.push(describe_bucket_problem(evidence));
        let range = describe_value_range(evidence);
        if !range.is_empty() {
            lines.push(format!("Values recorded: {range}"));
        }
        let bounds = describe_bounds(evidence);
        if !bounds.is_empty() {
            lines.push(format!(
                "Buckets: {bounds}{}",
                if evidence.has_default_bounds == Some(true) {
                    " (the OpenTelemetry SDKs' default buckets)"
                } else {
                    ""
                }
            ));
        }
    }
    if matches!(
        kind,
        MetricInsightKind::MissingMetrics | MetricInsightKind::MissingRequestMetrics
    ) {
        let protocols = evidence.served_protocols();
        lines.push(format!(
            "Spans in the window: {}",
            count(evidence.span_count.unwrap_or(0.0))
        ));
        if let Some(failed) = finite(evidence.failed_span_count) {
            lines.push(format!("Failed spans: {}", count(failed)));
        }
        let what = if kind == MetricInsightKind::MissingMetrics {
            "Busy operation"
        } else {
            lines.push(format!(
                "It handles: {}",
                describe_served_protocols(&protocols)
            ));
            let sent_names = evidence.sent_metric_names.as_deref().unwrap_or_default();
            if !sent_names.is_empty() {
                lines.push(match finite(evidence.sent_metric_count) {
                    Some(sent) => format!(
                        "Metrics it sent in the window: {} ({})",
                        count(sent),
                        sent_names.join(", ")
                    ),
                    None => format!(
                        "Metrics it sent in the window include: {}",
                        sent_names.join(", ")
                    ),
                });
            }
            let missing = missing_request_metric_names(&protocols);
            if !missing.is_empty() {
                lines.push(format!(
                    "Request metrics it never sent: {}",
                    missing.join(", ")
                ));
            }
            "Busy request"
        };
        for operation in evidence.top_operations.as_deref().unwrap_or_default() {
            lines.push(format!(
                "{what}: {} ({} spans)",
                operation.name,
                count(operation.span_count)
            ));
        }
        if let Some(language) = evidence
            .sdk_language
            .as_deref()
            .filter(|language| !language.is_empty())
        {
            lines.push(format!("Telemetry SDK language: {language}"));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SERVICE_A: &str = "11111111-1111-4111-8111-111111111111";
    const SERVICE_B: &str = "22222222-2222-4222-8222-222222222222";
    const SERVICE_C: &str = "33333333-3333-4333-8333-333333333333";
    const SERVICE_F: &str = "abcdef00-1111-4111-8111-111111111111";
    const HOST: &str = "99999999-9999-4999-8999-999999999999";
    const WINDOW_START: &str = "2026-10-24T09:00:00.000Z";
    const WINDOW_END: &str = "2026-10-24T10:00:00.000Z";
    const SECONDS_BOUNDS: [f64; 14] = [
        0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1.0, 2.5, 5.0, 7.5, 10.0,
    ];

    fn uuid(index: usize) -> String {
        format!("6f1c2d3e-4a5b-4c6d-8e7f-{index:012x}")
    }

    fn ids(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn volume(name: &str, service: &str, points: f64) -> MetricVolumeReading {
        MetricVolumeReading {
            metric_name: name.to_string(),
            service_id: service.to_string(),
            data_point_count: points,
        }
    }

    fn attribute(key: &str, values: f64, sample: &[String]) -> MetricAttributeReading {
        MetricAttributeReading {
            key: key.to_string(),
            value_count: values,
            sample_values: sample.to_vec(),
        }
    }

    /// An hour of request durations recorded in seconds into the SDKs' default buckets: 1,900
    /// of its 2,000 values in (0, 5].
    fn histogram() -> MetricShapeReading {
        let mut bucket_counts = vec![0.0; 16];
        bucket_counts[1] = 1900.0;
        bucket_counts[2] = 100.0;
        MetricShapeReading {
            point_type: "Histogram".to_string(),
            temporality: "Delta".to_string(),
            bounds: OTEL_DEFAULT_HISTOGRAM_BOUNDS.to_vec(),
            bucket_counts,
            count_sum: 2000.0,
            count_max: 40.0,
            min_value: Some(0.012),
            max_value: Some(4.8),
            data_point_count: 60.0,
            overflow_data_point_count: 0.0,
        }
    }

    fn evidence(kind: MetricInsightKind) -> MetricInsightEvidence {
        MetricInsightEvidence {
            service_id: SERVICE_A.to_string(),
            kind: Some(kind),
            window_start_time: WINDOW_START.to_string(),
            window_end_time: WINDOW_END.to_string(),
            ..MetricInsightEvidence::default()
        }
    }

    fn attribute_evidence() -> MetricInsightEvidence {
        MetricInsightEvidence {
            shape: Some(MetricCardinalityShape::Attribute),
            metric_name: Some("http.server.request.count".to_string()),
            unit: Some("{request}".to_string()),
            data_point_count: Some(48_000.0),
            attribute_key: Some("user.id".to_string()),
            attribute_value_count: Some(12_000.0),
            value_shape: Some(MetricValueShape::Uuid),
            other_attributes: Some(vec![MetricAttributeEvidence {
                key: "session.id".to_string(),
                value_count: 4000.0,
            }]),
            has_overflow: Some(false),
            ..evidence(MetricInsightKind::HighCardinality)
        }
    }

    fn name_evidence() -> MetricInsightEvidence {
        MetricInsightEvidence {
            shape: Some(MetricCardinalityShape::Name),
            name_pattern: Some("job.{id}.duration".to_string()),
            name_count: Some(1234.0),
            data_point_count: Some(56_000.0),
            ..evidence(MetricInsightKind::HighCardinality)
        }
    }

    fn histogram_evidence() -> MetricInsightEvidence {
        MetricInsightEvidence {
            metric_name: Some("http.server.duration".to_string()),
            unit: Some("s".to_string()),
            data_point_count: Some(2400.0),
            bucket_problem: Some(MetricBucketProblem::BelowSmallestBucket),
            bucket_share: Some(95.0),
            value_count: Some(2000.0),
            bound_count: Some(15.0),
            smallest_bound: Some(5.0),
            largest_bound: Some(10_000.0),
            has_default_bounds: Some(true),
            min_value: Some(0.012),
            max_value: Some(4.8),
            ..evidence(MetricInsightKind::HistogramBuckets)
        }
    }

    fn missing_evidence() -> MetricInsightEvidence {
        MetricInsightEvidence {
            span_count: Some(4200.0),
            failed_span_count: Some(12.0),
            top_operations: Some(vec![
                MetricTopOperation {
                    name: "GET /orders".to_string(),
                    span_count: 2000.0,
                },
                MetricTopOperation {
                    name: "POST /checkout".to_string(),
                    span_count: 900.0,
                },
            ]),
            sdk_language: Some("nodejs".to_string()),
            ..evidence(MetricInsightKind::MissingMetrics)
        }
    }

    fn request_evidence() -> MetricInsightEvidence {
        MetricInsightEvidence {
            span_count: Some(4200.0),
            failed_span_count: Some(12.0),
            served_protocols: Some(vec![
                MetricServedProtocol::Messaging,
                MetricServedProtocol::Http,
            ]),
            sent_metric_names: Some(vec![
                "queue.depth".to_string(),
                "job.{id}.duration".to_string(),
            ]),
            sent_metric_count: Some(7.0),
            top_operations: Some(vec![MetricTopOperation {
                name: "POST /orders".to_string(),
                span_count: 2000.0,
            }]),
            ..evidence(MetricInsightKind::MissingRequestMetrics)
        }
    }

    fn lines(evidence: &MetricInsightEvidence, service_name: &str) -> Vec<String> {
        build_metric_insight_detail(service_name, evidence)
            .split('\n')
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn a_look_reads_the_whole_clock_hour_before_the_one_it_runs_in() -> TestResult {
        let window = metric_insight_window(
            Utc.with_ymd_and_hms(2026, 10, 24, 10, 5, 0)
                .single()
                .ok_or("no such time")?,
        );
        assert_eq!(window.start_iso(), WINDOW_START);
        assert_eq!(window.end_iso(), WINDOW_END);
        let on_the_hour = metric_insight_window(
            Utc.with_ymd_and_hms(2026, 10, 24, 10, 0, 0)
                .single()
                .ok_or("no such time")?,
        );
        assert_eq!(on_the_hour.end_iso(), WINDOW_END);
        assert_eq!(
            MetricInsightKind::MissingRequestMetrics.insight_type(),
            "MetricMissingRequestMetrics"
        );
        Ok(())
    }

    #[test]
    fn the_code_s_attributes_are_not_the_resource_s_the_scope_s_or_oneuptime_s() {
        for key in ["user.id", "http.route", "Resource_thing"] {
            assert!(is_code_set_metric_attribute(key), "{key}");
        }
        for key in [
            "resource.service.instance.id",
            "Scope.version",
            "oneuptime.telemetry.service.id",
            "otel.metric.overflow",
            " ",
        ] {
            assert!(!is_code_set_metric_attribute(key), "{key}");
        }
    }

    #[test]
    fn metric_names_collapse_their_ids_leftmost_first() {
        assert_eq!(
            metric_name_pattern("job.8812.duration"),
            "job.{id}.duration"
        );
        assert_eq!(
            metric_name_pattern("Job.8812.Duration"),
            "job.{id}.duration"
        );
        assert_eq!(
            metric_name_pattern("tenant.6f1c2d3e-4a5b-4c6d-8e7f-001122334455.requests"),
            "tenant.{id}.requests"
        );
        assert_eq!(
            metric_name_pattern("cache.0123456789abcdef.hits"),
            "cache.{id}.hits"
        );
        assert_eq!(
            metric_name_pattern("orders_2026_10_24_total"),
            "orders_{id}_{id}_{id}_total"
        );
        for name in [
            "http2.server.requests",
            "api.v2.latency",
            "deadbeef.count",
            "s3.put.bytes",
            "http.server.request.duration",
        ] {
            assert_eq!(metric_name_pattern(name), name);
            assert!(!has_metric_name_id(&metric_name_pattern(name)));
        }
        assert!(has_metric_name_id("job.{id}.duration"));
        assert!(!has_metric_name_id(""));
        assert_eq!(
            metric_name_pattern("a.00000000-0000-4000-8000-000000000000.b"),
            "a.{id}.b"
        );
        // Fifteen hex characters are not a hex id, but the numbers in them are.
        assert_eq!(metric_name_pattern("x.0123456789abcde.y"), "x.{id}abcde.y");
        // A pattern holds no id, and reads the same read again.
        for name in ["1a2b3c4d5e6f7a8b9c", "{id}12", "--0011--ff", "/9/99/999"] {
            let pattern = metric_name_pattern(name);
            assert_eq!(metric_name_pattern(&pattern), pattern, "{name}");
        }
        // The worst text of its kind is read in time with its length.
        let long = "1a".repeat(200_000);
        assert_eq!(metric_name_pattern(&long), "{id}");
    }

    #[test]
    fn what_an_attribute_s_values_look_like() {
        let shapes = [
            ("42", MetricValueShape::Number),
            ("-3.5", MetricValueShape::Number),
            (uuid(7).as_str(), MetricValueShape::Uuid),
            (uuid(7).to_uppercase().as_str(), MetricValueShape::Uuid),
            ("0123456789abcdef", MetricValueShape::HexId),
            ("4bf92f3577b34da6a3ce929d0e0e4736", MetricValueShape::HexId),
            ("2026-10-24T09:00:00Z", MetricValueShape::Timestamp),
            ("2026-10-24 09:00", MetricValueShape::Timestamp),
            ("ada@example.com", MetricValueShape::Email),
            (" ada@example.com ", MetricValueShape::Email),
            ("/orders/8812", MetricValueShape::UrlWithIds),
            (
                "https://shop.example.com/orders/8812/items",
                MetricValueShape::UrlWithIds,
            ),
            (
                format!("/orders/{}", uuid(3)).as_str(),
                MetricValueShape::UrlWithIds,
            ),
            ("/orders", MetricValueShape::Text),
            ("/v2/orders", MetricValueShape::Text),
            ("checkout", MetricValueShape::Text),
            ("ada@localhost", MetricValueShape::Text),
            ("a@@example.com", MetricValueShape::Text),
            ("@example.com", MetricValueShape::Text),
            ("ada lovelace@example.com", MetricValueShape::Text),
        ]
        .map(|(value, shape)| (value.to_string(), shape));
        for (value, shape) in shapes {
            assert_eq!(metric_value_shape(&value), shape, "{value}");
        }
        // A value is cut before it is read.
        let digits = "1".repeat(METRIC_INSIGHT_MAX_VALUE_LENGTH);
        assert_eq!(
            metric_value_shape(&format!("{digits}x")),
            MetricValueShape::Number
        );
        assert_eq!(
            metric_value_shape(&format!("{}x", &digits[1..])),
            MetricValueShape::Text
        );

        let texts = |values: &[&str]| {
            values
                .iter()
                .map(|value| (*value).to_string())
                .collect::<Vec<_>>()
        };
        let mut uuids: Vec<String> = (0..7).map(uuid).collect();
        uuids.extend(texts(&["a", "b", "c"]));
        assert_eq!(dominant_metric_value_shape(&uuids), MetricValueShape::Uuid);
        assert_eq!(
            dominant_metric_value_shape(&texts(&[
                "1", "2", "3", "4", "5", "6", "a", "b", "c", "d"
            ])),
            MetricValueShape::Number
        );
        assert_eq!(
            dominant_metric_value_shape(&texts(&[
                "1", "2", "3", "4", "5", "a", "b", "c", "d", "e"
            ])),
            MetricValueShape::Mixed
        );
        assert_eq!(dominant_metric_value_shape(&[]), MetricValueShape::Mixed);
        assert_eq!(
            dominant_metric_value_shape(&texts(&["", "  "])),
            MetricValueShape::Mixed
        );
        // Only the first hundred values are read.
        let mut sample: Vec<String> = (0..METRIC_INSIGHT_VALUE_SAMPLE_SIZE)
            .map(|index| format!("plan-{}", char::from(b'a' + (index % 26) as u8)))
            .collect();
        sample.extend((0..1000).map(uuid));
        assert_eq!(dominant_metric_value_shape(&sample), MetricValueShape::Text);
        assert_eq!(
            METRIC_VALUE_SHAPES.map(|shape| describe_metric_value_shape(Some(shape))),
            [
                "numbers, such as IDs",
                "UUIDs",
                "hex IDs",
                "URLs or paths with IDs in them",
                "email addresses",
                "timestamps",
                "free text",
                "a mix of kinds",
            ]
        );
        assert_eq!(describe_metric_value_shape(None), "a mix of kinds");
    }

    #[test]
    fn a_look_reads_the_project_s_own_busiest_metrics_and_exploded_names() {
        let picked = pick_metrics_to_read(
            &[
                volume(
                    "http.server.request.count",
                    &SERVICE_F.to_uppercase(),
                    5000.0,
                ),
                volume("http.server.duration", SERVICE_A, 9000.0),
                volume("queue.depth", SERVICE_B, 999.0),
                volume("system.cpu.utilization", HOST, 100_000.0),
                volume("orders.created", SERVICE_C, 20_000.0),
                volume("", SERVICE_A, 30_000.0),
                volume("broken", SERVICE_A, f64::NAN),
                volume("orders.amount", SERVICE_B, 1000.0),
            ],
            &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
            &ids(&[SERVICE_C]),
        );
        assert_eq!(
            picked,
            [
                volume("http.server.duration", SERVICE_A, 9000.0),
                volume("http.server.request.count", SERVICE_F, 5000.0),
                volume("orders.amount", SERVICE_B, 1000.0),
            ]
        );
        // Ten at most, ties by name and then by service.
        let mut readings: Vec<MetricVolumeReading> = (0..12)
            .rev()
            .map(|index| volume(&format!("metric.{index:02}"), SERVICE_A, 2000.0))
            .collect();
        readings.push(volume("metric.00", SERVICE_B, 2000.0));
        let picked =
            pick_metrics_to_read(&readings, &ids(&[SERVICE_A, SERVICE_B]), &HashSet::new());
        let named: Vec<String> = picked
            .iter()
            .map(|reading| format!("{} {}", reading.metric_name, &reading.service_id[..1]))
            .collect();
        assert_eq!(
            named,
            [
                "metric.00 1",
                "metric.00 2",
                "metric.01 1",
                "metric.02 1",
                "metric.03 1",
                "metric.04 1",
                "metric.05 1",
                "metric.06 1",
                "metric.07 1",
                "metric.08 1",
            ]
        );

        let pattern = |service: &str, name_pattern: &str, names: f64| MetricNamePatternReading {
            service_id: service.to_string(),
            name_pattern: name_pattern.to_string(),
            name_count: names,
            data_point_count: 6000.0,
        };
        let picked = pick_exploded_name_patterns(
            &[
                pattern(SERVICE_A, "job.{id}.duration", 50.0),
                pattern(&SERVICE_F.to_uppercase(), "tenant.{id}.requests", 400.0),
                pattern(SERVICE_A, "job.duration", 600.0),
                pattern(SERVICE_B, "cache.{id}.hits", 49.0),
                pattern(SERVICE_C, "kept.{id}.out", 900.0),
                pattern(HOST, "disk.{id}.used", 900.0),
                pattern(SERVICE_A, "nan.{id}", f64::NAN),
            ],
            &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
            &ids(&[SERVICE_C]),
        );
        assert_eq!(
            picked,
            [
                pattern(SERVICE_F, "tenant.{id}.requests", 400.0),
                pattern(SERVICE_A, "job.{id}.duration", 50.0),
            ]
        );
    }

    #[test]
    fn the_code_s_attribute_with_the_most_values_past_the_gate_makes_it_high_cardinality(
    ) -> TestResult {
        let uuids: Vec<String> = (0..100).map(uuid).collect();
        let reading = read_high_cardinality_attributes(&[
            attribute("resource.service.instance.id", 50_000.0, &uuids),
            attribute("scope.version", 3000.0, &[]),
            attribute("oneuptime.telemetry.service.id", 9000.0, &[]),
            attribute(OTEL_METRIC_OVERFLOW_ATTRIBUTE, 2000.0, &[]),
            attribute("http.route", 40.0, &["/orders/:id".to_string()]),
            attribute("session.id", 4000.0, &[]),
            attribute("user.id", 12_000.0, &uuids),
            attribute("cart.id", 1200.0, &[]),
            attribute("request.path", 1000.0, &[]),
            attribute("trace.id", 999.0, &[]),
            attribute("order.id", 1100.0, &[]),
        ])
        .ok_or("no reading")?;
        assert_eq!(
            reading.attribute,
            MetricAttributeEvidence {
                key: "user.id".to_string(),
                value_count: 12_000.0
            }
        );
        assert_eq!(reading.value_shape, MetricValueShape::Uuid);
        let others: Vec<(&str, f64)> = reading
            .other_attributes
            .iter()
            .map(|attribute| (attribute.key.as_str(), attribute.value_count))
            .collect();
        assert_eq!(
            others,
            [
                ("session.id", 4000.0),
                ("cart.id", 1200.0),
                ("order.id", 1100.0)
            ]
        );
        assert_eq!(
            read_high_cardinality_attributes(&[
                attribute("resource.service.instance.id", 50_000.0, &[]),
                attribute("trace.id", 999.0, &[]),
                attribute("broken", f64::NAN, &[]),
            ]),
            None
        );
        let emails = ["ada@example.com".to_string(), "bob@example.com".to_string()];
        let tied = read_high_cardinality_attributes(&[
            attribute("b.key", 2000.0, &emails),
            attribute("a.key", 2000.0, &emails),
        ])
        .ok_or("no reading")?;
        assert_eq!(tied.attribute.key, "a.key");
        assert_eq!(tied.value_shape, MetricValueShape::Email);
        Ok(())
    }

    #[test]
    fn a_histogram_s_buckets_fit_its_values_or_not() -> TestResult {
        let with = |change: &dyn Fn(&mut MetricShapeReading)| {
            let mut reading = histogram();
            change(&mut reading);
            reading
        };
        assert_eq!(histogram_value_count(&histogram()), 2000.0);
        let cumulative = with(&|reading| {
            reading.temporality = "Cumulative".to_string();
            reading.count_sum = 90_000.0;
            reading.count_max = 1500.0;
        });
        assert_eq!(histogram_value_count(&cumulative), 1500.0);
        assert_eq!(
            histogram_value_count(&with(&|reading| reading.count_sum = -5.0)),
            0.0
        );
        assert_eq!(
            histogram_value_count(&with(&|reading| reading.count_sum = f64::NAN)),
            0.0
        );

        assert_eq!(
            read_histogram_buckets(&histogram()),
            Some(MetricHistogramBucketsReading {
                problem: MetricBucketProblem::BelowSmallestBucket,
                share: 95.0,
                value_count: 2000.0,
                bound_count: 15,
                smallest_bound: Some(5.0),
                largest_bound: Some(10_000.0),
                has_default_bounds: true,
            })
        );
        let mut counts = vec![0.0; 15];
        counts[0] = 1900.0;
        counts[1] = 100.0;
        let seconds = with(&|reading| {
            reading.bounds = SECONDS_BOUNDS.to_vec();
            reading.bucket_counts = counts.clone();
        });
        let reading = read_histogram_buckets(&seconds).ok_or("no reading")?;
        assert_eq!(reading.smallest_bound, Some(0.005));
        assert_eq!(reading.bound_count, 14);
        assert!(!reading.has_default_bounds);
        let mut above = vec![0.0; 15];
        above[13] = 100.0;
        above[14] = 1900.0;
        let milliseconds = with(&|reading| {
            reading.bounds = SECONDS_BOUNDS.to_vec();
            reading.bucket_counts = above.clone();
        });
        let reading = read_histogram_buckets(&milliseconds).ok_or("no reading")?;
        assert_eq!(reading.problem, MetricBucketProblem::AboveLargestBucket);
        assert_eq!((reading.share, reading.largest_bound), (95.0, Some(10.0)));
        assert_eq!(
            read_histogram_buckets(&with(&|reading| {
                reading.bounds = Vec::new();
                reading.bucket_counts = vec![2000.0];
            })),
            Some(MetricHistogramBucketsReading {
                problem: MetricBucketProblem::NoBuckets,
                share: 100.0,
                value_count: 2000.0,
                bound_count: 0,
                smallest_bound: None,
                largest_bound: None,
                has_default_bounds: false,
            })
        );
        let shares = |smallest: f64, next: f64| {
            let mut counts = vec![0.0; 16];
            counts[1] = smallest;
            counts[2] = next;
            read_histogram_buckets(&with(&|reading| {
                reading.bucket_counts = counts.clone();
                reading.count_sum = 1000.0;
            }))
        };
        assert_eq!(
            shares(900.0, 100.0).map(|reading| reading.share),
            Some(90.0)
        );
        assert_eq!(shares(899.0, 101.0), None);
        // Values of zero are read as zero, whatever bucket they fall in.
        let mut zeros = vec![0.0; 16];
        zeros[0] = 1900.0;
        zeros[1] = 50.0;
        zeros[2] = 50.0;
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.bucket_counts = zeros.clone())),
            None
        );
        // Not fewer than 1,000 values, nor another kind of metric.
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.count_sum = 999.0)),
            None
        );
        for point_type in ["Sum", "Gauge", "ExponentialHistogram", "Summary"] {
            assert_eq!(
                read_histogram_buckets(&with(
                    &|reading| reading.point_type = point_type.to_string()
                )),
                None
            );
        }
        // Not when its points do not hold together.
        assert_eq!(
            read_histogram_buckets(&with(&|reading| {
                reading.bounds = vec![5.0, 1.0, 10.0];
                reading.bucket_counts = vec![1900.0, 50.0, 50.0, 0.0];
            })),
            None
        );
        assert_eq!(
            read_histogram_buckets(&with(&|reading| {
                reading.bucket_counts.pop();
            })),
            None
        );
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.bucket_counts[2] = -100.0)),
            None
        );
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.bucket_counts = vec![0.0; 16])),
            None
        );
        assert_eq!(
            read_histogram_buckets(&with(&|reading| reading.bounds[0] = f64::NAN)),
            None
        );

        let busier = with(&|reading| reading.data_point_count = 60.0);
        let readings = [
            with(&|reading| {
                reading.point_type = "Sum".to_string();
                reading.data_point_count = 900.0;
            }),
            with(&|reading| reading.data_point_count = 40.0),
            busier.clone(),
        ];
        assert_eq!(pick_histogram_reading(&readings), Some(&busier));
        assert_eq!(
            pick_histogram_reading(&[with(&|reading| reading.point_type = "Gauge".to_string())]),
            None
        );
        assert!(has_metric_overflow(&[
            histogram(),
            with(&|reading| reading.overflow_data_point_count = 3.0)
        ]));
        assert!(!has_metric_overflow(&[histogram()]));
        assert!(!has_metric_overflow(&[with(&|reading| reading
            .overflow_data_point_count =
            f64::NAN)]));
        Ok(())
    }

    #[test]
    fn busy_services_with_no_metrics_or_none_for_their_requests() {
        let traffic = |service: &str, spans: f64| MetricServiceTraffic {
            service_id: service.to_string(),
            span_count: spans,
            failed_span_count: 12.0,
        };
        let picked = pick_services_missing_metrics(
            &[
                traffic(SERVICE_A, 4200.0),
                traffic(&SERVICE_F.to_uppercase(), 9000.0),
                traffic(SERVICE_B, 999.0),
                traffic(SERVICE_C, 50_000.0),
                traffic(HOST, 90_000.0),
            ],
            &ids(&[SERVICE_A, SERVICE_B, SERVICE_C, SERVICE_F]),
            &ids(&[SERVICE_A]),
            &ids(&[SERVICE_C]),
        );
        assert_eq!(picked, [traffic(SERVICE_F, 9000.0)]);

        let candidates = pick_services_missing_request_metrics(
            &[
                traffic(SERVICE_A, 4200.0),
                traffic(SERVICE_B, 5000.0),
                traffic(SERVICE_F, 3000.0),
            ],
            &ids(&[SERVICE_A, SERVICE_B, SERVICE_F]),
            &[
                volume("job.8812.duration", SERVICE_A, 10.0),
                volume("job.9123.duration", SERVICE_A, 20.0),
                volume("queue.depth", SERVICE_A, 500.0),
                // A request metric, by its Prometheus name: SERVICE_B records its requests.
                volume("http_server_request_duration_seconds", SERVICE_B, 900.0),
                volume("queue.depth", SERVICE_B, 900.0),
            ],
            &HashSet::new(),
        );
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].traffic.service_id, SERVICE_A);
        assert_eq!(
            candidates[0].metric_names,
            ["queue.depth", "job.{id}.duration"]
        );
        assert_eq!(candidates[0].metric_count, 3);
        for name in [
            "http.server.request.duration",
            "HTTP.Server.Duration",
            "rpc.server.duration",
            "grpc_server_handled_total",
            "messaging.process.duration",
            "traces.span.metrics.calls",
            "traces_span_metrics_duration_bucket",
            "traces_spanmetrics_calls_total",
        ] {
            assert!(is_request_metric_name(name), "{name}");
        }
        for name in ["http.client.duration", "queue.depth", ""] {
            assert!(!is_request_metric_name(name), "{name}");
        }

        let served = MetricServedSpansReading {
            sampled_span_count: 1000.0,
            http_server_span_count: 100.0,
            rpc_server_span_count: 99.0,
            messaging_consumer_span_count: 400.0,
        };
        let protocols = read_served_protocols(Some(&served));
        assert_eq!(
            protocols,
            [MetricServedProtocol::Http, MetricServedProtocol::Messaging]
        );
        assert!(read_served_protocols(None).is_empty());
        assert_eq!(
            missing_request_metric_names(&protocols),
            ["http.server.request.duration", "messaging.process.duration"]
        );
        assert_eq!(
            describe_served_protocols(&protocols),
            "HTTP requests and messages"
        );
        assert_eq!(
            describe_served_protocols(&METRIC_INSIGHT_SERVED_PROTOCOLS),
            "HTTP requests, RPC calls and messages"
        );
        assert_eq!(describe_served_protocols(&[]), "requests");
    }

    #[test]
    fn a_finding_s_identity_is_its_kind_its_service_and_its_metric() {
        let upper = SERVICE_A.to_uppercase();
        assert_eq!(
            metric_insight_fingerprint(
                MetricInsightKind::HighCardinality,
                &upper,
                Some(MetricCardinalityShape::Attribute),
                Some(" HTTP.Server.Request.Count "),
                None
            ),
            format!("metric-high-cardinality:{SERVICE_A}:attribute:http.server.request.count")
        );
        assert_eq!(
            metric_insight_fingerprint(
                MetricInsightKind::HighCardinality,
                SERVICE_A,
                Some(MetricCardinalityShape::Name),
                None,
                Some("job.{id}.duration")
            ),
            format!("metric-high-cardinality:{SERVICE_A}:name:job.{{id}}.duration")
        );
        assert_eq!(
            metric_insight_fingerprint(
                MetricInsightKind::HistogramBuckets,
                SERVICE_A,
                None,
                Some("http.server.duration"),
                None
            ),
            format!("metric-histogram-buckets:{SERVICE_A}:http.server.duration")
        );
        assert_eq!(
            metric_insight_fingerprint(
                MetricInsightKind::MissingMetrics,
                SERVICE_A,
                None,
                Some("x"),
                None
            ),
            format!("metric-missing-metrics:{SERVICE_A}")
        );
        assert_eq!(
            metric_insight_fingerprint(
                MetricInsightKind::MissingRequestMetrics,
                SERVICE_A,
                None,
                None,
                None
            ),
            format!("metric-missing-request-metrics:{SERVICE_A}")
        );
    }

    #[test]
    fn findings_say_numbers_as_node_said_them() {
        assert_eq!(format_metric_percent(98.4), "98%");
        assert_eq!(format_metric_percent(100.0), "100%");
        assert_eq!(format_metric_percent(97.5), "98%");
        assert_eq!(format_metric_percent(5.44), "5.4%");
        assert_eq!(format_metric_percent(0.75), "0.8%");
        assert_eq!(format_metric_percent(f64::NAN), "0%");
        assert_eq!(format_metric_number(10_000.0), "10,000");
        assert_eq!(format_metric_number(-2500.0), "-2,500");
        assert_eq!(format_metric_number(2.5), "2.5");
        assert_eq!(format_metric_number(7.125), "7.13");
        assert_eq!(format_metric_number(0.005), "0.005");
        assert_eq!(format_metric_number(0.0021345), "0.00213");
        assert_eq!(format_metric_number(0.0), "0");
        assert_eq!(format_metric_number(f64::NAN), "0");
        assert_eq!(format_metric_number(f64::INFINITY), "0");
        assert_eq!(describe_telemetry_sdk_language("nodejs"), "Node.js");
        assert_eq!(describe_telemetry_sdk_language(" Python "), "Python");
        assert_eq!(describe_telemetry_sdk_language("dotnet"), ".NET");
        assert_eq!(describe_telemetry_sdk_language("cpp"), "C++");
        assert_eq!(describe_telemetry_sdk_language("webjs"), "Browser JS");
        assert_eq!(describe_telemetry_sdk_language("cobol"), "cobol");
        assert_eq!(describe_telemetry_sdk_language(""), "");
    }

    #[test]
    fn what_a_finding_is_called_and_how_severe_it_is() {
        let titled = |evidence: &MetricInsightEvidence| metric_insight_title(evidence, "checkout");
        assert_eq!(
            titled(&attribute_evidence()),
            "http.server.request.count in checkout records 12,000 different user.id values an hour"
        );
        assert_eq!(
            titled(&name_evidence()),
            "checkout sends 1,234 metrics named like job.{id}.duration"
        );
        assert_eq!(
            titled(&histogram_evidence()),
            "http.server.duration in checkout puts 95% of its values in its smallest bucket"
        );
        assert_eq!(
            titled(&MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::AboveLargestBucket),
                bucket_share: Some(97.5),
                ..histogram_evidence()
            }),
            "http.server.duration in checkout puts 98% of its values above its largest bucket"
        );
        assert_eq!(
            titled(&MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::NoBuckets),
                ..histogram_evidence()
            }),
            "http.server.duration in checkout is a histogram with no buckets"
        );
        assert_eq!(
            titled(&missing_evidence()),
            "checkout sends traces but no metrics"
        );
        assert_eq!(
            titled(&request_evidence()),
            "checkout sends no metrics for the HTTP requests and messages it handles"
        );
        assert_eq!(
            metric_insight_title(&attribute_evidence(), ""),
            "http.server.request.count records 12,000 different user.id values an hour"
        );
        assert_eq!(
            metric_insight_title(&name_evidence(), ""),
            "A service sends 1,234 metrics named like job.{id}.duration"
        );
        assert_eq!(
            metric_insight_title(&missing_evidence(), ""),
            "A service sends traces but no metrics"
        );

        let names = |count: f64| MetricInsightEvidence {
            name_count: Some(count),
            ..name_evidence()
        };
        assert_eq!(metric_insight_severity(&names(499.0)), "Medium");
        assert_eq!(metric_insight_severity(&names(500.0)), "High");
        let values = |count: f64, overflow: bool| MetricInsightEvidence {
            attribute_value_count: Some(count),
            has_overflow: Some(overflow),
            ..attribute_evidence()
        };
        assert_eq!(metric_insight_severity(&values(9999.0, false)), "Medium");
        assert_eq!(metric_insight_severity(&values(10_000.0, false)), "High");
        assert_eq!(metric_insight_severity(&values(1000.0, true)), "High");
        assert_eq!(metric_insight_severity(&histogram_evidence()), "Medium");
        assert_eq!(metric_insight_severity(&missing_evidence()), "Low");
        assert_eq!(metric_insight_severity(&request_evidence()), "Low");
    }

    #[test]
    fn what_the_problem_is_in_sentences() {
        assert_eq!(
            describe_metric_problem(&attribute_evidence()),
            "Over the last hour its attribute user.id took 12,000 different values, which look like UUIDs. Every value makes a series of its own, so the metric costs more to store and its charts and monitors slow down."
        );
        assert!(describe_metric_problem(&MetricInsightEvidence {
            has_overflow: Some(true),
            ..attribute_evidence()
        })
        .contains(" The SDK already folds its new series into one overflow series (otel.metric.overflow), so its numbers are wrong as well as costly."));
        assert_eq!(
            describe_metric_problem(&name_evidence()),
            "Over the last hour it sent 1,234 metrics whose names differ only by an ID, all named like job.{id}.duration (56,000 data points together). Each ID makes a metric of its own."
        );
        assert_eq!(
            describe_metric_problem(&histogram_evidence()),
            "Over the last hour 95% of its values were at or below 5, its smallest bucket's bound, so its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were. The values it recorded ranged from 0.012 to 4.8. Its buckets are the OpenTelemetry SDKs' default ones, made for milliseconds."
        );
        assert_eq!(
            describe_metric_problem(&MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::AboveLargestBucket),
                largest_bound: Some(10.0),
                has_default_bounds: Some(false),
                min_value: None,
                ..histogram_evidence()
            }),
            "Over the last hour 95% of its values were above 10, its largest bucket's bound, so its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were."
        );
        assert_eq!(
            describe_metric_problem(&MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::NoBuckets),
                bucket_share: Some(100.0),
                bound_count: Some(0.0),
                has_default_bounds: Some(false),
                ..histogram_evidence()
            }),
            "It has no bucket bounds, so every value it recorded over the last hour went into one bucket and its percentiles cannot be told apart: every chart and monitor reads the same number whatever the values were. The values it recorded ranged from 0.012 to 4.8."
        );
        assert_eq!(
            describe_metric_problem(&missing_evidence()),
            "It sent 4,200 spans over the last hour and has never sent a metric, so nothing charts or alerts on its request rate, errors or latency over time without reading every span. Its busiest operations: GET /orders (2,000), POST /checkout (900)."
        );
        assert!(!describe_metric_problem(&MetricInsightEvidence {
            top_operations: Some(Vec::new()),
            ..missing_evidence()
        })
        .contains("busiest"));
        assert_eq!(
            describe_metric_problem(&request_evidence()),
            "It sent 4,200 spans over the last hour, and 7 metrics of its own, but has never sent a request metric for the HTTP requests and messages it handles: none of the ones OpenTelemetry's semantic conventions name (http.server.request.duration, messaging.process.duration), nor span metrics recorded from its traces. So nothing charts or alerts on its request rate, errors or latency over time without reading every span. Its busiest requests: POST /orders (2,000)."
        );
    }

    #[test]
    fn the_evidence_a_person_reads_on_the_finding() {
        assert_eq!(
            lines(&attribute_evidence(), "checkout"),
            [
                "**High-cardinality metric in checkout**",
                "",
                "- Metric: `http.server.request.count`",
                "- Unit: `{request}`",
                "- In the last hour: 48,000 data points",
                "- Attribute: `user.id`, 12,000 different values",
                "- Its values look like: UUIDs",
                "- Also with many values: `session.id` (4,000)",
                "- Every value makes a series of its own: it costs more to store, and its charts and monitors slow down",
            ]
        );
        assert!(lines(
            &MetricInsightEvidence {
                has_overflow: Some(true),
                other_attributes: Some(Vec::new()),
                ..attribute_evidence()
            },
            "checkout"
        )
        .contains(&"- The SDK already folds new series into one overflow series (`otel.metric.overflow`): its numbers are wrong".to_string()));
        assert_eq!(
            lines(&name_evidence(), "checkout"),
            [
                "**Metric names with IDs in checkout**",
                "",
                "- Names like: `job.{id}.duration`",
                "- In the last hour: 1,234 such names, 56,000 data points",
                "- An ID in a metric's name makes a new metric for each value",
            ]
        );
        assert_eq!(
            lines(&histogram_evidence(), "checkout"),
            [
                "**Histogram buckets that do not fit in checkout**",
                "",
                "- Metric: `http.server.duration`",
                "- Unit: `s`",
                "- In the last hour: 2,400 data points",
                "- 95% of its values were at or below 5, its smallest bucket's bound",
                "- Values recorded: from 0.012 to 4.8",
                "- Buckets: 15 bounds, from 5 to 10,000 - the OpenTelemetry SDKs' default ones, made for milliseconds",
                "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
            ]
        );
        assert_eq!(
            lines(
                &MetricInsightEvidence {
                    bucket_problem: Some(MetricBucketProblem::NoBuckets),
                    bucket_share: Some(100.0),
                    bound_count: Some(0.0),
                    smallest_bound: None,
                    largest_bound: None,
                    has_default_bounds: Some(false),
                    min_value: None,
                    max_value: None,
                    unit: None,
                    ..histogram_evidence()
                },
                "checkout"
            ),
            [
                "**Histogram buckets that do not fit in checkout**",
                "",
                "- Metric: `http.server.duration`",
                "- In the last hour: 2,400 data points",
                "- It records every value into one bucket: it has no bucket bounds at all",
                "- Its percentiles cannot be told apart: every chart and monitor reads the same number",
            ]
        );
        let bounds = |count: f64, smallest: f64, largest: f64| {
            lines(
                &MetricInsightEvidence {
                    bound_count: Some(count),
                    smallest_bound: Some(smallest),
                    largest_bound: Some(largest),
                    has_default_bounds: Some(false),
                    ..histogram_evidence()
                },
                "checkout",
            )
        };
        assert!(bounds(1.0, 5.0, 5.0).contains(&"- Buckets: 1 bound, up to 5".to_string()));
        assert!(bounds(2.0, 0.5, 0.5).contains(&"- Buckets: 2 bounds, up to 0.5".to_string()));
        assert!(bounds(14.0, 0.005, 10.0)
            .contains(&"- Buckets: 14 bounds, from 0.005 to 10".to_string()));
        assert_eq!(
            lines(&missing_evidence(), "checkout"),
            [
                "**Missing metrics in checkout**",
                "",
                "- In the last hour: 4,200 spans, 12 failed",
                "- No metric has ever arrived from this service",
                "- Busiest operations: `GET /orders` (2,000), `POST /checkout` (900)",
                "- Telemetry SDK: Node.js",
                "- Without metrics, nothing charts or alerts on its request rate, errors or latency over time",
            ]
        );
        assert_eq!(
            lines(&request_evidence(), "checkout"),
            [
                "**Missing request metrics in checkout**",
                "",
                "- In the last hour: 4,200 spans, 12 failed",
                "- It handles: HTTP requests and messages",
                "- Metrics it sent in the last hour: 7, such as `queue.depth`, `job.{id}.duration`",
                "- Request metrics it has never sent: `http.server.request.duration`, `messaging.process.duration`",
                "- Busiest requests: `POST /orders` (2,000)",
                "- Without request metrics, nothing charts or alerts on its request rate, errors or latency over time",
            ]
        );
        // Whatever the service sent cannot start emphasis.
        assert!(lines(
            &MetricInsightEvidence {
                sdk_language: Some("my_sdk*".to_string()),
                ..missing_evidence()
            },
            "checkout"
        )
        .contains(&"- Telemetry SDK: my_sdk\\*".to_string()));
        let detail = lines(
            &MetricInsightEvidence {
                metric_name: Some("a`b*c".to_string()),
                attribute_key: Some("x_y".to_string()),
                ..attribute_evidence()
            },
            "check*out <b>",
        );
        assert_eq!(
            detail[0],
            "**High-cardinality metric in check\\*out \\<b>**"
        );
        assert!(
            detail.contains(&"- Metric: `` a`b*c ``".to_string()),
            "{detail:?}"
        );
        assert!(detail.contains(&"- Attribute: `x_y`, 12,000 different values".to_string()));
    }

    #[test]
    fn what_oneuptime_asks_the_ai_and_what_the_task_is_given() {
        let titled = |evidence: &MetricInsightEvidence, service: &str| {
            metric_fix_request_title(evidence, service)
        };
        assert_eq!(
            titled(&attribute_evidence(), "checkout"),
            "Stop recording user.id on http.server.request.count in checkout"
        );
        assert_eq!(
            titled(&name_evidence(), "checkout"),
            "Take the IDs out of checkout's metric names like job.{id}.duration"
        );
        assert_eq!(
            titled(&histogram_evidence(), "checkout"),
            "Fix the buckets of http.server.duration in checkout"
        );
        assert_eq!(
            titled(&missing_evidence(), "checkout"),
            "Add metrics to checkout"
        );
        assert_eq!(
            titled(&request_evidence(), "checkout"),
            "Add request metrics to checkout"
        );
        assert_eq!(
            titled(
                &MetricInsightEvidence {
                    metric_name: None,
                    ..histogram_evidence()
                },
                ""
            ),
            "Fix the buckets of this metric"
        );
        assert_eq!(
            titled(&missing_evidence(), ""),
            "Add metrics to this service"
        );

        let message: Vec<String> =
            build_metric_fix_request_message(&attribute_evidence(), "checkout", true)
                .split('\n')
                .map(str::to_string)
                .collect();
        assert_eq!(
            message,
            [
                "Stop recording user.id on http.server.request.count in checkout".to_string(),
                String::new(),
                format!(
                    "OneUptime found this in the service's metrics on its own. {}",
                    describe_metric_problem(&attribute_evidence())
                ),
                String::new(),
                "Find where the code records this metric and stop putting user.id on it: drop it, or record a value with a few possible values in its place (a tier, a type or a region rather than an ID). If the value helps when debugging, put it on the span or the log line instead, where one value per request costs nothing. Keep the metric's name and its other attributes as they are, and update the tests that check its attributes. If this metric is recorded by a library, an agent or a collector configured outside this repository, say where and change nothing.".to_string(),
            ]
        );
        let asked = build_metric_fix_request_message(&attribute_evidence(), "checkout", false);
        assert!(!asked.contains("on its own"));
        assert!(!asked.contains("change nothing"));
        assert_eq!(
            asked.split('\n').nth(2),
            Some(describe_metric_problem(&attribute_evidence()).as_str())
        );
        let ask = |shape: MetricValueShape| {
            build_metric_fix_request_message(
                &MetricInsightEvidence {
                    value_shape: Some(shape),
                    ..attribute_evidence()
                },
                "checkout",
                false,
            )
        };
        assert!(ask(MetricValueShape::UrlWithIds).contains(
            "stop putting user.id on it: record the route template (http.route) instead of the URL."
        ));
        assert!(ask(MetricValueShape::Timestamp).contains(
            "stop putting user.id on it: drop it, since every data point already has its time."
        ));
        for shape in [MetricValueShape::Text, MetricValueShape::Mixed] {
            assert!(ask(shape).contains("drop it, or bucket it into a few possible values."));
        }
        let below = build_metric_fix_request_message(&histogram_evidence(), "checkout", false);
        assert!(below.contains("the OpenTelemetry semantic conventions' boundaries (0.005, 0.01, 0.025, 0.05, 0.075, 0.1, 0.25, 0.5, 0.75, 1, 2.5, 5, 7.5, 10)"));
        assert!(below.contains("so the metric's unit, its values and its buckets agree"));
        let none = build_metric_fix_request_message(
            &MetricInsightEvidence {
                bucket_problem: Some(MetricBucketProblem::NoBuckets),
                ..histogram_evidence()
            },
            "checkout",
            false,
        );
        assert!(none.contains("give it explicit bucket boundaries"));
        assert!(!none.contains("semantic conventions' boundaries"));
        let missing = build_metric_fix_request_message(&missing_evidence(), "checkout", true);
        assert!(missing.contains("Set up the OpenTelemetry metrics SDK in this service and export its metrics to OneUptime the way its traces are exported now (the same endpoint, headers and service.name)."));
        assert!(missing.contains("If this service's metrics are recorded somewhere other than this repository, or reach OneUptime another way, say where and change nothing."));
        let requests = build_metric_fix_request_message(&request_evidence(), "checkout", true);
        assert!(requests.contains("recorded for every request: http.server.request.duration for its HTTP requests (with http.request.method, http.route and http.response.status_code) and messaging.process.duration for its messages (with messaging.system, messaging.destination.name and messaging.operation.name)."), "{requests}");
        assert!(requests.contains("a collector's span metrics, an agent, a proxy in front of it"));

        let note = |evidence: &MetricInsightEvidence| {
            build_metric_fix_evidence_note(evidence)
                .split('\n')
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        let window = format!("Window: {WINDOW_START} to {WINDOW_END}");
        assert_eq!(
            note(&MetricInsightEvidence {
                has_overflow: Some(true),
                ..attribute_evidence()
            }),
            [
                "Metric: http.server.request.count",
                "Unit: {request}",
                &window,
                "Data points in the window: 48,000",
                "Attribute: user.id, 12,000 different values, which look like UUIDs",
                "Also many values: session.id (4,000)",
                "The SDK folds new series into its overflow series (otel.metric.overflow).",
            ]
        );
        assert_eq!(
            note(&name_evidence()),
            [
                window.as_str(),
                "Data points in the window: 56,000",
                "Names like: job.{id}.duration (1,234 names; {id} stands for the part that changes)",
            ]
        );
        assert_eq!(
            note(&histogram_evidence()),
            [
                "Metric: http.server.duration",
                "Unit: s",
                &window,
                "Data points in the window: 2,400",
                "95% of its values were at or below 5, its smallest bucket's bound",
                "Values recorded: from 0.012 to 4.8",
                "Buckets: 15 bounds, from 5 to 10,000 (the OpenTelemetry SDKs' default buckets)",
            ]
        );
        assert_eq!(
            note(&missing_evidence()),
            [
                window.as_str(),
                "Spans in the window: 4,200",
                "Failed spans: 12",
                "Busy operation: GET /orders (2,000 spans)",
                "Busy operation: POST /checkout (900 spans)",
                "Telemetry SDK language: nodejs",
            ]
        );
        assert_eq!(
            note(&request_evidence()),
            [
                window.as_str(),
                "Spans in the window: 4,200",
                "Failed spans: 12",
                "It handles: HTTP requests and messages",
                "Metrics it sent in the window: 7 (queue.depth, job.{id}.duration)",
                "Request metrics it never sent: http.server.request.duration, messaging.process.duration",
                "Busy request: POST /orders (2,000 spans)",
            ]
        );
    }

    #[test]
    fn the_evidence_reads_back_as_it_was_kept() {
        for evidence in [
            attribute_evidence(),
            name_evidence(),
            histogram_evidence(),
            missing_evidence(),
            request_evidence(),
        ] {
            assert_eq!(
                MetricInsightEvidence::from_json(&evidence.to_json()),
                Some(evidence)
            );
        }
        assert_eq!(
            MetricInsightEvidence::from_json(&json!({ "kind": "Drift", "serviceId": SERVICE_A })),
            None
        );
        assert_eq!(
            MetricInsightEvidence::from_json(&json!({ "kind": "MissingMetrics" })),
            None
        );
        let kept = request_evidence().to_json();
        assert_eq!(kept["servedProtocols"], json!(["Messaging", "Http"]));
        assert_eq!(kept["windowStartTime"], json!(WINDOW_START));
        // Read back in their order.
        assert_eq!(
            request_evidence().served_protocols(),
            [MetricServedProtocol::Http, MetricServedProtocol::Messaging]
        );
    }
}
