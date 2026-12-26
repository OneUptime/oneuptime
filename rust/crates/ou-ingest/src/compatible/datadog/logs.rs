//! Datadog's logs (`/api/v2/logs`) as OpenTelemetry logs, as Node's `DatadogIntake` read them.

use super::tags::{listed_tags, tags_bytes, text_of, Origin, Tags, ORIGIN_ATTRIBUTES, SCOPE_NAME};
use super::*;
use crate::otlp_fields::{
    drop_repeated, logs_by_origin, name_of, names_bytes, push_fields, severity_from_syslog_number,
    stated_unix_nano, MAX_FIELD_LEVELS,
};

// The names what a log says of itself is read from, first to last: those of the Agent and of
// Datadog's log libraries, and the others Datadog's intake reads. Each may be one field
// (`"dd.trace_id"`) or nested (`"dd": {"trace_id"}`).
const STATUS_FIELDS: [&str; 4] = ["status", "severity", "level", "syslog.severity"];
const TIME_FIELDS: [&str; 8] = [
    "timestamp",
    "@timestamp",
    "date",
    "_timestamp",
    "Timestamp",
    "eventTime",
    "published_date",
    "syslog.timestamp",
];
const HOST_FIELDS: [&str; 3] = ["hostname", "host", "syslog.hostname"];
const SERVICE_FIELDS: [&str; 3] = ["service", "syslog.appname", "dd.service"];
const SOURCE_FIELDS: [&str; 2] = ["ddsource", "source"];

/// What Datadog makes of a status that is no level's word, by its first letters.
const STATUS_PREFIXES: [(&str, i32); 13] = [
    ("emerg", 21),
    ("f", 21),
    ("a", 19),
    ("c", 18),
    ("err", 17),
    ("w", 13),
    ("n", 10),
    ("i", 9),
    ("trace", 1),
    ("verbose", 5),
    ("d", 5),
    ("o", 9),
    ("s", 9),
];

/// The logs of a body. `query` has what the logs leave out of themselves: a log library puts its
/// service, its host, its source and its tags in the address. `named_service` is the service the
/// request's header names, whatever the logs say.
pub(super) fn logs_to_otlp(
    body: &[u8],
    query: &[(String, String)],
    named_service: Option<&str>,
    now: DateTime<Utc>,
) -> Result<OtlpLogsRequest, Response> {
    let now_ns = datetime_to_unix_nano(now);
    let mut logs: BTreeMap<Origin, Vec<OtlpLogRecord>> = BTreeMap::new();
    let mut unpacked = Unpacked::default();
    let of_query = texts_bytes(query.iter().flat_map(|(_, value)| value.split(',')));
    for entry in datadog_log_entries(body)? {
        if let Value::Object(log) = entry {
            let of_tags = log.get("ddtags").map_or(0, tags_bytes);
            let shared = of_query + of_tags + names_bytes(&log);
            unpacked.records(1, shared).map_err(too_large)?;
            let (origin, record) = log_of(log, query, named_service, now_ns);
            logs.entry(origin).or_default().push(record);
        }
    }
    Ok(logs_by_origin(&ORIGIN_ATTRIBUTES, SCOPE_NAME, logs))
}

/// A log and where it comes from. What is read of it is taken out of it, and the rest becomes its
/// attributes.
fn log_of(
    mut log: Map<String, Value>,
    query: &[(String, String)],
    named_service: Option<&str>,
    now_ns: u64,
) -> (Origin, OtlpLogRecord) {
    let queried = |name: &str| {
        let (_, value) = query.iter().find(|(key, _)| key == name)?;
        Some(js::trim(value).to_string()).filter(|value| !value.is_empty())
    };
    let body = take(&mut log, &["message"], message_text)
        .or_else(|| {
            take(&mut log, &["msg", "log"], |text| {
                text.as_str().map(String::from)
            })
        })
        .unwrap_or_default();
    let severity_number = take(&mut log, &STATUS_FIELDS, status_severity).unwrap_or(0);
    let time = take(&mut log, &TIME_FIELDS, log_time);
    let host = take(&mut log, &HOST_FIELDS, text_of).or_else(|| queried("hostname"));
    let service = match named_service {
        Some(named) => Some(named.to_string()),
        None => take(&mut log, &SERVICE_FIELDS, text_of).or_else(|| queried("service")),
    };
    let source = take(&mut log, &SOURCE_FIELDS, text_of).or_else(|| queried("ddsource"));
    let own_tags = take(&mut log, &["ddtags"], |tags| {
        (tags.is_string() || tags.is_array()).then(|| tags.clone())
    });
    let queried_tags = queried("ddtags").map(Value::from);
    let tags = Tags::read(
        listed_tags(own_tags.as_ref())
            .into_iter()
            .chain(listed_tags(queried_tags.as_ref())),
    );
    let mut id = |datadog: [&str; 2], other: &str, length| {
        take(&mut log, &datadog, |id| tracer_id(id, length))
            .or_else(|| {
                take(&mut log, &[other], |id| {
                    normalize_hex_id(id.as_str()?, length)
                })
            })
            .unwrap_or_default()
    };
    let trace_id = id(["dd.trace_id", "contextMap.dd.trace_id"], "trace_id", 32);
    let span_id = id(["dd.span_id", "contextMap.dd.span_id"], "span_id", 16);

    let mut attributes = Vec::new();
    attributes.extend(source.map(|source| kv_str("datadog.source", source)));
    push_fields(&mut attributes, &log, "", &[], MAX_FIELD_LEVELS);
    attributes.extend(tags.attributes());
    drop_repeated(&mut attributes);
    let record = OtlpLogRecord {
        time_unix_nano: time.unwrap_or(now_ns),
        observed_time_unix_nano: now_ns,
        severity_number,
        severity_text: canonical_severity_text_for_number(severity_number).to_string(),
        body: Some(AnyValue::String(body)),
        attributes,
        trace_id,
        span_id,
        ..OtlpLogRecord::default()
    };
    (tags.origin(service, host), record)
}

/// Takes the first of the fields `names` that `read` can read out of a log.
fn take<T>(
    log: &mut Map<String, Value>,
    names: &[&str],
    read: impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    names.iter().find_map(|name| take_path(log, name, &read))
}

/// [`take`] of one name: the field of that name, or the one that its parts between the dots lead
/// to. An object that this leaves empty goes too.
fn take_path<T>(
    object: &mut Map<String, Value>,
    name: &str,
    read: &impl Fn(&Value) -> Option<T>,
) -> Option<T> {
    if let Some(value) = object.get(name).and_then(read) {
        object.remove(name);
        return Some(value);
    }
    name.rmatch_indices('.').find_map(|(dot, _)| {
        let (outer, inner) = (&name[..dot], &name[dot + 1..]);
        let nested = object.get_mut(outer)?.as_object_mut()?;
        let value = take_path(nested, inner, read)?;
        if nested.is_empty() {
            object.remove(outer);
        }
        Some(value)
    })
}

/// A message as a log's body: a text as it is, anything else as its JSON.
fn message_text(message: &Value) -> Option<String> {
    match message {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// The severity number of a status: a syslog number, a level's word, or what Datadog makes of
/// any other word. Datadog's words are syslog's, so its `critical` is below its `alert` and its
/// `emergency`, not a logger's highest level.
fn status_severity(status: &Value) -> Option<i32> {
    if let Some(number) = severity_from_syslog_number(status) {
        return Some(number);
    }
    let word = js::trim(status.as_str()?).to_lowercase();
    if word == "critical" {
        return Some(18);
    }
    let number = severity_from_word(&word);
    if number > 0 {
        return Some(number);
    }
    let mut prefixes = STATUS_PREFIXES.iter();
    let (_, number) = prefixes.find(|(prefix, _)| word.starts_with(prefix))?;
    Some(*number)
}

/// When a log says it was written, a date alone being its first moment.
fn log_time(time: &Value) -> Option<u64> {
    stated_unix_nano(time).or_else(|| {
        let midnight = format!("{}T00:00", js::trim(time.as_str()?));
        stated_unix_nano(&Value::from(midnight))
    })
}

/// A trace's or a span's id as Datadog's tracers add it to a log: 64 bits in decimal, or
/// `length` hex digits.
fn tracer_id(id: &Value, length: usize) -> Option<String> {
    let id = name_of(id)?;
    if id.len() <= 20 && id.bytes().all(|digit| digit.is_ascii_digit()) {
        let number: u64 = id.parse().ok()?;
        return (number > 0).then(|| format!("{number:0length$x}"));
    }
    (id.len() == length)
        .then(|| normalize_hex_id(&id, length))
        .flatten()
}

/// The entries of a Datadog log body, as Node's `DatadogIntake.parseLogBody`
/// reads one: a JSON array of logs, or one log; else newline-delimited JSON,
/// a log or an array of them a line, where a line that is neither is passed
/// over, unless no line is. An empty body holds no logs.
fn datadog_log_entries(body: &[u8]) -> Result<Vec<Value>, Response> {
    let text = String::from_utf8_lossy(body);
    if text.trim_matches(js_is_space).is_empty() {
        return Ok(Vec::new());
    }
    let mut unpacked = Unpacked::default();
    let mut read = |text: &str| read_json(text.as_bytes(), &mut unpacked).map_err(too_large);
    if let Some(document) = read(&text)? {
        return match document {
            Value::Array(entries) => Ok(entries),
            Value::Object(_) => Ok(vec![document]),
            _ => Err(datadog_error(
                StatusCode::BAD_REQUEST,
                "The body is JSON, but neither a log nor an array of logs.",
            )),
        };
    }
    let mut entries = Vec::new();
    let mut readable = 0usize;
    for line in text
        .split('\n')
        .map(|line| line.trim_matches(js_is_space))
        .filter(|line| !line.is_empty())
    {
        match read(line)? {
            Some(Value::Array(logs)) => {
                readable += 1;
                entries.extend(logs);
            }
            Some(log @ Value::Object(_)) => {
                readable += 1;
                entries.push(log);
            }
            _ => {}
        }
    }
    if readable == 0 {
        return Err(datadog_error(
            StatusCode::BAD_REQUEST,
            "The body is not a JSON log, an array of logs, or NDJSON.",
        ));
    }
    Ok(entries)
}
