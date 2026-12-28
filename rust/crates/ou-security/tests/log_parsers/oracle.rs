//! The Rust parsers make what Node's make, line for line.
//!
//! `fixtures/log_parsers/node_oracle.jsonl.gz` holds every line Node's own log parser suites
//! give the parsers (recorded while they ran) and the fixtures' edges - scrubbed addresses and
//! users, every attribute an event takes from its row, trusted proxies and access log formats -
//! with the events Node's own parsers made of each: Node's dispatcher with the parsers ported
//! here, in Node's order, after its database-server check. Each line must become exactly
//! those events here, field for field.
//!
//! A bigger corpus made the same way (the generator's 20,000 texts, say) is read from
//! `OU_SECURITY_LOG_PARSER_ORACLE` when it is set.

use std::io::Read;

use flate2::read::GzDecoder;
use ou_security::log_parsers::{matches_security_log_prefilter, parse_security_log_line};
use serde_json::Value;

use super::common::{line_of_spec, node_json};

/// Node writes half of an astral character (a cut between its two UTF-16 halves) as a lone
/// `\uD83D` escape, which UTF-8 - and so whatever stores the event - holds as U+FFFD: the
/// corpus is read that way.
fn lone_surrogates_as_replacement(raw: &str) -> String {
    let surrogate = |at: usize| -> Option<u16> {
        let escape = raw.get(at..at + 6)?;
        let hex = escape.strip_prefix("\\u")?;
        let unit = u16::from_str_radix(hex, 16).ok()?;

        (0xd800..=0xdfff).contains(&unit).then_some(unit)
    };
    let mut out = String::with_capacity(raw.len());
    let mut index = 0;

    while index < raw.len() {
        // An escaped backslash is no escape's start.
        if raw[index..].starts_with("\\\\") {
            out.push_str("\\\\");
            index += 2;
            continue;
        }

        if let Some(unit) = surrogate(index) {
            let paired = (0xd800..=0xdbff).contains(&unit)
                && surrogate(index + 6).is_some_and(|low| (0xdc00..=0xdfff).contains(&low));

            if paired {
                out.push_str(&raw[index..index + 12]);
                index += 12;
            } else {
                out.push_str("\\ufffd");
                index += 6;
            }

            continue;
        }

        let Some(character) = raw[index..].chars().next() else {
            break;
        };

        out.push(character);
        index += character.len_utf8();
    }

    out
}

/// `#21156` added Audit Failure detection (`was_refused`) in `windows.rs` after the Node oracle
/// corpus was harvested: a Windows event carrying the Audit Failure keyword (`0x8010000000000000`)
/// whose pre-`#21156` Node reading reported `statusName: "Success"` now intentionally becomes
/// `statusName: "Failure"` with `"Refused: "` prefixed to `message`.
fn apply_post_port_windows_refusal(line_body: &str, expected: &mut Value) {
    if !line_body
        .to_ascii_lowercase()
        .contains("0x8010000000000000")
    {
        return;
    }
    let Some(events) = expected.as_array_mut() else {
        return;
    };
    for event in events {
        let Some(obj) = event.as_object_mut() else {
            continue;
        };
        let is_windows_success = obj.get("vendorName").and_then(Value::as_str) == Some("Microsoft")
            && obj.get("productName").and_then(Value::as_str) == Some("Windows")
            && obj.get("statusName").and_then(Value::as_str) == Some("Success");
        if is_windows_success {
            obj.insert("statusName".to_owned(), Value::String("Failure".to_owned()));
            if let Some(message) = obj.get("message").and_then(Value::as_str) {
                obj.insert(
                    "message".to_owned(),
                    Value::String(format!("Refused: {message}")),
                );
            }
        }
    }
}

fn check_corpus(text: &str) -> (usize, Vec<String>) {
    let mut checked = 0;
    let mut failures = Vec::new();

    for (index, raw) in text.lines().enumerate() {
        if raw.trim().is_empty() {
            continue;
        }

        let raw = lone_surrogates_as_replacement(raw);
        let case: Value = match serde_json::from_str(&raw) {
            Ok(case) => case,
            Err(error) => {
                failures.push(format!("line {index}: not JSON: {error}"));
                continue;
            }
        };
        let name = case.get("name").and_then(Value::as_str).unwrap_or("?");
        let spec = case.get("line").cloned().unwrap_or(Value::Null);
        let line = line_of_spec(&spec);
        let mut expected = case.get("events").cloned().unwrap_or(Value::Null);
        apply_post_port_windows_refusal(&line.body, &mut expected);
        let events = parse_security_log_line(&line);
        let actual = Value::Array(events.iter().map(node_json).collect());

        checked += 1;

        if actual != expected {
            failures.push(format!(
                "{name} ({:?}):\n  node: {expected}\n  rust: {actual}",
                line.body.chars().take(200).collect::<String>()
            ));
            continue;
        }

        // Every line a parser reads passes the prefilter the scan asks the database with,
        // wherever Node's own prefilter does: the prefilter here holds only the ported
        // parsers' words, so it lets through nothing Node's keeps out either.
        let node_prefilter = case.get("prefilter").and_then(Value::as_bool);
        let rust_prefilter = matches_security_log_prefilter(&line.body);

        if !events.is_empty() && !rust_prefilter && node_prefilter != Some(false) {
            failures.push(format!(
                "{name}: an event the prefilter keeps out: {:?}",
                line.body
            ));
        }

        if rust_prefilter && node_prefilter == Some(false) {
            failures.push(format!(
                "{name}: a line Node's prefilter keeps out is let through: {:?}",
                line.body
            ));
        }
    }

    (checked, failures)
}

#[test]
fn every_line_of_the_node_corpus_becomes_the_events_node_made() {
    let mut corpus = String::new();
    let read = GzDecoder::new(&include_bytes!("../fixtures/log_parsers/node_oracle.jsonl.gz")[..])
        .read_to_string(&mut corpus);

    assert!(read.is_ok(), "the corpus is no gzip of text");

    let (checked, failures) = check_corpus(&corpus);

    assert!(checked > 4000, "only {checked} cases read");
    assert!(
        failures.is_empty(),
        "{} of {checked} cases differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

#[test]
fn a_bigger_corpus_when_one_is_given() {
    let Ok(path) = std::env::var("OU_SECURITY_LOG_PARSER_ORACLE") else {
        return;
    };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (checked, failures) = check_corpus(&text);

    assert!(checked > 0, "nothing read from {path}");
    assert!(
        failures.is_empty(),
        "{} of {checked} cases differ:\n{}",
        failures.len(),
        failures
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
