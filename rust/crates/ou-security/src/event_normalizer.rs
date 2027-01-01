//! What is sent to the security event ingest, as the events OneUptime keeps
//! (`SecurityEventNormalizer.ts`, `SecurityEventsIngestService.extractEventsFromBody`): the events
//! a body holds, the format each is written in, and what its format's normalizer reads of it.
//!
//! A line a device writes in CEF or LEEF is an event here too, sent bare or as the text of an
//! object. Node read none of its fields.

use crate::connector_normalizers::{
    crowdsec, first_said, generic, google_secops, neuvector, ocsf, udm,
};
use crate::log_parsers::format::SecurityLogFormat;
use crate::log_parsers::helpers::{build_observables, value_as_string};
use crate::log_parsers::js::js_trim;
use crate::log_parsers::json::{parse, JsObject, JsValue};
use crate::log_parsers::log_line::read_port;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::log_parsers::security_device::{
    read_device_severity, read_device_time, read_field, record_of, DeviceRecord,
};
use crate::normalized_event::{NormalizedEvent, StoredTimeRange};
use serde::de::IgnoredAny;
use serde_json::Value;

/// The formats a security event may be sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityEventFormat {
    /// Open Cybersecurity Schema Framework JSON.
    Ocsf,
    /// Google SecOps / Chronicle UDM JSON.
    Udm,
    /// A Google SecOps detection or alert: a rule's detection, as a SOAR playbook's webhook or
    /// `legacyStreamDetectionAlerts` sends it (`SecurityEventFormat.GoogleSecOpsAlert`).
    GoogleSecOpsAlert,
    /// ArcSight Common Event Format (`CEF:0|...`).
    Cef,
    /// IBM QRadar Log Event Extended Format (`LEEF:1.0|...` / `LEEF:2.0|...`).
    Leef,
    /// A CrowdSec alert.
    CrowdSec,
    /// A NeuVector event.
    NeuVector,
    /// Any other JSON.
    Generic,
}

impl SecurityEventFormat {
    /// The format a sender names, in any case (`parseFormat`).
    pub fn parse(raw: &str) -> Option<Self> {
        match js_trim(raw).to_ascii_lowercase().as_str() {
            "ocsf" => Some(Self::Ocsf),
            "udm" | "chronicle" | "google-secops" => Some(Self::Udm),
            "google-secops-alert" | "secops-alert" | "detection" => Some(Self::GoogleSecOpsAlert),
            "cef" => Some(Self::Cef),
            "leef" => Some(Self::Leef),
            "crowdsec" | "crowdsec-alert" => Some(Self::CrowdSec),
            "neuvector" | "neuvector-webhook" => Some(Self::NeuVector),
            "generic" => Some(Self::Generic),
            _ => None,
        }
    }
}

/// What the body of a request holds.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SentEvents {
    /// The format the body names itself, at its top; empty when it names none.
    pub format: String,
    /// Its events, as they were sent.
    pub events: Vec<JsObject>,
}

impl SentEvents {
    /// Reads a body: one event, a list of them, or a list under `events`, `entries` or `logs`; or
    /// a device's lines. `None` for one that is neither JSON nor such lines. `count` is given each
    /// text of such lines before they become events, and may refuse it.
    pub fn read<E>(
        body: &str,
        mut count: impl FnMut(&str) -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        // JSON that breaks off is none. Nobody counted its values, so they are not read until there.
        let is_json = serde_json::from_str::<IgnoredAny>(body).is_ok();
        let Some(body) = is_json.then(|| parse(body)).flatten() else {
            let events = events_of_lines(body, &mut count)?;
            return Ok((!events.is_empty()).then(|| Self {
                events,
                ..Self::default()
            }));
        };
        let format = value_as_string(body.as_object().and_then(|object| object.get("format")));
        let events = events_of(body, &mut count)?;
        Ok(Some(Self { format, events }))
    }
}

fn events_of<E>(
    body: JsValue,
    count: &mut impl FnMut(&str) -> Result<(), E>,
) -> Result<Vec<JsObject>, E> {
    let mut events = Vec::new();
    match body {
        JsValue::Array(items) => {
            for item in items {
                match item {
                    JsValue::Object(event) => events.push(event),
                    JsValue::String(text) => events.extend(events_of_lines(&text, count)?),
                    _ => {}
                }
            }
        }
        JsValue::Object(mut object) => {
            let list = ["events", "entries", "logs"]
                .into_iter()
                .find(|key| matches!(object.get(key), Some(JsValue::Array(_))));
            match list.and_then(|key| object.take(key)) {
                Some(list) => return events_of(list, count),
                None if object.is_empty() => {}
                None => events.push(object),
            }
        }
        JsValue::String(text) => return events_of_lines(&text, count),
        _ => {}
    }
    Ok(events)
}

/// The events of a device's lines, one each; none of a text that does not start with one.
fn events_of_lines<E>(
    text: &str,
    count: &mut impl FnMut(&str) -> Result<(), E>,
) -> Result<Vec<JsObject>, E> {
    let mut lines = text.lines().map(js_trim).filter(|line| !line.is_empty());
    let Some(first) = lines.next().filter(|line| record_of(line).is_some()) else {
        return Ok(Vec::new());
    };
    count(text)?;
    let events = std::iter::once(first).chain(lines).map(|line| {
        let mut event = JsObject::new();
        event.insert("message".to_owned(), JsValue::String(line.to_owned()));
        event
    });
    Ok(events.collect())
}

/// The device's line an event carries as its text.
fn device_record(event: &JsObject) -> Option<DeviceRecord> {
    ["raw", "message"]
        .iter()
        .find_map(|name| record_of(event.get(name)?.as_str()?))
}

/// The format an event is written in, by its marks (`detectFormat`).
pub fn detect_format(event: &JsObject) -> SecurityEventFormat {
    if ocsf::is_event(event) {
        return SecurityEventFormat::Ocsf;
    }
    if udm::is_event(event) {
        return SecurityEventFormat::Udm;
    }
    if google_secops::is_recognized(event) {
        return SecurityEventFormat::GoogleSecOpsAlert;
    }
    if crowdsec::is_crowdsec_alert(event) {
        return SecurityEventFormat::CrowdSec;
    }
    if neuvector::is_neuvector_event(event) {
        return SecurityEventFormat::NeuVector;
    }
    match device_record(event).map(|record| record.format) {
        Some(SecurityLogFormat::Leef) => SecurityEventFormat::Leef,
        Some(_) => SecurityEventFormat::Cef,
        None => SecurityEventFormat::Generic,
    }
}

/// The event as OneUptime keeps it, read in the format its sender `named`, or in its own
/// (`SecurityEventNormalizer.normalize`). One that is not what it is named is read as any JSON is,
/// so nothing a sender mislabels is lost. `None` for an object that says nothing.
pub fn normalize(event: &JsObject, named: Option<SecurityEventFormat>) -> Option<NormalizedEvent> {
    if event.is_empty() {
        return None;
    }
    let read = match named.unwrap_or_else(|| detect_format(event)) {
        SecurityEventFormat::Ocsf => Some(ocsf::normalize(event)),
        SecurityEventFormat::Udm => Some(udm::normalize(event)),
        SecurityEventFormat::GoogleSecOpsAlert => Some(google_secops::normalize(event)),
        SecurityEventFormat::CrowdSec => {
            crowdsec::is_crowdsec_alert(event).then(|| crowdsec::normalize(event))
        }
        SecurityEventFormat::NeuVector => neuvector::normalize(event),
        SecurityEventFormat::Cef | SecurityEventFormat::Leef => {
            device_record(event).map(|record| of_device(&record, event))
        }
        SecurityEventFormat::Generic => None,
    };
    let mut normalized = read.unwrap_or_else(|| generic::normalize(event));
    normalized.sanitize_null_bytes();
    Some(normalized)
}

/// What a device says in CEF or LEEF, and what was sent with its line where it does not say it.
fn of_device(record: &DeviceRecord, event: &JsObject) -> NormalizedEvent {
    let sent = generic::normalize(event);
    let field = |names: &[&str]| read_field(&record.fields, names);
    let (severity_id, severity_name) = match read_device_severity(&record.severity) {
        OcsfSeverity::Unknown => (sent.severity_id, sent.severity_name.clone()),
        severity => (severity.id(), severity.as_str().to_owned()),
    };
    let (time, stored_time_range) = match read_device_time(record) {
        Some(time) => (time, StoredTimeRange::Undefined),
        None => (sent.time, sent.stored_time_range.clone()),
    };
    let principal_user = first_said([field(&["suser", "usrName"]), sent.principal_user.clone()]);
    let principal_host = first_said([field(&["shost"]), sent.principal_host.clone()]);
    let principal_ip = first_said([field(&["src"]), sent.principal_ip.clone()]);
    let target_user = first_said([field(&["duser"]), sent.target_user.clone()]);
    let target_host = first_said([field(&["dhost"]), sent.target_host.clone()]);
    let target_ip = first_said([field(&["dst"]), sent.target_ip.clone()]);
    let mut attributes = sent.attributes.clone();
    for (key, value) in &record.fields {
        attributes.insert(key.clone(), Value::String(value.clone()));
    }

    NormalizedEvent {
        time,
        stored_time_range,
        class_name: record.format.product_name().to_owned(),
        severity_id,
        severity_name,
        message: first_said([field(&["msg"]), record.name.clone()]),
        vendor_name: record.vendor.clone(),
        product_name: record.product.clone(),
        rule_id: record.signature_id.clone(),
        rule_name: record.name.clone(),
        observables: build_observables(&[
            &principal_user,
            &target_user,
            &principal_host,
            &target_host,
            &principal_ip,
            &target_ip,
        ]),
        principal_user,
        principal_host,
        principal_ip,
        target_user,
        target_host,
        target_ip,
        target_port: read_port(&field(&["dpt", "dstPort"])),
        attributes,
        ..sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_replaces_null_bytes_in_user_and_attributes() -> Result<(), String> {
        let sent = SentEvents::read(
            r#"{"user":"ro\u0000ot","message":"failed\u0000login","extra":{"k\u0000":"v\u0000"}}"#,
            |_| Ok::<(), ()>(()),
        )
        .ok()
        .flatten()
        .and_then(|parsed| parsed.events.into_iter().next())
        .ok_or("expected parsed event")?;
        let event = normalize(&sent, None).ok_or("expected normalized event")?;
        assert_eq!(event.principal_user, "ro\u{FFFD}ot");
        assert_eq!(event.message, "failed\u{FFFD}login");
        assert!(!event.principal_user.contains('\0'));
        assert!(!event.message.contains('\0'));
        assert!(event
            .attributes
            .iter()
            .all(|(k, v)| !k.contains('\0') && !v.to_string().contains('\0')));
        Ok(())
    }
}
