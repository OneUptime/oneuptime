//! Vercel's log drain records as OpenTelemetry logs (Node's `VercelLogDrain`): a Vercel project
//! is a service, and a request's fields have OpenTelemetry's names.

use super::*;
use crate::otlp_fields::{
    first_text, logs_by_origin, milliseconds_unix_nano, normalize_hex_id, scalar_value,
    text_attributes,
};
use crate::wire::{read_json, BodyRefusal};
use ou_config::js;
use ou_telemetry::unpacked::Unpacked;

/// What a record says of where it comes from, as resource attributes.
const ORIGIN_ATTRIBUTES: [&str; 6] = [
    "service.name",
    "cloud.provider",
    "vercel.project.id",
    "vercel.project.name",
    "deployment.environment.name",
    "vercel.deployment.id",
];

/// The attributes that a record's texts become.
const RECORD_TEXTS: [(&str, &str); 15] = [
    ("vercel.log.id", "id"),
    ("vercel.source", "source"),
    ("vercel.host", "host"),
    ("vercel.request.id", "requestId"),
    ("vercel.path", "path"),
    ("vercel.entrypoint", "entrypoint"),
    ("vercel.type", "type"),
    ("vercel.build.id", "buildId"),
    ("vercel.edge_type", "edgeType"),
    ("vercel.execution_region", "executionRegion"),
    ("vercel.branch", "branch"),
    ("vercel.custom_environment", "customEnvironment"),
    ("vercel.destination", "destination"),
    ("vercel.ja3_digest", "ja3Digest"),
    ("vercel.ja4_digest", "ja4Digest"),
];

/// The attributes that the texts of a record's `proxy`, the request it is about, become.
const REQUEST_TEXTS: [(&str, &str); 15] = [
    ("http.request.method", "method"),
    ("server.address", "host"),
    ("url.path", "path"),
    ("http.request.header.referer", "referer"),
    ("client.address", "clientIp"),
    ("url.scheme", "scheme"),
    ("vercel.proxy.region", "region"),
    ("vercel.cache.id", "cacheId"),
    ("vercel.path_type", "pathType"),
    ("vercel.path_type_variant", "pathTypeVariant"),
    ("vercel.id", "vercelId"),
    ("vercel.cache", "vercelCache"),
    ("vercel.lambda_region", "lambdaRegion"),
    ("vercel.waf.action", "wafAction"),
    ("vercel.waf.rule_id", "wafRuleId"),
];

/// The records of a delivery: a JSON array, or NDJSON with a record a line. A line that is no
/// record is passed over, so that it does not cost the delivery its others.
pub(super) fn vercel_records(body: &[u8]) -> Result<Vec<Map<String, Value>>, BodyRefusal> {
    let text = String::from_utf8_lossy(body);
    let text = js::trim(&text);
    let mut json = Unpacked::default();
    let mut values = Vec::new();
    if text.starts_with('[') {
        let Some(Value::Array(listed)) = read_json(text.as_bytes(), &mut json)? else {
            let problem = "Malformed Vercel JSON array payload.";
            return Err(problem.to_string().into());
        };
        values = listed;
    } else {
        for line in text.split('\n') {
            values.extend(read_json(js::trim(line).as_bytes(), &mut json)?);
        }
    }
    let records = values.into_iter().filter_map(|value| match value {
        Value::Object(record) => Some(record),
        _ => None,
    });
    let records: Vec<_> = records.collect();
    Unpacked::default().records(records.len(), 0)?;
    Ok(records)
}

pub(super) fn vercel_logs(records: &[Map<String, Value>], now: DateTime<Utc>) -> OtlpLogsRequest {
    let now_ns = datetime_to_unix_nano(now);
    let mut logs: BTreeMap<[String; 6], Vec<OtlpLogRecord>> = BTreeMap::new();
    for record in records {
        let log = log_of(record, now_ns);
        logs.entry(origin_of(record)).or_default().push(log);
    }
    logs_by_origin(&ORIGIN_ATTRIBUTES, "vercel-log-drain", logs)
}

fn origin_of(record: &Map<String, Value>) -> [String; 6] {
    let text = |field: &str| text_of(record, field).to_string();
    let (id, name) = (text("projectId"), text("projectName"));
    [
        first_text([name.as_str(), &id, "vercel"]),
        "vercel".to_string(),
        id,
        name,
        text("environment"),
        text("deploymentId"),
    ]
}

fn log_of(record: &Map<String, Value>, now_ns: u64) -> OtlpLogRecord {
    let no_request = Map::new();
    let request = record.get("proxy").and_then(Value::as_object);
    let request = request.unwrap_or(&no_request);

    let user_agent = match request.get("userAgent") {
        Some(Value::Array(parts)) => {
            let parts: Vec<&str> = parts.iter().filter_map(Value::as_str).collect();
            parts.join(" ")
        }
        _ => text_of(request, "userAgent").to_string(),
    };
    let texts = RECORD_TEXTS
        .iter()
        .map(|(name, field)| (*name, text_of(record, field)));
    let of_request = REQUEST_TEXTS
        .iter()
        .map(|(name, field)| (*name, text_of(request, field)));
    let agent = [("user_agent.original", user_agent.as_str())];
    let mut attributes: Vec<KeyValue> =
        text_attributes(texts.chain(of_request).chain(agent)).collect();
    let numbers = [
        ("http.response.status_code", record, "statusCode"),
        ("vercel.proxy.status_code", request, "statusCode"),
        ("http.response.body.size", request, "responseByteSize"),
    ];
    attributes.extend(numbers.into_iter().filter_map(|(name, of, field)| {
        Some(KeyValue {
            key: name.to_string(),
            value: AnyValue::Int(whole_number(of, field)?),
        })
    }));

    let id = |names: [&str; 2], length| {
        let mut names = names.iter();
        let id = names.find_map(|name| normalize_hex_id(text_of(record, name), length));
        id.unwrap_or_default()
    };
    OtlpLogRecord {
        time_unix_nano: record
            .get("timestamp")
            .and_then(milliseconds_unix_nano)
            .unwrap_or(now_ns),
        observed_time_unix_nano: now_ns,
        severity_text: text_of(record, "level").to_string(),
        body: Some(AnyValue::String(body_of(record, request))),
        attributes,
        trace_id: id(["traceId", "trace.id"], 32),
        span_id: id(["spanId", "span.id"], 16),
        ..OtlpLogRecord::default()
    }
}

/// A record's message. A request that was logged without one is its own: `GET /checkout 200`.
fn body_of(record: &Map<String, Value>, request: &Map<String, Value>) -> String {
    let message = record.get("message").and_then(Value::as_str);
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        return message.to_string();
    }
    let (method, path) = (text_of(request, "method"), text_of(request, "path"));
    if method.is_empty() && path.is_empty() {
        return String::new();
    }
    let status = whole_number(request, "statusCode").or_else(|| whole_number(record, "statusCode"));
    let status = status.map(|status| status.to_string()).unwrap_or_default();
    let mut parts = vec![method, path, status.as_str()];
    parts.retain(|part| !part.is_empty());
    parts.join(" ")
}

/// A field's text without the white space around it, "" for anything else.
fn text_of<'a>(fields: &'a Map<String, Value>, name: &str) -> &'a str {
    js::trim(fields.get(name).and_then(Value::as_str).unwrap_or(""))
}

fn whole_number(fields: &Map<String, Value>, name: &str) -> Option<i64> {
    match scalar_value(fields.get(name)?)? {
        AnyValue::Int(number) => Some(number),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixtures::{assert_same_logs, body_of as body_of_case, cases, now, TestResult};

    #[test]
    fn a_delivery_is_stored_as_node_stored_it() -> TestResult {
        let cases = cases(include_str!("../../tests/fixtures/node_vercel_logs.json"))?;
        assert!(cases.len() > 20);
        for case in cases {
            let records = vercel_records(&body_of_case(&case)?)?;
            assert_eq!(records.len(), case["records"], "{}", case["name"]);
            assert_same_logs(&case, &case["node"], &vercel_logs(&records, now()))?;
        }
        Ok(())
    }
}
