//! A CloudWatch Metric Stream's Firehose records, shaped as a connection's read stores them
//! (Node's `FeatureSet/Telemetry/Utils/AwsFirehose/CloudWatchMetricStream.ts` and
//! `FirehoseRecords.ts`, #15723).
//!
//! - Decodes both CloudWatch Metric Streams output formats into OTLP `ResourceMetrics`:
//!   - **OpenTelemetry 1.0**: varint-length-delimited `ExportMetricsServiceRequest` protobuf
//!     frames (including records whose first varint byte happens to be `0x7b` / `'{'`).
//!   - **JSON**: one JSON object per line (`account_id`, `region`, `namespace`, `metric_name`,
//!     `dimensions`, `timestamp`, `value { min, max, sum, count, p99, ... }`, `unit`), turned into
//!     the exact OpenTelemetry 1.0 `Summary` shape (`amazonaws.com/<namespace>/<metric>`,
//!     `Namespace`, `MetricName`, `Dimensions` kvlist).
//! - Stamps every resource with the connection's `service.name`, `cloud.provider = "aws"`, and
//!   `oneuptime.cloud.connection.id` first, dropping any forged values.
//! - Shapes the whole delivery at once (`shape_streamed_metrics`):
//!   - Drops key metrics left to the read (`streamed_since == None` or not carried by the
//!     delivery's `AwsStreamStack`), so no metric is written in two shapes.
//!   - Filters key metrics with `only_dimension_values` (e.g. Network Firewall `Engine`, Glue
//!     `JobRunId = ALL`) before choosing each resource's fewest-dimension series.
//!   - Keeps each resource's own aggregate (fewest dimensions across this delivery and the last
//!     hour in `StreamedSeriesMemory`), dropping per-alias/per-zone splits for both key metrics
//!     and every-metric summaries.
//!   - Converts carried key metrics from `Summary` to `Gauge` in the read's statistic (`Average`,
//!     `Sum`, `Maximum`, `Minimum`, `SampleCount`) and unit, at the minute's start time, while
//!     emitting `StreamedReadingMinute`s for `CloudStreamReadings`.
//!   - Leaves non-key metrics as `Summary` (keeping account/namespace totals with no resource).

use crate::wire::read_json;
use chrono::{DateTime, Utc};
use ou_config::oldest_key_map::OldestKeyMap;
use ou_telemetry::auth::BudgetSignal;
use ou_telemetry::aws_catalog::{
    is_key_metric_series, is_key_metric_streamable, key_metric_of_stored_name, stored_metric_name,
    StoredAwsKeyMetric,
};
use ou_telemetry::aws_stream_stack::{does_aws_stream_stack_carry, AwsStreamStack};
use ou_telemetry::cloud_stream_readings::{to_streamed_reading_minute, StreamedReadingMinute};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::otlp_codec::{
    decode_metrics_protobuf, decoded_bytes, flatten_attributes, AnyValue, InstrumentationScope,
    KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData, OtlpResource, ProtoReader,
    QuantileValue, ResourceMetrics, ScopeMetrics, SummaryDataPoint,
};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Instrumentation scope name for Firehose JSON-format metric stream records
/// (`FIREHOSE_SCOPE_NAME`).
pub const FIREHOSE_SCOPE_NAME: &str = "oneuptime-aws-firehose";

/// How long the fewest dimensions of a resource's streamed series are remembered in-process
/// (`STREAMED_SERIES_MEMORY_MS`: 1 hour).
pub const STREAMED_SERIES_MEMORY_MS: i64 = 60 * 60 * 1000;

/// Maximum series remembered in [`StreamedSeriesMemory`] (`MAX_REMEMBERED_STREAMED_SERIES`).
pub const MAX_REMEMBERED_STREAMED_SERIES: usize = 20_000;

/// Maximum namespaces read from one resource (`readMetricResourceFacts`).
const MAX_RESOURCE_NAMESPACES: usize = 200;

fn kv_str(key: impl Into<String>, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: AnyValue::String(value.into()),
    }
}

fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn read_finite_number(value: Option<&Value>) -> Option<f64> {
    value.and_then(Value::as_f64).filter(|n| n.is_finite())
}

/// `"p99"` and `"p99.9"` as quantiles in `(0, 1)`; anything else is `None` (`readPercentile`).
fn read_percentile(key: &str) -> Option<f64> {
    let rest = key.strip_prefix('p')?;
    if rest.is_empty() {
        return None;
    }
    let value: f64 = rest.parse().ok()?;
    if !value.is_finite() || value <= 0.0 || value >= 100.0 {
        return None;
    }
    format!("{:.10}", value / 100.0).parse::<f64>().ok()
}

/// One decoded JSON-format metric line (`readJsonMetricUpdate`).
#[derive(Debug, Clone, PartialEq)]
pub struct JsonMetricUpdate {
    pub account_id: String,
    pub region: String,
    pub metric: OtlpMetric,
}

/// Translates one CloudWatch Metric Streams JSON update object into an OpenTelemetry 1.0
/// `Summary` metric (`readJsonMetricUpdate`). Returns `None` if the object is not a valid update.
pub fn read_json_metric_update(update: &Map<String, Value>) -> Option<JsonMetricUpdate> {
    let namespace = read_text(update.get("namespace"));
    let metric_name = read_text(update.get("metric_name"));
    let account_id = read_text(update.get("account_id"));
    let timestamp = read_finite_number(update.get("timestamp"))?;
    if namespace.is_empty() || metric_name.is_empty() || account_id.is_empty() {
        return None;
    }

    let empty_value = Map::new();
    let value = update
        .get("value")
        .and_then(Value::as_object)
        .unwrap_or(&empty_value);

    let mut quantiles = Vec::new();
    if let Some(min) = read_finite_number(value.get("min")) {
        quantiles.push(QuantileValue {
            quantile: 0.0,
            value: min,
        });
    }
    for (key, raw) in value {
        if let (Some(quantile), Some(qv)) = (read_percentile(key), read_finite_number(Some(raw))) {
            quantiles.push(QuantileValue {
                quantile,
                value: qv,
            });
        }
    }
    if let Some(max) = read_finite_number(value.get("max")) {
        quantiles.push(QuantileValue {
            quantile: 1.0,
            value: max,
        });
    }

    let mut dimensions = Vec::new();
    if let Some(raw_dims) = update.get("dimensions").and_then(Value::as_object) {
        for (key, raw_val) in raw_dims {
            let dim = read_text(Some(raw_val));
            if !dim.is_empty() {
                dimensions.push(kv_str(key, dim));
            }
        }
    }

    let time_ms = timestamp.trunc();
    let time_unix_nano = if time_ms > 0.0 {
        (time_ms as u64).saturating_mul(1_000_000)
    } else {
        0
    };
    let count = read_finite_number(value.get("count"))
        .filter(|n| *n >= 0.0)
        .map(|n| n.trunc() as u64)
        .unwrap_or(0);
    let sum = read_finite_number(value.get("sum")).unwrap_or(0.0);

    let metric = OtlpMetric {
        name: stored_metric_name(&namespace, &metric_name),
        description: String::new(),
        unit: read_text(update.get("unit")),
        data: OtlpMetricData::Summary(vec![SummaryDataPoint {
            attributes: vec![
                kv_str("Namespace", &namespace),
                kv_str("MetricName", &metric_name),
                KeyValue {
                    key: "Dimensions".to_string(),
                    value: AnyValue::KvList(dimensions),
                },
            ],
            start_time_unix_nano: 0,
            time_unix_nano,
            count,
            sum,
            quantile_values: quantiles,
            flags: 0,
        }]),
    };

    Some(JsonMetricUpdate {
        account_id,
        region: read_text(update.get("region")),
        metric,
    })
}

/// Decodes a CloudWatch Metric Streams JSON-format record into OTLP `ResourceMetrics` grouped by
/// `(account_id, region)` in first-seen order (`decodeJsonMetricRecord`). Non-update lines are
/// skipped in a single linear pass. Each update is counted in `unpacked`.
pub fn decode_json_metric_record(
    text: &str,
    unpacked: &mut Unpacked,
) -> Result<Vec<ResourceMetrics>, UnpackedTooLarge> {
    struct Place {
        account_id: String,
        region: String,
        metrics: Vec<OtlpMetric>,
    }

    let mut order: Vec<String> = Vec::new();
    let mut by_place: HashMap<String, Place> = HashMap::new();

    for raw_line in text.split('\n') {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let read = read_json(line.as_bytes(), &mut Unpacked::default())?;
        let Some(Value::Object(parsed)) = read else {
            continue;
        };
        let Some(update) = read_json_metric_update(&parsed) else {
            continue;
        };
        unpacked.records(1, 0)?;
        let key = format!("{}|{}", update.account_id, update.region);
        match by_place.get_mut(&key) {
            Some(place) => place.metrics.push(update.metric),
            None => {
                order.push(key.clone());
                by_place.insert(
                    key,
                    Place {
                        account_id: update.account_id,
                        region: update.region,
                        metrics: vec![update.metric],
                    },
                );
            }
        }
    }

    let resources = order
        .into_iter()
        .filter_map(|key| by_place.remove(&key))
        .map(|place| {
            let mut attrs = vec![
                kv_str("cloud.provider", "aws"),
                kv_str("cloud.account.id", &place.account_id),
            ];
            if !place.region.is_empty() {
                attrs.push(kv_str("cloud.region", &place.region));
            }
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: attrs,
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: FIREHOSE_SCOPE_NAME.to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics: place.metrics,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        });
    Ok(resources.collect())
}

/// Decodes a CloudWatch Metric Streams `opentelemetry1.0` binary record: varint-length-delimited
/// `ExportMetricsServiceRequest` protobuf frames (`decodeOpenTelemetryMetricRecord`).
///
/// Unlike naive sniffers, this does NOT reject payloads starting with `0x7b` (`'{'`), because a
/// 123-byte protobuf message starts with varint `123 == 0x7b`. Truncated frames fail cleanly.
/// What each frame takes is counted in `unpacked` before it is decoded.
pub fn decode_delimited_otlp_metrics(
    raw: &[u8],
    unpacked: &mut Unpacked,
) -> Result<Option<Vec<ResourceMetrics>>, UnpackedTooLarge> {
    let mut rest = raw;
    let mut all = Vec::new();
    while !rest.is_empty() {
        let Some((frame, after)) = split_frame(rest) else {
            return Ok(None);
        };
        rest = after;
        unpacked.add(decoded_bytes(BudgetSignal::Metrics, true, frame).unwrap_or(0))?;
        let Ok(request) = decode_metrics_protobuf(frame) else {
            return Ok(None);
        };
        all.extend(request.resource_metrics);
    }
    Ok((!all.is_empty()).then_some(all))
}

/// The first of the length-delimited frames in `raw`, and what follows it.
fn split_frame(raw: &[u8]) -> Option<(&[u8], &[u8])> {
    let length = usize::try_from(ProtoReader::new(raw).read_varint().ok()?).ok()?;
    // The last byte of a varint is below 128.
    let header = raw.iter().position(|byte| *byte < 0x80)? + 1;
    let (frame, after) = raw[header..].split_at_checked(length)?;
    (!frame.is_empty()).then_some((frame, after))
}

/// Splits concatenated JSON objects (e.g. CloudWatch Logs Firehose records without newlines) in
/// one linear pass (`readConcatenatedJson`).
pub fn read_concatenated_json(text: &str) -> Result<Vec<Value>, UnpackedTooLarge> {
    let mut docs = Vec::new();
    let mut unpacked = Unpacked::default();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut start: Option<usize> = None;
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;

    while i < bytes.len() {
        let b = bytes[i];
        if start.is_none() {
            if b == b'{' {
                start = Some(i);
                depth = 1;
                in_string = false;
                escaped = false;
            }
            i += 1;
            continue;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
        } else {
            match b {
                b'"' => in_string = true,
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        if let Some(s) = start.take() {
                            docs.extend(read_json(&bytes[s..=i], &mut unpacked)?);
                        }
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    Ok(docs)
}

/// Stamps the connection's `service.name`, `cloud.provider = "aws"`, and
/// `oneuptime.cloud.connection.id` first on `resource_metrics`, removing any forged values
/// (`stampConnection`).
pub fn stamp_connection(
    mut resource_metrics: ResourceMetrics,
    service_name: &str,
    connection_id: &str,
) -> ResourceMetrics {
    let mut resource = resource_metrics.resource.unwrap_or_default();
    let kept: Vec<KeyValue> = resource
        .attributes
        .into_iter()
        .filter(|kv| {
            kv.key != "service.name"
                && kv.key != "oneuptime.cloud.connection.id"
                && kv.key != "cloud.provider"
        })
        .collect();
    let mut stamped = Vec::with_capacity(3 + kept.len());
    stamped.push(kv_str("service.name", service_name));
    stamped.push(kv_str("cloud.provider", "aws"));
    stamped.push(kv_str("oneuptime.cloud.connection.id", connection_id));
    stamped.extend(kept);
    resource.attributes = stamped;
    resource_metrics.resource = Some(resource);
    resource_metrics
}

fn read_string_attr(attrs: &[KeyValue], key: &str) -> String {
    attrs
        .iter()
        .find(|kv| kv.key == key)
        .and_then(|kv| match &kv.value {
            AnyValue::String(s) => Some(s.trim().to_string()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Reads a datapoint's CloudWatch dimensions by name from its `Dimensions` kvlist
/// (`readDimensions`).
pub fn read_dimensions(attrs: &[KeyValue]) -> BTreeMap<String, String> {
    let mut dims = BTreeMap::new();
    for kv in attrs {
        if kv.key != "Dimensions" {
            continue;
        }
        if let AnyValue::KvList(entries) = &kv.value {
            for entry in entries {
                if let AnyValue::String(text) = &entry.value {
                    dims.insert(entry.key.clone(), text.trim().to_string());
                }
            }
        }
        break;
    }
    dims
}

/// Counts non-empty string entries in a datapoint's `Dimensions` kvlist (`countDimensions`).
pub fn count_dimensions(attrs: &[KeyValue]) -> usize {
    for kv in attrs {
        if kv.key != "Dimensions" {
            continue;
        }
        if let AnyValue::KvList(entries) = &kv.value {
            return entries
                .iter()
                .filter(|entry| matches!(&entry.value, AnyValue::String(s) if !s.trim().is_empty()))
                .count();
        }
        break;
    }
    0
}

/// Whether the connection's read writes this key metric rather than the stream
/// (`isLeftToTheRead`): either no stream writes it (`streamed_since == None`) or the delivery's
/// stack does not carry it.
pub fn is_left_to_the_read(stored_name: &str, stack: AwsStreamStack) -> bool {
    key_metric_of_stored_name(stored_name)
        .is_some_and(|found| !does_aws_stream_stack_carry(stack, found.metric))
}

fn read_quantile_value(dp: &SummaryDataPoint, target: f64) -> Option<f64> {
    dp.quantile_values
        .iter()
        .find(|entry| entry.quantile == target)
        .map(|entry| entry.value)
        .filter(|value| value.is_finite())
}

/// Computes the value of a minute's summary for the CloudWatch statistic the read reads
/// (`readStatisticValue`).
pub fn read_statistic_value(dp: &SummaryDataPoint, statistic: &str) -> Option<f64> {
    if dp.count == 0 || !dp.sum.is_finite() {
        return None;
    }
    let count = dp.count as f64;
    let single = (dp.count == 1).then_some(dp.sum);
    match statistic {
        "Average" => Some(dp.sum / count),
        "Sum" => Some(dp.sum),
        "Maximum" => read_quantile_value(dp, 1.0).or(single),
        "Minimum" => read_quantile_value(dp, 0.0).or(single),
        "SampleCount" => Some(count),
        _ => None,
    }
}

fn point_start_time_ns(start_time_unix_nano: u64, time_unix_nano: u64) -> u64 {
    if start_time_unix_nano > 0 {
        start_time_unix_nano
    } else {
        time_unix_nano
    }
}

fn time_ns_to_ms(ns: u64) -> Option<i64> {
    (ns > 0)
        .then(|| i64::try_from(ns / 1_000_000).ok())
        .flatten()
}

/// Facts read from one shaped `ResourceMetrics` (`MetricResourceFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricResourceFacts {
    pub account_id: String,
    pub region: String,
    pub namespaces: Vec<String>,
    pub datapoints: usize,
    pub newest_ms: Option<i64>,
}

/// Reads account, Region, CloudWatch namespaces, datapoint count, and newest minute from one
/// `ResourceMetrics` (`readMetricResourceFacts`).
pub fn read_metric_resource_facts(resource_metrics: &ResourceMetrics) -> MetricResourceFacts {
    let res_attrs = resource_metrics
        .resource
        .as_ref()
        .map(|r| r.attributes.as_slice())
        .unwrap_or(&[]);
    let mut facts = MetricResourceFacts {
        account_id: read_string_attr(res_attrs, "cloud.account.id"),
        region: read_string_attr(res_attrs, "cloud.region"),
        namespaces: Vec::new(),
        datapoints: 0,
        newest_ms: None,
    };
    let mut seen_ns = HashSet::new();

    let mut observe = |attrs: &[KeyValue], start_ns: u64, time_ns: u64| {
        facts.datapoints += 1;
        let ns = read_string_attr(attrs, "Namespace");
        if !ns.is_empty() && seen_ns.len() < MAX_RESOURCE_NAMESPACES && seen_ns.insert(ns.clone()) {
            facts.namespaces.push(ns);
        }
        if let Some(ms) = time_ns_to_ms(point_start_time_ns(start_ns, time_ns)) {
            if facts.newest_ms.is_none_or(|prev| ms > prev) {
                facts.newest_ms = Some(ms);
            }
        }
    };

    for sm in &resource_metrics.scope_metrics {
        for metric in &sm.metrics {
            match &metric.data {
                OtlpMetricData::Summary(pts) => {
                    for dp in pts {
                        observe(&dp.attributes, dp.start_time_unix_nano, dp.time_unix_nano);
                    }
                }
                OtlpMetricData::Gauge(pts)
                | OtlpMetricData::Sum {
                    data_points: pts, ..
                } => {
                    for dp in pts {
                        observe(&dp.attributes, dp.start_time_unix_nano, dp.time_unix_nano);
                    }
                }
                OtlpMetricData::Histogram {
                    data_points: pts, ..
                } => {
                    for dp in pts {
                        observe(&dp.attributes, dp.start_time_unix_nano, dp.time_unix_nano);
                    }
                }
                OtlpMetricData::ExponentialHistogram {
                    data_points: pts, ..
                } => {
                    for dp in pts {
                        observe(&dp.attributes, dp.start_time_unix_nano, dp.time_unix_nano);
                    }
                }
                OtlpMetricData::Empty => {}
            }
        }
    }

    facts
}

/// Process-local bounded memory of each connection's resources' fewest streamed dimensions
/// (`StreamedSeriesMemory`), so a split arriving in a later delivery within an hour is still
/// dropped.
#[derive(Debug, Default)]
pub struct StreamedSeriesMemory {
    entries: OldestKeyMap<String, (usize, i64)>,
}

impl StreamedSeriesMemory {
    /// Creates an empty memory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Remembered fewest dimensions for `key` if noted within [`STREAMED_SERIES_MEMORY_MS`].
    pub fn get(&self, key: &str, now: DateTime<Utc>) -> Option<usize> {
        let &(dimensions, at) = self.entries.get(key)?;
        if now.timestamp_millis() - at > STREAMED_SERIES_MEMORY_MS {
            return None;
        }
        Some(dimensions)
    }

    /// Notes what one delivery saw: fewer or equal dimensions replace and refresh; strictly more
    /// dimensions leave the remembered entry and its timestamp untouched.
    pub fn note(&mut self, key: String, dimensions: usize, now: DateTime<Utc>) {
        if let Some(remembered) = self.get(&key, now) {
            if remembered < dimensions {
                return;
            }
        }
        self.entries.remove(&key);
        while self.entries.len() >= MAX_REMEMBERED_STREAMED_SERIES {
            if self.entries.pop_oldest().is_none() {
                break;
            }
        }
        self.entries
            .insert(key, (dimensions, now.timestamp_millis()));
    }

    /// Current number of remembered series.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the memory is empty.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Clears all remembered entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

struct PointPlace {
    series_key: Option<String>,
    dimensions: usize,
    resource: Option<MonitoredResource>,
}

fn is_split(place: Option<&PointPlace>, fewest: &HashMap<String, usize>) -> bool {
    let Some(place) = place else {
        return false;
    };
    let Some(series_key) = place.series_key.as_deref() else {
        return false;
    };
    place.dimensions > fewest.get(series_key).copied().unwrap_or(usize::MAX)
}

/// Output of shaping one Firehose metric delivery (`shape_streamed_metrics`).
#[derive(Debug, Default)]
pub struct ShapedStreamDelivery {
    /// Shaped `ResourceMetrics` ready for OTLP ingest.
    pub resources: Vec<ResourceMetrics>,
    /// Per-minute health/headline reading summaries for `CloudStreamReadings`.
    pub reading_minutes: Vec<StreamedReadingMinute>,
}

/// Shapes one Firehose delivery's stamped `ResourceMetrics`: keeps each resource's own aggregate
/// once (without splits), converts carried key metrics to the read's `Gauge` shape and unit,
/// drops key metrics left to the read, and collects `StreamedReadingMinute`s for Valkey
/// (`shapeStreamedMetrics`).
pub fn shape_streamed_metrics(
    resources: Vec<ResourceMetrics>,
    connection_id: &str,
    now: DateTime<Utc>,
    memory: &mut StreamedSeriesMemory,
    stack: AwsStreamStack,
) -> ShapedStreamDelivery {
    // Pass 1: resolve every Summary datapoint to its resource and dimension count.
    let mut places: HashMap<(usize, usize, usize, usize), PointPlace> = HashMap::new();
    let mut delivery_fewest: HashMap<String, usize> = HashMap::new();

    for (rm_idx, rm) in resources.iter().enumerate() {
        let res_attrs = flatten_attributes(rm.resource.as_ref(), None, &[]);
        for (sm_idx, sm) in rm.scope_metrics.iter().enumerate() {
            for (m_idx, metric) in sm.metrics.iter().enumerate() {
                let OtlpMetricData::Summary(dps) = &metric.data else {
                    continue;
                };
                let series_filter = key_metric_of_stored_name(&metric.name)
                    .filter(|found| is_key_metric_streamable(found.metric))
                    .map(|found| found.metric)
                    .filter(|m| !m.only_dimension_values.is_empty());

                for (dp_idx, dp) in dps.iter().enumerate() {
                    let dimensions = count_dimensions(&dp.attributes);
                    if let Some(filter) = series_filter {
                        if !is_key_metric_series(filter, &read_dimensions(&dp.attributes)) {
                            places.insert(
                                (rm_idx, sm_idx, m_idx, dp_idx),
                                PointPlace {
                                    series_key: None,
                                    dimensions,
                                    resource: None,
                                },
                            );
                            continue;
                        }
                    }

                    let mut merged_attrs = res_attrs.clone();
                    merged_attrs.extend(flatten_attributes(None, None, &dp.attributes));
                    let resource = MonitoredResource::of(&metric.name, &merged_attrs);
                    let series_key = resource.as_ref().map(|res| {
                        format!(
                            "{connection_id}|{}|{}",
                            res.identity_key(),
                            metric.name.to_lowercase()
                        )
                    });
                    if let Some(ref key) = series_key {
                        delivery_fewest
                            .entry(key.clone())
                            .and_modify(|min| *min = (*min).min(dimensions))
                            .or_insert(dimensions);
                    }
                    places.insert(
                        (rm_idx, sm_idx, m_idx, dp_idx),
                        PointPlace {
                            series_key,
                            dimensions,
                            resource,
                        },
                    );
                }
            }
        }
    }

    if places.is_empty() {
        return ShapedStreamDelivery {
            resources,
            reading_minutes: Vec::new(),
        };
    }

    // Combine fewest dimensions from this delivery and from the last hour's memory.
    let mut fewest: HashMap<String, usize> = HashMap::with_capacity(delivery_fewest.len());
    for (series_key, &dimensions) in &delivery_fewest {
        let best = memory
            .get(series_key, now)
            .map_or(dimensions, |remembered| dimensions.min(remembered));
        fewest.insert(series_key.clone(), best);
    }

    // Pass 2: rewrite key metrics to gauges, drop left-to-read metrics, strip splits from summaries.
    let mut reading_minutes = Vec::new();
    let mut shaped_resources = Vec::with_capacity(resources.len());

    for (rm_idx, mut rm) in resources.into_iter().enumerate() {
        let mut shaped_scopes = Vec::with_capacity(rm.scope_metrics.len());
        for (sm_idx, mut sm) in rm.scope_metrics.into_iter().enumerate() {
            let mut shaped_metrics = Vec::with_capacity(sm.metrics.len());
            for (m_idx, metric) in sm.metrics.into_iter().enumerate() {
                if !matches!(metric.data, OtlpMetricData::Summary(_)) {
                    shaped_metrics.push(metric);
                    continue;
                }
                if is_left_to_the_read(&metric.name, stack) {
                    continue;
                }
                let streamed_key: Option<StoredAwsKeyMetric> =
                    key_metric_of_stored_name(&metric.name)
                        .filter(|found| is_key_metric_streamable(found.metric));
                let OtlpMetricData::Summary(dps) = metric.data else {
                    continue;
                };
                if let Some(km) = streamed_key {
                    let mut gauge_points = Vec::new();
                    for (dp_idx, dp) in dps.into_iter().enumerate() {
                        let place = places.get(&(rm_idx, sm_idx, m_idx, dp_idx));
                        if place.and_then(|p| p.series_key.as_ref()).is_none()
                            || is_split(place, &fewest)
                        {
                            continue;
                        }
                        let Some(value) = read_statistic_value(&dp, &km.metric.statistic) else {
                            continue;
                        };
                        let time_ns =
                            point_start_time_ns(dp.start_time_unix_nano, dp.time_unix_nano);
                        if let (Some(resource), Some(minute_ms)) = (
                            place.and_then(|p| p.resource.as_ref()),
                            time_ns_to_ms(time_ns),
                        ) {
                            if let Some(minute) = to_streamed_reading_minute(
                                resource,
                                &metric.name,
                                &read_dimensions(&dp.attributes),
                                minute_ms,
                                dp.count as f64,
                                dp.sum,
                                read_statistic_value(&dp, "Minimum"),
                                read_statistic_value(&dp, "Maximum"),
                            ) {
                                reading_minutes.push(minute);
                            }
                        }
                        gauge_points.push(NumberDataPoint {
                            attributes: dp.attributes,
                            start_time_unix_nano: time_ns,
                            time_unix_nano: time_ns,
                            value: Some(NumberValue::Double(value)),
                            exemplars: Vec::new(),
                            flags: 0,
                        });
                    }
                    if !gauge_points.is_empty() {
                        shaped_metrics.push(OtlpMetric {
                            name: metric.name,
                            description: metric.description,
                            unit: km.metric.unit.clone(),
                            data: OtlpMetricData::Gauge(gauge_points),
                        });
                    }
                } else {
                    let kept: Vec<SummaryDataPoint> = dps
                        .into_iter()
                        .enumerate()
                        .filter(|(dp_idx, _)| {
                            !is_split(places.get(&(rm_idx, sm_idx, m_idx, *dp_idx)), &fewest)
                        })
                        .map(|(_, dp)| dp)
                        .collect();
                    if !kept.is_empty() {
                        shaped_metrics.push(OtlpMetric {
                            name: metric.name,
                            description: metric.description,
                            unit: metric.unit,
                            data: OtlpMetricData::Summary(kept),
                        });
                    }
                }
            }
            sm.metrics = shaped_metrics;
            shaped_scopes.push(sm);
        }
        rm.scope_metrics = shaped_scopes;
        shaped_resources.push(rm);
    }

    for (series_key, dimensions) in delivery_fewest {
        memory.note(series_key, dimensions, now);
    }

    ShapedStreamDelivery {
        resources: shaped_resources,
        reading_minutes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;
    use ou_telemetry::aws_stream_stack::UNVERSIONED_AWS_STREAM_STACK;
    use ou_telemetry::otlp_codec::{encode_metrics_protobuf, OtlpMetricsRequest};
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CONN_ID: &str = "33333333-3333-4333-8333-333333333333";
    const MINUTE_START_NS: u64 = 1_793_786_340_000_000_000; // 2026-11-04T09:59:00Z
    const MINUTE_END_NS: u64 = 1_793_786_400_000_000_000; // 2026-11-04T10:00:00Z

    fn now_dt() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-04T10:01:30.000Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn summary_dp(
        namespace: &str,
        metric_name: &str,
        dims: &[(&str, &str)],
        count: u64,
        sum: f64,
        quantiles: Vec<(f64, f64)>,
    ) -> SummaryDataPoint {
        SummaryDataPoint {
            attributes: vec![
                kv_str("Namespace", namespace),
                kv_str("MetricName", metric_name),
                KeyValue {
                    key: "Dimensions".to_string(),
                    value: AnyValue::KvList(dims.iter().map(|(k, v)| kv_str(*k, *v)).collect()),
                },
            ],
            start_time_unix_nano: MINUTE_START_NS,
            time_unix_nano: MINUTE_END_NS,
            count,
            sum,
            quantile_values: quantiles
                .into_iter()
                .map(|(quantile, value)| QuantileValue { quantile, value })
                .collect(),
            flags: 0,
        }
    }

    fn resource_of(account_id: &str, metrics: Vec<OtlpMetric>) -> ResourceMetrics {
        ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![
                    kv_str("service.name", "Production AWS"),
                    kv_str("cloud.provider", "aws"),
                    kv_str("oneuptime.cloud.connection.id", CONN_ID),
                    kv_str("cloud.account.id", account_id),
                    kv_str("cloud.region", "us-east-1"),
                ],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: "s".to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }
    }

    fn summary_metric(name: &str, dps: Vec<SummaryDataPoint>) -> OtlpMetric {
        OtlpMetric {
            name: name.to_string(),
            description: String::new(),
            unit: "1".to_string(),
            data: OtlpMetricData::Summary(dps),
        }
    }

    fn gauge_values(resources: &[ResourceMetrics]) -> Vec<f64> {
        resources
            .iter()
            .flat_map(|r| r.scope_metrics.iter())
            .flat_map(|s| s.metrics.iter())
            .flat_map(|m| match &m.data {
                OtlpMetricData::Gauge(dps) => dps
                    .iter()
                    .filter_map(|dp| dp.value.map(NumberValue::as_f64))
                    .collect::<Vec<_>>(),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn json_metric_update_matches_otlp10_summary_shape() -> TestResult {
        let obj = json!({
            "metric_stream_name": "OneUptime-6f1c3a2e",
            "account_id": "123456789012",
            "region": "us-east-1",
            "namespace": "AWS/ELB",
            "metric_name": "RequestCount",
            "dimensions": {
                "AvailabilityZone": "us-east-1a",
                "LoadBalancerName": "some-load-balancer"
            },
            "timestamp": 1611929698000i64,
            "value": { "max": 10.0, "min": 0.0, "sum": 12.0, "count": 2.0, "p99.9": 9.5 },
            "unit": "Count"
        });
        let map = obj.as_object().ok_or("expected object")?;
        let update = read_json_metric_update(map).ok_or("expected update")?;
        assert_eq!(update.account_id, "123456789012");
        assert_eq!(update.region, "us-east-1");
        assert_eq!(update.metric.name, "amazonaws.com/AWS/ELB/RequestCount");
        assert_eq!(update.metric.unit, "Count");
        let OtlpMetricData::Summary(dps) = update.metric.data else {
            return Err("expected Summary".into());
        };
        assert_eq!(dps.len(), 1);
        assert_eq!(dps[0].time_unix_nano, 1_611_929_698_000_000_000);
        assert_eq!(dps[0].count, 2);
        assert_eq!(dps[0].sum, 12.0);
        assert_eq!(
            dps[0].quantile_values,
            vec![
                QuantileValue {
                    quantile: 0.0,
                    value: 0.0
                },
                QuantileValue {
                    quantile: 0.999,
                    value: 9.5
                },
                QuantileValue {
                    quantile: 1.0,
                    value: 10.0
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn otlp10_record_whose_first_byte_is_left_brace_still_decodes() -> TestResult {
        // Construct a length-delimited OTLP ExportMetricsServiceRequest whose body length is 123
        // bytes so its leading varint byte is 0x7b ('{').
        let mut record = Vec::new();
        for len in 1..120usize {
            let req = OtlpMetricsRequest {
                resource_metrics: vec![ResourceMetrics {
                    resource: Some(OtlpResource {
                        attributes: vec![kv_str("cloud.account.id", "1")],
                        dropped_attributes_count: 0,
                    }),
                    scope_metrics: vec![ScopeMetrics {
                        scope: None,
                        metrics: vec![summary_metric(
                            &"m".repeat(len),
                            vec![SummaryDataPoint {
                                attributes: vec![kv_str("Namespace", "AWS/EC2")],
                                count: 1,
                                sum: 1.0,
                                ..SummaryDataPoint::default()
                            }],
                        )],
                        schema_url: String::new(),
                    }],
                    schema_url: String::new(),
                }],
            };
            let encoded = encode_metrics_protobuf(&req);
            if encoded.len() == 0x7b {
                let mut w = ProtoWriter::new();
                w.write_raw_varint(encoded.len() as u64);
                let mut framed = w.into_bytes();
                framed.extend_from_slice(&encoded);
                record = framed;
                break;
            }
        }
        assert_eq!(record.first(), Some(&b'{'));
        assert_eq!(record.len(), 124);
        let decode =
            |record: &[u8]| decode_delimited_otlp_metrics(record, &mut Unpacked::decoded());
        assert_eq!(decode(&record)?.ok_or("expected decode")?.len(), 1);
        // A truncated record fails cleanly.
        assert_eq!(decode(&record[..record.len() - 5])?, None);
        Ok(())
    }

    #[test]
    fn stamp_connection_replaces_forged_service_and_provider() -> TestResult {
        let rm = ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![
                    kv_str("service.name", "forged"),
                    kv_str("cloud.provider", "gcp"),
                    kv_str("cloud.account.id", "123"),
                ],
                dropped_attributes_count: 0,
            }),
            scope_metrics: Vec::new(),
            schema_url: String::new(),
        };
        let stamped = stamp_connection(rm, "Production AWS", CONN_ID);
        let attrs = &stamped.resource.ok_or("missing resource")?.attributes;
        assert_eq!(
            attrs,
            &vec![
                kv_str("service.name", "Production AWS"),
                kv_str("cloud.provider", "aws"),
                kv_str("oneuptime.cloud.connection.id", CONN_ID),
                kv_str("cloud.account.id", "123"),
            ]
        );
        Ok(())
    }

    #[test]
    fn shapes_key_metrics_to_gauges_drops_splits_filters_dimensions_and_respects_stack(
    ) -> TestResult {
        let mut memory = StreamedSeriesMemory::new();
        let now = now_dt();

        // 1. Key metric -> gauge of read's statistic, unit, start time; splits & namespace totals dropped.
        let shaped = shape_streamed_metrics(
            vec![resource_of(
                "123456789012",
                vec![
                    summary_metric(
                        "amazonaws.com/AWS/EC2/CPUUtilization",
                        vec![summary_dp(
                            "AWS/EC2",
                            "CPUUtilization",
                            &[("InstanceId", "i-1")],
                            4,
                            50.0,
                            vec![(0.0, 2.0), (1.0, 30.0)],
                        )],
                    ),
                    // Added in template 2: dropped under unversioned stack (template 1).
                    summary_metric(
                        "amazonaws.com/AWS/EC2/CPUCreditBalance",
                        vec![summary_dp(
                            "AWS/EC2",
                            "CPUCreditBalance",
                            &[("InstanceId", "i-1")],
                            5,
                            390.0,
                            vec![],
                        )],
                    ),
                    // Daily read-only metric: always dropped.
                    summary_metric(
                        "amazonaws.com/AWS/CertificateManager/DaysToExpiry",
                        vec![summary_dp(
                            "AWS/CertificateManager",
                            "DaysToExpiry",
                            &[(
                                "CertificateArn",
                                "arn:aws:acm:us-east-1:123456789012:certificate/abc",
                            )],
                            1,
                            41.0,
                            vec![],
                        )],
                    ),
                    // Lambda Invocations: keep function aggregate, drop alias split & account total.
                    summary_metric(
                        "amazonaws.com/AWS/Lambda/Invocations",
                        vec![
                            summary_dp("AWS/Lambda", "Invocations", &[], 1, 500.0, vec![]),
                            summary_dp(
                                "AWS/Lambda",
                                "Invocations",
                                &[("FunctionName", "checkout"), ("Resource", "checkout:live")],
                                1,
                                100.0,
                                vec![],
                            ),
                            summary_dp(
                                "AWS/Lambda",
                                "Invocations",
                                &[("FunctionName", "checkout")],
                                1,
                                120.0,
                                vec![],
                            ),
                        ],
                    ),
                    // Non-key metric: stays Summary, keeps namespace total, drops splits.
                    summary_metric(
                        "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
                        vec![
                            summary_dp(
                                "AWS/Lambda",
                                "ProvisionedConcurrentExecutions",
                                &[],
                                1,
                                9.0,
                                vec![],
                            ),
                            summary_dp(
                                "AWS/Lambda",
                                "ProvisionedConcurrentExecutions",
                                &[("FunctionName", "checkout")],
                                1,
                                8.0,
                                vec![],
                            ),
                            summary_dp(
                                "AWS/Lambda",
                                "ProvisionedConcurrentExecutions",
                                &[("FunctionName", "checkout"), ("Resource", "checkout:live")],
                                1,
                                6.0,
                                vec![],
                            ),
                        ],
                    ),
                ],
            )],
            CONN_ID,
            now,
            &mut memory,
            UNVERSIONED_AWS_STREAM_STACK,
        );

        let metrics: Vec<&OtlpMetric> = shaped
            .resources
            .iter()
            .flat_map(|r| r.scope_metrics.iter())
            .flat_map(|s| s.metrics.iter())
            .collect();
        let names: Vec<&str> = metrics.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "amazonaws.com/AWS/EC2/CPUUtilization",
                "amazonaws.com/AWS/Lambda/Invocations",
                "amazonaws.com/AWS/Lambda/ProvisionedConcurrentExecutions",
            ]
        );
        assert_eq!(metrics[0].unit, "Percent");
        assert_eq!(gauge_values(&shaped.resources), vec![12.5, 120.0]);
        // Non-key metric kept total (9.0) and function aggregate (8.0), dropped split (6.0).
        let OtlpMetricData::Summary(non_key_dps) = &metrics[2].data else {
            return Err("expected Summary for non-key metric".into());
        };
        assert_eq!(
            non_key_dps.iter().map(|d| d.sum).collect::<Vec<_>>(),
            vec![9.0, 8.0]
        );
        // Reading minutes emitted for EC2 CPUUtilization & Lambda Invocations (both health/headline readings).
        assert!(shaped
            .reading_minutes
            .iter()
            .any(|m| m.key == "aws/ec2/cpuutilization" && m.sum == 50.0 && m.count == 4.0));

        // 2. Subsequent split delivery within 1h is dropped by StreamedSeriesMemory; after 1h it passes.
        let split_delivery = || {
            vec![resource_of(
                "123456789012",
                vec![summary_metric(
                    "amazonaws.com/AWS/Lambda/Invocations",
                    vec![summary_dp(
                        "AWS/Lambda",
                        "Invocations",
                        &[("FunctionName", "checkout"), ("Resource", "checkout:live")],
                        1,
                        100.0,
                        vec![],
                    )],
                )],
            )]
        };
        let within = shape_streamed_metrics(
            split_delivery(),
            CONN_ID,
            now + chrono::Duration::milliseconds(STREAMED_SERIES_MEMORY_MS - 1000),
            &mut memory,
            UNVERSIONED_AWS_STREAM_STACK,
        );
        assert!(gauge_values(&within.resources).is_empty());

        let after = shape_streamed_metrics(
            split_delivery(),
            CONN_ID,
            now + chrono::Duration::milliseconds(STREAMED_SERIES_MEMORY_MS + 1000),
            &mut memory,
            UNVERSIONED_AWS_STREAM_STACK,
        );
        assert_eq!(gauge_values(&after.resources), vec![100.0]);

        // 3. Athena SampleCount (template 3) & Glue JobRunId=ALL filtering.
        let mut mem3 = StreamedSeriesMemory::new();
        let stack3 = AwsStreamStack {
            template_version: 3,
            every_metric: false,
        };
        let shaped3 = shape_streamed_metrics(
            vec![resource_of(
                "123456789012",
                vec![
                    summary_metric(
                        "amazonaws.com/AWS/Athena/TotalExecutionTime",
                        vec![
                            summary_dp(
                                "AWS/Athena",
                                "TotalExecutionTime",
                                &[
                                    ("WorkGroup", "analytics"),
                                    ("QueryState", "SUCCEEDED"),
                                    ("QueryType", "DML"),
                                ],
                                12,
                                18000.0,
                                vec![],
                            ),
                            summary_dp(
                                "AWS/Athena",
                                "TotalExecutionTime",
                                &[
                                    ("WorkGroup", "analytics"),
                                    ("QueryState", "FAILED"),
                                    ("QueryType", "DML"),
                                ],
                                3,
                                4500.0,
                                vec![],
                            ),
                        ],
                    ),
                    summary_metric(
                        "amazonaws.com/Glue/glue.driver.aggregate.numFailedTasks",
                        vec![
                            summary_dp(
                                "Glue",
                                "glue.driver.aggregate.numFailedTasks",
                                &[
                                    ("JobName", "nightly-orders"),
                                    ("JobRunId", "ALL"),
                                    ("Type", "count"),
                                ],
                                2,
                                4.0,
                                vec![],
                            ),
                            summary_dp(
                                "Glue",
                                "glue.driver.aggregate.numFailedTasks",
                                &[
                                    ("JobName", "nightly-orders"),
                                    ("JobRunId", "jr_4f7c0d0a7b8e"),
                                    ("Type", "count"),
                                ],
                                2,
                                4.0,
                                vec![],
                            ),
                        ],
                    ),
                ],
            )],
            CONN_ID,
            now,
            &mut mem3,
            stack3,
        );
        assert_eq!(gauge_values(&shaped3.resources), vec![12.0, 3.0, 4.0]);
        Ok(())
    }

    #[test]
    fn memory_evicts_oldest_at_cap() {
        let mut mem = StreamedSeriesMemory::new();
        assert!(mem.is_empty());
        let now = now_dt();
        for idx in 0..(MAX_REMEMBERED_STREAMED_SERIES + 5) {
            mem.note(format!("series-{idx}"), 1, now);
        }
        assert!(!mem.is_empty());
        assert_eq!(mem.len(), MAX_REMEMBERED_STREAMED_SERIES);
        assert_eq!(mem.get("series-0", now), None);
        assert_eq!(
            mem.get(
                &format!("series-{}", MAX_REMEMBERED_STREAMED_SERIES + 4),
                now
            ),
            Some(1)
        );
        mem.clear();
        assert!(mem.is_empty());
        assert_eq!(mem.len(), 0);
    }
}
