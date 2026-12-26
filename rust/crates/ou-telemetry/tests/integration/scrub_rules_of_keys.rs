//! What a rule that reads keys leaves of an attribute that was sent as something else than a text.
//!
//! Under a key that looks secret a Sensitive Attribute Keys rule hides texts, and numbers in which
//! Data Security finds sensitive data, wherever the key is: an attribute's own, or one inside a
//! list, a JSON body or a JSON text. An AI call's token counts, a count, true and false stay what
//! they are. A list or a map keeps its shape under it and under a Named Attributes rule (#18159).

use super::key_resources::{as_protobuf, pin, post, rows, text};
use super::otlp_http_grpc::{send_h2_grpc, TestHarness};
use super::pipelines::make_log;
use chrono::Utc;
use http::StatusCode;
use ou_telemetry::auth::{TelemetryIngestionKeyType, HEADER_ONEUPTIME_TOKEN};
use ou_telemetry::otlp_codec::SentAs;
use ou_telemetry::otlp_grpc::{
    encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS, GRPC_PATH_TRACES,
};
use ou_telemetry::pipelines::{
    compile_scrub_rules, scrub_hash_token, LogScrubRuleService, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule, ScrubSidecars, SCRUB_REDACTED_TEXT,
};
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How a request arrives; what each brings is a project's of its own.
const WAYS: [&str; 3] = ["json", "protobuf", "grpc"];

fn whole(key: &str, digits: &str) -> Value {
    json!({ "key": key, "value": { "intValue": digits } })
}

fn decimal(key: &str, number: f64) -> Value {
    json!({ "key": key, "value": { "doubleValue": number } })
}

fn flag(key: &str, value: bool) -> Value {
    json!({ "key": key, "value": { "boolValue": value } })
}

fn list(key: &str, values: Value) -> Value {
    json!({ "key": key, "value": { "arrayValue": { "values": values } } })
}

/// `entries` as one of a list's values.
fn map(entries: Value) -> Value {
    json!({ "kvlistValue": { "values": entries } })
}

fn rule(pattern_type: ScrubPatternType, action: ScrubActionType, keys: &[&str]) -> ScrubRule {
    ScrubRule {
        id: "rule".to_string(),
        name: "rule".to_string(),
        pattern_type,
        custom_regex: None,
        scrub_action: action,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        attribute_keys: keys.iter().map(|key| (*key).to_string()).collect(),
        sort_order: 1,
    }
}

/// An attribute a rule has read: its key, the text a log or a span keeps of it, and what an event
/// and a link keep.
type Left = (&'static str, String, Value);

/// Sends a log and a span with `attributes`, which the resource, an event and a link have too, each
/// of the [`WAYS`], and compares what is stored of them with what `left` says for its project.
async fn assert_left(
    rule: &ScrubRule,
    attributes: &Value,
    left: impl Fn(&str) -> Vec<Left>,
) -> TestResult {
    let h = TestHarness::new()?;
    let resource = json!({ "attributes": attributes });
    let requests = [
        (
            "/otlp/v1/logs",
            GRPC_PATH_LOGS,
            json!({ "resourceLogs": [{ "resource": resource, "scopeLogs": [{ "logRecords": [{
                "timeUnixNano": "1798034576000000000", "severityNumber": 9,
                "body": { "stringValue": "paid" }, "attributes": attributes
            }] }] }] }),
        ),
        (
            "/otlp/v1/traces",
            GRPC_PATH_TRACES,
            json!({ "resourceSpans": [{ "resource": resource, "scopeSpans": [{ "spans": [{
                "traceId": "aa".repeat(16), "spanId": "11".repeat(8), "name": "POST /pay",
                "startTimeUnixNano": "1798034576000000000",
                "endTimeUnixNano": "1798034577000000000",
                "attributes": attributes,
                "events": [{
                    "timeUnixNano": "1798034576200000000", "name": "paid", "attributes": attributes
                }],
                "links": [{
                    "traceId": "bb".repeat(16), "spanId": "22".repeat(8), "attributes": attributes
                }]
            }] }] }] }),
        ),
    ];
    let grpc = spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&h.service)).await?;
    for way in WAYS {
        pin(&h, way, TelemetryIngestionKeyType::Server, "shop");
        h.scrub_store.set_log_rules(way, vec![rule.clone()]);
        h.scrub_store.set_trace_rules(way, vec![rule.clone()]);
    }
    for (path, grpc_path, body) in requests {
        let body = serde_json::to_vec(&body)?;
        let protobuf = as_protobuf(path, &body)?;
        post(&h, "json", path, "application/json", body).await?;
        let kind = "application/x-protobuf";
        post(&h, "protobuf", path, kind, protobuf.clone()).await?;
        let (status, ..) = send_h2_grpc(
            grpc.local_addr,
            grpc_path,
            &[(HEADER_ONEUPTIME_TOKEN, "grpc")],
            encode_grpc_frame(&protobuf, false),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }

    for way in WAYS {
        let stored = rows(&h, way).await?;
        for table in ["LogItemV3", "SpanItemV3"] {
            let row = stored.iter().find(|(of, _)| of == table);
            let (_, row) = row.ok_or(format!("{way}: no row of {table}"))?;
            for (key, own, nested) in left(way) {
                let place = format!("{way}, {table}, {key}");
                let of_the_resource = format!("resource.{key}");
                assert_eq!(row["attributes"][key], own, "{place}");
                assert_eq!(row["attributes"][of_the_resource], own, "{place}");
                if table == "SpanItemV3" {
                    for part in ["events", "links"] {
                        let left = &row[part][0]["attributes"][key];
                        assert_eq!(*left, nested, "{place}, {part}");
                    }
                }
            }
        }
    }
    Ok(())
}

/// A number that was sent as one stays, and true and false, by every transport and wherever they
/// are; a card's digits and an SSN do not. A list keeps its shape, and each text in it has the token
/// that it has alone.
#[tokio::test]
async fn a_sensitive_keys_rule_keeps_counts_and_switches_and_the_shape_of_a_list() -> TestResult {
    let attributes = json!([
        whole("gen_ai.usage.input_tokens", "1532"),
        whole("llm.token_count.total", "98765"),
        decimal("llm.token.price", 0.0125),
        decimal("llm.token.budget", 3.0),
        whole("secret_version", "3"),
        whole("password_length", "12"),
        flag("token_valid", true),
        flag("cookie.is_secure", false),
        // Digits that are sensitive data.
        whole("card_number", "4539148803436467"),
        whole("credit_card", "6228480412345098765"),
        decimal("customer.ssn", 536_221_234.0),
        // A text is one, whatever it holds.
        text("password", "123456"),
        text("api_key", "true"),
        list(
            "http.request.header.authorization",
            json!([{ "stringValue": "Bearer x" }])
        ),
        list(
            "token.counts",
            json!([{ "intValue": "7" }, { "doubleValue": 0.5 }, { "boolValue": true }])
        ),
        list(
            "card_numbers",
            json!([{ "intValue": "4539148803436467" }, { "intValue": "7" }])
        ),
        // Among texts of digits a number cannot be told from one: both are hidden.
        list(
            "secret.pins",
            json!([{ "stringValue": "4711" }, { "intValue": "42" }, { "doubleValue": 0.5 }])
        ),
        list(
            "tokens",
            json!([map(json!([
                text("name", "Bearer x"),
                whole("uses", "3"),
                flag("valid", true)
            ]))])
        ),
        // Under any other key the keys inside are read.
        list(
            "payments",
            json!([map(json!([
                whole("amount", "536221234"),
                whole("card_number", "4539148803436467"),
                text("password", "hunter2"),
                whole("token_count", "7")
            ]))])
        ),
        text(
            "request.body",
            r#"{"ssn":536221234,"password_age":30,"n":4539148803436467}"#
        ),
        whole("attempt", "4539148803436467"),
        text("city", "Oslo"),
    ]);
    for action in [ScrubActionType::Redact, ScrubActionType::Hash] {
        let rule = rule(ScrubPatternType::SensitiveKeys, action, &[]);
        assert_left(&rule, &attributes, |project| {
            let hidden = |value: &str| match action {
                ScrubActionType::Hash => scrub_hash_token("test-secret", project, value),
                _ => SCRUB_REDACTED_TEXT.to_string(),
            };
            let same = |key: &'static str, value: &str| (key, value.to_string(), json!(value));
            let gone = |key: &'static str, value: &str| same(key, &hidden(value));
            // An event keeps a whole number as its digits, and all else as what it is.
            let nested = |key: &'static str, value: Value| (key, value.to_string(), value);
            vec![
                same("gen_ai.usage.input_tokens", "1532"),
                same("llm.token_count.total", "98765"),
                nested("llm.token.price", json!(0.0125)),
                nested("llm.token.budget", json!(3)),
                same("secret_version", "3"),
                same("password_length", "12"),
                nested("token_valid", json!(true)),
                nested("cookie.is_secure", json!(false)),
                gone("card_number", "4539148803436467"),
                gone("credit_card", "6228480412345098765"),
                gone("customer.ssn", "536221234"),
                gone("password", "123456"),
                gone("api_key", "true"),
                nested(
                    "http.request.header.authorization",
                    json!([hidden("Bearer x")]),
                ),
                nested("token.counts", json!(["7", 0.5, true])),
                nested("card_numbers", json!([hidden("4539148803436467"), "7"])),
                nested("secret.pins", json!([hidden("4711"), hidden("42"), 0.5])),
                (
                    "tokens",
                    json!([{ "name": hidden("Bearer x"), "uses": 3, "valid": true }]).to_string(),
                    json!([{ "name": hidden("Bearer x"), "uses": "3", "valid": true }]),
                ),
                (
                    "payments",
                    json!([{
                        "amount": 536_221_234, "card_number": hidden("4539148803436467"),
                        "password": hidden("hunter2"), "token_count": 7
                    }])
                    .to_string(),
                    json!([{
                        "amount": "536221234", "card_number": hidden("4539148803436467"),
                        "password": hidden("hunter2"), "token_count": "7"
                    }]),
                ),
                same(
                    "request.body",
                    &format!(
                        r#"{{"ssn":{},"password_age":30,"n":4539148803436467}}"#,
                        json!(hidden("536221234"))
                    ),
                ),
                // Under a key that does not look secret this rule reads no number.
                same("attempt", "4539148803436467"),
                same("city", "Oslo"),
            ]
        })
        .await?;
    }
    Ok(())
}

/// A Named Attributes rule hides whatever the attributes it names hold, and keeps the shape of a
/// list: each text and each number in it has the token that it has alone.
#[tokio::test]
async fn a_named_attributes_rule_hides_numbers_and_switches_and_keeps_the_shape_of_a_list(
) -> TestResult {
    let attributes = json!([
        whole("patient.id", "4711"),
        decimal("patient.weight", 71.5),
        flag("patient.insured", true),
        list(
            "patient.phones",
            json!([{ "stringValue": "0201234" }, { "intValue": "42" }, { "boolValue": true }])
        ),
        list(
            "patient.contacts",
            json!([map(json!([
                text("name", "Ada"),
                whole("rank", "1"),
                flag("near", true)
            ]))])
        ),
        whole("ward", "12"),
        flag("open", true),
    ]);
    for action in [ScrubActionType::Redact, ScrubActionType::Hash] {
        let keys = ["patient", "resource.patient"];
        let rule = rule(ScrubPatternType::NamedKeys, action, &keys);
        assert_left(&rule, &attributes, |project| {
            let hidden = |value: &str| match action {
                ScrubActionType::Hash => scrub_hash_token("test-secret", project, value),
                _ => SCRUB_REDACTED_TEXT.to_string(),
            };
            let gone = |key: &'static str, value: &str| (key, hidden(value), json!(hidden(value)));
            let nested = |key: &'static str, value: Value| (key, value.to_string(), value);
            vec![
                gone("patient.id", "4711"),
                gone("patient.weight", "71.5"),
                gone("patient.insured", "true"),
                nested(
                    "patient.phones",
                    json!([hidden("0201234"), hidden("42"), true]),
                ),
                nested(
                    "patient.contacts",
                    json!([{ "name": hidden("Ada"), "rank": hidden("1"), "near": true }]),
                ),
                ("ward", "12".to_string(), json!("12")),
                nested("open", json!(true)),
            ]
        })
        .await?;
    }
    Ok(())
}

/// A body that is JSON is read as an attribute is: a card number or an SSN sent as a number under a
/// key that looks secret is hidden at every level, in a key-value pair and in a JSON text inside,
/// and the rest of the body stays as it was written.
#[test]
fn a_card_number_under_a_secret_key_in_a_json_body_is_hidden() {
    let rules = compile_scrub_rules(vec![rule(
        ScrubPatternType::SensitiveKeys,
        ScrubActionType::Redact,
        &[],
    )]);
    for (body, left) in [
        (
            r#"{"card_number": 4539148803436467, "token_count": 1532, "at": 1798034576.50}"#,
            r#"{"card_number": "[REDACTED]", "token_count": 1532, "at": 1798034576.50}"#,
        ),
        (
            r#"{"user":{"ssn":536221234,"session_id":7},"cards":[{"card_number":[4539148803436467,7]}]}"#,
            r#"{"user":{"ssn":"[REDACTED]","session_id":7},"cards":[{"card_number":["[REDACTED]",7]}]}"#,
        ),
        (
            r#"[{"key":"customer.ssn","value":{"intValue":536221234}},{"key":"n","value":536221234}]"#,
            r#"[{"key":"customer.ssn","value":{"intValue":"[REDACTED]"}},{"key":"n","value":536221234}]"#,
        ),
        (
            r#"{"log":"{\"credit_card\":4539148803436467,\"token_count\":7}"}"#,
            r#"{"log":"{\"credit_card\":\"[REDACTED]\",\"token_count\":7}"}"#,
        ),
        (
            r#"{"order":4539148803436467,"ref":536221234}"#,
            r#"{"order":4539148803436467,"ref":536221234}"#,
        ),
        // No JSON: a rule that reads keys reads no free text.
        (
            "card_number 4539148803436467",
            "card_number 4539148803436467",
        ),
    ] {
        let mut log = make_log(body, "INFO", 9, &[]);
        let mut sidecars = ScrubSidecars::default();
        LogScrubRuleService::scrub_log(&mut log, &rules, "secret", Utc::now(), &mut sidecars);
        assert_eq!(log.body.as_deref(), Some(left));
    }
}

/// What stands where a number, a switch or a list was sent, and is none any more, is a text: a
/// secret somebody wrote over it is hidden whole.
#[test]
fn what_was_written_over_a_number_is_hidden_as_the_text_it_is() {
    let rules = compile_scrub_rules(vec![rule(
        ScrubPatternType::SensitiveKeys,
        ScrubActionType::Redact,
        &[],
    )]);
    let list = SentAs::Nested {
        digits_are_numbers: true,
    };
    for (sent, value, left) in [
        (SentAs::Number, "42", "42"),
        (SentAs::Number, "NaN", "NaN"),
        (SentAs::Number, "s3cret", SCRUB_REDACTED_TEXT),
        (SentAs::Flag, "false", "false"),
        (SentAs::Flag, "0", SCRUB_REDACTED_TEXT),
        (list, r#"["42"]"#, r#"["42"]"#),
        (list, "42", SCRUB_REDACTED_TEXT),
        (list, r#"["s3cret""#, SCRUB_REDACTED_TEXT),
    ] {
        let mut log = make_log("", "INFO", 9, &[("api.token", value)]);
        log.sent.own.insert("api.token".to_string(), sent);
        let mut sidecars = ScrubSidecars::default();
        LogScrubRuleService::scrub_log(&mut log, &rules, "secret", Utc::now(), &mut sidecars);
        assert_eq!(log.attributes["api.token"], left, "{sent:?}: {value}");
    }
}
