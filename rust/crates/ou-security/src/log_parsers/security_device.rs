//! What security products send over syslog in CEF and LEEF (`SecurityDeviceLogParser.ts`).
//!
//! The line names its own maker in its header, and the event keeps it. A record becomes a
//! security event when it is a threat the product found (its name, category or signature
//! says so), something it blocked or detected (its action says so), a sign-in to it or
//! through it, or one it rated High or Very-High itself. An allowed connection or a routine
//! system message stays a log. Every word these rules read is in the line itself, which is
//! what lets the scan ask the database for these lines alone.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use super::cef::{find_cef_start, parse_cef, ParsedCef};
use super::format::SecurityLogFormat;
use super::helpers::parse_event_time;
use super::js::{js_lower, js_trim};
use super::json::JsValue;
use super::leef::{find_leef_start, parse_leef, ParsedLeef};
use super::log_line::{
    build_log_security_event, cut_text, pick_address, read_ip_address, read_ip_address_only,
    read_port, read_remote_ip_address, LogSecurityEventInput, SecurityLogLine,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// OCSF Authentication.
pub const DEVICE_AUTHENTICATION_CLASS_UID: i32 = 3002;
/// OCSF Detection Finding.
pub const DEVICE_DETECTION_FINDING_CLASS_UID: i32 = 2004;
/// OCSF Network Activity.
pub const DEVICE_NETWORK_ACTIVITY_CLASS_UID: i32 = 4001;
/// OCSF HTTP Activity.
pub const DEVICE_HTTP_ACTIVITY_CLASS_UID: i32 = 4002;

/// Words in a record's name, category, signature or message that say it is a sign-in.
pub const SIGN_IN_MARKERS: [&str; 11] = [
    "login",
    "logon",
    "log in",
    "log on",
    "logged in",
    "logged on",
    "sign-in",
    "sign in",
    "signin",
    "signed in",
    "authenticat",
];

/// Words in a record's name, category or signature that say it is a threat.
pub const THREAT_MARKERS: [&str; 30] = [
    "threat",
    "attack",
    "attempted",
    "malware",
    "virus",
    "trojan",
    "worm",
    "ransomware",
    "spyware",
    "botnet",
    "exploit",
    "intrusion",
    "ips signature",
    "vulnerab",
    "suspicious",
    "malicious",
    "phishing",
    "brute force",
    "brute-force",
    "bruteforce",
    "injection",
    "backdoor",
    "command and control",
    "infected",
    "quarantin",
    "compromise",
    "port scan",
    "portscan",
    "ddos",
    "detection",
];

/// An action that stopped something: a word of the action field.
pub const BLOCK_ACTIONS: [&str; 28] = [
    "block",
    "blocked",
    "deny",
    "denied",
    "drop",
    "dropped",
    "reject",
    "rejected",
    "reset",
    "prevent",
    "prevented",
    "quarantine",
    "quarantined",
    "clean",
    "cleaned",
    "terminate",
    "terminated",
    "sinkhole",
    "refuse",
    "refused",
    "disallow",
    "disallowed",
    "discard",
    "discarded",
    "isolate",
    "isolated",
    "delete",
    "deleted",
];

/// An action that let something through but raised it.
pub const DETECT_ACTIONS: [&str; 4] = ["alert", "alerted", "detect", "detected"];

const FAILURE_MARKERS: [&str; 9] = [
    "fail",
    "denied",
    "deny",
    "invalid",
    "reject",
    "wrong",
    "bad password",
    "locked",
    "unauthorized",
];

const SUCCESS_MARKERS: [&str; 5] = ["success", "succeeded", "allow", "accept", "permit"];

const HIGH_NUMERIC_SEVERITIES: [&str; 4] = ["7", "8", "9", "10"];
const HIGH_WORD_SEVERITIES: [&str; 3] = ["high", "very-high", "very high"];

const ALLOW_ACTIONS: [&str; 8] = [
    "allow",
    "allowed",
    "accept",
    "accepted",
    "permit",
    "permitted",
    "pass",
    "passed",
];

/// `SECURITY_DEVICE_PREFILTER_WORDS`: a line this parser keeps holds one of these, lowercase.
pub fn security_device_prefilter_words() -> Vec<String> {
    let mut words: Vec<String> = Vec::new();

    words.extend(SIGN_IN_MARKERS.iter().map(|w| (*w).to_owned()));
    words.extend(THREAT_MARKERS.iter().map(|w| (*w).to_owned()));
    words.extend(BLOCK_ACTIONS.iter().map(|w| (*w).to_owned()));
    words.extend(DETECT_ACTIONS.iter().map(|w| (*w).to_owned()));
    words.extend(HIGH_NUMERIC_SEVERITIES.iter().map(|s| format!("|{s}|")));
    words.extend(HIGH_WORD_SEVERITIES.iter().map(|s| format!("|{s}|")));
    words.extend(HIGH_NUMERIC_SEVERITIES.iter().map(|s| format!("sev={s}")));

    words
}

/// One record, CEF's or LEEF's, as the rules read it (`DeviceRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    /// CEF or LEEF.
    pub format: SecurityLogFormat,
    /// The attribute prefix the record's fields are kept under.
    pub prefix: &'static str,
    /// The vendor.
    pub vendor: String,
    /// The product.
    pub product: String,
    /// The product's version.
    pub product_version: String,
    /// CEF's device event class id, LEEF's event id.
    pub signature_id: String,
    /// CEF's name; LEEF's category, else its event id.
    pub name: String,
    /// The product's severity, as written.
    pub severity: String,
    /// The text that must be in the line for a high severity to count.
    pub severity_marker: String,
    /// The record's fields, in order.
    pub fields: Vec<(String, String)>,
    /// The header's own fields, kept as attributes.
    pub header: Vec<(&'static str, String)>,
}

/// `readField`: the first of `keys` with a value that is not blank, trimmed.
pub(crate) fn read_field(fields: &[(String, String)], keys: &[&str]) -> String {
    for key in keys {
        if let Some((_, value)) = fields.iter().find(|(name, _)| name == key) {
            let trimmed = js_trim(value);

            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }

    String::new()
}

fn raw_field<'a>(fields: &'a [(String, String)], key: &str) -> &'a str {
    fields
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
        .unwrap_or("")
}

fn read_address_field(
    fields: &[(String, String)],
    keys: &[&str],
    read: fn(&str) -> String,
) -> String {
    let values: Vec<String> = keys
        .iter()
        .map(|key| read(raw_field(fields, key)))
        .collect();

    pick_address(&values)
}

pub(crate) fn holds_any(lower_text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| lower_text.contains(word))
}

// The words of an action field ("reset-both"), split on anything that is not a letter.
fn action_words(action: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();

    for character in js_lower(action).chars() {
        if character.is_ascii_lowercase() {
            current.push(character);
            continue;
        }

        if !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
    }

    if !current.is_empty() {
        words.push(current);
    }

    words
}

pub(crate) fn has_action_word(action: &str, words: &[&str]) -> bool {
    action_words(action)
        .iter()
        .any(|word| words.contains(&word.as_str()))
}

fn from_cef(cef: ParsedCef) -> DeviceRecord {
    DeviceRecord {
        format: SecurityLogFormat::Cef,
        prefix: "cef",
        severity_marker: format!("|{}|", js_lower(&cef.severity)),
        header: vec![
            ("vendor", cef.device_vendor.clone()),
            ("product", cef.device_product.clone()),
            ("device_version", cef.device_version.clone()),
            ("event_class_id", cef.device_event_class_id.clone()),
            ("name", cef.name.clone()),
            ("severity", cef.severity.clone()),
        ],
        vendor: cef.device_vendor,
        product: cef.device_product,
        product_version: cef.device_version,
        signature_id: cef.device_event_class_id,
        name: cef.name,
        severity: cef.severity,
        fields: cef.extensions,
    }
}

fn from_leef(leef: ParsedLeef) -> DeviceRecord {
    let severity = js_trim(raw_field(&leef.attributes, "sev")).to_owned();
    let category = read_field(&leef.attributes, &["cat", "category"]);

    DeviceRecord {
        format: SecurityLogFormat::Leef,
        prefix: "leef",
        name: if category.is_empty() {
            leef.event_id.clone()
        } else {
            category
        },
        severity_marker: format!("sev={}", js_lower(&severity)),
        severity,
        header: vec![
            ("vendor", leef.vendor.clone()),
            ("product", leef.product.clone()),
            ("version", leef.product_version.clone()),
            ("event_id", leef.event_id.clone()),
        ],
        vendor: leef.vendor,
        product: leef.product,
        product_version: leef.product_version,
        signature_id: leef.event_id,
        fields: leef.attributes,
    }
}

/// `readDeviceSeverity`: the product's severity as OCSF's, 0-10 or CEF's words.
pub fn read_device_severity(severity: &str) -> OcsfSeverity {
    let value = js_lower(js_trim(severity));

    match value.as_str() {
        "very-high" | "very high" => return OcsfSeverity::Critical,
        "high" => return OcsfSeverity::High,
        "medium" => return OcsfSeverity::Medium,
        "low" => return OcsfSeverity::Low,
        _ => {}
    }

    if value.is_empty() || value.len() > 2 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return OcsfSeverity::Unknown;
    }

    match value.parse::<u32>().unwrap_or(99) {
        0 => OcsfSeverity::Informational,
        1..=3 => OcsfSeverity::Low,
        4..=6 => OcsfSeverity::Medium,
        7..=8 => OcsfSeverity::High,
        9..=10 => OcsfSeverity::Critical,
        _ => OcsfSeverity::Unknown,
    }
}

fn severity_rank(severity: OcsfSeverity) -> i32 {
    match severity {
        OcsfSeverity::Unknown | OcsfSeverity::Other => 0,
        OcsfSeverity::Informational => 1,
        OcsfSeverity::Low => 2,
        OcsfSeverity::Medium => 3,
        OcsfSeverity::High => 4,
        OcsfSeverity::Critical => 5,
        OcsfSeverity::Fatal => 6,
    }
}

/// The higher of two severities.
pub(crate) fn at_least(severity: OcsfSeverity, floor: OcsfSeverity) -> OcsfSeverity {
    if severity_rank(severity) >= severity_rank(floor) {
        severity
    } else {
        floor
    }
}

// `^\d{9,19}$`.
fn is_epoch_time(value: &str) -> bool {
    (9..=19).contains(&value.len()) && value.bytes().all(|byte| byte.is_ascii_digit())
}

// `^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}`.
fn is_iso_time_start(value: &str) -> bool {
    let bytes = value.as_bytes();
    let shape = b"dddd-dd-ddTdd:dd";

    bytes.len() >= shape.len()
        && shape
            .iter()
            .zip(bytes)
            .all(|(expected, byte)| match expected {
                b'd' => byte.is_ascii_digit(),
                other => other == byte,
            })
}

// When the record happened, as the device says: an epoch number or an ISO 8601 time.
pub(crate) fn read_device_time(record: &DeviceRecord) -> Option<DateTime<Utc>> {
    let value = if record.format == SecurityLogFormat::Cef {
        read_field(&record.fields, &["rt", "deviceReceiptTime", "end", "start"])
    } else {
        read_field(&record.fields, &["devTime"])
    };

    if value.is_empty() || (!is_epoch_time(&value) && !is_iso_time_start(&value)) {
        return None;
    }

    parse_event_time(Some(&JsValue::String(value)))
}

fn pretty_word(word: &str) -> String {
    let trimmed = js_trim(word);
    let mut characters = trimmed.chars();

    match characters.next() {
        None => String::new(),
        Some(first) => format!("{}{}", first.to_uppercase(), js_lower(characters.as_str())),
    }
}

/// `readActionStatus`: Blocked, Detected or Allowed as the product's word for it varies; any
/// other action as written.
pub fn read_action_status(action: &str) -> String {
    if has_action_word(action, &BLOCK_ACTIONS) {
        return "Blocked".to_owned();
    }

    if has_action_word(action, &DETECT_ACTIONS) {
        return "Detected".to_owned();
    }

    if has_action_word(action, &ALLOW_ACTIONS) {
        return "Allowed".to_owned();
    }

    pretty_word(action)
}

/// Why a record is a security event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceReason {
    /// A threat the product found.
    Threat,
    /// Something it blocked.
    Blocked,
    /// Something it detected.
    Detected,
    /// A sign-in.
    SignIn,
    /// A record it rated High.
    HighSeverity,
}

/// The CEF or LEEF record a line holds.
pub(crate) fn record_of(body: &str) -> Option<DeviceRecord> {
    if find_cef_start(body).is_some() {
        parse_cef(body).map(from_cef)
    } else if find_leef_start(body).is_some() {
        parse_leef(body).map(from_leef)
    } else {
        None
    }
}

/// `SecurityDeviceLogParser.read`: the record a line holds when it is a security event.
pub fn read(line: &SecurityLogLine) -> Option<(DeviceRecord, DeviceReason)> {
    let body = line.body.as_str();
    let record = record_of(body)?;

    let lower_line = js_lower(body);
    let named_fields: Vec<String> = [
        record.name.clone(),
        read_field(&record.fields, &["cat", "deviceEventCategory", "category"]),
        record.signature_id.clone(),
    ]
    .iter()
    .map(|field| js_lower(field))
    .collect();
    let action = read_field(&record.fields, &["act", "deviceAction", "action"]);
    let url = read_field(&record.fields, &["request", "requestURL", "url"]);
    let message = read_field(&record.fields, &["msg", "message"]);
    let names_any = |words: &[&str]| named_fields.iter().any(|field| holds_any(field, words));

    if names_any(&THREAT_MARKERS) {
        return Some((record, DeviceReason::Threat));
    }

    if names_any(&SIGN_IN_MARKERS)
        || (action.is_empty() && url.is_empty() && holds_any(&js_lower(&message), &SIGN_IN_MARKERS))
    {
        return Some((record, DeviceReason::SignIn));
    }

    if has_action_word(&action, &BLOCK_ACTIONS) {
        return Some((record, DeviceReason::Blocked));
    }

    if has_action_word(&action, &DETECT_ACTIONS) {
        return Some((record, DeviceReason::Detected));
    }

    let severity = js_lower(js_trim(&record.severity));
    let is_high = HIGH_NUMERIC_SEVERITIES.contains(&severity.as_str())
        || (record.format == SecurityLogFormat::Cef
            && HIGH_WORD_SEVERITIES.contains(&severity.as_str()));

    if is_high && lower_line.contains(&record.severity_marker) {
        return Some((record, DeviceReason::HighSeverity));
    }

    None
}

/// `SecurityDeviceLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    match read(line) {
        Some((record, reason)) => vec![to_event(line, record, reason)],
        None => Vec::new(),
    }
}

fn to_event(line: &SecurityLogLine, record: DeviceRecord, reason: DeviceReason) -> NormalizedEvent {
    let fields = &record.fields;

    let source_ip = read_address_field(
        fields,
        &["src", "sourceAddress", "c6a2", "srcIP"],
        read_remote_ip_address,
    );
    let destination_ip = read_address_field(
        fields,
        &["dst", "destinationAddress", "c6a3", "dstIP"],
        read_ip_address,
    );
    let source_port = read_port(&read_field(fields, &["spt", "sourcePort", "srcPort"]));
    let destination_port = read_port(&read_field(fields, &["dpt", "destinationPort", "dstPort"]));
    let source_user = read_field(
        fields,
        &[
            "suser",
            "sourceUserName",
            "usrName",
            "accountName",
            "userName",
            "user",
        ],
    );
    let destination_user = read_field(fields, &["duser", "destinationUserName", "dstUserName"]);
    let source_host = read_field(
        fields,
        &["shost", "sourceHostName", "srcHostName", "identHostName"],
    );
    let destination_host = read_field(fields, &["dhost", "destinationHostName", "dstHostName"]);
    let device_host = {
        let named = read_field(fields, &["dvchost", "deviceHostName", "devName"]);

        if named.is_empty() {
            read_ip_address_only(&read_field(fields, &["dvc", "deviceAddress", "devIP"]))
        } else {
            named
        }
    };
    let action = read_field(fields, &["act", "deviceAction", "action"]);
    let outcome = read_field(fields, &["outcome", "eventOutcome", "result"]);
    let url = read_field(fields, &["request", "requestURL", "url"]);
    let method = read_field(fields, &["requestMethod", "method"]);
    let message = read_field(fields, &["msg", "message"]);
    let file_name = read_field(fields, &["fname", "fileName", "filePath"]);
    let process_name = read_field(
        fields,
        &[
            "sproc",
            "sourceProcessName",
            "dproc",
            "destinationProcessName",
            "deviceProcessName",
        ],
    );
    let device_severity = read_device_severity(&record.severity);

    let lower_status_text = js_lower(&format!("{outcome} {action} {} {message}", record.name));
    let is_failure = holds_any(&lower_status_text, &FAILURE_MARKERS);
    let is_success = !is_failure && holds_any(&lower_status_text, &SUCCESS_MARKERS);

    let mut class_uid = DEVICE_DETECTION_FINDING_CLASS_UID;
    let mut activity_name = "Create".to_owned();
    let mut status_name;
    let severity;
    let mut principal_user = source_user.clone();
    let mut target_user = destination_user.clone();
    let mut rule_name = record.name.clone();
    let mut rule_id = record.signature_id.clone();

    if reason == DeviceReason::SignIn {
        class_uid = DEVICE_AUTHENTICATION_CLASS_UID;
        activity_name = "Logon".to_owned();
        status_name = if is_failure {
            "Failure".to_owned()
        } else if is_success {
            "Success".to_owned()
        } else {
            String::new()
        };
        principal_user = if source_user.is_empty() {
            destination_user.clone()
        } else {
            source_user.clone()
        };
        target_user = if !source_user.is_empty() && !destination_user.is_empty() {
            destination_user.clone()
        } else {
            String::new()
        };
        rule_name = String::new();
        rule_id = String::new();
        severity = if is_failure {
            at_least(device_severity, OcsfSeverity::Low)
        } else if device_severity == OcsfSeverity::Unknown {
            OcsfSeverity::Informational
        } else {
            device_severity
        };
    } else if reason == DeviceReason::Blocked
        && (!source_ip.is_empty() || !destination_ip.is_empty())
    {
        if url.is_empty() {
            class_uid = DEVICE_NETWORK_ACTIVITY_CLASS_UID;
            activity_name = "Refuse".to_owned();
        } else {
            class_uid = DEVICE_HTTP_ACTIVITY_CLASS_UID;
            activity_name = if method.is_empty() {
                "Request".to_owned()
            } else {
                super::js::js_prefix(&method.to_uppercase(), 16).to_owned()
            };
        }

        rule_name = String::new();
        rule_id = String::new();
        status_name = read_action_status(&action);

        if status_name.is_empty() {
            status_name = "Blocked".to_owned();
        }

        severity = if device_severity == OcsfSeverity::Unknown {
            OcsfSeverity::Low
        } else {
            device_severity
        };
    } else {
        status_name = read_action_status(&action);
        severity = if device_severity == OcsfSeverity::Unknown {
            OcsfSeverity::Medium
        } else {
            device_severity
        };
    }

    let who = [&principal_user, &source_ip, &source_host]
        .into_iter()
        .find(|value| !value.is_empty())
        .cloned()
        .unwrap_or_default();
    let place = if !destination_ip.is_empty() {
        if destination_port != 0 {
            format!("{destination_ip}:{destination_port}")
        } else {
            destination_ip.clone()
        }
    } else {
        destination_host.clone()
    };
    let what = [&record.name, &record.signature_id]
        .into_iter()
        .find(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "Event".to_owned());
    let summary = if reason == DeviceReason::SignIn {
        let on = if !device_host.is_empty() {
            device_host.clone()
        } else {
            record.product.clone()
        };

        format!(
            "{}{}{}{}",
            if is_failure {
                "Failed sign-in"
            } else {
                "Sign-in"
            },
            if principal_user.is_empty() {
                String::new()
            } else {
                format!(" for {principal_user}")
            },
            if source_ip.is_empty() {
                String::new()
            } else {
                format!(" from {source_ip}")
            },
            if on.is_empty() {
                String::new()
            } else {
                format!(" on {on}")
            }
        )
    } else {
        format!(
            "{what}{}{}{}",
            if who.is_empty() {
                String::new()
            } else {
                format!(" from {who}")
            },
            if place.is_empty() {
                String::new()
            } else {
                format!(" to {place}")
            },
            if action.is_empty() {
                String::new()
            } else {
                format!(" ({})", js_lower(&action))
            }
        )
    };

    let mut attributes = Map::new();

    for (key, value) in &record.header {
        attributes.insert(
            format!("{}.{key}", record.prefix),
            Value::String(value.clone()),
        );
    }

    for (key, value) in fields {
        attributes.insert(
            format!("{}.{key}", record.prefix),
            Value::String(value.clone()),
        );
    }

    if source_port != 0 {
        attributes.insert(
            "source.port".to_owned(),
            Value::String(source_port.to_string()),
        );
    }

    let external_id = read_field(fields, &["externalId"]);

    let mut input = LogSecurityEventInput::new(line, record.format, class_uid, severity);
    input.activity_name = activity_name;
    input.status_name = status_name;
    input.message = if message.is_empty() {
        summary
    } else {
        format!("{summary}: {}", cut_text(&message, 500))
    };
    input.time = read_device_time(&record);
    input.vendor_name = record.vendor.clone();
    input.product_name = record.product.clone();
    input.rule_id = rule_id;
    input.rule_name = rule_name;

    if !external_id.is_empty() && !record.vendor.is_empty() && !record.product.is_empty() {
        input.event_uid = format!(
            "{}:{}:{}:{external_id}",
            record.format.as_str(),
            record.vendor,
            record.product
        );
    }

    input.principal_user = principal_user;
    input.principal_host = source_host;
    input.principal_ip = source_ip;
    input.principal_process = process_name;
    input.target_user = target_user;
    input.target_host = if destination_host.is_empty() {
        device_host
    } else {
        destination_host
    };
    input.target_ip = destination_ip;
    input.target_port = destination_port;
    input.target_resource = if url.is_empty() { file_name } else { url };
    input.attributes = attributes;

    build_log_security_event(input)
}
