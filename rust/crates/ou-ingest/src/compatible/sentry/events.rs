//! Sentry's events: an error as a span with its exception, a message as a log, a transaction as
//! its spans.

use super::envelope::{Origin, Translation};
use super::spans::{child_span, kind_of, operation_attributes, operation_of, status_of};
use super::stack_traces::{frames_of, title_of, StackStyle};
use super::values::{
    either, hex_id, list_of, pairs_of, string_of, tag_attributes, tags_of, text_of, trimmed_text_of,
};
use super::*;
use crate::otlp_fields::{
    drop_repeated, first_text, push_fields, scalar_value, stated_unix_nano, text_attributes,
    MAX_FIELD_LEVELS,
};
use ou_telemetry::otlp_codec::{OtlpSpan, OtlpSpanEvent};
use ou_telemetry::stack_trace_parser::{
    APP_CRASH_EVENT_NAME, DEVICE_ANR_EVENT_NAME, LOG_EVENT_NAME_ATTRIBUTE,
};

/// The exceptions that are told of a chain, the last ones.
const MAX_EXCEPTIONS: usize = 10;

const ERROR_SEVERITY: i32 = 17;

/// The body of an event that says nothing, as Sentry titles one.
const UNLABELED_EVENT: &str = "<unlabeled event>";

/// The fields of an event's contexts that are kept, and the attribute each becomes.
const CONTEXT_FIELDS: [(&str, &str, &str); 8] = [
    ("os", "name", "os.name"),
    ("os", "version", "os.version"),
    ("browser", "name", "browser.name"),
    ("browser", "version", "browser.version"),
    ("runtime", "name", "process.runtime.name"),
    ("runtime", "version", "process.runtime.version"),
    ("device", "model", "device.model"),
    ("device", "manufacturer", "device.manufacturer"),
];

/// The systems of the devices that mobile apps run on, as their SDKs name them.
const MOBILE_SYSTEMS: [&str; 6] = ["android", "ios", "ipados", "tvos", "visionos", "watchos"];

/// The mechanisms by which Sentry's Android SDK learns of an ANR.
const ANR_MECHANISMS: [&str; 3] = ["ANR", "AppExitInfo", "HistoricalAppExitInfo"];

impl Translation {
    pub(super) fn event(
        &mut self,
        event: &Value,
        is_transaction: bool,
    ) -> Result<(), UnpackedTooLarge> {
        let event_id = self.event_id_of(event);
        let origin = self.event_origin(event);
        if is_transaction || string_of(&event["type"]) == "transaction" {
            return self.transaction(event, event_id, origin);
        }
        let chain = exceptions_of(event);
        if let Some(raised) = chain.last() {
            return self.add_span(origin, self.error_span(event, &event_id, &chain, raised));
        }
        let severity = match string_of(&event["level"]) {
            "" => ERROR_SEVERITY,
            level => severity_from_word(level),
        };
        let message = first_text([message_of(event).as_str(), UNLABELED_EVENT]);
        let log = self.log(
            severity,
            message,
            trace_of(event),
            event_attributes(event, &event_id),
        );
        self.add_log(
            origin,
            OtlpLogRecord {
                time_unix_nano: stated_unix_nano(&event["timestamp"]).unwrap_or(self.now_ns),
                ..log
            },
        )
    }

    /// Where an event comes from, by its tags and its fields.
    pub(super) fn event_origin(&self, event: &Value) -> Origin {
        let tags = tags_of(&event["tags"]);
        let tag = |name: &str| {
            let tag = tags.iter().find(|(key, _)| *key == name);
            tag.map_or("", |(_, value)| value.as_str())
        };
        self.origin(
            [
                &first_text([tag("service.name"), tag("service")]),
                string_of(&event["release"]),
                string_of(&event["environment"]),
                string_of(&event["server_name"]),
                string_of(&event["sdk"]["name"]),
                string_of(&event["sdk"]["version"]),
            ],
            string_of(&event["platform"]),
        )
    }

    /// An error: a span under the one it was raised in, else in a trace of its own.
    fn error_span(
        &self,
        event: &Value,
        event_id: &str,
        chain: &[&Value],
        raised: &Value,
    ) -> OtlpSpan {
        let style = StackStyle::of(event, raised);
        let exception_type = style.type_of(raised);
        let message = text_of(&raised["value"]);
        let mut handled = chain
            .iter()
            .rev()
            .filter_map(|exception| exception["mechanism"]["handled"].as_bool());
        let is_handled = handled.next();
        let is_panic = string_of(&event["level"]) == "fatal" || is_handled == Some(false);
        let mut exception: Vec<KeyValue> = text_attributes([
            ("exception.type", exception_type.as_str()),
            ("exception.message", &message),
            ("exception.stacktrace", &style.stack_trace(chain, is_panic)),
            (
                "sentry.mechanism.type",
                string_of(&raised["mechanism"]["type"]),
            ),
            (
                LOG_EVENT_NAME_ATTRIBUTE,
                mobile_app_fault(event, raised, is_handled),
            ),
        ])
        .collect();
        exception.extend(is_handled.map(|is_handled| KeyValue {
            key: "exception.escaped".to_string(),
            value: AnyValue::Bool(!is_handled),
        }));

        let mut attributes = event_attributes(event, event_id);
        attributes.extend(text_attributes([(
            "sentry.message",
            message_of(event).as_str(),
        )]));
        drop_repeated(&mut attributes);
        let (trace_id, parent_span_id) = trace_of(event);
        let time = stated_unix_nano(&event["timestamp"]).unwrap_or(self.now_ns);
        OtlpSpan {
            trace_id: first_text([trace_id.as_str(), event_id]),
            span_id: span_id_of(event_id),
            parent_span_id,
            name: first_text([string_of(&event["transaction"]), &exception_type, "error"]),
            kind: 1,
            start_time_unix_nano: time,
            end_time_unix_nano: time,
            attributes,
            events: vec![OtlpSpanEvent {
                time_unix_nano: time,
                name: "exception".to_string(),
                attributes: exception,
                dropped_attributes_count: 0,
            }],
            status_code: 2,
            status_message: title_of(&exception_type, &message),
            ..OtlpSpan::default()
        }
    }

    /// A transaction: its root span, and one for each of its spans.
    fn transaction(
        &mut self,
        event: &Value,
        event_id: String,
        origin: Origin,
    ) -> Result<(), UnpackedTooLarge> {
        let trace = &event["contexts"]["trace"];
        let trace_id = hex_id(&trace["trace_id"], 32).unwrap_or_else(|| event_id.clone());
        let span_id = hex_id(&trace["span_id"], 16).unwrap_or_else(|| span_id_of(&event_id));
        let end = stated_unix_nano(&event["timestamp"]);
        let start = stated_unix_nano(&event["start_timestamp"]);
        let start = start.or(end).unwrap_or(self.now_ns);
        let operation = operation_of(&trace["op"]);
        let mut attributes = operation_attributes(&operation, &trace["data"]);
        let measurements = event["measurements"].as_object().into_iter().flatten();
        attributes.extend(measurements.filter_map(|(name, measurement)| {
            Some(KeyValue {
                key: format!("sentry.measurement.{name}"),
                value: scalar_value(&measurement["value"])?,
            })
        }));
        attributes.extend(event_attributes(event, &event_id));
        drop_repeated(&mut attributes);
        let (status_code, status_message) = status_of(&trace["status"]);
        let root = OtlpSpan {
            trace_id: trace_id.clone(),
            span_id: span_id.clone(),
            parent_span_id: hex_id(&trace["parent_span_id"], 16).unwrap_or_default(),
            name: first_text([string_of(&event["transaction"]), &operation, "transaction"]),
            kind: kind_of(&operation, true),
            start_time_unix_nano: start,
            end_time_unix_nano: end.unwrap_or(start).max(start),
            attributes,
            status_code,
            status_message,
            ..OtlpSpan::default()
        };
        self.add_span(origin.clone(), root)?;
        for span in list_of(&event["spans"]) {
            self.count_names(span)?;
            if let Some(span) = child_span(span, &trace_id, &span_id) {
                self.add_span(origin.clone(), span)?;
            }
        }
        self.transactions.insert(event_id, (trace_id, span_id));
        Ok(())
    }

    /// A log of this moment.
    pub(super) fn log(
        &self,
        severity_number: i32,
        body: String,
        (trace_id, span_id): (String, String),
        mut attributes: Vec<KeyValue>,
    ) -> OtlpLogRecord {
        drop_repeated(&mut attributes);
        OtlpLogRecord {
            time_unix_nano: self.now_ns,
            observed_time_unix_nano: self.now_ns,
            severity_number,
            severity_text: canonical_severity_text_for_number(severity_number).to_string(),
            body: Some(AnyValue::String(body)),
            attributes,
            trace_id,
            span_id,
            ..OtlpLogRecord::default()
        }
    }
}

/// The trace and the span an event happened in, "" for none.
pub(super) fn trace_of(event: &Value) -> (String, String) {
    let trace = &event["contexts"]["trace"];
    let Some(trace_id) = hex_id(&trace["trace_id"], 32) else {
        return Default::default();
    };
    (trace_id, hex_id(&trace["span_id"], 16).unwrap_or_default())
}

/// The id of the span an event becomes: half of the event's, so that an event that is sent again
/// is the same span.
fn span_id_of(event_id: &str) -> String {
    let (first, last) = event_id.split_at(16);
    normalize_hex_id(last, 16).unwrap_or_else(|| first.to_string())
}

/// What OpenTelemetry's SDKs name an event that ended a mobile app, a crash or an ANR, "" for any
/// other. The app sends it when it is opened again, with the time it happened, and an Exceptions
/// monitor knows by this name that it counts when it arrives.
fn mobile_app_fault(event: &Value, raised: &Value, is_handled: Option<bool>) -> &'static str {
    let system = string_of(&event["contexts"]["os"]["name"]);
    let mut systems = MOBILE_SYSTEMS.iter();
    let is_mobile = systems.any(|name| name.eq_ignore_ascii_case(system));
    let ended_the_app = string_of(&event["level"]) == "fatal" && is_handled != Some(true);
    if !is_mobile || !ended_the_app {
        ""
    } else if ANR_MECHANISMS.contains(&string_of(&raised["mechanism"]["type"])) {
        DEVICE_ANR_EVENT_NAME
    } else {
        APP_CRASH_EVENT_NAME
    }
}

/// An event's exceptions, each the cause of the next and the last the one that was raised: a
/// list, or one alone as older SDKs send it. One that says nothing is left out.
fn exceptions_of(event: &Value) -> Vec<&Value> {
    let said = either(event, "exception", "sentry.interfaces.Exception");
    let list = match (said, &said["values"]) {
        (Value::Array(list), _) | (_, Value::Array(list)) => list.as_slice(),
        _ => std::slice::from_ref(said),
    };
    let mut chain: Vec<&Value> = list
        .iter()
        .filter(|exception| {
            !string_of(&exception["type"]).is_empty()
                || !text_of(&exception["value"]).is_empty()
                || frames_of(exception).next().is_some()
        })
        .collect();
    chain.drain(..chain.len().saturating_sub(MAX_EXCEPTIONS));
    chain
}

/// What an event's message says, with the values it was made with when it has them.
fn message_of(event: &Value) -> String {
    let messages = ["logentry", "message", "sentry.interfaces.Message"].into_iter();
    let mut texts = messages.flat_map(|name| {
        let message = &event[name];
        [
            message.as_str().unwrap_or("").to_string(),
            text_of(&message["formatted"]),
            text_of(&message["message"]),
        ]
    });
    texts.find(|text| !text.is_empty()).unwrap_or_default()
}

/// What an event says beside its exception or message: its user, its request and its contexts
/// under OpenTelemetry's names, its tags under their own, the rest under `sentry.`.
pub(super) fn event_attributes(event: &Value, event_id: &str) -> Vec<KeyValue> {
    let user = either(event, "user", "sentry.interfaces.User");
    let request = either(event, "request", "sentry.interfaces.Http");
    let query = string_of(&request["query_string"]);
    let headers = pairs_of(&request["headers"]).into_iter();
    let mut user_agents = headers.filter(|(name, _)| name.eq_ignore_ascii_case("user-agent"));
    let user_agent = user_agents.next().map(|(_, value)| trimmed_text_of(value));
    let mut attributes: Vec<KeyValue> = text_attributes([
        ("sentry.event_id", event_id),
        ("sentry.level", string_of(&event["level"])),
        ("sentry.platform", string_of(&event["platform"])),
        ("sentry.logger", string_of(&event["logger"])),
        ("user.id", &trimmed_text_of(&user["id"])),
        ("user.email", string_of(&user["email"])),
        (
            "user.name",
            &first_text([string_of(&user["username"]), string_of(&user["name"])]),
        ),
        (
            "client.address",
            match string_of(&user["ip_address"]) {
                // Asks Sentry for the address the event came from.
                "{{auto}}" => "",
                address => address,
            },
        ),
        ("url.full", string_of(&request["url"])),
        ("url.query", query.strip_prefix('?').unwrap_or(query)),
        ("http.request.method", string_of(&request["method"])),
        ("user_agent.original", &user_agent.unwrap_or_default()),
    ])
    .collect();
    for (context, field, name) in CONTEXT_FIELDS {
        let value = trimmed_text_of(&event["contexts"][context][field]);
        attributes.extend(text_attributes([(name, value.as_str())]));
    }
    attributes.extend(tag_attributes(&event["tags"]));
    if event["fingerprint"].is_array() {
        attributes.push(kv_str(
            "sentry.fingerprint",
            event["fingerprint"].to_string(),
        ));
    }
    if let Some(extra) = event["extra"].as_object() {
        push_fields(
            &mut attributes,
            extra,
            "sentry.extra",
            &[],
            MAX_FIELD_LEVELS,
        );
    }
    attributes
}
