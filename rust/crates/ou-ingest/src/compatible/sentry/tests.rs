use super::envelope::{read_envelope, read_event, SentryTelemetry};
use super::{extract_sentry_key, sentry_auth_key, SentryQuery};
use crate::compatible::BodyRefusal;
use crate::node_fixtures::{assert_same_logs, assert_same_traces, body_of, cases, now, TestResult};
use crate::otlp_bridge::materialize_otlp_profiles_to_json;
use axum::http::{HeaderMap, HeaderValue};
use ou_telemetry::exception::{
    compute_occurrence_fingerprints, parse_stack_trace, ExceptionContent,
};
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_codec::{KeyValue, OtlpSpan};
use ou_telemetry::stack_trace_parser::mobile_app_fault_event_names;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// The project and the service that Node's fingerprints in the fixture are of.
const PROJECT_ID: &str = "11111111-1111-4111-8111-111111111111";
const SERVICE_ID: &str = "22222222-2222-4222-8222-222222222222";

fn read(case: &Value) -> Result<Result<SentryTelemetry, BodyRefusal>, base64::DecodeError> {
    let body = body_of(case)?;
    Ok(match case["kind"].as_str() {
        Some("sentry-store-event") => read_event(&body, now()),
        _ => read_envelope(&body, now()),
    })
}

fn spans_of(telemetry: &SentryTelemetry) -> impl Iterator<Item = &OtlpSpan> {
    let resources = telemetry.traces.resource_spans.iter();
    let scopes = resources.flat_map(|resource| &resource.scope_spans);
    scopes.flat_map(|scope| &scope.spans)
}

fn text(attributes: &[KeyValue], name: &str) -> String {
    let mut attributes = attributes.iter();
    let attribute = attributes.find(|attribute| attribute.key == name);
    attribute.map_or_else(String::new, |attribute| attribute.value.to_attr_string())
}

/// What the exceptions of a request are grouped by, and the frames that are shown of them.
fn exceptions_of(telemetry: &SentryTelemetry) -> Vec<String> {
    let events = spans_of(telemetry).flat_map(|span| &span.events);
    let mut exceptions: Vec<String> = events
        .map(|event| {
            let content = ExceptionContent {
                exception_type: text(&event.attributes, "exception.type"),
                message: text(&event.attributes, "exception.message"),
                stack_trace: text(&event.attributes, "exception.stacktrace"),
            };
            let of = compute_occurrence_fingerprints(PROJECT_ID, SERVICE_ID, &content, None, "");
            let frames = parse_stack_trace(&content.stack_trace).into_iter();
            let frames = frames.map(|frame| {
                json!([
                    frame.function_name,
                    frame.file_name,
                    frame.line_number,
                    frame.in_app
                ])
            });
            json!({
                "fingerprint": of.fingerprint_v1,
                "fingerprintV2": of.primary_fingerprint,
                "frames": frames.collect::<Vec<_>>(),
            })
            .to_string()
        })
        .collect();
    exceptions.sort();
    exceptions
}

/// A field of a row, a number as its digits.
fn field(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// That a request's profiles are stored as the rows `node`.
fn assert_same_profiles(name: &Value, node: &Value, telemetry: &SentryTelemetry) {
    let node = node.as_array().map_or(&[][..], Vec::as_slice);
    assert_eq!(telemetry.profiles.len(), node.len(), "{name}: how many");
    for ((profile, _), node) in telemetry.profiles.iter().zip(node) {
        let (rows, samples, _) =
            materialize_otlp_profiles_to_json("project", profile, None, None, now());
        assert_eq!(rows.len(), 1, "{name}");
        for (expected, ours) in [
            (&node["row"], &rows[0]),
            (&node["attributes"], &rows[0]["attributes"]),
        ] {
            for (column, value) in expected.as_object().into_iter().flatten() {
                assert_eq!(field(&ours[column]), field(value), "{name}: {column}");
            }
        }
        let columns = [
            "value",
            "timeUnixNano",
            "labels",
            "traceId",
            "spanId",
            "stacktrace",
            "frameTypes",
        ];
        let sorted = |samples: &[Value]| {
            let samples = samples.iter();
            let samples = samples.map(|sample| columns.map(|column| field(&sample[column])));
            let mut samples: Vec<[String; 7]> = samples.collect();
            samples.sort();
            samples
        };
        let node = node["samples"].as_array().map_or(&[][..], Vec::as_slice);
        assert_eq!(sorted(&samples), sorted(node), "{name}: samples");
    }
}

#[test]
fn what_sentrys_sdks_send_is_stored_as_node_stored_it() -> TestResult {
    keep_fixed_times();
    for case in cases(include_str!(
        "../../../tests/fixtures/node_sentry_requests.json"
    ))? {
        let name = &case["name"];
        let telemetry = match read(&case)? {
            Ok(telemetry) => telemetry,
            Err(refusal) => {
                let refused = json!([refusal.status().as_u16(), refusal.to_string()]);
                assert_eq!(refused, case["refused"], "{name}");
                continue;
            }
        };
        assert_eq!(case["refused"], Value::Null, "{name}");
        assert_eq!(
            telemetry.event_id.as_deref(),
            case["eventId"].as_str(),
            "{name}"
        );
        let profiles: u64 = telemetry.profiles.iter().map(|(_, bytes)| bytes).sum();
        let counted = json!({
            "traces": telemetry.trace_bytes,
            "logs": telemetry.log_bytes,
            "profiles": profiles,
        });
        // An event without an envelope is an error or a transaction, or else a log record.
        let expected = match &case["bytes"] {
            Value::Number(bytes) if case["node"]["logs"].is_object() => {
                json!({ "traces": 0, "logs": bytes, "profiles": 0 })
            }
            Value::Number(bytes) => json!({ "traces": bytes, "logs": 0, "profiles": 0 }),
            bytes => bytes.clone(),
        };
        assert_eq!(
            counted, expected,
            "{name}: the bytes each signal is counted at"
        );
        assert_same_traces(&case, &case["node"]["traces"], &telemetry.traces)?;
        assert_same_logs(&case, &case["node"]["logs"], &telemetry.logs)?;
        let mut exceptions: Vec<String> = case["exceptions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        exceptions.sort();
        assert_eq!(exceptions_of(&telemetry), exceptions, "{name}");
        assert_same_profiles(name, &case["node"]["profiles"], &telemetry);
    }
    Ok(())
}

/// An event of `platform` with one exception, whose frames are `frames`.
fn event_of(platform: &str, value: &str, frames: &[Value]) -> Vec<u8> {
    json!({
        "event_id": "fc6d8c0c43fc4630ad850ee518f1b9d0",
        "platform": platform,
        "exception": { "values": [{
            "type": "Boom",
            "value": value,
            "stacktrace": { "frames": frames },
        }] },
    })
    .to_string()
    .into_bytes()
}

#[test]
fn a_long_stack_trace_is_cut_as_node_cut_it() -> TestResult {
    let frames = |count: usize, file: &str| -> Vec<Value> {
        let frames = 0..count;
        frames
            .map(|n| json!({ "function": format!("f{n}"), "filename": file, "lineno": n + 1 }))
            .collect()
    };
    let deep_path = format!("/srv/{}/app.py", "é".repeat(300));
    let long_message = "é".repeat(40_000);
    let last_line = "...(truncated)";
    // The last line of each, and the SHA-256 of what Node made of the same event: 250 frames, the
    // newest, and at most 64 KiB, cut after a whole line or, in the first, a whole character.
    for (event, last, sha256) in [
        (
            event_of("python", "boom", &frames(300, "app.py")),
            "Boom: boom",
            "8a04c07259249141669e026c53f44d9f18f59b20bfe6b865deaef5d5f24de4e0",
        ),
        (
            event_of("node", "boom", &frames(300, "app.js")),
            "    ... 50 more frames",
            "07c121ef346912c0cd749e427ec5f3771741c5972ff5d536d329ec0caee65bd5",
        ),
        (
            event_of("python", "boom", &frames(200, &deep_path)),
            last_line,
            "de6c89cdedfbbc30a7ac71a3c3a14291b8488b0d12d14f2581fbce3cc12e578e",
        ),
        (
            event_of("node", &long_message, &[]),
            last_line,
            "8e88820fa6ff2dc4f9950ff62a631a6e6a0248396123c5c1c23e33ce40947db4",
        ),
    ] {
        let telemetry = read_event(&event, now())?;
        let span = spans_of(&telemetry).next().ok_or("no span")?;
        let stack_trace = text(&span.events[0].attributes, "exception.stacktrace");
        assert_eq!(stack_trace.lines().last(), Some(last));
        assert_eq!(hex::encode(Sha256::digest(&stack_trace)), sha256, "{last}");
    }
    Ok(())
}

/// What ended a mobile app is named as OpenTelemetry names it, by which an Exceptions monitor
/// counts it when it arrives. Its time is that of the crash.
#[test]
fn what_ended_a_mobile_app_is_named_as_its_crash() -> TestResult {
    let not_handled = json!(false);
    for (system, level, mechanism, handled, named) in [
        (
            "Android",
            "fatal",
            "UncaughtExceptionHandler",
            &not_handled,
            "app.crash",
        ),
        (
            "Android",
            "fatal",
            "signalhandler",
            &not_handled,
            "app.crash",
        ),
        ("iOS", "fatal", "nsexception", &not_handled, "app.crash"),
        ("iPadOS", "fatal", "mach", &not_handled, "app.crash"),
        ("watchOS", "fatal", "signal", &not_handled, "app.crash"),
        (
            "ios",
            "fatal",
            "watchdog_termination",
            &Value::Null,
            "app.crash",
        ),
        // The SDK for Android leaves out of an ANR whether it was handled.
        (
            "Android",
            "fatal",
            "AppExitInfo",
            &Value::Null,
            "device.anr",
        ),
        // The app goes on, so these are sent as they happen.
        ("Android", "error", "ANR", &Value::Null, ""),
        ("Android", "error", "generic", &json!(true), ""),
        ("iOS", "fatal", "generic", &json!(true), ""),
        ("iOS", "error", "onunhandledrejection", &not_handled, ""),
        // A server's, and one that says no system.
        (
            "Linux",
            "fatal",
            "UncaughtExceptionHandler",
            &not_handled,
            "",
        ),
        ("", "fatal", "excepthook", &not_handled, ""),
    ] {
        let event = json!({
            "event_id": "fc6d8c0c43fc4630ad850ee518f1b9d0",
            "timestamp": 1_766_500_000,
            "level": level,
            "contexts": { "os": { "name": system, "version": "17" } },
            "exception": { "values": [{
                "type": "IllegalStateException",
                "value": "the printer is not connected",
                "mechanism": { "type": mechanism, "handled": handled },
            }] },
        });
        let telemetry = read_event(event.to_string().as_bytes(), now())?;
        let span = spans_of(&telemetry).next().ok_or("no span")?;
        let exception = &span.events[0];
        let told = (system, level, mechanism);
        let name = text(&exception.attributes, "event.name");
        assert_eq!(name, named, "{told:?}");
        let is_known = mobile_app_fault_event_names().any(|known| known == name);
        assert_eq!(is_known, !named.is_empty(), "{told:?}");
        assert_eq!(exception.time_unix_nano, 1_766_500_000_000_000_000);
        // The span says no more than it did.
        assert_eq!(text(&span.attributes, "event.name"), "", "{told:?}");
    }
    Ok(())
}

#[test]
fn a_report_without_an_id_gets_one_that_its_answer_and_its_span_have() -> TestResult {
    let body = br#"{"exception": {"type": "Boom", "value": "x"}}"#;
    let (first, second) = (read_event(body, now())?, read_event(body, now())?);
    assert_ne!(first.event_id, second.event_id);
    let id = first.event_id.as_deref().ok_or("no id")?;
    let span = spans_of(&first).next().ok_or("no span")?;
    assert_eq!((id.len(), span.trace_id.as_str()), (32, id));
    assert_eq!(span.span_id, id[16..]);
    assert_eq!(text(&span.attributes, "sentry.event_id"), id);
    Ok(())
}

#[test]
fn a_long_transaction_keeps_all_its_spans_and_a_long_batch_all_its_logs() -> TestResult {
    let span = |n: usize| json!({ "span_id": format!("{:016x}", n + 1), "start_timestamp": 1_766_499_999, "timestamp": 1_766_500_000 });
    let transaction = json!({
        "type": "transaction",
        "transaction": "import",
        "spans": (0..1_500).map(span).collect::<Vec<_>>(),
    });
    let telemetry = read_event(transaction.to_string().as_bytes(), now())?;
    assert_eq!(spans_of(&telemetry).count(), 1_501);
    let logs: Vec<Value> = (0..1_500).map(|n| json!({ "body": n })).collect();
    let envelope = format!("{{}}\n{{\"type\":\"log\"}}\n{}\n", json!({ "items": logs }));
    let telemetry = read_envelope(envelope.as_bytes(), now())?;
    let resource = &telemetry.logs.resource_logs[0];
    assert_eq!(resource.scope_logs[0].log_records.len(), 1_500);
    Ok(())
}

#[test]
fn the_key_is_read_from_sentrys_header_or_the_address() {
    let sent = |value: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert("x-sentry-auth", HeaderValue::from_static(value));
        headers
    };
    for (header, key) in [
        ("sentry_key=abc123", "abc123"),
        ("Sentry sentry_version=7, sentry_key=abc", "abc"),
        ("SentryX, sentry_key=xyz", "xyz"),
    ] {
        assert_eq!(sentry_auth_key(&sent(header)).as_deref(), Some(key));
    }
    let query = SentryQuery {
        sentry_key: Some("of-the-address".to_string()),
    };
    let key = extract_sentry_key(&HeaderMap::new(), &query);
    assert_eq!(key.as_deref(), Some("of-the-address"));
}
