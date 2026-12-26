//! A pattern rule over a text that is JSON finds what it hides after a line break, written with
//! JSON's escapes and in a key, and leaves JSON (#17165).
//!
//! What Node's server left of 15 texts under each of ten rules, sent as a text and as the list or
//! the map the text is of, is in the fixture: written by running its `LogScrubEngine` and
//! `TraceScrubEngine` on them.

use crate::pipelines::{make_log, make_span};
use chrono::Utc;
use ou_telemetry::otlp_codec::SentAs;
use ou_telemetry::pipelines::{
    compile_scrub_rules, does_scrub_rule_find, scrub_replay_text, LogScrubRuleService,
    ReplayReader, ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubSidecars,
    TraceScrubRuleService,
};
use serde::Deserialize;
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("../fixtures/node_scrub_json_texts.json");

#[derive(Deserialize)]
struct NodeCase {
    rule: NodeRule,
    named: String,
    sent: String,
    left: String,
    /// What Node left of the same list or map sent as one.
    value: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NodeRule {
    pattern_type: ScrubPatternType,
    custom_regex: Option<String>,
    scrub_action: ScrubActionType,
}

#[test]
fn a_rule_leaves_of_a_json_text_what_node_left_of_it() -> TestResult {
    let cases: Vec<NodeCase> = serde_json::from_str(NODE)?;
    let mut differences = Vec::new();
    for case in cases {
        let rules = compile_scrub_rules(vec![ScrubRule {
            id: "r".to_string(),
            name: "r".to_string(),
            pattern_type: case.rule.pattern_type,
            custom_regex: case.rule.custom_regex.clone(),
            scrub_action: case.rule.scrub_action,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            service_name: None,
            attribute_keys: Vec::new(),
            sort_order: 0,
        }]);
        let what = format!("{:?} {}", case.rule.pattern_type, case.named);
        let mut compare = |place: &str, left: &Value, expected: &Value| {
            if left != expected {
                differences.push(format!("{what}, {place}: {left}, and in Node {expected}"));
            }
        };

        // As a text, wherever a log, a span or a session replay holds one.
        let mut sidecars = ScrubSidecars::default();
        let sent = case.sent.as_str();
        let left = json!(case.left);
        let mut log = make_log(sent, "INFO", 9, &[("note", sent)]);
        LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
        compare("a body", &json!(log.body), &left);
        compare("a log's attribute", &json!(log.attributes["note"]), &left);
        let mut span = make_span(sent, "SPAN_KIND_SERVER", &[("note", sent)]);
        span.status_message = Some(sent.to_string());
        span.events = vec![json!({"name": "x", "attributes": {"note": sent}})];
        span.links = vec![json!({"attributes": {"note": sent}})];
        TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
        compare("a span's name", &json!(span.name), &left);
        compare("a status message", &json!(span.status_message), &left);
        compare("a span's attribute", &json!(span.attributes["note"]), &left);
        compare("an event", &span.events[0]["attributes"]["note"], &left);
        compare("a link", &span.links[0]["attributes"]["note"], &left);
        let mut reader = ReplayReader::new(&rules, "proj-1", "sec");
        let replayed = scrub_replay_text(sent, None, &[], &mut reader);
        let replayed = replayed.scrubbed.unwrap_or_else(|| sent.to_string());
        compare("a replay's text", &json!(replayed), &left);
        // And the rule's form says so before the rule is saved.
        compare(
            "found",
            &json!(does_scrub_rule_find(&rules[0], sent)),
            &json!(case.left != case.sent),
        );

        // As the list or the map it is of: its shape and its keys stay.
        let Some(value) = &case.value else {
            continue;
        };
        let nested: Value = serde_json::from_str(sent)?;
        let sent_as = SentAs::Nested {
            digits_are_numbers: false,
        };
        let mut log = make_log("", "INFO", 9, &[("note", &nested.to_string())]);
        log.sent.own.insert("note".to_string(), sent_as);
        LogScrubRuleService::scrub_log(&mut log, &rules, "sec", Utc::now(), &mut sidecars);
        let left = serde_json::from_str(&log.attributes["note"])?;
        compare("a log's list", &left, value);
        let mut span = make_span("", "SPAN_KIND_SERVER", &[("note", &nested.to_string())]);
        span.sent.own.insert("note".to_string(), sent_as);
        span.events = vec![json!({"name": "x", "attributes": {"note": nested}})];
        span.links = vec![json!({"attributes": {"note": nested}})];
        TraceScrubRuleService::scrub_span(&mut span, &rules, "sec", Utc::now(), &mut sidecars);
        let left = serde_json::from_str(&span.attributes["note"])?;
        compare("a span's list", &left, value);
        compare(
            "an event's list",
            &span.events[0]["attributes"]["note"],
            value,
        );
        compare("a link's list", &span.links[0]["attributes"]["note"], value);
        // A text that was JSON is JSON.
        let left: Result<Value, _> = serde_json::from_str(&case.left);
        assert!(left.is_ok(), "{what}");
    }
    assert_eq!(differences, Vec::<String>::new());
    Ok(())
}
