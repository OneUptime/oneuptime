//! Records from Fluentd and Fluent Bit over HTTP (`POST /fluentd/v1/logs`).

use super::*;
use crate::compatible_decoders::normalize_hex_id;
use crate::otlp_fields::push_fields;
use chrono::{Duration as ChronoDuration, NaiveDate};
use ou_config::{js, js_json};

/// The service of the records of a request that names none (`x-oneuptime-service-name`).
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
const EARLIEST_TIME_UNIX_NANO: i128 = 946_684_800 * NANOS_PER_SECOND;
const NANOS_PER_SECOND: i128 = 1_000_000_000;
/// Text longer than this is no time.
const MAX_TIME_TEXT_LENGTH: usize = 64;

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

    let decoded = decode_body_http(&headers, &body, LARGE_BODY_LIMIT, LARGE_BODY_LIMIT, false)?;
    let records = read_records(&content_type, &String::from_utf8_lossy(&decoded))
        .map_err(|message| json_refusal(StatusCode::BAD_REQUEST, message))?;

    let now = Utc::now();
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
    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        &req,
        decoded.len() as u64,
        OverBudget::Refused(TelemetryIngestSurface::Fluent),
    )
    .await?;

    Ok((StatusCode::OK, Json(json!({ "ingested": records.len() }))).into_response())
}

/// The records a request holds: JSON, one document or several one after another,
/// newline-delimited JSON, whose lines that are no JSON are text, or lines of text.
fn read_records(content_type: &str, text: &str) -> Result<Vec<Map<String, Value>>, &'static str> {
    let mut records = Vec::new();
    if content_type.starts_with("text/") {
        push_lines(text, &mut records);
    } else if content_type.contains("ndjson") || content_type.contains("json-lines") {
        for line in text.lines() {
            match js_json::from_str(line) {
                Ok(value) => push_records(value, &mut records),
                Err(_) => push_lines(line, &mut records),
            }
        }
    } else {
        let (values, refusal) = js_json::documents(text);
        if refusal.is_some() {
            return Err("Invalid JSON body on /fluentd/v1/logs (expected JSON object, array, stream, or NDJSON).");
        }
        for value in values {
            push_records(value, &mut records);
        }
    }
    if records.is_empty() {
        return Err(NO_RECORDS_MESSAGE);
    }
    Ok(records)
}

/// Adds the records `value` holds, as Node's `normalizeLogEntries` found them: a list's items,
/// what a `json` or an `entries` field wraps, text by its lines, and any other object as it is.
/// An object without fields says nothing.
fn push_records(value: Value, records: &mut Vec<Map<String, Value>>) {
    match value {
        Value::Null => {}
        Value::String(text) => push_lines(&text, records),
        Value::Array(items) => {
            for item in items {
                push_records(item, records);
            }
        }
        Value::Object(mut fields) => {
            if let Some(wrapped) = fields.remove("json").or_else(|| fields.remove("entries")) {
                push_records(wrapped, records);
            } else if !fields.is_empty() {
                records.push(fields);
            }
        }
        Value::Bool(_) | Value::Number(_) => push_lines(&value.to_string(), records),
    }
}

/// Adds a record for each line of `text` that is not blank.
fn push_lines(text: &str, records: &mut Vec<Map<String, Value>>) {
    records.extend(
        text.lines()
            .map(js::trim)
            .filter(|line| !line.is_empty())
            .map(|line| Map::from_iter([("message".to_string(), json!(line))])),
    );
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
    let latest = i128::from(datetime_to_unix_nano(arrived + ChronoDuration::days(1)));
    TIME_FIELDS.into_iter().find_map(|field| {
        let unix_nano = match record.get(field)? {
            Value::Number(number) => match (number.is_f64(), number.as_f64()) {
                (true, Some(float)) => read_epoch_text(&js::number_to_string(float)),
                _ => read_epoch_text(&number.to_string()),
            },
            Value::String(text) => {
                let text = js::trim(text);
                if text.len() > MAX_TIME_TEXT_LENGTH {
                    return None;
                }
                read_epoch_text(text).or_else(|| read_iso_text(text))
            }
            _ => None,
        }?;
        let is_a_logs_time = (EARLIEST_TIME_UNIX_NANO..=latest).contains(&unix_nano);
        let unix_nano = u64::try_from(unix_nano).ok()?;
        is_a_logs_time.then_some((field, unix_nano))
    })
}

/// An epoch number written out in digits, with a fraction or not, as nanoseconds. Its size tells
/// its unit: past 1e11 it is no time in seconds but one in milliseconds, past 1e14 microseconds,
/// past 1e17 nanoseconds. The digits are moved, not multiplied, so none are lost.
fn read_epoch_text(text: &str) -> Option<i128> {
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let are_digits = |digits: &str| {
        (1..=30).contains(&digits.len()) && digits.bytes().all(|digit| digit.is_ascii_digit())
    };
    if !are_digits(whole) || !fraction.is_none_or(are_digits) {
        return None;
    }
    let magnitude: f64 = text.parse().ok()?;
    let places = [(1e17, 9), (1e14, 6), (1e11, 3)]
        .into_iter()
        .find(|(above, _)| magnitude > *above)
        .map_or(0, |(_, places)| places);
    let (seconds, rest) = whole.split_at(whole.len().checked_sub(places)?);
    let nanos: String = rest
        .chars()
        .chain(fraction.unwrap_or_default().chars())
        .chain("000000000".chars())
        .take(9)
        .collect();
    let seconds: i128 = if seconds.is_empty() {
        0
    } else {
        seconds.parse().ok()?
    };
    Some(seconds * NANOS_PER_SECOND + nanos.parse::<i128>().ok()?)
}

/// An ISO 8601 date and time as nanoseconds since the epoch: `2026-11-14T08:00:00.123456789Z`,
/// with a space for the `T`, its seconds, its fraction and its zone optional (`Z`, `UTC`,
/// `+01:00`, `+0100` or `+01`, after a space or not). Without a zone it is UTC.
fn read_iso_text(text: &str) -> Option<i128> {
    let bytes = text.as_bytes();
    let is = |at: usize, one_of: &[u8]| bytes.get(at).is_some_and(|byte| one_of.contains(byte));
    let number = |from: usize, digits: usize| {
        let digits = bytes.get(from..from + digits)?;
        digits.iter().try_fold(0_i64, |number, digit| {
            digit
                .is_ascii_digit()
                .then(|| number * 10 + i64::from(digit - b'0'))
        })
    };
    let part = |from: usize| u32::try_from(number(from, 2)?).ok();
    if !(is(4, b"-") && is(7, b"-") && is(10, b"Tt ") && is(13, b":")) {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(i32::try_from(number(0, 4)?).ok()?, part(5)?, part(8)?)?;
    let (hour, minute) = (part(11)?, part(14)?);

    let (mut at, mut second, mut nanos) = (16, 0, 0);
    if is(at, b":") {
        second = part(at + 1)?;
        at += 3;
        if is(at, b".,") {
            let places = bytes
                .get(at + 1..)?
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if !(1..=12).contains(&places) {
                return None;
            }
            let kept = places.min(9);
            nanos = number(at + 1, kept)? * 10_i64.pow(u32::try_from(9 - kept).ok()?);
            at += 1 + places;
        }
    }
    if is(at, b" ") {
        at += 1;
    }
    let offset_seconds = match bytes.get(at..)? {
        b"" | b"Z" | b"z" | b"UTC" => 0,
        [sign @ (b'+' | b'-'), offset @ ..] => {
            let minutes_at = match offset {
                [_, _] => None,
                [_, _, _, _] => Some(at + 3),
                [_, _, b':', _, _] => Some(at + 4),
                _ => return None,
            };
            let hours = number(at + 1, 2)?;
            let minutes = minutes_at.map_or(Some(0), |at| number(at, 2))?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let seconds = hours * 3_600 + minutes * 60;
            if *sign == b'-' {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    let seconds = date
        .and_hms_opt(hour, minute, second)?
        .and_utc()
        .timestamp()
        - offset_seconds;
    Some(i128::from(seconds) * NANOS_PER_SECOND + i128::from(nanos))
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
                Err(NO_RECORDS_MESSAGE) => Vec::new(),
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
