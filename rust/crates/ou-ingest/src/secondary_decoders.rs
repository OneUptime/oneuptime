//! Full wire-format decoders & ClickHouse row builders for secondary ingest protocols:
//! - AWS Firehose (OTLP 1.0 length-delimited metric streams, CloudWatch JSON metrics)
//! - Probe Network Flows (`NetworkFlowV1`)

use crate::otlp_bridge::{format_ch_datetime, format_ch_datetime64};
use chrono::{DateTime, Utc};
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::kept_times::is_time_of_probe_kept;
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
        // An exporter that does not know the time says one long past, or one to come.
        let flow_start = Some(parse_event_time(obj.get("flowStartAt"), now))
            .filter(|start| is_time_of_probe_kept(*start, now))
            .unwrap_or(now);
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    #[test]
    fn an_events_time_is_read_as_a_text_or_in_the_unit_its_number_says() {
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

        // parse_event_time
        assert_ne!(
            parse_event_time(Some(&json!("2026-05-01T10:00:00Z")), now),
            now
        );
        assert_ne!(parse_event_time(Some(&json!(1_700_000_000)), now), now);
        assert_eq!(parse_event_time(Some(&json!("not-a-time")), now), now);
        assert_eq!(parse_event_time(None, now), now);
    }

    #[test]
    fn a_flow_of_an_exporter_that_does_not_know_the_time_is_of_when_it_arrived() {
        let now = Utc::now();
        for (days, is_kept) in [
            (-20_000, false),
            (-8, false),
            (-6, true),
            (0, true),
            (2, false),
        ] {
            let began = json!((now + Duration::days(days)).to_rfc3339());
            let flow = json!({
                "exporterIpAddress": "10.0.0.1",
                "sourceIpAddress": "10.0.0.2",
                "destinationIpAddress": "10.0.0.3",
                "flowStartAt": began,
            });
            let rows = build_network_flow_rows("shop", "probe", &[flow], None, now);
            let time = if is_kept {
                parse_event_time(Some(&began), now)
            } else {
                now
            };
            assert_eq!(
                rows[0]["flowStartAt"],
                format_ch_datetime64(time),
                "{began}"
            );
        }
    }
}
