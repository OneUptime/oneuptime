//! An Elastic Security detection alert - a hit of Kibana's alerts search, or the document alone -
//! as an OCSF Detection Finding (`ElasticSecurityNormalizer.ts`,
//! <https://www.elastic.co/guide/en/security/current/alert-schema.html>).
//!
//! An alert spells its fields two ways at once: Kibana writes its own with dots in the key
//! (`"kibana.alert.rule.name"`), what was copied of the event is nested (`host: { name }`) or
//! dotted too, and a dotted key can hold an object. Every read here takes any mix of the two.

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, source_time_or_now, value_as_string, ProcessReading,
};
use crate::log_parsers::js::{js_string_to_number, js_trim};
use crate::log_parsers::json::{js_to_string, JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use serde_json::Value;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Elastic";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Elastic Security";

/// The bands of a rule's `risk_score`, by what the rule editor gives each severity, for an alert
/// of an older rule type, which has no severity.
fn severity_of_risk(risk: f64) -> OcsfSeverity {
    match risk {
        r if r >= 74.0 => OcsfSeverity::Critical,
        r if r >= 48.0 => OcsfSeverity::High,
        r if r >= 22.0 => OcsfSeverity::Medium,
        _ => OcsfSeverity::Low,
    }
}

/// What is at `path`, its keys dotted, nested or both: at each level the longest key there is
/// wins, and of a list its first object is looked in.
fn resolve<'a>(object: &'a JsObject, path: &str) -> Option<&'a JsValue> {
    let mut end = path.len();
    loop {
        let found = object
            .get(&path[..end])
            .filter(|value| !matches!(value, JsValue::Null));
        if let Some(value) = found {
            if end == path.len() {
                return Some(value);
            }
            let child = match value {
                JsValue::Object(child) => Some(child),
                JsValue::Array(items) => items.iter().find_map(JsValue::as_object),
                _ => None,
            };
            let deeper = child.and_then(|child| resolve(child, &path[end + 1..]));
            if deeper.is_some() {
                return deeper;
            }
        }
        end = path[..end].rfind('.')?;
    }
}

fn text(object: &JsObject, path: &str) -> String {
    value_as_string(resolve(object, path))
}

fn texts(object: &JsObject, path: &str) -> Vec<String> {
    let is_scalar = |value: &&JsValue| {
        !matches!(
            value,
            JsValue::Null | JsValue::Object(_) | JsValue::Array(_)
        )
    };
    match resolve(object, path) {
        Some(JsValue::Array(items)) => items.iter().filter(is_scalar).map(js_to_string).collect(),
        Some(value) => Some(value)
            .filter(is_scalar)
            .map(js_to_string)
            .into_iter()
            .collect(),
        None => Vec::new(),
    }
}

fn number(object: &JsObject, path: &str) -> Option<f64> {
    let text = text(object, path);
    (!js_trim(&text).is_empty())
        .then(|| js_string_to_number(&text))
        .filter(|number| number.is_finite())
}

fn objects<'a>(object: &'a JsObject, path: &str) -> Vec<&'a JsObject> {
    match resolve(object, path) {
        Some(JsValue::Array(items)) => items.iter().filter_map(JsValue::as_object).collect(),
        Some(JsValue::Object(one)) => vec![one],
        _ => Vec::new(),
    }
}

/// The ids of the tactics and techniques a rule's `threat` names, a sub-technique beside its
/// technique.
fn mitre(alert: &JsObject) -> (Vec<String>, Vec<String>) {
    let mut threats = objects(alert, "kibana.alert.rule.threat");
    if threats.is_empty() {
        threats = objects(alert, "kibana.alert.rule.parameters.threat");
    }
    let (mut tactics, mut techniques) = (Vec::new(), Vec::new());
    for threat in threats {
        tactics.push(text(threat, "tactic.id"));
        for technique in objects(threat, "technique") {
            techniques.push(text(technique, "id"));
            for part in objects(technique, "subtechnique") {
                techniques.push(text(part, "id"));
            }
        }
    }
    (build_observables(&tactics), build_observables(&techniques))
}

/// The alert of a search's hit, or the record itself.
fn alert_of(raw: &JsObject) -> (&JsObject, bool) {
    match raw.get("_source") {
        Some(JsValue::Object(alert)) => (alert, true),
        _ => (raw, false),
    }
}

/// Whether a record is an alert: it has a rule's fields, or calls itself a signal.
pub fn is_recognized(raw: &JsObject) -> bool {
    let (alert, _) = alert_of(raw);
    let has = |path: &str| !text(alert, path).is_empty();

    has("kibana.alert.rule.uuid")
        || has("kibana.alert.uuid")
        || has("kibana.alert.rule.name")
        || text(alert, "event.kind").to_lowercase() == "signal"
}

/// An alert as a security event. Its time is that of the event its rule matched: the connector
/// pages by when the rule ran, which is another field.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let (alert, is_hit) = alert_of(raw);
    let said = |path: &str| text(alert, path);
    let time_at = |path: &str| parse_event_time(resolve(alert, path));
    let id = if is_hit {
        text(raw, "_id")
    } else {
        String::new()
    };
    let index = text(raw, "_index");
    let severity = OcsfSeverity::from_text(&said("kibana.alert.severity"))
        .or_else(|| number(alert, "kibana.alert.risk_score").map(severity_of_risk))
        .unwrap_or(OcsfSeverity::Unknown);
    let happened = time_at("kibana.alert.original_time")
        .or_else(|| time_at("kibana.alert.start"))
        .or_else(|| time_at("@timestamp"));
    let (time, stored_time_range) = source_time_or_now(happened, false);
    let rule_name = said("kibana.alert.rule.name");
    let (mitre_tactics, mitre_techniques) = mitre(alert);
    let (host, host_ips) = (said("host.name"), texts(alert, "host.ip"));
    let (user, target_user) = (said("user.name"), said("user.target.name"));
    let (source_ip, target_ip) = (said("source.ip"), said("destination.ip"));
    let target_host = said("destination.domain");
    let process_name = first_said([said("process.name"), said("process.executable")]);
    let process = build_process_fields(
        Some(&ProcessReading {
            name: said("process.name"),
            path: said("process.executable"),
            command_line: said("process.command_line"),
        }),
        Some(&ProcessReading {
            name: said("process.parent.name"),
            path: said("process.parent.executable"),
            command_line: said("process.parent.command_line"),
        }),
    );
    let mut named = vec![user.clone(), target_user.clone()];
    named.extend(texts(alert, "related.user"));
    named.push(host.clone());
    named.extend(texts(alert, "related.hosts"));
    named.extend(host_ips.iter().cloned());
    named.extend([source_ip.clone(), target_ip.clone()]);
    named.extend(texts(alert, "related.ip"));
    named.extend([
        target_host.clone(),
        said("dns.question.name"),
        said("url.domain"),
        process_name.clone(),
        said("file.hash.sha256"),
        said("file.hash.sha1"),
        said("file.hash.md5"),
    ]);
    named.extend(texts(alert, "related.hash"));
    let mut attributes = payload_attributes(alert);
    for (key, value) in [("_index", &index), ("_id", &id)] {
        if !value.is_empty() {
            attributes.insert(key.to_owned(), Value::String(value.clone()));
        }
    }
    let port = number(alert, "destination.port").unwrap_or(0.0);

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match first_said([id, said("kibana.alert.uuid")]) {
            id if id.is_empty() => content_hash_event_uid(raw),
            id => id,
        },
        activity_name: "Create".to_owned(),
        status_name: said("kibana.alert.workflow_status"),
        message: first_said([
            said("kibana.alert.reason"),
            rule_name.clone(),
            said("kibana.alert.rule.description"),
            "Elastic Security alert".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: first_said([
            said("kibana.alert.rule.uuid"),
            said("kibana.alert.rule.rule_id"),
        ]),
        rule_name,
        mitre_tactics,
        mitre_techniques,
        principal_user: user,
        principal_host: host,
        principal_ip: first_said([source_ip, host_ips.into_iter().next().unwrap_or_default()]),
        principal_process: process_name,
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_port: port.clamp(0.0, f64::from(i32::MAX)) as i32,
        target_resource: said("file.path"),
        observables: build_observables(&named),
        attributes,
        ..event_of(DETECTION_FINDING, severity)
    }
}
