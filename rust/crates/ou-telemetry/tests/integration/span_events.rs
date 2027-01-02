//! A span's events and links as they are stored: in one shape, whatever brought them.

use super::key_resources::{as_protobuf, pin, post, rows, text};
use super::otlp_http_grpc::{send_h2_grpc, TestHarness};
use chrono::{DateTime, Utc};
use http::StatusCode;
use ou_telemetry::auth::{TelemetryIngestionKeyType, HEADER_ONEUPTIME_TOKEN};
use ou_telemetry::kept_times::keep_fixed_times;
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_TRACES};
use ou_telemetry::pipelines::{
    compile_scrub_rules, scrub_replay_number, ReplayReader, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, SCRUB_REDACTED_TEXT,
};
use ou_telemetry::scrub_pattern_of_data_type::build_scrub_pattern_for_data_type;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TRACES: &str = "/otlp/v1/traces";

/// How spans arrive; what each brings is a project's of its own.
const WAYS: [&str; 3] = ["json", "protobuf", "grpc"];

/// Sends `spans` each of the [`WAYS`].
async fn send(h: &TestHarness, spans: &Value) -> TestResult {
    let body = serde_json::to_vec(&json!({
        "resourceSpans": [{ "scopeSpans": [{ "spans": spans }] }]
    }))?;
    let protobuf = as_protobuf(TRACES, &body)?;
    for way in WAYS {
        pin(h, way, TelemetryIngestionKeyType::Server, "shop");
    }
    post(h, "json", TRACES, "application/json", body).await?;
    post(
        h,
        "protobuf",
        TRACES,
        "application/x-protobuf",
        protobuf.clone(),
    )
    .await?;
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    let (status, ..) = send_h2_grpc(
        grpc.local_addr,
        GRPC_PATH_TRACES,
        &[(HEADER_ONEUPTIME_TOKEN, "grpc")],
        encode_grpc_frame(&protobuf, false),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

/// An event says when it happened as JSON says a time, in UTC (a browser takes a time without a
/// zone for its own), and the attributes of events and links are flat, as the span's own are.
#[tokio::test]
async fn an_event_says_its_time_in_utc_and_its_attributes_are_flat() -> TestResult {
    keep_fixed_times();
    let list = |values: Value| json!({ "arrayValue": { "values": values } });
    let map = |entries: Value| json!({ "kvlistValue": { "values": entries } });
    let attributes = json!([
        text("exception.type", "PaymentError"),
        { "key": "whole", "value": { "intValue": "9007199254740993" } },
        { "key": "part", "value": { "doubleValue": 0.5 } },
        { "key": "round", "value": { "doubleValue": 3.0 } },
        { "key": "yes", "value": { "boolValue": true } },
        { "key": "nothing", "value": {} },
        { "key": "list", "value": list(json!([
            { "boolValue": false }, { "intValue": "7" }, { "stringValue": "x" }
        ])) },
        { "key": "nested", "value": map(json!([
            { "key": "a", "value": list(json!([{ "intValue": "1" }, { "intValue": "2" }])) },
            { "key": "b", "value": map(json!([text("c", "deep")])) }
        ])) },
        { "key": "exception", "value": map(json!([text("message", "Card declined")])) }
    ]);
    let flat = json!({
        "exception.type": "PaymentError", "exception.message": "Card declined",
        "whole": "9007199254740993", "part": 0.5, "round": 3, "yes": true, "nothing": null,
        "list": [false, "7", "x"], "nested.a": ["1", "2"], "nested.b.c": "deep"
    });
    let spans = json!([{
        "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "POST /pay",
        "startTimeUnixNano": "1798034576000000000", "endTimeUnixNano": "1798034577000000000",
        "events": [
            {
                "timeUnixNano": "1798034576200123456", "name": "exception",
                "attributes": attributes
            },
            { "name": "says no time" }
        ],
        "links": [{
            "traceId": "bb".repeat(16), "spanId": "22".repeat(8), "attributes": attributes
        }]
    }]);

    let h = TestHarness::new()?;
    let started = Utc::now();
    send(&h, &spans).await?;

    for way in WAYS {
        let rows = rows(&h, way).await?;
        let row_of = |table: &str| {
            let row = rows.iter().find(|(of, _)| of == table);
            row.map(|(_, row)| row)
                .ok_or(format!("{way}: no row of {table}"))
        };
        let span = row_of("SpanItemV3")?;
        assert_eq!(
            span["events"][0],
            json!({
                "name": "exception", "time": "2026-12-23T14:02:56.200Z",
                "timeUnixNano": "1798034576200123456", "attributes": flat
            }),
            "{way}"
        );
        assert_eq!(
            span["links"],
            json!([{
                "traceId": "bb".repeat(16), "spanId": "22".repeat(8), "attributes": flat
            }]),
            "{way}"
        );

        // An event that does not say when it happened, happened when it arrived.
        let arrived = &span["events"][1];
        let time = arrived["time"].as_str().ok_or("a time")?;
        let time = DateTime::parse_from_rfc3339(time)?.timestamp_millis();
        let nanos: i64 = arrived["timeUnixNano"].as_str().ok_or("a time")?.parse()?;
        assert_eq!(time, nanos / 1_000_000, "{way}");
        let now = Utc::now().timestamp_millis();
        assert!(
            (started.timestamp_millis()..=now).contains(&time),
            "{way}: {arrived}"
        );

        // The exception the span recorded is read from the same event.
        let exception = row_of("ExceptionItemV3")?;
        assert_eq!(
            exception["timeUnixNano"], 1_798_034_576_200_123_456_u64,
            "{way}"
        );
        assert_eq!(exception["exceptionType"], "PaymentError", "{way}");
        assert_eq!(exception["message"], "Card declined", "{way}");
        for (key, value) in [
            ("whole", "9007199254740993"),
            ("round", "3"),
            ("nothing", ""),
            ("nested.a", r#"["1","2"]"#),
            ("nested.b.c", "deep"),
        ] {
            assert_eq!(exception["attributes"][key], value, "{way}: {key}");
        }
    }
    Ok(())
}

/// A span that does not say when it began, or when it ended, did so when it arrived: every column
/// says so, and so does its duration (#17439).
#[tokio::test]
async fn a_span_without_a_time_has_the_time_it_arrived() -> TestResult {
    let h = TestHarness::new()?;
    let before = Utc::now();
    let minute_ago = (before - chrono::Duration::minutes(1))
        .timestamp_nanos_opt()
        .ok_or("a time")?;
    let span = |id: u8, times: Value| {
        let mut span = json!({
            "traceId": "aa".repeat(16), "spanId": format!("{id:02x}").repeat(8), "name": "work"
        });
        if let (Some(span), Some(times)) = (span.as_object_mut(), times.as_object()) {
            span.extend(times.clone());
        }
        span
    };
    let at = minute_ago.to_string();
    send(
        &h,
        &json!([
            span(1, json!({ "endTimeUnixNano": at })),
            span(2, json!({ "startTimeUnixNano": at })),
            span(3, json!({}))
        ]),
    )
    .await?;
    let arrived = before.timestamp_nanos_opt()..=Utc::now().timestamp_nanos_opt();
    for way in WAYS {
        let rows = rows(&h, way).await?;
        let spans: Vec<&Value> = rows
            .iter()
            .filter(|(table, _)| table == "SpanItemV3")
            .map(|(_, row)| row)
            .collect();
        assert_eq!(spans.len(), 3, "{way}");
        for (row, (start, end)) in spans.into_iter().zip([
            (None, Some(minute_ago)),
            (Some(minute_ago), None),
            (None, None),
        ]) {
            let mut times = Vec::new();
            for (said, column) in [(start, "startTime"), (end, "endTime")] {
                let nanos = row[format!("{column}UnixNano")].as_i64();
                match said {
                    Some(_) => assert_eq!(nanos, said, "{way}: {row}"),
                    None => assert!(arrived.contains(&nanos), "{way}: {row}"),
                }
                let time = DateTime::from_timestamp_nanos(nanos.ok_or("a time")?);
                let time = time.format("%Y-%m-%d %H:%M:%S%.6f").to_string();
                assert_eq!(row[column], json!(time), "{way}: {row}");
                times.push(nanos.unwrap_or_default());
            }
            let duration = (times[1] - times[0]).max(0);
            assert_eq!(row["durationUnixNano"], json!(duration), "{way}: {row}");
        }
    }
    Ok(())
}

/// A rule that redacts what `pattern_type` finds, in every part of a span.
fn rule(pattern_type: ScrubPatternType, custom_regex: Option<String>) -> ScrubRule {
    ScrubRule {
        id: "rule".to_string(),
        name: "rule".to_string(),
        pattern_type,
        custom_regex,
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::All,
        service_id: None,
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 1,
    }
}

/// The rule "Scrub it" makes for a national id.
fn rule_of_scrub_it(data_type_id: &str) -> Result<ScrubRule, String> {
    let pattern = build_scrub_pattern_for_data_type(data_type_id);
    let pattern = pattern.ok_or(format!("no pattern of {data_type_id}"))?;
    Ok(rule(ScrubPatternType::Custom, Some(pattern)))
}

/// What is stored of `attributes` when an event and a link hold them, and of the event's in the
/// exception made from it.
async fn left_of(rule: &ScrubRule, attributes: &Value) -> TestResult<Vec<(String, Value)>> {
    let h = TestHarness::new()?;
    for way in WAYS {
        h.scrub_store.set_trace_rules(way, vec![rule.clone()]);
    }
    send(
        &h,
        &json!([{
            "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "POST /pay",
            "startTimeUnixNano": "1798034576000000000", "endTimeUnixNano": "1798034577000000000",
            "events": [{
                "timeUnixNano": "1798034576200123456", "name": "exception", "attributes": attributes
            }],
            "links": [{
                "traceId": "bb".repeat(16), "spanId": "22".repeat(8), "attributes": attributes
            }]
        }]),
    )
    .await?;
    let mut left = Vec::new();
    for way in WAYS {
        for (table, row) in rows(&h, way).await? {
            match table.as_str() {
                "SpanItemV3" => {
                    for part in ["events", "links"] {
                        let attributes = row[part][0]["attributes"].clone();
                        left.push((format!("{way}, {part}"), attributes));
                    }
                }
                "ExceptionItemV3" => {
                    left.push((format!("{way}, exception"), row["attributes"].clone()));
                }
                _ => {}
            }
        }
    }
    assert_eq!(left.len(), 9, "{left:?}");
    Ok(left)
}

/// A whole number of an event or a link is its digits when the rules read it, as one of the span
/// itself is, whether they were sent as digits or as a number (#17438).
#[tokio::test]
async fn a_rule_hides_a_whole_number_of_an_event_and_of_a_link() -> TestResult {
    for (digits, rule) in [
        (
            "771234",
            rule(ScrubPatternType::Custom, Some(r"\b77\d{4}\b".to_string())),
        ),
        ("5551234567", rule(ScrubPatternType::PhoneNumber, None)),
        ("85031212343", rule_of_scrub_it("pl-pesel")?),
    ] {
        let whole =
            |key: &str, digits: &str| json!({ "key": key, "value": { "intValue": digits } });
        let left = left_of(
            &rule,
            &json!([
                text("exception.message", "Card declined"),
                whole("customer.ref", digits),
                whole("attempt", "2"),
                { "key": "all", "value": { "arrayValue": { "values": [
                    { "intValue": digits }, { "intValue": "2" }
                ] } } }
            ]),
        )
        .await?;
        for (place, attributes) in left {
            let all = json!([SCRUB_REDACTED_TEXT, "2"]);
            // The table of exceptions holds texts alone.
            let all = if place.ends_with("exception") {
                json!(all.to_string())
            } else {
                all
            };
            let place = format!("{digits}, {place}");
            assert_eq!(attributes["customer.ref"], SCRUB_REDACTED_TEXT, "{place}");
            assert_eq!(attributes["all"], all, "{place}");
            assert_eq!(attributes["attempt"], "2", "{place}");
        }
    }
    Ok(())
}

/// A number sent as one - a decimal, or one of a session replay - is hidden by the rule "Scrub it"
/// made for a national id when it is one, checksum and all: the pattern alone fits most numbers of
/// that length (#17438).
#[tokio::test]
async fn scrub_its_rule_for_a_national_id_hides_a_number_that_is_one_and_keeps_a_time() -> TestResult
{
    // A Romanian personal number, and a time in milliseconds that has its shape.
    const NATIONAL_ID: i64 = 1_850_312_400_012;
    const TIME: i64 = 1_741_231_412_345;
    let rule = rule_of_scrub_it("ro-cnp")?;
    let number = |key: &str, value: i64| json!({ "key": key, "value": { "doubleValue": value } });
    let left = left_of(
        &rule,
        &json!([
            text("exception.message", "Card declined"),
            number("customer.ref", NATIONAL_ID),
            number("paid.at", TIME)
        ]),
    )
    .await?;
    for (place, attributes) in left {
        let time = if place.ends_with("exception") {
            json!(TIME.to_string())
        } else {
            json!(TIME)
        };
        assert_eq!(attributes["customer.ref"], SCRUB_REDACTED_TEXT, "{place}");
        assert_eq!(attributes["paid.at"], time, "{place}");
    }

    let in_a_replay = |rule: ScrubRule, value: i64| {
        let rules = compile_scrub_rules(vec![rule]);
        let mut reader = ReplayReader::new(&rules, "proj-1", "secret");
        scrub_replay_number("ref", &value.into(), &mut reader)
    };
    assert_eq!(
        in_a_replay(rule.clone(), NATIONAL_ID),
        (Some(SCRUB_REDACTED_TEXT.to_string()), 1)
    );
    assert_eq!(in_a_replay(rule, TIME), (None, 0));
    // A pattern a person wrote reads a number only under an attribute its rule names.
    let own = ScrubRule {
        custom_regex: Some(r"\d{13}".to_string()),
        ..rule_of_scrub_it("ro-cnp")?
    };
    assert_eq!(in_a_replay(own.clone(), NATIONAL_ID), (None, 0));
    let named = ScrubRule {
        attribute_keys: vec!["ref".to_string()],
        ..own
    };
    assert_eq!(
        in_a_replay(named, TIME),
        (Some(SCRUB_REDACTED_TEXT.to_string()), 1)
    );
    Ok(())
}
