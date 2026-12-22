//! The records a telemetry scan found a finding's data in (Node's
//! `Types/DataSecurity/FindingSampleRecord.ts` at `9d77202ce4e`).
//!
//! Each reference holds when the record was written (ISO 8601 to the millisecond) plus the keys
//! that identify it in ClickHouse (`traceId`, `spanId`, `sessionId`, `logId`, `metricName`), and
//! never a raw value.

use chrono::{DateTime, SecondsFormat, Utc};
use ou_data_classifier::content_fields::FindingSampleRecord;
use ou_database_agent::js::{is_js_uuid, js_trim};
use ou_database_agent::rows::js_date_parse;
use serde_json::Value;
use std::collections::HashSet;

/// The most records one finding keeps (`MAX_FINDING_SAMPLE_RECORDS`).
pub const MAX_FINDING_SAMPLE_RECORDS: usize = 10;

/// The longest a kept trace, span, or session id may be (`MAX_SAMPLE_RECORD_ID_LENGTH`).
pub const MAX_SAMPLE_RECORD_ID_LENGTH: usize = 128;

/// The longest a kept metric name may be (`MAX_SAMPLE_RECORD_METRIC_NAME_LENGTH`).
pub const MAX_SAMPLE_RECORD_METRIC_NAME_LENGTH: usize = 1_024;

/// Input fields for constructing a [`FindingSampleRecord`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SampleRecordInput<'a> {
    /// Timestamp as milliseconds since epoch (takes precedence when present).
    pub time_ms: Option<i64>,
    /// Timestamp as ISO/date string when `time_ms` is absent.
    pub time_text: Option<&'a str>,
    /// Trace id.
    pub trace_id: Option<&'a str>,
    /// Span id.
    pub span_id: Option<&'a str>,
    /// Session id.
    pub session_id: Option<&'a str>,
    /// Log row `_id` (UUID).
    pub log_id: Option<&'a str>,
    /// Metric name (only when not itself holding sensitive data).
    pub metric_name: Option<&'a str>,
}

fn read_id(value: Option<&str>) -> Option<String> {
    let trimmed = js_trim(value?);
    if trimmed.is_empty() || trimmed.encode_utf16().count() > MAX_SAMPLE_RECORD_ID_LENGTH {
        return None;
    }
    Some(trimmed.to_string())
}

fn read_log_id(value: Option<&str>) -> Option<String> {
    let trimmed = js_trim(value?);
    is_js_uuid(trimmed).then(|| trimmed.to_string())
}

fn read_metric_name(value: Option<&str>) -> Option<String> {
    let raw = value?;
    if js_trim(raw).is_empty() || raw.encode_utf16().count() > MAX_SAMPLE_RECORD_METRIC_NAME_LENGTH
    {
        return None;
    }
    Some(raw.to_string())
}

fn read_time_iso(time_ms: Option<i64>, time_text: Option<&str>) -> Option<String> {
    let millis = match time_ms {
        Some(ms) if ms > 0 => Some(ms),
        _ => time_text.and_then(js_date_parse).filter(|ms| *ms > 0),
    }?;
    let dt = DateTime::<Utc>::from_timestamp_millis(millis)?;
    Some(dt.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// Builds a [`FindingSampleRecord`] (`toFindingSampleRecord`), returning `None` if no valid
/// positive timestamp is present.
pub fn to_finding_sample_record(input: SampleRecordInput<'_>) -> Option<FindingSampleRecord> {
    let time = read_time_iso(input.time_ms, input.time_text)?;
    Some(FindingSampleRecord {
        time,
        trace_id: read_id(input.trace_id),
        span_id: read_id(input.span_id),
        session_id: read_id(input.session_id),
        log_id: read_log_id(input.log_id),
        metric_name: read_metric_name(input.metric_name),
    })
}

/// Deduplication key for a [`FindingSampleRecord`] (`getFindingSampleRecordKey`).
pub fn finding_sample_record_key(record: &FindingSampleRecord) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}",
        record.time,
        record.trace_id.as_deref().unwrap_or(""),
        record.span_id.as_deref().unwrap_or(""),
        record.session_id.as_deref().unwrap_or(""),
        record.metric_name.as_deref().unwrap_or(""),
        record.log_id.as_deref().unwrap_or(""),
    )
}

/// Reads stored `DataStoreFinding.sampleRecords` JSON defensively (`readFindingSampleRecords`).
pub fn read_finding_sample_records(value: Option<&Value>) -> Vec<FindingSampleRecord> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if records.len() >= MAX_FINDING_SAMPLE_RECORDS {
            break;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let time_ms = obj.get("time").and_then(|v| {
            v.as_i64().or_else(|| {
                v.as_f64()
                    .filter(|n| n.is_finite() && *n > 0.0)
                    .map(|n| n as i64)
            })
        });
        let time_text = obj.get("time").and_then(Value::as_str);
        let str_of = |key: &str| obj.get(key).and_then(Value::as_str);
        let Some(record) = to_finding_sample_record(SampleRecordInput {
            time_ms,
            time_text,
            trace_id: str_of("traceId"),
            span_id: str_of("spanId"),
            session_id: str_of("sessionId"),
            log_id: str_of("logId"),
            metric_name: str_of("metricName"),
        }) else {
            continue;
        };
        let key = finding_sample_record_key(&record);
        if seen.insert(key) {
            records.push(record);
        }
    }
    records
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sample_records_validate_deduplicate_and_cap() {
        let log_id = "00000000-0000-4000-8000-000000000042";
        let raw = json!([
            {
                "time": "2026-04-01T10:00:00.123Z",
                "traceId": " t1 ",
                "spanId": "s1",
                "logId": log_id
            },
            {
                "time": "2026-04-01T10:00:00.123Z",
                "traceId": "t1",
                "spanId": "s1",
                "logId": log_id
            },
            {
                "time": "not-a-date",
                "traceId": "t2"
            },
            {
                "time": "2026-04-01T10:01:00.000Z",
                "logId": "not-a-uuid",
                "metricName": "http.requests"
            }
        ]);
        let records = read_finding_sample_records(Some(&raw));
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].trace_id.as_deref(), Some("t1"));
        assert_eq!(records[0].log_id.as_deref(), Some(log_id));
        assert_eq!(records[1].log_id, None);
        assert_eq!(records[1].metric_name.as_deref(), Some("http.requests"));
    }
}
