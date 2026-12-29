//! Who made a record and who last changed it, by kind (Node's `RecordActor`, #10290): a person,
//! an API key, a workflow, an MCP client acting for a person, a server admin or OneUptime itself,
//! as `createdByActorType`, `createdByActorId`, `lastModifiedAt`, `lastModifiedByActorType`,
//! `lastModifiedByActorId` and `lastModifiedByUserId` hold it and the dashboard reads it. Like
//! everything a record says of who did something to it, that is OneUptime's to say, never a
//! request's (Node's `UserAttribution`).

use crate::hooks::UpdateBy;
use crate::metadata::find_column;
use crate::props::{DbError, InteractionProps, UserType};
use crate::service::PgRow;
use chrono::{SecondsFormat, Utc};
use ou_schema_ir::PgTableDescriptor;
use serde_json::Value;

/// What kind of caller made or changed a record (Node's `RecordActorType`, #10290), as the
/// record's `createdByActorType` and `lastModifiedByActorType` hold it and the dashboard reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordActorType {
    /// A person, at the dashboard or with their own session.
    User,
    /// A project API key: Terraform, the CLI, a script.
    ApiKey,
    /// A step of one of the project's workflows.
    Workflow,
    /// An AI assistant or another MCP client a member connected, acting for them.
    McpClient,
    /// A server admin, signed in or with the master API key.
    MasterAdmin,
    /// OneUptime itself.
    System,
}

impl RecordActorType {
    /// The word a record holds.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::ApiKey => "ApiKey",
            Self::Workflow => "Workflow",
            Self::McpClient => "McpClient",
            Self::MasterAdmin => "MasterAdmin",
            Self::System => "System",
        }
    }
}

/// Who made or changed a record (Node's `RecordActor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordActor {
    /// What kind of caller it is.
    pub kind: RecordActorType,
    /// The API key's, the workflow's or the MCP client's connection's ID. None for a person, a
    /// server admin and OneUptime itself.
    pub actor_id: Option<String>,
    /// The person: themselves, the member an MCP client acts for, or the server admin.
    pub user_id: Option<String>,
}

impl InteractionProps {
    /// Who a write with these props is by (Node's `RecordActorUtil.fromProps`): the workflow whose
    /// step it is, the API key, the MCP client for its member, the server admin, the person - or
    /// OneUptime itself, when no one is named. None for a status page's visitor and a request
    /// nobody signed.
    ///
    /// Asked in this order because the props of one kind carry another's marks: an MCP client's
    /// name its member, and the master API key's the admin it acts as. A root write is a server
    /// admin's only where it says so (`is_master_admin`): `user_type` is `MasterAdmin` on every one.
    pub fn record_actor(&self) -> Option<RecordActor> {
        let named = |id: &Option<String>| id.clone().filter(|id| !id.trim().is_empty());
        let user_id = named(&self.user_id);
        let api_key_id = named(&self.api_key_id);
        let workflow_id = named(&self.workflow_id);
        let grant_id = named(&self.mcp_oauth_grant_id);
        let by = |kind, actor_id, user_id| {
            Some(RecordActor {
                kind,
                actor_id,
                user_id,
            })
        };
        if self.user_type == UserType::Workflow || workflow_id.is_some() {
            return by(RecordActorType::Workflow, workflow_id, None);
        }
        if self.user_type == UserType::Api || api_key_id.is_some() {
            return by(RecordActorType::ApiKey, api_key_id, None);
        }
        if user_id.is_some() && grant_id.is_some() {
            return by(RecordActorType::McpClient, grant_id, user_id);
        }
        if self.is_master_admin || (self.user_type == UserType::MasterAdmin && !self.is_root) {
            return by(RecordActorType::MasterAdmin, None, user_id);
        }
        if user_id.is_some() {
            return by(RecordActorType::User, None, user_id);
        }
        if self.is_root && self.user_type != UserType::Public {
            return by(RecordActorType::System, None, None);
        }
        None
    }
}

/// Who last changed a record, and when: what the database layer adds to every change somebody
/// makes.
pub const LAST_MODIFIED_COLUMNS: [&str; 4] = [
    "lastModifiedAt",
    "lastModifiedByActorType",
    "lastModifiedByActorId",
    "lastModifiedByUserId",
];

/// When a person turned one of a record's switches (Node's `ATTRIBUTED_SWITCHES`).
const SWITCH_TIMES: [&str; 3] = ["archivedAt", "markedAsResolvedAt", "markedAsArchivedAt"];

/// When a record was acknowledged, and by what kind of caller. The person is known by the name of
/// the column, as `createdByUserId` is.
const ACKNOWLEDGED_COLUMNS: [&str; 2] = ["acknowledgedAt", "acknowledgedByActorType"];

/// Whether what `field` holds is OneUptime's to say, by its name: who did something to the record
/// (`createdByUserId`, and `createdByUser` over it), when a person turned one of its switches or
/// acknowledged it, and what made and last changed it (Node's `UserAttribution.isDecidedByServer`).
pub(crate) fn is_decided_by_server(field: &str) -> bool {
    let relation = field.strip_suffix("Id").unwrap_or(field);
    relation
        .strip_suffix("ByUser")
        .is_some_and(|act| !act.is_empty())
        || SWITCH_TIMES.contains(&field)
        || ACKNOWLEDGED_COLUMNS.contains(&field)
        || LAST_MODIFIED_COLUMNS.contains(&field)
        || ["createdByActorType", "createdByActorId"].contains(&field)
}

/// Takes out of an update what is OneUptime's to say of the record, whoever sends it, and returns
/// the names it took out, in the record's own order (Node's `decideUserAttributionOnUpdate`).
/// OneUptime's own write keeps what it names.
pub(crate) fn take_out_what_oneuptime_says(
    table: &PgTableDescriptor,
    data: &mut PgRow,
    props: &InteractionProps,
) -> Vec<&'static str> {
    if props.is_root {
        return Vec::new();
    }
    table
        .field_order()
        .iter()
        .copied()
        .filter(|field| is_decided_by_server(field) && data.remove(*field).is_some())
        .collect()
}

/// Refuses an update that asked for nothing but what `take_out_what_oneuptime_says` took out of
/// it, and names that (Node's `assertUpdateChangesSomething`).
pub(crate) fn refuse_nothing_to_change(
    taken_out: &[&str],
    update_by: &UpdateBy,
) -> Result<(), DbError> {
    if taken_out.is_empty() || !update_by.data.is_empty() || update_by.list_changes.is_some() {
        return Ok(());
    }
    let are = if taken_out.len() == 1 { "is" } else { "are" };
    Err(DbError::BadData(format!(
        "{} {are} recorded by OneUptime and cannot be changed.",
        taken_out.join(", ")
    )))
}

/// Stamps a record with who creates it (Node's `stampCreatedByActor`, #10290): the person, what
/// kind of caller it is, and which API key, workflow or MCP client. The record's checks have
/// passed by now, so whatever a request named itself goes. OneUptime's own write keeps what it
/// names, and one that names the person it acts for - a note posted from Slack - is that
/// person's. Nobody has changed the record yet, so who last changed it stays empty.
pub(crate) fn stamp_creator(table: &PgTableDescriptor, data: &mut PgRow, props: &InteractionProps) {
    if !props.is_root {
        for column in LAST_MODIFIED_COLUMNS {
            data.remove(column);
        }
    }
    stamp(table, data, "createdByUserId", props.user_id.clone());
    if props.is_root && data.contains_key("createdByActorType") {
        return;
    }
    let Some(actor) = props.record_actor() else {
        return;
    };
    let is_for_a_person = actor.kind == RecordActorType::System
        && data.get("createdByUserId").is_some_and(|id| !id.is_null());
    let kind = if is_for_a_person {
        RecordActorType::User
    } else {
        actor.kind
    };
    let kind = Some(kind.as_str().to_string());
    stamp(table, data, "createdByActorType", kind);
    stamp(table, data, "createdByActorId", actor.actor_id);
}

/// Fills in `column`, where the table has it and there is something to say.
fn stamp(table: &PgTableDescriptor, data: &mut PgRow, column: &str, value: Option<String>) {
    if let (Some(_), Some(value)) = (find_column(table, column), value) {
        data.insert(column.to_string(), Value::String(value));
    }
}

/// Stamps a change with who made it, and when (Node's `getLastModifiedStamp`, #10290): all four
/// columns each time, so a person's change after an API key's leaves no trace of the key. A write
/// OneUptime makes on its own - a status, a last report, a job's bookkeeping - is no one's change,
/// and leaves the last one as it was. Returns whether it stamped.
pub(crate) fn stamp_last_change(
    table: &PgTableDescriptor,
    data: &mut PgRow,
    props: &InteractionProps,
) -> bool {
    let changer = props.record_actor();
    let Some(changer) = changer.filter(|actor| actor.kind != RecordActorType::System) else {
        return false;
    };
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let [at, actor_type, actor_id, user_id] = LAST_MODIFIED_COLUMNS;
    for (column, value) in [
        (at, Some(now)),
        (actor_type, Some(changer.kind.as_str().to_string())),
        (actor_id, changer.actor_id),
        (user_id, changer.user_id),
    ] {
        if find_column(table, column).is_some() {
            data.insert(column.to_string(), value.map_or(Value::Null, Value::String));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Who did something to a record is told by the field's name, under both of its names. A person
    /// somebody chooses - whom to page, who owns a resource - is not among them.
    #[test]
    fn a_field_that_says_who_did_something_is_known_by_its_name() {
        for field in [
            "createdByUserId",
            "createdByUser",
            "markedAsResolvedByUserId",
            "markedAsResolvedAt",
            "archivedAt",
            "createdByActorType",
            "lastModifiedByActorId",
            "lastModifiedAt",
            "acknowledgedByUserId",
            "acknowledgedByUser",
            "acknowledgedByActorType",
            "acknowledgedAt",
        ] {
            assert!(is_decided_by_server(field), "{field}");
        }
        for field in [
            "userId",
            "ownerUserId",
            "resolvedAt",
            "createdAt",
            "monitorId",
        ] {
            assert!(!is_decided_by_server(field), "{field}");
        }
    }

    /// Node's `RecordActorUtil.fromProps`, kind by kind, and what a record then says.
    #[test]
    fn a_write_says_who_made_it_as_the_dashboard_reads_it() {
        let person = InteractionProps::for_user("person", Some("project"));
        let assistant = InteractionProps {
            mcp_oauth_grant_id: Some("connection".to_string()),
            mcp_client_name: Some("Claude".to_string()),
            ..person.clone()
        };
        let key = InteractionProps::for_api_key("project", "key", Some("CI"));
        let workflow = InteractionProps {
            user_type: UserType::Workflow,
            workflow_id: Some("workflow".to_string()),
            ..InteractionProps::public()
        };
        let admin = InteractionProps::master_admin(Some("admin"));
        let master_key = InteractionProps {
            api_key_name: Some("Master API Key".to_string()),
            ..InteractionProps::master_admin(None::<String>)
        };
        let for_person = InteractionProps {
            user_id: Some("person".to_string()),
            ..InteractionProps::root()
        };
        let for_key = InteractionProps {
            api_key_id: Some("key".to_string()),
            ..InteractionProps::root()
        };
        let old_key = InteractionProps {
            user_type: UserType::Api,
            ..InteractionProps::public()
        };

        // The caller, what a record and what the audit log says they are, which key, workflow or
        // connection it was, and the person.
        let cases = [
            (&person, "User", "User", None, Some("person")),
            (
                &assistant,
                "McpClient",
                "McpClient",
                Some("connection"),
                Some("person"),
            ),
            (&key, "ApiKey", "ApiKey", Some("key"), None),
            (&old_key, "ApiKey", "ApiKey", None, None),
            (&workflow, "Workflow", "Workflow", Some("workflow"), None),
            (&admin, "MasterAdmin", "MasterAdmin", None, Some("admin")),
            (&master_key, "MasterAdmin", "MasterAdmin", None, None),
            // OneUptime's own writes, which name whom they are for or no one.
            (&for_person, "User", "System", None, Some("person")),
            (&for_key, "ApiKey", "ApiKey", Some("key"), None),
            (&InteractionProps::root(), "System", "System", None, None),
        ];
        for (props, in_record, in_audit_log, actor_id, user_id) in cases {
            for props in [props.clone(), props.on_behalf_of()] {
                let actor = props.record_actor();
                let actor = actor.as_ref();
                assert_eq!(actor.map(|by| by.kind.as_str()), Some(in_record));
                assert_eq!(actor.and_then(|by| by.actor_id.as_deref()), actor_id);
                assert_eq!(actor.and_then(|by| by.user_id.as_deref()), user_id);
                let id = actor_id.or(user_id).map(str::to_string);
                assert_eq!(props.actor_attribution(), (in_audit_log, id));
            }
        }

        // A status page's visitor is no one OneUptime can name, whoever makes the write for them.
        let visitor = InteractionProps::public();
        for props in [visitor.clone(), visitor.on_behalf_of()] {
            assert_eq!(props.record_actor(), None);
            assert_eq!(props.actor_attribution(), ("Public", None));
        }
        // An ID that is empty names nobody.
        let empty = InteractionProps {
            user_id: Some(String::new()),
            ..InteractionProps::root()
        };
        assert_eq!(empty.actor_attribution(), ("System", None));
    }
}
