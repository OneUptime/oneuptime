//! Each syslog sample line of Node's suites, read by the HTTP path's header reader, against what
//! Node's `parseSyslogMessage` read of it (`input` in
//! `ou-network-events/tests/fixtures/node_syslog_samples.json`, written by running Node's code):
//! the message, the host name, the program, and the text after the header that vendor parsers
//! read.

use ou_ingest::secondary::parse_syslog_message;
use serde_json::Value;

const NODE_SAMPLES: &str =
    include_str!("../../ou-network-events/tests/fixtures/node_syslog_samples.json");

#[test]
fn every_sample_line_is_read_as_node_read_it() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<Value> = serde_json::from_str(NODE_SAMPLES)?;
    let mut mismatches = Vec::new();
    for sample in &samples {
        let line = sample["line"].as_str().unwrap_or("");
        let node = &sample["input"];
        let Some(parsed) = parse_syslog_message(line) else {
            mismatches.push(format!("{line:?}: not read"));
            continue;
        };
        let node_text = |key: &str| node.get(key).and_then(Value::as_str).map(str::to_string);
        let found = [
            ("message", Some(parsed.message.clone())),
            ("content", parsed.content.clone()),
            ("hostname", parsed.hostname.clone()),
            ("appName", parsed.app_name.clone()),
        ];
        for (key, value) in found {
            if value != node_text(key) {
                mismatches.push(format!(
                    "{line:?}: {key} {value:?}, Node {:?}",
                    node_text(key)
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {} lines:\n{}",
        mismatches.len(),
        samples.len(),
        mismatches.join("\n")
    );
    Ok(())
}
