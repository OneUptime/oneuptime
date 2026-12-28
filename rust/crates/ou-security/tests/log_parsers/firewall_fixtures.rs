//! `FirewallFixtures.ts`: firewalls' own syslog records, as each vendor documents them -
//! PAN-OS's comma-separated records in each log type's documented field order, FortiGate's
//! `key=value` pairs and Cisco ASA's and FTD's `%ASA-level-id: text`. The lines and PAN-OS's
//! Format lines are Node's own (`fixtures/log_parsers/firewall_fixtures.json`, written from
//! Node's module); `pan_record` builds a record from them as Node's `panRecord` does.

use std::sync::OnceLock;

use serde_json::Value;

/// `PAN_SERIAL`: the firewall every PAN-OS record names.
pub const PAN_SERIAL: &str = "012801000000";

const PAN_TIME: &str = "2026/10/30 10:00:00";

static FIXTURES: OnceLock<Value> = OnceLock::new();

fn fixtures() -> &'static Value {
    FIXTURES.get_or_init(|| {
        serde_json::from_str(include_str!(
            "../fixtures/log_parsers/firewall_fixtures.json"
        ))
        .unwrap_or(Value::Null)
    })
}

/// A set of lines, each with its name, in Node's order.
pub fn lines(group: &str) -> Vec<(String, String)> {
    let lines: Vec<(String, String)> = fixtures()
        .get(group)
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    Some((
                        entry.get(0)?.as_str()?.to_owned(),
                        entry.get(1)?.as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();

    assert!(!lines.is_empty(), "no {group} in the fixtures");
    lines
}

fn line(group: &str, name: &str) -> String {
    let found = lines(group)
        .into_iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, line)| line);

    assert!(found.is_some(), "no {group}.{name} in the fixtures");
    found.unwrap_or_default()
}

/// `PAN_LINES[name]`.
pub fn pan_line(name: &str) -> String {
    line("panLines", name)
}

/// `FORTIGATE_LINES[name]`.
pub fn fortigate_line(name: &str) -> String {
    line("fortigateLines", name)
}

/// `ASA_LINES[name]`.
pub fn asa_line(name: &str) -> String {
    line("asaLines", name)
}

/// `PAN_FORMATS[type]`: a log type's Format line, by documented field name.
pub fn pan_format(log_type: &str) -> Vec<String> {
    let names: Vec<String> = fixtures()
        .get("panFormats")
        .and_then(|formats| formats.get(log_type))
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();

    assert!(!names.is_empty(), "no Format line for {log_type}");
    names
}

/// `panValue`: a field PAN-OS writes with a comma, a space or a quote, in quotes.
fn pan_value(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains(' ') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

/// `panRecord`: one PAN-OS record of a type, every field in its documented place - the ones
/// given, by their documented names, and "" elsewhere (FUTURE_USE "1" first, as PAN-OS writes
/// it) - after a syslog header (`None`: PAN-OS's own).
pub fn pan_record(log_type: &str, values: &[(&str, &str)], header: Option<&str>) -> String {
    let value_of = |name: &str| {
        values
            .iter()
            .rev()
            .find(|(candidate, _)| *candidate == name)
            .map(|(_, value)| *value)
    };
    let fields: Vec<String> = pan_format(log_type)
        .iter()
        .enumerate()
        .map(|(index, name)| {
            if index == 0 {
                return "1".to_owned();
            }

            if name == "Receive Time" || name == "Generated Time" {
                return value_of(name).unwrap_or(PAN_TIME).to_owned();
            }

            if name == "Serial Number" && index == 2 {
                return value_of(name).unwrap_or(PAN_SERIAL).to_owned();
            }

            if name == "Type" {
                return log_type.to_owned();
            }

            pan_value(value_of(name).unwrap_or(""))
        })
        .collect();

    format!(
        "{}{}",
        header.unwrap_or("<14>Oct 30 10:00:00 PA-3220 "),
        fields.join(",")
    )
}
