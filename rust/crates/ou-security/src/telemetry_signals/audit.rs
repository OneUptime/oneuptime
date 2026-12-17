//! What a project's own audit log says about its security (`AuditLogSignals.ts`,
//! `OneUptimeActorPrincipal.ts`): an API key or a role made, changed or taken away, a security
//! control changed, a packet capture downloaded, and one actor deleting a lot at once.
//!
//! A record's name reaches only the people who may read the record: an event names it when
//! everyone who reads security events also reads that kind of record, and says only its type and
//! id otherwise ([`AuditRecordNameReaders`]).

use super::flow::iso;
use super::{
    build_telemetry_security_event, cut_telemetry_text, SecurityTelemetrySignal,
    SecurityTelemetrySourceKind, TelemetrySecurityEventInput,
};
use crate::log_parsers::js::{js_number_to_string, js_trim};
use crate::log_parsers::log_line::is_valid_uuid;
use crate::log_parsers::ocsf::OcsfSeverity;
use crate::normalized_event::NormalizedEvent;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const API_KEY: &str = "API Key";
const CUSTOM_ROLE: &str = "Custom Role";
const API_KEY_CUSTOM_ROLE: &str = "API Key Custom Role";
const TEAM_CUSTOM_ROLE: &str = "Team Custom Role";
const TEAM: &str = "Team";
const MCP_CLIENT_AUTHORIZATION: &str = "MCP Client Authorization";
const PACKET_CAPTURE: &str = "Packet Capture";
const PROTECTED_ENTITY: &str = "Protected Entity";
const AUDIT_LOG_EXPORT: &str = "Audit Log Export";
const SECURITY_PLAYBOOK: &str = "Security Playbook";

/// The kinds of record the scan reads (`AUDIT_SECURITY_RESOURCE_TYPES`).
pub const AUDIT_SECURITY_RESOURCE_TYPES: [&str; 10] = [
    API_KEY,
    CUSTOM_ROLE,
    API_KEY_CUSTOM_ROLE,
    TEAM_CUSTOM_ROLE,
    TEAM,
    MCP_CLIENT_AUTHORIZATION,
    PACKET_CAPTURE,
    PROTECTED_ENTITY,
    AUDIT_LOG_EXPORT,
    SECURITY_PLAYBOOK,
];

const CREATE: &str = "Create";
const UPDATE: &str = "Update";
const DELETE: &str = "Delete";
const DOWNLOAD: &str = "Download";

/// The deletes of one actor in one window that are a mass delete.
pub const MASS_DELETE_MIN_DELETES: i64 = 25;

const ACCOUNT_CHANGE_CLASS_UID: i32 = 3001;
const ENTITY_MANAGEMENT_CLASS_UID: i32 = 3004;
const USER_ACCESS_MANAGEMENT_CLASS_UID: i32 = 3005;
const GROUP_MANAGEMENT_CLASS_UID: i32 = 3006;
const API_ACTIVITY_CLASS_UID: i32 = 6003;

const SYSTEM_ACTOR_TYPE: &str = "System";
const API_ACTOR_TYPE: &str = "API";
const WORKFLOW_ACTOR_TYPE: &str = "Workflow";

/// The principal OneUptime itself acts as (`ONEUPTIME_PRINCIPAL`).
pub const ONEUPTIME_PRINCIPAL: &str = "oneuptime";

/// The attributes of an audit record's event (`AUDIT_ATTRIBUTES`).
pub mod audit_attributes {
    /// The record.
    pub const RECORD_ID: &str = "oneuptime.audit_log.id";
    /// What kind of record it is about.
    pub const RESOURCE_TYPE: &str = "audit.resource_type";
    /// Its id.
    pub const RESOURCE_ID: &str = "audit.resource_id";
    /// Its name, for readers who may read it.
    pub const RESOURCE_NAME: &str = "audit.resource_name";
    /// What was done.
    pub const ACTION: &str = "audit.action";
    /// What kind of actor did it.
    pub const ACTOR_TYPE: &str = "audit.actor_type";
    /// The person.
    pub const USER_ID: &str = "audit.user_id";
    /// Their email.
    pub const USER_EMAIL: &str = "audit.user_email";
    /// The API key.
    pub const API_KEY_ID: &str = "audit.api_key_id";
    /// Its name.
    pub const API_KEY_NAME: &str = "audit.api_key_name";
    /// The MCP client.
    pub const MCP_CLIENT_NAME: &str = "audit.mcp_client_name";
    /// The workflow.
    pub const WORKFLOW_ID: &str = "audit.workflow_id";
    /// Its name.
    pub const WORKFLOW_NAME: &str = "audit.workflow_name";
    /// What it runs as.
    pub const WORKFLOW_RUN_AS: &str = "audit.workflow_run_as";
    /// The custom role it runs as.
    pub const WORKFLOW_RUN_AS_ROLE: &str = "audit.workflow_run_as_role";
    /// Who gave it that.
    pub const WORKFLOW_RUN_AS_GIVEN_BY: &str = "audit.workflow_run_as_given_by";
    /// How many records were deleted.
    pub const DELETES: &str = "audit.deletes";
    /// Some of their kinds.
    pub const SAMPLE_RESOURCE_TYPES: &str = "audit.sample_resource_types";
}

/// Who did what an audit record says (`AuditActor`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuditActor {
    /// The person.
    pub user_id: String,
    /// Their name.
    pub user_name: String,
    /// Their email.
    pub user_email: String,
    /// What kind of actor it was: `User`, `API`, `Workflow`, `System`.
    pub user_type: String,
    /// The API key.
    pub api_key_id: String,
    /// Its name.
    pub api_key_name: String,
    /// The MCP client.
    pub mcp_client_name: String,
    /// The workflow.
    pub workflow_id: String,
    /// Its name.
    pub workflow_name: String,
    /// What it runs as.
    pub workflow_run_as: String,
    /// The custom role it runs as.
    pub workflow_run_as_custom_role_name: String,
    /// Who gave it that.
    pub workflow_run_as_giver_name: String,
    /// The API key that gave it that.
    pub workflow_run_as_giver_api_key_id: String,
}

/// An audit record, as the scan reads it (`AuditScanRecord`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuditScanRecord {
    /// Its id.
    pub id: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// What kind of record it is about.
    pub resource_type: String,
    /// Its id.
    pub resource_id: String,
    /// Its name.
    pub resource_name: String,
    /// What was done.
    pub action: String,
    /// Who did it.
    pub actor: AuditActor,
}

/// What one actor deleted in a window (`MassDeleteRow`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MassDeleteRow {
    /// Who.
    pub actor: AuditActor,
    /// How many.
    pub deletes: i64,
    /// Some of the kinds.
    pub sample_resource_types: Vec<String>,
    /// When the first was.
    pub first_at: DateTime<Utc>,
    /// When the last was.
    pub last_at: DateTime<Utc>,
}

/// Who reads security events, and who reads each kind of record (`AuditRecordNameReaders`), as
/// permissions.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AuditRecordNameReaders {
    /// The permissions that read security events.
    pub event_readers: Vec<String>,
    /// The permissions that read each kind of record.
    pub record_readers: BTreeMap<String, Vec<String>>,
}

impl AuditRecordNameReaders {
    /// `isAuditRecordNameReadByEveryEventReader`: whether an event may name the record.
    pub fn may_name(&self, resource_type: &str) -> bool {
        let readers = self
            .record_readers
            .get(resource_type)
            .map_or(&[] as &[String], Vec::as_slice);

        !self.event_readers.is_empty()
            && self
                .event_readers
                .iter()
                .all(|permission| readers.contains(permission))
    }
}

/// What an audit record is a signal of (`AuditSignalReading`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AuditSignalReading {
    /// The signal.
    pub signal: SecurityTelemetrySignal,
    /// How much it matters.
    pub severity: OcsfSeverity,
    /// The OCSF class.
    pub class_uid: i32,
    /// The activity.
    pub activity_name: &'static str,
}

/// `classifyAuditRecord`: what a record is a signal of; `None` for one that is none.
pub fn classify_audit_record(resource_type: &str, action: &str) -> Option<AuditSignalReading> {
    let reading = |signal, severity, class_uid, activity_name| {
        Some(AuditSignalReading {
            signal,
            severity,
            class_uid,
            activity_name,
        })
    };
    let control = |activity_name| {
        reading(
            SecurityTelemetrySignal::SecurityControlChanged,
            OcsfSeverity::Medium,
            ENTITY_MANAGEMENT_CLASS_UID,
            activity_name,
        )
    };
    let team = |activity_name| {
        reading(
            SecurityTelemetrySignal::TeamChanged,
            OcsfSeverity::Low,
            GROUP_MANAGEMENT_CLASS_UID,
            activity_name,
        )
    };

    match (resource_type, action) {
        (API_KEY, CREATE) => reading(
            SecurityTelemetrySignal::ApiKeyCreated,
            OcsfSeverity::Low,
            ACCOUNT_CHANGE_CLASS_UID,
            CREATE,
        ),
        (API_KEY, DELETE) => reading(
            SecurityTelemetrySignal::ApiKeyDeleted,
            OcsfSeverity::Informational,
            ACCOUNT_CHANGE_CLASS_UID,
            DELETE,
        ),
        (CUSTOM_ROLE | API_KEY_CUSTOM_ROLE | TEAM_CUSTOM_ROLE, CREATE | UPDATE) => reading(
            SecurityTelemetrySignal::RoleChanged,
            OcsfSeverity::Medium,
            USER_ACCESS_MANAGEMENT_CLASS_UID,
            "Assign Privileges",
        ),
        (CUSTOM_ROLE | API_KEY_CUSTOM_ROLE | TEAM_CUSTOM_ROLE, DELETE) => reading(
            SecurityTelemetrySignal::RoleChanged,
            OcsfSeverity::Low,
            USER_ACCESS_MANAGEMENT_CLASS_UID,
            "Revoke Privileges",
        ),
        (TEAM, CREATE) => team(CREATE),
        (TEAM, UPDATE) => team(UPDATE),
        (TEAM, DELETE) => team(DELETE),
        (MCP_CLIENT_AUTHORIZATION, CREATE) => reading(
            SecurityTelemetrySignal::McpClientAuthorized,
            OcsfSeverity::Low,
            USER_ACCESS_MANAGEMENT_CLASS_UID,
            "Assign Privileges",
        ),
        (PACKET_CAPTURE, DOWNLOAD) => reading(
            SecurityTelemetrySignal::PacketCaptureDownloaded,
            OcsfSeverity::Low,
            API_ACTIVITY_CLASS_UID,
            "Read",
        ),
        (AUDIT_LOG_EXPORT, CREATE) => control(CREATE),
        (PROTECTED_ENTITY | AUDIT_LOG_EXPORT, UPDATE) => control(UPDATE),
        (PROTECTED_ENTITY | AUDIT_LOG_EXPORT | SECURITY_PLAYBOOK, DELETE) => control(DELETE),
        _ => None,
    }
}

fn quoted(name: &str) -> String {
    let name = js_trim(name);

    if name.is_empty() {
        String::new()
    } else {
        format!(" \"{}\"", cut_telemetry_text(name, 120))
    }
}

fn principal_of_id(prefix: &str, id: &str) -> String {
    let id = js_trim(id);

    if is_valid_uuid(id) {
        format!("{prefix}{}", id.to_lowercase())
    } else {
        String::new()
    }
}

/// `getWorkflowPrincipal`: `workflow:<id>`; empty when the id is none.
pub fn workflow_principal(workflow_id: &str) -> String {
    principal_of_id("workflow:", workflow_id)
}

/// `getApiKeyPrincipal`: `api-key:<id>`; empty when the id is none.
pub fn api_key_principal(api_key_id: &str) -> String {
    principal_of_id("api-key:", api_key_id)
}

impl AuditActor {
    fn has(text: &str) -> bool {
        !js_trim(text).is_empty()
    }

    /// `isWorkflowAuditActor`.
    pub fn is_workflow(&self) -> bool {
        js_trim(&self.user_type) == WORKFLOW_ACTOR_TYPE
            || Self::has(&self.workflow_id)
            || Self::has(&self.workflow_name)
    }

    /// `isOneUptimeAuditActor`: OneUptime's own work, nobody's else.
    pub fn is_oneuptime(&self) -> bool {
        js_trim(&self.user_type) == SYSTEM_ACTOR_TYPE
            && ![
                &self.user_id,
                &self.user_email,
                &self.user_name,
                &self.api_key_id,
                &self.api_key_name,
            ]
            .into_iter()
            .any(|text| Self::has(text))
            && !self.is_workflow()
    }

    /// `isApiKeyAuditActor`.
    pub fn is_api_key(&self) -> bool {
        !Self::has(&self.user_email)
            && !Self::has(&self.user_name)
            && (js_trim(&self.user_type) == API_ACTOR_TYPE
                || Self::has(&self.api_key_id)
                || Self::has(&self.api_key_name))
    }

    /// ", running as Project Owner with the permissions Ana gave it,": only for a workflow that
    /// runs with more than the default permissions (`describeWorkflowRanAs`).
    fn workflow_ran_as(&self) -> String {
        let ran_as = match js_trim(&self.workflow_run_as) {
            "ProjectOwner" => "Project Owner".to_owned(),
            "CustomRole" => {
                let role = js_trim(&self.workflow_run_as_custom_role_name);

                if role.is_empty() {
                    "a custom role".to_owned()
                } else {
                    format!("the custom role \"{}\"", cut_telemetry_text(role, 120))
                }
            }
            _ => return String::new(),
        };
        let giver = js_trim(&self.workflow_run_as_giver_name);

        if giver.is_empty() {
            return format!(", running as {ran_as},");
        }

        let giver = cut_telemetry_text(giver, 120);
        let giver = if Self::has(&self.workflow_run_as_giver_api_key_id) {
            format!("the API key \"{giver}\"")
        } else {
            giver
        };

        format!(", running as {ran_as} with the permissions {giver} gave it,")
    }

    /// `describeAuditActor`: how a message names who did it.
    pub fn describe(&self) -> String {
        if Self::has(&self.user_email) {
            return js_trim(&self.user_email).to_owned();
        }

        if Self::has(&self.user_name) {
            return js_trim(&self.user_name).to_owned();
        }

        if Self::has(&self.api_key_name) {
            return format!("The API key{}", quoted(&self.api_key_name));
        }

        if self.is_workflow() {
            let name = if Self::has(&self.workflow_name) {
                format!("The workflow{}", quoted(&self.workflow_name))
            } else {
                "A workflow".to_owned()
            };

            return format!("{name}{}", self.workflow_ran_as());
        }

        if Self::has(&self.mcp_client_name) {
            return format!("The MCP client{}", quoted(&self.mcp_client_name));
        }

        if js_trim(&self.user_type) == API_ACTOR_TYPE {
            return "An API key".to_owned();
        }

        if self.is_oneuptime() {
            return "OneUptime".to_owned();
        }

        "Someone".to_owned()
    }

    /// `getAuditActorPrincipal`: who an event says acted - a person by their email or name, a
    /// workflow and an API key by their ids, OneUptime as itself; empty when nobody is known.
    pub fn principal(&self) -> String {
        let workflow = workflow_principal(&self.workflow_id);

        if !workflow.is_empty() {
            return workflow;
        }

        if self.is_workflow() {
            return String::new();
        }

        if let Some(person) = [&self.user_email, &self.user_name]
            .into_iter()
            .find(|text| Self::has(text))
        {
            return js_trim(person).to_owned();
        }

        if self.is_api_key() {
            return api_key_principal(&self.api_key_id);
        }

        if self.is_oneuptime() {
            ONEUPTIME_PRINCIPAL.to_owned()
        } else {
            String::new()
        }
    }

    fn attributes(&self) -> Map<String, Value> {
        let workflow_only = |text: &String| {
            if self.is_workflow() {
                text.clone()
            } else {
                String::new()
            }
        };

        [
            (audit_attributes::ACTOR_TYPE, self.user_type.clone()),
            (audit_attributes::USER_ID, self.user_id.clone()),
            (audit_attributes::USER_EMAIL, self.user_email.clone()),
            (audit_attributes::API_KEY_ID, self.api_key_id.clone()),
            (audit_attributes::API_KEY_NAME, self.api_key_name.clone()),
            (
                audit_attributes::MCP_CLIENT_NAME,
                self.mcp_client_name.clone(),
            ),
            (audit_attributes::WORKFLOW_ID, self.workflow_id.clone()),
            (audit_attributes::WORKFLOW_NAME, self.workflow_name.clone()),
            (
                audit_attributes::WORKFLOW_RUN_AS,
                workflow_only(&self.workflow_run_as),
            ),
            (
                audit_attributes::WORKFLOW_RUN_AS_ROLE,
                workflow_only(&self.workflow_run_as_custom_role_name),
            ),
            (
                audit_attributes::WORKFLOW_RUN_AS_GIVEN_BY,
                workflow_only(&self.workflow_run_as_giver_name),
            ),
        ]
        .into_iter()
        .filter(|(_, text)| Self::has(text))
        .map(|(key, text)| (key.to_owned(), Value::String(js_trim(&text).to_owned())))
        .collect()
    }
}

fn verb_of(action: &str) -> &'static str {
    match action {
        CREATE => "created",
        DELETE => "deleted",
        DOWNLOAD => "downloaded",
        _ => "changed",
    }
}

/// What a message says was done: with the record's name after it, and without (`AuditChangeWords`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditChangeWords {
    /// "created the API key".
    pub named: String,
    /// "created an API key".
    pub unnamed: String,
}

/// `getAuditChangeWords`: none for a kind of record no sentence is written for.
pub fn audit_change_words(resource_type: &str, action: &str) -> Option<AuditChangeWords> {
    if resource_type == API_KEY_CUSTOM_ROLE || resource_type == TEAM_CUSTOM_ROLE {
        let holder = if resource_type == API_KEY_CUSTOM_ROLE {
            "an API key"
        } else {
            "a team"
        };
        let said = if action == DELETE {
            format!("took a custom role away from {holder}")
        } else {
            format!("gave {holder} a custom role")
        };

        return Some(AuditChangeWords {
            named: said.clone(),
            unnamed: said,
        });
    }

    let (the, a) = match resource_type {
        API_KEY => ("the API key", "an API key"),
        CUSTOM_ROLE => ("the custom role", "a custom role"),
        TEAM => ("the team", "a team"),
        MCP_CLIENT_AUTHORIZATION => ("the MCP client", "an MCP client"),
        PACKET_CAPTURE => ("the packet capture", "a packet capture"),
        PROTECTED_ENTITY => ("the protected entity", "a protected entity"),
        AUDIT_LOG_EXPORT => ("the audit log export", "an audit log export"),
        SECURITY_PLAYBOOK => ("the security playbook", "a security playbook"),
        _ => return None,
    };
    let verb = match resource_type {
        MCP_CLIENT_AUTHORIZATION => "authorized",
        PACKET_CAPTURE => "downloaded",
        _ => verb_of(action),
    };

    Some(AuditChangeWords {
        named: format!("{verb} {the}"),
        unnamed: format!("{verb} {a}"),
    })
}

/// `describeAuditChange`: "ana@example.com created the API key "deploy-bot"".
pub fn describe_audit_change(record: &AuditScanRecord) -> String {
    let actor = record.actor.describe();
    let name = if record.resource_type == MCP_CLIENT_AUTHORIZATION
        && !record.actor.mcp_client_name.is_empty()
    {
        &record.actor.mcp_client_name
    } else {
        &record.resource_name
    };
    let name = quoted(name);

    match audit_change_words(&record.resource_type, &record.action) {
        None => format!(
            "{actor} {} {}{name}",
            verb_of(&record.action),
            record.resource_type
        ),
        Some(words) if name.is_empty() => format!("{actor} {}", words.unnamed),
        Some(words) => format!("{actor} {}{name}", words.named),
    }
}

/// `describeAuditTarget`: the record, by its name or else its id.
pub fn describe_audit_target(record: &AuditScanRecord) -> String {
    let named = if record.resource_name.is_empty() {
        &record.resource_id
    } else {
        &record.resource_name
    };

    [record.resource_type.as_str(), js_trim(named)]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(": ")
}

/// `buildAuditRecordEvent`: the event of a record that is a signal. It names the record only when
/// `readers` say everyone who reads the event may read it.
pub fn build_audit_record_event(
    record: &AuditScanRecord,
    readers: &AuditRecordNameReaders,
) -> Option<NormalizedEvent> {
    let reading = classify_audit_record(&record.resource_type, &record.action)?;

    if record.id.is_empty() {
        return None;
    }

    let mut said = record.clone();

    if !readers.may_name(&record.resource_type) {
        said.resource_name = String::new();
    }

    let mut attributes = said.actor.attributes();
    for (key, text) in [
        (audit_attributes::RECORD_ID, &said.id),
        (audit_attributes::RESOURCE_TYPE, &said.resource_type),
        (audit_attributes::ACTION, &said.action),
        (audit_attributes::RESOURCE_ID, &said.resource_id),
        (audit_attributes::RESOURCE_NAME, &said.resource_name),
    ] {
        if !text.is_empty() {
            attributes.insert(key.to_owned(), Value::String(text.clone()));
        }
    }

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: reading.activity_name.to_owned(),
            status_name: "Success".to_owned(),
            principal_user: said.actor.principal(),
            target_resource: describe_audit_target(&said),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::AuditLog,
                reading.signal,
                said.created_at,
                format!("audit:{}:{}", said.id, reading.signal.as_str()),
                reading.class_uid,
                reading.severity,
                describe_audit_change(&said),
            )
        },
    ))
}

fn mass_delete_actor_key(row: &MassDeleteRow, described: &str) -> String {
    let workflow = workflow_principal(&row.actor.workflow_id);

    if !workflow.is_empty() {
        return workflow;
    }

    if row.actor.is_oneuptime() {
        return ONEUPTIME_PRINCIPAL.to_owned();
    }

    [
        js_trim(&row.actor.user_id),
        js_trim(&row.actor.api_key_id),
        described,
    ]
    .into_iter()
    .find(|key| !key.is_empty())
    .unwrap_or("")
    .to_owned()
}

/// `buildMassDeleteEvent`: one actor deleting a lot in one window; OneUptime's own work - a
/// cleanup, a SCIM sync, what another delete took with it - is told apart from a person's.
pub fn build_mass_delete_event(
    row: &MassDeleteRow,
    window_start: DateTime<Utc>,
) -> Option<NormalizedEvent> {
    if row.deletes < MASS_DELETE_MIN_DELETES {
        return None;
    }

    let is_oneuptime = row.actor.is_oneuptime();
    let signal = if is_oneuptime {
        SecurityTelemetrySignal::OneUptimeMassDelete
    } else {
        SecurityTelemetrySignal::MassDelete
    };
    let actor = row.actor.describe();
    let minutes = ((row.last_at - row.first_at).num_milliseconds() as f64 / 60_000.0)
        .ceil()
        .max(1.0);
    let mut types: Vec<&str> = row
        .sample_resource_types
        .iter()
        .map(String::as_str)
        .filter(|kind| !kind.is_empty())
        .collect();
    types.sort_unstable();
    types.truncate(5);
    let kinds = if types.is_empty() {
        String::new()
    } else {
        format!(" ({})", types.join(", "))
    };
    let mut message = format!(
        "{actor} deleted {} records in {} {}{kinds}",
        row.deletes,
        js_number_to_string(minutes),
        if minutes == 1.0 { "minute" } else { "minutes" }
    );

    if is_oneuptime {
        message.push_str(
            ": its own work, such as a scheduled cleanup, a SCIM sync or what another delete took with it",
        );
    }

    let mut attributes = row.actor.attributes();
    attributes.insert(
        audit_attributes::DELETES.to_owned(),
        Value::String(row.deletes.to_string()),
    );
    attributes.insert(
        audit_attributes::SAMPLE_RESOURCE_TYPES.to_owned(),
        Value::String(types.join(",")),
    );

    Some(build_telemetry_security_event(
        TelemetrySecurityEventInput {
            activity_name: DELETE.to_owned(),
            status_name: "Success".to_owned(),
            principal_user: row.actor.principal(),
            attributes,
            ..TelemetrySecurityEventInput::new(
                SecurityTelemetrySourceKind::AuditLog,
                signal,
                row.first_at,
                format!(
                    "audit:{}:{}:{}",
                    signal.as_str(),
                    mass_delete_actor_key(row, &actor),
                    iso(window_start)
                ),
                API_ACTIVITY_CLASS_UID,
                if is_oneuptime {
                    OcsfSeverity::Informational
                } else {
                    OcsfSeverity::High
                },
                message,
            )
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry_signals::signal_of;
    use chrono::Duration;

    const KEY_ID: &str = "0192f1a0-0000-7000-8000-00000000a002";

    fn record(resource_type: &str, action: &str, name: &str) -> AuditScanRecord {
        AuditScanRecord {
            id: "0192f1a0-0000-7000-8000-00000000a001".to_owned(),
            resource_type: resource_type.to_owned(),
            resource_id: KEY_ID.to_owned(),
            resource_name: name.to_owned(),
            action: action.to_owned(),
            actor: AuditActor {
                user_id: "0192f1a0-0000-7000-8000-00000000a003".to_owned(),
                user_name: "Alice".to_owned(),
                user_email: "alice@example.com".to_owned(),
                user_type: "User".to_owned(),
                ..AuditActor::default()
            },
            ..AuditScanRecord::default()
        }
    }

    fn readers(event_readers: &[&str], record_readers: &[&str]) -> AuditRecordNameReaders {
        let of = |permissions: &[&str]| permissions.iter().map(|p| (*p).to_owned()).collect();
        AuditRecordNameReaders {
            event_readers: of(event_readers),
            record_readers: AUDIT_SECURITY_RESOURCE_TYPES
                .iter()
                .map(|kind| ((*kind).to_owned(), of(record_readers)))
                .collect(),
        }
    }

    fn everyone() -> AuditRecordNameReaders {
        readers(&["ProjectOwner"], &["ProjectOwner", "ReadProjectApiKey"])
    }

    fn text(event: &NormalizedEvent, key: &str) -> Option<String> {
        event
            .attributes
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
    }

    #[test]
    fn the_records_that_are_signals_and_how_much_each_matters() {
        for (kind, action, signal, severity) in [
            (API_KEY, CREATE, "api-key-created", "Low"),
            (API_KEY, DELETE, "api-key-deleted", "Informational"),
            (CUSTOM_ROLE, UPDATE, "role-changed", "Medium"),
            (CUSTOM_ROLE, DELETE, "role-changed", "Low"),
            (TEAM_CUSTOM_ROLE, CREATE, "role-changed", "Medium"),
            (TEAM, DELETE, "team-changed", "Low"),
            (
                MCP_CLIENT_AUTHORIZATION,
                CREATE,
                "mcp-client-authorized",
                "Low",
            ),
            (PACKET_CAPTURE, DOWNLOAD, "packet-capture-downloaded", "Low"),
            (
                PROTECTED_ENTITY,
                UPDATE,
                "security-control-changed",
                "Medium",
            ),
            (
                AUDIT_LOG_EXPORT,
                CREATE,
                "security-control-changed",
                "Medium",
            ),
            (
                SECURITY_PLAYBOOK,
                DELETE,
                "security-control-changed",
                "Medium",
            ),
        ] {
            let reading = classify_audit_record(kind, action);
            assert_eq!(
                reading.map(|r| (r.signal.as_str(), r.severity.as_str())),
                Some((signal, severity)),
                "{kind} {action}"
            );
        }
        for (kind, action) in [
            (API_KEY, UPDATE),
            (MCP_CLIENT_AUTHORIZATION, DELETE),
            (PROTECTED_ENTITY, CREATE),
            (SECURITY_PLAYBOOK, UPDATE),
            (PACKET_CAPTURE, CREATE),
            ("Monitor", DELETE),
        ] {
            assert_eq!(classify_audit_record(kind, action), None, "{kind} {action}");
        }
    }

    #[test]
    fn a_records_event_says_who_did_what_to_what() {
        let event = build_audit_record_event(&record(API_KEY, CREATE, "deploy-bot"), &everyone());
        let Some(event) = event else {
            unreachable!("no event");
        };
        assert_eq!(
            event.message,
            "alice@example.com created the API key \"deploy-bot\""
        );
        assert_eq!(event.class_name, "Account Change");
        assert_eq!(event.principal_user, "alice@example.com");
        assert_eq!(event.target_resource, "API Key: deploy-bot");
        assert_eq!(event.product_name, "OneUptime Audit Log");
        assert_eq!(signal_of(&event), "api-key-created");
        assert_eq!(
            event.event_uid,
            "audit:0192f1a0-0000-7000-8000-00000000a001:api-key-created"
        );
        for (kind, action, name, said) in [
            (
                CUSTOM_ROLE,
                UPDATE,
                "Auditors",
                "changed the custom role \"Auditors\"",
            ),
            (
                API_KEY_CUSTOM_ROLE,
                CREATE,
                "",
                "gave an API key a custom role",
            ),
            (
                TEAM_CUSTOM_ROLE,
                DELETE,
                "",
                "took a custom role away from a team",
            ),
            (
                PACKET_CAPTURE,
                DOWNLOAD,
                "edge-1",
                "downloaded the packet capture \"edge-1\"",
            ),
        ] {
            assert_eq!(
                describe_audit_change(&record(kind, action, name)),
                format!("alice@example.com {said}")
            );
        }
        let mut unnamed = record(API_KEY, CREATE, "deploy-bot");
        unnamed.id = String::new();
        assert!(build_audit_record_event(&unnamed, &everyone()).is_none());
    }

    #[test]
    fn a_records_name_reaches_only_readers_who_may_read_the_record() {
        let today = readers(
            &["ProjectOwner", "SecurityViewer"],
            &["ProjectOwner", "ReadProjectApiKey"],
        );
        let event = build_audit_record_event(&record(API_KEY, CREATE, "terraform-prod"), &today);
        let Some(event) = event else {
            unreachable!("no event");
        };
        assert_eq!(event.message, "alice@example.com created an API key");
        assert_eq!(event.target_resource, format!("API Key: {KEY_ID}"));
        assert_eq!(text(&event, audit_attributes::RESOURCE_NAME), None);
        assert!(!format!("{event:?}").contains("terraform-prod"));
        assert_eq!(
            text(&event, audit_attributes::RESOURCE_ID).as_deref(),
            Some(KEY_ID)
        );
        // With no readers known, nobody is told the name.
        assert!(!AuditRecordNameReaders::default().may_name(API_KEY));
    }

    #[test]
    fn an_actor_is_named_by_what_the_record_knows_of_them() {
        let named = |actor: AuditActor| (actor.describe(), actor.principal());
        let id = "0192F1A0-0000-7000-8000-00000000B001";
        assert_eq!(
            named(AuditActor {
                api_key_name: "ci".to_owned(),
                api_key_id: id.to_owned(),
                ..AuditActor::default()
            }),
            (
                "The API key \"ci\"".to_owned(),
                format!("api-key:{}", id.to_lowercase())
            )
        );
        assert_eq!(
            named(AuditActor {
                user_type: WORKFLOW_ACTOR_TYPE.to_owned(),
                workflow_id: id.to_owned(),
                workflow_name: "Nightly".to_owned(),
                workflow_run_as: "CustomRole".to_owned(),
                workflow_run_as_custom_role_name: "Cleaner".to_owned(),
                workflow_run_as_giver_name: "Ana".to_owned(),
                ..AuditActor::default()
            }),
            (
                "The workflow \"Nightly\", running as the custom role \"Cleaner\" with the permissions Ana gave it,".to_owned(),
                format!("workflow:{}", id.to_lowercase())
            )
        );
        assert_eq!(
            named(AuditActor {
                user_type: SYSTEM_ACTOR_TYPE.to_owned(),
                ..AuditActor::default()
            }),
            ("OneUptime".to_owned(), "oneuptime".to_owned())
        );
        assert_eq!(
            named(AuditActor::default()),
            ("Someone".to_owned(), String::new())
        );
    }

    #[test]
    fn a_mass_delete_is_one_event_an_actor_a_window_and_oneuptimes_own_is_told_apart() {
        let start = DateTime::<Utc>::UNIX_EPOCH;
        let mut row = MassDeleteRow {
            actor: record(API_KEY, DELETE, "").actor,
            deletes: 40,
            sample_resource_types: vec!["Monitor".to_owned(), "Incident".to_owned()],
            first_at: start,
            last_at: start + Duration::seconds(90),
        };
        let event = build_mass_delete_event(&row, start);
        assert_eq!(
            event.as_ref().map(|e| (
                e.message.as_str(),
                e.severity_name.as_str(),
                e.event_uid.as_str()
            )),
            Some((
                "alice@example.com deleted 40 records in 2 minutes (Incident, Monitor)",
                "High",
                "audit:mass-delete:0192f1a0-0000-7000-8000-00000000a003:1970-01-01T00:00:00.000Z"
            ))
        );
        row.actor = AuditActor {
            user_type: SYSTEM_ACTOR_TYPE.to_owned(),
            ..AuditActor::default()
        };
        let own = build_mass_delete_event(&row, start);
        assert_eq!(
            own.map(|e| (signal_of(&e).to_owned(), e.severity_name, e.principal_user)),
            Some((
                "oneuptime-mass-delete".to_owned(),
                "Informational".to_owned(),
                "oneuptime".to_owned()
            ))
        );
        row.deletes = 24;
        assert!(build_mass_delete_event(&row, start).is_none());
    }
}
