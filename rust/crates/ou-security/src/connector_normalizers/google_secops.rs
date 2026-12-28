//! A Google SecOps detection or alert - a Chronicle `Collection` - as an OCSF Detection Finding
//! (`GoogleSecOpsAlertNormalizer.ts`,
//! <https://cloud.google.com/chronicle/docs/reference/rest/v1alpha/Collection>).
//!
//! A rule's detection has the rule in `detection` and the events it matched in
//! `collectionElements`: reading those is what joins it to the hosts and users it fired on. The
//! other kinds of collection have no rule, and still an id, a time and tags. Google's answers are
//! `camelCase`, and what a playbook forwards may be `snake_case`.

use super::{event_of, first_said, udm, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, parse_event_time, payload_attributes, read_string,
    read_value, source_time_or_now, value_as_number, value_as_string,
};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Google";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Google SecOps";

/// The matched events read of one: enough to know whom it is about, where there can be hundreds.
const MAX_SAMPLE_EVENTS: usize = 25;

/// The kinds of collection Google documents.
const KINDS: [&str; 6] = [
    "RULE_DETECTION",
    "GCTI_FINDING",
    "TELEMETRY_ALERT",
    "UPPERCASE_ALERT",
    "MACHINE_INTELLIGENCE_ALERT",
    "SOAR_ALERT",
];

/// A value spelled `camelCase`, or `snake_case`.
pub fn either<'a>(record: &'a JsObject, camel: &str, snake: &str) -> Option<&'a JsValue> {
    read_value(record, camel).or_else(|| read_value(record, snake))
}

fn text(record: &JsObject, camel: &str, snake: &str) -> String {
    first_said([read_string(record, camel), read_string(record, snake)])
}

/// The rule a detection is of.
pub fn detection_of(record: &JsObject) -> Option<&JsObject> {
    match read_value(record, "detection")? {
        JsValue::Array(detections) => detections.first()?.as_object(),
        JsValue::Object(detection) => Some(detection),
        _ => None,
    }
}

fn sample_events(record: &JsObject) -> Vec<&JsObject> {
    let Some(JsValue::Array(elements)) =
        either(record, "collectionElements", "collection_elements")
    else {
        return Vec::new();
    };
    elements
        .iter()
        .filter_map(JsValue::as_object)
        .filter_map(|element| match read_value(element, "references") {
            Some(JsValue::Array(references)) => Some(references),
            _ => None,
        })
        .flatten()
        .filter_map(|reference| read_value(reference.as_object()?, "event")?.as_object())
        .take(MAX_SAMPLE_EVENTS)
        .collect()
}

/// Each value under `key` of one of Google's lists of `{ key, value }`, or of a plain object. A
/// rule's author names its keys, so their case is nothing.
fn keyed<'a>(list: Option<&'a JsValue>, key: &str) -> Vec<&'a JsValue> {
    let is_key = |name: &str| js_trim(name).eq_ignore_ascii_case(key);
    match list {
        Some(JsValue::Array(entries)) => entries
            .iter()
            .filter_map(JsValue::as_object)
            .filter(|entry| {
                entry
                    .get("key")
                    .and_then(JsValue::as_str)
                    .is_some_and(is_key)
            })
            .filter_map(|entry| entry.get("value"))
            .collect(),
        Some(JsValue::Object(object)) => object
            .iter()
            .filter(|(name, _)| is_key(name))
            .map(|(_, value)| value)
            .collect(),
        _ => Vec::new(),
    }
}

/// A severity when `said` names one: "Unknown" is no grade, and does not stop the search for one.
fn graded(said: &str) -> Option<OcsfSeverity> {
    OcsfSeverity::from_text(said).filter(|severity| *severity != OcsfSeverity::Unknown)
}

/// Google's own bands of a rule's `$risk_score`
/// (<https://cloud.google.com/chronicle/docs/yara-l/outcome-syntax>).
fn graded_by_risk(score: f64) -> Option<OcsfSeverity> {
    Some(match score {
        s if s >= 90.0 => OcsfSeverity::Critical,
        s if s >= 80.0 => OcsfSeverity::High,
        s if s >= 50.0 => OcsfSeverity::Medium,
        s if s >= 20.0 => OcsfSeverity::Low,
        s if s > 0.0 => OcsfSeverity::Informational,
        _ => return None,
    })
}

/// Where a severity is depends on who wrote the rule: Google grades its own in the detection, a
/// SOAR alert says its own, a custom rule's is in its labels, and one without may score its
/// detections. The bare `riskScore` is not read: Google fills it in for a rule that set none.
fn severity_of(record: &JsObject) -> OcsfSeverity {
    let detection = detection_of(record);
    let of_rule = |camel: &str, snake: &str| detection.and_then(|rule| either(rule, camel, snake));
    let of_detection = detection.map(|rule| read_string(rule, "severity"));
    graded(of_detection.as_deref().unwrap_or(""))
        .or_else(|| graded(&read_string(record, "severity")))
        .or_else(|| {
            keyed(of_rule("ruleLabels", "rule_labels"), "severity")
                .into_iter()
                .filter(|value| matches!(value, JsValue::String(_) | JsValue::Number(_)))
                .find_map(|value| graded(&value_as_string(Some(value))))
        })
        .or_else(|| {
            keyed(of_rule("outcomes", "outcomes"), "risk_score")
                .into_iter()
                .find_map(|value| graded_by_risk(value_as_number(Some(value))?))
        })
        .unwrap_or(OcsfSeverity::Unknown)
}

/// What to call a collection that names no rule: the rule or the system a SOAR alert came from,
/// the tags Google set on it, or its kind.
fn label_of(record: &JsObject) -> String {
    let soar = |camel: &str, snake: &str| {
        text(
            record,
            &format!("soarAlertMetadata.{camel}"),
            &format!("soar_alert_metadata.{snake}"),
        )
    };
    let rule = soar("sourceRule", "source_rule");
    if !rule.is_empty() {
        return rule;
    }
    let system: Vec<String> = [
        soar("vendor", "vendor"),
        soar("product", "product"),
        soar("sourceSystem", "source_system"),
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    if !system.is_empty() {
        return format!("{} alert", system.join(" "));
    }
    if let Some(JsValue::Array(tags)) = read_value(record, "tags") {
        let tags: Vec<&str> = tags
            .iter()
            .filter_map(JsValue::as_str)
            .filter(|tag| !js_trim(tag).is_empty())
            .collect();
        if !tags.is_empty() {
            return tags.join(", ");
        }
    }
    let kind = kind_of(record);
    if kind.is_empty() || kind.contains("RULE_DETECTION") {
        String::new()
    } else {
        format!("Google SecOps {}", kind.to_lowercase().replace('_', " "))
    }
}

fn kind_of(record: &JsObject) -> String {
    read_string(record, "type").to_uppercase()
}

/// Whether JavaScript takes `value` for true: anything but nothing, `false`, zero and no text.
fn is_truthy(value: Option<&JsValue>) -> bool {
    match value {
        None | Some(JsValue::Null | JsValue::Bool(false)) => false,
        Some(JsValue::Number(number)) => *number != 0.0 && !number.is_nan(),
        Some(JsValue::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// Whether a record is a detection or an alert of Google SecOps': it has what only a rule's
/// detection has, with or without an id, as what a webhook sends has always been told; or an id
/// and one of the other kinds, so that an object that merely has a `type` is not taken for one.
pub fn is_recognized(record: &JsObject) -> bool {
    let kind = kind_of(record);
    let has_id = matches!(
        read_value(record, "id"),
        Some(JsValue::String(id)) if !js_trim(id).is_empty()
    );

    detection_of(record).is_some()
        || kind.contains("RULE_DETECTION")
        || is_truthy(read_value(record, "collectionElements"))
        || is_truthy(read_value(record, "collection_elements"))
        || (has_id && KINDS.contains(&kind.as_str()))
}

/// A detection as a security event: who and what it is about is of the first event it matched,
/// and its observables are of all that are read.
pub fn normalize(record: &JsObject) -> NormalizedEvent {
    let rule = detection_of(record);
    let of_rule = |camel: &str, snake: &str| {
        rule.map(|rule| text(rule, camel, snake))
            .unwrap_or_default()
    };
    let happened = either(record, "detectionTime", "detection_time")
        .or_else(|| either(record, "createdTime", "created_time"));
    let (time, stored_time_range) = source_time_or_now(parse_event_time(happened), false);
    let samples: Vec<NormalizedEvent> = sample_events(record)
        .into_iter()
        .map(udm::normalize)
        .collect();
    let observables: Vec<String> = samples
        .iter()
        .flat_map(|sample| sample.observables.clone())
        .collect();
    let about = samples.into_iter().next().unwrap_or_default();
    let rule_name = of_rule("ruleName", "rule_name");

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match read_string(record, "id") {
            id if id.is_empty() => content_hash_event_uid(record),
            id => id,
        },
        activity_name: "Create".to_owned(),
        status_name: text(record, "detection.alertState", "detection.alert_state"),
        message: first_said([
            rule_name.clone(),
            of_rule("description", "description"),
            label_of(record),
            "Google SecOps detection".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: first_said([
            of_rule("ruleId", "rule_id"),
            of_rule("ruleVersionId", "rule_version_id"),
        ]),
        rule_name,
        mitre_tactics: about.mitre_tactics,
        mitre_techniques: about.mitre_techniques,
        principal_user: about.principal_user,
        principal_host: about.principal_host,
        principal_ip: about.principal_ip,
        principal_process: about.principal_process,
        process_name: about.process_name,
        process_path: about.process_path,
        process_command_line: about.process_command_line,
        parent_process_name: about.parent_process_name,
        parent_process_path: about.parent_process_path,
        parent_process_command_line: about.parent_process_command_line,
        target_user: about.target_user,
        target_host: about.target_host,
        target_ip: about.target_ip,
        target_port: about.target_port,
        target_resource: about.target_resource,
        observables: build_observables(&observables),
        attributes: payload_attributes(record),
        ..event_of(DETECTION_FINDING, severity_of(record))
    }
}
