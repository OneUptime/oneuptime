//! Every syslog sample Node's suites hold its vendor parsers to
//! (`packages/Common/Tests/Helpers/SyslogVendorSamples.ts`), with what Node's
//! `SyslogEventNormalizer.readLine` made of it: the header it read (message, content, host name,
//! program) and the normalized message. `tests/fixtures/node_syslog_samples.json` was written by
//! running Node's own code over the samples (`readLine` with each sample's device vendor), so
//! the Rust normalizer is held to Node's answers, attribute for attribute: every sample, of
//! every vendor's parser, of CEF, and lines no parser knows.

use ou_network_events::syslog::catalog::SYSLOG_VENDOR_PARSERS;
use ou_network_events::syslog::normalizer::normalize;
use ou_network_events::syslog::vendor::SyslogParseInput;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

const FIXTURE: &str = include_str!("fixtures/node_syslog_samples.json");

/// Whether Rust has the parser Node named (`null` for none).
fn is_ported(parser_id: &Value) -> bool {
    match parser_id {
        Value::Null => true,
        Value::String(id) => {
            id == "cef"
                || SYSLOG_VENDOR_PARSERS
                    .iter()
                    .any(|parser| parser.id.as_str() == id)
        }
        _ => false,
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn identity_as_node_writes_it(
    identity: &ou_network_events::syslog::vendor::SyslogDeviceIdentity,
) -> Value {
    let mut map = Map::new();
    for (key, value) in [
        ("hostname", &identity.hostname),
        ("serialNumber", &identity.serial_number),
        ("macAddress", &identity.mac_address),
        ("ipAddress", &identity.ip_address),
    ] {
        if let Some(value) = value {
            map.insert(key.to_string(), json!(value));
        }
    }
    if identity.managed_device {
        map.insert("managedDevice".to_string(), json!(true));
    }
    Value::Object(map)
}

#[test]
fn every_parser_reads_every_sample_as_node_did() -> Result<(), Box<dyn std::error::Error>> {
    let samples: Vec<Value> = serde_json::from_str(FIXTURE)?;
    let mut compared = 0usize;
    let mut rules_hit: BTreeSet<(String, u64)> = BTreeSet::new();
    let mut mismatches = Vec::new();

    for sample in &samples {
        let name = text(sample, "name").unwrap_or("?");
        let (Some(input), Some(node)) = (sample.get("input"), sample.get("normalized")) else {
            continue;
        };
        if !is_ported(&node["parserId"]) {
            continue;
        }
        compared += 1;
        let rust = normalize(
            &SyslogParseInput {
                message: text(input, "message").unwrap_or(""),
                content: text(input, "content"),
                hostname: text(input, "hostname"),
                app_name: text(input, "appName"),
            },
            text(sample, "deviceVendor"),
        );
        let ours = json!({
            "parserId": rust.parser_id.map(|id| id.as_str()),
            "vendor": rust.vendor,
            "eventName": rust.event.map(|event| event.as_str()),
            "ruleIndex": rust.rule_index,
            "attributes": Value::Object(rust.attributes.clone()),
            "identity": identity_as_node_writes_it(&rust.identity),
            "headerHostname": rust.header_hostname,
            "severity": rust.severity,
        });
        if &ours != node {
            mismatches.push(format!("{name}:\n  node: {node}\n  rust: {ours}"));
        }
        if let (Some(parser), Some(index)) = (text(node, "parserId"), node["ruleIndex"].as_u64()) {
            rules_hit.insert((parser.to_string(), index));
        }
    }

    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    // Every sample Node read is compared: Rust has each of Node's parsers.
    let read = samples
        .iter()
        .filter(|sample| sample.get("normalized").is_some())
        .count();
    assert_eq!(compared, read);
    assert_eq!(read, 187);

    // Every rule of a ported parser is held to a sample, as Node's SyslogVendorRules suite did.
    for parser in SYSLOG_VENDOR_PARSERS {
        for index in 0..parser.rules.len() {
            assert!(
                rules_hit.contains(&(parser.id.as_str().to_string(), index as u64)),
                "{} rule {index} has no sample",
                parser.id.as_str()
            );
        }
    }
    Ok(())
}
