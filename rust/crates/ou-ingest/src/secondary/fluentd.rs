//! Records from Fluentd and Fluent Bit over HTTP (`POST /fluentd/v1/logs`).

use super::*;
use crate::otlp_fields::{names_bytes, normalize_hex_id, push_fields, stated_unix_nano};
use crate::wire::{read_json, too_large_http, BodyRefusal};
use chrono::Duration as ChronoDuration;
use ou_config::{js, js_json};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};

/// The service of the records of a request whose `x-oneuptime-service-name` header names none.
const DEFAULT_SERVICE_NAME: &str = "Fluentd";

// The fields a log's body, level, trace, span and time are read from, first to last. What is
// read from them is stored as such, not as an attribute.
const BODY_FIELDS: [&str; 5] = ["message", "log", "msg", "body", "text"];
const SEVERITY_FIELDS: [&str; 7] = [
    "level",
    "severity",
    "loglevel",
    "log_level",
    "priority",
    "severityText",
    "severity_text",
];
const TRACE_ID_FIELDS: [&str; 3] = ["trace_id", "traceId", "traceid"];
const SPAN_ID_FIELDS: [&str; 3] = ["span_id", "spanId", "spanid"];
/// The names loggers write a line's time under, then the one the guide's filter writes the time
/// Fluentd gave the event under.
const TIME_FIELDS: [&str; 5] = ["time", "timestamp", "@timestamp", "ts", "fluentd_time"];

/// A time before 2000 is a duration, a count or a clock that was never set.
const EARLIEST_TIME_UNIX_NANO: u64 = 946_684_800_000_000_000;

const INVALID_JSON_MESSAGE: &str =
    "Invalid JSON body on /fluentd/v1/logs (expected JSON object, array, stream, or NDJSON).";
/// What a request with nothing to store is answered, in Node's words.
const NO_RECORDS_MESSAGE: &str = "The request holds no log records OneUptime reads. Send them as JSON, newline-delimited JSON or lines of text: set Fluent Bit's format to json_lines or json.";

pub(super) async fn fluent_ingest(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let token = read_oneuptime_token(&headers);
    let policy = authenticate_http(
        state.key_store.as_ref(),
        &headers,
        token.as_deref(),
        TelemetryIngestSurface::Fluent,
    )
    .await?;
    let policy = pinned_by_header(policy, &headers);
    check_project_signal_shed_429(&state.shedding, &policy, IngestSignal::Logs)?;

    let content_type = header_str(&headers, "content-type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if content_type.contains("msgpack") {
        return Err(json_refusal(
            StatusCode::BAD_REQUEST,
            "MessagePack format is not supported on /fluentd/v1/logs. Send JSON, NDJSON, or plain text.",
        ));
    }

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let mut records = 0;
    let read = || {
        let text = String::from_utf8_lossy(&decoded);
        let (logs, held) = read_logs(&content_type, &text, Utc::now())?;
        records = held;
        Ok(Some(logs))
    };
    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        out_of_the_way(decoded.len(), read),
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::Fluent),
    )
    .await?;

    Ok((StatusCode::OK, Json(json!({ "ingested": records }))).into_response())
}

/// The logs a request holds, received at `now`, and how many they are.
fn read_logs(
    content_type: &str,
    text: &str,
    now: DateTime<Utc>,
) -> Result<(OtlpLogsRequest, usize), Response> {
    let records = read_records(content_type, text)
        .map_err(|refusal| json_refusal(refusal.status(), refusal.to_string()))?;
    let mut unpacked = Unpacked::default();
    for record in &records {
        unpacked
            .records(1, names_bytes(record))
            .map_err(too_large_http)?;
    }
    let req = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![kv_str("service.name", DEFAULT_SERVICE_NAME)],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: records
                    .iter()
                    .map(|record| record_to_log(record, now))
                    .collect(),
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    Ok((req, records.len()))
}

/// The records a request holds: JSON, one document or several one after another,
/// newline-delimited JSON, whose lines that are no JSON are text, or lines of text.
fn read_records(content_type: &str, text: &str) -> Result<Vec<Map<String, Value>>, BodyRefusal> {
    let mut records = Vec::new();
    let (mut json, mut lines) = (Unpacked::default(), Unpacked::default());
    if content_type.starts_with("text/") {
        push_lines(text, &mut records, &mut lines)?;
    } else if content_type.contains("ndjson") || content_type.contains("json-lines") {
        for line in text.lines() {
            match read_json(line.as_bytes(), &mut json)? {
                Some(value) => push_records(value, &mut records, &mut lines)?,
                None => push_lines(line, &mut records, &mut lines)?,
            }
        }
    } else {
        json.json(text.as_bytes())?;
        let (values, refusal) = js_json::documents(text);
        if refusal.is_some() {
            return Err(BodyRefusal::Unreadable(INVALID_JSON_MESSAGE.to_string()));
        }
        for value in values {
            push_records(value, &mut records, &mut lines)?;
        }
    }
    if records.is_empty() {
        return Err(BodyRefusal::Unreadable(NO_RECORDS_MESSAGE.to_string()));
    }
    Ok(records)
}

/// Adds the records `value` holds, as Node's `normalizeLogEntries` found them: a list's items,
/// what a `json` or an `entries` field wraps, text by its lines, and any other object as it is.
/// An object without fields says nothing. Records made of lines are counted in `lines`.
fn push_records(
    value: Value,
    records: &mut Vec<Map<String, Value>>,
    lines: &mut Unpacked,
) -> Result<(), UnpackedTooLarge> {
    match value {
        Value::Null => {}
        Value::String(text) => push_lines(&text, records, lines)?,
        Value::Array(items) => {
            for item in items {
                push_records(item, records, lines)?;
            }
        }
        Value::Object(mut fields) => {
            if let Some(wrapped) = fields.remove("json").or_else(|| fields.remove("entries")) {
                push_records(wrapped, records, lines)?;
            } else if !fields.is_empty() {
                records.push(fields);
            }
        }
        Value::Bool(_) | Value::Number(_) => push_lines(&value.to_string(), records, lines)?,
    }
    Ok(())
}

/// Adds a record for each line of `text` that is not blank, counted in `lines` before.
fn push_lines(
    text: &str,
    records: &mut Vec<Map<String, Value>>,
    lines: &mut Unpacked,
) -> Result<(), UnpackedTooLarge> {
    lines.lines(text)?;
    records.extend(
        text.lines()
            .map(js::trim)
            .filter(|line| !line.is_empty())
            .map(|line| Map::from_iter([("message".to_string(), json!(line))])),
    );
    Ok(())
}

/// A record as a log. Every field that is not its body, level, trace, span or time becomes the
/// attribute `fluentd.<field>`.
fn record_to_log(record: &Map<String, Value>, now: DateTime<Utc>) -> OtlpLogRecord {
    let time = read_record_time(record, now);
    let body = BODY_FIELDS
        .iter()
        .filter_map(|field| record.get(*field))
        .find(|value| !value.is_null())
        .map_or_else(
            || Value::Object(record.clone()).to_string(),
            json_value_to_string,
        );
    let severity_number = first_text(record, &SEVERITY_FIELDS)
        .map_or(0, |level| log_severity_number_from_text(&level));

    let mut read_elsewhere = [
        &BODY_FIELDS[..],
        &SEVERITY_FIELDS,
        &TRACE_ID_FIELDS,
        &SPAN_ID_FIELDS,
    ]
    .concat();
    read_elsewhere.extend(time.map(|(field, _)| field));
    let mut attributes = Vec::new();
    push_fields(
        &mut attributes,
        record,
        "fluentd",
        &read_elsewhere,
        usize::MAX,
    );

    let now_ns = datetime_to_unix_nano(now);
    OtlpLogRecord {
        time_unix_nano: time.map_or(now_ns, |(_, unix_nano)| unix_nano),
        observed_time_unix_nano: now_ns,
        severity_number,
        severity_text: canonical_severity_text_for_number(severity_number).to_string(),
        body: Some(AnyValue::String(body)),
        attributes,
        dropped_attributes_count: 0,
        flags: 0,
        trace_id: record_id(record, &TRACE_ID_FIELDS, 32),
        span_id: record_id(record, &SPAN_ID_FIELDS, 16),
        event_name: String::new(),
    }
}

/// The first of `fields` that holds text or a number, as text.
fn first_text(record: &Map<String, Value>, fields: &[&str]) -> Option<String> {
    fields
        .iter()
        .filter_map(|field| match record.get(*field)? {
            Value::String(text) => Some(js::trim(text).to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .find(|text| !text.is_empty())
}

/// A record's trace or span id as the traces have it: hex in lower case, `length` digits of it.
/// An id in another form is kept as it was sent.
fn record_id(record: &Map<String, Value>, fields: &[&str], length: usize) -> String {
    let sent = first_text(record, fields).unwrap_or_default();
    normalize_hex_id(&sent, length).unwrap_or(sent)
}

/// When a record happened, in nanoseconds since the epoch, and the field that says so (Node's
/// `FluentRecordTime`): the first of [`TIME_FIELDS`] that holds a time a log has, from 2000 to a
/// day after it arrived. Fluentd's HTTP output sends the time it gave an event nowhere else.
fn read_record_time(
    record: &Map<String, Value>,
    arrived: DateTime<Utc>,
) -> Option<(&'static str, u64)> {
    let latest = datetime_to_unix_nano(arrived + ChronoDuration::days(1));
    TIME_FIELDS.into_iter().find_map(|field| {
        let unix_nano = stated_unix_nano(record.get(field)?)?;
        let is_a_logs_time = (EARLIEST_TIME_UNIX_NANO..=latest).contains(&unix_nano);
        is_a_logs_time.then_some((field, unix_nano))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixtures::{self, TestResult};

    /// A log as the fixture has Node's.
    fn as_node_wrote_it(log: &OtlpLogRecord) -> Value {
        let attributes: Map<String, Value> = log
            .attributes
            .iter()
            .map(|attribute| {
                let value = match &attribute.value {
                    AnyValue::Int(whole) => json!(whole),
                    AnyValue::Double(float) => json!(float),
                    AnyValue::Bool(flag) => json!(flag),
                    text => json!(text.to_attr_string()),
                };
                (attribute.key.clone(), value)
            })
            .collect();
        json!({
            "body": log.body.as_ref().map(AnyValue::to_attr_string),
            "severityNumber": log.severity_number,
            "severityText": log.severity_text,
            "traceId": log.trace_id,
            "spanId": log.span_id,
            "timeUnixNano": log.time_unix_nano.to_string(),
            "attributes": attributes,
        })
    }

    /// Requests against what the last Node server made of them (#16924): the message, the level,
    /// the ids, the time, every other field by its whole name, and the shapes records come in.
    #[test]
    fn records_become_the_logs_node_made_of_them() -> TestResult {
        for case in node_fixtures::cases(include_str!(
            "../../tests/fixtures/node_fluentd_requests.json"
        ))? {
            let records = match case["lines"].as_str() {
                Some(lines) => read_records("text/plain", lines),
                None => read_records("application/json", &case["json"].to_string()),
            };
            let logs: Vec<Value> = match records {
                Err(refusal) if refusal.to_string() == NO_RECORDS_MESSAGE => Vec::new(),
                records => records?
                    .iter()
                    .map(|record| as_node_wrote_it(&record_to_log(record, node_fixtures::now())))
                    .collect(),
            };
            let node = case["node"].as_array().ok_or("no logs of Node's")?;
            assert_eq!(logs.len(), node.len(), "{}: how many logs", case["name"]);
            for (ours, node) in logs.iter().zip(node) {
                assert_eq!(ours, node, "{}", case["name"]);
            }
        }
        Ok(())
    }

    #[test]
    fn lines_that_are_no_json_are_text_among_ndjson_and_no_body_elsewhere() -> TestResult {
        let messages = |content_type: &str, text: &str| {
            read_records(content_type, text).map(|records| {
                records
                    .iter()
                    .map(|record| record["message"].clone())
                    .collect::<Vec<Value>>()
            })
        };
        assert_eq!(
            messages(
                "application/x-ndjson",
                "{\"message\":\"a\"}\n\n  b\n[{\"message\":\"c\"}]"
            )?,
            [json!("a"), json!("b"), json!("c")]
        );
        assert_eq!(
            messages("application/json", "{\"message\":\"a\"}{\"message\":\"b\"}")?,
            [json!("a"), json!("b")]
        );
        assert!(messages("application/json", "{\"message\":\"a\"} b").is_err());
        Ok(())
    }

    #[test]
    fn an_id_is_stored_as_its_trace_has_it() {
        let record = Map::from_iter([
            (
                "trace_id".to_string(),
                json!("0AF76519-16CD-43DD-8448-EB211C80319C"),
            ),
            ("span_id".to_string(), json!("ad6b7169203331")),
        ]);
        let log = record_to_log(&record, node_fixtures::now());
        assert_eq!(log.trace_id, "0af7651916cd43dd8448eb211c80319c");
        assert_eq!(log.span_id, "00ad6b7169203331");
    }
}
