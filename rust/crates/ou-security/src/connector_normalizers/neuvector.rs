//! NeuVector (SUSE Security) events as OCSF security events (`NeuVectorNormalizer.ts`, #11811).
//!
//! Reads every JSON payload NeuVector v5.7.0 emits through its JSON webhook and its JSON syslog
//! or stdout log exporter:
//!
//! - Threat (DPI/IDS/WAF/DLP attack) -> Detection Finding (2004);
//! - Violation (Zero-Trust network policy violation) -> Detection Finding (2004);
//! - Incident (runtime process, privilege escalation, file access, tunnel or package anomaly) ->
//!   Detection Finding (2004); `Container.Quarantined` / `Container.Unquarantined` -> an
//!   Informational containment lifecycle event, which never opens a case (no loops);
//! - Vulnerability scan report -> Vulnerability Finding (2002), with CVE counts and ids so
//!   analysts can search CVEs and Entity Risk scores affected nodes;
//! - Compliance violation (CIS benchmarks) -> Compliance Finding (2003);
//! - Admission control -> Detection Finding (2004) when denied or a violation, Compliance Finding
//!   (2003), Informational, when allowed;
//! - Exposure report -> Network Activity (4001), Informational, summarizing exposed routes;
//! - Operational events (`Container.Start`, `User.Login`...) -> Authentication (3002),
//!   Application Lifecycle (6002) or Base Event (0), Informational.
//!
//! Every event is tied back to OneUptime's Kubernetes and host inventory: `host_name` is the
//! principal and target host (matching Host and `k8s.node.name`), the cluster is kept in the
//! observables (matching `k8s.cluster.name`), and container or pod workloads are stamped under
//! `neuvector.workload.entity` (`<namespace>/<workload_name>`), so cases and quarantine playbooks
//! act on the workload, never the whole node.

use super::event_of;
use crate::log_parsers::helpers::{
    build_observables, content_hash_event_uid, parse_event_time, payload_attributes, read_number,
    read_string, read_string_array, read_value, source_time_or_now,
};
use crate::log_parsers::js::{js_lower, js_number_to_string, js_trim};
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::{NormalizedEvent, StoredTimeRange};
use chrono::{DateTime, SecondsFormat, Utc};
use regex_automata::meta::Regex;
use serde_json::{Map, Value};
use std::sync::LazyLock;

/// Who makes the record (`NEUVECTOR_VENDOR_NAME`).
pub const VENDOR_NAME: &str = "NeuVector";
/// The product its events are stored under (`NEUVECTOR_PRODUCT_NAME`).
pub const PRODUCT_NAME: &str = "NeuVector";

/// A Detection Finding.
pub const DETECTION_FINDING_CLASS_UID: i32 = 2004;
/// A Vulnerability Finding.
pub const VULNERABILITY_FINDING_CLASS_UID: i32 = 2002;
/// A Compliance Finding.
pub const COMPLIANCE_FINDING_CLASS_UID: i32 = 2003;
/// An Authentication.
pub const AUTHENTICATION_CLASS_UID: i32 = 3002;
/// A Network Activity.
pub const NETWORK_ACTIVITY_CLASS_UID: i32 = 4001;
/// An Application Lifecycle.
pub const APP_LIFECYCLE_CLASS_UID: i32 = 6002;
/// A Base Event.
pub const BASE_EVENT_CLASS_UID: i32 = 0;

const DETECTION_FINDING: (i32, &str) = (DETECTION_FINDING_CLASS_UID, "Detection Finding");

/// The attribute carrying the container or pod workload (`NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE`).
pub const NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE: &str = "neuvector.workload.entity";
/// The attribute carrying the event's kind (`NEUVECTOR_EVENT_KIND_ATTRIBUTE`).
pub const NEUVECTOR_EVENT_KIND_ATTRIBUTE: &str = "neuvector.event_kind";

/// The report about what a cluster exposes, by the name NeuVector gives it: it is about no
/// connection.
pub(crate) const EXPOSURE_REPORT: &str = "Exposure.Report";
/// What NeuVector calls the end of a session of one of its users.
pub(crate) const SIGN_OUTS: [&str; 2] = ["User.Logout", "User.Timeout"];
/// What it calls everything about its users that is no sign-in and no sign-out.
pub(crate) const NO_SIGN_INS: [&str; 4] = [
    "User.Login.Unblocked",
    "User.Password.Alert",
    "User.Password.Reset",
    "User.Resource.Access.Denied",
];

/// The most CVE ids kept per severity in the attributes.
pub const NEUVECTOR_MAX_CVES_IN_ATTRIBUTES: usize = 50;
/// The most CVE ids kept in the observables.
pub const NEUVECTOR_MAX_CVES_IN_OBSERVABLES: usize = 25;
/// The most exposure summary items kept.
pub const NEUVECTOR_MAX_EXPOSURE_ITEMS: usize = 30;

/// What a NeuVector event is (`NeuVectorEventKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeuVectorEventKind {
    /// A DPI/IDS/WAF/DLP attack.
    Threat,
    /// A network policy violation.
    Violation,
    /// A runtime incident.
    Incident,
    /// A quarantine lifecycle event.
    Containment,
    /// A vulnerability scan report.
    VulnerabilityReport,
    /// A compliance violation.
    Compliance,
    /// An admission control audit.
    AdmissionControl,
    /// An exposure report.
    ExposureReport,
    /// An operational event.
    Event,
}

impl NeuVectorEventKind {
    /// As the attribute holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Threat => "threat",
            Self::Violation => "violation",
            Self::Incident => "incident",
            Self::Containment => "containment",
            Self::VulnerabilityReport => "vulnerability-report",
            Self::Compliance => "compliance",
            Self::AdmissionControl => "admission-control",
            Self::ExposureReport => "exposure-report",
            Self::Event => "event",
        }
    }
}

/// NeuVector's synthetic endpoints, which are no container workloads.
const SYNTHETIC_WORKLOADS: [&str; 5] = ["external", "nodes", "workload", "host", "unknown"];
const CONTAINMENT_EVENT_NAMES: [&str; 2] = ["Container.Quarantined", "Container.Unquarantined"];
const INCIDENT_NAMES: [&str; 14] = [
    "Host.Privilege.Escalation",
    "Container.Privilege.Escalation",
    "Host.Suspicious.Process",
    "Container.Suspicious.Process",
    "Host.FileAccess.Violation",
    "Container.FileAccess.Violation",
    "Host.Package.Updated",
    "Container.Package.Updated",
    "Host.Tunnel.Detected",
    "Container.Tunnel.Detected",
    "Process.Profile.Violation",
    "Host.Process.Violation",
    "Container.Quarantined",
    "Container.Unquarantined",
];
const VULNERABILITY_REPORT_NAMES: [&str; 4] = [
    "Container.Scan.Report",
    "Host.Scan.Report",
    "Registry.Scan.Report",
    "Platform.Scan.Report",
];
const COMPLIANCE_NAMES: [&str; 9] = [
    "Compliance.Container.Violation",
    "Compliance.ContainerFile.Violation",
    "Compliance.Host.Violation",
    "Compliance.Image.Violation",
    "Compliance.ContainerCustomCheck.Violation",
    "Compliance.HostCustomCheck.Violation",
    "Docker.CIS.Benchmark.Failed",
    "Kubenetes.CIS.Benchmark.Failed",
    "Kubernetes.CIS.Benchmark.Failed",
];
const ADMISSION_NAMES: [&str; 3] = [
    "Admission.Control.Allowed",
    "Admission.Control.Violation",
    "Admission.Control.Denied",
];
const SYSLOG_NOTIFICATIONS: [&str; 6] = [
    "threat",
    "violation",
    "incident",
    "audit",
    "event",
    "exposure",
];

/// The tactics and techniques of an incident by its name (`NEUVECTOR_INCIDENT_MITRE`).
const INCIDENT_MITRE: [(&str, &[&str], &[&str]); 12] = [
    (
        "Container.Privilege.Escalation",
        &["TA0004"],
        &["T1611", "T1068"],
    ),
    ("Host.Privilege.Escalation", &["TA0004"], &["T1068"]),
    ("Container.Suspicious.Process", &["TA0002"], &["T1059"]),
    ("Host.Suspicious.Process", &["TA0002"], &["T1059"]),
    ("Process.Profile.Violation", &["TA0002"], &["T1059"]),
    ("Host.Process.Violation", &["TA0002"], &["T1059"]),
    ("Container.FileAccess.Violation", &["TA0009"], &["T1005"]),
    ("Host.FileAccess.Violation", &["TA0009"], &["T1005"]),
    ("Container.Tunnel.Detected", &["TA0011"], &["T1572"]),
    ("Host.Tunnel.Detected", &["TA0011"], &["T1572"]),
    ("Container.Package.Updated", &["TA0003"], &["T1072"]),
    ("Host.Package.Updated", &["TA0003"], &["T1072"]),
];

/// A threat's tactics and techniques by what its name and sensor say, first match wins
/// (`inferThreatMitre`).
const THREAT_PATTERNS: [(&str, &str, &str); 7] = [
    (
        r"sql|xss|rce|remote\.code|struts|log4j|shellshock|injection|deserial|cve-",
        "TA0001",
        "T1190",
    ),
    (r"ddos|dos|flood|slowloris|syn\.flood", "TA0040", "T1498"),
    (
        r"dns\.tunnel|tunnel|c2|beacon|botnet|backdoor",
        "TA0011",
        "T1572",
    ),
    (r"scan|sweep|recon|probe|enumerat", "TA0007", "T1046"),
    (r"brute|ssh\.|rdp\.|password|credential", "TA0006", "T1110"),
    (r"dlp|exfil|credit\.card|ssn|secret", "TA0010", "T1041"),
    (
        r"reverse\.shell|webshell|exec|bash|sh\.|command",
        "TA0002",
        "T1059",
    ),
];

static COMPILED_THREAT_PATTERNS: LazyLock<Vec<(Option<Regex>, &'static str, &'static str)>> =
    LazyLock::new(|| {
        THREAT_PATTERNS
            .iter()
            .map(|(pattern, tactic, technique)| (Regex::new(pattern).ok(), *tactic, *technique))
            .collect()
    });

/// Whether every threat pattern compiled: what a test holds them to.
#[cfg(any(test, feature = "testkit"))]
pub fn threat_patterns_compile() -> bool {
    COMPILED_THREAT_PATTERNS
        .iter()
        .all(|(pattern, _, _)| pattern.is_some())
}

type Mitre = (Vec<String>, Vec<String>);

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

fn infer_threat_mitre(name: &str, sensor: &str) -> Mitre {
    let combined = js_lower(&format!("{name} {sensor}"));
    COMPILED_THREAT_PATTERNS
        .iter()
        .find(|(pattern, _, _)| {
            pattern
                .as_ref()
                .is_some_and(|pattern| pattern.is_match(&combined))
        })
        .map_or((Vec::new(), Vec::new()), |(_, tactic, technique)| {
            (vec![(*tactic).to_string()], vec![(*technique).to_string()])
        })
}

/// A workload as NeuVector names it (`NeuVectorWorkloadInfo`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Workload {
    id: String,
    name: String,
    domain: String,
    image: String,
    service: String,
    entity: String,
}

fn is_synthetic_workload(value: &str) -> bool {
    let lower = js_lower(js_trim(value));
    lower.is_empty() || SYNTHETIC_WORKLOADS.contains(&lower.as_str())
}

/// A container or pod workload as a clean Container entity value (`formatNeuVectorWorkloadEntity`):
/// `<namespace>/<workload_name>` in Kubernetes, `<workload_name>` on standalone Docker, or the
/// workload's id when it has no name; empty for NeuVector's synthetic endpoints.
pub fn format_neuvector_workload_entity(domain: &str, name: &str, id: &str) -> String {
    let (domain, name, id) = (js_trim(domain), js_trim(name), js_trim(id));
    if is_synthetic_workload(name) && is_synthetic_workload(id) {
        return String::new();
    }
    let name = if is_synthetic_workload(name) {
        ""
    } else {
        name
    };
    let id = if is_synthetic_workload(id) { "" } else { id };
    if !name.is_empty() {
        if !domain.is_empty() && !js_lower(name).starts_with(&format!("{}/", js_lower(domain))) {
            return format!("{domain}/{name}");
        }
        return name.to_string();
    }
    id.to_string()
}

/// The workload of `prefix`'s keys (`readWorkloadInfo`).
fn read_workload(payload: &JsObject, keys: [&str; 5]) -> Workload {
    let [id, name, domain, image, service] = keys.map(|key| trimmed(payload, key));
    let entity = format_neuvector_workload_entity(&domain, &name, &id);
    Workload {
        id: if is_synthetic_workload(&id) {
            String::new()
        } else {
            id
        },
        name: if is_synthetic_workload(&name) {
            String::new()
        } else {
            name
        },
        domain,
        image,
        service,
        entity,
    }
}

fn trimmed(payload: &JsObject, path: &str) -> String {
    js_trim(&read_string(payload, path)).to_string()
}

/// NeuVector's level or severity as OCSF's (`mapNeuVectorSeverityText`).
fn severity_of(value: &str) -> Option<OcsfSeverity> {
    match js_lower(js_trim(value)).as_str() {
        "critical" | "emergency" | "alert" => Some(OcsfSeverity::Critical),
        "high" | "error" | "err" => Some(OcsfSeverity::High),
        "medium" | "warning" | "warn" => Some(OcsfSeverity::Medium),
        "low" | "notice" => Some(OcsfSeverity::Low),
        "info" | "informational" | "debug" => Some(OcsfSeverity::Informational),
        _ => None,
    }
}

/// What NeuVector did, as the event's outcome (`mapNeuVectorActionToStatus`).
fn status_of(action: &str) -> String {
    match js_lower(js_trim(action)).as_str() {
        "deny" | "denied" | "block" | "blocked" | "reset" | "drop" => "Blocked".to_string(),
        "allow" | "allowed" => "Allowed".to_string(),
        "alert" | "violate" | "monitor" => "Alerted".to_string(),
        _ => js_trim(action).to_string(),
    }
}

/// When NeuVector reported it, or when OneUptime read it if it does not say (`readEventTime`).
fn event_time(payload: &JsObject) -> (DateTime<Utc>, StoredTimeRange) {
    source_time_or_now(
        parse_event_time(read_value(payload, "reported_at"))
            .or_else(|| parse_event_time(read_value(payload, "reported_timestamp"))),
        false,
    )
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn cluster_of(payload: &JsObject) -> String {
    let cluster = trimmed(payload, "cluster_name");
    if cluster.is_empty() {
        trimmed(payload, "cluster")
    } else {
        cluster
    }
}

/// A stable id of what NeuVector gives none (`neuVectorEventUid`).
fn event_uid(prefix: &str, seed: &str) -> String {
    let mut object = JsObject::new();
    object.insert("prefix".to_string(), JsValue::String(prefix.to_string()));
    object.insert("seed".to_string(), JsValue::String(seed.to_string()));
    let hash = content_hash_event_uid(&object);
    format!("{prefix}:{}", hash.strip_prefix("sha256:").unwrap_or(&hash))
}

/// `readNumber(a) || readNumber(b) || 0`: the first that is a number other than zero.
fn first_number(payload: &JsObject, paths: &[&str]) -> f64 {
    paths
        .iter()
        .filter_map(|path| read_number(payload, path))
        .find(|number| *number != 0.0)
        .unwrap_or(0.0)
}

fn port_of(number: f64) -> i32 {
    if number.is_finite() && number.abs() <= f64::from(i32::MAX) {
        // In range, as checked.
        number as i32
    } else {
        0
    }
}

fn first_said(values: &[&str]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .map(|value| (*value).to_string())
        .unwrap_or_default()
}

type Attributes = Map<String, Value>;

fn set(attributes: &mut Attributes, key: &str, value: impl Into<String>) {
    attributes.insert(key.to_string(), Value::String(value.into()));
}

/// The workload's attributes under `prefix` (`writeWorkloadAttributes`).
fn write_workload(attributes: &mut Attributes, prefix: &str, workload: &Workload) {
    if !workload.entity.is_empty() {
        let key = if prefix == "neuvector.workload" {
            NEUVECTOR_WORKLOAD_ENTITY_ATTRIBUTE.to_string()
        } else {
            format!("{prefix}.entity")
        };
        set(attributes, &key, workload.entity.clone());
    }
    for (key, value) in [
        ("id", &workload.id),
        ("name", &workload.name),
        ("domain", &workload.domain),
        ("image", &workload.image),
        ("service", &workload.service),
    ] {
        if !value.is_empty() {
            set(attributes, &format!("{prefix}.{key}"), value.clone());
        }
    }
}

/// Every field, and what OneUptime's inventory is matched by (`baseAttributes`).
fn base_attributes(
    payload: &JsObject,
    kind: NeuVectorEventKind,
    cluster: &str,
    host_name: &str,
) -> Attributes {
    let mut attributes = payload_attributes(payload);
    set(
        &mut attributes,
        NEUVECTOR_EVENT_KIND_ATTRIBUTE,
        kind.as_str(),
    );
    if !cluster.is_empty() {
        set(&mut attributes, "neuvector.cluster", cluster);
        set(&mut attributes, "k8s.cluster.name", cluster);
    }
    if !host_name.is_empty() {
        set(&mut attributes, "neuvector.host.name", host_name);
        set(&mut attributes, "k8s.node.name", host_name);
    }
    for (key, path) in [
        ("neuvector.host.id", "host_id"),
        ("neuvector.enforcer.name", "enforcer_name"),
        ("neuvector.group", "group"),
    ] {
        let value = trimmed(payload, path);
        if !value.is_empty() {
            set(&mut attributes, key, value);
        }
    }
    attributes
}

fn is_number(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Number(_)))
}

fn is_string(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::String(_)))
}

fn is_array(value: Option<&JsValue>) -> bool {
    matches!(value, Some(JsValue::Array(_)))
}

/// Whether a JSON payload is a NeuVector webhook or syslog JSON event (`isNeuVectorEvent`):
/// NeuVector's common log fields plus a structure only NeuVector writes, never an OCSF event, a
/// CrowdSec alert or any JSON.
pub fn is_neuvector_event(payload: &JsObject) -> bool {
    let get = |key: &str| payload.get(key);
    // OCSF and CrowdSec have their own unambiguous dialects.
    if is_number(get("class_uid"))
        || (is_string(get("scenario")) && matches!(get("source"), Some(JsValue::Object(_))))
    {
        return false;
    }
    if !(is_string(get("reported_at")) || is_number(get("reported_timestamp"))) {
        return false;
    }
    let notification = js_lower(js_trim(&read_string(payload, "notification")));
    if !notification.is_empty() && SYSLOG_NOTIFICATIONS.contains(&notification.as_str()) {
        return true;
    }
    if is_string(get("enforcer_id")) || is_string(get("enforcer_name")) {
        return true;
    }
    let any_string = |keys: &[&str]| keys.iter().any(|key| is_string(get(key)));
    if is_number(get("threat_id"))
        && any_string(&[
            "client_ip",
            "server_ip",
            "client_workload_id",
            "server_workload_id",
        ])
    {
        return true;
    }
    if is_string(get("policy_action"))
        && any_string(&["client_id", "server_id", "client_name", "server_name"])
    {
        return true;
    }
    let name = trimmed(payload, "name");
    let name = name.as_str();
    if !name.is_empty()
        && (INCIDENT_NAMES.contains(&name)
            || VULNERABILITY_REPORT_NAMES.contains(&name)
            || COMPLIANCE_NAMES.contains(&name)
            || ADMISSION_NAMES.contains(&name)
            || (name == EXPOSURE_REPORT && is_array(get("entries"))))
    {
        return true;
    }
    if is_string(get("workload_id"))
        && (any_string(&[
            "workload_domain",
            "workload_image",
            "workload_service",
            "cluster_name",
            "cluster",
        ]) || is_number(get("response_rule_id")))
    {
        return true;
    }
    is_number(get("critical_vul_cnt"))
        && is_number(get("high_vul_cnt"))
        && any_string(&["cvedb_version", "cluster_name", "cluster"])
}

/// What kind of NeuVector event a payload is (`classifyNeuVectorEvent`).
pub fn classify_neuvector_event(payload: &JsObject) -> NeuVectorEventKind {
    let get = |key: &str| payload.get(key);
    let name = trimmed(payload, "name");
    let name = name.as_str();
    let notification = js_lower(js_trim(&read_string(payload, "notification")));
    let any_string = |keys: &[&str]| keys.iter().any(|key| is_string(get(key)));

    if name == EXPOSURE_REPORT || (notification == "exposure" && is_array(get("entries"))) {
        return NeuVectorEventKind::ExposureReport;
    }
    if CONTAINMENT_EVENT_NAMES.contains(&name) {
        return NeuVectorEventKind::Containment;
    }
    if VULNERABILITY_REPORT_NAMES.contains(&name)
        || is_number(get("critical_vul_cnt"))
        || is_number(get("high_vul_cnt"))
        || is_array(get("critical_vuls"))
        || is_array(get("high_vuls"))
    {
        return NeuVectorEventKind::VulnerabilityReport;
    }
    if ADMISSION_NAMES.contains(&name) {
        return NeuVectorEventKind::AdmissionControl;
    }
    if COMPLIANCE_NAMES.contains(&name) {
        return NeuVectorEventKind::Compliance;
    }
    let threat_id = read_number(payload, "threat_id");
    if notification == "threat"
        || threat_id.is_some_and(|id| id > 0.0)
        || (is_string(get("sensor"))
            && is_string(get("severity"))
            && any_string(&["client_ip", "server_ip"]))
    {
        return NeuVectorEventKind::Threat;
    }
    if notification == "violation"
        || (is_string(get("policy_action"))
            && any_string(&["client_id", "server_id", "client_name", "server_name"]))
    {
        return NeuVectorEventKind::Violation;
    }
    if notification == "incident"
        || INCIDENT_NAMES.contains(&name)
        || ["proc_name", "proc_path", "file_path"]
            .iter()
            .any(|key| !read_string(payload, key).is_empty())
    {
        return NeuVectorEventKind::Incident;
    }
    NeuVectorEventKind::Event
}

/// Whether a normalized NeuVector event is an active runtime detection, which opens a case at the
/// connection's Open Cases From (`isDetection`): vulnerability reports and compliance findings add
/// to Entity Risk without a case each; quarantine lifecycle events, allowed admission audits,
/// exposure reports and operational events never open one.
pub fn is_detection(event: &NormalizedEvent) -> bool {
    let kind = event
        .attributes
        .get(NEUVECTOR_EVENT_KIND_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("");
    let never = [
        NeuVectorEventKind::Containment,
        NeuVectorEventKind::VulnerabilityReport,
        NeuVectorEventKind::Compliance,
        NeuVectorEventKind::ExposureReport,
        NeuVectorEventKind::Event,
    ];
    if never.iter().any(|never| never.as_str() == kind) {
        return false;
    }
    event.class_uid == DETECTION_FINDING_CLASS_UID
        && event.severity_name != OcsfSeverity::Informational.as_str()
}

/// What every NeuVector event starts as.
fn event(
    class: (i32, &str),
    severity: OcsfSeverity,
    (time, stored_time_range): (DateTime<Utc>, StoredTimeRange),
) -> NormalizedEvent {
    let mut event = event_of(class, severity);
    event.time = time;
    event.stored_time_range = stored_time_range;
    event.vendor_name = VENDOR_NAME.to_string();
    event.product_name = PRODUCT_NAME.to_string();
    event
}

/// A NeuVector payload as the security event OneUptime keeps; none for what is no NeuVector event
/// (`normalize`).
pub fn normalize(payload: &JsObject) -> Option<NormalizedEvent> {
    if !is_neuvector_event(payload) {
        return None;
    }
    let kind = classify_neuvector_event(payload);
    Some(match kind {
        NeuVectorEventKind::Threat => normalize_threat(payload),
        NeuVectorEventKind::Violation => normalize_violation(payload),
        NeuVectorEventKind::Incident | NeuVectorEventKind::Containment => {
            normalize_incident(payload, kind)
        }
        NeuVectorEventKind::VulnerabilityReport => normalize_vulnerability_report(payload),
        NeuVectorEventKind::Compliance => normalize_compliance(payload),
        NeuVectorEventKind::AdmissionControl => normalize_admission_control(payload),
        NeuVectorEventKind::ExposureReport => normalize_exposure_report(payload),
        NeuVectorEventKind::Event => normalize_operational_event(payload),
    })
}

fn normalize_threat(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[trimmed(payload, "name").as_str(), "Threat"]);
    let sensor = trimmed(payload, "sensor");
    let action = trimmed(payload, "action");
    let target_side = js_lower(&trimmed(payload, "target"));
    let message = trimmed(payload, "message");
    let application = trimmed(payload, "application");
    let client = read_workload(
        payload,
        [
            "client_workload_id",
            "client_workload_name",
            "client_workload_domain",
            "client_workload_image",
            "client_workload_service",
        ],
    );
    let server = read_workload(
        payload,
        [
            "server_workload_id",
            "server_workload_name",
            "server_workload_domain",
            "server_workload_image",
            "server_workload_service",
        ],
    );
    let client_ip = trimmed(payload, "client_ip");
    let server_ip = trimmed(payload, "server_ip");
    let client_port = first_number(payload, &["client_port"]);
    let server_port = first_number(payload, &["server_port", "server_conn_port"]);

    // The cluster workload the threat targets or comes from.
    let attacked_client = target_side == "client";
    let primary = if attacked_client {
        if client.entity.is_empty() {
            &server
        } else {
            &client
        }
    } else if server.entity.is_empty() {
        &client
    } else {
        &server
    };
    let (principal_ip, target_ip, target_port) = if attacked_client {
        (&server_ip, &client_ip, client_port)
    } else {
        (&client_ip, &server_ip, server_port)
    };
    let severity = severity_of(&read_string(payload, "severity"))
        .or_else(|| severity_of(&read_string(payload, "level")))
        .unwrap_or(OcsfSeverity::High);
    let (tactics, techniques) = infer_threat_mitre(&name, &sensor);

    let mut attributes = base_attributes(payload, NeuVectorEventKind::Threat, &cluster, &host_name);
    if !primary.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", primary);
    }
    if !client.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.client", &client);
    }
    if !server.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.server", &server);
    }
    if !sensor.is_empty() {
        set(&mut attributes, "neuvector.sensor", sensor.clone());
    }
    if !application.is_empty() {
        set(&mut attributes, "neuvector.application", application);
    }

    let threat_id = read_number(payload, "threat_id");
    let raw_id = trimmed(payload, "id");
    let uid = if raw_id.is_empty() {
        event_uid(
            "neuvector:threat",
            &format!(
                "{cluster}|{host_name}|{name}|{client_ip}|{server_ip}|{}",
                iso(time)
            ),
        )
    } else {
        format!("neuvector:threat:{raw_id}")
    };
    let summary = if !message.is_empty() {
        message
    } else if !primary.entity.is_empty() {
        format!("NeuVector threat {name} on {}", primary.entity)
    } else {
        format!("NeuVector threat {name}")
    };

    let mut event = event(DETECTION_FINDING, severity, stamped);
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = status_of(&action);
    event.message = summary;
    event.rule_id = threat_id.map_or_else(|| name.clone(), js_number_to_string);
    event.rule_name = name;
    event.mitre_tactics = tactics;
    event.mitre_techniques = techniques;
    event.principal_host = host_name.clone();
    event.principal_ip = principal_ip.clone();
    event.target_host = host_name.clone();
    event.target_ip = target_ip.clone();
    event.target_port = port_of(target_port);
    event.target_resource = first_said(&[
        primary.entity.as_str(),
        server.entity.as_str(),
        client.entity.as_str(),
    ]);
    event.observables = build_observables(&[
        host_name.as_str(),
        cluster.as_str(),
        primary.entity.as_str(),
        primary.id.as_str(),
        client.entity.as_str(),
        server.entity.as_str(),
        principal_ip.as_str(),
        target_ip.as_str(),
    ]);
    event.attributes = attributes;
    event
}

fn normalize_violation(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let policy_action = trimmed(payload, "policy_action");
    let policy_id = read_number(payload, "policy_id");
    let fqdn = trimmed(payload, "fqdn");
    let applications = read_string_array(payload, "applications");
    let client = read_workload(
        payload,
        [
            "client_id",
            "client_name",
            "client_domain",
            "client_image",
            "client_service",
        ],
    );
    let server = read_workload(
        payload,
        [
            "server_id",
            "server_name",
            "server_domain",
            "server_image",
            "server_service",
        ],
    );
    let client_ip = trimmed(payload, "client_ip");
    let server_ip = trimmed(payload, "server_ip");
    let server_port = first_number(payload, &["server_port"]);

    // The violation is the internal cluster workload's that starts or receives it.
    let primary = if client.entity.is_empty() {
        &server
    } else {
        &client
    };
    let status = status_of(&policy_action);
    let rule_name = if status == "Blocked" {
        "Network Policy Violation (Denied)"
    } else {
        "Network Policy Violation"
    };
    let severity = severity_of(&read_string(payload, "level")).unwrap_or(OcsfSeverity::Medium);

    let mut attributes =
        base_attributes(payload, NeuVectorEventKind::Violation, &cluster, &host_name);
    if !primary.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", primary);
    }
    if !client.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.client", &client);
    }
    if !server.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.server", &server);
    }
    if !fqdn.is_empty() {
        set(&mut attributes, "neuvector.fqdn", fqdn.clone());
    }
    if !applications.is_empty() {
        set(
            &mut attributes,
            "neuvector.applications",
            applications.join(","),
        );
    }

    let from = first_said(&[
        client.entity.as_str(),
        trimmed(payload, "client_name").as_str(),
        client_ip.as_str(),
        "unknown",
    ]);
    let to = first_said(&[
        server.entity.as_str(),
        fqdn.as_str(),
        trimmed(payload, "server_name").as_str(),
        server_ip.as_str(),
        "unknown",
    ]);
    let port = js_number_to_string(server_port);
    let port_suffix = if server_port > 0.0 {
        format!(":{port}")
    } else {
        String::new()
    };
    let raw_id = trimmed(payload, "id");
    let uid = if raw_id.is_empty() {
        event_uid(
            "neuvector:violation",
            &format!("{cluster}|{host_name}|{from}|{to}|{port}|{}", iso(time)),
        )
    } else {
        format!("neuvector:violation:{raw_id}")
    };
    let is_external = !fqdn.is_empty() || client.entity.is_empty() || server.entity.is_empty();

    let mut event = event(DETECTION_FINDING, severity, stamped);
    event.event_uid = uid;
    event.activity_name = rule_name.to_string();
    event.status_name = status;
    event.message = format!("{rule_name}: {from} -> {to}{port_suffix}");
    event.rule_id = match policy_id {
        Some(id) if id > 0.0 => format!("policy:{}", js_number_to_string(id)),
        _ => "network-policy-violation".to_string(),
    };
    event.rule_name = rule_name.to_string();
    event.mitre_tactics = vec![if is_external { "TA0011" } else { "TA0008" }.to_string()];
    event.principal_host = host_name.clone();
    event.principal_ip = client_ip.clone();
    event.target_host = host_name.clone();
    event.target_ip = server_ip.clone();
    event.target_port = port_of(server_port);
    event.target_resource = first_said(&[primary.entity.as_str(), to.as_str()]);
    event.observables = build_observables(&[
        host_name.as_str(),
        cluster.as_str(),
        primary.entity.as_str(),
        primary.id.as_str(),
        client.entity.as_str(),
        server.entity.as_str(),
        client_ip.as_str(),
        server_ip.as_str(),
        fqdn.as_str(),
    ]);
    event.attributes = attributes;
    event
}

fn workload_keys() -> [&'static str; 5] {
    [
        "workload_id",
        "workload_name",
        "workload_domain",
        "workload_image",
        "workload_service",
    ]
}

fn normalize_incident(payload: &JsObject, kind: NeuVectorEventKind) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[trimmed(payload, "name").as_str(), "Runtime Incident"]);
    let action = trimmed(payload, "action");
    let message = trimmed(payload, "message");
    let rule_id = trimmed(payload, "rule_id");
    let workload = read_workload(payload, workload_keys());
    let proc_name = trimmed(payload, "proc_name");
    let proc_path = trimmed(payload, "proc_path");
    let proc_user = first_said(&[
        trimmed(payload, "proc_effective_user").as_str(),
        trimmed(payload, "proc_real_user").as_str(),
    ]);
    let file_path = trimmed(payload, "file_path");
    let client_ip = trimmed(payload, "client_ip");
    let server_ip = trimmed(payload, "server_ip");
    let server_port = first_number(payload, &["server_port", "server_conn_port"]);

    let severity = if kind == NeuVectorEventKind::Containment {
        OcsfSeverity::Informational
    } else {
        let from_level = severity_of(&read_string(payload, "level"));
        if name.contains("Privilege.Escalation")
            || name.contains("Suspicious.Process")
            || name.contains("Tunnel.Detected")
        {
            if from_level == Some(OcsfSeverity::Critical) {
                OcsfSeverity::Critical
            } else {
                OcsfSeverity::High
            }
        } else {
            from_level.unwrap_or(OcsfSeverity::Medium)
        }
    };
    let (tactics, techniques) = if kind == NeuVectorEventKind::Containment {
        (Vec::new(), Vec::new())
    } else {
        INCIDENT_MITRE
            .iter()
            .find(|(incident, _, _)| *incident == name)
            .map_or((Vec::new(), Vec::new()), |(_, tactics, techniques)| {
                (owned(tactics), owned(techniques))
            })
    };

    let mut attributes = base_attributes(payload, kind, &cluster, &host_name);
    if !workload.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", &workload);
    }
    if !file_path.is_empty() {
        set(&mut attributes, "neuvector.file_path", file_path.clone());
    }
    let raw_id = trimmed(payload, "id");
    let uid = if raw_id.is_empty() {
        event_uid(
            "neuvector:incident",
            &format!(
                "{cluster}|{host_name}|{}|{name}|{proc_path}|{file_path}|{}",
                workload.entity,
                iso(time)
            ),
        )
    } else {
        format!("neuvector:incident:{raw_id}")
    };
    let summary = if !message.is_empty() {
        message
    } else if !workload.entity.is_empty() {
        format!("{name} on {}", workload.entity)
    } else if !host_name.is_empty() {
        format!("{name} on {host_name}")
    } else {
        name.clone()
    };

    let mut event = event(DETECTION_FINDING, severity, stamped);
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = status_of(&action);
    event.message = summary;
    event.rule_id = first_said(&[rule_id.as_str(), name.as_str()]);
    event.rule_name = name;
    event.mitre_tactics = tactics;
    event.mitre_techniques = techniques;
    event.principal_user = proc_user.clone();
    event.principal_host = host_name.clone();
    event.principal_ip = client_ip.clone();
    event.principal_process = first_said(&[proc_name.as_str(), proc_path.as_str()]);
    event.process_name = proc_name;
    event.process_path = proc_path;
    event.process_command_line = trimmed(payload, "proc_cmd");
    event.parent_process_name = trimmed(payload, "proc_parent_name");
    event.parent_process_path = trimmed(payload, "proc_parent_path");
    event.target_host = host_name.clone();
    event.target_ip = server_ip.clone();
    event.target_port = port_of(server_port);
    event.target_resource = first_said(&[
        workload.entity.as_str(),
        file_path.as_str(),
        host_name.as_str(),
    ]);
    event.observables = build_observables(&[
        proc_user.as_str(),
        host_name.as_str(),
        cluster.as_str(),
        workload.entity.as_str(),
        workload.id.as_str(),
        client_ip.as_str(),
        server_ip.as_str(),
    ]);
    event.attributes = attributes;
    event
}

fn normalize_vulnerability_report(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[trimmed(payload, "name").as_str(), "Container.Scan.Report"]);
    let workload = read_workload(payload, workload_keys());
    let repository_tag = [trimmed(payload, "repository"), trimmed(payload, "tag")]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(":");
    let image = first_said(&[
        workload.image.as_str(),
        trimmed(payload, "image").as_str(),
        repository_tag.as_str(),
    ]);
    let base_os = trimmed(payload, "base_os");
    let cve_db_version = trimmed(payload, "cvedb_version");
    let critical = read_string_array(payload, "critical_vuls");
    let high = read_string_array(payload, "high_vuls");
    let medium = read_string_array(payload, "medium_vuls");
    let count = |path: &str, listed: &[String]| {
        // A count NeuVector wrote, or how many it listed, whichever is more.
        let written = read_number(payload, path)
            .filter(|n| *n != 0.0)
            .unwrap_or(0.0);
        written.max(listed.len() as f64)
    };
    let (critical_count, high_count, medium_count) = (
        count("critical_vul_cnt", &critical),
        count("high_vul_cnt", &high),
        count("medium_vul_cnt", &medium),
    );
    let severity = if critical_count > 0.0 {
        OcsfSeverity::Critical
    } else if high_count > 0.0 {
        OcsfSeverity::High
    } else if medium_count > 0.0 {
        OcsfSeverity::Medium
    } else {
        OcsfSeverity::Informational
    };

    let mut attributes = base_attributes(
        payload,
        NeuVectorEventKind::VulnerabilityReport,
        &cluster,
        &host_name,
    );
    if !workload.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", &workload);
    }
    for (key, value) in [
        ("neuvector.image", &image),
        ("neuvector.base_os", &base_os),
        ("neuvector.cve.db_version", &cve_db_version),
    ] {
        if !value.is_empty() {
            set(&mut attributes, key, value.clone());
        }
    }
    for (key, value) in [
        ("neuvector.cve.critical_count", critical_count),
        ("neuvector.cve.high_count", high_count),
        ("neuvector.cve.medium_count", medium_count),
    ] {
        set(&mut attributes, key, js_number_to_string(value));
    }
    for (key, list) in [
        ("neuvector.cve.critical", &critical),
        ("neuvector.cve.high", &high),
        ("neuvector.cve.medium", &medium),
    ] {
        if !list.is_empty() {
            let kept: Vec<&str> = list
                .iter()
                .take(NEUVECTOR_MAX_CVES_IN_ATTRIBUTES)
                .map(String::as_str)
                .collect();
            set(&mut attributes, key, kept.join(","));
        }
    }

    let target = first_said(&[
        workload.entity.as_str(),
        image.as_str(),
        host_name.as_str(),
        trimmed(payload, "platform").as_str(),
        cluster.as_str(),
    ]);
    let raw_message = trimmed(payload, "message");
    let (critical_text, high_text, medium_text) = (
        js_number_to_string(critical_count),
        js_number_to_string(high_count),
        js_number_to_string(medium_count),
    );
    let message = if raw_message.is_empty() {
        let target_part = if target.is_empty() {
            String::new()
        } else {
            format!(" for {target}")
        };
        format!(
            "{name}{target_part}: {critical_text} critical, {high_text} high, {medium_text} medium CVEs"
        )
    } else {
        raw_message
    };
    let subject = first_said(&[
        workload.id.as_str(),
        workload.entity.as_str(),
        image.as_str(),
    ]);
    let uid = event_uid(
        "neuvector:vuln",
        &format!(
            "{name}|{cluster}|{host_name}|{subject}|{}|{critical_text}|{high_text}|{medium_text}",
            iso(time)
        ),
    );

    let mut event = event(
        (VULNERABILITY_FINDING_CLASS_UID, "Vulnerability Finding"),
        severity,
        stamped,
    );
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = if critical_count + high_count + medium_count > 0.0 {
        "Found"
    } else {
        "Clean"
    }
    .to_string();
    event.message = message;
    event.rule_id = name.clone();
    event.rule_name = name;
    event.principal_host = host_name.clone();
    event.target_host = host_name.clone();
    event.target_resource = target;
    let mut observed: Vec<&str> = vec![
        host_name.as_str(),
        cluster.as_str(),
        workload.entity.as_str(),
        workload.id.as_str(),
    ];
    observed.extend(
        critical
            .iter()
            .chain(high.iter())
            .take(NEUVECTOR_MAX_CVES_IN_OBSERVABLES)
            .map(String::as_str),
    );
    event.observables = build_observables(&observed);
    event.attributes = attributes;
    event
}

fn normalize_compliance(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[trimmed(payload, "name").as_str(), "Compliance.Violation"]);
    let workload = read_workload(payload, workload_keys());
    let items = read_string_array(payload, "items");
    let severity = severity_of(&read_string(payload, "level")).unwrap_or(OcsfSeverity::Medium);

    let mut attributes = base_attributes(
        payload,
        NeuVectorEventKind::Compliance,
        &cluster,
        &host_name,
    );
    if !workload.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", &workload);
    }
    let raw_message = trimmed(payload, "message");
    let message = if !raw_message.is_empty() {
        raw_message
    } else if !items.is_empty() {
        let first: Vec<&str> = items.iter().take(5).map(String::as_str).collect();
        format!("{name}: {}", first.join(", "))
    } else if !workload.entity.is_empty() {
        format!("{name} on {}", workload.entity)
    } else if !host_name.is_empty() {
        format!("{name} on {host_name}")
    } else {
        name.clone()
    };
    let uid = event_uid(
        "neuvector:compliance",
        &format!(
            "{name}|{cluster}|{host_name}|{}|{}|{}",
            workload.entity,
            items.join(","),
            iso(time)
        ),
    );

    let mut event = event(
        (COMPLIANCE_FINDING_CLASS_UID, "Compliance Finding"),
        severity,
        stamped,
    );
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = "Failed".to_string();
    event.message = message;
    event.rule_id = name.clone();
    event.rule_name = name;
    event.principal_host = host_name.clone();
    event.target_host = host_name.clone();
    event.target_resource = first_said(&[workload.entity.as_str(), host_name.as_str()]);
    event.observables = build_observables(&[
        host_name.as_str(),
        cluster.as_str(),
        workload.entity.as_str(),
        workload.id.as_str(),
    ]);
    event.attributes = attributes;
    event
}

fn normalize_admission_control(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[
        trimmed(payload, "name").as_str(),
        "Admission.Control.Violation",
    ]);
    let user = trimmed(payload, "user");
    let image = trimmed(payload, "image");
    let is_allowed = name == "Admission.Control.Allowed";
    let is_denied = name == "Admission.Control.Denied";
    let class = if is_allowed {
        (COMPLIANCE_FINDING_CLASS_UID, "Compliance Finding")
    } else {
        DETECTION_FINDING
    };
    let severity = if is_allowed {
        OcsfSeverity::Informational
    } else {
        severity_of(&read_string(payload, "level")).unwrap_or(OcsfSeverity::Medium)
    };
    let attributes = base_attributes(
        payload,
        NeuVectorEventKind::AdmissionControl,
        &cluster,
        &host_name,
    );
    let raw_message = trimmed(payload, "message");
    let message = if raw_message.is_empty() {
        if image.is_empty() {
            name.clone()
        } else {
            format!("{name} for {image}")
        }
    } else {
        raw_message
    };
    let uid = event_uid(
        "neuvector:admission",
        &format!("{name}|{cluster}|{user}|{image}|{message}|{}", iso(time)),
    );

    let mut event = event(class, severity, stamped);
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = if is_allowed {
        "Allowed"
    } else if is_denied {
        "Blocked"
    } else {
        "Alerted"
    }
    .to_string();
    event.message = message;
    event.rule_id = name.clone();
    event.rule_name = name;
    event.principal_user = user.clone();
    event.principal_host = host_name.clone();
    event.target_host = host_name.clone();
    event.target_resource = first_said(&[image.as_str(), cluster.as_str()]);
    event.observables = build_observables(&[user.as_str(), host_name.as_str(), cluster.as_str()]);
    event.attributes = attributes;
    event
}

/// Adds `value` to `kept` while it holds fewer than the most, each once.
fn keep(kept: &mut Vec<String>, value: String) {
    if !value.is_empty() && kept.len() < NEUVECTOR_MAX_EXPOSURE_ITEMS && !kept.contains(&value) {
        kept.push(value);
    }
}

fn normalize_exposure_report(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let entries: Vec<&JsObject> = match read_value(payload, "entries") {
        Some(JsValue::Array(entries)) => entries.iter().filter_map(JsValue::as_object).collect(),
        _ => Vec::new(),
    };
    let (mut ingress, mut egress) = (0_usize, 0_usize);
    let (mut services, mut pods, mut external) = (Vec::new(), Vec::new(), Vec::new());
    for entry in &entries {
        match js_lower(&trimmed(entry, "direction")).as_str() {
            "ingress" => ingress += 1,
            "egress" => egress += 1,
            _ => {}
        }
        keep(&mut services, trimmed(entry, "service"));
        keep(&mut pods, trimmed(entry, "pod"));
        keep(&mut external, trimmed(entry, "external_ip"));
        keep(&mut external, trimmed(entry, "external_host"));
    }

    // Not every raw exposure row, which can be hundreds: a summary.
    let mut attributes = Attributes::new();
    set(
        &mut attributes,
        NEUVECTOR_EVENT_KIND_ATTRIBUTE,
        NeuVectorEventKind::ExposureReport.as_str(),
    );
    if !cluster.is_empty() {
        set(&mut attributes, "neuvector.cluster", cluster.clone());
        set(&mut attributes, "k8s.cluster.name", cluster.clone());
    }
    if !host_name.is_empty() {
        set(&mut attributes, "neuvector.host.name", host_name.clone());
    }
    for (key, count) in [
        ("neuvector.exposure.total", entries.len()),
        ("neuvector.exposure.ingress_count", ingress),
        ("neuvector.exposure.egress_count", egress),
    ] {
        set(&mut attributes, key, count.to_string());
    }
    for (key, list) in [
        ("neuvector.exposure.services", &services),
        ("neuvector.exposure.pods", &pods),
        ("neuvector.exposure.external_endpoints", &external),
    ] {
        if !list.is_empty() {
            set(&mut attributes, key, list.join(","));
        }
    }
    let cluster_part = if cluster.is_empty() {
        String::new()
    } else {
        format!(" ({cluster})")
    };
    let message = format!(
        "NeuVector Exposure Report{cluster_part}: {ingress} ingress, {egress} egress exposed endpoints across {} services",
        services.len()
    );
    let uid = event_uid(
        "neuvector:exposure",
        &format!(
            "{cluster}|{}|{}|{ingress}|{egress}",
            iso(time),
            entries.len()
        ),
    );

    let mut event = event(
        (NETWORK_ACTIVITY_CLASS_UID, "Network Activity"),
        OcsfSeverity::Informational,
        stamped,
    );
    event.event_uid = uid;
    event.activity_name = EXPOSURE_REPORT.to_string();
    event.status_name = "Reported".to_string();
    event.message = message;
    event.rule_id = EXPOSURE_REPORT.to_string();
    event.rule_name = EXPOSURE_REPORT.to_string();
    event.principal_host = host_name.clone();
    event.target_host = host_name.clone();
    event.target_resource = cluster.clone();
    let mut observed: Vec<&str> = vec![cluster.as_str(), host_name.as_str()];
    observed.extend(external.iter().take(15).map(String::as_str));
    event.observables = build_observables(&observed);
    event.attributes = attributes;
    event
}

fn normalize_operational_event(payload: &JsObject) -> NormalizedEvent {
    let stamped = event_time(payload);
    let time = stamped.0;
    let cluster = cluster_of(payload);
    let host_name = trimmed(payload, "host_name");
    let name = first_said(&[trimmed(payload, "name").as_str(), "Event"]);
    let user = trimmed(payload, "user");
    let user_addr = trimmed(payload, "user_addr");
    let workload = read_workload(payload, workload_keys());
    let class = if name.starts_with("User.") {
        (AUTHENTICATION_CLASS_UID, "Authentication")
    } else if name.starts_with("Container.") {
        (APP_LIFECYCLE_CLASS_UID, "Application Lifecycle")
    } else {
        (BASE_EVENT_CLASS_UID, "Base Event")
    };
    let mut attributes = base_attributes(payload, NeuVectorEventKind::Event, &cluster, &host_name);
    if !workload.entity.is_empty() {
        write_workload(&mut attributes, "neuvector.workload", &workload);
    }
    let raw_message = trimmed(payload, "message");
    let message = if !raw_message.is_empty() {
        raw_message
    } else if workload.entity.is_empty() {
        name.clone()
    } else {
        format!("{name} ({})", workload.entity)
    };
    let uid = event_uid(
        "neuvector:event",
        &format!(
            "{name}|{cluster}|{host_name}|{}|{user}|{}",
            workload.id,
            iso(time)
        ),
    );

    let mut event = event(class, OcsfSeverity::Informational, stamped);
    event.event_uid = uid;
    event.activity_name = name.clone();
    event.status_name = if name.contains("Failed") || name.contains("Denied") {
        "Failure"
    } else {
        "Success"
    }
    .to_string();
    event.message = message;
    event.rule_id = name.clone();
    event.rule_name = name;
    event.principal_user = user.clone();
    event.principal_host = host_name.clone();
    event.principal_ip = user_addr.clone();
    event.target_host = host_name.clone();
    event.target_resource = first_said(&[
        workload.entity.as_str(),
        host_name.as_str(),
        cluster.as_str(),
    ]);
    event.observables = build_observables(&[
        user.as_str(),
        host_name.as_str(),
        cluster.as_str(),
        user_addr.as_str(),
        workload.entity.as_str(),
    ]);
    event.attributes = attributes;
    event
}
