//! Datadog's metrics as OpenTelemetry metrics, as Node's `DatadogIntake` read them: series,
//! distributions (sketches) and service checks.

use super::tags::{listed_tags, tags_bytes, text_of, Origin, Tags, ORIGIN_ATTRIBUTES, SCOPE_NAME};
use super::*;
use crate::otlp_fields::{
    drop_repeated, epoch_unix_nano, metrics_by_origin, name_of, numeric_text_value,
};
use ou_telemetry::otlp_codec::{QuantileValue, SummaryDataPoint};

/// A service check's status, by its number.
const CHECK_STATUSES: [&str; 4] = ["ok", "warning", "critical", "unknown"];

/// How a request writes its series: v1's points are `[time, value]` pairs and its host a field;
/// v2's points are `{"timestamp", "value"}` objects and its host a `{"type": "host"}` resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeriesFormat {
    V1,
    V2,
    V2Protobuf,
}

/// The series of a body as metrics. A count can go down, so its sum is not monotonic. A rate is
/// per second already, so it is a gauge, marked as a rate. Both start one interval before their
/// time.
pub(super) fn series_to_otlp(
    body: &[u8],
    format: SeriesFormat,
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, Response> {
    let payload = match format {
        SeriesFormat::V2Protobuf => {
            read_metric_payload(body).map_err(|err| unreadable(err, "MetricPayload"))?
        }
        SeriesFormat::V1 | SeriesFormat::V2 => json_body(body)?,
    };
    let listed = match &payload {
        Value::Array(series) => Some(series),
        Value::Object(record) => record.get("series").and_then(Value::as_array),
        _ => None,
    };
    let Some(listed) = listed else {
        return Err(datadog_error(
            StatusCode::BAD_REQUEST,
            r#"The body is not a Datadog series payload ({"series": [...]})."#,
        ));
    };
    let now_ns = datetime_to_unix_nano(now);
    let mut metrics: BTreeMap<Origin, Vec<OtlpMetric>> = BTreeMap::new();
    let mut unpacked = Unpacked::default();
    for series in listed.iter().filter_map(Value::as_object) {
        let Some(name) = series.get("metric").and_then(text_of) else {
            continue;
        };
        let (host, mut attributes) = match format {
            SeriesFormat::V1 => {
                let device = series.get("device").and_then(text_of);
                let device = device.map(|device| kv_str("device", device));
                (series.get("host").and_then(text_of), Vec::from_iter(device))
            }
            SeriesFormat::V2 | SeriesFormat::V2Protobuf => resources_of(series),
        };
        let kind = series.get("type").and_then(name_of).unwrap_or_default();
        let is_count = matches!(kind.to_lowercase().as_str(), "count" | "1");
        let is_rate = matches!(kind.to_lowercase().as_str(), "rate" | "2");
        if is_rate {
            attributes.push(kv_str("datadog.metric.type", "rate"));
        }
        let of_tags = series.get("tags").map_or(0, tags_bytes);
        unpacked.add(of_tags).map_err(too_large)?;
        let tags = Tags::read(listed_tags(series.get("tags")));
        attributes.extend(tags.attributes());
        drop_repeated(&mut attributes);

        let interval = point_value(series.get("interval")).unwrap_or(0.0).max(0.0);
        let interval_ns = (interval * 1e9).round() as u64;
        let points = series.get("points").and_then(Value::as_array);
        unpacked
            .records(points.map_or(0, Vec::len), attributes_bytes(&attributes))
            .map_err(too_large)?;
        let points: Vec<NumberDataPoint> = points
            .into_iter()
            .flatten()
            .filter_map(|point| {
                let (time, value) = match format {
                    SeriesFormat::V1 => (point.get(0), point.get(1)),
                    SeriesFormat::V2 | SeriesFormat::V2Protobuf => {
                        (point.get("timestamp"), point.get("value"))
                    }
                };
                let time_unix_nano = point_time(time, now_ns)?;
                let start = time_unix_nano
                    .checked_sub(interval_ns)
                    .filter(|start| *start > 0)
                    .unwrap_or(time_unix_nano);
                let has_start = is_count || (is_rate && interval_ns > 0);
                Some(NumberDataPoint {
                    attributes: attributes.clone(),
                    start_time_unix_nano: if has_start { start } else { 0 },
                    time_unix_nano,
                    value: Some(NumberValue::Double(point_value(value)?)),
                    ..NumberDataPoint::default()
                })
            })
            .collect();
        if points.is_empty() {
            continue;
        }
        let data = if is_count {
            OtlpMetricData::Sum {
                data_points: points,
                aggregation_temporality: 1, // Delta
                is_monotonic: false,
            }
        } else {
            OtlpMetricData::Gauge(points)
        };
        metrics
            .entry(tags.origin(None, host))
            .or_default()
            .push(OtlpMetric {
                name,
                unit: series.get("unit").and_then(text_of).unwrap_or_default(),
                data,
                ..OtlpMetric::default()
            });
    }
    Ok(metrics_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, metrics))
}

/// The service checks of a body, or its one: each a gauge named after the check, its status the
/// value.
pub(super) fn checks_to_otlp(
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, Response> {
    let runs = match json_body(body)? {
        Value::Array(runs) => runs,
        run @ Value::Object(_) => vec![run],
        _ => {
            return Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is not a Datadog check run, nor an array of them.",
            ))
        }
    };
    let now_ns = datetime_to_unix_nano(now);
    let mut metrics: BTreeMap<Origin, Vec<OtlpMetric>> = BTreeMap::new();
    let mut unpacked = Unpacked::default();
    for run in &runs {
        let text = |field: &str| run.get(field).and_then(text_of);
        let value = run.get("status").and_then(Value::as_f64);
        let status = CHECK_STATUSES
            .into_iter()
            .zip([0.0, 1.0, 2.0, 3.0])
            .find(|(_, number)| value == Some(*number));
        let (Some(name), Some((status, value)), Some(time_unix_nano)) = (
            text("check"),
            status,
            point_time(run.get("timestamp"), now_ns),
        ) else {
            continue;
        };
        let of_tags = run.get("tags").map_or(0, tags_bytes);
        unpacked.records(1, of_tags).map_err(too_large)?;
        let tags = Tags::read(listed_tags(run.get("tags")));
        let mut attributes = vec![kv_str("datadog.check.status", status)];
        attributes.extend(text("message").map(|text| kv_str("datadog.check.message", text)));
        attributes.extend(tags.attributes());
        drop_repeated(&mut attributes);
        metrics
            .entry(tags.origin(None, text("host_name")))
            .or_default()
            .push(OtlpMetric {
                name,
                data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                    attributes,
                    time_unix_nano,
                    value: Some(NumberValue::Double(value)),
                    ..NumberDataPoint::default()
                }]),
                ..OtlpMetric::default()
            });
    }
    Ok(metrics_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, metrics))
}

/// The distributions of a protobuf `SketchPayload`: each sketch a summary with its count, its
/// sum, and its minimum and maximum as the quantiles 0 and 1.
pub(super) fn sketches_to_otlp(
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, Response> {
    let sketches = read_sketch_payload(body, datetime_to_unix_nano(now))
        .map_err(|err| unreadable(err, "SketchPayload"))?;
    let mut metrics: BTreeMap<Origin, Vec<OtlpMetric>> = BTreeMap::new();
    let mut unpacked = Unpacked::default();
    for mut sketch in sketches {
        let name = js::trim(&sketch.metric).to_string();
        if name.is_empty() || sketch.points.is_empty() {
            continue;
        }
        let tags = Tags::read(sketch.tags.iter().map(String::as_str));
        let mut attributes = tags.attributes();
        drop_repeated(&mut attributes);
        unpacked
            .records(sketch.points.len(), attributes_bytes(&attributes))
            .map_err(too_large)?;
        for point in &mut sketch.points {
            point.attributes.clone_from(&attributes);
        }
        let host = js::trim(&sketch.host).to_string();
        metrics
            .entry(tags.origin(None, Some(host)))
            .or_default()
            .push(OtlpMetric {
                name,
                data: OtlpMetricData::Summary(sketch.points),
                ..OtlpMetric::default()
            });
    }
    Ok(metrics_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, metrics))
}

/// The host a v2 series' resources name, and what its other resources are.
fn resources_of(series: &Map<String, Value>) -> (Option<String>, Vec<KeyValue>) {
    let (mut host, mut attributes) = (None, Vec::new());
    let resources = series.get("resources").and_then(Value::as_array);
    for resource in resources.into_iter().flatten() {
        let text = |field: &str| resource.get(field).and_then(text_of);
        let (Some(kind), Some(name)) = (text("type"), text("name")) else {
            continue;
        };
        match kind.to_lowercase().as_str() {
            "host" => host = host.or(Some(name)),
            "device" => attributes.push(kv_str("device", name)),
            _ => attributes.push(kv_str(format!("datadog.resource.{kind}"), name)),
        }
    }
    (host, attributes)
}

/// A point's time: now for none, for null and for 0, which is how protobuf writes none. `None`
/// for what is no time, which leaves the point out.
fn point_time(time: Option<&Value>, now_ns: u64) -> Option<u64> {
    match time {
        None | Some(Value::Null) => Some(now_ns),
        Some(Value::Number(number)) if number.as_f64() == Some(0.0) => Some(now_ns),
        Some(time) => epoch_unix_nano(time),
    }
}

/// A point's value: a number, or text that is one.
fn point_value(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::String(text) => numeric_text_value(text),
        other => other.as_f64(),
    }
}

/// What a message of a protobuf payload takes more when it is written as JSON.
const JSON_OBJECT_BYTES: usize = 512;

/// A protobuf `MetricPayload` (`agent_payload.proto`), written as its twin in JSON.
fn read_metric_payload(body: &[u8]) -> Result<Value, WireCodecError> {
    let mut all = Vec::new();
    let mut unpacked = Unpacked::decoded();
    ProtoReader::new(body).each_field(|payload, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => {
                let series = payload.read_submessage()?;
                all.push(read_metric_series(series, &mut unpacked)?);
            }
            _ => payload.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    Ok(json!({ "series": all }))
}

fn read_metric_series(
    message: ProtoReader<'_>,
    unpacked: &mut Unpacked,
) -> Result<Value, WireCodecError> {
    unpacked.add(JSON_OBJECT_BYTES)?;
    let mut series = json!({});
    let (mut resources, mut tags, mut points) = (Vec::new(), Vec::new(), Vec::new());
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 2) => {
                unpacked.add(JSON_OBJECT_BYTES)?;
                let mut resource = json!({});
                message
                    .read_submessage()?
                    .each_field(|message, field, wire_type| {
                        match (field, wire_type) {
                            (1, 2) => resource["type"] = json!(message.read_string()?),
                            (2, 2) => resource["name"] = json!(message.read_string()?),
                            _ => message.skip_field(wire_type)?,
                        }
                        Ok(())
                    })?;
                resources.push(resource);
            }
            (2, 2) => series["metric"] = json!(message.read_string()?),
            (3, 2) => tags.push(json!(message.read_string()?)),
            (4, 2) => {
                unpacked.add(JSON_OBJECT_BYTES)?;
                // What a point leaves out is 0.
                let mut point = json!({ "value": 0.0 });
                message
                    .read_submessage()?
                    .each_field(|message, field, wire_type| {
                        match (field, wire_type) {
                            (1, 1) => point["value"] = json!(message.read_f64()?),
                            (2, 0) => point["timestamp"] = json!(message.read_varint()? as i64),
                            _ => message.skip_field(wire_type)?,
                        }
                        Ok(())
                    })?;
                points.push(point);
            }
            (5, 0) => series["type"] = json!(message.read_varint()?),
            (6, 2) => series["unit"] = json!(message.read_string()?),
            (8, 0) => series["interval"] = json!(message.read_varint()? as i64),
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    series["resources"] = Value::from(resources);
    series["tags"] = Value::from(tags);
    series["points"] = Value::from(points);
    Ok(series)
}

#[derive(Debug, Default)]
struct Sketch {
    metric: String,
    host: String,
    tags: Vec<String>,
    points: Vec<SummaryDataPoint>,
}

fn read_sketch_payload(body: &[u8], now_ns: u64) -> Result<Vec<Sketch>, WireCodecError> {
    let mut sketches = Vec::new();
    ProtoReader::new(body).each_field(|payload, field, wire_type| {
        if (field, wire_type) != (1, 2) {
            return payload.skip_field(wire_type);
        }
        let mut sketch = Sketch::default();
        payload
            .read_submessage()?
            .each_field(|message, field, wire_type| {
                match (field, wire_type) {
                    (1, 2) => sketch.metric = message.read_string()?,
                    (2, 2) => sketch.host = message.read_string()?,
                    (4, 2) => sketch.tags.push(message.read_string()?),
                    // A `Dogsketch`, and the `Distribution` that older Agents sent.
                    (3 | 7, 2) => {
                        let point = read_sketch_point(message.read_submessage()?, now_ns)?;
                        sketch.points.extend(point);
                    }
                    _ => message.skip_field(wire_type)?,
                }
                Ok(())
            })?;
        sketches.push(sketch);
        Ok(())
    })?;
    Ok(sketches)
}

/// A sketch at one time as a summary, `None` when its count or its sum is no number. Its minimum
/// and maximum are none when it counted nothing.
fn read_sketch_point(
    message: ProtoReader<'_>,
    now_ns: u64,
) -> Result<Option<SummaryDataPoint>, WireCodecError> {
    let (mut time, mut count) = (0_i64, 0_i64);
    let (mut min, mut max, mut sum) = (0.0, 0.0, 0.0);
    message.each_field(|message, field, wire_type| {
        match (field, wire_type) {
            (1, 0) => time = message.read_varint()? as i64,
            (2, 0) => count = message.read_varint()? as i64,
            (3, 1) => min = message.read_f64()?,
            (4, 1) => max = message.read_f64()?,
            (6, 1) => sum = message.read_f64()?,
            _ => message.skip_field(wire_type)?,
        }
        Ok(())
    })?;
    let (Some(time_unix_nano), Ok(count)) =
        (point_time(Some(&json!(time)), now_ns), u64::try_from(count))
    else {
        return Ok(None);
    };
    if !sum.is_finite() {
        return Ok(None);
    }
    let quantile_values = [(0.0, min), (1.0, max)]
        .into_iter()
        .filter(|(_, value): &(f64, f64)| count > 0 && value.is_finite())
        .map(|(quantile, value)| QuantileValue { quantile, value })
        .collect();
    Ok(Some(SummaryDataPoint {
        time_unix_nano,
        count,
        sum,
        quantile_values,
        ..SummaryDataPoint::default()
    }))
}
