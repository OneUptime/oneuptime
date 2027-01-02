//! The logs of a Google Cloud project as its log sinks push them through Pub/Sub (Node's
//! `CloudLoggingEntries`): an entry of Cloud Logging is a log of the resource that it says it
//! comes from, so it is on that resource's page.

use crate::otlp_bridge::kv_str;
use crate::otlp_fields::{
    drop_repeated, first_text, named_scope, names_bytes, normalize_hex_id, numeric_text_value,
    push_fields, scalar_value, severity_from_word, stated_unix_nano, text_attributes,
    MAX_FIELD_LEVELS,
};
use crate::wire::read_json;
use ou_config::js_json;
use ou_telemetry::discovery::cloud_monitored::{google_region, MonitoredResource};
use ou_telemetry::otlp_codec::{
    canonical_severity_text_for_number, AnyValue, KeyValue, OtlpLogRecord, OtlpLogsRequest,
    OtlpResource, ResourceLogs, ScopeLogs,
};
use ou_telemetry::unpacked::{Unpacked, UnpackedTooLarge};
use percent_encoding::percent_decode_str;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

/// What Pub/Sub pushes: the text of a message, the attributes it was published with and the
/// subscription it comes through.
pub(crate) struct PushedMessage<'a> {
    pub(crate) text: &'a str,
    pub(crate) attributes: HashMap<String, String>,
    pub(crate) subscription: &'a str,
}

/// Where an entry comes from, "" for what it does not say.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EntryOrigin {
    pub(crate) project: String,
    pub(crate) region: String,
    /// The log's id: `run.googleapis.com/requests`.
    pub(crate) log_id: String,
}

/// A pushed message as a log, and where it comes from. A message that is no entry of Cloud
/// Logging, which something else published to the topic, is its text.
pub(crate) fn read_message(
    message: PushedMessage<'_>,
    service_name: &str,
    connection_id: &str,
    now_ns: u64,
) -> Result<(OtlpLogsRequest, EntryOrigin), UnpackedTooLarge> {
    let mut unpacked = Unpacked::default();
    let entry = read_json(message.text.as_bytes(), &mut unpacked)?.unwrap_or_default();
    let payload = entry["jsonPayload"].as_object();
    unpacked.add(payload.map_or(0, names_bytes))?;
    let labels = labels_of(&entry["resource"]["labels"]);
    let origin = origin_of(text_of(&entry["logName"]), &labels);
    let kind = text_of(&entry["resource"]["type"]);
    let mut attributes: Vec<KeyValue> = text_attributes([
        ("service.name", service_name),
        ("cloud.provider", "gcp"),
        ("oneuptime.cloud.connection.id", connection_id),
        ("cloud.account.id", &origin.project),
        ("cloud.region", &origin.region),
        ("gcp.resource_type", kind),
    ])
    .collect();
    let filed = filed_under(kind, &labels, &origin.project);
    attributes.extend(filed.into_iter().map(|(name, id)| kv_str(name, id)));
    attributes.extend(labels.into_iter().map(|(name, text)| kv_str(name, text)));
    drop_repeated(&mut attributes);
    let logs = OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes,
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: named_scope("oneuptime-gcp-pubsub"),
                log_records: vec![log_of(&entry, message, &origin.log_id, now_ns)],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    };
    Ok((logs, origin))
}

/// The project, the region and the log of an entry with the name `log_name`
/// (`projects/<project>/logs/<id>`) and its resource's `labels`.
fn origin_of(log_name: &str, labels: &BTreeMap<String, String>) -> EntryOrigin {
    let label = |name: &str| labels.get(name).map_or("", String::as_str);
    let named = log_name.strip_prefix("projects/");
    let named = named.and_then(|rest| rest.split_once('/'));
    let location = [label("location"), label("zone"), label("region")];
    let (_, id) = log_name.split_once("/logs/").unwrap_or_default();
    let decoded = percent_decode_str(id).decode_utf8();
    EntryOrigin {
        project: first_text([
            label("project_id"),
            named.map_or("", |(project, _)| project),
        ]),
        region: google_region(&first_text(location)).to_string(),
        log_id: decoded.map_or_else(|_| id.to_string(), |id| id.into_owned()),
    }
}

/// What the resource of an entry is called where its metrics are filed, and the function that it
/// is. Nothing for a kind of resource that is not listed under Cloud.
fn filed_under(
    kind: &str,
    labels: &BTreeMap<String, String>,
    project: &str,
) -> Vec<(&'static str, String)> {
    // The logs of a load balancer are of one kind, its metrics of another.
    let kind_of_metrics = match kind {
        "http_load_balancer" => "https_lb_rule",
        _ => kind,
    };
    let as_a_metrics =
        |(name, text): (&String, &String)| (format!("resource.{name}"), text.clone());
    let mut attributes: BTreeMap<String, String> = labels.iter().map(as_a_metrics).collect();
    attributes.extend([
        (
            "resource.gcp.resource_type".to_string(),
            kind_of_metrics.to_string(),
        ),
        ("resource.project_id".to_string(), project.to_string()),
    ]);
    let resource = MonitoredResource::of("logging.googleapis.com", &attributes);
    let mut filed: Vec<_> = resource
        .map(|resource| ("cloud.resource_id", resource.provider_resource_id))
        .into_iter()
        .collect();
    let function = labels.get("function_name").filter(|name| !name.is_empty());
    if let Some(function) = function.filter(|_| kind == "cloud_function") {
        filed.extend([
            ("cloud.platform", "gcp_cloud_functions".to_string()),
            ("faas.name", function.clone()),
        ]);
    }
    filed
}

/// The log that an entry is.
fn log_of(entry: &Value, message: PushedMessage<'_>, log_id: &str, now_ns: u64) -> OtlpLogRecord {
    let log_name = text_of(&entry["logName"]);
    let mut attributes: Vec<KeyValue> = text_attributes([
        ("gcp.log.name", log_name),
        ("gcp.log.id", log_id),
        ("gcp.log.insert_id", text_of(&entry["insertId"])),
    ])
    .collect();
    if log_name.is_empty() {
        let published = message.attributes.into_iter();
        attributes.extend(published.map(|(name, text)| kv_str(name, text)));
        attributes.extend(text_attributes([(
            "gcp.pubsub.subscription",
            message.subscription,
        )]));
    }
    let labels = labels_of(&entry["labels"]).into_iter();
    let labels = labels.filter(|(_, text)| !text.is_empty());
    attributes.extend(labels.map(|(name, text)| kv_str(format!("gcp.label.{name}"), text)));
    let body = body_of(entry, message.text, &mut attributes);
    attributes.extend(details_of(entry));

    let (written, received) = (&entry["timestamp"], &entry["receiveTimestamp"]);
    let (written, received) = (stated_unix_nano(written), stated_unix_nano(received));
    let severity_number = severity_of(text_of(&entry["severity"]));
    let trace = text_of(&entry["trace"]);
    let trace = trace.rsplit_once("/traces/").map_or(trace, |(_, id)| id);
    let trace_id = normalize_hex_id(trace, 32);
    // A span without its trace is no span.
    let span_id = trace_id
        .as_ref()
        .and_then(|_| normalize_hex_id(text_of(&entry["spanId"]), 16));
    OtlpLogRecord {
        time_unix_nano: written.or(received).unwrap_or(now_ns),
        observed_time_unix_nano: received.or(written).unwrap_or(now_ns),
        severity_number,
        severity_text: canonical_severity_text_for_number(severity_number).to_string(),
        body: Some(AnyValue::String(body)),
        attributes,
        trace_id: trace_id.unwrap_or_default(),
        span_id: span_id.unwrap_or_default(),
        ..OtlpLogRecord::default()
    }
}

/// The text of an entry: its text payload, the message of its JSON payload, whose other fields
/// are then attributes, or that payload. An entry without either is kept whole, `sent`: the one
/// of a request, which has no message, and an audit log's, whose security event is read from its
/// id, its time and its resource too.
fn body_of(entry: &Value, sent: &str, attributes: &mut Vec<KeyValue>) -> String {
    if let Some(text) = entry["textPayload"].as_str() {
        return text.to_string();
    }
    let Some(payload) = entry["jsonPayload"].as_object() else {
        return sent.to_string();
    };
    for name in ["message", "msg"] {
        if let Some(message) = payload.get(name).and_then(Value::as_str) {
            let depth = MAX_FIELD_LEVELS;
            push_fields(attributes, payload, "gcp.json_payload", &[name], depth);
            return message.to_string();
        }
    }
    // `payload` has its fields in the order of their names, not in the one they were sent in.
    let sent_entry = js_json::parse(sent);
    let payload = sent_entry
        .as_ref()
        .and_then(|entry| entry.as_object()?.get("jsonPayload"));
    payload.map_or_else(|| sent.to_string(), js_json::stringify)
}

/// What an entry says of the call, the request, the operation and the place in the code that it
/// is about, in OpenTelemetry's names where there are some.
fn details_of(entry: &Value) -> impl Iterator<Item = KeyValue> {
    let (audit, request) = (&entry["protoPayload"], &entry["httpRequest"]);
    let (operation, source) = (&entry["operation"], &entry["sourceLocation"]);
    // Google writes a number of 64 bits as text.
    let number = |value: &Value| {
        value
            .as_f64()
            .or_else(|| numeric_text_value(value.as_str()?))
    };
    let latency = text_of(&request["latency"]).strip_suffix('s');
    let details = [
        ("gcp.audit.service_name", audit["serviceName"].clone()),
        ("gcp.audit.method_name", audit["methodName"].clone()),
        ("gcp.audit.resource_name", audit["resourceName"].clone()),
        (
            "enduser.id",
            audit["authenticationInfo"]["principalEmail"].clone(),
        ),
        (
            "client.address",
            audit["requestMetadata"]["callerIp"].clone(),
        ),
        ("gcp.audit.status_code", audit["status"]["code"].clone()),
        ("http.request.method", request["requestMethod"].clone()),
        ("url.full", request["requestUrl"].clone()),
        ("http.response.status_code", request["status"].clone()),
        ("user_agent.original", request["userAgent"].clone()),
        ("client.address", request["remoteIp"].clone()),
        ("network.protocol.name", request["protocol"].clone()),
        (
            "http.response.body.size",
            json!(number(&request["responseSize"])),
        ),
        (
            "http.server.request.duration",
            json!(latency.and_then(numeric_text_value)),
        ),
        ("gcp.operation.id", operation["id"].clone()),
        ("gcp.operation.producer", operation["producer"].clone()),
        ("code.filepath", source["file"].clone()),
        ("code.lineno", json!(number(&source["line"]))),
        ("code.function", source["function"].clone()),
    ];
    details.into_iter().filter_map(|(name, value)| {
        let value = scalar_value(&value).filter(|_| value != "")?;
        Some(KeyValue {
            key: name.to_string(),
            value,
        })
    })
}

/// The severity number of a level of Cloud Logging, the words that other tools write further down
/// where Google's own exporter to OpenTelemetry has them. 0 for `DEFAULT`, which says none.
fn severity_of(level: &str) -> i32 {
    match level.to_uppercase().as_str() {
        "NOTICE" => 11,
        "ALERT" => 23,
        "EMERGENCY" => 24,
        _ => severity_from_word(level),
    }
}

/// The labels of an entry or of its resource. One that is no text is its JSON.
fn labels_of(labels: &Value) -> BTreeMap<String, String> {
    let labels = labels.as_object().into_iter().flatten();
    let text = |value: &Value| match value {
        Value::String(text) => text.clone(),
        value => value.to_string(),
    };
    labels
        .map(|(name, value)| (name.clone(), text(value)))
        .collect()
}

fn text_of(value: &Value) -> &str {
    value.as_str().unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixtures::{assert_same_logs, cases, now, TestResult};
    use crate::otlp_bridge::datetime_to_unix_nano;

    fn read(text: &str) -> Result<(OtlpLogsRequest, EntryOrigin), UnpackedTooLarge> {
        let message = PushedMessage {
            text,
            attributes: HashMap::from([("team".to_string(), "data".to_string())]),
            subscription: "projects/acme/subscriptions/logs",
        };
        let now_ns = datetime_to_unix_nano(now());
        read_message(message, "Production Google Cloud", "connection", now_ns)
    }

    /// The only log of a request, and its attributes.
    fn log_in(logs: OtlpLogsRequest) -> Option<(OtlpLogRecord, BTreeMap<String, AnyValue>)> {
        let resource_logs = logs.resource_logs.into_iter().next()?;
        let mut log = resource_logs
            .scope_logs
            .into_iter()
            .next()?
            .log_records
            .pop()?;
        let attributes = std::mem::take(&mut log.attributes).into_iter();
        let attributes = attributes.map(|attribute| (attribute.key, attribute.value));
        Some((log, attributes.collect()))
    }

    /// Entries of the kinds of resources that are listed under Cloud and of one that is not, of
    /// every level, payload and time.
    #[test]
    fn an_entry_is_a_log_of_what_wrote_it_as_node_stored_it() -> TestResult {
        for case in cases(include_str!("../tests/fixtures/node_cloud_logging.json"))? {
            let (logs, origin) = read(text_of(&case["text"]))?;
            assert_eq!(
                json!([origin.project, origin.region, origin.log_id]),
                case["from"],
                "{}",
                case["name"]
            );
            let mut node = case["node"].clone();
            // Node's line of a request had no text.
            if case["name"] == "a request of Cloud Run" {
                let log = &mut node["resourceLogs"][0]["scopeLogs"][0]["logRecords"][0];
                assert_eq!(log["body"]["stringValue"], "");
                log["body"]["stringValue"] = case["text"].clone();
            }
            assert_same_logs(&case, &node, &logs)?;
        }
        Ok(())
    }

    #[test]
    fn a_message_that_is_no_entry_is_its_text_and_what_it_was_published_with() -> TestResult {
        for (text, level) in [
            ("backup done", "Unspecified"),
            (r#"{"severity":"ERROR","job":"backup"}"#, "Error"),
            ("", "Unspecified"),
        ] {
            let (logs, origin) = read(text)?;
            assert!(origin.project.is_empty() && origin.log_id.is_empty());
            let (log, attributes) = log_in(logs).ok_or("a log")?;
            assert_eq!(log.body, Some(AnyValue::String(text.to_string())));
            assert_eq!(log.severity_text, level);
            let published = [
                (
                    "gcp.pubsub.subscription",
                    "projects/acme/subscriptions/logs",
                ),
                ("team", "data"),
            ];
            let published = published
                .map(|(name, text)| (name.to_string(), AnyValue::String(text.to_string())));
            assert_eq!(attributes, BTreeMap::from(published), "{text}");
        }
        Ok(())
    }

    /// Node kept only the fields of a payload that are texts, numbers and booleans.
    #[test]
    fn no_field_beside_a_payloads_message_is_lost() -> TestResult {
        let payload = json!({
            "message": "order failed",
            "order": { "id": 7, "lines": ["a", "b"] },
        });
        let entry = json!({ "logName": "projects/acme/logs/orders", "jsonPayload": payload });
        let (log, attributes) = log_in(read(&entry.to_string())?.0).ok_or("a log")?;
        assert_eq!(log.body, Some(AnyValue::String("order failed".to_string())));
        assert_eq!(attributes["gcp.json_payload.order.id"], AnyValue::Int(7));
        assert_eq!(
            attributes["gcp.json_payload.order.lines"],
            AnyValue::String(r#"["a","b"]"#.to_string())
        );
        Ok(())
    }
}
