//! A CrowdStrike Falcon alert (a resource of `POST /alerts/entities/alerts/v2`) as an OCSF
//! Detection Finding (`CrowdStrikeFalconNormalizer.ts`).

use super::{event_of, first_said, DETECTION_FINDING};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, read_number, read_string, read_value, source_time_or_now, ProcessReading,
};
use crate::log_parsers::json::JsObject;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// Who makes the record.
pub const VENDOR_NAME: &str = "CrowdStrike";
/// The product its events are stored under.
pub const PRODUCT_NAME: &str = "Falcon";

/// Falcon's severity is 0 to 100, its name made of it in bands of 20. The name is what counts;
/// the bands are for an alert that gives the number alone.
fn severity_of_number(severity: f64) -> OcsfSeverity {
    match severity {
        s if s < 20.0 => OcsfSeverity::Informational,
        s if s < 40.0 => OcsfSeverity::Low,
        s if s < 60.0 => OcsfSeverity::Medium,
        s if s < 80.0 => OcsfSeverity::High,
        _ => OcsfSeverity::Critical,
    }
}

/// Whether a record is an alert: it has the Alerts API's key, or - an older shape - an id and at
/// least one thing only an alert has.
pub fn is_recognized(raw: &JsObject) -> bool {
    let has = |path: &str| !read_string(raw, path).is_empty();

    has("composite_id")
        || (has("id")
            && ["created_timestamp", "severity_name", "tactic", "pattern_id"]
                .iter()
                .any(|path| has(path)))
}

/// An alert as a security event. Its time is when Falcon created it, which is what a poll goes
/// by: the activity it is about can be hours older, and is kept among its attributes.
pub fn normalize(raw: &JsObject) -> NormalizedEvent {
    let text = |path: &str| read_string(raw, path);
    let time_at = |path: &str| parse_event_time(read_value(raw, path));
    let severity = OcsfSeverity::from_text(&text("severity_name"))
        .or_else(|| read_number(raw, "severity").map(severity_of_number))
        .unwrap_or(OcsfSeverity::Unknown);
    let own_time = time_at("created_timestamp").or_else(|| time_at("timestamp"));
    // It moves each time the alert changes, so it says nothing of when a copy was stored.
    let moves = own_time.is_none();
    let (time, stored_time_range) =
        source_time_or_now(own_time.or_else(|| time_at("updated_timestamp")), moves);
    let rule_name = first_said([text("display_name"), text("name")]);
    let hostname = text("device.hostname");
    let local_ip = text("device.local_ip");
    let user_name = text("user_name");
    let filename = text("filename");
    let command_line = text("cmdline");
    let process = build_process_fields(
        Some(&ProcessReading {
            name: filename.clone(),
            path: text("filepath"),
            command_line: command_line.clone(),
        }),
        Some(&ProcessReading {
            name: text("parent_details.filename"),
            path: text("parent_details.filepath"),
            command_line: text("parent_details.cmdline"),
        }),
    );
    let one = |value: String| {
        if value.is_empty() {
            Vec::new()
        } else {
            vec![value]
        }
    };

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match first_said([text("composite_id"), text("id")]) {
            id if id.is_empty() => content_hash_event_uid(raw),
            id => id,
        },
        activity_name: "Create".to_owned(),
        status_name: text("status"),
        message: first_said([
            text("description"),
            rule_name.clone(),
            "CrowdStrike Falcon alert".to_owned(),
        ]),
        vendor_name: VENDOR_NAME.to_owned(),
        product_name: PRODUCT_NAME.to_owned(),
        rule_id: text("pattern_id"),
        rule_name,
        mitre_tactics: one(text("tactic_id")),
        mitre_techniques: one(text("technique_id")),
        observables: build_observables(&[
            hostname.clone(),
            local_ip.clone(),
            text("device.external_ip"),
            user_name.clone(),
            text("sha256"),
        ]),
        principal_user: user_name,
        principal_host: hostname,
        principal_ip: local_ip,
        principal_process: first_said([filename, command_line]),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        attributes: payload_attributes(raw),
        ..event_of(DETECTION_FINDING, severity)
    }
}
