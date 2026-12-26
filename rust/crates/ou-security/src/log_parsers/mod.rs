//! The security log parsers (`packages/Common/Utils/SecurityEvent/LogParsers`).
//!
//! [`parse_security_log_line`] reads one log line for the security records OneUptime
//! recognizes ([`SecurityLogFormat`]) and returns the events it holds: none for almost every
//! line, one for a sign-in or an audit record. The parsers are tried in Node's order, from
//! the most specific shape to the least, and the first that reads a line wins - a line is one
//! kind of record. A database server's own line is none of these
//! ([`database_server::is_database_server_log_line`]).
//!
//! [`security_log_prefilter`] holds the words that decide which lines the log scan asks the
//! database for: every line a ported parser turns into an event holds them (a test holds
//! them to that), so only the parsers ported here contribute words.
//!
//! Pure: no database, no network. Every parser reads a line with `find` and slices, never a
//! regular expression with a repeat, so the time it takes grows in line with the line.

pub mod access_log_format;
pub mod azure_activity;
pub mod azure_resource;
pub mod cef;
pub mod cisco_asa;
pub mod client_address_trust;
pub mod cloud_audit_resources;
pub mod cloudtrail;
pub mod database_server;
pub mod format;
pub mod fortigate;
pub mod google_cloud_audit;
pub mod haproxy;
pub mod helpers;
pub mod js;
pub mod kubernetes_audit;
pub mod leef;
pub mod log_line;
pub mod log_line_check;
pub mod ocsf;
pub mod openstack_audit;
pub mod palo_alto;
pub mod request_outcome;
pub mod scrubbed;
pub mod security_device;
pub mod sensitive_file_answers;
pub mod sensitive_file_probe;
pub mod ssh;
pub mod sudo;
pub mod web_attack;
pub mod windows;
pub mod windows_record;

pub use client_address_trust::{
    to_trusted_proxies, NetworkAddressBlock, TrustedProxies, NO_TRUSTED_PROXIES,
};
pub use format::{
    SecurityLogFormat, SECURITY_LOG_FORMATS, SECURITY_LOG_FORMAT_ATTRIBUTE,
    SECURITY_LOG_ID_ATTRIBUTE, SECURITY_LOG_SOURCE_ATTRIBUTE, SECURITY_LOG_SOURCE_VALUE,
};
pub use log_line::SecurityLogLine;
pub use ou_config::js_json as json;

use crate::normalized_event::NormalizedEvent;
use std::sync::LazyLock;

type LogLineParser = fn(&SecurityLogLine) -> Vec<NormalizedEvent>;

/// Azure Activity/Entra and Azure Resource audit logs share the `{"records": [...]}` batch shape,
/// so both run on every line (disjoint categories; one record is never both).
fn parse_azure_exports(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    let mut events = azure_activity::parse(line);
    events.extend(azure_resource::parse(line));
    events
}

/// All 15 security log formats, in Node's exact order (`PARSERS` in `SecurityLogParser.ts`).
const PARSERS: [LogLineParser; 13] = [
    kubernetes_audit::parse,
    cloudtrail::parse,
    google_cloud_audit::parse,
    parse_azure_exports,
    openstack_audit::parse,
    windows::parse,
    security_device::parse,
    palo_alto::parse,
    fortigate::parse,
    cisco_asa::parse,
    ssh::parse,
    sudo::parse,
    web_attack::parse,
];

/// Every format [`parse_security_log_line`] reads (all 15 `SecurityLogFormat` variants).
pub fn ported_security_log_formats() -> &'static [SecurityLogFormat] {
    &SECURITY_LOG_FORMATS
}

/// `SecurityLogParser.parse`: the security events one log line holds.
pub fn parse_security_log_line(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    if line.body.is_empty() {
        return Vec::new();
    }

    // A database server's own line holds the queries it ran, never a security record.
    if database_server::is_database_server_log_line(&line.body) {
        return Vec::new();
    }

    for parser in PARSERS {
        let events = parser(line);

        if !events.is_empty() {
            return events;
        }
    }

    Vec::new()
}

/// A shape of line that is only worth reading when it holds more (`SecurityLogPrefilterGroup`).
/// An empty list is one Node leaves out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityLogPrefilterGroup {
    /// The line holds this...
    pub requires: String,
    /// ...and, when given, one of these...
    pub requires_any_of: Vec<String>,
    /// ...and one of these...
    pub any_of: Vec<String>,
    /// ...and none of these - unless it holds one of `unless_any_of` too.
    pub none_of: Vec<String>,
    /// See `none_of`.
    pub unless_any_of: Vec<String>,
}

/// The words that decide which log lines the scan asks the database for, matched without case
/// (`SECURITY_LOG_PREFILTER`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityLogPrefilter {
    /// A line that holds any of these is read.
    pub any_of: Vec<String>,
    /// So is one that matches a group.
    pub groups: Vec<SecurityLogPrefilterGroup>,
}

/// `SECURITY_LOG_PREFILTER`, holding only the words of the parsers ported here.
pub fn security_log_prefilter() -> SecurityLogPrefilter {
    let mut any_of: Vec<String> = Vec::new();

    // SSH: "Failed <method> for", "Accepted <method> for", "Invalid user".
    any_of.extend(
        ssh::SSH_AUTHENTICATION_METHODS
            .iter()
            .map(|method| format!("failed {method}")),
    );
    any_of.extend(
        ssh::SSH_AUTHENTICATION_METHODS
            .iter()
            .map(|method| format!("accepted {method}")),
    );
    any_of.push("invalid user ".to_owned());
    // sudo
    any_of.push("; command=".to_owned());
    // Attack strings in requests.
    for (_, markers) in web_attack::WEB_ATTACK_MARKERS {
        any_of.extend(markers.iter().map(|marker| (*marker).to_owned()));
    }

    let mut groups: Vec<SecurityLogPrefilterGroup> = vec![
        // Kubernetes audit: refusals and shells into pods, from anyone.
        SecurityLogPrefilterGroup {
            requires: "audit.k8s.io/".to_owned(),
            any_of: words(&[
                "\"code\":401",
                "\"code\":403",
                "\"subresource\":\"exec\"",
                "\"subresource\":\"attach\"",
                "\"subresource\":\"portforward\"",
            ]),
            ..SecurityLogPrefilterGroup::default()
        },
        // Kubernetes audit: what changes who may do what, by anyone but the control plane.
        SecurityLogPrefilterGroup {
            requires: "audit.k8s.io/".to_owned(),
            any_of: words(&[
                "\"resource\":\"secrets\"",
                "\"resource\":\"pods\"",
                "\"resource\":\"roles\"",
                "\"resource\":\"rolebindings\"",
                "\"resource\":\"clusterroles\"",
                "\"resource\":\"clusterrolebindings\"",
                "\"resource\":\"serviceaccounts\"",
                "\"resource\":\"mutatingwebhookconfigurations\"",
                "\"resource\":\"validatingwebhookconfigurations\"",
                "\"resource\":\"customresourcedefinitions\"",
                "\"resource\":\"networkpolicies\"",
                "\"resource\":\"namespaces\"",
                "\"resource\":\"nodes\"",
            ]),
            none_of: words(&[
                "\"username\":\"system:node:",
                "\"username\":\"system:kube-",
                "\"username\":\"system:apiserver\"",
                "\"username\":\"system:serviceaccount:kube-system:",
            ]),
            unless_any_of: words(&[
                "\"privileged\":true",
                "\"hostpid\":true",
                "\"hostnetwork\":true",
                "\"hostipc\":true",
            ]),
            ..SecurityLogPrefilterGroup::default()
        },
        // CloudTrail: errors, console sign-ins, the root user and changes.
        SecurityLogPrefilterGroup {
            requires: "\"eventsource\"".to_owned(),
            any_of: words(&[
                "\"errorcode\"",
                "\"consolelogin\"",
                "\"type\":\"root\"",
                "\"type\": \"root\"",
                "\"readonly\":false",
                "\"readonly\": false",
                "\"readonly\":\"false\"",
                "\"readonly\": \"false\"",
            ]),
            ..SecurityLogPrefilterGroup::default()
        },
        // Google Cloud audit logs: Admin Activity & Policy Denied whole; Data Access & System Event
        // only for refusals, Workspace sign-ins, and log sink changes.
        SecurityLogPrefilterGroup {
            requires: google_cloud_audit::AUDIT_LOG_TYPE_MARKER.to_owned(),
            any_of: vec![google_cloud_audit::AUDIT_LOG_TYPE_MARKER.to_owned()],
            none_of: words(google_cloud_audit::GOOGLE_AUDIT_FILTERED_LOG_MARKERS),
            unless_any_of: words(google_cloud_audit::GOOGLE_AUDIT_REFUSAL_MARKERS),
            ..SecurityLogPrefilterGroup::default()
        },
        // Azure Activity Log & Entra ID diagnostic exports.
        SecurityLogPrefilterGroup {
            requires: "\"category\"".to_owned(),
            any_of: azure_activity::azure_prefilter_words(),
            ..SecurityLogPrefilterGroup::default()
        },
    ];

    // Azure Key Vault, Storage, and Azure SQL resource audit logs.
    groups.extend(azure_resource::azure_resource_log_prefilter_groups());

    // OpenStack audit trail (oslo.messaging notifications).
    groups.push(SecurityLogPrefilterGroup {
        requires: openstack_audit::OPENSTACK_AUDIT_PREFILTER_REQUIRES.to_owned(),
        any_of: words(openstack_audit::OPENSTACK_AUDIT_PREFILTER_WORDS),
        ..SecurityLogPrefilterGroup::default()
    });

    // Windows Event Log providers (Security, Eventlog, SCM, Sysmon, Defender, PowerShell).
    groups.extend(windows::windows_prefilter_groups());

    // A security product's CEF or LEEF record: a threat, something blocked or detected, a
    // sign-in, or a High severity - never an allowed connection.
    for requires in ["cef:", "leef:"] {
        groups.push(SecurityLogPrefilterGroup {
            requires: requires.to_owned(),
            any_of: security_device::security_device_prefilter_words(),
            ..SecurityLogPrefilterGroup::default()
        });
    }

    // A firewall's own syslog: a record of a type read, with the words that make it an event
    // (Palo Alto Networks PAN-OS, Fortinet FortiGate, Cisco ASA and FTD).
    for (requires, any_of) in palo_alto::palo_alto_prefilter_groups()
        .into_iter()
        .chain(fortigate::fortigate_prefilter_groups())
        .chain(cisco_asa::cisco_asa_prefilter_groups())
    {
        groups.push(SecurityLogPrefilterGroup {
            requires,
            any_of,
            ..SecurityLogPrefilterGroup::default()
        });
    }

    // A request for a sensitive file or admin page that the site refused or does not have: a
    // path's words and a 4xx (#10745).
    groups.push(SecurityLogPrefilterGroup {
        requires: "/".to_owned(),
        requires_any_of: words(&sensitive_file_probe::SENSITIVE_FILE_PROBE_WORDS),
        any_of: words(&sensitive_file_probe::REFUSED_STATUS_LOG_WORDS),
        ..SecurityLogPrefilterGroup::default()
    });

    // A file that holds secrets the site answered: its words and a 2xx (#10912).
    groups.push(SecurityLogPrefilterGroup {
        requires: "/".to_owned(),
        requires_any_of: words(&sensitive_file_probe::SENSITIVE_FILE_SECRET_WORDS),
        any_of: words(&sensitive_file_probe::SERVED_STATUS_LOG_WORDS),
        ..SecurityLogPrefilterGroup::default()
    });

    // The same requests in HAProxy's own line, which writes the status before the request
    // (#11387): a sensitive path and a 4xx; a file that holds secrets and a No Content.
    groups.push(SecurityLogPrefilterGroup {
        requires: "/".to_owned(),
        requires_any_of: words(&sensitive_file_probe::SENSITIVE_FILE_PROBE_WORDS),
        any_of: haproxy::haproxy_refused_status_words(),
        ..SecurityLogPrefilterGroup::default()
    });
    groups.push(SecurityLogPrefilterGroup {
        requires: "/".to_owned(),
        requires_any_of: words(&sensitive_file_probe::SENSITIVE_FILE_SECRET_WORDS),
        any_of: words(&haproxy::HAPROXY_NO_CONTENT_STATUS_WORDS),
        ..SecurityLogPrefilterGroup::default()
    });

    SecurityLogPrefilter { any_of, groups }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_owned()).collect()
}

fn holds_any(lower_text: &str, words: &[String]) -> bool {
    words.iter().any(|word| lower_text.contains(word.as_str()))
}

impl SecurityLogPrefilter {
    /// `matchesSecurityLogPrefilter`: the prefilter, read the way the database reads it.
    pub fn matches(&self, body: &str) -> bool {
        let lower = js::js_lower(body);

        if holds_any(&lower, &self.any_of) {
            return true;
        }

        self.groups.iter().any(|group| {
            if !lower.contains(group.requires.as_str()) {
                return false;
            }

            if !group.requires_any_of.is_empty() && !holds_any(&lower, &group.requires_any_of) {
                return false;
            }

            if !holds_any(&lower, &group.any_of) {
                return false;
            }

            if !group.none_of.is_empty() && holds_any(&lower, &group.none_of) {
                return !group.unless_any_of.is_empty() && holds_any(&lower, &group.unless_any_of);
            }

            true
        })
    }
}

/// `matchesSecurityLogPrefilter`: whether the scan would ask the database for this line.
pub fn matches_security_log_prefilter(body: &str) -> bool {
    // Asked of every line some filters drop, so its words are put together once.
    static PREFILTER: LazyLock<SecurityLogPrefilter> = LazyLock::new(security_log_prefilter);
    PREFILTER.matches(body)
}
