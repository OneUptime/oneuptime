//! OpenStack audit trail parser (`OpenStackAuditLogParser.ts`):
//! - Keystone CADF notifications (`identity.authenticate`, `identity.role_assignment.*`,
//!   `identity.<resource>.<operation>`).
//! - `keystonemiddleware` audit filter on other APIs (`audit.http.response` — changes and 401/403
//!   refusals, never routine reads or `/os-server-external-events`).
//! - Neutron `security_group_rule.create.end` for rules open to the world (one or several).
//! - Glance `image.create`/`image.update`/`image.activate` for public images.
//!
//! Credentials safety: only an allowlist of fields is kept in event attributes; raw CADF payloads
//! are never flattened whole.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use super::format::SecurityLogFormat;
use super::js::{js_date_parse, js_len, js_lower, js_trim};
use super::json::{js_to_string, parse as parse_json, JsObject, JsValue};
use super::log_line::{
    build_log_security_event, cut_text, read_attribute, read_ip_address, read_ip_address_only,
    read_port, read_remote_ip_address, LogSecurityEventInput, SecurityLogLine,
    MAX_JSON_LINE_LENGTH, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH,
};
use super::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;

/// Vendor name stamped on OpenStack audit events (`OPENSTACK_AUDIT_VENDOR`).
pub const OPENSTACK_AUDIT_VENDOR: &str = "OpenStack";

/// Logger prefix written by `oslo.messaging`'s `log` driver
/// (`OPENSTACK_NOTIFICATION_LOGGER_PREFIX`).
pub const OPENSTACK_NOTIFICATION_LOGGER_PREFIX: &str = "oslo.messaging.notification.";

/// Stored event attribute keys (`OpenStackAuditAttribute`). Never rename.
pub mod openstack_audit_attribute {
    pub const EVENT_TYPE: &str = "openstack.audit.event_type";
    pub const ACTION: &str = "openstack.audit.action";
    pub const OUTCOME: &str = "openstack.audit.outcome";
    pub const INITIATOR_ID: &str = "openstack.audit.initiator_id";
    pub const INITIATOR_NAME: &str = "openstack.audit.initiator_name";
    pub const INITIATOR_PROJECT_ID: &str = "openstack.audit.initiator_project_id";
    pub const INITIATOR_ADDRESS: &str = "openstack.audit.initiator_address";
    pub const TARGET_TYPE: &str = "openstack.audit.target_type";
    pub const TARGET_ID: &str = "openstack.audit.target_id";
    pub const TARGET_NAME: &str = "openstack.audit.target_name";
    pub const PROJECT_ID: &str = "openstack.audit.project_id";
    pub const PROJECT_NAME: &str = "openstack.audit.project_name";
    pub const USER_ID: &str = "openstack.audit.user_id";
    pub const USER_NAME: &str = "openstack.audit.user_name";
    pub const GROUP_ID: &str = "openstack.audit.group_id";
    pub const DOMAIN_ID: &str = "openstack.audit.domain_id";
    pub const ROLE_ID: &str = "openstack.audit.role_id";
    pub const REASON_CODE: &str = "openstack.audit.reason_code";
    pub const REASON: &str = "openstack.audit.reason";
    pub const REQUEST_PATH: &str = "openstack.audit.request_path";
    pub const REQUEST_ID: &str = "openstack.audit.request_id";
    pub const CLOUD: &str = "openstack.audit.cloud";
    pub const SIGNAL: &str = "openstack.audit.signal";
    pub const OPEN_PORT: &str = "openstack.audit.open_port";
    pub const PART_KIND: &str = "openstack.audit.part_kind";
    pub const PART_ID: &str = "openstack.audit.part_id";
    pub const PART_NAME: &str = "openstack.audit.part_name";
}

/// Signal values read by detection rules (`OpenStackAuditSignal`).
pub mod openstack_audit_signal {
    pub const SECURITY_GROUP_OPEN_SENSITIVE: &str = "security-group-open-sensitive";
    pub const SECURITY_GROUP_OPEN: &str = "security-group-open";
    pub const IMAGE_PUBLIC: &str = "image-public";
}

const AUTHENTICATION_CLASS_UID: i32 = 3002;
const ACCOUNT_CHANGE_CLASS_UID: i32 = 3001;
const USER_ACCESS_CLASS_UID: i32 = 3005;
const API_ACTIVITY_CLASS_UID: i32 = 6003;

const CADF_EVENT_TYPE_URI: &str = "/cloud/audit/";
const MAX_RULES_PER_NOTIFICATION: usize = 200;
const CADF_UNKNOWN: &str = "unknown";

/// Sensitive ports considered an open door when exposed to `0.0.0.0/0` / `::/0`
/// (`OPENSTACK_SENSITIVE_PORTS`).
pub const OPENSTACK_SENSITIVE_PORTS: [u16; 24] = [
    22, 23, 135, 139, 445, 1433, 1521, 2375, 2376, 2379, 3306, 3389, 4369, 5432, 5672, 5900, 5985,
    5986, 6379, 6443, 9200, 11211, 15672, 27017,
];

const HIGH_VALUE_IDENTITY_RESOURCES: &[&str] = &[
    "application_credential",
    "credential",
    "trust",
    "role",
    "policy",
    "access_token",
    "request_token",
    "consumer",
];

/// A path segment's human noun and optional `OpenStackResource.kind` (`OpenStackPathPart`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenStackPathPart {
    /// Human noun (e.g. `"instance"`, `"volume"`, `"floating IP"`).
    pub noun: &'static str,
    /// `OpenStackResource.kind` string when tracked in inventory (e.g. `"Instance"`).
    pub kind: Option<&'static str>,
}

const PARTS_BY_PATH_WORD: &[(&str, OpenStackPathPart)] = &[
    (
        "servers",
        OpenStackPathPart {
            noun: "instance",
            kind: Some("Instance"),
        },
    ),
    (
        "volumes",
        OpenStackPathPart {
            noun: "volume",
            kind: Some("Volume"),
        },
    ),
    (
        "snapshots",
        OpenStackPathPart {
            noun: "snapshot",
            kind: Some("Snapshot"),
        },
    ),
    (
        "backups",
        OpenStackPathPart {
            noun: "backup",
            kind: Some("Backup"),
        },
    ),
    (
        "images",
        OpenStackPathPart {
            noun: "image",
            kind: Some("Image"),
        },
    ),
    (
        "networks",
        OpenStackPathPart {
            noun: "network",
            kind: Some("Network"),
        },
    ),
    (
        "subnets",
        OpenStackPathPart {
            noun: "subnet",
            kind: Some("Subnet"),
        },
    ),
    (
        "routers",
        OpenStackPathPart {
            noun: "router",
            kind: Some("Router"),
        },
    ),
    (
        "floatingips",
        OpenStackPathPart {
            noun: "floating IP",
            kind: Some("FloatingIp"),
        },
    ),
    (
        "ports",
        OpenStackPathPart {
            noun: "port",
            kind: None,
        },
    ),
    (
        "security-groups",
        OpenStackPathPart {
            noun: "security group",
            kind: None,
        },
    ),
    (
        "security-group-rules",
        OpenStackPathPart {
            noun: "security group rule",
            kind: None,
        },
    ),
    (
        "attachments",
        OpenStackPathPart {
            noun: "volume attachment",
            kind: None,
        },
    ),
    (
        "os-services",
        OpenStackPathPart {
            noun: "compute service",
            kind: None,
        },
    ),
];

const INTERNAL_PATH_ENDINGS: &[&str] = &["/os-server-external-events"];

const PROTOCOLS_WITH_PORTS: &[&str] = &[
    "tcp", "udp", "dccp", "sctp", "udplite", "6", "17", "33", "132", "136",
];

/// Required prefilter marker (`OPENSTACK_AUDIT_PREFILTER_REQUIRES`).
pub const OPENSTACK_AUDIT_PREFILTER_REQUIRES: &str = "\"event_type\"";

/// Prefilter words (`OPENSTACK_AUDIT_PREFILTER_WORDS`).
pub const OPENSTACK_AUDIT_PREFILTER_WORDS: &[&str] = &[
    "\"event_type\":\"identity.",
    "\"event_type\": \"identity.",
    "\"event_type\":\"audit.http.response",
    "\"event_type\": \"audit.http.response",
    "\"event_type\":\"security_group_rule.create.end",
    "\"event_type\": \"security_group_rule.create.end",
    "\"visibility\":\"public\"",
    "\"visibility\": \"public\"",
];

// ---------- OpenStack pure helpers (OpenStackLogs.ts, OpenStackNotifications.ts) ----------

/// `isOpenStackUuid`: standard 36-character dashed UUID.
pub fn is_openstack_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// `isOpenStackKeystoneId`: 32 hex digits, with or without UUID dashes.
pub fn is_openstack_keystone_id(value: &str) -> bool {
    if is_openstack_uuid(value) {
        return true;
    }
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `findJsonObjectEnd`: byte index of the closing `}` matching the `{` at `start`, skipping
/// quoted strings and backslash escapes; `None` if unbalanced.
pub fn find_json_object_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        if in_string {
            if b == b'\\' {
                idx += 2;
                continue;
            }
            if b == b'"' {
                in_string = false;
            }
        } else if b == b'"' {
            in_string = true;
        } else if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(idx);
            }
        }
        idx += 1;
    }
    None
}

/// `readOpenStackNotificationTime`: parses an ISO-8601 or `YYYY-MM-DD HH:MM:SS...` timestamp,
/// assuming UTC when no zone offset is present.
pub fn read_openstack_notification_time(value: Option<&JsValue>) -> Option<DateTime<Utc>> {
    let JsValue::String(raw) = value? else {
        return None;
    };
    let text = js_trim(raw);
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    let has_zone = text.ends_with('Z')
        || text.ends_with('z')
        || text.get(10..).is_some_and(|rest| rest.contains('+'))
        || text.get(11..).is_some_and(|rest| rest.contains('-'));
    let mut iso = text.to_owned();
    if iso.as_bytes().get(10) == Some(&b' ') {
        iso.replace_range(10..11, "T");
    }
    if !has_zone {
        iso.push('Z');
    }
    js_date_parse(&iso)
}

// ---------- reading helpers ----------

fn as_object(value: Option<&JsValue>) -> Option<&JsObject> {
    match value {
        Some(JsValue::Object(obj)) => Some(obj),
        _ => None,
    }
}

fn read_text(source: Option<&JsObject>, keys: &[&str]) -> String {
    let Some(source) = source else {
        return String::new();
    };
    for &key in keys {
        match source.get(key) {
            Some(JsValue::String(s)) => {
                let trimmed = js_trim(s);
                if !trimmed.is_empty() {
                    return cut_text(trimmed, MAX_RECORD_ATTRIBUTE_VALUE_LENGTH);
                }
            }
            Some(JsValue::Number(n)) if n.is_finite() => {
                return js_to_string(&JsValue::Number(*n));
            }
            _ => {}
        }
    }
    String::new()
}

fn read_known(source: Option<&JsObject>, keys: &[&str]) -> String {
    let value = read_text(source, keys);
    if value.eq_ignore_ascii_case(CADF_UNKNOWN) {
        String::new()
    } else {
        value
    }
}

/// `readOpenStackAuditNotification`: parses the notification JSON object from a log line.
pub fn read_openstack_audit_notification(body: &str) -> Option<JsObject> {
    if body.is_empty()
        || js_len(body) > MAX_JSON_LINE_LENGTH
        || !body.contains(OPENSTACK_AUDIT_PREFILTER_REQUIRES)
    {
        return None;
    }
    let start = body.find('{')?;
    let end = find_json_object_end(body, start)?;
    match parse_json(&body[start..=end])? {
        JsValue::Object(obj) => Some(obj),
        _ => None,
    }
}

fn without_query_string(path: &str) -> &str {
    match path.find('?') {
        Some(mark) => &path[..mark],
        None => path,
    }
}

fn set_attr(attributes: &mut Map<String, Value>, key: &str, value: &str) {
    if !value.is_empty() {
        attributes.insert(key.to_owned(), Value::String(value.to_owned()));
    }
}

/// `readOpenStackPartOfPath`: the first UUID after a known OpenStack resource path word.
pub fn read_openstack_part_of_path(path: &str) -> Option<(OpenStackPathPart, String)> {
    let words: Vec<&str> = path.split('/').collect();
    for idx in 1..words.len() {
        let prev = words[idx - 1];
        if let Some((_, part)) = PARTS_BY_PATH_WORD.iter().find(|(word, _)| *word == prev) {
            if is_openstack_uuid(words[idx]) {
                return Some((*part, words[idx].to_owned()));
            }
        }
    }
    None
}

/// `describeOpenStackPart`: human label for a part (`"instance web-1"`).
pub fn describe_openstack_part(kind: &str, id_or_name: &str) -> String {
    let noun = PARTS_BY_PATH_WORD
        .iter()
        .find_map(|(_, part)| (part.kind == Some(kind)).then_some(part.noun))
        .unwrap_or(kind);
    format!("{noun} {id_or_name}")
}

/// `describeOpenStackUser`: prefixes bare Keystone user IDs so they don't look like hashes.
pub fn describe_openstack_user(id: &str) -> String {
    format!("user {id}")
}

/// `describeOpenStackProject`: `"project <id_or_name>"`.
pub fn describe_openstack_project(project: &str) -> String {
    format!("project {project}")
}

fn names_of(mut event: NormalizedEvent, more: &[&str]) -> NormalizedEvent {
    let mut names: Vec<String> = event
        .observables
        .iter()
        .map(|value| {
            if (value == &event.principal_user || value == &event.target_user)
                && is_openstack_keystone_id(value)
            {
                describe_openstack_user(value)
            } else {
                value.clone()
            }
        })
        .collect();
    for &value in more {
        if !value.is_empty() && !names.iter().any(|existing| existing == value) {
            names.push(value.to_owned());
        }
    }
    event.observables = names;
    event
}

struct Initiator {
    id: String,
    name: String,
    project_id: String,
    address: String,
}

fn read_initiator(line: &SecurityLogLine, payload: &JsObject) -> Initiator {
    let initiator = as_object(payload.get("initiator"));
    let host = initiator.and_then(|init| as_object(init.get("host")));
    let typed = read_known(initiator, &["user_name"]);
    let id = {
        let from_cadf = if !typed.is_empty() {
            read_known(initiator, &["user_id"])
        } else {
            read_known(initiator, &["user_id", "id"])
        };
        if !from_cadf.is_empty() {
            from_cadf
        } else {
            read_attribute(&line.attributes, &["openstack.user_id"])
        }
    };
    let name = {
        let from_cadf = read_known(initiator, &["username", "name"]);
        if !from_cadf.is_empty() {
            from_cadf
        } else if !typed.is_empty() {
            typed
        } else {
            read_attribute(&line.attributes, &["openstack.user_name"])
        }
    };
    Initiator {
        id,
        name,
        project_id: read_known(initiator, &["project_id"]),
        address: read_ip_address(&read_text(host, &["address"])),
    }
}

fn read_cloud(line: &SecurityLogLine) -> String {
    read_attribute(
        &line.attributes,
        &["resource.openstack.cloud.name", "openstack.cloud.name"],
    )
}

fn status_of(outcome: &str) -> &'static str {
    if outcome.eq_ignore_ascii_case("success") {
        "Success"
    } else {
        "Failure"
    }
}

fn base_attributes(
    line: &SecurityLogLine,
    event_type: &str,
    initiator: &Initiator,
    action: &str,
    outcome: &str,
    payload: &JsObject,
) -> Map<String, Value> {
    let mut attrs = Map::new();
    let target = as_object(payload.get("target"));
    let reason = as_object(payload.get("reason"));

    set_attr(
        &mut attrs,
        openstack_audit_attribute::EVENT_TYPE,
        event_type,
    );
    set_attr(&mut attrs, openstack_audit_attribute::ACTION, action);
    set_attr(&mut attrs, openstack_audit_attribute::OUTCOME, outcome);
    set_attr(
        &mut attrs,
        openstack_audit_attribute::INITIATOR_ID,
        &initiator.id,
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::INITIATOR_NAME,
        &initiator.name,
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::INITIATOR_PROJECT_ID,
        &initiator.project_id,
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::INITIATOR_ADDRESS,
        &read_ip_address_only(&initiator.address),
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::TARGET_TYPE,
        &read_known(target, &["typeURI"]),
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::TARGET_ID,
        &read_known(target, &["id"]),
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::TARGET_NAME,
        &read_known(target, &["name"]),
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::REASON_CODE,
        &read_text(reason, &["reasonCode"]),
    );
    set_attr(
        &mut attrs,
        openstack_audit_attribute::REASON,
        &read_text(reason, &["reasonType"]),
    );
    let req_id = {
        let from_attr = read_attribute(&line.attributes, &["openstack.request_id"]);
        if !from_attr.is_empty() {
            from_attr
        } else {
            read_text(as_object(payload.get("initiator")), &["request_id"])
        }
    };
    set_attr(&mut attrs, openstack_audit_attribute::REQUEST_ID, &req_id);
    set_attr(
        &mut attrs,
        openstack_audit_attribute::CLOUD,
        &read_cloud(line),
    );
    attrs
}

fn who_of(initiator: &Initiator) -> &str {
    if !initiator.name.is_empty() {
        &initiator.name
    } else if !initiator.id.is_empty() {
        &initiator.id
    } else {
        "Someone"
    }
}

fn principal_user_of(initiator: &Initiator) -> String {
    if !initiator.name.is_empty() {
        initiator.name.clone()
    } else {
        initiator.id.clone()
    }
}

fn parse_authentication(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Option<NormalizedEvent> {
    let outcome = js_lower(&read_text(Some(payload), &["outcome"]));
    if outcome.is_empty() || outcome == "pending" {
        return None;
    }
    let initiator = read_initiator(line, payload);
    let who = who_of(&initiator);
    let is_success = outcome == "success";
    let action_raw = read_text(Some(payload), &["action"]);
    let action = if action_raw.is_empty() {
        "authenticate"
    } else {
        action_raw.as_str()
    };
    let attributes = base_attributes(line, event_type, &initiator, action, &outcome, payload);

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        AUTHENTICATION_CLASS_UID,
        if is_success {
            OcsfSeverity::Informational
        } else {
            OcsfSeverity::Low
        },
    );
    input.activity_name = "Logon".to_owned();
    input.status_name = status_of(&outcome).to_owned();
    input.message = if is_success {
        format!("{who} signed in to OpenStack")
    } else {
        format!("{who} failed to sign in to OpenStack")
    };
    input.time = time;
    input.principal_user = principal_user_of(&initiator);
    input.principal_ip = read_remote_ip_address(&initiator.address);
    input.target_host = read_cloud(line);
    input.target_resource = "Keystone".to_owned();
    input.attributes = attributes;
    input.event_uid = uid.to_owned();

    Some(names_of(build_log_security_event(input), &[]))
}

fn parse_role_assignment(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Option<NormalizedEvent> {
    let initiator = read_initiator(line, payload);
    let who = who_of(&initiator);
    let outcome = js_lower(&read_text(Some(payload), &["outcome"]));
    let action = read_text(Some(payload), &["action"]);
    let role = read_text(Some(payload), &["role"]);
    let project = read_text(Some(payload), &["project"]);
    let domain = read_text(Some(payload), &["domain"]);
    let user = read_text(Some(payload), &["user"]);
    let group = read_text(Some(payload), &["group"]);
    let is_grant = event_type.ends_with(".created");

    let mut attributes = base_attributes(line, event_type, &initiator, &action, &outcome, payload);
    set_attr(&mut attributes, openstack_audit_attribute::ROLE_ID, &role);
    set_attr(
        &mut attributes,
        openstack_audit_attribute::PROJECT_ID,
        &project,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::DOMAIN_ID,
        &domain,
    );
    set_attr(&mut attributes, openstack_audit_attribute::USER_ID, &user);
    set_attr(&mut attributes, openstack_audit_attribute::GROUP_ID, &group);

    attributes.remove(openstack_audit_attribute::TARGET_ID);
    attributes.remove(openstack_audit_attribute::TARGET_TYPE);
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_ID,
        if !project.is_empty() {
            &project
        } else {
            &domain
        },
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_TYPE,
        if !project.is_empty() {
            "project"
        } else if !domain.is_empty() {
            "domain"
        } else {
            "system"
        },
    );

    if !project.is_empty() {
        set_attr(
            &mut attributes,
            openstack_audit_attribute::PART_KIND,
            "Project",
        );
        set_attr(
            &mut attributes,
            openstack_audit_attribute::PART_ID,
            &project,
        );
    }

    let project_desc = if project.is_empty() {
        String::new()
    } else {
        describe_openstack_project(&project)
    };
    let where_str = if !project_desc.is_empty() {
        project_desc.clone()
    } else if !domain.is_empty() {
        format!("domain {domain}")
    } else {
        "the system".to_owned()
    };
    let whom = if !user.is_empty() {
        user.clone()
    } else if !group.is_empty() {
        format!("group {group}")
    } else {
        "someone".to_owned()
    };
    let inherited = if matches!(
        payload.get("inherited_to_projects"),
        Some(JsValue::Bool(true))
    ) {
        ", and every project under it"
    } else {
        ""
    };

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        USER_ACCESS_CLASS_UID,
        OcsfSeverity::Medium,
    );
    input.activity_name = if is_grant {
        "Assign Privileges".to_owned()
    } else {
        "Revoke Privileges".to_owned()
    };
    input.status_name = status_of(&outcome).to_owned();
    input.message = if is_grant {
        format!("{who} granted role {role} to {whom} on {where_str}{inherited}")
    } else {
        format!("{who} took role {role} from {whom} on {where_str}{inherited}")
    };
    input.time = time;
    input.principal_user = principal_user_of(&initiator);
    input.principal_ip = read_remote_ip_address(&initiator.address);
    input.target_user = user;
    input.target_host = read_cloud(line);
    input.target_resource = where_str;
    input.attributes = attributes;
    input.event_uid = uid.to_owned();

    Some(names_of(
        build_log_security_event(input),
        &[project_desc.as_str()],
    ))
}

fn parse_identity_change(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Option<NormalizedEvent> {
    let mut words = event_type.split('.');
    let _ = words.next();
    let named = words.next().unwrap_or("");
    let resource = match named.find(':') {
        Some(idx) => &named[idx + 1..],
        None => named,
    };
    let operation = words.next().unwrap_or("");
    if resource.is_empty() || operation.is_empty() {
        return None;
    }

    let initiator = read_initiator(line, payload);
    let who = who_of(&initiator);
    let outcome = js_lower(&read_text(Some(payload), &["outcome"]));
    let id = {
        let info = read_text(Some(payload), &["resource_info"]);
        if !info.is_empty() {
            info
        } else {
            read_text(as_object(payload.get("target")), &["id"])
        }
    };
    let action_raw = read_text(Some(payload), &["action"]);
    let action = if action_raw.is_empty() {
        format!("{operation}.{resource}")
    } else {
        action_raw
    };
    let effective_outcome = if outcome.is_empty() {
        "success"
    } else {
        outcome.as_str()
    };
    let mut attributes = base_attributes(
        line,
        event_type,
        &initiator,
        &action,
        effective_outcome,
        payload,
    );

    let noun = resource.replace('_', " ");
    let mut target_resource = if id.is_empty() {
        noun.clone()
    } else {
        format!("{noun} {id}")
    };
    let mut project = String::new();

    if resource == "project" && !id.is_empty() {
        project = describe_openstack_project(&id);
        set_attr(&mut attributes, openstack_audit_attribute::PROJECT_ID, &id);
        set_attr(
            &mut attributes,
            openstack_audit_attribute::PART_KIND,
            "Project",
        );
        set_attr(&mut attributes, openstack_audit_attribute::PART_ID, &id);
        target_resource = project.clone();
    }
    if resource == "user" && !id.is_empty() {
        set_attr(&mut attributes, openstack_audit_attribute::USER_ID, &id);
    }

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        if resource == "user" {
            ACCOUNT_CHANGE_CLASS_UID
        } else {
            API_ACTIVITY_CLASS_UID
        },
        if HIGH_VALUE_IDENTITY_RESOURCES.contains(&resource) {
            OcsfSeverity::Medium
        } else {
            OcsfSeverity::Low
        },
    );
    input.activity_name = operation.to_owned();
    input.status_name = if outcome.is_empty() {
        "Success".to_owned()
    } else {
        status_of(&outcome).to_owned()
    };
    input.message = if id.is_empty() {
        format!("{who} {operation} {noun}")
    } else {
        format!("{who} {operation} {noun} {id}")
    };
    input.time = time;
    input.principal_user = principal_user_of(&initiator);
    input.principal_ip = read_remote_ip_address(&initiator.address);
    input.target_user = if resource == "user" {
        id
    } else {
        String::new()
    };
    input.target_host = read_cloud(line);
    input.target_resource = target_resource;
    input.attributes = attributes;
    input.event_uid = uid.to_owned();

    Some(names_of(
        build_log_security_event(input),
        &[project.as_str()],
    ))
}

fn parse_api_call(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Option<NormalizedEvent> {
    let action = read_text(Some(payload), &["action"]);
    let outcome = js_lower(&read_text(Some(payload), &["outcome"]));
    let reason = as_object(payload.get("reason"));
    let code = read_text(reason, &["reasonCode"]);
    let is_refused = code == "401" || code == "403";
    let is_read = action == "read" || action.starts_with("read/");

    if (is_read && !is_refused) || outcome.is_empty() || outcome == "pending" {
        return None;
    }

    let raw_path = read_text(Some(payload), &["requestPath"]);
    let path = without_query_string(&raw_path);
    if INTERNAL_PATH_ENDINGS
        .iter()
        .any(|ending| path.ends_with(ending))
    {
        return None;
    }

    let initiator = read_initiator(line, payload);
    let who = who_of(&initiator);
    let part = read_openstack_part_of_path(path);
    let mut attributes = base_attributes(line, event_type, &initiator, &action, &outcome, payload);
    set_attr(
        &mut attributes,
        openstack_audit_attribute::REQUEST_PATH,
        path,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::PROJECT_ID,
        &initiator.project_id,
    );

    if let Some((part_meta, part_id)) = &part {
        if let Some(kind) = part_meta.kind {
            set_attr(&mut attributes, openstack_audit_attribute::PART_KIND, kind);
        }
        set_attr(&mut attributes, openstack_audit_attribute::PART_ID, part_id);
    }

    let what = match &part {
        Some((part_meta, part_id)) => format!("{} {part_id}", part_meta.noun),
        None => {
            let target_type = read_known(as_object(payload.get("target")), &["typeURI"]);
            if !target_type.is_empty() {
                target_type
            } else {
                path.to_owned()
            }
        }
    };
    let project = if initiator.project_id.is_empty() {
        String::new()
    } else {
        describe_openstack_project(&initiator.project_id)
    };

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        API_ACTIVITY_CLASS_UID,
        if is_refused {
            OcsfSeverity::Medium
        } else {
            OcsfSeverity::Informational
        },
    );
    input.activity_name = action.clone();
    input.status_name = status_of(&outcome).to_owned();
    input.message = if is_refused {
        format!("{who} was refused {action} on {what} ({code})")
    } else {
        format!("{who} {action} on {what}")
    };
    input.time = time;
    input.principal_user = principal_user_of(&initiator);
    input.principal_ip = read_remote_ip_address(&initiator.address);
    input.target_host = read_cloud(line);
    input.target_resource = if project.is_empty() {
        what.clone()
    } else {
        format!("{project} {what}")
    };
    input.attributes = attributes;
    input.event_uid = uid.to_owned();

    let extra_part = if part.is_some() { what.as_str() } else { "" };
    Some(names_of(
        build_log_security_event(input),
        &[project.as_str(), extra_part],
    ))
}

/// `isOpenStackPortInRule`.
pub fn is_openstack_port_in_rule(port: u16, min: Option<u16>, max: Option<u16>) -> bool {
    if min.is_none() && max.is_none() {
        return true;
    }
    let lo = min.unwrap_or(port);
    let hi = max.unwrap_or(port);
    port >= lo && port <= hi
}

fn read_rule_number(value: Option<&JsValue>) -> Option<u16> {
    match value {
        Some(JsValue::Number(n)) if n.is_finite() && *n >= 0.0 && *n <= 65535.0 =>
        {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            Some(*n as u16)
        }
        Some(JsValue::String(s)) if !js_trim(s).is_empty() => {
            let port = read_port(s);
            u16::try_from(port).ok().filter(|&p| p > 0)
        }
        _ => None,
    }
}

/// `isOpenStackRuleOpenToWorld`.
pub fn is_openstack_rule_open_to_world(rule: &JsObject) -> bool {
    let direction = js_lower(&read_text(Some(rule), &["direction"]));
    let prefix = read_text(Some(rule), &["remote_ip_prefix"]);
    let group = read_text(Some(rule), &["remote_group_id"]);
    let address_group = read_text(Some(rule), &["remote_address_group_id"]);

    direction == "ingress"
        && group.is_empty()
        && address_group.is_empty()
        && (prefix.is_empty() || prefix == "0.0.0.0/0" || prefix == "::/0")
}

fn parse_security_group_rule(
    line: &SecurityLogLine,
    event_type: &str,
    rule: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
    record_index: Option<usize>,
) -> Option<NormalizedEvent> {
    if !is_openstack_rule_open_to_world(rule) {
        return None;
    }
    let min = read_rule_number(rule.get("port_range_min"));
    let max = read_rule_number(rule.get("port_range_max"));
    let protocol = js_lower(&read_text(Some(rule), &["protocol"]));
    let has_ports = protocol.is_empty() || PROTOCOLS_WITH_PORTS.contains(&protocol.as_str());
    let open_port = if has_ports {
        OPENSTACK_SENSITIVE_PORTS
            .iter()
            .copied()
            .find(|&port| is_openstack_port_in_rule(port, min, max))
    } else {
        None
    };

    let group_id = read_text(Some(rule), &["security_group_id"]);
    let project = read_text(Some(rule), &["project_id", "tenant_id"]);
    let who_attr = read_attribute(
        &line.attributes,
        &["openstack.user_name", "openstack.user_id"],
    );
    let who = if who_attr.is_empty() {
        "Someone"
    } else {
        who_attr.as_str()
    };
    let raw_prefix = read_text(Some(rule), &["remote_ip_prefix"]);
    let prefix = if raw_prefix.is_empty() {
        "anywhere"
    } else {
        raw_prefix.as_str()
    };
    let reach = if !has_ports {
        format!("for {protocol}")
    } else {
        match (min, max) {
            (None, None) => "on every port".to_owned(),
            (Some(lo), Some(hi)) if lo != hi => format!("on ports {lo} to {hi}"),
            (Some(p), _) | (_, Some(p)) => format!("on port {p}"),
        }
    };
    let project_name = if project.is_empty() {
        String::new()
    } else {
        describe_openstack_project(&project)
    };

    let mut attributes = Map::new();
    set_attr(
        &mut attributes,
        openstack_audit_attribute::EVENT_TYPE,
        event_type,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::ACTION,
        "create.security_group_rule",
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::OUTCOME,
        "success",
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::PROJECT_ID,
        &project,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_TYPE,
        "security_group",
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_ID,
        &group_id,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::CLOUD,
        &read_cloud(line),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::INITIATOR_ID,
        &read_attribute(&line.attributes, &["openstack.user_id"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::INITIATOR_NAME,
        &read_attribute(&line.attributes, &["openstack.user_name"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::REQUEST_ID,
        &read_attribute(&line.attributes, &["openstack.request_id"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::SIGNAL,
        if open_port.is_some() {
            openstack_audit_signal::SECURITY_GROUP_OPEN_SENSITIVE
        } else {
            openstack_audit_signal::SECURITY_GROUP_OPEN
        },
    );
    if let Some(port) = open_port {
        set_attr(
            &mut attributes,
            openstack_audit_attribute::OPEN_PORT,
            &port.to_string(),
        );
    }

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        API_ACTIVITY_CLASS_UID,
        if open_port.is_some() {
            OcsfSeverity::High
        } else {
            OcsfSeverity::Informational
        },
    );
    input.activity_name = "create".to_owned();
    input.status_name = "Success".to_owned();
    input.message = if project_name.is_empty() {
        format!("{who} opened security group {group_id} to {prefix} {reach}")
    } else {
        format!("{who} opened security group {group_id} to {prefix} {reach} in {project_name}")
    };
    input.time = time;
    input.principal_user = who_attr;
    input.target_host = read_cloud(line);
    input.target_port = i32::from(open_port.unwrap_or(0));
    input.target_resource = if project_name.is_empty() {
        format!("security group {group_id}")
    } else {
        format!("{project_name} security group {group_id}")
    };
    input.attributes = attributes;
    input.event_uid = if uid.is_empty() {
        String::new()
    } else if let Some(idx) = record_index {
        format!("{uid}:{idx}")
    } else {
        uid.to_owned()
    };
    input.record_index = record_index;

    Some(names_of(
        build_log_security_event(input),
        &[project_name.as_str()],
    ))
}

fn parse_security_group_rules(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Vec<NormalizedEvent> {
    if let Some(one) = as_object(payload.get("security_group_rule")) {
        return parse_security_group_rule(line, event_type, one, uid, time, None)
            .into_iter()
            .collect();
    }
    let Some(JsValue::Array(several)) = payload.get("security_group_rules") else {
        return Vec::new();
    };
    several
        .iter()
        .take(MAX_RULES_PER_NOTIFICATION)
        .filter_map(|v| match v {
            JsValue::Object(obj) => Some(obj),
            _ => None,
        })
        .enumerate()
        .filter_map(|(idx, rule)| {
            parse_security_group_rule(line, event_type, rule, uid, time, Some(idx))
        })
        .collect()
}

fn image_event_verb(event_type: &str) -> Option<&'static str> {
    match event_type {
        "image.create" => Some("created"),
        "image.update" => Some("changed"),
        "image.activate" => Some("activated"),
        _ => None,
    }
}

fn parse_image(
    line: &SecurityLogLine,
    event_type: &str,
    payload: &JsObject,
    uid: &str,
    time: Option<DateTime<Utc>>,
) -> Option<NormalizedEvent> {
    let verb = image_event_verb(event_type)?;
    if !read_text(Some(payload), &["visibility"]).eq_ignore_ascii_case("public") {
        return None;
    }

    let id = read_text(Some(payload), &["id"]);
    let name = read_text(Some(payload), &["name"]);
    let owner = read_text(Some(payload), &["owner"]);
    let who_attr = read_attribute(
        &line.attributes,
        &["openstack.user_name", "openstack.user_id"],
    );
    let who = if who_attr.is_empty() {
        "Someone"
    } else {
        who_attr.as_str()
    };

    let mut attributes = Map::new();
    set_attr(
        &mut attributes,
        openstack_audit_attribute::EVENT_TYPE,
        event_type,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::ACTION,
        event_type,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::OUTCOME,
        "success",
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::PROJECT_ID,
        &owner,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_TYPE,
        "image",
    );
    set_attr(&mut attributes, openstack_audit_attribute::TARGET_ID, &id);
    set_attr(
        &mut attributes,
        openstack_audit_attribute::TARGET_NAME,
        &name,
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::CLOUD,
        &read_cloud(line),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::INITIATOR_ID,
        &read_attribute(&line.attributes, &["openstack.user_id"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::INITIATOR_NAME,
        &read_attribute(&line.attributes, &["openstack.user_name"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::REQUEST_ID,
        &read_attribute(&line.attributes, &["openstack.request_id"]),
    );
    set_attr(
        &mut attributes,
        openstack_audit_attribute::PART_KIND,
        "Image",
    );
    set_attr(&mut attributes, openstack_audit_attribute::PART_ID, &id);
    set_attr(
        &mut attributes,
        openstack_audit_attribute::SIGNAL,
        openstack_audit_signal::IMAGE_PUBLIC,
    );

    let project = if owner.is_empty() {
        String::new()
    } else {
        describe_openstack_project(&owner)
    };
    let image = describe_openstack_part("Image", if !name.is_empty() { &name } else { &id });

    let mut input = LogSecurityEventInput::new(
        line,
        SecurityLogFormat::OpenStackAudit,
        API_ACTIVITY_CLASS_UID,
        OcsfSeverity::Low,
    );
    input.activity_name = event_type.to_owned();
    input.status_name = "Success".to_owned();
    input.message = format!("{who} {verb} public {image}");
    input.time = time;
    input.principal_user = who_attr;
    input.target_host = read_cloud(line);
    input.target_resource = if project.is_empty() {
        image.clone()
    } else {
        format!("{project} {image}")
    };
    input.attributes = attributes;
    input.event_uid = uid.to_owned();

    Some(names_of(
        build_log_security_event(input),
        &[project.as_str(), image.as_str()],
    ))
}

fn is_from_the_log_driver(line: &SecurityLogLine) -> bool {
    let logger = read_attribute(&line.attributes, &["openstack.logger"]);
    if !logger.is_empty() {
        return logger.starts_with(OPENSTACK_NOTIFICATION_LOGGER_PREFIX);
    }
    let Some(json_start) = line.body.find('{') else {
        return false;
    };
    if json_start == 0 {
        return true;
    }
    line.body
        .find(OPENSTACK_NOTIFICATION_LOGGER_PREFIX)
        .is_some_and(|prefix| prefix < json_start)
}

/// `OpenStackAuditLogParser.parse`.
pub fn parse(line: &SecurityLogLine) -> Vec<NormalizedEvent> {
    if !is_from_the_log_driver(line) {
        return Vec::new();
    }
    let Some(notification) = read_openstack_audit_notification(&line.body) else {
        return Vec::new();
    };
    let Some(payload) = as_object(notification.get("payload")) else {
        return Vec::new();
    };
    let event_type = read_text(Some(&notification), &["event_type"]);
    if event_type.is_empty() {
        return Vec::new();
    }

    let type_uri = read_text(Some(payload), &["typeURI"]);
    let time = read_openstack_notification_time(payload.get("eventTime"))
        .or_else(|| read_openstack_notification_time(notification.get("timestamp")));
    let message_id = read_text(Some(&notification), &["message_id"]);
    let uid = if message_id.is_empty() {
        String::new()
    } else {
        format!("openstack-audit:{message_id}")
    };

    if event_type == "security_group_rule.create.end" {
        return parse_security_group_rules(line, &event_type, payload, &uid, time);
    }

    let event = if type_uri.contains(CADF_EVENT_TYPE_URI) {
        if event_type == "identity.authenticate" {
            parse_authentication(line, &event_type, payload, &uid, time)
        } else if event_type.starts_with("identity.role_assignment.") {
            parse_role_assignment(line, &event_type, payload, &uid, time)
        } else if event_type.starts_with("identity.") {
            parse_identity_change(line, &event_type, payload, &uid, time)
        } else if event_type == "audit.http.response" {
            parse_api_call(line, &event_type, payload, &uid, time)
        } else {
            None
        }
    } else if event_type.starts_with("image.") {
        parse_image(line, &event_type, payload, &uid, time)
    } else {
        None
    };

    event.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(body: &str) -> SecurityLogLine {
        SecurityLogLine {
            body: body.to_owned(),
            time: Utc::now(),
            ..SecurityLogLine::default()
        }
    }

    #[test]
    fn parses_role_assignment_example_and_security_group_open_ssh() {
        let events = parse(&line(SecurityLogFormat::OpenStackAudit.example()));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].class_uid, USER_ACCESS_CLASS_UID);
        assert_eq!(events[0].activity_name, "Assign Privileges");
        assert_eq!(
            events[0]
                .attributes
                .get(openstack_audit_attribute::PROJECT_ID)
                .and_then(Value::as_str),
            Some("24bdcff1aab8474895dbaac509793de1")
        );

        let sg_body = r#"2026-10-30 10:00:00.123 123 INFO oslo.messaging.notification.security_group_rule.create.end {"message_id":"m-1","event_type":"security_group_rule.create.end","payload":{"security_group_rule":{"security_group_id":"sg-1","direction":"ingress","protocol":"tcp","port_range_min":22,"port_range_max":22,"remote_ip_prefix":"0.0.0.0/0","project_id":"24bdcff1aab8474895dbaac509793de1"}}}"#;
        let sg_events = parse(&line(sg_body));
        assert_eq!(sg_events.len(), 1);
        assert_eq!(sg_events[0].severity_name, "High");
        assert_eq!(sg_events[0].target_port, 22);
        assert_eq!(
            sg_events[0]
                .attributes
                .get(openstack_audit_attribute::SIGNAL)
                .and_then(Value::as_str),
            Some(openstack_audit_signal::SECURITY_GROUP_OPEN_SENSITIVE)
        );
    }

    #[test]
    fn ignores_non_driver_spoofed_line_and_handles_trailing_uwsgi_braces() {
        let spoofed = r#"2026-10-30 10:00:00 nova.compute.manager instance name {"event_type":"identity.authenticate","payload":{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","outcome":"failure"}}"#;
        assert!(parse(&line(spoofed)).is_empty());

        let with_trailing = r#"oslo.messaging.notification.identity.authenticate {"message_id":"m-2","event_type":"identity.authenticate","payload":{"typeURI":"http://schemas.dmtf.org/cloud/audit/1.0/event","action":"authenticate","outcome":"failure","initiator":{"user_name":"alice","host":{"address":"203.0.113.10"}}}} {58 vars in 1480 bytes}"#;
        let events = parse(&line(with_trailing));
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].principal_user, "alice");
        assert_eq!(events[0].principal_ip, "203.0.113.10");
        assert_eq!(events[0].status_name, "Failure");
    }
}
