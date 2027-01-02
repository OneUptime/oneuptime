//! A Custom Regex scrub rule's own pattern is a JavaScript regular expression, and hides what it
//! hid in Node's server (#17133).
//!
//! What Node saved of 41 patterns, and what each left of 28 lines, is in the fixture: written by
//! running Node's `checkScrubRuleCustomRegex` and `LogScrubEngine` on them.

use crate::logged::Logged;
use crate::pipelines::{make_log, make_span};
use chrono::Utc;
use ou_model_hooks::linear_pattern::linear_regexp;
use ou_telemetry::pipelines::{
    compile_scrub_rules, scrub_replay_text, CompiledScrubRule, LogScrubRuleService, ReplayReader,
    ScrubActionType, ScrubFieldsTarget, ScrubPatternType, ScrubRule, ScrubSidecars,
    TraceScrubRuleService, SCRUB_REDACTED_TEXT,
};
use ou_telemetry::validation::{
    validate_log_scrub_rule, validate_trace_scrub_rule, ScrubRuleValidationCandidate,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;

const NODE: &str = include_str!("../fixtures/node_scrub_custom_patterns.json");

#[derive(Deserialize)]
struct Node {
    lines: Vec<String>,
    patterns: Vec<NodePattern>,
}

#[derive(Deserialize)]
struct NodePattern {
    pattern: String,
    /// Why Node does not save the pattern, when it does not.
    refused: Option<String>,
    /// What Node leaves of the lines it changes, by their place; none for a pattern it cannot run.
    left: Option<BTreeMap<usize, String>>,
}

fn rules(id: &str, pattern: &str) -> Vec<CompiledScrubRule> {
    compile_scrub_rules(vec![rule(id, pattern)])
}

fn rule(id: &str, pattern: &str) -> ScrubRule {
    ScrubRule {
        id: id.to_string(),
        name: "own".to_string(),
        pattern_type: ScrubPatternType::Custom,
        custom_regex: Some(pattern.to_string()),
        scrub_action: ScrubActionType::Redact,
        fields_to_scrub: ScrubFieldsTarget::Both,
        service_id: None,
        service_name: None,
        attribute_keys: Vec::new(),
        sort_order: 1,
    }
}

/// `line` as a log's body and attribute, a span's name and status message, and a text of a
/// session replay, each as `rules` leave it.
fn left_of(line: &str, rules: &[CompiledScrubRule]) -> [(&'static str, String); 5] {
    let mut sidecars = ScrubSidecars::default();
    let mut log = make_log(line, "INFO", 9, &[("note", line)]);
    LogScrubRuleService::scrub_log(&mut log, rules, "secret", Utc::now(), &mut sidecars);
    let mut span = make_span(line, "SPAN_KIND_SERVER", &[]);
    span.status_message = Some(line.to_string());
    TraceScrubRuleService::scrub_span(&mut span, rules, "secret", Utc::now(), &mut sidecars);
    let mut reader = ReplayReader::new(rules, "proj-1", "secret");
    let replayed = scrub_replay_text(line, None, &[], &mut reader);
    [
        ("a body", log.body.unwrap_or_default()),
        (
            "an attribute",
            log.attributes.remove("note").unwrap_or_default(),
        ),
        ("a span's name", span.name.unwrap_or_default()),
        ("a status message", span.status_message.unwrap_or_default()),
        (
            "a replay's text",
            replayed.scrubbed.unwrap_or_else(|| line.to_string()),
        ),
    ]
}

#[test]
fn a_rules_own_pattern_hides_what_it_hid_in_node() -> serde_json::Result<()> {
    let node: Node = serde_json::from_str(NODE)?;
    let mut differences = Vec::new();
    for pattern in &node.patterns {
        let rules = rules("r", &pattern.pattern);
        for (place, line) in node.lines.iter().enumerate() {
            let expected = match &pattern.left {
                Some(left) => left.get(&place).unwrap_or(line).as_str(),
                // A rule without a pattern is no rule, and one whose pattern cannot be run hides
                // the whole text.
                None if pattern.pattern.is_empty() || line.is_empty() => line,
                None => SCRUB_REDACTED_TEXT,
            };
            for (what, left) in left_of(line, &rules) {
                // The fixture is of a log's body. There is nothing in an empty attribute, status
                // message or text of a replay to hide.
                if line.is_empty() && !matches!(what, "a body" | "a span's name") {
                    assert_eq!(left, "", "{} on {what}", pattern.pattern);
                    continue;
                }
                if left != expected {
                    differences.push(format!(
                        "{} on {what} {line:?}: {left:?}, and in Node {expected:?}",
                        pattern.pattern
                    ));
                }
            }
        }
    }
    assert_eq!(differences, Vec::<String>::new());
    Ok(())
}

#[test]
fn a_pattern_is_saved_when_node_saved_it_and_refused_in_its_words() -> serde_json::Result<()> {
    let node: Node = serde_json::from_str(NODE)?;
    let candidate = |pattern| ScrubRuleValidationCandidate {
        pattern_type: "custom",
        custom_regex: Some(pattern),
        fields_to_scrub: None,
        attribute_keys: &[],
        scrub_action: Some("redact"),
    };
    for pattern in &node.patterns {
        let words = match pattern.refused.as_deref() {
            None => None,
            Some("Missing") => Some("A Custom Regex rule needs a regular expression to match. Without one it scrubs nothing."),
            Some("Invalid") => Some("The custom pattern is not a valid regular expression ("),
            Some("CannotRun") => Some("The custom pattern refers back to what an earlier group matched (\\1 or \\k<name>)."),
            Some(_) => Some("The custom pattern matches empty text, so it would put its replacement between every character of your logs."),
        };
        let saved = validate_log_scrub_rule(&candidate(&pattern.pattern));
        match (words, saved) {
            (None, Ok(())) => {}
            (Some(words), Err(refusal)) if refusal.0.starts_with(words) => {}
            (_, saved) => assert_eq!(
                saved.map_err(|refusal| refusal.0),
                words.map_or(Ok(()), |words| Err(words.to_string())),
                "{}",
                pattern.pattern
            ),
        }
    }

    // The whole sentence, and a trace rule's own word for what it reads.
    let refusal = |saved: Result<(), ou_telemetry::validation::TelemetryValidationError>| {
        saved.map_err(|refusal| refusal.0)
    };
    assert_eq!(
        refusal(validate_log_scrub_rule(&candidate("(?i)abc"))),
        Err("The custom pattern is not a valid regular expression (Invalid group), so the rule would scrub nothing. Fix the pattern, or pick another pattern type.".to_string())
    );
    assert_eq!(
        refusal(validate_trace_scrub_rule(&candidate(r"\d*"))),
        Err("The custom pattern matches empty text, so it would put its replacement between every character of your spans. Make it match at least one character.".to_string())
    );
    Ok(())
}

#[test]
fn a_pattern_that_cannot_be_run_is_logged_once_with_its_rule() {
    let (logged, _guard) = Logged::start();
    // The rules of a project are compiled for each batch it sends.
    for _ in 0..3 {
        rules("rule-that-refers-back", r"(\w)\1");
        rules("rule-of-node-that-runs", r"[\w-\.]+@[\w-]+\.\w+");
    }
    let said = logged.lines();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("ERROR"), "{said:?}");
    assert!(said[0].contains("rule-that-refers-back"), "{said:?}");
    assert!(
        said[0].contains("refers back to what an earlier group matched"),
        "{said:?}"
    );
    assert!(
        said[0].contains("hides every value it reads whole"),
        "{said:?}"
    );

    // Edited, and still not one that runs.
    rules("rule-that-refers-back", "(");
    assert_eq!(logged.lines().len(), 2);
}

/// A mark holds capital letters too, so each rule finds some in what the one before it wrote.
#[test]
fn rules_that_read_what_others_wrote_keep_a_record_in_proportion() {
    let capitals = "[A-Z]";
    for (place, left) in left_of("SECRET", &rules("one", capitals)) {
        assert_eq!(left, SCRUB_REDACTED_TEXT.repeat(6), "{place}");
    }
    let seven = (0..7).map(|at| rule(&format!("rule-{at}"), capitals));
    let seven = compile_scrub_rules(seven.collect());
    for (place, left) in left_of("SECRET", &seven) {
        assert!(left.len() < 64 * 1024, "{place}: {} bytes", left.len());
    }
}

#[test]
fn a_span_of_many_events_keeps_every_mark() {
    let mut span = make_span("GET /", "SPAN_KIND_SERVER", &[]);
    let event = json!({ "name": "seen", "attributes": { "note": "A" } });
    span.events = vec![event; 5_000];
    let mut sidecars = ScrubSidecars::default();
    let rules = rules("one", "[A-Z]");
    TraceScrubRuleService::scrub_span(&mut span, &rules, "secret", Utc::now(), &mut sidecars);
    let is_marked = |event: &serde_json::Value| event["attributes"]["note"] == SCRUB_REDACTED_TEXT;
    let marked = span.events.iter().filter(|event| is_marked(event)).count();
    assert_eq!(marked, 5_000);
}

/// What `rules` leave of the body of a log.
fn left_of_a_body(text: &str, rules: &[CompiledScrubRule]) -> String {
    let mut log = make_log(text, "INFO", 9, &[]);
    let mut sidecars = ScrubSidecars::default();
    LogScrubRuleService::scrub_log(&mut log, rules, "secret", Utc::now(), &mut sidecars);
    log.body.unwrap_or_default()
}

/// A body with an escape is read both as it is written and as the escape reads.
#[test]
fn many_matches_are_hidden_in_a_time_in_line_with_their_number() {
    const MANY: usize = 100_000;
    let text = format!("a%20b {}é 7", "7 ".repeat(MANY));
    let left = left_of_a_body(&text, &rules("one", "7"));
    let expected = text.replace('7', SCRUB_REDACTED_TEXT);
    assert!(
        left == expected,
        "{} bytes, not {}",
        left.len(),
        expected.len()
    );
}

#[test]
fn a_body_of_more_matches_than_are_hidden_one_by_one_is_hidden_whole() {
    let left = left_of_a_body(&"7".repeat(1_000_001), &rules("one", "7"));
    assert_eq!(left, SCRUB_REDACTED_TEXT);
}

/// A pattern may have to read a body to its end after each match, to know that no longer one is
/// there: a body of many is not read so often.
#[test]
fn a_body_that_is_read_again_after_each_match_is_hidden_whole() {
    let rules = rules("one", "#.*!|#");
    assert_eq!(
        left_of_a_body("#1, #2 and #3", &rules),
        "#1, #2 and #3".replace('#', SCRUB_REDACTED_TEXT)
    );
    let left = left_of_a_body(&"#".repeat(16_000), &rules);
    assert!(left == SCRUB_REDACTED_TEXT, "{} bytes", left.len());
}

/// The rule of a pattern that does not run hides what it reads whole.
#[test]
fn the_patterns_of_a_projects_rules_take_memory_up_to_a_size() -> Result<(), String> {
    let pattern = |at: usize| format!("(?:[a-z]{{1,100}} {at:04}){{1,20}}");
    let regex = linear_regexp(&pattern(0), "g").map_err(|refusal| format!("{refusal:?}"))?;
    let fit = 64 * 1024 * 1024 / regex.compiled_bytes();
    let rules = (0..fit + 5).map(|at| rule(&format!("rule-{at}"), &pattern(at)));
    let compiled = compile_scrub_rules(rules.collect());
    let runs = compiled.iter().filter(|rule| rule.own_pattern.is_some());
    let runs = runs.count();
    assert!((fit - 5..fit + 5).contains(&runs), "{runs} of {fit}");
    Ok(())
}
