//! Datadog Protobuf Series, Sketches, and Traces decoders.

use super::normalize_hex_id;

use crate::msgpack::{
    decode_msgpack, MsgpackValue, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH,
};
use crate::otlp_bridge::{datetime_to_unix_nano, kv_double, kv_str};
use crate::wire::{read_json, ProtoReader, WireCodecError};
use chrono::{DateTime, Utc};
use ou_config::each_once;
use ou_telemetry::otlp_codec::{
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpSpanEvent, OtlpTracesRequest, QuantileValue,
    ResourceMetrics, ResourceSpans, ScopeMetrics, ScopeSpans, SummaryDataPoint,
};
use ou_telemetry::unpacked::{attributes_bytes, texts_bytes, Unpacked, UnpackedTooLarge};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use uuid::Uuid;

// ============================================================================
// 2. Datadog Protobuf Series & Sketches (`agent_payload.proto`)
// ============================================================================

/// Parses Datadog tag strings (`"key:value"` or bare tags) into OTLP `KeyValue` attributes.
pub fn datadog_tags_to_key_values(tags: &[String], host: Option<&str>) -> Vec<KeyValue> {
    let mut pairs: Vec<(&str, &str)> = Vec::new();
    let mut bare: Vec<&str> = Vec::new();
    for tag in tags.iter().map(|t| t.trim()).filter(|t| !t.is_empty()) {
        match tag.split_once(':').map(|(k, v)| (k.trim(), v.trim())) {
            Some((k, v)) if !k.is_empty() => pairs.push((k, v)),
            _ => bare.push(tag),
        }
    }
    let bare = each_once(bare);
    let mut keyed: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut places: HashMap<&str, usize> = HashMap::new();
    for (k, v) in each_once(pairs) {
        let place = *places.entry(k).or_insert(keyed.len());
        match keyed.get_mut(place) {
            Some((_, vals)) => vals.push(v),
            None => keyed.push((k, vec![v])),
        }
    }
    let mut out = Vec::new();
    if let Some(h) = host.filter(|h| !h.is_empty()) {
        out.push(kv_str("host.name", h));
    }
    let mut has_datadog_tags = false;
    for (k, vals) in keyed {
        if k == "datadog.tags" {
            has_datadog_tags = true;
        }
        out.push(kv_str(k, vals.join(",")));
    }
    if !bare.is_empty() && !has_datadog_tags {
        out.push(kv_str("datadog.tags", bare.join(",")));
    }
    out
}

/// Decodes Datadog's protobuf `MetricPayload` (`/datadog/api/v2/series`) into an `OtlpMetricsRequest`.
pub fn decode_datadog_series_proto(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut metrics: Vec<OtlpMetric> = Vec::new();
    let mut unpacked = Unpacked::default();
    let now_ns = datetime_to_unix_nano(now);

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut sr = reader.read_submessage()?;
            let mut host = String::new();
            let mut device = String::new();
            let mut metric_name = String::new();
            let mut tags: Vec<String> = Vec::new();
            let mut points: Vec<(f64, i64)> = Vec::new();
            let mut metric_type: u64 = 0;
            let mut unit = String::new();
            while sr.has_remaining() {
                let (sf, swt) = sr.read_tag()?;
                match (sf, swt) {
                    (1, 2) => {
                        let mut rr = sr.read_submessage()?;
                        let mut rtype = String::new();
                        let mut rname = String::new();
                        while rr.has_remaining() {
                            let (rf, rwt) = rr.read_tag()?;
                            match (rf, rwt) {
                                (1, 2) => rtype = rr.read_string()?,
                                (2, 2) => rname = rr.read_string()?,
                                _ => rr.skip_field(rwt)?,
                            }
                        }
                        if rtype.eq_ignore_ascii_case("host") && host.is_empty() {
                            host = rname;
                        } else if rtype.eq_ignore_ascii_case("device") && device.is_empty() {
                            device = rname;
                        }
                    }
                    (2, 2) => metric_name = sr.read_string()?,
                    (3, 2) => tags.push(sr.read_string()?),
                    (4, 2) => {
                        let mut pr = sr.read_submessage()?;
                        let mut val = 0.0f64;
                        let mut ts_sec = 0i64;
                        while pr.has_remaining() {
                            let (pf, pwt) = pr.read_tag()?;
                            match (pf, pwt) {
                                (1, 1) => val = pr.read_f64()?,
                                (2, 0) => ts_sec = pr.read_varint()? as i64,
                                _ => pr.skip_field(pwt)?,
                            }
                        }
                        points.push((val, ts_sec));
                    }
                    (5, 0) => metric_type = sr.read_varint()?,
                    (6, 2) => unit = sr.read_string()?,
                    _ => sr.skip_field(swt)?,
                }
            }
            let metric_name = metric_name.trim().to_string();
            if metric_name.is_empty() || points.is_empty() {
                continue;
            }
            let mut attrs =
                datadog_tags_to_key_values(&tags, (!host.is_empty()).then_some(host.as_str()));
            if !device.is_empty() {
                attrs.push(kv_str("device.name", device));
            }
            unpacked.records(points.len(), attributes_bytes(&attrs))?;
            let dps: Vec<NumberDataPoint> = points
                .into_iter()
                .filter(|(val, _)| val.is_finite())
                .map(|(val, ts_sec)| {
                    let time_unix_nano = if ts_sec > 0 {
                        (ts_sec as u64).saturating_mul(1_000_000_000)
                    } else {
                        now_ns
                    };
                    NumberDataPoint {
                        attributes: attrs.clone(),
                        start_time_unix_nano: 0,
                        time_unix_nano,
                        value: Some(NumberValue::Double(val)),
                        exemplars: Vec::new(),
                        flags: 0,
                    }
                })
                .collect();
            if dps.is_empty() {
                continue;
            }
            let data = if metric_type == 1 {
                OtlpMetricData::Sum {
                    data_points: dps,
                    aggregation_temporality: 1, // Delta
                    is_monotonic: true,
                }
            } else {
                OtlpMetricData::Gauge(dps)
            };
            metrics.push(OtlpMetric {
                name: metric_name,
                description: String::new(),
                unit,
                data,
            });
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(wrap_single_resource_metrics(
        metrics,
        "oneuptime-datadog-series",
        None,
    ))
}

/// Decodes Datadog's protobuf `SketchPayload` (`/datadog/api/beta/sketches`) into
/// OTLP `Summary` points (preserving count, sum, min, avg/p50, max, host, and tags).
pub fn decode_datadog_sketches_proto(
    bytes: &[u8],
    now: DateTime<Utc>,
) -> Result<OtlpMetricsRequest, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut metrics: Vec<OtlpMetric> = Vec::new();
    let mut unpacked = Unpacked::default();
    let now_ns = datetime_to_unix_nano(now);

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        if field == 1 && wt == 2 {
            let mut sr = reader.read_submessage()?;
            let mut metric_name = String::new();
            let mut host = String::new();
            let mut tags: Vec<String> = Vec::new();
            let mut summary_points: Vec<SummaryDataPoint> = Vec::new();

            while sr.has_remaining() {
                let (sf, swt) = sr.read_tag()?;
                match (sf, swt) {
                    (1, 2) => metric_name = sr.read_string()?,
                    (2, 2) => host = sr.read_string()?,
                    (4, 2) => tags.push(sr.read_string()?),
                    (3, 2) | (7, 2) => {
                        // Both Distribution (3) and Dogsketch (7) share fields 1..=6:
                        // ts=1, cnt=2, min=3, max=4, avg=5, sum=6
                        let mut dr = sr.read_submessage()?;
                        let mut ts = 0i64;
                        let mut cnt = 0i64;
                        let mut min = f64::NAN;
                        let mut max = f64::NAN;
                        let mut avg = f64::NAN;
                        let mut sum = 0.0f64;
                        while dr.has_remaining() {
                            let (df, dwt) = dr.read_tag()?;
                            match (df, dwt) {
                                (1, 0) => ts = dr.read_varint()? as i64,
                                (2, 0) => cnt = dr.read_varint()? as i64,
                                (3, 1) => min = dr.read_f64()?,
                                (4, 1) => max = dr.read_f64()?,
                                (5, 1) => avg = dr.read_f64()?,
                                (6, 1) => sum = dr.read_f64()?,
                                _ => dr.skip_field(dwt)?,
                            }
                        }
                        if cnt > 0 {
                            let time_unix_nano = if ts > 0 {
                                (ts as u64).saturating_mul(1_000_000_000)
                            } else {
                                now_ns
                            };
                            let mut quantiles = Vec::new();
                            if min.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 0.0,
                                    value: min,
                                });
                            }
                            if avg.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 0.5,
                                    value: avg,
                                });
                            }
                            if max.is_finite() {
                                quantiles.push(QuantileValue {
                                    quantile: 1.0,
                                    value: max,
                                });
                            }
                            summary_points.push(SummaryDataPoint {
                                attributes: Vec::new(),
                                start_time_unix_nano: 0,
                                time_unix_nano,
                                count: cnt as u64,
                                sum: if sum.is_finite() { sum } else { 0.0 },
                                quantile_values: quantiles,
                                flags: 0,
                            });
                        }
                    }
                    _ => sr.skip_field(swt)?,
                }
            }
            let metric_name = metric_name.trim().to_string();
            if metric_name.is_empty() || summary_points.is_empty() {
                continue;
            }
            let attrs =
                datadog_tags_to_key_values(&tags, (!host.is_empty()).then_some(host.as_str()));
            unpacked.records(summary_points.len(), attributes_bytes(&attrs))?;
            for sp in &mut summary_points {
                sp.attributes = attrs.clone();
            }
            metrics.push(OtlpMetric {
                name: metric_name,
                description: String::new(),
                unit: String::new(),
                data: OtlpMetricData::Summary(summary_points),
            });
        } else {
            reader.skip_field(wt)?;
        }
    }

    Ok(wrap_single_resource_metrics(
        metrics,
        "oneuptime-datadog-sketches",
        None,
    ))
}

fn wrap_single_resource_metrics(
    metrics: Vec<OtlpMetric>,
    scope_name: &str,
    service_name: Option<String>,
) -> OtlpMetricsRequest {
    if metrics.is_empty() {
        return OtlpMetricsRequest::default();
    }
    let resource = service_name
        .filter(|s| !s.trim().is_empty())
        .map(|s| OtlpResource {
            attributes: vec![kv_str("service.name", s)],
            dropped_attributes_count: 0,
        });
    OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource,
            scope_metrics: vec![ScopeMetrics {
                scope: Some(InstrumentationScope {
                    name: scope_name.to_string(),
                    ..InstrumentationScope::default()
                }),
                metrics,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

// ============================================================================
// 3. Datadog Traces (Protobuf `AgentPayload`, MessagePack v0.3/v0.4/v0.5, JSON)
// ============================================================================

#[derive(Debug, Default)]
struct RawDatadogSpan {
    service: String,
    name: String,
    resource: String,
    trace_id_low: u64,
    trace_id_hex: Option<String>,
    span_id: u64,
    parent_id: u64,
    start_ns: u64,
    duration_ns: u64,
    error: i32,
    span_type: String,
    meta: Vec<(String, String)>,
    metrics: Vec<(String, f64)>,
    env: String,
    host: String,
}

fn dd_trace_id_hex(low: u64, explicit_hex: Option<&str>, meta: &[(String, String)]) -> String {
    if let Some(hex) = explicit_hex.filter(|h| !h.is_empty()) {
        return normalize_hex_id(hex, 32).unwrap_or_else(|| format!("{low:032x}"));
    }
    // Datadog 128-bit trace ID stores the upper 64 bits in meta["_dd.p.tid"].
    let high_hex = meta
        .iter()
        .find(|(k, _)| k == "_dd.p.tid")
        .and_then(|(_, v)| normalize_hex_id(v, 16));
    if let Some(hi) = high_hex {
        format!("{hi}{low:016x}")
    } else if low != 0 {
        format!("{low:032x}")
    } else {
        Uuid::new_v4().simple().to_string()
    }
}

fn dd_span_id_hex(id: u64) -> String {
    if id != 0 {
        format!("{id:016x}")
    } else {
        Uuid::new_v4().simple().to_string()[..16].to_string()
    }
}

fn dd_span_kind(span_type: &str, meta: &[(String, String)]) -> i32 {
    if let Some((_, kind)) = meta.iter().find(|(k, _)| k == "span.kind") {
        return match kind.trim().to_ascii_lowercase().as_str() {
            "server" => 2,
            "client" => 3,
            "producer" => 4,
            "consumer" => 5,
            "internal" => 1,
            _ => 1,
        };
    }
    match span_type.trim().to_ascii_lowercase().as_str() {
        "web" => 2,
        "http" | "sql" | "db" | "cache" | "redis" | "grpc" => 3,
        "queue" | "worker" => 5,
        _ => 1,
    }
}

fn raw_datadog_spans_to_otlp(spans: Vec<RawDatadogSpan>, now: DateTime<Utc>) -> OtlpTracesRequest {
    let now_ns = datetime_to_unix_nano(now);
    let mut grouped: BTreeMap<(String, String, String), Vec<OtlpSpan>> = BTreeMap::new();

    for sp in spans {
        let trace_id = dd_trace_id_hex(sp.trace_id_low, sp.trace_id_hex.as_deref(), &sp.meta);
        let span_id = dd_span_id_hex(sp.span_id);
        let parent_span_id = if sp.parent_id != 0 {
            format!("{:016x}", sp.parent_id)
        } else {
            String::new()
        };
        let start = if sp.start_ns > 0 { sp.start_ns } else { now_ns };
        let end = start.saturating_add(sp.duration_ns);
        let display_name = if !sp.resource.trim().is_empty() {
            sp.resource.clone()
        } else if !sp.name.trim().is_empty() {
            sp.name.clone()
        } else {
            "dd.span".to_string()
        };
        let kind = dd_span_kind(&sp.span_type, &sp.meta);
        let mut attrs = Vec::new();
        if !sp.name.is_empty() {
            attrs.push(kv_str("datadog.operation", sp.name));
        }
        if !sp.resource.is_empty() {
            attrs.push(kv_str("datadog.resource", sp.resource));
        }
        if !sp.span_type.is_empty() {
            attrs.push(kv_str("datadog.type", sp.span_type));
        }
        let mut env = sp.env;
        let mut status_msg = String::new();
        let mut exc_type = String::new();
        let mut exc_msg = String::new();
        let mut exc_stack = String::new();
        for (k, v) in sp.meta {
            if k == "env" && env.is_empty() {
                env = v.clone();
            } else if k == "error.type" {
                exc_type = v.clone();
            } else if k == "error.message" || k == "error.msg" {
                exc_msg = v.clone();
                if status_msg.is_empty() {
                    status_msg = v.clone();
                }
            } else if k == "error.stack" {
                exc_stack = v.clone();
            }
            attrs.push(kv_str(k, v));
        }
        for (k, v) in sp.metrics {
            if v.is_finite() {
                attrs.push(kv_double(k, v));
            }
        }
        let mut events = Vec::new();
        if sp.error != 0 && (!exc_type.is_empty() || !exc_msg.is_empty() || !exc_stack.is_empty()) {
            let mut ev_attrs = Vec::new();
            if !exc_type.is_empty() {
                ev_attrs.push(kv_str("exception.type", exc_type));
            }
            if !exc_msg.is_empty() {
                ev_attrs.push(kv_str("exception.message", exc_msg));
            }
            if !exc_stack.is_empty() {
                ev_attrs.push(kv_str("exception.stacktrace", exc_stack));
            }
            events.push(OtlpSpanEvent {
                time_unix_nano: start,
                name: "exception".to_string(),
                attributes: ev_attrs,
                dropped_attributes_count: 0,
            });
        }

        let otlp_span = OtlpSpan {
            trace_id,
            span_id,
            trace_state: String::new(),
            parent_span_id,
            flags: 0,
            name: display_name,
            kind,
            start_time_unix_nano: start,
            end_time_unix_nano: end,
            attributes: attrs,
            dropped_attributes_count: 0,
            events,
            links: Vec::new(),
            status_code: if sp.error != 0 { 2 } else { 0 },
            status_message: status_msg,
        };

        let svc = if sp.service.trim().is_empty() {
            "unknown".to_string()
        } else {
            sp.service
        };
        grouped
            .entry((svc, env, sp.host))
            .or_default()
            .push(otlp_span);
    }

    let resource_spans = grouped
        .into_iter()
        .map(|((svc, env, host), spans)| {
            let mut res_attrs = vec![kv_str("service.name", svc)];
            if !env.is_empty() {
                res_attrs.push(kv_str("deployment.environment.name", env));
            }
            if !host.is_empty() {
                res_attrs.push(kv_str("host.name", host));
            }
            ResourceSpans {
                resource: Some(OtlpResource {
                    attributes: res_attrs,
                    dropped_attributes_count: 0,
                }),
                scope_spans: vec![ScopeSpans {
                    scope: Some(InstrumentationScope {
                        name: "oneuptime-datadog-traces".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    spans,
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            }
        })
        .collect();

    OtlpTracesRequest { resource_spans }
}

/// Decodes Datadog trace payloads in JSON, MessagePack (v0.3/v0.4/v0.5), or
/// Protobuf (`datadog.trace.AgentPayload` on `/api/v0.2/traces`).
pub fn decode_datadog_traces_payload(
    content_type: &str,
    body: &[u8],
    is_agent_proto_route: bool,
    is_v05: bool,
    now: DateTime<Utc>,
) -> Result<OtlpTracesRequest, UnpackedTooLarge> {
    if body.is_empty() {
        return Ok(OtlpTracesRequest::default());
    }
    let ct = content_type.to_ascii_lowercase();

    // 1. Explicit or fallback JSON
    if ct.contains("json")
        || (!ct.contains("protobuf")
            && !ct.contains("msgpack")
            && matches!(body.first(), Some(b'{' | b'[')))
    {
        if let Some(val) = read_json(body, &mut Unpacked::default())? {
            return decode_datadog_traces_json(&val, now);
        }
    }

    // 2. Protobuf AgentPayload (Datadog Agent `/api/v0.2/traces`)
    if ct.contains("protobuf") || is_agent_proto_route {
        match decode_datadog_traces_proto(body) {
            Ok(spans) if !spans.is_empty() => return Ok(raw_datadog_spans_to_otlp(spans, now)),
            Err(WireCodecError::UnpackedTooLarge(err)) => return Err(err),
            _ => {}
        }
    }

    // 3. MessagePack (Datadog tracers `/v0.3`, `/v0.4`, `/v0.5`)
    if let Ok(mp) = decode_msgpack(body, MSGPACK_DEFAULT_MAX_ELEMENTS, MSGPACK_MAX_DEPTH) {
        let spans = decode_datadog_traces_msgpack(&mp, is_v05)?;
        if !spans.is_empty() {
            return Ok(raw_datadog_spans_to_otlp(spans, now));
        }
    }

    // Fallback JSON try
    match read_json(body, &mut Unpacked::default())? {
        Some(val) => decode_datadog_traces_json(&val, now),
        None => Ok(OtlpTracesRequest::default()),
    }
}

fn decode_datadog_traces_json(
    val: &Value,
    now: DateTime<Utc>,
) -> Result<OtlpTracesRequest, UnpackedTooLarge> {
    let mut raw_spans = Vec::new();
    let mut unpacked = Unpacked::default();
    let traces: Vec<&Value> = if let Some(arr) = val.as_array() {
        arr.iter().collect()
    } else if let Some(payloads) = val.get("tracerPayloads").and_then(Value::as_array) {
        payloads.iter().collect()
    } else {
        vec![val]
    };

    for trace in traces {
        let spans: Vec<&Value> = if let Some(arr) = trace.as_array() {
            arr.iter().collect()
        } else if let Some(chunks) = trace.get("chunks").and_then(Value::as_array) {
            chunks
                .iter()
                .flat_map(|c| {
                    c.get("spans")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                })
                .collect()
        } else if let Some(arr) = trace.get("spans").and_then(Value::as_array) {
            arr.iter().collect()
        } else {
            vec![trace]
        };

        for sp in spans {
            let Some(obj) = sp.as_object() else { continue };
            unpacked.records(1, 0)?;
            let mut raw = RawDatadogSpan {
                service: obj
                    .get("service")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                name: obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("dd.span")
                    .to_string(),
                resource: obj
                    .get("resource")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                span_type: obj
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                start_ns: obj.get("start").and_then(Value::as_u64).unwrap_or(0),
                duration_ns: obj.get("duration").and_then(Value::as_u64).unwrap_or(0),
                error: obj.get("error").and_then(Value::as_i64).unwrap_or(0) as i32,
                ..RawDatadogSpan::default()
            };
            if let Some(tid) = obj.get("trace_id").or_else(|| obj.get("traceId")) {
                if let Some(n) = tid.as_u64() {
                    raw.trace_id_low = n;
                } else if let Some(s) = tid.as_str() {
                    if let Ok(n) = s.parse::<u64>() {
                        raw.trace_id_low = n;
                    } else {
                        raw.trace_id_hex = Some(s.to_string());
                    }
                }
            }
            if let Some(sid) = obj.get("span_id").or_else(|| obj.get("spanId")) {
                if let Some(n) = sid.as_u64() {
                    raw.span_id = n;
                } else if let Some(s) = sid.as_str() {
                    raw.span_id = s
                        .parse::<u64>()
                        .or_else(|_| u64::from_str_radix(s, 16))
                        .unwrap_or(0);
                }
            }
            if let Some(pid) = obj.get("parent_id").or_else(|| obj.get("parentId")) {
                if let Some(n) = pid.as_u64() {
                    raw.parent_id = n;
                } else if let Some(s) = pid.as_str() {
                    raw.parent_id = s
                        .parse::<u64>()
                        .or_else(|_| u64::from_str_radix(s, 16))
                        .unwrap_or(0);
                }
            }
            if let Some(meta) = obj.get("meta").and_then(Value::as_object) {
                for (k, v) in meta {
                    if let Some(s) = v.as_str() {
                        raw.meta.push((k.clone(), s.to_string()));
                    } else if !v.is_null() {
                        raw.meta.push((k.clone(), v.to_string()));
                    }
                }
            }
            if let Some(metrics) = obj.get("metrics").and_then(Value::as_object) {
                for (k, v) in metrics {
                    if let Some(n) = v.as_f64() {
                        raw.metrics.push((k.clone(), n));
                    }
                }
            }
            raw_spans.push(raw);
        }
    }

    Ok(raw_datadog_spans_to_otlp(raw_spans, now))
}

fn decode_datadog_traces_msgpack(
    val: &MsgpackValue,
    is_v05: bool,
) -> Result<Vec<RawDatadogSpan>, UnpackedTooLarge> {
    let mut out = Vec::new();
    let Some(root) = val.as_array() else {
        return Ok(out);
    };

    // v0.5 wire shape: [ dictionary: [str, ...], traces: [ [ [12 fields], ... ], ... ] ]
    if is_v05
        || (root.len() == 2
            && root[0].as_array().is_some_and(|dict| {
                !dict.is_empty() && dict.iter().all(|item| item.as_str().is_some())
            })
            && root[1].as_array().is_some())
    {
        if let (Some(dict_arr), Some(traces_arr)) = (
            root.first().and_then(MsgpackValue::as_array),
            root.get(1).and_then(MsgpackValue::as_array),
        ) {
            let mut unpacked = Unpacked::default();
            let mut str_at = |v: Option<&MsgpackValue>| {
                let text = v
                    .and_then(MsgpackValue::as_u64)
                    .and_then(|i| usize::try_from(i).ok())
                    .and_then(|i| dict_arr.get(i))
                    .and_then(MsgpackValue::as_str);
                unpacked.copy(text.unwrap_or(""))
            };
            for trace in traces_arr {
                let Some(spans) = trace.as_array() else {
                    continue;
                };
                for sp in spans {
                    let Some(fields) = sp.as_array() else {
                        continue;
                    };
                    if fields.len() < 8 {
                        continue;
                    }
                    let mut raw = RawDatadogSpan {
                        service: str_at(fields.first())?,
                        name: str_at(fields.get(1))?,
                        resource: str_at(fields.get(2))?,
                        trace_id_low: fields.get(3).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        span_id: fields.get(4).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        parent_id: fields.get(5).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        start_ns: fields.get(6).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        duration_ns: fields.get(7).and_then(MsgpackValue::as_u64).unwrap_or(0),
                        error: fields.get(8).and_then(MsgpackValue::as_i64).unwrap_or(0) as i32,
                        span_type: str_at(fields.get(11))?,
                        ..RawDatadogSpan::default()
                    };
                    if let Some(meta_entries) = fields.get(9).and_then(MsgpackValue::as_map) {
                        for (k, v) in meta_entries {
                            let ks = str_at(Some(k))?;
                            let vs = str_at(Some(v))?;
                            if !ks.is_empty() {
                                raw.meta.push((ks, vs));
                            }
                        }
                    }
                    if let Some(metric_entries) = fields.get(10).and_then(MsgpackValue::as_map) {
                        for (k, v) in metric_entries {
                            let ks = str_at(Some(k))?;
                            if !ks.is_empty() {
                                if let Some(n) = v.as_f64() {
                                    raw.metrics.push((ks, n));
                                }
                            }
                        }
                    }
                    out.push(raw);
                }
            }
            return Ok(out);
        }
    }

    // v0.3 / v0.4 wire shape: [ [ span_map, ... ], ... ]
    for trace in root {
        let spans = if let Some(arr) = trace.as_array() {
            arr
        } else if trace.as_map().is_some() {
            std::slice::from_ref(trace)
        } else {
            continue;
        };
        for sp in spans {
            if sp.as_map().is_none() {
                continue;
            }
            let mut raw = RawDatadogSpan {
                service: sp
                    .get_str_key("service")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("unknown")
                    .to_string(),
                name: sp
                    .get_str_key("name")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("dd.span")
                    .to_string(),
                resource: sp
                    .get_str_key("resource")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                trace_id_low: sp
                    .get_str_key("trace_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                span_id: sp
                    .get_str_key("span_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                parent_id: sp
                    .get_str_key("parent_id")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                start_ns: sp
                    .get_str_key("start")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                duration_ns: sp
                    .get_str_key("duration")
                    .and_then(MsgpackValue::as_u64)
                    .unwrap_or(0),
                error: sp
                    .get_str_key("error")
                    .and_then(MsgpackValue::as_i64)
                    .unwrap_or(0) as i32,
                span_type: sp
                    .get_str_key("type")
                    .and_then(MsgpackValue::as_str)
                    .unwrap_or("")
                    .to_string(),
                ..RawDatadogSpan::default()
            };
            if let Some(meta) = sp.get_str_key("meta").and_then(MsgpackValue::as_map) {
                for (k, v) in meta {
                    if let (Some(ks), Some(vs)) = (k.as_str(), v.as_str()) {
                        raw.meta.push((ks.to_string(), vs.to_string()));
                    }
                }
            }
            if let Some(metrics) = sp.get_str_key("metrics").and_then(MsgpackValue::as_map) {
                for (k, v) in metrics {
                    if let (Some(ks), Some(num)) = (k.as_str(), v.as_f64()) {
                        raw.metrics.push((ks.to_string(), num));
                    }
                }
            }
            out.push(raw);
        }
    }
    Ok(out)
}

fn decode_datadog_traces_proto(bytes: &[u8]) -> Result<Vec<RawDatadogSpan>, WireCodecError> {
    let mut reader = ProtoReader::new(bytes);
    let mut agent_host = String::new();
    let mut agent_env = String::new();
    let mut spans = Vec::new();
    let mut unpacked = Unpacked::default();

    while reader.has_remaining() {
        let (field, wt) = reader.read_tag()?;
        match (field, wt) {
            (1, 2) => agent_host = reader.read_string()?,
            (2, 2) => agent_env = reader.read_string()?,
            (5, 2) => {
                // TracerPayload
                let mut tpr = reader.read_submessage()?;
                let mut tp_host = String::new();
                let mut tp_env = String::new();
                let mut chunks = Vec::new();
                while tpr.has_remaining() {
                    let (f, w) = tpr.read_tag()?;
                    match (f, w) {
                        (6, 2) => chunks.push(tpr.read_submessage()?),
                        (8, 2) => tp_env = tpr.read_string()?,
                        (9, 2) => tp_host = tpr.read_string()?,
                        _ => tpr.skip_field(w)?,
                    }
                }
                let eff_host = if tp_host.is_empty() {
                    agent_host.clone()
                } else {
                    tp_host
                };
                let eff_env = if tp_env.is_empty() {
                    agent_env.clone()
                } else {
                    tp_env
                };
                for mut cr in chunks {
                    while cr.has_remaining() {
                        let (cf, cw) = cr.read_tag()?;
                        if cf == 3 && cw == 2 {
                            unpacked.records(1, texts_bytes([&*eff_host, &*eff_env]))?;
                            let mut sp = read_datadog_proto_span(cr.read_submessage()?)?;
                            if sp.host.is_empty() {
                                sp.host = eff_host.clone();
                            }
                            if sp.env.is_empty() {
                                sp.env = eff_env.clone();
                            }
                            spans.push(sp);
                        } else {
                            cr.skip_field(cw)?;
                        }
                    }
                }
            }
            (11, 2) => {
                // IdxTracerPayload (v1 string table protocol)
                let mut idx_spans = read_datadog_idx_tracer_payload(
                    reader.read_submessage()?,
                    &agent_host,
                    &agent_env,
                    &mut unpacked,
                )?;
                spans.append(&mut idx_spans);
            }
            _ => reader.skip_field(wt)?,
        }
    }
    Ok(spans)
}

fn read_datadog_proto_span(mut r: ProtoReader<'_>) -> Result<RawDatadogSpan, WireCodecError> {
    let mut sp = RawDatadogSpan::default();
    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => sp.service = r.read_string()?,
            (2, 2) => sp.name = r.read_string()?,
            (3, 2) => sp.resource = r.read_string()?,
            (4, 0) => sp.trace_id_low = r.read_varint()?,
            (5, 0) => sp.span_id = r.read_varint()?,
            (6, 0) => sp.parent_id = r.read_varint()?,
            (7, 0) => sp.start_ns = r.read_varint()?,
            (8, 0) => sp.duration_ns = r.read_varint()?,
            (9, 0) => sp.error = r.read_varint()? as i32,
            (10, 2) => {
                let mut kv = r.read_submessage()?;
                let mut k = String::new();
                let mut v = String::new();
                while kv.has_remaining() {
                    let (kf, kw) = kv.read_tag()?;
                    match (kf, kw) {
                        (1, 2) => k = kv.read_string()?,
                        (2, 2) => v = kv.read_string()?,
                        _ => kv.skip_field(kw)?,
                    }
                }
                if !k.is_empty() {
                    sp.meta.push((k, v));
                }
            }
            (11, 2) => {
                let mut kv = r.read_submessage()?;
                let mut k = String::new();
                let mut v = 0.0f64;
                while kv.has_remaining() {
                    let (kf, kw) = kv.read_tag()?;
                    match (kf, kw) {
                        (1, 2) => k = kv.read_string()?,
                        (2, 1) => v = kv.read_f64()?,
                        _ => kv.skip_field(kw)?,
                    }
                }
                if !k.is_empty() {
                    sp.metrics.push((k, v));
                }
            }
            (12, 2) => sp.span_type = r.read_string()?,
            _ => r.skip_field(wt)?,
        }
    }
    Ok(sp)
}

fn read_datadog_idx_tracer_payload(
    mut r: ProtoReader<'_>,
    agent_host: &str,
    agent_env: &str,
    unpacked: &mut Unpacked,
) -> Result<Vec<RawDatadogSpan>, WireCodecError> {
    let mut strings: Vec<String> = Vec::new();
    let mut env_ref = 0usize;
    let mut host_ref = 0usize;
    let mut chunks = Vec::new();

    while r.has_remaining() {
        let (f, wt) = r.read_tag()?;
        match (f, wt) {
            (1, 2) => strings.push(r.read_string()?),
            (7, 0) => env_ref = r.read_varint()? as usize,
            (8, 0) => host_ref = r.read_varint()? as usize,
            (11, 2) => chunks.push(r.read_submessage()?),
            _ => r.skip_field(wt)?,
        }
    }

    let text_at = |idx: usize| strings.get(idx).map_or("", String::as_str);
    let mut copy = |text: &str| unpacked.copy(text);
    let of_payload = |idx: usize, of_agent: &str| match text_at(idx) {
        "" => of_agent.to_string(),
        text => text.to_string(),
    };
    let tp_env = of_payload(env_ref, agent_env);
    let tp_host = of_payload(host_ref, agent_host);

    let mut out = Vec::new();
    for mut cr in chunks {
        let mut trace_id_hex: Option<String> = None;
        let mut spans = Vec::new();
        while cr.has_remaining() {
            let (cf, cw) = cr.read_tag()?;
            match (cf, cw) {
                (4, 2) => spans.push(cr.read_submessage()?),
                (6, 2) => {
                    let b = cr.read_bytes()?;
                    if !b.is_empty() {
                        trace_id_hex = Some(hex::encode(b));
                    }
                }
                _ => cr.skip_field(cw)?,
            }
        }
        for mut sr in spans {
            let mut sp = RawDatadogSpan {
                trace_id_hex: trace_id_hex.as_deref().map(&mut copy).transpose()?,
                env: copy(&tp_env)?,
                host: copy(&tp_host)?,
                ..RawDatadogSpan::default()
            };
            while sr.has_remaining() {
                let (sf, sw) = sr.read_tag()?;
                match (sf, sw) {
                    (1, 0) => sp.service = copy(text_at(sr.read_varint()? as usize))?,
                    (2, 0) => sp.name = copy(text_at(sr.read_varint()? as usize))?,
                    (3, 0) => sp.resource = copy(text_at(sr.read_varint()? as usize))?,
                    (4, 1) => sp.span_id = sr.read_fixed64()?,
                    (5, 0) => sp.parent_id = sr.read_varint()?,
                    (6, 1) => sp.start_ns = sr.read_fixed64()?,
                    (7, 0) => sp.duration_ns = sr.read_varint()?,
                    (8, 0) => sp.error = if sr.read_varint()? != 0 { 1 } else { 0 },
                    (10, 0) => sp.span_type = copy(text_at(sr.read_varint()? as usize))?,
                    (13, 0) => {
                        let e = copy(text_at(sr.read_varint()? as usize))?;
                        if !e.is_empty() {
                            sp.env = e;
                        }
                    }
                    _ => sr.skip_field(sw)?,
                }
            }
            out.push(sp);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ProtoWriter;
    use serde_json::json;

    /// Compared one by one, these would take longer than a test may.
    #[test]
    fn many_tags_are_read_in_a_time_in_line_with_their_number() {
        let number = 150_000;
        let of = |n: usize| [format!("key-{n}:a"), format!("env:{n}"), format!("tag-{n}")];
        let tags: Vec<String> = (0..number).flat_map(of).chain(of(0)).collect();
        let read = datadog_tags_to_key_values(&tags, None);
        assert_eq!(read.len(), number + 2);
    }

    #[test]
    fn datadog_tags_series_proto_and_sketches_proto_cover_all_fields() {
        let tags = vec![
            "env:prod".to_string(),
            "env:prod".to_string(),
            "env:us".to_string(),
            "bare_one".to_string(),
            "bare_one".to_string(),
            "bare_two".to_string(),
            ":empty_key".to_string(),
            "  ".to_string(),
        ];
        let kvs = datadog_tags_to_key_values(&tags, Some("web-1"));
        assert!(kvs.iter().any(|kv| kv.key == "host.name"));
        assert!(kvs.iter().any(|kv| kv.key == "env"));
        assert!(kvs.iter().any(|kv| kv.key == "datadog.tags"));

        // Explicit datadog.tags suppresses bare aggregation
        let kvs2 = datadog_tags_to_key_values(
            &["datadog.tags:custom".to_string(), "bare".to_string()],
            None,
        );
        assert_eq!(kvs2.len(), 1);

        // MetricPayload protobuf: series with host+device resources, counter(1) & gauge(3), NaN skipped, empty metric skipped, unknown field skipped
        let mut payload = ProtoWriter::new();
        // Series 1: counter
        let mut s1 = ProtoWriter::new();
        let mut r_host = ProtoWriter::new();
        r_host.write_string_field(1, "host");
        r_host.write_string_field(2, "srv-1");
        r_host.write_varint_field(99, 1);
        s1.write_bytes_field(1, &r_host.into_bytes());
        let mut r_dev = ProtoWriter::new();
        r_dev.write_string_field(1, "device");
        r_dev.write_string_field(2, "eth0");
        s1.write_bytes_field(1, &r_dev.into_bytes());
        s1.write_string_field(2, "net.rx.bytes");
        s1.write_string_field(3, "env:prod");
        let mut p1 = ProtoWriter::new();
        p1.write_f64_field(1, 512.0);
        p1.write_varint_field(2, 1_700_000_000);
        p1.write_varint_field(99, 0);
        s1.write_bytes_field(4, &p1.into_bytes());
        let mut p2 = ProtoWriter::new();
        p2.write_f64_field(1, 128.0);
        p2.write_varint_field(2, 0); // falls back to now_ns
        s1.write_bytes_field(4, &p2.into_bytes());
        s1.write_varint_field(5, 1); // Count -> Delta Sum
        s1.write_string_field(6, "By");
        s1.write_varint_field(99, 0);
        payload.write_bytes_field(1, &s1.into_bytes());

        // Series 2: gauge with only NaN -> skipped
        let mut s2 = ProtoWriter::new();
        s2.write_string_field(2, "nan.metric");
        let mut p_nan = ProtoWriter::new();
        p_nan.write_f64_field(1, f64::NAN);
        s2.write_bytes_field(4, &p_nan.into_bytes());
        payload.write_bytes_field(1, &s2.into_bytes());

        // Series 3: empty name -> skipped
        let mut s3 = ProtoWriter::new();
        s3.write_string_field(2, "   ");
        payload.write_bytes_field(1, &s3.into_bytes());

        // Unknown top-level field skipped
        payload.write_varint_field(9, 123);

        let now = Utc::now();
        let res = decode_datadog_series_proto(&payload.into_bytes(), now).ok();
        assert!(res.is_some());
        if let Some(m) = res {
            assert_eq!(m.resource_metrics.len(), 1);
            let metrics = &m.resource_metrics[0].scope_metrics[0].metrics;
            assert_eq!(metrics.len(), 1);
            assert_eq!(metrics[0].name, "net.rx.bytes");
            assert_eq!(metrics[0].unit, "By");
        }

        // SketchPayload protobuf: Distribution(3) + Dogsketch(7) + zero-cnt skipped + empty skipped
        let mut spayload = ProtoWriter::new();
        let mut sk1 = ProtoWriter::new();
        sk1.write_string_field(1, "http.latency");
        sk1.write_string_field(2, "web-2");
        sk1.write_string_field(4, "route:/home");
        let mut d1 = ProtoWriter::new();
        d1.write_varint_field(1, 1_700_000_000);
        d1.write_varint_field(2, 4);
        d1.write_f64_field(3, 1.0);
        d1.write_f64_field(4, 9.0);
        d1.write_f64_field(5, 4.5);
        d1.write_f64_field(6, 18.0);
        d1.write_varint_field(99, 0);
        sk1.write_bytes_field(7, &d1.into_bytes());
        let mut d2 = ProtoWriter::new();
        d2.write_varint_field(1, 0); // falls back to now_ns
        d2.write_varint_field(2, 1);
        d2.write_f64_field(6, f64::NAN);
        sk1.write_bytes_field(3, &d2.into_bytes());
        sk1.write_varint_field(99, 0);
        spayload.write_bytes_field(1, &sk1.into_bytes());

        let mut sk_empty = ProtoWriter::new();
        sk_empty.write_string_field(1, "empty.sketch");
        spayload.write_bytes_field(1, &sk_empty.into_bytes());
        spayload.write_varint_field(8, 1);

        let sk_res = decode_datadog_sketches_proto(&spayload.into_bytes(), now).ok();
        assert!(sk_res.is_some());
        if let Some(m) = sk_res {
            assert_eq!(m.resource_metrics.len(), 1);
        }
        assert!(
            wrap_single_resource_metrics(Vec::new(), "s", Some("svc".to_string()))
                .resource_metrics
                .is_empty()
        );
        let wrapped = wrap_single_resource_metrics(
            vec![OtlpMetric {
                name: "x".to_string(),
                description: String::new(),
                unit: String::new(),
                data: OtlpMetricData::Gauge(Vec::new()),
            }],
            "s",
            Some("my-svc".to_string()),
        );
        assert!(wrapped.resource_metrics[0].resource.is_some());
    }

    #[test]
    fn datadog_traces_json_msgpack_v04_v05_and_proto_v02_idx_cover_all_formats(
    ) -> Result<(), UnpackedTooLarge> {
        let now = Utc::now();
        assert!(
            decode_datadog_traces_payload("application/json", b"", false, false, now)?
                .resource_spans
                .is_empty()
        );

        // 1. JSON with tracerPayloads/chunks/spans, string/hex IDs, _dd.p.tid, all span kinds, exception meta
        let json_payload = json!({
            "tracerPayloads": [{
                "chunks": [{
                    "spans": [
                        {
                            "service": "checkout",
                            "name": "http.request",
                            "resource": "POST /pay",
                            "trace_id": "123456789",
                            "span_id": "abcdef01",
                            "parent_id": "100",
                            "start": 1_700_000_000_000_000_000u64,
                            "duration": 5_000_000u64,
                            "error": 1,
                            "type": "web",
                            "meta": {
                                "_dd.p.tid": "0011223344556677",
                                "env": "prod",
                                "span.kind": "server",
                                "error.type": "PaymentError",
                                "error.message": "card declined",
                                "error.stack": "at pay.rs:10",
                                "num_meta": 42
                            },
                            "metrics": { "retry_count": 2.0 }
                        },
                        {
                            "service": "",
                            "name": "",
                            "resource": "",
                            "traceId": "0123456789abcdef0123456789abcdef",
                            "spanId": 0,
                            "parentId": "0",
                            "type": "sql",
                            "meta": { "span.kind": "client" }
                        },
                        { "name": "q", "type": "queue", "meta": { "span.kind": "producer" } },
                        { "name": "c", "type": "worker", "meta": { "span.kind": "consumer" } },
                        { "name": "i", "type": "custom", "meta": { "span.kind": "internal" } },
                        { "name": "o", "type": "web", "meta": { "span.kind": "other" } },
                        { "name": "d", "type": "db" },
                        { "name": "w", "type": "worker" },
                        { "name": "x", "type": "unknown" }
                    ]
                }]
            }]
        });
        let json_bytes = serde_json::to_vec(&json_payload).unwrap_or_default();
        let tr_json =
            decode_datadog_traces_payload("application/json", &json_bytes, false, false, now)?;
        assert!(!tr_json.resource_spans.is_empty());

        // Single object JSON fallback (no content-type json)
        let single =
            br#"{"spans":[{"service":"s","name":"op","trace_id":1,"span_id":2,"parent_id":3}]}"#;
        let tr_single = decode_datadog_traces_payload("text/plain", single, false, false, now)?;
        assert!(!tr_single.resource_spans.is_empty());

        // 2. MessagePack v0.4 (array of span maps)
        let mut mp4 = vec![0x91, 0x91, 0x86];
        for (k, v) in [
            ("service", "mp4svc"),
            ("name", "mp4op"),
            ("resource", "GET /"),
        ] {
            mp4.push(0xa0 | (k.len() as u8));
            mp4.extend_from_slice(k.as_bytes());
            mp4.push(0xa0 | (v.len() as u8));
            mp4.extend_from_slice(v.as_bytes());
        }
        // meta: {"env": "stage"}
        mp4.push(0xa4);
        mp4.extend_from_slice(b"meta");
        mp4.push(0x81);
        mp4.push(0xa3);
        mp4.extend_from_slice(b"env");
        mp4.push(0xa5);
        mp4.extend_from_slice(b"stage");
        // metrics: {"cost": 1}
        mp4.push(0xa7);
        mp4.extend_from_slice(b"metrics");
        mp4.push(0x81);
        mp4.push(0xa4);
        mp4.extend_from_slice(b"cost");
        mp4.push(1);
        // type: "web"
        mp4.push(0xa4);
        mp4.extend_from_slice(b"type");
        mp4.push(0xa3);
        mp4.extend_from_slice(b"web");
        let tr_mp4 = decode_datadog_traces_payload("application/msgpack", &mp4, false, false, now)?;
        assert_eq!(tr_mp4.resource_spans.len(), 1);

        // 3. MessagePack v0.5 ([dict, traces])
        // dict = ["svc5", "op5", "res5", "k1", "v1", "m1", "web"]
        let mut mp5 = vec![0x92, 0x97];
        for s in ["svc5", "op5", "res5", "k1", "v1", "m1", "web"] {
            mp5.push(0xa0 | (s.len() as u8));
            mp5.extend_from_slice(s.as_bytes());
        }
        // traces = [ [ [0,1,2, 10,20,30, 100,50, 0, {3:4}, {5: 2}, 6] ] ]
        mp5.extend_from_slice(&[
            0x91, 0x91, 0x9c, 0, 1, 2, 10, 20, 30, 100, 50, 0, 0x81, 3, 4, 0x81, 5, 2, 6,
        ]);
        let tr_mp5 = decode_datadog_traces_payload("application/msgpack", &mp5, false, true, now)?;
        assert_eq!(tr_mp5.resource_spans.len(), 1);

        // 4. Protobuf AgentPayload (TracerPayload + IdxTracerPayload)
        let mut agent = ProtoWriter::new();
        agent.write_string_field(1, "agent-host");
        agent.write_string_field(2, "agent-env");
        // TracerPayload (field 5)
        let mut tp = ProtoWriter::new();
        tp.write_string_field(8, "tp-env");
        tp.write_string_field(9, "tp-host");
        let mut chunk = ProtoWriter::new();
        let mut pspan = ProtoWriter::new();
        pspan.write_string_field(1, "proto-svc");
        pspan.write_string_field(2, "proto.op");
        pspan.write_string_field(3, "GET /p");
        pspan.write_varint_field(4, 111);
        pspan.write_varint_field(5, 222);
        pspan.write_varint_field(6, 333);
        pspan.write_varint_field(7, 1_000_000);
        pspan.write_varint_field(8, 500);
        pspan.write_varint_field(9, 1);
        let mut meta_kv = ProtoWriter::new();
        meta_kv.write_string_field(1, "error.msg");
        meta_kv.write_string_field(2, "fail");
        pspan.write_bytes_field(10, &meta_kv.into_bytes());
        let mut met_kv = ProtoWriter::new();
        met_kv.write_string_field(1, "score");
        met_kv.write_f64_field(2, 9.5);
        pspan.write_bytes_field(11, &met_kv.into_bytes());
        pspan.write_string_field(12, "web");
        chunk.write_bytes_field(3, &pspan.into_bytes());
        chunk.write_varint_field(99, 0);
        tp.write_bytes_field(6, &chunk.into_bytes());
        tp.write_varint_field(99, 0);
        agent.write_bytes_field(5, &tp.into_bytes());

        // IdxTracerPayload (field 11)
        let mut idx = ProtoWriter::new();
        for s in [
            "", "idx-env", "idx-host", "idx-svc", "idx.op", "idx.res", "http",
        ] {
            idx.write_string_field(1, s);
        }
        idx.write_varint_field(7, 1);
        idx.write_varint_field(8, 2);
        let mut ichunk = ProtoWriter::new();
        ichunk.write_bytes_field(6, &[0xaa; 16]);
        let mut ispan = ProtoWriter::new();
        ispan.write_varint_field(1, 3);
        ispan.write_varint_field(2, 4);
        ispan.write_varint_field(3, 5);
        ispan.write_f64_field(4, f64::from_bits(444));
        ispan.write_varint_field(5, 555);
        ispan.write_f64_field(6, f64::from_bits(2_000_000));
        ispan.write_varint_field(7, 700);
        ispan.write_varint_field(8, 1);
        ispan.write_varint_field(10, 6);
        ispan.write_varint_field(13, 1);
        ispan.write_varint_field(99, 0);
        ichunk.write_bytes_field(4, &ispan.into_bytes());
        ichunk.write_varint_field(99, 0);
        idx.write_bytes_field(11, &ichunk.into_bytes());
        idx.write_varint_field(99, 0);
        agent.write_bytes_field(11, &idx.into_bytes());
        agent.write_varint_field(99, 0);

        let tr_proto = decode_datadog_traces_payload(
            "application/x-protobuf",
            &agent.into_bytes(),
            true,
            false,
            now,
        )?;
        assert_eq!(tr_proto.resource_spans.len(), 2);

        // Unparseable body returns empty
        assert!(decode_datadog_traces_payload(
            "application/octet-stream",
            &[0xc1],
            false,
            false,
            now
        )?
        .resource_spans
        .is_empty());
        Ok(())
    }
}
