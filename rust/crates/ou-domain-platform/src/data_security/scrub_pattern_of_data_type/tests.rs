use super::*;

use ou_model_hooks::linear_pattern::check_scrub_rule_custom_regex;
use ou_telemetry::pipelines::{
    compile_scrub_rules, does_scrub_rule_find, ScrubActionType, ScrubFieldsTarget,
    ScrubPatternType, ScrubRule,
};
use serde_json::Value;

/// What Node's "Scrub it" makes for every built-in data type, written by Node's own
/// `getScrubPatternOfDataType` and `canBeFoundByContext` at `9d77202ce4e`, one type a line.
const NODE_PATTERNS: &str = include_str!("node_patterns.json");

const GITHUB_TOKEN: &str = "ghp_R8sK2mQ9vX4tL7wN1pZ6cB3yH5jD0fG2aE8u";
const JSON_WEB_TOKEN: &str = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";

fn node_patterns() -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(NODE_PATTERNS).unwrap_or_default()
}

#[test]
fn the_pattern_of_every_type_is_nodes_and_so_is_whether_it_is_whole() {
    let node = node_patterns();
    assert_eq!(node.len(), DATA_TYPE_CATALOG.len());
    for (info, expected) in DATA_TYPE_CATALOG.iter().zip(&node) {
        assert_eq!(expected["id"].as_str(), Some(info.id));
        let made = scrub_pattern_of_data_type(info.id);
        assert_eq!(
            made.pattern.as_deref(),
            expected["pattern"].as_str(),
            "the pattern of {}",
            info.id
        );
        assert_eq!(
            Some(made.is_whole),
            expected["isWhole"].as_bool(),
            "whether {}'s pattern is whole",
            info.id
        );
        assert_eq!(
            Some(can_be_found_by_context(info.id)),
            expected["canBeFoundByContext"].as_bool(),
            "whether {} can be found by its context",
            info.id
        );
    }
    // Some 85 of them, as Node makes them.
    let with_pattern = node
        .iter()
        .filter(|type_| type_["pattern"].is_string())
        .count();
    assert_eq!(with_pattern, 85);
}

#[test]
fn each_pattern_is_one_a_custom_rule_can_be_saved_with_and_made_the_same_every_time() {
    for info in DATA_TYPE_CATALOG {
        let Some(pattern) = build_scrub_pattern_for_data_type(info.id) else {
            continue;
        };
        assert!(
            pattern.encode_utf16().count() <= MAX_SCRUB_PATTERN_LENGTH,
            "{}",
            info.id
        );
        assert_eq!(
            check_scrub_rule_custom_regex(Some(&pattern)),
            None,
            "{}",
            info.id
        );
        // A rule keeps counting as Scrub It's.
        assert_eq!(
            build_scrub_pattern_for_data_type(info.id).as_deref(),
            Some(pattern.as_str())
        );
    }
}

#[test]
fn a_pattern_scrubs_what_its_detectors_find_at_ingest() {
    for (data_type_id, secret) in [
        ("github-token", GITHUB_TOKEN),
        ("json-web-token", JSON_WEB_TOKEN),
        ("aws-access-key-id", "AKIAQWERTYUIOPASDFGH"),
    ] {
        let compiled = compile_scrub_rules(vec![ScrubRule {
            id: data_type_id.to_string(),
            name: format!("Data Security: {data_type_id}"),
            pattern_type: ScrubPatternType::Custom,
            custom_regex: build_scrub_pattern_for_data_type(data_type_id),
            scrub_action: ScrubActionType::Redact,
            fields_to_scrub: ScrubFieldsTarget::Both,
            service_id: None,
            attribute_keys: Vec::new(),
            sort_order: 0,
        }]);
        assert_eq!(compiled.len(), 1, "{data_type_id}");
        assert!(
            does_scrub_rule_find(&compiled[0], &format!("sent {secret} at 10:00")),
            "{data_type_id}"
        );
        assert!(
            !does_scrub_rule_find(&compiled[0], "sent nothing at 10:00"),
            "{data_type_id}"
        );
    }
}

#[test]
fn a_json_web_tokens_pattern_too_large_to_run_as_written_runs_with_its_long_counts_open() {
    assert!(build_scrub_pattern_for_data_type("json-web-token")
        .is_some_and(|pattern| pattern.contains("{2,}")));
}

#[test]
fn none_for_a_type_found_by_names_one_only_its_context_tells_apart_or_a_documents_marking() {
    for data_type_id in [
        "person-name",
        "us-bank-routing-number",
        "not-a-type",
        "custom:0192f1a0-0000-7000-8000-0000000d5300",
        // Hiding the word "Confidential" would not hide the document.
        "confidential-document",
        "privileged-document",
    ] {
        assert_eq!(
            scrub_pattern_of_data_type(data_type_id),
            ScrubPatternOfDataType::default(),
            "{data_type_id}"
        );
    }
}

#[test]
fn only_the_counts_that_are_too_wide_are_opened_outside_classes_and_escapes() {
    for (source, relaxed) in [
        ("a{2,8000}b{1,13}", "a{2,}b{1,13}"),
        ("[{2,8000}]x", "[{2,8000}]x"),
        ("\\{2,8000}", "\\{2,8000}"),
        ("[\\]{]{5,1000}", "[\\]{]{5,}"),
        ("a{3}b{2,}", "a{3}b{2,}"),
        // Exactly 64 apart is kept; a count left open or unclosed is left as written.
        ("a{1,65}", "a{1,65}"),
        ("a{1,66}", "a{1,}"),
        ("a{1,1000", "a{1,1000"),
        ("a{,1000}", "a{,1000}"),
        ("a{1234567,9999999}", "a{1234567,9999999}"),
        ("\\", "\\"),
    ] {
        assert_eq!(relax_long_repeats(source), relaxed, "{source}");
    }
}
