//! What OneUptime's own telemetry says about an attack
//! (`packages/Common/Utils/SecurityEvent/TelemetryScan`): the signals the telemetry scan reads in
//! a project's traces ([`trace`]), network flows ([`flow`], [`probe_flow`]), audit log
//! ([`audit`]) and session replay ([`rum`]), each as a security event.
//!
//! Pure: no database, no network. The scan (`ou_domain_platform::security_telemetry_scan`) reads
//! the rows and stores the events.

pub mod audit;
pub mod flow;
pub mod probe_flow;
pub mod probe_job;
pub mod rum;
pub mod trace;

use crate::log_parsers::format::SECURITY_LOG_SOURCE_ATTRIBUTE;
use crate::log_parsers::helpers::build_observables;
use crate::log_parsers::js::{js_len, js_prefix, js_trim};
use crate::log_parsers::log_line::{
    is_valid_uuid, SECURITY_LOG_RESOURCE_ID_ATTRIBUTE, SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE,
};
use crate::log_parsers::ocsf::{ocsf_category_for_class_uid, ocsf_class_name, OcsfSeverity};
use crate::log_parsers::request_outcome::SecurityEventRequestOutcome;
use crate::log_parsers::scrubbed::read_event_users;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

/// The kinds of telemetry a source reads (`SecurityTelemetrySourceKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityTelemetrySourceKind {
    /// A project's traces.
    Traces,
    /// Its network flows.
    NetworkFlows,
    /// Its audit log.
    AuditLog,
    /// Its session replay.
    RumSessions,
    /// Its cloud accounts' audit logs, read as they are collected: no scan reads it.
    CloudAudit,
}

/// The vendor every event of OneUptime's own telemetry names.
pub const SECURITY_TELEMETRY_VENDOR_NAME: &str = "OneUptime";

impl SecurityTelemetrySourceKind {
    /// Every kind.
    pub const ALL: [Self; 5] = [
        Self::Traces,
        Self::NetworkFlows,
        Self::AuditLog,
        Self::RumSessions,
        Self::CloudAudit,
    ];

    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Traces => "traces",
            Self::NetworkFlows => "network-flows",
            Self::AuditLog => "audit-log",
            Self::RumSessions => "rum-sessions",
            Self::CloudAudit => "cloud-audit",
        }
    }

    /// The kind a value names.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The kind a value names, when the telemetry scan reads it
    /// (`isSecurityTelemetryScannedKind`).
    pub fn parse_scanned(value: &str) -> Option<Self> {
        Self::parse(value).filter(|kind| *kind != Self::CloudAudit)
    }

    /// The service its events are filed under, and the product they name.
    pub fn product_name(self) -> &'static str {
        match self {
            Self::Traces => "OneUptime Traces",
            Self::NetworkFlows => "OneUptime Network Flows",
            Self::AuditLog => "OneUptime Audit Log",
            Self::RumSessions => "OneUptime Session Replay",
            Self::CloudAudit => "OneUptime Cloud Audit Logs",
        }
    }
}

/// The attribute that says which signal an event is (`SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE`).
pub const SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE: &str = "oneuptime.signal";

/// What the scan finds (`SecurityTelemetrySignal`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityTelemetrySignal {
    /// `web-attack`.
    WebAttack,
    /// `ssrf`.
    ServerSideRequestForgery,
    /// `prompt-injection`.
    PromptInjection,
    /// `port-scan`.
    PortScan,
    /// `network-sweep`.
    NetworkSweep,
    /// `threat-intel-traffic`.
    ThreatIntelTraffic,
    /// `large-outbound-transfer`.
    LargeOutboundTransfer,
    /// `oneuptime-probe-traffic`: OneUptime's own probes doing their work, set aside.
    OneUptimeProbeTraffic,
    /// `api-key-created`.
    ApiKeyCreated,
    /// `api-key-deleted`.
    ApiKeyDeleted,
    /// `role-changed`.
    RoleChanged,
    /// `team-changed`.
    TeamChanged,
    /// `mcp-client-authorized`.
    McpClientAuthorized,
    /// `packet-capture-downloaded`.
    PacketCaptureDownloaded,
    /// `security-control-changed`.
    SecurityControlChanged,
    /// `mass-delete`.
    MassDelete,
    /// `oneuptime-mass-delete`.
    OneUptimeMassDelete,
    /// `user-in-two-countries`.
    UserInTwoCountries,
}

impl SecurityTelemetrySignal {
    /// Node's value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WebAttack => "web-attack",
            Self::ServerSideRequestForgery => "ssrf",
            Self::PromptInjection => "prompt-injection",
            Self::PortScan => "port-scan",
            Self::NetworkSweep => "network-sweep",
            Self::ThreatIntelTraffic => "threat-intel-traffic",
            Self::LargeOutboundTransfer => "large-outbound-transfer",
            Self::OneUptimeProbeTraffic => "oneuptime-probe-traffic",
            Self::ApiKeyCreated => "api-key-created",
            Self::ApiKeyDeleted => "api-key-deleted",
            Self::RoleChanged => "role-changed",
            Self::TeamChanged => "team-changed",
            Self::McpClientAuthorized => "mcp-client-authorized",
            Self::PacketCaptureDownloaded => "packet-capture-downloaded",
            Self::SecurityControlChanged => "security-control-changed",
            Self::MassDelete => "mass-delete",
            Self::OneUptimeMassDelete => "oneuptime-mass-delete",
            Self::UserInTwoCountries => "user-in-two-countries",
        }
    }

    /// The MITRE ATT&CK tactics and techniques of it (`SECURITY_TELEMETRY_SIGNAL_ATTACK`).
    pub fn attack(self) -> (&'static [&'static str], &'static [&'static str]) {
        match self {
            Self::WebAttack | Self::PromptInjection => (&["TA0001"], &["T1190"]),
            Self::ServerSideRequestForgery => (&["TA0001", "TA0006"], &["T1190", "T1552"]),
            Self::PortScan => (&["TA0007"], &["T1046"]),
            Self::NetworkSweep => (&["TA0007"], &["T1018"]),
            Self::ThreatIntelTraffic => (&["TA0011"], &["T1071"]),
            Self::LargeOutboundTransfer => (&["TA0010"], &["T1048"]),
            Self::OneUptimeProbeTraffic | Self::ApiKeyDeleted | Self::OneUptimeMassDelete => {
                (&[], &[])
            }
            Self::ApiKeyCreated | Self::TeamChanged | Self::McpClientAuthorized => {
                (&["TA0003"], &["T1098"])
            }
            Self::RoleChanged => (&["TA0004"], &["T1098"]),
            Self::PacketCaptureDownloaded => (&["TA0009"], &["T1040"]),
            Self::SecurityControlChanged => (&["TA0112"], &["T1685"]),
            Self::MassDelete => (&["TA0040"], &["T1485"]),
            Self::UserInTwoCountries => (&["TA0001"], &["T1078"]),
        }
    }
}

/// Whether events of a signal are stored but not counted as found
/// (`isSetAsideSecurityTelemetrySignal`).
pub fn is_set_aside_signal(signal: &str) -> bool {
    signal == SecurityTelemetrySignal::OneUptimeProbeTraffic.as_str()
}

/// The longest message an event of telemetry keeps.
pub const MAX_TELEMETRY_EVENT_MESSAGE_LENGTH: usize = 1000;
/// The longest attribute one keeps.
pub const MAX_TELEMETRY_ATTRIBUTE_LENGTH: usize = 2000;

/// `cutTelemetryText`: at most `limit` of JavaScript's characters, the last of them an ellipsis,
/// never half of an astral character.
pub fn cut_telemetry_text(text: &str, limit: usize) -> String {
    if js_len(text) <= limit {
        return text.to_owned();
    }

    format!("{}…", js_prefix(text, limit.saturating_sub(1)))
}

/// What a signal read, before it is an event (`TelemetrySecurityEventInput`). Empty text is "not
/// said", as `undefined` is in Node.
#[derive(Debug, Clone)]
pub struct TelemetrySecurityEventInput {
    /// The telemetry it was read in.
    pub kind: SecurityTelemetrySourceKind,
    /// What it is.
    pub signal: SecurityTelemetrySignal,
    /// When it happened.
    pub time: DateTime<Utc>,
    /// Its id: the same each time the same telemetry is read.
    pub event_uid: String,
    /// The OCSF class.
    pub class_uid: i32,
    /// The activity.
    pub activity_name: String,
    /// The outcome.
    pub status_name: String,
    /// How much it matters.
    pub severity: OcsfSeverity,
    /// The one-line summary.
    pub message: String,
    /// Who acted.
    pub principal_user: String,
    /// The field a hashed user was read from.
    pub principal_user_field: String,
    /// The host that acted.
    pub principal_host: String,
    /// The address it came from.
    pub principal_ip: String,
    /// The host acted on.
    pub target_host: String,
    /// The address it went to.
    pub target_ip: String,
    /// The port it went to.
    pub target_port: i32,
    /// The resource acted on.
    pub target_resource: String,
    /// What was read, flat.
    pub attributes: Map<String, Value>,
    /// Entities the event names beside its principal and target.
    pub extra_observables: Vec<String>,
    /// The trace it was read in.
    pub trace_id: String,
    /// The span.
    pub span_id: String,
    /// The session.
    pub session_id: String,
    /// How far the request got.
    pub request_outcome: Option<SecurityEventRequestOutcome>,
    /// The service that reported it.
    pub resource_id: String,
    /// That service's kind.
    pub resource_type: String,
}

impl TelemetrySecurityEventInput {
    /// A reading with nothing said but what every event says.
    pub fn new(
        kind: SecurityTelemetrySourceKind,
        signal: SecurityTelemetrySignal,
        time: DateTime<Utc>,
        event_uid: String,
        class_uid: i32,
        severity: OcsfSeverity,
        message: String,
    ) -> Self {
        Self {
            kind,
            signal,
            time,
            event_uid,
            class_uid,
            activity_name: String::new(),
            status_name: String::new(),
            severity,
            message,
            principal_user: String::new(),
            principal_user_field: String::new(),
            principal_host: String::new(),
            principal_ip: String::new(),
            target_host: String::new(),
            target_ip: String::new(),
            target_port: 0,
            target_resource: String::new(),
            attributes: Map::new(),
            extra_observables: Vec::new(),
            trace_id: String::new(),
            span_id: String::new(),
            session_id: String::new(),
            request_outcome: None,
            resource_id: String::new(),
            resource_type: String::new(),
        }
    }
}

fn attribute_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// `buildTelemetrySecurityEvent`: the event a reading makes.
pub fn build_telemetry_security_event(input: TelemetrySecurityEventInput) -> NormalizedEvent {
    let (category_uid, category_name) = ocsf_category_for_class_uid(input.class_uid);
    let (tactics, techniques) = input.signal.attack();
    let mut attributes: Map<String, Value> = input
        .attributes
        .iter()
        .map(|(key, value)| (key, attribute_text(value)))
        .filter(|(_, text)| !text.is_empty())
        .map(|(key, text)| {
            (
                key.clone(),
                Value::String(cut_telemetry_text(&text, MAX_TELEMETRY_ATTRIBUTE_LENGTH)),
            )
        })
        .collect();

    attributes.insert(
        SECURITY_LOG_SOURCE_ATTRIBUTE.to_owned(),
        Value::String(input.kind.as_str().to_owned()),
    );
    attributes.insert(
        SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE.to_owned(),
        Value::String(input.signal.as_str().to_owned()),
    );

    // The users of the event: one a scrub rule hid is marked, never named.
    let (principal_user, target_user) = read_event_users(
        &input.principal_user,
        "",
        &mut attributes,
        (input.kind == SecurityTelemetrySourceKind::Traces).then_some("trace"),
        &input.principal_user_field,
        "",
    );
    let resource_id = js_trim(&input.resource_id);
    let resource_type = js_trim(&input.resource_type);

    if !resource_type.is_empty() && is_valid_uuid(resource_id) {
        attributes.insert(
            SECURITY_LOG_RESOURCE_ID_ATTRIBUTE.to_owned(),
            Value::String(resource_id.to_owned()),
        );
        attributes.insert(
            SECURITY_LOG_RESOURCE_TYPE_ATTRIBUTE.to_owned(),
            Value::String(resource_type.to_owned()),
        );
    }

    let principal_host = js_trim(&input.principal_host).to_owned();
    let principal_ip = js_trim(&input.principal_ip).to_owned();
    let target_host = js_trim(&input.target_host).to_owned();
    let target_ip = js_trim(&input.target_ip).to_owned();
    let mut named: Vec<&str> = vec![
        &principal_user,
        &target_user,
        &principal_host,
        &target_host,
        &principal_ip,
        &target_ip,
    ];
    named.extend(input.extra_observables.iter().map(String::as_str));
    let observables = build_observables(&named);

    NormalizedEvent {
        time: input.time,
        event_uid: input.event_uid,
        category_uid,
        category_name: category_name.to_owned(),
        class_uid: input.class_uid,
        class_name: ocsf_class_name(input.class_uid)
            .unwrap_or("Base Event")
            .to_owned(),
        activity_name: input.activity_name,
        severity_id: input.severity.id(),
        severity_name: input.severity.as_str().to_owned(),
        status_name: input.status_name,
        message: cut_telemetry_text(&input.message, MAX_TELEMETRY_EVENT_MESSAGE_LENGTH),
        vendor_name: SECURITY_TELEMETRY_VENDOR_NAME.to_owned(),
        product_name: input.kind.product_name().to_owned(),
        mitre_tactics: tactics.iter().map(|tactic| (*tactic).to_owned()).collect(),
        mitre_techniques: techniques
            .iter()
            .map(|technique| (*technique).to_owned())
            .collect(),
        principal_user,
        principal_host,
        principal_ip,
        target_user,
        target_host,
        target_ip,
        target_port: input.target_port,
        target_resource: cut_telemetry_text(
            js_trim(&input.target_resource),
            MAX_TELEMETRY_ATTRIBUTE_LENGTH,
        ),
        observables,
        attributes,
        trace_id: Some(js_trim(&input.trace_id).to_owned()),
        span_id: Some(js_trim(&input.span_id).to_owned()),
        session_id: Some(js_trim(&input.session_id).to_owned()),
        request_outcome: input
            .request_outcome
            .map(|outcome| outcome.as_str().to_owned()),
        ..NormalizedEvent::default()
    }
}

/// The signal an event of telemetry is (`signalOf`); empty for any other event.
pub fn signal_of(event: &NormalizedEvent) -> &str {
    event
        .attributes
        .get(SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE)
        .and_then(Value::as_str)
        .unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_text_never_ends_with_half_a_character() {
        assert_eq!(cut_telemetry_text("short", 10), "short");
        assert_eq!(cut_telemetry_text("0123456789abc", 10), "012345678…");
        // "a😀..." cut so the astral character would lose its second half.
        assert_eq!(cut_telemetry_text("ab😀cdef", 4), "ab…");
    }

    #[test]
    fn the_audit_kinds_the_scan_reads_leave_cloud_audit_out() {
        assert_eq!(
            SecurityTelemetrySourceKind::parse_scanned("traces"),
            Some(SecurityTelemetrySourceKind::Traces)
        );
        assert_eq!(
            SecurityTelemetrySourceKind::parse_scanned("cloud-audit"),
            None
        );
        assert_eq!(
            SecurityTelemetrySourceKind::parse("cloud-audit"),
            Some(SecurityTelemetrySourceKind::CloudAudit)
        );
        assert_eq!(SecurityTelemetrySourceKind::parse("metrics"), None);
    }
}
