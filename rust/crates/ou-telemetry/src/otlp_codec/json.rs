//! OTLP JSON decoders (camelCase + snake_case).

use super::json_tree::{JsonMap, JsonValue};
use super::*;
use ou_config::js_json;

// ============================================================================
// 5. OTLP JSON Decoders (camelCase + snake_case + stringified int64)
// ============================================================================

pub(super) fn json_get<'a>(obj: &'a JsonMap, camel: &str, snake: &str) -> Option<&'a JsonValue> {
    obj.get(camel).or_else(|| obj.get(snake))
}

pub(super) fn json_u64(v: Option<&JsonValue>) -> u64 {
    match v {
        // A negative or fractional number reads as 0.
        Some(JsonValue::Number(n)) => n.as_u64().unwrap_or(0),
        Some(JsonValue::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn json_i64(v: Option<&JsonValue>) -> i64 {
    match v {
        Some(JsonValue::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .unwrap_or(0),
        Some(JsonValue::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn json_f64_opt(v: Option<&JsonValue>) -> Option<f64> {
    let parsed = match v {
        Some(JsonValue::Number(n)) => n.as_f64(),
        Some(JsonValue::String(s)) => s.trim().parse::<f64>().ok(),
        _ => None,
    };
    parsed.filter(|f| f.is_finite())
}

pub(super) fn json_proto3_f64_opt(v: Option<&JsonValue>) -> Option<f64> {
    match v {
        None | Some(JsonValue::Null) => Some(0.0),
        other => json_f64_opt(other),
    }
}

pub(super) fn json_string(v: Option<&JsonValue>) -> String {
    v.and_then(JsonValue::as_str).unwrap_or("").to_string()
}

/// Base64 as Node's `Buffer.from(text, "base64")` reads what `Text.isBase64`
/// passes: standard alphabet, padded to a multiple of four, trailing bits
/// ignored.
pub(super) const BASE64_NODE_ID: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::RequireCanonical),
);

/// An OTLP/JSON id as Node's `Text.convertOtlpIdToHex` reads it: a 16- or
/// 32-character hex id is lowercased, any other base64 is decoded to hex, and
/// other text is kept as it came. (Node's base64 check also lets a `data:`
/// URI prefix through, which no id carries.)
pub(super) fn json_id_hex(v: Option<&JsonValue>) -> String {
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

pub(super) fn parse_any_value_json(v: &JsonValue) -> AnyValue {
    let Some(obj) = v.as_object() else {
        return match v {
            JsonValue::String(s) => AnyValue::String(s.to_string()),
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

pub(super) fn parse_kvs_json(arr: Option<&[JsonValue]>) -> Vec<KeyValue> {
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

pub(super) fn parse_resource_json(v: Option<&JsonValue>) -> Option<OtlpResource> {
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

pub(super) fn parse_scope_json(v: Option<&JsonValue>) -> Option<InstrumentationScope> {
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
        js_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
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

pub(super) fn parse_severity_number_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_ref() {
            "SEVERITY_NUMBER_UNSPECIFIED" => 0,
            "SEVERITY_NUMBER_TRACE" => 1,
            "SEVERITY_NUMBER_TRACE2" => 2,
            "SEVERITY_NUMBER_TRACE3" => 3,
            "SEVERITY_NUMBER_TRACE4" => 4,
            "SEVERITY_NUMBER_DEBUG" => 5,
            "SEVERITY_NUMBER_DEBUG2" => 6,
            "SEVERITY_NUMBER_DEBUG3" => 7,
            "SEVERITY_NUMBER_DEBUG4" => 8,
            "SEVERITY_NUMBER_INFO" => 9,
            "SEVERITY_NUMBER_INFO2" => 10,
            "SEVERITY_NUMBER_INFO3" => 11,
            "SEVERITY_NUMBER_INFO4" => 12,
            "SEVERITY_NUMBER_WARN" => 13,
            "SEVERITY_NUMBER_WARN2" => 14,
            "SEVERITY_NUMBER_WARN3" => 15,
            "SEVERITY_NUMBER_WARN4" => 16,
            "SEVERITY_NUMBER_ERROR" => 17,
            "SEVERITY_NUMBER_ERROR2" => 18,
            "SEVERITY_NUMBER_ERROR3" => 19,
            "SEVERITY_NUMBER_ERROR4" => 20,
            "SEVERITY_NUMBER_FATAL" => 21,
            "SEVERITY_NUMBER_FATAL2" => 22,
            "SEVERITY_NUMBER_FATAL3" => 23,
            "SEVERITY_NUMBER_FATAL4" => 24,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

pub(super) fn parse_span_kind_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_ref() {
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

pub(super) fn parse_span_status_code_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_ref() {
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
        js_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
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

pub(super) fn parse_temporality_json(v: Option<&JsonValue>) -> i32 {
    match v {
        Some(JsonValue::Number(n)) => n.as_i64().unwrap_or(0) as i32,
        Some(JsonValue::String(s)) => match s.as_ref() {
            "AGGREGATION_TEMPORALITY_DELTA" => 1,
            "AGGREGATION_TEMPORALITY_CUMULATIVE" => 2,
            other => other.parse::<i32>().unwrap_or(0),
        },
        _ => 0,
    }
}

pub(super) fn parse_exemplars_json(v: Option<&JsonValue>) -> Vec<OtlpExemplar> {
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

pub(super) fn parse_number_dps_json(v: Option<&JsonValue>) -> Vec<NumberDataPoint> {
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
        js_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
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
                                                sum: json_proto3_f64_opt(po.get("sum"))
                                                    .unwrap_or(f64::NAN),
                                                quantile_values: json_get(
                                                    po,
                                                    "quantileValues",
                                                    "quantile_values",
                                                )
                                                .and_then(JsonValue::as_array)
                                                .map(|a| {
                                                    a.iter()
                                                        .filter_map(JsonValue::as_object)
                                                        .filter_map(|qo| {
                                                            let quantile = json_proto3_f64_opt(
                                                                qo.get("quantile"),
                                                            )?;
                                                            // Not a number in a stale marker,
                                                            // whose quantiles still count.
                                                            let value = json_proto3_f64_opt(
                                                                qo.get("value"),
                                                            )
                                                            .unwrap_or(f64::NAN);
                                                            Some(QuantileValue { quantile, value })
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
        js_json::from_slice(bytes).map_err(|e| CodecError::InvalidJson(e.to_string()))?;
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
