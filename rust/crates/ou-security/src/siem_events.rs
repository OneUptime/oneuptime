//! A stored security event as each SIEM takes it (`SecurityEventRecord.ts`,
//! `SiemEventMappers.ts`): Splunk's HTTP Event Collector with CIM field names, a Microsoft
//! Sentinel custom table's columns, and an Elastic Common Schema document. What an event does
//! not say is left out, never sent empty.

use crate::connector_normalizers::neuvector;
use crate::google_secops_udm::{
    authentication_event_type, process_activity_of, ProcessActivityKind, UdmEventType,
};
use crate::log_parsers::js::{js_prefix, js_trim};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_config::each_once;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::net::IpAddr;

const OCSF_FINDINGS_CATEGORY_UID: i64 = 2;
const OCSF_VULNERABILITY_FINDING_CLASS_UID: i64 = 2002;
const OCSF_COMPLIANCE_FINDING_CLASS_UID: i64 = 2003;
const OCSF_AUTHENTICATION_CLASS_UID: i64 = 3002;
const OCSF_PROCESS_ACTIVITY_CLASS_UID: i64 = 1007;
const OCSF_NETWORK_ACTIVITY_CLASS_UID: i64 = 4001;
/// What every event OneUptime sends names as its source.
pub const SIEM_EVENT_SOURCE: &str = "oneuptime";
const MAX_MESSAGE_LENGTH: usize = 32 * 1024;
/// The version of the Elastic Common Schema the documents follow.
pub const ECS_VERSION: &str = "8.11.0";

/// The columns of `SecurityEventItemV1` a record is read from (`SECURITY_EVENT_RECORD_COLUMNS`).
pub const SECURITY_EVENT_RECORD_COLUMNS: [&str; 36] = [
    "_id",
    "time",
    "createdAt",
    "eventUid",
    "categoryUid",
    "categoryName",
    "classUid",
    "className",
    "activityName",
    "severityId",
    "severityName",
    "statusName",
    "message",
    "vendorName",
    "productName",
    "ruleId",
    "ruleName",
    "mitreTactics",
    "mitreTechniques",
    "principalUser",
    "principalHost",
    "principalIp",
    "principalProcess",
    "processName",
    "processPath",
    "processCommandLine",
    "parentProcessName",
    "parentProcessPath",
    "parentProcessCommandLine",
    "targetUser",
    "targetHost",
    "targetIp",
    "targetPort",
    "targetResource",
    "observables",
    "attributes",
];

/// A stored security event (`SecurityEventRecord`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SecurityEventRecord {
    /// Its row's id.
    pub id: String,
    /// When it happened.
    pub time: DateTime<Utc>,
    /// When it was stored.
    pub created_at: Option<DateTime<Utc>>,
    /// The source's id for it.
    pub event_uid: String,
    /// OCSF category id.
    pub category_uid: i64,
    /// OCSF category name.
    pub category_name: String,
    /// OCSF class id.
    pub class_uid: i64,
    /// OCSF class name.
    pub class_name: String,
    /// The activity.
    pub activity_name: String,
    /// OCSF severity id.
    pub severity_id: i64,
    /// OCSF severity name.
    pub severity_name: String,
    /// The outcome.
    pub status_name: String,
    /// The one-line summary.
    pub message: String,
    /// Who made the record.
    pub vendor_name: String,
    /// The product that made it.
    pub product_name: String,
    /// The rule that found it.
    pub rule_id: String,
    /// That rule's name.
    pub rule_name: String,
    /// MITRE ATT&CK tactics.
    pub mitre_tactics: Vec<String>,
    /// MITRE ATT&CK techniques.
    pub mitre_techniques: Vec<String>,
    /// Who acted.
    pub principal_user: String,
    /// The host that acted.
    pub principal_host: String,
    /// The address it came from.
    pub principal_ip: String,
    /// The acting process.
    pub principal_process: String,
    /// The process the event is about.
    pub process_name: String,
    /// Its path.
    pub process_path: String,
    /// Its command line.
    pub process_command_line: String,
    /// Its parent.
    pub parent_process_name: String,
    /// Its parent's path.
    pub parent_process_path: String,
    /// Its parent's command line.
    pub parent_process_command_line: String,
    /// Who was acted on.
    pub target_user: String,
    /// The host acted on.
    pub target_host: String,
    /// The address it went to.
    pub target_ip: String,
    /// The port it went to.
    pub target_port: i64,
    /// The resource acted on.
    pub target_resource: String,
    /// The entities it names.
    pub observables: Vec<String>,
    /// The source's own fields.
    pub attributes: BTreeMap<String, String>,
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `readSecurityEventRecord`: a row of `SecurityEventItemV1`; `read_date` reads ClickHouse's dates.
pub fn read_security_event_record(
    row: &Value,
    read_date: impl Fn(&str) -> Option<DateTime<Utc>>,
) -> SecurityEventRecord {
    let text = |key: &str| row.get(key).map(text_of).unwrap_or_default();
    let number = |key: &str| text(key).trim().parse::<f64>().map_or(0, |n| n as i64);
    let texts = |key: &str| -> Vec<String> {
        row.get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(text_of)
            .filter(|text| !text.is_empty())
            .collect()
    };

    SecurityEventRecord {
        id: text("_id"),
        time: read_date(&text("time")).unwrap_or_default(),
        created_at: read_date(&text("createdAt")),
        event_uid: text("eventUid"),
        category_uid: number("categoryUid"),
        category_name: text("categoryName"),
        class_uid: number("classUid"),
        class_name: text("className"),
        activity_name: text("activityName"),
        severity_id: number("severityId"),
        severity_name: text("severityName"),
        status_name: text("statusName"),
        message: text("message"),
        vendor_name: text("vendorName"),
        product_name: text("productName"),
        rule_id: text("ruleId"),
        rule_name: text("ruleName"),
        mitre_tactics: texts("mitreTactics"),
        mitre_techniques: texts("mitreTechniques"),
        principal_user: text("principalUser"),
        principal_host: text("principalHost"),
        principal_ip: text("principalIp"),
        principal_process: text("principalProcess"),
        process_name: text("processName"),
        process_path: text("processPath"),
        process_command_line: text("processCommandLine"),
        parent_process_name: text("parentProcessName"),
        parent_process_path: text("parentProcessPath"),
        parent_process_command_line: text("parentProcessCommandLine"),
        target_user: text("targetUser"),
        target_host: text("targetHost"),
        target_ip: text("targetIp"),
        target_port: number("targetPort"),
        target_resource: text("targetResource"),
        observables: texts("observables"),
        attributes: row
            .get("attributes")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .map(|(key, value)| (key.clone(), text_of(value)))
            .collect(),
    }
}

/// An object of what is said, without what is empty (`compact`).
fn compact<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Object(
        values
            .into_iter()
            .filter(|(_, value)| match value {
                Value::Null => false,
                Value::String(text) => !text.is_empty(),
                Value::Array(items) => !items.is_empty(),
                Value::Object(object) => !object.is_empty(),
                _ => true,
            })
            .map(|(key, value)| (key.to_owned(), value))
            .collect::<Map<String, Value>>(),
    )
}

/// `validIpAddress`: an address as it is written, empty for anything else.
fn valid_ip_address(value: &str) -> String {
    let candidate = js_trim(value);

    if candidate.len() <= 64 && candidate.parse::<IpAddr>().is_ok() {
        candidate.to_owned()
    } else {
        String::new()
    }
}

fn unique_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let values = values.into_iter().map(js_trim);
    each_once(values.filter(|value| !value.is_empty()))
}

fn is_finding(record: &SecurityEventRecord) -> bool {
    record.category_uid == OCSF_FINDINGS_CATEGORY_UID
}

/// What the status says of how it went: `Some(true)` for a success, `Some(false)` for a failure.
fn outcome_of(record: &SecurityEventRecord) -> Option<bool> {
    match js_trim(&record.status_name).to_lowercase().as_str() {
        "success" | "allowed" => Some(true),
        "failure" | "blocked" | "denied" | "quarantined" => Some(false),
        _ => None,
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn port(record: &SecurityEventRecord) -> Value {
    if record.target_port > 0 {
        json!(record.target_port)
    } else {
        Value::Null
    }
}

fn first_said<'a>(first: &'a str, second: &'a str) -> &'a str {
    if first.is_empty() {
        second
    } else {
        first
    }
}

/// Seconds since 1970 as JavaScript writes them: whole, or with its milliseconds.
fn epoch_seconds(at: DateTime<Utc>) -> Value {
    let ms = at.timestamp_millis();

    if ms % 1000 == 0 {
        json!(ms / 1000)
    } else {
        json!(ms as f64 / 1000.0)
    }
}

/// The `action` of the Common Information Model: how a sign-in went, as its Authentication data
/// model has it, and what was done with any other event.
fn splunk_action(record: &SecurityEventRecord) -> &'static str {
    let is_sign_in = record.class_uid == OCSF_AUTHENTICATION_CLASS_UID;
    match (outcome_of(record), is_sign_in) {
        (Some(true), true) => "success",
        (Some(false), true) => "failure",
        (Some(true), false) => "allowed",
        (Some(false), false) => "blocked",
        (None, _) => "",
    }
}

/// `toSplunkHecEvent`: an event of Splunk's HTTP Event Collector, its fields named as the Common
/// Information Model names them.
pub fn to_splunk_hec_event(record: &SecurityEventRecord, index: &str, source_type: &str) -> Value {
    let source_ip = valid_ip_address(&record.principal_ip);
    let destination_ip = valid_ip_address(&record.target_ip);
    let vendor_product = [record.vendor_name.as_str(), record.product_name.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let event = compact([
        (
            "message",
            json!(js_prefix(&record.message, MAX_MESSAGE_LENGTH)),
        ),
        ("time", json!(iso(record.time))),
        ("oneuptime_event_id", json!(record.id)),
        ("event_uid", json!(record.event_uid)),
        ("class_name", json!(record.class_name)),
        ("category_name", json!(record.category_name)),
        ("activity_name", json!(record.activity_name)),
        ("status", json!(record.status_name)),
        ("action", json!(splunk_action(record))),
        ("severity", json!(record.severity_name.to_lowercase())),
        ("severity_id", json!(record.severity_id)),
        ("vendor", json!(record.vendor_name)),
        ("product", json!(record.product_name)),
        ("vendor_product", json!(vendor_product)),
        ("signature", json!(record.rule_name)),
        ("signature_id", json!(record.rule_id)),
        ("mitre_attack_tactics", json!(record.mitre_tactics)),
        ("mitre_attack_techniques", json!(record.mitre_techniques)),
        ("src_user", json!(record.principal_user)),
        ("src_host", json!(record.principal_host)),
        ("src_ip", json!(source_ip)),
        ("src", json!(first_said(&source_ip, &record.principal_host))),
        (
            "user",
            json!(first_said(&record.target_user, &record.principal_user)),
        ),
        ("dest_host", json!(record.target_host)),
        ("dest_ip", json!(destination_ip)),
        (
            "dest",
            json!(first_said(&destination_ip, &record.target_host)),
        ),
        ("dest_port", port(record)),
        ("object", json!(record.target_resource)),
        (
            "process",
            json!(first_said(
                &record.process_command_line,
                &record.process_name
            )),
        ),
        ("process_name", json!(record.process_name)),
        ("process_path", json!(record.process_path)),
        ("parent_process_name", json!(record.parent_process_name)),
        ("parent_process", json!(record.parent_process_command_line)),
        ("observables", json!(record.observables)),
        ("attributes", json!(record.attributes)),
    ]);

    compact([
        ("time", epoch_seconds(record.time)),
        (
            "host",
            json!(first_said(&record.principal_host, SIEM_EVENT_SOURCE)),
        ),
        ("source", json!(SIEM_EVENT_SOURCE)),
        ("sourcetype", json!(source_type)),
        ("index", json!(index)),
        ("event", event),
    ])
}

/// `toSentinelRecord`: a row of a Microsoft Sentinel workspace's custom table
/// (`SENTINEL_TABLE_COLUMNS`).
pub fn to_sentinel_record(record: &SecurityEventRecord) -> Value {
    compact([
        ("TimeGenerated", json!(iso(record.time))),
        ("EventId", json!(record.id)),
        ("EventUid", json!(record.event_uid)),
        ("ClassName", json!(record.class_name)),
        ("CategoryName", json!(record.category_name)),
        ("ActivityName", json!(record.activity_name)),
        ("Severity", json!(record.severity_name)),
        ("SeverityId", json!(record.severity_id)),
        ("Status", json!(record.status_name)),
        (
            "Message",
            json!(js_prefix(&record.message, MAX_MESSAGE_LENGTH)),
        ),
        ("VendorName", json!(record.vendor_name)),
        ("ProductName", json!(record.product_name)),
        ("RuleId", json!(record.rule_id)),
        ("RuleName", json!(record.rule_name)),
        ("MitreTactics", json!(record.mitre_tactics)),
        ("MitreTechniques", json!(record.mitre_techniques)),
        ("PrincipalUser", json!(record.principal_user)),
        ("PrincipalHost", json!(record.principal_host)),
        ("PrincipalIp", json!(record.principal_ip)),
        ("TargetUser", json!(record.target_user)),
        ("TargetHost", json!(record.target_host)),
        ("TargetIp", json!(record.target_ip)),
        ("TargetPort", port(record)),
        ("TargetResource", json!(record.target_resource)),
        ("ProcessName", json!(record.process_name)),
        ("ProcessCommandLine", json!(record.process_command_line)),
        ("ParentProcessName", json!(record.parent_process_name)),
        ("Observables", json!(record.observables)),
        ("Attributes", json!(record.attributes)),
    ])
}

fn ecs_category(record: &SecurityEventRecord) -> Option<&'static str> {
    let network = OCSF_NETWORK_ACTIVITY_CLASS_UID..OCSF_NETWORK_ACTIVITY_CLASS_UID + 100;

    if record.class_uid == OCSF_AUTHENTICATION_CLASS_UID {
        Some("authentication")
    } else if record.class_uid == OCSF_PROCESS_ACTIVITY_CLASS_UID {
        Some("process")
    } else if network.contains(&record.class_uid) {
        Some("network")
    } else if record.class_uid == OCSF_VULNERABILITY_FINDING_CLASS_UID {
        Some("vulnerability")
    } else if record.class_uid == OCSF_COMPLIANCE_FINDING_CLASS_UID {
        Some("configuration")
    } else {
        is_finding(record).then_some("intrusion_detection")
    }
}

/// What an event of `category` is there, by the types ECS expects in it.
fn ecs_types(record: &SecurityEventRecord, category: &str) -> Vec<&'static str> {
    let verdict = match js_trim(&record.status_name).to_lowercase().as_str() {
        "allowed" => Some("allowed"),
        "blocked" | "denied" | "quarantined" => Some("denied"),
        _ => None,
    };
    let is_connection = record.class_uid == OCSF_NETWORK_ACTIVITY_CLASS_UID
        && record.activity_name != neuvector::EXPOSURE_REPORT;
    let types = match category {
        "authentication" => match authentication_event_type(record) {
            UdmEventType::UserLogin => vec!["start"],
            UdmEventType::UserLogout => vec!["end"],
            _ => Vec::new(),
        },
        "process" => match process_activity_of(record) {
            ProcessActivityKind::Launch => vec!["start"],
            ProcessActivityKind::Terminate => vec!["end"],
            ProcessActivityKind::Open => vec!["access"],
            ProcessActivityKind::Inject | ProcessActivityKind::PrivilegeEscalation => {
                vec!["change"]
            }
            ProcessActivityKind::Other => Vec::new(),
        },
        "network" if is_connection => {
            let moment = match js_trim(&record.activity_name).to_lowercase().as_str() {
                "open" => Some("start"),
                "close" | "reset" => Some("end"),
                _ => None,
            };
            let types = [Some("connection"), moment, verdict];
            types.into_iter().flatten().collect()
        }
        "network" | "intrusion_detection" => verdict.into_iter().collect(),
        _ => Vec::new(),
    };
    if types.is_empty() {
        vec!["info"]
    } else {
        types
    }
}

/// `toEcsDocument`: an Elastic Common Schema document.
pub fn to_ecs_document(record: &SecurityEventRecord) -> Value {
    let source_ip = valid_ip_address(&record.principal_ip);
    let destination_ip = valid_ip_address(&record.target_ip);
    let addresses: Vec<String> = [&record.principal_ip, &record.target_ip]
        .into_iter()
        .chain(&record.observables)
        .map(|value| valid_ip_address(value))
        .collect();
    let category = ecs_category(record);
    let types = category.map(|category| ecs_types(record, category));
    let threat = if record.mitre_tactics.is_empty() && record.mitre_techniques.is_empty() {
        Value::Null
    } else {
        compact([
            ("framework", json!("MITRE ATT&CK")),
            ("tactic", compact([("name", json!(record.mitre_tactics))])),
            (
                "technique",
                compact([("id", json!(record.mitre_techniques))]),
            ),
        ])
    };
    // As text: the sources' own field names would grow the index's mapping without end.
    let attributes = if record.attributes.is_empty() {
        String::new()
    } else {
        json!(record.attributes).to_string()
    };

    compact([
        ("@timestamp", json!(iso(record.time))),
        (
            "message",
            json!(js_prefix(&record.message, MAX_MESSAGE_LENGTH)),
        ),
        ("ecs", json!({ "version": ECS_VERSION })),
        (
            "event",
            compact([
                (
                    "kind",
                    json!(if is_finding(record) { "alert" } else { "event" }),
                ),
                ("category", json!(Vec::from_iter(category))),
                ("type", json!(types)),
                ("action", json!(record.activity_name)),
                (
                    "outcome",
                    json!(match outcome_of(record) {
                        Some(true) => "success",
                        Some(false) => "failure",
                        None => "unknown",
                    }),
                ),
                ("severity", json!(record.severity_id)),
                ("id", json!(record.event_uid)),
                (
                    "created",
                    json!(record.created_at.map(iso).unwrap_or_default()),
                ),
                ("dataset", json!("oneuptime.security")),
                ("module", json!(SIEM_EVENT_SOURCE)),
                ("provider", json!(record.product_name)),
            ]),
        ),
        (
            "rule",
            compact([
                ("id", json!(record.rule_id)),
                ("name", json!(record.rule_name)),
            ]),
        ),
        ("threat", threat),
        (
            "user",
            compact([
                ("name", json!(record.principal_user)),
                ("target", compact([("name", json!(record.target_user))])),
            ]),
        ),
        ("host", compact([("name", json!(record.principal_host))])),
        ("source", compact([("ip", json!(source_ip))])),
        (
            "destination",
            compact([
                ("ip", json!(destination_ip)),
                ("domain", json!(record.target_host)),
                ("port", port(record)),
            ]),
        ),
        (
            "process",
            compact([
                ("name", json!(record.process_name)),
                ("executable", json!(record.process_path)),
                ("command_line", json!(record.process_command_line)),
                (
                    "parent",
                    compact([
                        ("name", json!(record.parent_process_name)),
                        ("executable", json!(record.parent_process_path)),
                        ("command_line", json!(record.parent_process_command_line)),
                    ]),
                ),
            ]),
        ),
        (
            "observer",
            compact([
                ("vendor", json!(record.vendor_name)),
                ("product", json!(record.product_name)),
            ]),
        ),
        (
            "related",
            compact([
                (
                    "ip",
                    json!(unique_values(addresses.iter().map(String::as_str))),
                ),
                (
                    "user",
                    json!(unique_values([
                        record.principal_user.as_str(),
                        record.target_user.as_str()
                    ])),
                ),
                (
                    "hosts",
                    json!(unique_values([
                        record.principal_host.as_str(),
                        record.target_host.as_str()
                    ])),
                ),
            ]),
        ),
        (
            "oneuptime",
            compact([
                ("event_id", json!(record.id)),
                ("class_name", json!(record.class_name)),
                ("category_name", json!(record.category_name)),
                ("severity", json!(record.severity_name)),
                ("status", json!(record.status_name)),
                ("resource", json!(record.target_resource)),
                ("observables", json!(record.observables)),
                ("attributes", json!(attributes)),
            ]),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<DateTime<Utc>> {
        DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.with_timezone(&Utc))
    }

    fn record() -> SecurityEventRecord {
        read_security_event_record(
            &json!({
                "_id": "e-1",
                "time": "2026-10-27T10:00:00.250Z",
                "createdAt": "2026-10-27T10:00:05Z",
                "eventUid": "uid-1",
                "categoryUid": 2,
                "categoryName": "Findings",
                "classUid": 2004,
                "className": "Detection Finding",
                "severityId": "4",
                "severityName": "High",
                "statusName": "Blocked",
                "message": "Brute force",
                "vendorName": "OneUptime",
                "productName": "OneUptime Detections",
                "ruleName": "SSH brute force",
                "mitreTechniques": ["T1110"],
                "principalIp": "203.0.113.7",
                "targetHost": "web-01",
                "targetIp": "not an address",
                "targetPort": 22,
                "observables": ["203.0.113.7", "web-01"],
                "attributes": { "a.b": "1" },
            }),
            at,
        )
    }

    #[test]
    fn splunk_gets_cim_names_and_nothing_that_is_empty() {
        assert_eq!(
            to_splunk_hec_event(&record(), "security", "oneuptime:security"),
            json!({
                "time": 1_793_095_200.25,
                "host": "oneuptime",
                "source": "oneuptime",
                "sourcetype": "oneuptime:security",
                "index": "security",
                "event": {
                    "message": "Brute force",
                    "time": "2026-10-27T10:00:00.250Z",
                    "oneuptime_event_id": "e-1",
                    "event_uid": "uid-1",
                    "class_name": "Detection Finding",
                    "category_name": "Findings",
                    "status": "Blocked",
                    "action": "blocked",
                    "severity": "high",
                    "severity_id": 4,
                    "vendor": "OneUptime",
                    "product": "OneUptime Detections",
                    "vendor_product": "OneUptime OneUptime Detections",
                    "signature": "SSH brute force",
                    "mitre_attack_techniques": ["T1110"],
                    "src_ip": "203.0.113.7",
                    "src": "203.0.113.7",
                    "dest_host": "web-01",
                    "dest": "web-01",
                    "dest_port": 22,
                    "observables": ["203.0.113.7", "web-01"],
                    "attributes": { "a.b": "1" },
                }
            })
        );
        assert!(to_splunk_hec_event(&record(), "", "x")
            .get("index")
            .is_none());
    }

    /// Splunk's Authentication data model counts failed sign-ins by the word `failure` (#19206).
    #[test]
    fn splunk_reads_how_a_sign_in_went_and_what_was_done_with_any_other_event() {
        for (class_uid, status, action) in [
            (3002, "Success", json!("success")),
            (3002, "Failure", json!("failure")),
            (3002, "Blocked", json!("failure")),
            (3002, "Unknown", Value::Null),
            (4001, "Success", json!("allowed")),
            (4001, "Blocked", json!("blocked")),
            (2004, "Quarantined", json!("blocked")),
        ] {
            let sent = to_splunk_hec_event(
                &SecurityEventRecord {
                    class_uid,
                    status_name: status.to_string(),
                    ..record()
                },
                "",
                "oneuptime:security",
            );
            assert_eq!(sent["event"]["action"], action, "{class_uid} {status}");
        }
    }

    #[test]
    fn sentinel_gets_its_tables_columns() {
        let row = to_sentinel_record(&record());
        assert_eq!(row["TimeGenerated"], json!("2026-10-27T10:00:00.250Z"));
        assert_eq!(row["SeverityId"], json!(4));
        // As written: the table's column is text.
        assert_eq!(row["TargetIp"], json!("not an address"));
        assert_eq!(row["TargetPort"], json!(22));
        assert!(row.get("PrincipalUser").is_none());
    }

    #[test]
    fn elastic_gets_an_ecs_alert_with_its_attributes_as_text() {
        let document = to_ecs_document(&record());
        assert_eq!(
            document["event"],
            json!({
                "kind": "alert",
                "category": ["intrusion_detection"],
                "type": ["denied"],
                "outcome": "failure",
                "severity": 4,
                "id": "uid-1",
                "created": "2026-10-27T10:00:05.000Z",
                "dataset": "oneuptime.security",
                "module": "oneuptime",
                "provider": "OneUptime Detections",
            })
        );
        assert_eq!(
            document["threat"],
            json!({ "framework": "MITRE ATT&CK", "technique": { "id": ["T1110"] } })
        );
        assert_eq!(
            document["destination"],
            json!({ "domain": "web-01", "port": 22 })
        );
        assert_eq!(
            document["related"],
            json!({ "ip": ["203.0.113.7"], "hosts": ["web-01"] })
        );
        assert_eq!(
            document["oneuptime"]["attributes"],
            json!("{\"a.b\":\"1\"}")
        );
        assert!(document.get("process").is_none());
    }

    /// Who counts intrusion detections in Elastic Security counts no vulnerability scan and no
    /// compliance check with them (#18745).
    #[test]
    fn a_finding_has_the_category_ecs_has_for_its_kind() {
        for (class_uid, category) in [
            (2002, "vulnerability"),
            (2003, "configuration"),
            (2004, "intrusion_detection"),
            (2005, "intrusion_detection"),
        ] {
            let document = to_ecs_document(&SecurityEventRecord {
                class_uid,
                ..record()
            });
            assert_eq!(document["event"]["kind"], json!("alert"), "{class_uid}");
            assert_eq!(
                document["event"]["category"],
                json!([category]),
                "{class_uid}"
            );
        }
    }

    /// The types that ECS expects in each category (#19206).
    #[test]
    fn elastic_gets_the_type_of_each_event() {
        for (class_uid, activity, status, types) in [
            (3002, "Logon", "Failure", json!(["start"])),
            (3002, "Logoff", "Success", json!(["end"])),
            (3002, "User.Password.Reset", "", json!(["info"])),
            (1007, "Launch", "", json!(["start"])),
            (1007, "Terminate", "", json!(["end"])),
            (1007, "Open", "", json!(["access"])),
            (1007, "Inject", "", json!(["change"])),
            (1007, "Other", "", json!(["info"])),
            (4001, "Open", "Success", json!(["connection", "start"])),
            (4001, "Close", "Success", json!(["connection", "end"])),
            (4001, "Traffic", "Blocked", json!(["connection", "denied"])),
            (4001, "Exposure.Report", "", json!(["info"])),
            (4002, "Get", "Allowed", json!(["allowed"])),
            (4003, "Query", "Success", json!(["info"])),
            (2004, "Create", "Quarantined", json!(["denied"])),
            (2004, "Create", "Detected", json!(["info"])),
            (2002, "Create", "Blocked", json!(["info"])),
            (2003, "Create", "Failure", json!(["info"])),
            // A type says nothing without a category, and ECS has none for it.
            (6003, "Create", "Success", Value::Null),
        ] {
            let event = SecurityEventRecord {
                category_uid: class_uid / 1000,
                class_uid,
                activity_name: activity.to_string(),
                status_name: status.to_string(),
                ..record()
            };
            let document = to_ecs_document(&event);
            assert_eq!(
                document["event"]["type"], types,
                "{class_uid} {activity} {status}"
            );
        }
    }
}
