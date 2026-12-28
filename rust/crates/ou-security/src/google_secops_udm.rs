//! A OneUptime security event as a Google SecOps UDM event (`GoogleSecOpsUdmMapper.ts`),
//! what the Chronicle API's `events:import` takes (`inlineSource.events[].udm`).
//!
//! UDM checks each event type for the fields it needs: a `USER_LOGIN` and a `USER_LOGOUT` name the
//! account and the machine, a process event (`PROCESS_LAUNCH`, `PROCESS_OPEN`, ...) the machine
//! and the process acted on, a `NETWORK_CONNECTION` both ends. An event is given the specific type
//! only when it carries those fields, and `GENERIC_EVENT` - which needs nothing - otherwise, so
//! every event OneUptime holds has a type SecOps accepts. What OneUptime found about it (a rule's
//! match, its severity, the ATT&CK tactics and techniques) is the UDM security result, and the
//! event's id and class are additional fields, so an analyst in SecOps can find the event in
//! OneUptime again.

use crate::connector_normalizers::neuvector;
use crate::log_parsers::helpers::{file_name_of_path, ProcessReading};
use crate::log_parsers::js::{is_js_whitespace, js_prefix, js_string_to_number, js_trim};
use crate::siem_events::SecurityEventRecord;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::net::IpAddr;

/// The UDM event types OneUptime maps to (`UdmEventType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UdmEventType {
    /// Sign-in with an account and a machine.
    UserLogin,
    /// Sign-out with an account and a machine.
    UserLogout,
    /// Process launch on a machine.
    ProcessLaunch,
    /// One process opening another.
    ProcessOpen,
    /// One process injecting into another.
    ProcessInjection,
    /// One process terminating another.
    ProcessTermination,
    /// Process raising its privileges.
    ProcessPrivilegeEscalation,
    /// Any other process activity on a machine.
    ProcessUncategorized,
    /// Network connection between two machines.
    NetworkConnection,
    /// Fallback that needs no specific fields.
    GenericEvent,
}

impl UdmEventType {
    /// The canonical UDM enum string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UserLogin => "USER_LOGIN",
            Self::UserLogout => "USER_LOGOUT",
            Self::ProcessLaunch => "PROCESS_LAUNCH",
            Self::ProcessOpen => "PROCESS_OPEN",
            Self::ProcessInjection => "PROCESS_INJECTION",
            Self::ProcessTermination => "PROCESS_TERMINATION",
            Self::ProcessPrivilegeEscalation => "PROCESS_PRIVILEGE_ESCALATION",
            Self::ProcessUncategorized => "PROCESS_UNCATEGORIZED",
            Self::NetworkConnection => "NETWORK_CONNECTION",
            Self::GenericEvent => "GENERIC_EVENT",
        }
    }

    /// Process event types where one process acts on another (`ACTED_ON_PROCESS_TYPES`).
    const fn is_acted_on_process(self) -> bool {
        matches!(
            self,
            Self::ProcessOpen
                | Self::ProcessInjection
                | Self::ProcessTermination
                | Self::ProcessPrivilegeEscalation
                | Self::ProcessUncategorized
        )
    }
}

/// The kinds of OCSF Process Activity (`ProcessActivityKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcessActivityKind {
    Launch,
    Terminate,
    Open,
    Inject,
    PrivilegeEscalation,
    Other,
}

const OCSF_PROCESS_ACTIVITY_CLASS_UID: i64 = 1007;
const OCSF_AUTHENTICATION_CLASS_UID: i64 = 3002;
const OCSF_NETWORK_ACTIVITY_CLASS_UID: i64 = 4001;

/// Fallback vendor name when an event carries none (`UDM_VENDOR_NAME_FALLBACK`).
pub const UDM_VENDOR_NAME_FALLBACK: &str = "OneUptime";
/// Fallback product name when an event carries none (`UDM_PRODUCT_NAME_FALLBACK`).
pub const UDM_PRODUCT_NAME_FALLBACK: &str = "OneUptime Security Events";

const MAX_DESCRIPTION_LENGTH: usize = 1024;
const MAX_ADDITIONAL_FIELDS: usize = 40;
const MAX_ADDITIONAL_VALUE_LENGTH: usize = 512;

fn cut(text: &str, limit: usize) -> &str {
    js_prefix(text, limit)
}

fn valid_ip(value: &str) -> &str {
    let candidate = js_trim(value);
    if !candidate.is_empty() && candidate.len() <= 64 && candidate.parse::<IpAddr>().is_ok() {
        candidate
    } else {
        ""
    }
}

fn is_email_address(value: &str) -> bool {
    let Some(at) = value.find('@') else {
        return false;
    };
    at > 0 && value.rfind('@') == Some(at) && at < value.len() - 1
}

fn udm_user(name: &str) -> Option<Value> {
    let user_id = js_trim(name);
    if user_id.is_empty() {
        return None;
    }
    let mut user = Map::new();
    let id = cut(user_id, 256);
    user.insert("userid".to_string(), json!(id));
    if is_email_address(user_id) {
        user.insert("emailAddresses".to_string(), json!([id]));
    }
    Some(Value::Object(user))
}

fn udm_process(reading: &ProcessReading) -> Option<Map<String, Value>> {
    let name = js_trim(&reading.name);
    let path = js_trim(&reading.path);
    let command_line = js_trim(&reading.command_line);
    if name.is_empty() && path.is_empty() && command_line.is_empty() {
        return None;
    }
    let mut noun = Map::new();
    if !command_line.is_empty() {
        noun.insert("commandLine".to_string(), json!(cut(command_line, 2048)));
    }
    let executable = if !path.is_empty() { path } else { name };
    if !executable.is_empty() {
        let mut file = Map::new();
        file.insert("fullPath".to_string(), json!(cut(executable, 1024)));
        let derived_name = if !name.is_empty() {
            name.to_string()
        } else {
            file_name_of_path(path)
        };
        if !derived_name.is_empty() {
            file.insert("names".to_string(), json!([cut(&derived_name, 256)]));
        }
        noun.insert("file".to_string(), Value::Object(file));
    }
    Some(noun)
}

fn process_from_text(text: &str) -> ProcessReading {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return ProcessReading::default();
    }
    if trimmed.chars().any(is_js_whitespace) {
        return ProcessReading {
            command_line: trimmed.to_string(),
            ..ProcessReading::default()
        };
    }
    ProcessReading {
        path: trimmed.to_string(),
        name: file_name_of_path(trimmed),
        command_line: String::new(),
    }
}

fn names_no_process_of_its_own(record: &SecurityEventRecord) -> bool {
    [
        &record.process_name,
        &record.process_path,
        &record.process_command_line,
        &record.parent_process_name,
        &record.parent_process_path,
        &record.parent_process_command_line,
    ]
    .iter()
    .all(|value| js_trim(value).is_empty())
}

fn own_process(record: &SecurityEventRecord) -> Option<Map<String, Value>> {
    udm_process(&ProcessReading {
        name: record.process_name.clone(),
        path: record.process_path.clone(),
        command_line: record.process_command_line.clone(),
    })
}

fn parent_process(record: &SecurityEventRecord) -> Option<Map<String, Value>> {
    udm_process(&ProcessReading {
        name: record.parent_process_name.clone(),
        path: record.parent_process_path.clone(),
        command_line: record.parent_process_command_line.clone(),
    })
}

fn event_process(record: &SecurityEventRecord) -> Option<Map<String, Value>> {
    if names_no_process_of_its_own(record) {
        udm_process(&process_from_text(&record.principal_process))
    } else {
        own_process(record)
    }
}

fn acting_process(record: &SecurityEventRecord) -> Option<Map<String, Value>> {
    udm_process(&process_from_text(&record.principal_process))
}

fn with_parent(
    process: Option<Map<String, Value>>,
    parent: Option<Map<String, Value>>,
) -> Option<Map<String, Value>> {
    let mut process = process?;
    if let Some(parent) = parent {
        process.insert("parentProcess".to_string(), Value::Object(parent));
    }
    Some(process)
}

/// OCSF's number for what happened, which an event another system sent in OCSF has.
fn activity_id_of(record: &SecurityEventRecord) -> Option<f64> {
    let text = js_trim(record.attributes.get("activity_id")?.as_str());
    if text.is_empty() {
        return None;
    }
    let parsed = js_string_to_number(text);
    parsed.is_finite().then_some(parsed)
}

pub(crate) fn process_activity_of(record: &SecurityEventRecord) -> ProcessActivityKind {
    if let Some(activity_id) = activity_id_of(record) {
        if activity_id.fract() == 0.0 {
            return match activity_id as i64 {
                1 => ProcessActivityKind::Launch,
                2 => ProcessActivityKind::Terminate,
                3 => ProcessActivityKind::Open,
                4 => ProcessActivityKind::Inject,
                _ => ProcessActivityKind::Other,
            };
        }
        return ProcessActivityKind::Other;
    }
    let name = js_trim(&record.activity_name).to_lowercase();
    if name.is_empty() {
        return ProcessActivityKind::Launch;
    }
    match name.as_str() {
        "launch" => ProcessActivityKind::Launch,
        "terminate" => ProcessActivityKind::Terminate,
        "open" => ProcessActivityKind::Open,
        "inject" => ProcessActivityKind::Inject,
        "privilege escalation" => ProcessActivityKind::PrivilegeEscalation,
        _ => ProcessActivityKind::Other,
    }
}

struct NounInput<'a> {
    hostname: &'a str,
    ip: &'a str,
    user: &'a str,
    process: Option<Map<String, Value>>,
    port: i64,
    url: &'a str,
    resource_name: &'a str,
}

fn udm_noun(input: NounInput<'_>) -> Map<String, Value> {
    let mut noun = Map::new();
    let hostname = js_trim(input.hostname);
    let ip = valid_ip(input.ip);
    if !hostname.is_empty() {
        noun.insert("hostname".to_string(), json!(cut(hostname, 256)));
    }
    if !ip.is_empty() {
        noun.insert("ip".to_string(), json!([ip]));
    }
    if let Some(user) = udm_user(input.user) {
        noun.insert("user".to_string(), user);
    }
    if let Some(process) = input.process {
        noun.insert("process".to_string(), Value::Object(process));
    }
    if input.port > 0 && input.port <= 65_535 {
        noun.insert("port".to_string(), json!(input.port));
    }
    if !input.url.is_empty() {
        noun.insert("url".to_string(), json!(cut(input.url, 2048)));
    }
    if !input.resource_name.is_empty() {
        noun.insert(
            "resource".to_string(),
            json!({ "name": cut(input.resource_name, 1024) }),
        );
    }
    noun
}

fn has_machine(noun: &Map<String, Value>) -> bool {
    noun.contains_key("hostname") || noun.contains_key("ip")
}

fn is_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://") || value.starts_with('/')
}

fn process_event_type(record: &SecurityEventRecord) -> Option<UdmEventType> {
    let kind = process_activity_of(record);
    if kind == ProcessActivityKind::Launch {
        return event_process(record).map(|_| UdmEventType::ProcessLaunch);
    }
    if kind == ProcessActivityKind::PrivilegeEscalation
        && acting_process(record).is_some()
        && !js_trim(&record.principal_user).is_empty()
    {
        return Some(UdmEventType::ProcessPrivilegeEscalation);
    }
    own_process(record)?;
    Some(match kind {
        ProcessActivityKind::Launch => UdmEventType::ProcessLaunch,
        ProcessActivityKind::Open => UdmEventType::ProcessOpen,
        ProcessActivityKind::Inject => UdmEventType::ProcessInjection,
        ProcessActivityKind::Terminate => UdmEventType::ProcessTermination,
        ProcessActivityKind::PrivilegeEscalation | ProcessActivityKind::Other => {
            UdmEventType::ProcessUncategorized
        }
    })
}

/// The type of an Authentication event that names a user and a machine: a sign-out, a sign-in or a
/// step of one (a Kerberos ticket, a switch to another account), or neither, such as a password
/// that is reset or a signed-in session that opens an administrator's page.
pub(crate) fn authentication_event_type(record: &SecurityEventRecord) -> UdmEventType {
    let activity = js_trim(&record.activity_name);
    let is_one_of = |names: &[&str]| names.iter().any(|name| name.eq_ignore_ascii_case(activity));
    let id = activity_id_of(record);
    if id == Some(2.0) || is_one_of(&["Logoff"]) || is_one_of(&neuvector::SIGN_OUTS) {
        UdmEventType::UserLogout
    } else if id == Some(99.0) || is_one_of(&["Other"]) || is_one_of(&neuvector::NO_SIGN_INS) {
        UdmEventType::GenericEvent
    } else {
        UdmEventType::UserLogin
    }
}

/// The UDM type an event is sent as (`chooseUdmEventType`): the specific one when it carries the
/// fields that type needs, `GENERIC_EVENT` otherwise.
pub fn choose_udm_event_type(record: &SecurityEventRecord) -> UdmEventType {
    let principal_has_machine =
        !js_trim(&record.principal_host).is_empty() || !valid_ip(&record.principal_ip).is_empty();
    let target_has_machine =
        !js_trim(&record.target_host).is_empty() || !valid_ip(&record.target_ip).is_empty();

    if record.class_uid == OCSF_AUTHENTICATION_CLASS_UID
        && (!js_trim(&record.principal_user).is_empty() || !js_trim(&record.target_user).is_empty())
        && (principal_has_machine || target_has_machine)
    {
        return authentication_event_type(record);
    }

    if record.class_uid == OCSF_PROCESS_ACTIVITY_CLASS_UID && principal_has_machine {
        if let Some(process_type) = process_event_type(record) {
            return process_type;
        }
    }

    if record.class_uid == OCSF_NETWORK_ACTIVITY_CLASS_UID
        && principal_has_machine
        && target_has_machine
        && record.activity_name != neuvector::EXPOSURE_REPORT
    {
        return UdmEventType::NetworkConnection;
    }

    UdmEventType::GenericEvent
}

fn additional_fields(record: &SecurityEventRecord) -> Map<String, Value> {
    let mut additional = Map::new();
    for (key, value) in [
        ("oneuptime_event_id", record.id.as_str()),
        ("oneuptime_event_uid", record.event_uid.as_str()),
        ("oneuptime_class", record.class_name.as_str()),
        ("oneuptime_category", record.category_name.as_str()),
        ("oneuptime_activity", record.activity_name.as_str()),
        ("oneuptime_status", record.status_name.as_str()),
    ] {
        if !value.is_empty() {
            additional.insert(
                key.to_string(),
                json!(cut(value, MAX_ADDITIONAL_VALUE_LENGTH)),
            );
        }
    }
    let mut count = additional.len();
    for (key, value) in &record.attributes {
        if count >= MAX_ADDITIONAL_FIELDS {
            break;
        }
        if value.is_empty() || additional.contains_key(key) {
            continue;
        }
        additional.insert(
            cut(key, 128).to_string(),
            json!(cut(value, MAX_ADDITIONAL_VALUE_LENGTH)),
        );
        count += 1;
    }
    additional
}

fn udm_severity(severity_name: &str) -> &'static str {
    match severity_name {
        "Informational" => "INFORMATIONAL",
        "Low" => "LOW",
        "Medium" => "MEDIUM",
        "High" => "HIGH",
        "Critical" | "Fatal" => "CRITICAL",
        _ => "UNKNOWN_SEVERITY",
    }
}

fn udm_action(status_name: &str) -> Option<&'static str> {
    match js_trim(status_name).to_lowercase().as_str() {
        "success" | "allowed" => Some("ALLOW"),
        "failure" => Some("FAIL"),
        "blocked" | "denied" => Some("BLOCK"),
        "quarantined" => Some("QUARANTINE"),
        _ => None,
    }
}

fn security_result(record: &SecurityEventRecord) -> Value {
    let summary = if !record.rule_name.is_empty() {
        record.rule_name.as_str()
    } else if !record.class_name.is_empty() {
        record.class_name.as_str()
    } else {
        "Security event"
    };
    let mut result = Map::new();
    result.insert(
        "severity".to_string(),
        json!(udm_severity(&record.severity_name)),
    );
    result.insert("summary".to_string(), json!(cut(summary, 256)));
    if !record.message.is_empty() {
        result.insert(
            "description".to_string(),
            json!(cut(&record.message, MAX_DESCRIPTION_LENGTH)),
        );
    }
    if !record.rule_name.is_empty() {
        result.insert("ruleName".to_string(), json!(cut(&record.rule_name, 256)));
    }
    if !record.rule_id.is_empty() {
        result.insert("ruleId".to_string(), json!(cut(&record.rule_id, 256)));
    }
    if let Some(action) = udm_action(&record.status_name) {
        result.insert("action".to_string(), json!([action]));
    }
    if !record.mitre_tactics.is_empty() || !record.mitre_techniques.is_empty() {
        let tactics: Vec<Value> = record
            .mitre_tactics
            .iter()
            .map(|id| json!({ "id": id }))
            .collect();
        let techniques: Vec<Value> = record
            .mitre_techniques
            .iter()
            .map(|id| json!({ "id": id }))
            .collect();
        result.insert(
            "attackDetails".to_string(),
            json!({ "tactics": tactics, "techniques": techniques }),
        );
    }
    Value::Object(result)
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Converts a stored OneUptime security event into a Google SecOps UDM event JSON object
/// (`toUdmEvent`). When `event_type` is `None`, [`choose_udm_event_type`] chooses it.
pub fn to_udm_event(record: &SecurityEventRecord, event_type: Option<UdmEventType>) -> Value {
    let event_type = event_type.unwrap_or_else(|| choose_udm_event_type(record));
    let vendor = if record.vendor_name.is_empty() {
        UDM_VENDOR_NAME_FALLBACK
    } else {
        record.vendor_name.as_str()
    };
    let product = if record.product_name.is_empty() {
        UDM_PRODUCT_NAME_FALLBACK
    } else {
        record.product_name.as_str()
    };
    let mut metadata = Map::new();
    metadata.insert("eventTimestamp".to_string(), json!(iso(record.time)));
    metadata.insert("eventType".to_string(), json!(event_type.as_str()));
    metadata.insert("vendorName".to_string(), json!(cut(vendor, 256)));
    metadata.insert("productName".to_string(), json!(cut(product, 256)));

    let product_event_type = [record.class_name.as_str(), record.activity_name.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    if !product_event_type.is_empty() {
        metadata.insert(
            "productEventType".to_string(),
            json!(cut(&product_event_type, 256)),
        );
    }
    if !record.event_uid.is_empty() {
        metadata.insert(
            "productLogId".to_string(),
            json!(cut(&record.event_uid, 256)),
        );
    }
    if !record.message.is_empty() {
        metadata.insert(
            "description".to_string(),
            json!(cut(&record.message, MAX_DESCRIPTION_LENGTH)),
        );
    }

    let target_resource = js_trim(&record.target_resource);
    let is_session = matches!(
        event_type,
        UdmEventType::UserLogin | UdmEventType::UserLogout
    );
    let is_process_launch = event_type == UdmEventType::ProcessLaunch;
    let is_acted_on = event_type.is_acted_on_process();

    let (principals_process, targets_process) = if is_process_launch {
        (parent_process(record), event_process(record))
    } else if is_acted_on {
        (
            acting_process(record),
            with_parent(own_process(record), parent_process(record)),
        )
    } else {
        (
            with_parent(event_process(record), parent_process(record)),
            None,
        )
    };

    let principal = udm_noun(NounInput {
        hostname: &record.principal_host,
        ip: &record.principal_ip,
        user: if is_session {
            ""
        } else {
            &record.principal_user
        },
        process: principals_process,
        port: 0,
        url: "",
        resource_name: "",
    });

    let target_user = if is_session {
        if !record.target_user.is_empty() {
            record.target_user.as_str()
        } else {
            record.principal_user.as_str()
        }
    } else {
        record.target_user.as_str()
    };

    let mut target = udm_noun(NounInput {
        hostname: &record.target_host,
        ip: &record.target_ip,
        user: target_user,
        process: targets_process,
        port: record.target_port,
        url: if !target_resource.is_empty() && is_url(target_resource) {
            target_resource
        } else {
            ""
        },
        resource_name: if !target_resource.is_empty() && !is_url(target_resource) {
            target_resource
        } else {
            ""
        },
    });

    if (is_process_launch || is_acted_on) && !has_machine(&target) {
        if let Some(hostname) = principal.get("hostname").cloned() {
            target.insert("hostname".to_string(), hostname);
        }
        if let Some(ip) = principal.get("ip").cloned() {
            target.insert("ip".to_string(), ip);
        }
    }

    let mut event = Map::new();
    event.insert("metadata".to_string(), Value::Object(metadata));
    if !principal.is_empty() {
        event.insert("principal".to_string(), Value::Object(principal));
    }
    if !target.is_empty() {
        event.insert("target".to_string(), Value::Object(target));
    }
    if is_session {
        event.insert(
            "extensions".to_string(),
            json!({ "auth": { "type": "AUTHTYPE_UNSPECIFIED" } }),
        );
    }
    event.insert(
        "securityResult".to_string(),
        json!([security_result(record)]),
    );
    let additional = additional_fields(record);
    if !additional.is_empty() {
        event.insert("additional".to_string(), Value::Object(additional));
    }
    Value::Object(event)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connector_normalizers::udm;
    use crate::log_parsers::json::{self as js_json, JsObject, JsValue};
    use chrono::TimeZone;
    use std::collections::{BTreeMap, BTreeSet};

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, min, s)
            .single()
            .unwrap_or_default()
    }

    fn ssh_failure() -> SecurityEventRecord {
        SecurityEventRecord {
            id: "0192f1a0-0000-7000-8000-000000000001".to_string(),
            time: at(2026, 10, 19, 10, 0, 0),
            event_uid: "log:0192f1a0-0000-7000-8000-00000000aaaa".to_string(),
            category_uid: 3,
            category_name: "Identity & Access Management".to_string(),
            class_uid: 3002,
            class_name: "Authentication".to_string(),
            activity_name: "Logon".to_string(),
            severity_id: 2,
            severity_name: "Low".to_string(),
            status_name: "Failure".to_string(),
            message: "Failed password for admin from 203.0.113.7".to_string(),
            vendor_name: "OpenSSH".to_string(),
            product_name: "SSH".to_string(),
            principal_user: "admin".to_string(),
            principal_ip: "203.0.113.7".to_string(),
            target_host: "web-03".to_string(),
            ..SecurityEventRecord::default()
        }
    }

    fn sudo_command() -> SecurityEventRecord {
        SecurityEventRecord {
            id: "0192f1a0-0000-7000-8000-000000000002".to_string(),
            time: at(2026, 10, 19, 10, 1, 0),
            class_uid: 1007,
            class_name: "Process Activity".to_string(),
            activity_name: "Launch".to_string(),
            severity_name: "Medium".to_string(),
            principal_host: "web-03".to_string(),
            principal_user: "alice".to_string(),
            principal_process: "/usr/bin/cat /etc/shadow".to_string(),
            target_user: "root".to_string(),
            ..SecurityEventRecord::default()
        }
    }

    fn network_connection() -> SecurityEventRecord {
        SecurityEventRecord {
            id: "0192f1a0-0000-7000-8000-000000000003".to_string(),
            time: at(2026, 10, 19, 10, 2, 0),
            class_uid: 4001,
            class_name: "Network Activity".to_string(),
            activity_name: "Traffic".to_string(),
            severity_name: "Medium".to_string(),
            status_name: "Blocked".to_string(),
            principal_ip: "198.51.100.9".to_string(),
            target_ip: "192.0.2.80".to_string(),
            target_port: 3389,
            ..SecurityEventRecord::default()
        }
    }

    fn detection_finding() -> SecurityEventRecord {
        SecurityEventRecord {
            id: "0192f1a0-0000-7000-8000-000000000004".to_string(),
            time: at(2026, 10, 19, 10, 3, 0),
            event_uid: "detection-rule:abc".to_string(),
            category_uid: 2,
            category_name: "Findings".to_string(),
            class_uid: 2004,
            class_name: "Detection Finding".to_string(),
            severity_name: "High".to_string(),
            rule_id: "0192f1a0-0000-7000-8000-00000000r001".to_string(),
            rule_name: "Brute force from one IP address".to_string(),
            mitre_tactics: vec!["TA0006".to_string()],
            mitre_techniques: vec!["T1110.001".to_string()],
            attributes: BTreeMap::from([(
                "oneuptime.detection.match_count".to_string(),
                "12".to_string(),
            )]),
            ..SecurityEventRecord::default()
        }
    }

    fn lsass_opened() -> SecurityEventRecord {
        SecurityEventRecord {
            time: at(2026, 10, 21, 9, 0, 0),
            category_uid: 1,
            category_name: "System Activity".to_string(),
            class_uid: 1007,
            class_name: "Process Activity".to_string(),
            activity_name: "Open".to_string(),
            severity_name: "High".to_string(),
            vendor_name: "Microsoft".to_string(),
            product_name: "Sysmon".to_string(),
            principal_user: "CORP\\alice".to_string(),
            principal_host: "wkstn-042".to_string(),
            principal_process: "mimikatz.exe sekurlsa::logonpasswords".to_string(),
            process_name: "lsass.exe".to_string(),
            process_path: "C:\\Windows\\System32\\lsass.exe".to_string(),
            parent_process_name: "wininit.exe".to_string(),
            ..SecurityEventRecord::default()
        }
    }

    fn as_js_object(value: &Value) -> JsObject {
        match js_json::parse(&value.to_string()) {
            Some(JsValue::Object(obj)) => obj,
            _ => JsObject::new(),
        }
    }

    #[test]
    fn chooses_udm_event_types_by_required_fields() {
        assert_eq!(
            choose_udm_event_type(&ssh_failure()),
            UdmEventType::UserLogin
        );
        let mut no_machine = ssh_failure();
        no_machine.principal_ip.clear();
        no_machine.target_host.clear();
        assert_eq!(
            choose_udm_event_type(&no_machine),
            UdmEventType::GenericEvent
        );
        let mut no_user = ssh_failure();
        no_user.principal_user.clear();
        assert_eq!(choose_udm_event_type(&no_user), UdmEventType::GenericEvent);

        assert_eq!(
            choose_udm_event_type(&sudo_command()),
            UdmEventType::ProcessLaunch
        );
        let mut no_host = sudo_command();
        no_host.principal_host.clear();
        assert_eq!(choose_udm_event_type(&no_host), UdmEventType::GenericEvent);

        assert_eq!(
            choose_udm_event_type(&network_connection()),
            UdmEventType::NetworkConnection
        );
        let mut bad_ip = network_connection();
        bad_ip.principal_ip = "not-an-ip".to_string();
        assert_eq!(choose_udm_event_type(&bad_ip), UdmEventType::GenericEvent);

        assert_eq!(
            choose_udm_event_type(&detection_finding()),
            UdmEventType::GenericEvent
        );
    }

    #[test]
    fn maps_login_command_network_and_finding_events() {
        let login = to_udm_event(&ssh_failure(), None);
        assert_eq!(login["metadata"]["eventType"], json!("USER_LOGIN"));
        assert_eq!(
            login["metadata"]["eventTimestamp"],
            json!("2026-10-19T10:00:00.000Z")
        );
        assert_eq!(
            login["metadata"]["productEventType"],
            json!("Authentication / Logon")
        );
        assert_eq!(login["principal"]["ip"], json!(["203.0.113.7"]));
        assert!(login["principal"].get("user").is_none());
        assert_eq!(login["target"]["user"]["userid"], json!("admin"));
        assert_eq!(login["target"]["hostname"], json!("web-03"));
        assert_eq!(
            login["extensions"]["auth"]["type"],
            json!("AUTHTYPE_UNSPECIFIED")
        );
        assert_eq!(login["securityResult"][0]["severity"], json!("LOW"));
        assert_eq!(login["securityResult"][0]["action"], json!(["FAIL"]));

        let forced_generic = to_udm_event(&ssh_failure(), Some(UdmEventType::GenericEvent));
        assert_eq!(
            forced_generic["metadata"]["eventType"],
            json!("GENERIC_EVENT")
        );
        assert!(forced_generic.get("extensions").is_none());
        assert_eq!(
            forced_generic["principal"]["user"]["userid"],
            json!("admin")
        );

        let cmd = to_udm_event(&sudo_command(), None);
        assert_eq!(cmd["metadata"]["eventType"], json!("PROCESS_LAUNCH"));
        assert_eq!(cmd["principal"]["hostname"], json!("web-03"));
        assert_eq!(cmd["target"]["hostname"], json!("web-03"));
        assert_eq!(
            cmd["target"]["process"]["commandLine"],
            json!("/usr/bin/cat /etc/shadow")
        );

        let net = to_udm_event(&network_connection(), None);
        assert_eq!(net["metadata"]["eventType"], json!("NETWORK_CONNECTION"));
        assert_eq!(net["target"]["port"], json!(3389));
        assert_eq!(net["securityResult"][0]["action"], json!(["BLOCK"]));

        let finding = to_udm_event(&detection_finding(), None);
        assert_eq!(
            finding["securityResult"][0]["attackDetails"],
            json!({
                "tactics": [{ "id": "TA0006" }],
                "techniques": [{ "id": "T1110.001" }],
            })
        );
        assert_eq!(
            finding["additional"]["oneuptime.detection.match_count"],
            json!("12")
        );
    }

    /// Rules in Google SecOps count sign-ins by their type (#18745).
    #[test]
    fn a_sign_out_is_sent_as_a_sign_out_with_the_fields_of_a_sign_in() {
        let of_the_same_user = |activity_name: &str, status_name: &str| SecurityEventRecord {
            activity_name: activity_name.to_string(),
            status_name: status_name.to_string(),
            ..ssh_failure()
        };
        let signed_in = to_udm_event(&of_the_same_user("Logon", "Success"), None);
        let failed = to_udm_event(&of_the_same_user("Logon", "Failure"), None);
        let signed_out = to_udm_event(&of_the_same_user("Logoff", "Success"), None);
        for (sent, event_type, action) in [
            (&signed_in, "USER_LOGIN", "ALLOW"),
            (&failed, "USER_LOGIN", "FAIL"),
            (&signed_out, "USER_LOGOUT", "ALLOW"),
        ] {
            assert_eq!(sent["metadata"]["eventType"], json!(event_type));
            assert_eq!(sent["securityResult"][0]["action"], json!([action]));
        }
        assert_eq!(signed_out["target"]["user"]["userid"], json!("admin"));
        for field in ["principal", "target", "extensions"] {
            assert_eq!(signed_out[field], signed_in[field], "{field}");
        }
        assert_eq!(
            udm::normalize(&as_js_object(&signed_out)).activity_name,
            "Logoff"
        );

        // Without a user or a machine it is a generic event, as a sign-in is.
        let mut of_nobody = of_the_same_user("Logoff", "Success");
        of_nobody.principal_user.clear();
        let mut on_no_machine = of_the_same_user("Logoff", "Success");
        on_no_machine.principal_ip.clear();
        on_no_machine.target_host.clear();
        for record in [of_nobody, on_no_machine] {
            assert_eq!(choose_udm_event_type(&record), UdmEventType::GenericEvent);
        }
    }

    /// Every activity of the Authentication class, as OCSF names and numbers them and as NeuVector
    /// calls its own (#18745).
    #[test]
    fn only_a_sign_in_or_a_step_of_one_is_sent_as_a_sign_in() {
        for (activity_name, activity_id, event_type) in [
            ("Logon", "1", "USER_LOGIN"),
            ("Logoff", "2", "USER_LOGOUT"),
            ("Authentication Ticket", "3", "USER_LOGIN"),
            ("Service Ticket Request", "4", "USER_LOGIN"),
            ("Service Ticket Renew", "5", "USER_LOGIN"),
            ("Preauth", "6", "USER_LOGIN"),
            ("Account Switch", "7", "USER_LOGIN"),
            ("Unknown", "0", "USER_LOGIN"),
            ("Other", "99", "GENERIC_EVENT"),
            // With one of the two alone, or in the sender's own words.
            ("logoff", "", "USER_LOGOUT"),
            ("", "2", "USER_LOGOUT"),
            ("Session closed", "2", "USER_LOGOUT"),
            ("Other", "", "GENERIC_EVENT"),
            ("Admin page opened", "99", "GENERIC_EVENT"),
            ("", "", "USER_LOGIN"),
            ("User.Login", "", "USER_LOGIN"),
            ("User.Login.Failed", "", "USER_LOGIN"),
            ("User.Login.Blocked", "", "USER_LOGIN"),
            ("User.Logout", "", "USER_LOGOUT"),
            ("User.Timeout", "", "USER_LOGOUT"),
            ("User.Login.Unblocked", "", "GENERIC_EVENT"),
            ("User.Password.Alert", "", "GENERIC_EVENT"),
            ("User.Password.Reset", "", "GENERIC_EVENT"),
            ("User.Resource.Access.Denied", "", "GENERIC_EVENT"),
        ] {
            let mut record = ssh_failure();
            record.activity_name = activity_name.to_string();
            record
                .attributes
                .insert("activity_id".to_string(), activity_id.to_string());
            assert_eq!(
                choose_udm_event_type(&record).as_str(),
                event_type,
                "{activity_name:?} {activity_id:?}"
            );
        }
    }

    /// NeuVector's report about what a cluster exposes is about one host, not about a connection
    /// (#18745).
    #[test]
    fn a_report_about_what_is_exposed_is_no_connection() {
        let mut report = network_connection();
        report.principal_host = "node-1".to_string();
        report.target_host = "node-1".to_string();
        assert_eq!(
            choose_udm_event_type(&report),
            UdmEventType::NetworkConnection
        );
        report.activity_name = "Exposure.Report".to_string();
        assert_eq!(choose_udm_event_type(&report), UdmEventType::GenericEvent);
    }

    #[test]
    fn maps_all_process_activities_and_round_trips_through_udm_normalizer() {
        let opened = lsass_opened();
        for (activity_name, expected) in [
            ("Open", UdmEventType::ProcessOpen),
            ("Inject", UdmEventType::ProcessInjection),
            ("Terminate", UdmEventType::ProcessTermination),
            ("Set User ID", UdmEventType::ProcessUncategorized),
            ("Other", UdmEventType::ProcessUncategorized),
            ("Launch", UdmEventType::ProcessLaunch),
            ("", UdmEventType::ProcessLaunch),
            ("INJECT", UdmEventType::ProcessInjection),
        ] {
            let mut rec = opened.clone();
            rec.activity_name = activity_name.to_string();
            assert_eq!(choose_udm_event_type(&rec), expected, "{activity_name}");
        }

        // activity_id wins over activity_name.
        let mut by_id = opened.clone();
        by_id.activity_name = "Launch".to_string();
        by_id
            .attributes
            .insert("activity_id".to_string(), "4".to_string());
        assert_eq!(
            choose_udm_event_type(&by_id),
            UdmEventType::ProcessInjection
        );

        let udm_open = to_udm_event(&opened, None);
        assert_eq!(udm_open["metadata"]["eventType"], json!("PROCESS_OPEN"));
        assert_eq!(
            udm_open["principal"]["process"],
            json!({ "commandLine": "mimikatz.exe sekurlsa::logonpasswords" })
        );
        assert_eq!(
            udm_open["target"]["process"]["file"],
            json!({ "fullPath": "C:\\Windows\\System32\\lsass.exe", "names": ["lsass.exe"] })
        );
        assert_eq!(
            udm_open["target"]["process"]["parentProcess"],
            json!({ "file": { "fullPath": "wininit.exe", "names": ["wininit.exe"] } })
        );
        assert_eq!(udm_open["target"]["hostname"], json!("wkstn-042"));

        // Privilege escalation requires acting process and principal user.
        let mut esc = opened.clone();
        esc.activity_name = "Privilege Escalation".to_string();
        assert_eq!(
            choose_udm_event_type(&esc),
            UdmEventType::ProcessPrivilegeEscalation
        );
        esc.principal_user.clear();
        assert_eq!(
            choose_udm_event_type(&esc),
            UdmEventType::ProcessUncategorized
        );

        // Round-trip through UdmNormalizer.
        for rec in [
            ssh_failure(),
            sudo_command(),
            network_connection(),
            opened.clone(),
        ] {
            let mapped = to_udm_event(&rec, None);
            let back = udm::normalize(&as_js_object(&mapped));
            assert_eq!(i64::from(back.class_uid), rec.class_uid);
            assert_eq!(back.severity_name, rec.severity_name);
        }

        // Every UdmEventType is reachable.
        let mut proc_rec = opened;
        let all: BTreeSet<UdmEventType> = [
            ssh_failure(),
            SecurityEventRecord {
                activity_name: "Logoff".to_string(),
                ..ssh_failure()
            },
            network_connection(),
            detection_finding(),
            {
                proc_rec.activity_name = "Launch".to_string();
                proc_rec.clone()
            },
            {
                proc_rec.activity_name = "Open".to_string();
                proc_rec.clone()
            },
            {
                proc_rec.activity_name = "Inject".to_string();
                proc_rec.clone()
            },
            {
                proc_rec.activity_name = "Terminate".to_string();
                proc_rec.clone()
            },
            {
                proc_rec.activity_name = "Privilege Escalation".to_string();
                proc_rec.clone()
            },
            {
                proc_rec.activity_name = "Other".to_string();
                proc_rec
            },
        ]
        .iter()
        .map(choose_udm_event_type)
        .collect();
        assert_eq!(all.len(), 10);
    }

    #[test]
    fn enforces_truncation_limits_fallbacks_and_edge_cases() {
        let mut attrs = BTreeMap::new();
        for i in 0..100 {
            attrs.insert(format!("k{i:03}"), "v".repeat(1000));
        }
        let rec = SecurityEventRecord {
            time: at(2026, 10, 19, 10, 0, 0),
            class_uid: 1007,
            principal_host: "h".to_string(),
            principal_user: "alice@example.com".to_string(),
            principal_process: "p ".repeat(2500),
            message: "m".repeat(5000),
            target_resource: format!("/{}", "r".repeat(5000)),
            target_port: 70_000,
            principal_ip: "999.1.1.1".to_string(),
            status_name: "constructor".to_string(),
            severity_name: "constructor".to_string(),
            attributes: attrs,
            ..SecurityEventRecord::default()
        };
        let udm = to_udm_event(&rec, None);
        assert_eq!(
            udm["metadata"]["vendorName"],
            json!(UDM_VENDOR_NAME_FALLBACK)
        );
        assert_eq!(
            udm["metadata"]["productName"],
            json!(UDM_PRODUCT_NAME_FALLBACK)
        );
        assert_eq!(
            udm["metadata"]["description"].as_str().map(str::len),
            Some(1024)
        );
        assert_eq!(udm["target"]["url"].as_str().map(str::len), Some(2048));
        assert_eq!(
            udm["target"]["process"]["commandLine"]
                .as_str()
                .map(str::len),
            Some(2048)
        );
        assert_eq!(
            udm["principal"]["user"]["emailAddresses"],
            json!(["alice@example.com"])
        );
        assert!(udm["target"].get("port").is_none());
        assert!(udm["principal"].get("ip").is_none());
        assert!(udm["securityResult"][0].get("action").is_none());
        assert_eq!(
            udm["securityResult"][0]["severity"],
            json!("UNKNOWN_SEVERITY")
        );
        assert_eq!(
            udm["additional"].as_object().map(Map::len),
            Some(MAX_ADDITIONAL_FIELDS)
        );
    }
}
