//! An event in Google SecOps' Unified Data Model (`UdmNormalizer.ts`,
//! <https://cloud.google.com/chronicle/docs/reference/udm-field-list>), which comes spelled two
//! ways: `snake_case` in exports, `camelCase` from the Chronicle API. Every read takes either.
//!
//! `metadata.event_type` says which OCSF class it is; one with no class keeps its own name.

use super::{event_of, first_said};
use crate::log_parsers::helpers::{
    build_observables, build_process_fields, content_hash_event_uid, parse_event_time,
    payload_attributes, prettify_event_type, read_string, read_string_array, read_value,
    source_time_or_now, ProcessFields, ProcessReading,
};
use crate::log_parsers::js::js_string_to_number;
use crate::log_parsers::json::{JsObject, JsValue};
use crate::log_parsers::ocsf::{ocsf_class_name, OcsfSeverity};
use crate::normalized_event::NormalizedEvent;

const PROCESS_ACTIVITY: i32 = 1007;

/// The OCSF class and activity of an event type.
fn class_of(event_type: &str) -> Option<(i32, &'static str)> {
    Some(match event_type {
        "USER_LOGIN" | "USER_BADGE_IN" => (3002, "Logon"),
        "USER_LOGOUT" => (3002, "Logoff"),
        "USER_CREATION" => (3001, "Create"),
        "USER_DELETION" => (3001, "Delete"),
        "USER_CHANGE_PASSWORD" => (3001, "Change Password"),
        "USER_CHANGE_PERMISSIONS" => (3005, "Change Permissions"),
        "USER_UNCATEGORIZED" => (3001, "Other"),
        "GROUP_CREATION" => (3006, "Create"),
        "GROUP_DELETION" => (3006, "Delete"),
        "GROUP_MODIFICATION" => (3006, "Update"),
        "GROUP_UNCATEGORIZED" => (3006, "Other"),
        "NETWORK_CONNECTION" | "NETWORK_FLOW" => (4001, "Traffic"),
        "NETWORK_UNCATEGORIZED" => (4001, "Other"),
        "NETWORK_HTTP" => (4002, "HTTP Request"),
        "NETWORK_DNS" => (4003, "Query"),
        "NETWORK_DHCP" => (4004, "DHCP"),
        "NETWORK_FTP" => (4008, "Transfer"),
        "NETWORK_SMTP" | "EMAIL_TRANSACTION" => (4009, "Send"),
        "EMAIL_UNCATEGORIZED" => (4009, "Other"),
        "PROCESS_LAUNCH" => (PROCESS_ACTIVITY, "Launch"),
        "PROCESS_TERMINATION" => (PROCESS_ACTIVITY, "Terminate"),
        "PROCESS_OPEN" => (PROCESS_ACTIVITY, "Open"),
        "PROCESS_INJECTION" => (PROCESS_ACTIVITY, "Inject"),
        "PROCESS_PRIVILEGE_ESCALATION" => (PROCESS_ACTIVITY, "Privilege Escalation"),
        "PROCESS_UNCATEGORIZED" => (PROCESS_ACTIVITY, "Other"),
        "PROCESS_MODULE_LOAD" => (1005, "Load"),
        "FILE_CREATION" => (1001, "Create"),
        "FILE_DELETION" => (1001, "Delete"),
        "FILE_MODIFICATION" | "FILE_SYNC" => (1001, "Update"),
        "FILE_READ" => (1001, "Read"),
        "FILE_COPY" => (1001, "Copy"),
        "FILE_MOVE" => (1001, "Rename"),
        "FILE_OPEN" => (1001, "Open"),
        "FILE_UNCATEGORIZED" => (1001, "Other"),
        "REGISTRY_CREATION" => (201_001, "Create"),
        "REGISTRY_MODIFICATION" => (201_001, "Modify"),
        "REGISTRY_DELETION" => (201_001, "Delete"),
        "REGISTRY_UNCATEGORIZED" => (201_001, "Other"),
        "SCHEDULED_TASK_CREATION" => (1006, "Create"),
        "SCHEDULED_TASK_DELETION" => (1006, "Delete"),
        "SCHEDULED_TASK_MODIFICATION" => (1006, "Update"),
        "SCHEDULED_TASK_UNCATEGORIZED" => (1006, "Other"),
        "SCAN_VULN_HOST" | "SCAN_VULN_NETWORK" => (2002, "Scan"),
        "SCAN_FILE" | "SCAN_HOST" | "SCAN_NETWORK" | "SCAN_PROCESS" | "SCAN_UNCATEGORIZED" => {
            (2004, "Scan")
        }
        "SERVICE_START" | "STATUS_STARTUP" => (6002, "Start"),
        "SERVICE_STOP" | "STATUS_SHUTDOWN" => (6002, "Stop"),
        "SERVICE_CREATION" => (6002, "Install"),
        "SERVICE_DELETION" => (6002, "Remove"),
        "SERVICE_MODIFICATION" | "STATUS_UPDATE" => (6002, "Update"),
        "SERVICE_UNSPECIFIED" | "STATUS_UNCATEGORIZED" => (6002, "Other"),
        "STATUS_HEARTBEAT" => (6002, "Heartbeat"),
        "SETTING_CREATION" => (5002, "Create"),
        "SETTING_MODIFICATION" => (5002, "Update"),
        "SETTING_DELETION" => (5002, "Delete"),
        "SETTING_UNCATEGORIZED" => (5002, "Other"),
        "RESOURCE_CREATION" => (6003, "Create"),
        "RESOURCE_DELETION" => (6003, "Delete"),
        "RESOURCE_PERMISSIONS_CHANGE" | "RESOURCE_WRITTEN" => (6003, "Update"),
        "RESOURCE_READ" => (6003, "Read"),
        _ => return None,
    })
}

/// What a security product did about it.
fn status_of(action: &str) -> &'static str {
    match action.to_uppercase().as_str() {
        "ALLOW" | "ALLOW_WITH_MODIFICATION" => "Allowed",
        "BLOCK" => "Blocked",
        "QUARANTINE" => "Quarantined",
        "FAIL" => "Failure",
        _ => "",
    }
}

/// The first of `paths` that says something.
fn any<const N: usize>(event: &JsObject, paths: [&str; N]) -> String {
    first_said(paths.map(|path| read_string(event, path)))
}

/// The process a UDM `Process` is, at the first of `at` that says each of its fields: one parent
/// is spelled two ways (`readUdmProcess`).
fn process_at(event: &JsObject, at: &[&str]) -> ProcessReading {
    let first = |leaves: &[&str]| {
        at.iter()
            .flat_map(|base| leaves.iter().map(move |leaf| format!("{base}.{leaf}")))
            .map(|path| read_string(event, &path))
            .find(|said| !said.is_empty())
            .unwrap_or_default()
    };
    ProcessReading {
        name: first(&["file.names"]),
        path: first(&["file.full_path", "file.fullPath"]),
        command_line: first(&["command_line", "commandLine"]),
    }
}

/// The process an event is about, and its parent. A process event is about its target's, which
/// in a launch the principal's started; in any other the principal's is some other process. Every
/// other event - a connection, a file written - is about the principal's.
fn processes_of(event: &JsObject, event_type: &str, class: i32) -> ProcessFields {
    let principal = process_at(event, &["principal.process"]);
    if class != PROCESS_ACTIVITY {
        let parent = process_at(
            event,
            &[
                "principal.process.parent_process",
                "principal.process.parentProcess",
            ],
        );
        return build_process_fields(Some(&principal), Some(&parent));
    }
    let own_parent = process_at(
        event,
        &[
            "target.process.parent_process",
            "target.process.parentProcess",
        ],
    );
    let parent = if event_type == "PROCESS_LAUNCH" {
        own_parent.merged_with(&principal)
    } else {
        own_parent
    };
    build_process_fields(Some(&process_at(event, &["target.process"])), Some(&parent))
}

/// What the security products that judged the event said: the worst severity, and of the rest the
/// first that says.
#[derive(Default)]
struct Verdict {
    severity: Option<OcsfSeverity>,
    status: String,
    rule_id: String,
    rule_name: String,
    summary: String,
    tactics: Vec<String>,
    techniques: Vec<String>,
}

impl Verdict {
    fn of(event: &JsObject) -> Self {
        let mut verdict = Self::default();
        let results =
            read_value(event, "security_result").or_else(|| read_value(event, "securityResult"));
        let Some(JsValue::Array(results)) = results else {
            return verdict;
        };
        let keep = |kept: &mut String, said: String| {
            if kept.is_empty() {
                *kept = said;
            }
        };
        for result in results.iter().filter_map(JsValue::as_object) {
            let severity = OcsfSeverity::from_text(&read_string(result, "severity"));
            let worst = |severity: Option<OcsfSeverity>| severity.map_or(-1, OcsfSeverity::id);
            if worst(severity) > worst(verdict.severity) {
                verdict.severity = severity;
            }
            let status = read_string_array(result, "action")
                .iter()
                .map(|action| status_of(action))
                .find(|status| !status.is_empty());
            keep(&mut verdict.status, status.unwrap_or("").to_owned());
            keep(&mut verdict.rule_id, any(result, ["rule_id", "ruleId"]));
            keep(
                &mut verdict.rule_name,
                any(result, ["rule_name", "ruleName"]),
            );
            keep(
                &mut verdict.summary,
                any(result, ["summary", "description"]),
            );
            let attack = read_value(result, "attack_details")
                .or_else(|| read_value(result, "attackDetails"))
                .and_then(JsValue::as_object);
            for (key, ids) in [
                ("tactics", &mut verdict.tactics),
                ("techniques", &mut verdict.techniques),
            ] {
                let Some(JsValue::Array(named)) = attack.and_then(|a| read_value(a, key)) else {
                    continue;
                };
                for one in named.iter().filter_map(JsValue::as_object) {
                    let id = read_string(one, "id");
                    if !id.is_empty() && !ids.contains(&id) {
                        ids.push(id);
                    }
                }
            }
        }
        verdict
    }
}

/// Who a UDM noun (`principal`, `target`) names, its host and its addresses.
fn noun(event: &JsObject, at: &str) -> (String, String, Vec<String>) {
    let path = |leaf: &str| format!("{at}.{leaf}");
    let text = |leaf: &str| read_string(event, &path(leaf));
    let user = first_said(
        [
            "user.userid",
            "user.user_display_name",
            "user.userDisplayName",
            "user.email_addresses",
            "user.emailAddresses",
        ]
        .map(text),
    );
    let host = first_said([text("hostname"), text("asset.hostname")]);
    let ips = match read_string_array(event, &path("ip")) {
        none if none.is_empty() => read_string_array(event, &path("asset.ip")),
        ips => ips,
    };
    (user, host, ips)
}

/// Whether a record is a UDM event.
pub fn is_event(event: &JsObject) -> bool {
    !any(event, ["metadata.event_type", "metadata.eventType"]).is_empty()
}

/// A UDM event as a security event.
pub fn normalize(event: &JsObject) -> NormalizedEvent {
    let event_type = any(event, ["metadata.event_type", "metadata.eventType"]).to_uppercase();
    let words = prettify_event_type(&event_type);
    let (class, activity) = class_of(&event_type).unwrap_or((0, ""));
    let class_name = match ocsf_class_name(class) {
        Some(name) if class != 0 => name,
        _ if event_type.is_empty() => "Base Event",
        _ => &words,
    };
    let verdict = Verdict::of(event);
    let at = [
        "metadata.event_timestamp",
        "metadata.eventTimestamp",
        "metadata.collected_timestamp",
        "metadata.collectedTimestamp",
    ];
    let time = at.iter().find_map(|path| read_value(event, path));
    let (time, stored_time_range) = source_time_or_now(parse_event_time(time), false);
    let (principal_user, principal_host, principal_ips) = noun(event, "principal");
    let (target_user, target_host, target_ips) = noun(event, "target");
    let target_host = first_said([target_host, read_string(event, "target.domain.name")]);
    let port = js_string_to_number(&read_string(event, "target.port"));
    let process = processes_of(event, &event_type, class);
    let mut named = vec![
        principal_user.clone(),
        target_user.clone(),
        principal_host.clone(),
        target_host.clone(),
    ];
    named.extend(principal_ips.iter().chain(&target_ips).cloned());
    named.push(any(
        event,
        ["target.domain.name", "network.dns.questions.name"],
    ));
    let untitled = if event_type.is_empty() {
        "Security event".to_owned()
    } else {
        words.clone()
    };

    NormalizedEvent {
        time,
        stored_time_range,
        event_uid: match any(
            event,
            [
                "metadata.id",
                "metadata.product_log_id",
                "metadata.productLogId",
            ],
        ) {
            id if id.is_empty() => content_hash_event_uid(event),
            id => id,
        },
        activity_name: activity.to_owned(),
        status_name: verdict.status,
        message: first_said([
            read_string(event, "metadata.description"),
            verdict.summary,
            untitled,
        ]),
        vendor_name: any(event, ["metadata.vendor_name", "metadata.vendorName"]),
        product_name: any(event, ["metadata.product_name", "metadata.productName"]),
        rule_id: verdict.rule_id,
        rule_name: verdict.rule_name,
        mitre_tactics: verdict.tactics,
        mitre_techniques: verdict.techniques,
        principal_user,
        principal_host,
        principal_ip: principal_ips.into_iter().next().unwrap_or_default(),
        principal_process: any(
            event,
            [
                "principal.process.file.full_path",
                "principal.process.file.fullPath",
                "principal.process.command_line",
                "principal.process.commandLine",
            ],
        ),
        process_name: process.process_name,
        process_path: process.process_path,
        process_command_line: process.process_command_line,
        parent_process_name: process.parent_process_name,
        parent_process_path: process.parent_process_path,
        parent_process_command_line: process.parent_process_command_line,
        target_user,
        target_host,
        target_ip: target_ips.into_iter().next().unwrap_or_default(),
        target_port: if port.is_finite() { port as i32 } else { 0 },
        target_resource: any(
            event,
            [
                "target.resource.name",
                "target.url",
                "target.application",
                "target.file.full_path",
                "target.file.fullPath",
            ],
        ),
        observables: build_observables(&named),
        attributes: payload_attributes(event),
        ..event_of(
            (class, class_name),
            verdict.severity.unwrap_or(OcsfSeverity::Unknown),
        )
    }
}
