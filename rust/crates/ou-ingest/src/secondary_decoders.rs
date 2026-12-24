//! Full wire-format decoders & ClickHouse row builders for secondary ingest protocols:
//! - AWS Firehose (OTLP 1.0 length-delimited metric streams, CloudWatch JSON metrics,
//!   CloudWatch Logs subscription batches)
//! - Probe Network Flows (`NetworkFlowV1`)

use crate::otlp_bridge::{datetime_to_unix_nano, format_ch_datetime, format_ch_datetime64, kv_str};
use chrono::{DateTime, Utc};
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, log_severity_number_from_text, AnyValue,
    InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpMetric, OtlpMetricData, OtlpMetricsRequest, OtlpResource, ResourceLogs, ResourceMetrics,
    ScopeLogs, ScopeMetrics,
};
use serde_json::{json, Map, Value};

mod pyroscope;

pub use pyroscope::*;

/// The time that an epoch number is in nanoseconds: its size says whether it counts seconds, or
/// milli-, micro- or nanoseconds.
fn epoch_to_ns(num: f64) -> Option<u64> {
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    if num >= 1e17 {
        Some(num as u64)
    } else if num >= 1e14 {
        Some((num * 1_000.0) as u64)
    } else if num >= 1e11 {
        Some((num * 1_000_000.0) as u64)
    } else {
        Some((num * 1_000_000_000.0) as u64)
    }
}

fn json_to_finite_f64(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::String(s) => s.trim().parse::<f64>().ok().filter(|f| f.is_finite()),
        _ => None,
    }
}

// ============================================================================
// 3. AWS Firehose CloudWatch Logs
// ============================================================================

/// Builds an `OtlpLogRecord` from a CloudWatch Logs subscription `logEvent`.
pub fn cloudwatch_log_event_to_otlp(
    ev: &Value,
    log_group: &str,
    log_stream: &str,
    account_id: &str,
    region: &str,
    now_ns: u64,
) -> OtlpLogRecord {
    let msg = ev
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let time_ns = ev
        .get("timestamp")
        .and_then(Value::as_f64)
        .and_then(epoch_to_ns)
        .unwrap_or(now_ns);
    let first_tok = msg
        .trim_start()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|w| !w.is_empty())
        .unwrap_or("");
    let sev_num = {
        let n = log_severity_number_from_text(first_tok);
        if n > 0 {
            n
        } else {
            9
        }
    };
    let mut attrs = vec![kv_str("cloud.provider", "aws")];
    if !log_group.is_empty() {
        attrs.push(kv_str("aws.log_group", log_group));
    }
    if !log_stream.is_empty() {
        attrs.push(kv_str("aws.log_stream", log_stream));
    }
    if !account_id.is_empty() {
        attrs.push(kv_str("cloud.account.id", account_id));
    }
    if !region.is_empty() {
        attrs.push(kv_str("cloud.region", region));
    }
    if let Some(id) = ev
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        attrs.push(kv_str("aws.log_event_id", id));
    }
    OtlpLogRecord {
        time_unix_nano: time_ns,
        observed_time_unix_nano: now_ns,
        severity_number: sev_num,
        severity_text: canonical_severity_text_for_number(sev_num).to_string(),
        body: Some(AnyValue::String(msg)),
        attributes: attrs,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: String::new(),
        span_id: String::new(),
        event_name: String::new(),
    }
}

/// An event's time: RFC 3339 text or an epoch number, `now` for anything else.
fn parse_event_time(val: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    match val {
        Some(Value::String(s)) => DateTime::parse_from_rfc3339(s.trim())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(now),
        Some(Value::Number(n)) => n
            .as_f64()
            .and_then(epoch_to_ns)
            .map(|ns| DateTime::from_timestamp_nanos(ns as i64))
            .unwrap_or(now),
        _ => now,
    }
}

// ============================================================================
// 5. Probe Network Flow (`NetworkFlowV1` full ClickHouse schema)
// ============================================================================

/// Translates probe `flowRecords` into schema-valid `NetworkFlowV1` ClickHouse rows
/// matching `NetworkFlowIngest.ts` and `baseline/schema.sql`.
pub fn build_network_flow_rows(
    project_id: &str,
    probe_id: &str,
    records: &[Value],
    address_names: Option<&Map<String, Value>>,
    now: DateTime<Utc>,
) -> Vec<Value> {
    let mut rows = Vec::with_capacity(records.len());
    let ingested_at_str = format_ch_datetime64(now);
    let created_at_str = format_ch_datetime(now);

    for rec in records {
        let Some(obj) = rec.as_object() else { continue };
        let exporter_ip = obj
            .get("exporterIpAddress")
            .or_else(|| obj.get("exporterIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let src_ip = obj
            .get("sourceIpAddress")
            .or_else(|| obj.get("srcIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let dst_ip = obj
            .get("destinationIpAddress")
            .or_else(|| obj.get("dstIp"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let src_port = obj
            .get("sourcePort")
            .or_else(|| obj.get("srcPort"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 65_535) as i32;
        let dst_port = obj
            .get("destinationPort")
            .or_else(|| obj.get("dstPort"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 65_535) as i32;
        let protocol = obj
            .get("protocolNumber")
            .or_else(|| obj.get("protocol"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 255) as i32;
        let octets = obj
            .get("octets")
            .or_else(|| obj.get("bytes"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let packets = obj.get("packets").and_then(Value::as_u64).unwrap_or(0);
        let flow_start = parse_event_time(obj.get("flowStartAt"), now);
        let flow_end = parse_event_time(obj.get("flowEndAt"), flow_start).max(flow_start);
        let input_if = obj
            .get("inputInterfaceIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        let output_if = obj
            .get("outputInterfaceIndex")
            .and_then(Value::as_i64)
            .unwrap_or(0) as i32;
        let flow_format = obj
            .get("flowFormat")
            .and_then(Value::as_str)
            .unwrap_or("NetFlowV9");
        let sampling_rate = obj
            .get("samplingRate")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .clamp(1, 16_777_216) as i32;
        let flow_count = obj
            .get("flowCount")
            .and_then(Value::as_i64)
            .unwrap_or(1)
            .clamp(1, 1_000_000_000) as i32;
        let device_id = obj
            .get("networkDeviceId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let src_name = address_names
            .and_then(|m| m.get(src_ip))
            .and_then(Value::as_str)
            .unwrap_or("");
        let dst_name = address_names
            .and_then(|m| m.get(dst_ip))
            .and_then(Value::as_str)
            .unwrap_or("");

        rows.push(json!({
            "_id": generate_time_ordered_id(now),
            "createdAt": created_at_str,
            "projectId": project_id,
            "networkDeviceId": device_id,
            "exporterIp": exporter_ip,
            "srcIp": src_ip,
            "dstIp": dst_ip,
            "srcPort": src_port,
            "dstPort": dst_port,
            "protocol": protocol,
            "inputInterfaceIndex": input_if,
            "outputInterfaceIndex": output_if,
            "octets": octets,
            "packets": packets,
            "flowStartAt": format_ch_datetime64(flow_start),
            "flowEndAt": format_ch_datetime64(flow_end),
            "ingestedAt": ingested_at_str,
            "flowFormat": flow_format,
            "samplingRate": sampling_rate,
            "flowCount": flow_count,
            "probeId": probe_id,
            "srcName": src_name,
            "dstName": dst_name,
        }));
    }

    rows
}

/// Builds an `OtlpLogsRequest` from a single `OtlpLogRecord` slice under an optional service name.
pub fn wrap_scope_logs(
    scope_name: &str,
    service_name: Option<&str>,
    records: Vec<OtlpLogRecord>,
) -> OtlpLogsRequest {
    if records.is_empty() {
        return OtlpLogsRequest::default();
    }
    let resource = service_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| OtlpResource {
            attributes: vec![kv_str("service.name", s)],
            dropped_attributes_count: 0,
        });
    OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource,
            scope_logs: vec![ScopeLogs {
                scope: Some(InstrumentationScope {
                    name: scope_name.to_string(),
                    ..InstrumentationScope::default()
                }),
                log_records: records,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn epoch_numbers_and_wrap_scope_logs_cover_edges() {
        let now = Utc::now();
        // Epoch numbers, whose size says their unit
        assert_eq!(epoch_to_ns(-1.0), None);
        assert_eq!(epoch_to_ns(1e18), Some(1_000_000_000_000_000_000));
        assert_eq!(epoch_to_ns(1e15), Some(1_000_000_000_000_000_000));
        assert_eq!(epoch_to_ns(1e12), Some(1_000_000_000_000_000_000));
        assert_eq!(
            epoch_to_ns(1_700_000_000.0),
            Some(1_700_000_000_000_000_000)
        );
        assert!(wrap_scope_logs("s", None, Vec::new())
            .resource_logs
            .is_empty());

        // parse_event_time
        assert_ne!(
            parse_event_time(Some(&json!("2026-05-01T10:00:00Z")), now),
            now
        );
        assert_ne!(parse_event_time(Some(&json!(1_700_000_000)), now), now);
        assert_eq!(parse_event_time(Some(&json!("not-a-time")), now), now);
        assert_eq!(parse_event_time(None, now), now);
    }
}
