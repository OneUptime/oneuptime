//! Addresses, hosts and ports read from text as Node reads them
//! (`fixtures/node_url/readings.json`, from `ab85-gen-url.js`): Node's own
//! `URL.fromString(text).toString()`, `Port.isValid`, `new Port(text)` and
//! `new Hostname(text).toString()`, run with ts-node over the same inputs.

use ou_notifications::node_url::{
    hostname_from_text, is_valid_port, port_from_text, url_from_string,
};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const READINGS: &str = include_str!("../fixtures/node_url/readings.json");

/// Node's answer for a case: `{"ok": ...}` or `{"error": message}`. Every error is
/// a `BadDataException`, the 400 Node answers a request with.
fn node_answer(case: &Value) -> Result<Value, String> {
    if let Some(ok) = case.get("ok") {
        return Ok(json!({ "ok": ok }));
    }
    match case.get("errorType").and_then(Value::as_str) {
        Some("BadDataException") => Ok(json!({ "error": case.get("error") })),
        other => Err(format!("{case}: Node threw {other:?}")),
    }
}

fn rust_answer<T: Into<Value>>(result: Result<T, String>) -> Value {
    match result {
        Ok(value) => json!({ "ok": value.into() }),
        Err(message) => json!({ "error": message }),
    }
}

fn cases<'a>(readings: &'a Value, kind: &str) -> Result<&'a Vec<Value>, String> {
    readings
        .get(kind)
        .and_then(Value::as_array)
        .ok_or(format!("no {kind} readings"))
}

fn input(case: &Value) -> Result<&str, String> {
    case.get("input")
        .and_then(Value::as_str)
        .ok_or(format!("{case}: no input"))
}

#[test]
fn addresses_hosts_and_ports_are_read_as_nodes() -> TestResult {
    let readings: Value = serde_json::from_str(READINGS)?;
    let mut differences = Vec::new();
    let mut compare = |kind: &str, text: &str, rust: Value, node: Value| {
        if rust != node {
            differences.push(format!("{kind} {text:?}\n  rust {rust}\n  node {node}"));
        }
    };

    let urls = cases(&readings, "url")?;
    for case in urls {
        let text = input(case)?;
        compare(
            "url",
            text,
            rust_answer(url_from_string(text)),
            node_answer(case)?,
        );
    }
    let ports = cases(&readings, "port")?;
    for case in ports {
        let text = input(case)?;
        compare(
            "port",
            text,
            rust_answer(port_from_text(text)),
            node_answer(case)?,
        );
        compare(
            "port.isValid",
            text,
            json!(is_valid_port(text)),
            case.get("isValid").cloned().unwrap_or(Value::Null),
        );
    }
    let hosts = cases(&readings, "hostname")?;
    for case in hosts {
        let text = input(case)?;
        compare(
            "hostname",
            text,
            rust_answer(hostname_from_text(text)),
            node_answer(case)?,
        );
    }

    assert!(
        differences.is_empty(),
        "{} differ:\n{}",
        differences.len(),
        differences.join("\n")
    );
    assert!(urls.len() > 150 && ports.len() > 20 && hosts.len() > 10);
    Ok(())
}
