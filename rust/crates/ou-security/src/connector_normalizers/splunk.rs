//! A Splunk Enterprise Security notable event - one `result` of an export of `index=notable` - as
//! an OCSF Detection Finding (`SplunkNormalizer.ts`,
//! <https://dev.splunk.com/enterprise/docs/devtools/enterprisesecurity/notableeventsplunkes/usingnotableeventsinsearch>).
//!
//! Splunk's keys are flat and may hold dots themselves (`annotations.mitre_attack` is one field),
//! and a field with several values is a list: fields are read by their exact key.

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, source_time_or_now, ProcessReading,
};
use crate::log_parsers::js::{js_string_to_number, js_trim};
use crate::log_parsers::json::{js_to_string, JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::mitre::find_mitre_tactic_id_by_name;
use crate::normalized_event::NormalizedEvent;
use std::net::IpAddr;

/// Who makes the record.
pub const VENDOR_NAME: &str = "Splunk";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Splunk Enterprise Security";

const MAX_OBSERVABLES: usize = 200;

fn is_scalar(value: &&JsValue) -> bool {
    !matches!(
        value,
        JsValue::Null | JsValue::Object(_) | JsValue::Array(_)
    )
}

fn trimmed(value: &JsValue) -> String {
    js_trim(&js_to_string(value)).to_owned()
}

/// A field, trimmed: the first value of one with several.
fn field(row: &JsObject, key: &str) -> String {
    match row.get(key) {
        Some(JsValue::Array(values)) => values.iter().find(is_scalar).map(trimmed),
        Some(value) if is_scalar(&value) => Some(trimmed(value)),
        _ => None,
    }
    .unwrap_or_default()
}

/// The first of `keys` that says something.
fn first_field<const N: usize>(row: &JsObject, keys: [&str; N]) -> String {
    first_said(keys.map(|key| field(row, key)))
}

/// Each value of a field: an annotation comes as a list or as one text joined by commas, by the
/// search.
fn values(row: &JsObject, key: &str) -> Vec<String> {
    let values: Vec<String> = match row.get(key) {
        Some(JsValue::Array(values)) => values.iter().filter(is_scalar).map(trimmed).collect(),
        Some(value) if is_scalar(&value) => js_to_string(value)
            .split(',')
            .map(|value| js_trim(value).to_owned())
            .collect(),
        _ => Vec::new(),
    };
    values
        .into_iter()
        .filter(|value| !value.is_empty())
        .collect()
}

fn is_digits(text: &str, count: usize) -> bool {
    text.len() == count && text.bytes().all(|b| b.is_ascii_digit())
}

/// `T1078`, or `T1078.004`.
fn is_technique_id(text: &str) -> bool {
    let Some(id) = text.strip_prefix('T') else {
        return false;
    };
    match id.split_once('.') {
        Some((technique, part)) => is_digits(technique, 4) && is_digits(part, 3),
        None => is_digits(id, 4),
    }
}

fn each_once<T: Into<String>>(ids: impl Iterator<Item = T>) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for id in ids {
        let id = id.into();
        if !kept.contains(&id) {
            kept.push(id);
        }
    }
    kept
}

fn techniques(row: &JsObject) -> Vec<String> {
    let keys = [
        "annotations.mitre_attack",
        "annotations.mitre_attack.mitre_technique_id",
        "mitre_technique_id",
        "mitre_technique",
    ];
    each_once(
        keys.iter()
            .flat_map(|key| values(row, key))
            .map(|id| id.to_uppercase())
            .filter(|id| is_technique_id(id)),
    )
}

fn tactics(row: &JsObject) -> Vec<String> {
    let keys = [
        "annotations.mitre_attack.mitre_tactic_id",
        "annotations.mitre_attack.mitre_tactic",
        "mitre_tactic_id",
        "mitre_tactic",
        // The list of techniques may have tactics in it too.
        "annotations.mitre_attack",
    ];
    each_once(
        keys.iter()
            .flat_map(|key| values(row, key))
            .filter_map(|tactic| {
                let id = tactic.to_uppercase();
                let is_id = id.strip_prefix("TA").is_some_and(|id| is_digits(id, 4));
                if is_id {
                    Some(id)
                } else {
                    find_mitre_tactic_id_by_name(&tactic).map(str::to_owned)
                }
            }),
    )
}

/// The address and the host at one end. `src` and `dest` are "the host, IP or name"; the fields
/// that say which come first.
fn endpoint(row: &JsObject, either: &str, ip: &str, hosts: [&str; 2]) -> (String, String) {
    let (mut ip, mut host) = (field(row, ip), first_field(row, hosts));
    let either = field(row, either);
    if either.parse::<IpAddr>().is_ok() {
        if ip.is_empty() {
            ip = either;
        }
    } else if host.is_empty() {
        host = either;
    }
    (ip, host)
}

/// The review statuses Splunk ships, for an export that has the number and not the label its
/// `notable` macro adds.
fn status(row: &JsObject) -> String {
    let label = first_field(row, ["status_label", "status_description"]);
    if !label.is_empty() {
        return label;
    }
    let status = field(row, "status");
    match status.as_str() {
        "0" => "Unassigned",
        "1" => "New",
        "2" => "In Progress",
        "3" => "Pending",
        "4" => "Resolved",
        "5" => "Closed",
        other => other,
    }
    .to_owned()
}

/// The notable's own id, which its macro or its search gives; else its place in Splunk's index,
/// which is the same each time it is read; else a hash of it.
fn event_uid(row: &JsObject) -> String {
    let id = field(row, "event_id");
    if !id.is_empty() {
        return id;
    }
    let (bucket, offset) = (field(row, "_bkt"), field(row, "_cd"));
    if bucket.is_empty() || offset.is_empty() {
        content_hash_event_uid(row)
    } else {
        format!("splunk:{bucket}:{offset}")
    }
}

/// Whether a row is an event of Splunk's: it has its time, or names its search.
pub fn is_recognized(row: &JsObject) -> bool {
    ["_time", "event_id", "rule_name", "search_name"]
        .iter()
        .any(|key| !field(row, key).is_empty())
}

/// A notable as a security event. Its time is when its search made it, not when what it matched
/// happened.
pub fn normalize(row: &JsObject) -> NormalizedEvent {
    let said = |key: &str| field(row, key);
    // Urgency is what Incident Review shows: the search's severity, and whose asset it is.
    let severity = OcsfSeverity::from_text(&said("urgency"))
        .or_else(|| OcsfSeverity::from_text(&said("severity")))
        .unwrap_or(OcsfSeverity::Unknown);
    let (time, stored_time_range) = source_time_or_now(parse_event_time(row.get("_time")), false);
    let rule_name = first_field(row, ["rule_name", "search_name", "source"]);
    let (principal_ip, principal_host) =
        endpoint(row, "src", "src_ip", ["src_host", "src_nt_host"]);
    let (target_ip, target_host) = endpoint(row, "dest", "dest_ip", ["dest_host", "dest_nt_host"]);
    let principal_user = first_field(row, ["user", "src_user"]);
    let target_user = said("dest_user");
    let port = js_string_to_number(&said("dest_port"));
    let process = build_process_fields(
        Some(&ProcessReading {
            name: first_field(row, ["process_name", "process_exec"]),
            path: said("process_path"),
            command_line: said("process"),
        }),
        Some(&ProcessReading {
            name: first_field(row, ["parent_process_name", "parent_process_exec"]),
            path: said("parent_process_path"),
            command_line: said("parent_process"),
        }),
    );
    let mut named = vec![
        principal_user.clone(),
        said("src_user"),
        target_user.clone(),
        principal_host.clone(),
        target_host.clone(),
        principal_ip.clone(),
        target_ip.clone(),
    ];
    let others = [
        "dvc",
        "host",
        "file_hash",
        "file_name",
        "url",
        "domain",
        "query",
        "risk_object",
    ];
    named.extend(others.map(said));
    let mut observables = build_observables(&named);
    observables.truncate(MAX_OBSERVABLES);

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: event_uid(row),
        activity_name: "Create".to_owned(),
        status_name: status(row),
        message: first_said([
            first_field(row, ["rule_title", "rule_description"]),
            rule_name.clone(),
            "Splunk Enterprise Security notable event".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        // A correlation search is known by its name.
        rule_id: first_field(row, ["search_name", "source", "rule_name"]),
        rule_name,
        mitre_tactics: tactics(row),
        mitre_techniques: techniques(row),
        principal_user,
        principal_host,
        principal_ip,
        principal_process: first_field(row, ["process", "process_name", "parent_process"]),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip,
        target_port: if port > 0.0 && port <= f64::from(i32::MAX) {
            port as i32
        } else {
            0
        },
        target_resource: first_field(row, ["file_path", "url", "risk_object"]),
        observables,
        attributes: payload_attributes(row),
        ..event_of(DETECTION_FINDING, severity)
    }
}
