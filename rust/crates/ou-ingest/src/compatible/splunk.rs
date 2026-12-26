//! Splunk's HTTP Event Collector (`/services/collector*`): its events and its lines of text as
//! OpenTelemetry logs and metrics, as Node's `SplunkHec` read them.

use super::*;
use crate::otlp_fields::{
    drop_repeated, epoch_unix_nano, logs_by_origin, metrics_by_origin, name_of, names_bytes,
    numeric_text_value, push_fields, severity_from_syslog_number, MAX_FIELD_LEVELS,
};

/// Where an event comes from: its service, its host, and Splunk's own metadata, "" for none.
type Origin = [String; 5];

const ORIGIN_ATTRIBUTES: [&str; 5] = [
    "service.name",
    "host.name",
    "com.splunk.source",
    "com.splunk.sourcetype",
    "com.splunk.index",
];

const SCOPE_NAME: &str = "splunk-hec";

/// The fields a structured event has its message in, first to last: those of loggers and of
/// shippers (Splunk's Docker driver writes `line`, Fluent Bit `log`, journald `MESSAGE`,
/// Serilog's sink `RenderedMessage`).
const BODY_FIELDS: [&str; 7] = [
    "message",
    "msg",
    "log",
    "line",
    "text",
    "MESSAGE",
    "RenderedMessage",
];
/// The fields a level is read from, first to last.
const LEVEL_FIELDS: [&str; 8] = [
    "severity",
    "level",
    "log_level",
    "loglevel",
    "status",
    "Level",
    "PRIORITY",
    "lvl",
];
/// The fields that name a log's service, first to last.
const SERVICE_FIELDS: [&str; 2] = ["service.name", "service"];

/// The request's query string: what its events leave out of themselves.
type HecQuery = Query<Vec<(String, String)>>;

fn splunk_json(status: StatusCode, text: &str, code: u32) -> Response {
    (status, Json(json!({ "text": text, "code": code }))).into_response()
}

fn no_data() -> Response {
    splunk_json(StatusCode::BAD_REQUEST, "No data", 5)
}

fn splunk_invalid_event(text: &str, code: u32, event_num: usize) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "text": text,
            "code": code,
            "invalid-event-number": event_num,
        })),
    )
        .into_response()
}

fn splunk_shed_response(retry_after: u64) -> Response {
    let mut resp = splunk_json(StatusCode::SERVICE_UNAVAILABLE, "Server is busy", 9);
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after.max(1)));
    resp
}

/// The refusal of what comes to too much. HEC's own codes have none for it: `Invalid data
/// format` is the nearest.
fn splunk_too_large(err: UnpackedTooLarge) -> Response {
    splunk_json(StatusCode::PAYLOAD_TOO_LARGE, &err.to_string(), 6)
}

/// The answer to events that were not stored: they are sent again, unless they are too many.
fn splunk_not_stored(refusal: Response) -> Response {
    if refusal.status() == StatusCode::PAYLOAD_TOO_LARGE {
        return refusal;
    }
    splunk_shed_response(5)
}

/// HEC's key, checked as every ingest route's is (`TelemetryIngest`): Node
/// moves it to x-oneuptime-token and refuses it in the guard's own words.
async fn authenticate_splunk(
    state: &TelemetryState,
    headers: &HeaderMap,
) -> Result<TelemetryKeyPolicy, Response> {
    let token = compatible_key(headers, SPLUNK_KEY_SCHEMES);
    authenticate_http(
        state.key_store.as_ref(),
        headers,
        token.as_deref(),
        TelemetryIngestSurface::SplunkHec,
    )
    .await
    .map(|policy| pinned_by_header(policy, headers))
}

pub(super) async fn splunk_hec_health() -> Response {
    splunk_json(StatusCode::OK, "HEC is healthy", 17)
}

pub(super) async fn splunk_hec_events(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): HecQuery,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;

    // Refused when every signal it may carry is shed, counted under the first.
    if let (Some(logs), Some(metrics)) = (
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Logs),
        state
            .shedding
            .check_shed_refusal(&policy.project_id, IngestSignal::Metrics),
    ) {
        logs.count(refused_key(&policy));
        return Ok(splunk_shed_response(
            logs.retry_after_seconds.max(metrics.retry_after_seconds),
        ));
    }

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let events = read_events(&String::from_utf8_lossy(&decoded))?;
    let (logs, metrics) = events_to_otlp(&events, &query, Utc::now()).map_err(splunk_too_large)?;

    let payload_bytes = decoded.len() as u64;
    if !logs.resource_logs.is_empty() {
        ingest_otlp_logs(
            &state,
            &policy,
            &headers,
            &logs,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await
        .map_err(splunk_not_stored)?;
    }
    if !metrics.resource_metrics.is_empty() {
        ingest_otlp_metrics(
            &state,
            &policy,
            &headers,
            &metrics,
            payload_bytes,
            OverBudget::Dropped,
        )
        .await
        .map_err(splunk_not_stored)?;
    }
    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

pub(super) async fn splunk_hec_raw(
    State(state): State<TelemetryState>,
    headers: HeaderMap,
    Query(query): HecQuery,
    body: Bytes,
) -> Result<Response, Response> {
    if state.shedding.is_ingestion_disabled() {
        return Ok(ingestion_disabled_ok_response());
    }
    let policy = authenticate_splunk(&state, &headers).await?;
    if let Some(shed) = state
        .shedding
        .check_shed_refusal(&policy.project_id, IngestSignal::Logs)
    {
        shed.count(refused_key(&policy));
        return Ok(splunk_shed_response(shed.retry_after_seconds));
    }

    let decoded = read_body_http(&headers, &body, LARGE_BODY_LIMIT, false).await?;
    let logs = lines_to_otlp(&String::from_utf8_lossy(&decoded), &query, Utc::now())
        .map_err(splunk_too_large)?;
    if logs.resource_logs.is_empty() {
        return Ok(no_data());
    }
    ingest_otlp_logs(
        &state,
        &policy,
        &headers,
        &logs,
        decoded.len() as u64,
        OverBudget::Dropped,
    )
    .await
    .map_err(splunk_not_stored)?;
    Ok(splunk_json(StatusCode::OK, "Success", 0))
}

/// The events of a body: JSON objects one after another, or a list of them. HEC refuses a body
/// with one event it cannot take as a whole, and names the first.
fn read_events(body: &str) -> Result<Vec<Map<String, Value>>, Response> {
    let body = body.strip_prefix('\u{feff}').unwrap_or(body).trim();
    let invalid_format = |number| splunk_invalid_event("Invalid data format", 6, number);
    Unpacked::default()
        .json(body.as_bytes())
        .map_err(splunk_too_large)?;
    let (sent, refusal) = if body.starts_with('[') {
        let sent = js_json::from_str::<Vec<Value>>(body).map_err(|_| invalid_format(0))?;
        (sent, None)
    } else {
        js_json::documents(body)
    };
    if sent.is_empty() && refusal.is_none() {
        return Err(no_data());
    }
    let mut events = Vec::with_capacity(sent.len());
    for (number, event) in sent.into_iter().enumerate() {
        let Value::Object(event) = event else {
            return Err(invalid_format(number));
        };
        let is_blank = match event.get("event") {
            None => {
                return Err(splunk_invalid_event("Event field is required", 12, number));
            }
            Some(Value::Null) => true,
            Some(Value::String(text)) => text.trim().is_empty(),
            Some(Value::Array(items)) => items.is_empty(),
            Some(Value::Object(fields)) => fields.is_empty(),
            Some(Value::Bool(_) | Value::Number(_)) => false,
        };
        if is_blank {
            let refused = splunk_invalid_event("Event field cannot be blank", 13, number);
            return Err(refused);
        }
        events.push(event);
    }
    match refusal {
        Some(_) => Err(invalid_format(events.len())),
        None => Ok(events),
    }
}

/// The logs and the metrics that events are. An event `metric` is its measurements, any other
/// one a log.
fn events_to_otlp(
    events: &[Map<String, Value>],
    query: &[(String, String)],
    now: DateTime<Utc>,
) -> Result<(OtlpLogsRequest, OtlpMetricsRequest), UnpackedTooLarge> {
    let now_ns = datetime_to_unix_nano(now);
    let queried_time = queried_time(query);
    let of_query = query_bytes(query);
    let mut unpacked = Unpacked::default();
    let mut logs: BTreeMap<Origin, Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut metrics: BTreeMap<Origin, Vec<OtlpMetric>> = BTreeMap::new();
    for sent in events {
        let event = sent.get("event").unwrap_or(&Value::Null);
        let fields = sent.get("fields").and_then(Value::as_object);
        let held = [fields, event.as_object()].into_iter().flatten();
        let names = held.map(names_bytes).fold(of_query, usize::saturating_add);
        unpacked.records(1, names)?;
        let time = sent
            .get("time")
            .and_then(epoch_unix_nano)
            .or(queried_time)
            .unwrap_or(now_ns);
        if event.as_str() == Some("metric") {
            // `service` is a dimension of a metric like any other.
            let service = first_of([fields, None], &SERVICE_FIELDS[..1], name_of);
            let measured = metrics_of(fields, time, &mut unpacked)?;
            if !measured.is_empty() {
                metrics
                    .entry(origin_of(Some(sent), service, query))
                    .or_default()
                    .extend(measured);
            }
        } else {
            let service = first_of([fields, event.as_object()], &SERVICE_FIELDS, name_of);
            logs.entry(origin_of(Some(sent), service, query))
                .or_default()
                .push(log_of(event, fields, time, now_ns));
        }
    }
    Ok((
        logs_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, logs),
        metrics_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, metrics),
    ))
}

/// The lines of a raw body as logs. A line is all that is known of it: its time and its origin
/// are the query string's, and it has no level.
fn lines_to_otlp(
    body: &str,
    query: &[(String, String)],
    now: DateTime<Utc>,
) -> Result<OtlpLogsRequest, UnpackedTooLarge> {
    let now_ns = datetime_to_unix_nano(now);
    let time = queried_time(query).unwrap_or(now_ns);
    let lines = body.strip_prefix('\u{feff}').unwrap_or(body).lines();
    let lines = lines.filter(|line| !line.trim().is_empty());
    Unpacked::default().records(lines.clone().count(), query_bytes(query))?;
    let records: Vec<OtlpLogRecord> = lines
        .map(|line| OtlpLogRecord {
            time_unix_nano: time,
            observed_time_unix_nano: now_ns,
            severity_text: canonical_severity_text_for_number(0).to_string(),
            body: Some(AnyValue::String(line.to_string())),
            ..OtlpLogRecord::default()
        })
        .collect();
    let mut logs = BTreeMap::new();
    if !records.is_empty() {
        logs.insert(origin_of(None, None, query), records);
    }
    Ok(logs_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, logs))
}

/// What a record's copy of the query string's texts takes.
fn query_bytes(query: &[(String, String)]) -> usize {
    texts_bytes(query.iter().map(|(_, value)| value.as_str()))
}

/// What the query string says `name` is.
fn queried(query: &[(String, String)], name: &str) -> Option<Value> {
    let (_, value) = query.iter().find(|(key, _)| key == name)?;
    Some(Value::from(value.as_str()))
}

fn queried_time(query: &[(String, String)]) -> Option<u64> {
    queried(query, "time").as_ref().and_then(epoch_unix_nano)
}

/// Where an event comes from: what it says itself, else what the query string does.
fn origin_of(
    event: Option<&Map<String, Value>>,
    service: Option<String>,
    query: &[(String, String)],
) -> Origin {
    let said = |name: &str| {
        event
            .and_then(|event| event.get(name))
            .and_then(name_of)
            .or_else(|| queried(query, name).as_ref().and_then(name_of))
            .unwrap_or_default()
    };
    [
        service.unwrap_or_default(),
        said("host"),
        said("source"),
        said("sourcetype"),
        said("index"),
    ]
}

/// The first of `names` that `read` can read: in an event's `fields`, then in the event itself.
fn first_of<T>(
    holders: [Option<&Map<String, Value>>; 2],
    names: &[&str],
    read: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    holders
        .into_iter()
        .flatten()
        .find_map(|holder| names.iter().find_map(|name| read(holder.get(*name)?)))
}

/// An event as a log: its message is the body, and the rest of it and its `fields`, which win
/// over it, are attributes.
fn log_of(
    event: &Value,
    fields: Option<&Map<String, Value>>,
    time_unix_nano: u64,
    now_ns: u64,
) -> OtlpLogRecord {
    let said = event.as_object();
    let message = said.and_then(|said| {
        BODY_FIELDS.into_iter().find_map(|name| {
            let text = said.get(name)?.as_str()?;
            (!text.is_empty()).then_some((name, text))
        })
    });
    let body = match (message, event) {
        (Some((_, text)), _) => text.to_string(),
        (None, Value::String(text)) => text.clone(),
        (None, event) => event.to_string(),
    };

    let mut attributes = Vec::new();
    if let Some(fields) = fields {
        let skip = &SERVICE_FIELDS[..1];
        push_fields(&mut attributes, fields, "", skip, MAX_FIELD_LEVELS);
    }
    if let Some(said) = said {
        let skip = message.map(|(name, _)| name);
        push_fields(&mut attributes, said, "", skip.as_slice(), MAX_FIELD_LEVELS);
    }
    drop_repeated(&mut attributes);

    let holders = [fields, said];
    let severity_number = fields
        .and_then(collector_severity)
        .or_else(|| {
            let mut holders = holders.into_iter().flatten();
            holders.find_map(|holder| {
                let mut stated = LEVEL_FIELDS
                    .iter()
                    .filter_map(|name| level_severity(name, holder.get(*name)?));
                stated.next()
            })
        })
        .unwrap_or(0);
    let id = |names: &[&str], length| {
        first_of(holders, names, |id| normalize_hex_id(id.as_str()?, length)).unwrap_or_default()
    };
    OtlpLogRecord {
        time_unix_nano,
        observed_time_unix_nano: now_ns,
        severity_number,
        severity_text: canonical_severity_text_for_number(severity_number).to_string(),
        body: Some(AnyValue::String(body)),
        attributes,
        trace_id: id(&["trace_id", "traceId"], 32),
        span_id: id(&["span_id", "spanId"], 16),
        ..OtlpLogRecord::default()
    }
}

/// The severity number the OpenTelemetry Collector's exporter writes among an event's fields, or
/// that of the text it writes.
fn collector_severity(fields: &Map<String, Value>) -> Option<i32> {
    let number = fields
        .get("otel.log.severity.number")
        .and_then(name_of)
        .and_then(|number| number.parse().ok())
        .filter(|number| (1..=24).contains(number));
    number.or_else(|| {
        let text = fields.get("otel.log.severity.text")?.as_str()?;
        Some(severity_from_word(text)).filter(|number| *number > 0)
    })
}

/// The severity number of the level a field states: a level's word, or a syslog number. A
/// `status` that is a number is an HTTP or an exit status.
fn level_severity(field: &str, value: &Value) -> Option<i32> {
    let of_word = value.as_str().map_or(0, severity_from_word);
    if of_word > 0 {
        return Some(of_word);
    }
    (field != "status")
        .then(|| severity_from_syslog_number(value))
        .flatten()
}

/// The measurements of a metric event, each a gauge with the event's other fields as attributes.
fn metrics_of(
    fields: Option<&Map<String, Value>>,
    time_unix_nano: u64,
    unpacked: &mut Unpacked,
) -> Result<Vec<OtlpMetric>, UnpackedTooLarge> {
    let Some(fields) = fields else {
        return Ok(Vec::new());
    };
    let skip: Vec<&str> = fields
        .keys()
        .map(String::as_str)
        .filter(|name| {
            matches!(*name, "metric_name" | "_value" | "service.name")
                || name.starts_with("metric_name:")
        })
        .collect();
    let mut attributes = Vec::new();
    push_fields(&mut attributes, fields, "", &skip, MAX_FIELD_LEVELS);
    drop_repeated(&mut attributes);
    let measurements = splunk_measurements(fields);
    unpacked.records(measurements.len(), attributes_bytes(&attributes))?;
    Ok(measurements
        .into_iter()
        .map(|(name, value)| OtlpMetric {
            name,
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                attributes: attributes.clone(),
                time_unix_nano,
                value: Some(NumberValue::Double(value)),
                ..NumberDataPoint::default()
            }]),
            ..OtlpMetric::default()
        })
        .collect())
}

/// A metric event's measurements as Node's `measurementsOf` and
/// `readMetricValue` read them: `metric_name` with `_value`, then each
/// `metric_name:<name>` with its own value. A name is trimmed and a blank
/// one passed over; a value is a number, or numeric text of at most 64
/// characters ("42", "0.5", "1e3"); "NaN", "+Inf" and anything else are no
/// value.
fn splunk_measurements(fields: &Map<String, Value>) -> Vec<(String, f64)> {
    let single = fields
        .get("metric_name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(|name| (name, fields.get("_value")));
    let prefixed = fields.iter().filter_map(|(key, value)| {
        let name = key.strip_prefix("metric_name:")?.trim();
        (!name.is_empty()).then_some((name, Some(value)))
    });
    single
        .into_iter()
        .chain(prefixed)
        .filter_map(|(name, value)| Some((name.to_string(), splunk_metric_value(value?)?)))
        .collect()
}

fn splunk_metric_value(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => (text.trim().len() <= 64)
            .then(|| numeric_text_value(text))
            .flatten(),
        other => other.as_f64(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixtures::{self, TestResult};

    /// Events and lines of text, and what the last Node server's own code made of them.
    const NODE: &str = include_str!("../../tests/fixtures/node_splunk_events.json");

    #[tokio::test]
    async fn events_and_lines_are_stored_as_node_stored_them() -> TestResult {
        let now = node_fixtures::now();
        for case in node_fixtures::cases(NODE)? {
            let query = node_fixtures::query_of(&case);
            let events = match (case["raw"].as_str(), case["events"].as_str()) {
                (Some(lines), _) => Ok((lines_to_otlp(lines, &query, now)?, Default::default())),
                (None, events) => match read_events(events.unwrap_or_default()) {
                    Ok(events) => Ok(events_to_otlp(&events, &query, now)?),
                    Err(refusal) => Err(refusal),
                },
            };
            match events {
                Ok((logs, metrics)) => {
                    assert_eq!(case["refused"], Value::Null, "{}", case["name"]);
                    let node = &case["node"];
                    node_fixtures::assert_same_logs(&case, &node["logs"], &logs)?;
                    node_fixtures::assert_same_metrics(&case, &node["metrics"], &metrics)?;
                }
                Err(refusal) => {
                    let (status, body) = node_fixtures::refusal(refusal).await?;
                    let refused = json!({ "httpStatus": status, "body": body });
                    assert_eq!(refused, case["refused"], "{}", case["name"]);
                }
            }
        }
        Ok(())
    }

    /// Node filed a structured event under no service when only the event itself named one.
    #[test]
    fn an_events_own_service_names_it_when_its_fields_do_not() -> TestResult {
        let events = [
            json!({ "event": { "message": "a", "service": "checkout" } }),
            json!({ "event": { "message": "b", "service": "checkout" }, "fields": { "service": "web" } }),
        ];
        let body: String = events.iter().map(Value::to_string).collect();
        let events = read_events(&body).map_err(|refusal| refusal.status().to_string())?;
        let (logs, _) = events_to_otlp(&events, &[], node_fixtures::now())?;
        let rows = materialize_otlp_logs_to_json("project", &logs, None, None, Utc::now());
        let named: Vec<_> = rows
            .iter()
            .map(|row| (&row["body"], &row["attributes"]["resource.service.name"]))
            .collect();
        assert_eq!(
            named,
            [
                (&json!("a"), &json!("checkout")),
                (&json!("b"), &json!("web"))
            ]
        );
        Ok(())
    }
}
