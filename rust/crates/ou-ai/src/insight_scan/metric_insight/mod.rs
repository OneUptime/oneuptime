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

mod evidence_and_text;
#[cfg(test)]
mod tests;

pub use evidence_and_text::*;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Value};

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
pub(super) const SPAN_METRICS_NAMESPACE: &str = "traces.span.metrics";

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
    pub(super) const fn phrase(self) -> &'static str {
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

pub(super) const METRIC_VALUE_SHAPES: [MetricValueShape; 8] = [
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

pub(super) fn read_id(id: &str) -> String {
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

pub(super) fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

/// The id at `start` of a lower-cased name, as `METRIC_NAME_ID_PATTERN` matches it leftmost-first:
/// its byte length.
pub(super) fn name_id_at(bytes: &[u8], start: usize) -> Option<usize> {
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
pub(super) fn holds_id(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    let bytes = lowered.as_bytes();
    (0..bytes.len()).any(|index| name_id_at(bytes, index).is_some())
}

pub(super) fn is_number_value(value: &str) -> bool {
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

pub(super) fn is_uuid_value(value: &str) -> bool {
    let lowered = value.to_ascii_lowercase();
    lowered.len() == 36 && name_id_at(lowered.as_bytes(), 0) == Some(36)
}

pub(super) fn is_hex_value(value: &str) -> bool {
    value.len() >= 16 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(super) fn is_timestamp_value(value: &str) -> bool {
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
    pub(super) fn to_json(&self) -> Value {
        json!({ "key": self.key, "valueCount": number(self.value_count) })
    }

    pub(super) fn from_json(value: &Value) -> Option<Self> {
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

pub(super) fn is_same_bounds(bounds: &[f64], expected: &[f64]) -> bool {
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
pub(super) fn list_in_words(items: &[String]) -> String {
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
