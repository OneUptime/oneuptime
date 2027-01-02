//! Private incidents, alerts and episodes: who reads them and what is a part of them, and who
//! changes them - Node's privacy filters (`PrivacyFilterUtil`, `IncidentPrivacyFilter` and its
//! three twins), `PrivateRecordReadFilter` and `PrivateRecordPermission`.
//!
//! A private record is read only by its owners - the people named on it, and the members of
//! the teams named on it who have accepted their invitation - and by those who see every
//! private record of its project (`should_bypass_record_privacy`). A part of one - its notes,
//! its feed, its owners, its timeline, a log or a page about it - is read as the record is, and
//! so is a record reached through a relation to one. A private record, and a part of one, is
//! changed only with the permissions of the teams that own it and of the people named as its
//! owners.
//!
//! Node's services write the read conditions into a query in their own hooks (`onBeforeFind`,
//! `countBy`, `onBeforeUpdate`, `onBeforeDelete`), and its permission layer adds the rest.
//! Here `PgService` holds every request to them itself, whichever route it comes by
//! (`service_narrowing`, `write_narrowing`, `relation_conditions`). The conditions are
//! `ScopePredicate`s: the server's, which no caller sends and none is weighed against the
//! columns the caller may read.

use crate::metadata::operational_wildcard_for;
use crate::props::{DatabaseRequestType, DbError, InteractionProps, UserType};
use crate::query::{quote_ident, ParamBinder, ScopePredicate, SqlParam};
use crate::rbac::{HeldPermissions, RbacEngine};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use std::collections::{BTreeSet, HashMap};
use uuid::Uuid;

/// A kind of record that can be private, with the tables its owners and its labels are in
/// (Node's `PRIVATE_RECORD_KINDS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateRecordKind {
    /// The records' table: `"Incident"`.
    pub table: &'static str,
    /// How a refusal names one: `"incident"`.
    pub noun: &'static str,
    /// The table naming the people who own a record: `"IncidentOwnerUser"`.
    pub owner_user_table: &'static str,
    /// The table naming the teams that own a record: `"IncidentOwnerTeam"`.
    pub owner_team_table: &'static str,
    /// The column naming a record in its owner tables, its label table and the tables of its
    /// parts: `"incidentId"`.
    pub key: &'static str,
    /// The join table of its labels, by `key` and `labelId`: `"IncidentLabel"`.
    pub label_table: &'static str,
}

/// Incidents.
pub const INCIDENT: PrivateRecordKind = PrivateRecordKind {
    table: "Incident",
    noun: "incident",
    owner_user_table: "IncidentOwnerUser",
    owner_team_table: "IncidentOwnerTeam",
    key: "incidentId",
    label_table: "IncidentLabel",
};

/// Alerts.
pub const ALERT: PrivateRecordKind = PrivateRecordKind {
    table: "Alert",
    noun: "alert",
    owner_user_table: "AlertOwnerUser",
    owner_team_table: "AlertOwnerTeam",
    key: "alertId",
    label_table: "AlertLabel",
};

/// Incident episodes.
pub const INCIDENT_EPISODE: PrivateRecordKind = PrivateRecordKind {
    table: "IncidentEpisode",
    noun: "incident episode",
    owner_user_table: "IncidentEpisodeOwnerUser",
    owner_team_table: "IncidentEpisodeOwnerTeam",
    key: "incidentEpisodeId",
    label_table: "IncidentEpisodeLabel",
};

/// Alert episodes.
pub const ALERT_EPISODE: PrivateRecordKind = PrivateRecordKind {
    table: "AlertEpisode",
    noun: "alert episode",
    owner_user_table: "AlertEpisodeOwnerUser",
    owner_team_table: "AlertEpisodeOwnerTeam",
    key: "alertEpisodeId",
    label_table: "AlertEpisodeLabel",
};

/// Every kind of record that can be private.
pub const PRIVATE_RECORD_KINDS: [PrivateRecordKind; 4] =
    [INCIDENT, ALERT, INCIDENT_EPISODE, ALERT_EPISODE];

/// The kind of private record the table `table` holds, if it holds one
/// (`PrivateRecordPermission.getKind`).
pub fn kind_of(table: &str) -> Option<PrivateRecordKind> {
    PRIVATE_RECORD_KINDS
        .into_iter()
        .find(|kind| kind.table == table)
}

/// The tables read through a private record (`@CanAccessIfCanReadOn` on their relation to it),
/// each naming it by the kind's own key.
const PARTS: &[(&str, PrivateRecordKind)] = &[
    ("IncidentAlert", INCIDENT),
    ("IncidentEpisodeMember", INCIDENT),
    ("IncidentFeed", INCIDENT),
    ("IncidentInternalNote", INCIDENT),
    ("IncidentMeasurementValue", INCIDENT),
    ("IncidentMember", INCIDENT),
    ("IncidentOwnerTeam", INCIDENT),
    ("IncidentOwnerUser", INCIDENT),
    ("IncidentPostmortemActionItem", INCIDENT),
    ("IncidentPostmortemComment", INCIDENT),
    ("IncidentPostmortemVersion", INCIDENT),
    ("IncidentPublicNote", INCIDENT),
    ("IncidentSla", INCIDENT),
    ("IncidentStateTimeline", INCIDENT),
    ("IncidentVideoCall", INCIDENT),
    ("AlertEpisodeMember", ALERT),
    ("AlertFeed", ALERT),
    ("AlertInternalNote", ALERT),
    ("AlertMeasurementValue", ALERT),
    ("AlertOwnerTeam", ALERT),
    ("AlertOwnerUser", ALERT),
    ("AlertStateTimeline", ALERT),
    ("AlertVideoCall", ALERT),
    ("IncidentEpisodeFeed", INCIDENT_EPISODE),
    ("IncidentEpisodeInternalNote", INCIDENT_EPISODE),
    ("IncidentEpisodeOwnerTeam", INCIDENT_EPISODE),
    ("IncidentEpisodeOwnerUser", INCIDENT_EPISODE),
    ("IncidentEpisodePublicNote", INCIDENT_EPISODE),
    ("IncidentEpisodeRoleMember", INCIDENT_EPISODE),
    ("IncidentEpisodeStateTimeline", INCIDENT_EPISODE),
    ("AlertEpisodeFeed", ALERT_EPISODE),
    ("AlertEpisodeInternalNote", ALERT_EPISODE),
    ("AlertEpisodeOwnerTeam", ALERT_EPISODE),
    ("AlertEpisodeOwnerUser", ALERT_EPISODE),
    ("AlertEpisodeStateTimeline", ALERT_EPISODE),
];

/// An incident and an alert, by the keys most parts name them by.
const INCIDENT_OR_ALERT: &[(PrivateRecordKind, &str)] =
    &[(INCIDENT, "incidentId"), (ALERT, "alertId")];

/// What an on-call policy's log names: the record it paged about.
const TRIGGERED_BY: &[(PrivateRecordKind, &str)] = &[
    (INCIDENT, "triggeredByIncidentId"),
    (ALERT, "triggeredByAlertId"),
    (INCIDENT_EPISODE, "triggeredByIncidentEpisodeId"),
    (ALERT_EPISODE, "triggeredByAlertEpisodeId"),
];

/// The private records a table's rows are parts of beside the one they are read through, by
/// the keys naming them (Node's `ALSO_PART_OF`): an episode's member is as much a part of its
/// episode as of its alert, and what OneUptime sent or did about a record is a part of it.
const ALSO_PART_OF: &[(&str, &[(PrivateRecordKind, &str)])] = &[
    ("AlertEpisodeMember", &[(ALERT_EPISODE, "alertEpisodeId")]),
    (
        "IncidentEpisodeMember",
        &[(INCIDENT_EPISODE, "incidentEpisodeId")],
    ),
    ("IncidentAlert", &[(ALERT, "alertId")]),
    ("OnCallDutyPolicyExecutionLog", TRIGGERED_BY),
    ("OnCallDutyPolicyExecutionLogTimeline", TRIGGERED_BY),
    ("RunbookExecution", INCIDENT_OR_ALERT),
    ("AutoRemediationSuggestion", INCIDENT_OR_ALERT),
    ("CallLog", INCIDENT_OR_ALERT),
    ("EmailLog", INCIDENT_OR_ALERT),
    ("LlmLog", INCIDENT_OR_ALERT),
    ("PushNotificationLog", INCIDENT_OR_ALERT),
    ("SmsLog", INCIDENT_OR_ALERT),
    ("TelegramLog", INCIDENT_OR_ALERT),
    ("WebhookLog", INCIDENT_OR_ALERT),
    ("WhatsAppLog", INCIDENT_OR_ALERT),
    (
        "WorkspaceNotificationLog",
        &[
            (INCIDENT, "incidentId"),
            (ALERT, "alertId"),
            (INCIDENT_EPISODE, "incidentEpisodeId"),
            (ALERT_EPISODE, "alertEpisodeId"),
        ],
    ),
];

/// A column of a table's rows naming a private record they are, or are a part of (Node's
/// `PrivateRecordColumn`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivateRecordColumn {
    /// The kind of the record.
    pub kind: PrivateRecordKind,
    /// The column naming it: `"_id"` for the record itself.
    pub column: &'static str,
    /// Whether the rows are the records themselves.
    pub is_record: bool,
}

/// The private record the rows of `table` are read through: the record itself for a kind's
/// own table, the record a part names by its key for a part (`getPrivateRecordColumn`).
pub fn read_through(table: &str) -> Option<PrivateRecordColumn> {
    if let Some(kind) = kind_of(table) {
        return Some(PrivateRecordColumn {
            kind,
            column: "_id",
            is_record: true,
        });
    }
    PARTS
        .iter()
        .find(|(part, _)| *part == table)
        .map(|(_, kind)| PrivateRecordColumn {
            kind: *kind,
            column: kind.key,
            is_record: false,
        })
}

/// Every column of `table`'s rows naming a private record they are, or are a part of: the one
/// they are read through, then the others they name (`getPrivateRecordColumns`). None for a
/// table that has nothing to do with a private record.
pub fn private_record_columns(table: &str) -> Vec<PrivateRecordColumn> {
    let named = ALSO_PART_OF
        .iter()
        .filter(|(part, _)| *part == table)
        .flat_map(|(_, columns)| columns.iter())
        .map(|(kind, column)| PrivateRecordColumn {
            kind: *kind,
            column,
            is_record: false,
        });
    read_through(table).into_iter().chain(named).collect()
}

/// Who sees every private record of a project (Node's `PRIVATE_RECORD_BYPASS_PERMISSIONS`).
pub const PRIVATE_RECORD_BYPASS_PERMISSIONS: [&str; 2] = ["ProjectOwner", "ProjectAdmin"];

/// Node's `shouldBypassRecordPrivacy`: whether `props` sees, and acts on, every private record
/// of the project - OneUptime itself and a server admin, and a project's owners and admins,
/// held as every permission check holds them (`CallerPermission`): a block with no labels on
/// either role takes it away, and only a grant reaching the whole project counts. A workflow's
/// step, which acts as a Project Admin, is never lent their sight of private records, and a
/// request across projects reaches every private record through its owners alone.
pub fn should_bypass_record_privacy(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    if props.user_type == UserType::Workflow {
        return false;
    }
    let Some(tenant) = props
        .tenant_id
        .as_deref()
        .filter(|_| !props.is_multi_tenant_request)
    else {
        return false;
    };
    // CallerPermission.getHeld: a project whose SSO the session has not met is weighed with
    // its own set alone.
    let access = props.tenant_access(tenant);
    let rows = access.map(|access| access.permissions.clone());
    let global = props
        .user_global_access_permission
        .as_ref()
        .filter(|_| !access.is_some_and(|access| access.is_sso_sign_in_awaited))
        .map(|global| global.global_permissions.clone());
    let held = HeldPermissions::from_rows(&rows.unwrap_or_default(), &global.unwrap_or_default());
    PRIVATE_RECORD_BYPASS_PERMISSIONS
        .iter()
        .all(|permission| !held.blocked.contains(*permission))
        && PRIVATE_RECORD_BYPASS_PERMISSIONS
            .iter()
            .any(|permission| held.allowed_project_wide.contains(*permission))
}

/// A rule on the rows of a table about the private records they are or name
/// (`ScopePredicate::PrivateRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivateRecordCondition {
    /// The rows whose record the reader may read: one that is not private, or one they own -
    /// named on it, or a member of a team named on it who has accepted their invitation.
    Readable {
        /// The kind of private record.
        kind: PrivateRecordKind,
        /// Where a row reaches its record.
        reach: RecordReach,
        /// The reader; `None` for one who is no person (an API key), who reads no private
        /// record.
        user_id: Option<Uuid>,
    },
    /// The rows whose `column` names a record a write may touch
    /// (`PrivateRecordPermission.getReachableCondition`): one that is not private, or a private
    /// one the write's reach owns.
    Reachable {
        /// The kind of private record.
        kind: PrivateRecordKind,
        /// The column naming the record: `"_id"` for the record itself.
        column: String,
        /// Whether a row naming no record is let through.
        allows_no_record: bool,
        /// What the write reaches.
        reach: WriteReach,
    },
    /// The records of the kind - the rows themselves - a write may not touch
    /// (`PrivateRecordPermission.getUnreachableCondition`): private, and owned by nothing the
    /// write's reach holds.
    Unreachable {
        /// The kind of private record.
        kind: PrivateRecordKind,
        /// What the write reaches.
        reach: WriteReach,
    },
}

/// Where a row reaches the private record it is read as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordReach {
    /// The row is the record (Node's self filters).
    Itself,
    /// The row's `column` names the record it is a part of (the related filters): a record
    /// that is deleted is none, and a row naming none is read only when `optional`.
    PartOf {
        /// The column naming the record.
        column: String,
        /// Whether a row naming no record is read.
        optional: bool,
    },
    /// The row's `column` names a record, or none (`PrivateRecordReadFilter`): the row is read
    /// unless the record is private and the reader does not see it, deleted or not.
    Names {
        /// The column naming the record.
        column: String,
    },
}

/// What a write's permission reaches of the private records (Node's `PrivateRecordReach`):
/// those the person owns themselves, and those each team granting the write owns - a team
/// whose every grant is limited to labels, only its records carrying one of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteReach {
    /// The person, whose own records every permission of theirs reaches.
    pub user_id: Option<Uuid>,
    /// The teams any of whose grants reaches every record the team owns.
    pub team_ids: Vec<Uuid>,
    /// The teams whose every grant is limited to labels, with those labels.
    pub labelled_teams: Vec<(Uuid, Vec<Uuid>)>,
}

impl PrivateRecordCondition {
    /// The condition on the row aliased `alias`, as Node's raw clauses write it.
    pub fn compile(&self, alias: &str, binder: &mut ParamBinder) -> Result<String, DbError> {
        match self {
            Self::Readable {
                kind,
                reach,
                user_id,
            } => compile_readable(*kind, reach, *user_id, alias, binder),
            Self::Reachable {
                kind,
                column,
                allows_no_record,
                reach,
            } => {
                let column = format!("{alias}.{}", quote_ident(column)?);
                let table = quote_ident(kind.table)?;
                let record = binder.next_alias("r");
                let owned = owned_by(*kind, reach, &record, binder)?;
                let reachable = [
                    Some(format!("{record}.\"isPrivate\" IS NULL")),
                    Some(format!("{record}.\"isPrivate\" = FALSE")),
                    owned,
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" OR ");
                let none = if *allows_no_record {
                    format!("{column} IS NULL OR ")
                } else {
                    String::new()
                };
                Ok(format!(
                    "({none}EXISTS (SELECT 1 FROM {table} {record} WHERE {record}.\"_id\" = {column} \
                     AND {record}.\"deletedAt\" IS NULL AND ({reachable})))"
                ))
            }
            Self::Unreachable { kind, reach } => {
                let table = quote_ident(kind.table)?;
                let record = binder.next_alias("r");
                let not_owned = owned_by(*kind, reach, &record, binder)?
                    .map(|owned| format!(" AND NOT ({owned})"))
                    .unwrap_or_default();
                Ok(format!(
                    "(EXISTS (SELECT 1 FROM {table} {record} WHERE {record}.\"_id\" = \
                     {alias}.\"_id\" AND {record}.\"deletedAt\" IS NULL AND \
                     {record}.\"isPrivate\" = TRUE{not_owned}))"
                ))
            }
        }
    }
}

fn compile_readable(
    kind: PrivateRecordKind,
    reach: &RecordReach,
    user_id: Option<Uuid>,
    alias: &str,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let table = quote_ident(kind.table)?;
    match reach {
        RecordReach::Itself => readable_record(kind, user_id, alias, binder),
        RecordReach::PartOf { column, optional } => {
            let column = format!("{alias}.{}", quote_ident(column)?);
            let record = binder.next_alias("pr");
            let readable = readable_record(kind, user_id, &record, binder)?;
            let none = if *optional {
                format!("{column} IS NULL OR ")
            } else {
                String::new()
            };
            Ok(format!(
                "({none}EXISTS (SELECT 1 FROM {table} {record} WHERE {record}.\"_id\" = {column} \
                 AND {record}.\"deletedAt\" IS NULL AND {readable}))"
            ))
        }
        RecordReach::Names { column } => {
            let column = format!("{alias}.{}", quote_ident(column)?);
            let record = binder.next_alias("pr");
            let unseen = unseen_by(kind, user_id, &record, binder)?;
            Ok(format!(
                "({column} IS NULL OR NOT EXISTS (SELECT 1 FROM {table} {record} WHERE \
                 {record}.\"_id\" = {column} AND {record}.\"isPrivate\" = TRUE{unseen}))"
            ))
        }
    }
}

/// The look-ups of the owner rows that make `user_id` an owner of the private record aliased
/// `record`: one that names them, and one that names a team whose invitation they accepted.
///
/// Each asks for the owners of the one record, which the owner tables' unique index starts with.
/// A list of all that somebody owns is as long as their project makes it, and PostgreSQL reads one
/// that is too long for its memory again for every private record it comes to. Where the list is
/// short it still makes one of an `EXISTS` itself.
fn owner_look_ups(
    kind: PrivateRecordKind,
    user_id: Uuid,
    record: &str,
    binder: &mut ParamBinder,
) -> Result<[String; 2], DbError> {
    let user = binder.push(SqlParam::Uuid(user_id));
    let owner_users = quote_ident(kind.owner_user_table)?;
    let owner_teams = quote_ident(kind.owner_team_table)?;
    let (owner_user, owner_team, member) = (
        binder.next_alias("pou"),
        binder.next_alias("pot"),
        binder.next_alias("ptm"),
    );
    Ok([
        format!(
            "SELECT 1 FROM {owner_users} {owner_user} WHERE {} AND {owner_user}.\"userId\" = {user}",
            owns(kind, &owner_user, record)?
        ),
        format!(
            "SELECT 1 FROM {owner_teams} {owner_team} INNER JOIN \"TeamMember\" {member} ON \
             {member}.\"teamId\" = {owner_team}.\"teamId\" WHERE {} AND {member}.\"userId\" = \
             {user} AND {member}.\"deletedAt\" IS NULL AND {member}.\"hasAcceptedInvitation\" = \
             TRUE",
            owns(kind, &owner_team, record)?
        ),
    ])
}

/// That the owner row `owner` is one of the record aliased `record`, which it names with its
/// project: one that names a record of another project, as an earlier release could store, makes
/// nobody its owner.
fn owns(kind: PrivateRecordKind, owner: &str, record: &str) -> Result<String, DbError> {
    let key = quote_ident(kind.key)?;
    Ok(format!(
        "{owner}.{key} = {record}.\"_id\" AND {owner}.\"projectId\" = {record}.\"projectId\" AND \
         {owner}.\"deletedAt\" IS NULL"
    ))
}

/// Whether the record aliased `record` may be read by `user_id`: it is not private, or they own
/// it (`get*SelfPrivacyRaw`).
fn readable_record(
    kind: PrivateRecordKind,
    user_id: Option<Uuid>,
    record: &str,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let not_private = format!("{record}.\"isPrivate\" IS NULL OR {record}.\"isPrivate\" = FALSE");
    let Some(user_id) = user_id else {
        return Ok(format!("({not_private})"));
    };
    let [by_name, by_team] = owner_look_ups(kind, user_id, record, binder)?;
    Ok(format!(
        "({not_private} OR EXISTS ({by_name}) OR EXISTS ({by_team}))"
    ))
}

/// What leaves the private record aliased `record` out for `user_id` beside its being private:
/// that they own it neither by name nor through a team (`getOptionalRecordReadRaw`). Nothing
/// for one who is no person, who sees no private record.
fn unseen_by(
    kind: PrivateRecordKind,
    user_id: Option<Uuid>,
    record: &str,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let Some(user_id) = user_id else {
        return Ok(String::new());
    };
    let [by_name, by_team] = owner_look_ups(kind, user_id, record, binder)?;
    Ok(format!(
        " AND NOT EXISTS ({by_name}) AND NOT EXISTS ({by_team})"
    ))
}

/// Compiles `PrivateRecordCondition::Readable` for [`RecordReach::Names`] using one-row scalar
/// sub-selects (`(SELECT 1 ... LIMIT 1) IS NULL`) so PostgreSQL plans each check once instead of
/// multiplying planner work across nested `OR` branches inside AI run privacy filters.
pub(crate) fn compile_named_one_row(
    kind: PrivateRecordKind,
    alias: &str,
    column: &str,
    user_id: Option<Uuid>,
    binder: &mut ParamBinder,
) -> Result<String, DbError> {
    let table = quote_ident(kind.table)?;
    let column = format!("{alias}.{}", quote_ident(column)?);
    let record = binder.next_alias("pr");
    let unseen = match user_id {
        None => String::new(),
        Some(user_id) => {
            let [by_name, by_team] = owner_look_ups(kind, user_id, &record, binder)?;
            format!(" AND (({by_name} LIMIT 1) IS NULL) AND (({by_team} LIMIT 1) IS NULL)")
        }
    };
    Ok(format!(
        "({column} IS NULL OR ((SELECT 1 FROM {table} {record} WHERE {record}.\"_id\" = {column} \
         AND {record}.\"isPrivate\" = TRUE{unseen} LIMIT 1) IS NULL))"
    ))
}

/// The private records of `kind` a write with `reach` owns, as a condition on the record
/// aliased `record`: the person's own, and each team's - a labelled team's carrying one of its
/// labels (`getOwnedSql`). None when the reach owns nothing: then no private record is
/// reached. The condition is as long for a thousand teams as for one: PostgreSQL plans each
/// part of it, and a connection keeps the memory that took.
fn owned_by(
    kind: PrivateRecordKind,
    reach: &WriteReach,
    record: &str,
    binder: &mut ParamBinder,
) -> Result<Option<String>, DbError> {
    let owner_users = quote_ident(kind.owner_user_table)?;
    let owner_teams = quote_ident(kind.owner_team_table)?;
    let mut owned = Vec::new();
    if let Some(user_id) = reach.user_id {
        let user = binder.push(SqlParam::Uuid(user_id));
        let owner = binder.next_alias("pou");
        owned.push(format!(
            "EXISTS (SELECT 1 FROM {owner_users} {owner} WHERE {} AND {owner}.\"userId\" = {user})",
            owns(kind, &owner, record)?
        ));
    }
    if !reach.team_ids.is_empty() {
        let teams = binder.push(SqlParam::UuidArray(reach.team_ids.clone()));
        let owner = binder.next_alias("pot");
        owned.push(format!(
            "EXISTS (SELECT 1 FROM {owner_teams} {owner} WHERE {} AND {owner}.\"teamId\" = \
             ANY({teams}::uuid[]))",
            owns(kind, &owner, record)?
        ));
    }
    if !reach.labelled_teams.is_empty() {
        // Each team once for each of its labels, as two lists of the same length. PostgreSQL is
        // not told how long they are: it gives up looking a pair up where it expects them to be
        // too many for its memory, and goes through all of them for each owner and label instead.
        let (team_of_each, label_of_each): (Vec<Uuid>, Vec<Uuid>) = reach
            .labelled_teams
            .iter()
            .flat_map(|(team, labels)| labels.iter().map(|label| (*team, *label)))
            .unzip();
        let team_of_each = binder.push(SqlParam::UuidArray(team_of_each));
        let label_of_each = binder.push(SqlParam::UuidArray(label_of_each));
        let (labels, key) = (quote_ident(kind.label_table)?, quote_ident(kind.key)?);
        let (owner, label) = (binder.next_alias("plt"), binder.next_alias("pl"));
        owned.push(format!(
            "EXISTS (SELECT 1 FROM {owner_teams} {owner} INNER JOIN {labels} {label} ON \
             {label}.{key} = {owner}.{key} WHERE {} AND (({owner}.\"teamId\", \
             {label}.\"labelId\") IN (SELECT * FROM unnest((SELECT {team_of_each}::uuid[]), \
             (SELECT {label_of_each}::uuid[])))) IS TRUE)",
            owns(kind, &owner, record)?
        ));
    }
    Ok((!owned.is_empty()).then(|| owned.join(" OR ")))
}

impl PrivateRecordKind {
    /// The table of the records.
    pub fn records(self) -> Result<&'static PgTableDescriptor, DbError> {
        find_pg_table(self.table)
            .ok_or_else(|| DbError::Database(format!("No table holds {} records.", self.table)))
    }

    /// Node's `apply*SelfPrivacyFilter`: what a read of the records themselves is held to. None
    /// for a reader who sees every private record.
    pub fn self_filter(self, props: &InteractionProps) -> Option<ScopePredicate> {
        self.readable(RecordReach::Itself, props)
    }

    /// Node's `apply*RelatedRecordPrivacyFilter`: what a read of the parts of the records is
    /// held to - the rows whose `column` names a record `props` may read. None for a reader
    /// who sees every private record.
    pub fn related_filter(self, column: &str, props: &InteractionProps) -> Option<ScopePredicate> {
        let reach = RecordReach::PartOf {
            column: column.to_string(),
            optional: false,
        };
        self.readable(reach, props)
    }

    /// Node's `applyOptional*RelatedRecordPrivacyFilter`: as `related_filter`, for rows that
    /// need not name a record, which a row naming none is read.
    pub fn optional_related_filter(
        self,
        column: &str,
        props: &InteractionProps,
    ) -> Option<ScopePredicate> {
        let reach = RecordReach::PartOf {
            column: column.to_string(),
            optional: true,
        };
        self.readable(reach, props)
    }

    /// `PrivateRecordReadFilter.getOptionalRecordReadRaw`: the rows whose `column` names no
    /// record of the kind, or none that is private and unseen by `props`. None for a reader
    /// who sees every private record.
    pub fn names_filter(self, column: &str, props: &InteractionProps) -> Option<ScopePredicate> {
        let reach = RecordReach::Names {
            column: column.to_string(),
        };
        self.readable(reach, props)
    }

    fn readable(self, reach: RecordReach, props: &InteractionProps) -> Option<ScopePredicate> {
        if should_bypass_record_privacy(props) {
            return None;
        }
        Some(ScopePredicate::PrivateRecord(
            PrivateRecordCondition::Readable {
                kind: self,
                reach,
                user_id: person(props),
            },
        ))
    }
}

/// The person `props` acts for, if it acts for one.
fn person(props: &InteractionProps) -> Option<Uuid> {
    props
        .user_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// How a Node service's privacy filter reads a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// The self filter, on the record itself.
    Itself,
    /// The related filter, on the key of a part.
    PartOf,
    /// The optional related filter, on a key that may name nothing.
    OptionalPartOf,
    /// `PrivateRecordReadFilter.apply`, on the keys of what is about a record.
    Names,
}

/// The privacy filters of a table's Node service: each on a column, in its form, on every read
/// and count (`onBeforeFind`, `countBy`), and on an update and a delete only where the service
/// narrows those too (`onBeforeUpdate`, `onBeforeDelete`).
#[derive(Debug)]
struct ServiceFilters {
    table: &'static str,
    filters: &'static [(PrivateRecordKind, Form, &'static str)],
    update: bool,
    delete: bool,
}

/// A table's privacy filters, and whether its service narrows its updates and deletes too.
macro_rules! filters {
    ($table:expr, $filters:expr, $writes:expr $(,)?) => {
        ServiceFilters {
            table: $table,
            filters: $filters,
            update: $writes.0,
            delete: $writes.1,
        }
    };
}

/// Read and counted only.
const READS: (bool, bool) = (false, false);
/// Read, counted, updated and deleted.
const WRITES: (bool, bool) = (true, true);

const INCIDENT_PART: &[(PrivateRecordKind, Form, &str)] = &[(INCIDENT, Form::PartOf, "incidentId")];
const ALERT_PART: &[(PrivateRecordKind, Form, &str)] = &[(ALERT, Form::PartOf, "alertId")];
const INCIDENT_EPISODE_PART: &[(PrivateRecordKind, Form, &str)] =
    &[(INCIDENT_EPISODE, Form::PartOf, "incidentEpisodeId")];
const ALERT_EPISODE_PART: &[(PrivateRecordKind, Form, &str)] =
    &[(ALERT_EPISODE, Form::PartOf, "alertEpisodeId")];
const OPTIONAL_INCIDENT_OR_ALERT: &[(PrivateRecordKind, Form, &str)] = &[
    (INCIDENT, Form::OptionalPartOf, "incidentId"),
    (ALERT, Form::OptionalPartOf, "alertId"),
];
const NAMES_INCIDENT_OR_ALERT: &[(PrivateRecordKind, Form, &str)] = &[
    (INCIDENT, Form::Names, "incidentId"),
    (ALERT, Form::Names, "alertId"),
];
const NAMES_TRIGGERED_BY: &[(PrivateRecordKind, Form, &str)] = &[
    (INCIDENT, Form::Names, "triggeredByIncidentId"),
    (ALERT, Form::Names, "triggeredByAlertId"),
    (
        INCIDENT_EPISODE,
        Form::Names,
        "triggeredByIncidentEpisodeId",
    ),
    (ALERT_EPISODE, Form::Names, "triggeredByAlertEpisodeId"),
];

/// Every Node service's privacy filters, by table.
const SERVICE_FILTERS: &[ServiceFilters] = &[
    filters!("Incident", &[(INCIDENT, Form::Itself, "_id")], WRITES),
    filters!("Alert", &[(ALERT, Form::Itself, "_id")], WRITES),
    filters!(
        "IncidentEpisode",
        &[(INCIDENT_EPISODE, Form::Itself, "_id")],
        WRITES,
    ),
    filters!(
        "AlertEpisode",
        &[(ALERT_EPISODE, Form::Itself, "_id")],
        WRITES,
    ),
    filters!("IncidentFeed", INCIDENT_PART, WRITES),
    filters!("IncidentInternalNote", INCIDENT_PART, WRITES),
    filters!("IncidentOwnerTeam", INCIDENT_PART, WRITES),
    filters!("IncidentOwnerUser", INCIDENT_PART, WRITES),
    filters!("IncidentPostmortemActionItem", INCIDENT_PART, WRITES),
    filters!("IncidentPostmortemComment", INCIDENT_PART, WRITES),
    filters!("IncidentVideoCall", INCIDENT_PART, WRITES),
    filters!("IncidentPostmortemVersion", INCIDENT_PART, (false, true)),
    filters!("IncidentMeasurementValue", INCIDENT_PART, READS),
    filters!("IncidentMember", INCIDENT_PART, READS),
    filters!("IncidentPublicNote", INCIDENT_PART, READS),
    filters!("IncidentSla", INCIDENT_PART, READS),
    filters!("IncidentStateTimeline", INCIDENT_PART, READS),
    filters!("AlertFeed", ALERT_PART, WRITES),
    filters!("AlertInternalNote", ALERT_PART, WRITES),
    filters!("AlertOwnerTeam", ALERT_PART, WRITES),
    filters!("AlertOwnerUser", ALERT_PART, WRITES),
    filters!("AlertVideoCall", ALERT_PART, WRITES),
    filters!("AlertMeasurementValue", ALERT_PART, READS),
    filters!("AlertStateTimeline", ALERT_PART, READS),
    filters!("IncidentEpisodeFeed", INCIDENT_EPISODE_PART, WRITES),
    filters!("IncidentEpisodeInternalNote", INCIDENT_EPISODE_PART, WRITES),
    filters!("IncidentEpisodeOwnerTeam", INCIDENT_EPISODE_PART, WRITES),
    filters!("IncidentEpisodeOwnerUser", INCIDENT_EPISODE_PART, WRITES),
    filters!("IncidentEpisodePublicNote", INCIDENT_EPISODE_PART, READS),
    filters!("IncidentEpisodeRoleMember", INCIDENT_EPISODE_PART, READS),
    filters!("IncidentEpisodeStateTimeline", INCIDENT_EPISODE_PART, READS),
    filters!("AlertEpisodeFeed", ALERT_EPISODE_PART, WRITES),
    filters!("AlertEpisodeInternalNote", ALERT_EPISODE_PART, WRITES),
    filters!("AlertEpisodeOwnerTeam", ALERT_EPISODE_PART, WRITES),
    filters!("AlertEpisodeOwnerUser", ALERT_EPISODE_PART, WRITES),
    filters!("AlertEpisodeStateTimeline", ALERT_EPISODE_PART, READS),
    filters!(
        "AlertEpisodeMember",
        &[
            (ALERT, Form::PartOf, "alertId"),
            (ALERT_EPISODE, Form::PartOf, "alertEpisodeId"),
        ],
        WRITES,
    ),
    filters!(
        "IncidentEpisodeMember",
        &[
            (INCIDENT, Form::PartOf, "incidentId"),
            (INCIDENT_EPISODE, Form::PartOf, "incidentEpisodeId"),
        ],
        WRITES,
    ),
    filters!(
        "IncidentAlert",
        &[
            (INCIDENT, Form::PartOf, "incidentId"),
            (ALERT, Form::PartOf, "alertId"),
        ],
        WRITES,
    ),
    filters!(
        "AutoRemediationDecision",
        OPTIONAL_INCIDENT_OR_ALERT,
        WRITES,
    ),
    filters!(
        "AutoRemediationSuggestion",
        OPTIONAL_INCIDENT_OR_ALERT,
        WRITES,
    ),
    filters!(
        "DataAlert",
        &[
            (ALERT, Form::PartOf, "alertId"),
            (ALERT, Form::OptionalPartOf, "causeAlertId"),
        ],
        READS,
    ),
    filters!("CallLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("EmailLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("LlmLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("PushNotificationLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("SmsLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("TelegramLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("WebhookLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("WhatsAppLog", NAMES_INCIDENT_OR_ALERT, READS),
    filters!("RunbookExecution", NAMES_INCIDENT_OR_ALERT, READS),
    filters!(
        "WorkspaceNotificationLog",
        &[
            (INCIDENT, Form::Names, "incidentId"),
            (ALERT, Form::Names, "alertId"),
            (INCIDENT_EPISODE, Form::Names, "incidentEpisodeId"),
            (ALERT_EPISODE, Form::Names, "alertEpisodeId"),
        ],
        READS,
    ),
    filters!("OnCallDutyPolicyExecutionLog", NAMES_TRIGGERED_BY, READS),
    filters!(
        "OnCallDutyPolicyExecutionLogTimeline",
        NAMES_TRIGGERED_BY,
        READS,
    ),
];

/// A request a Node service's privacy filters narrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServiceRequest {
    /// A read (`onBeforeFind`), which no filter narrows with `ignore_hooks`.
    Find,
    /// A count, plain or grouped: the services' own `countBy`, which is no hook and narrows
    /// every count, `ignore_hooks` or not.
    Count,
    /// An update (`onBeforeUpdate`).
    Update,
    /// A delete (`onBeforeDelete`).
    Delete,
}

/// Facet flag marking a saved `TableView` as shared with the whole project.
const TABLE_VIEW_SHARED_FACET: &str = "_isSharedWithProject";

/// What Node's service of `table` holds `request` by `props` to (its privacy filters): every
/// read and count of a table it filters, and an update or a delete where it narrows those
/// too. Nothing for a caller who sees every private record, nor - but on a count - with
/// `ignore_hooks`, which runs none of a service's hooks. Also includes `TableView`'s personal
/// view visibility filter (`TableViewService`: shared with project or created by caller) so
/// every read path — including hookless `PgService` lookups such as the audit log — enforces it.
pub fn service_narrowing(
    table: &str,
    props: &InteractionProps,
    request: ServiceRequest,
) -> Vec<ScopePredicate> {
    if table == "TableView" {
        let narrows = match request {
            ServiceRequest::Count => true,
            ServiceRequest::Find => !props.ignore_hooks,
            ServiceRequest::Update | ServiceRequest::Delete => false,
        };
        if narrows && !props.is_root && !props.is_master_admin {
            if let Some(person) = props.user_id.as_deref() {
                return vec![ScopePredicate::MadeByOrShared {
                    person: Uuid::parse_str(person).unwrap_or_default(),
                    said_in: "facets".to_string(),
                    shared: TABLE_VIEW_SHARED_FACET.to_string(),
                }];
            }
        }
        return Vec::new();
    }
    let Some(service) = SERVICE_FILTERS
        .iter()
        .find(|service| service.table == table)
    else {
        return Vec::new();
    };
    let narrows = match request {
        ServiceRequest::Count => true,
        ServiceRequest::Find => !props.ignore_hooks,
        ServiceRequest::Update => service.update && !props.ignore_hooks,
        ServiceRequest::Delete => service.delete && !props.ignore_hooks,
    };
    if !narrows {
        return Vec::new();
    }
    service
        .filters
        .iter()
        .filter_map(|(kind, form, column)| match form {
            Form::Itself => kind.self_filter(props),
            Form::PartOf => kind.related_filter(column, props),
            Form::OptionalPartOf => kind.optional_related_filter(column, props),
            Form::Names => kind.names_filter(column, props),
        })
        .collect()
}

/// A person's own page about a record, and its steps: the people paged about a private record
/// still see their page, with what it was about (`PAGES_OF_THE_PERSON_PAGED`).
pub const PAGES_OF_THE_PERSON_PAGED: [&str; 2] = ["UserOnCallLog", "UserOnCallLogTimeline"];

/// What a row of `table` - a private record, or a part of one - must meet to be one `props`
/// sees (`PrivateRecordReadFilter.getSeenConditions`): for the record itself on its id, and
/// for each private record a part names on the key naming it. None for a caller who sees every
/// private record, or a table that names none.
pub fn seen_conditions(table: &str, props: &InteractionProps) -> Vec<ScopePredicate> {
    private_record_columns(table)
        .into_iter()
        .filter_map(|column| column.kind.names_filter(column.column, props))
        .collect()
}

/// The conditions a record reached through the relation `relation` of `table` meets to be
/// selected or filtered by, for `props` (`PrivateRecordReadFilter.getRelations`, #9102): a
/// relation to records that are, or are parts of, private records shows only those the caller
/// sees. None where `table`'s own read keeps them already - a part through the key it is a part
/// by - unless the read runs none of the table's hooks (`ignore_hooks`, at the `top_level`
/// only); none for a person's own page.
pub fn relation_conditions(
    table: &PgTableDescriptor,
    relation: &str,
    props: &InteractionProps,
    top_level: bool,
) -> Vec<ScopePredicate> {
    if PAGES_OF_THE_PERSON_PAGED.contains(&table.table_name) {
        return Vec::new();
    }
    let Some(relation) = table
        .relations()
        .iter()
        .find(|candidate| candidate.property_name == relation)
    else {
        return Vec::new();
    };
    let kept_by_its_read = !(top_level && props.ignore_hooks)
        && relation.relation_type == "many-to-one"
        && private_record_columns(table.table_name).iter().any(|kept| {
            Some(kept.column) == relation.join_column && kept.kind.table == relation.target_table
        });
    if kept_by_its_read {
        return Vec::new();
    }
    seen_conditions(relation.target_table, props)
}

/// Node's `PrivateRecordReadFilter.checkRelationSort`: for a caller who does not see every private
/// record, a sort through a relation to private records, or to parts of them, by anything but the
/// related record's own columns - through its own relation, or through such a relation under one
/// that is not - is refused, since nothing can hold that order to the records they see. By the
/// related record's own columns, an order reads only the related records the caller sees
/// (`query::compile_sort_for`).
pub(crate) fn check_relation_sort(
    table: &PgTableDescriptor,
    sort: &serde_json::Map<String, serde_json::Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    if should_bypass_record_privacy(props) {
        return Ok(());
    }
    check_sort_level(table, sort, &[], props)
}

fn check_sort_level(
    table: &PgTableDescriptor,
    sort: &serde_json::Map<String, serde_json::Value>,
    path: &[&str],
    props: &InteractionProps,
) -> Result<(), DbError> {
    for (field, order) in sort {
        let Some(fields) = order.as_object() else {
            continue;
        };
        let Some(relation) = table
            .relations()
            .iter()
            .find(|relation| relation.property_name == field)
        else {
            continue;
        };
        let Some(related) = find_pg_table(relation.target_table) else {
            continue;
        };
        let mut deeper = path.to_vec();
        deeper.push(field.as_str());
        let is_held = !relation_conditions(table, field, props, path.is_empty()).is_empty();
        if is_held {
            let ordered: Vec<&String> = fields.keys().collect();
            let checked_with_the_record = path.is_empty()
                && ordered.iter().all(|related_field| {
                    !related
                        .relations()
                        .iter()
                        .any(|candidate| candidate.property_name == related_field.as_str())
                });
            if let (false, Some(first)) = (checked_with_the_record, ordered.first()) {
                return Err(DbError::NotAuthorized(private_relation_sort_refusal(
                    first,
                    related,
                    &deeper.join("."),
                )));
            }
        }
        check_sort_level(related, fields, &deeper, props)?;
    }
    Ok(())
}

/// `PrivateRecordReadFilter.getRelationSortRefusal`, for an order through more than one relation.
fn private_relation_sort_refusal(
    field: &str,
    related: &PgTableDescriptor,
    relation_path: &str,
) -> String {
    let name = related.singular_name;
    let noun = name.to_lowercase();
    let article = if noun.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "An"
    } else {
        "A"
    };
    let why = if kind_of(related.table_name).is_some() {
        format!("{article} {noun} can be private, and only its owners, Project Owners and Project Admins may read a private one.")
    } else {
        format!("{article} {noun} can be about a private incident, alert or episode, which only its owners, Project Owners and Project Admins may read.")
    };
    format!(
        "You do not have permissions to sort on - {field} of {name} through {relation_path}. {why} Only Project Owners and Project Admins sort a list by its fields through more than one relation."
    )
}

/// Why a write a person may not make on a private record they can see is refused, after "You
/// do not have permission to <verb> this <noun>." (`PRIVATE_WRITE_REASON`).
pub const PRIVATE_WRITE_REASON: &str = "It is private, so it is changed only with the permissions of the teams that own it and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner.";

/// The same, for a part of a private record: an incident's note, say
/// (`getPrivateParentWriteReason`).
pub fn private_parent_write_reason(parent_noun: &str) -> String {
    format!(
        "The {parent_noun} it belongs to is private, so it is changed only with the permissions \
         of the teams that own that {parent_noun} and of the people named as its owners, and \
         none of them lets you do this. Ask a Project Admin to give one of the teams that own it \
         this permission, or to add you as an owner."
    )
}

/// The same, naming the record, for something done about it rather than to it: a runbook run
/// linked to it, say (`getPrivateRecordWriteReason`).
pub fn private_record_write_reason(noun: &str) -> String {
    format!(
        "This {noun} is private, so it is changed only with the permissions of the teams that own \
         it and of the people named as its owners, and none of them lets you do this. Ask a \
         Project Admin to give one of the teams that own it this permission, or to add you as an \
         owner."
    )
}

/// Whether a write by `props` of a private record, or a part of one, of `table` is held to
/// what its permission reaches (`PrivateRecordPermission.narrows`, without the operation):
/// anybody's but OneUptime's own, a server admin's and those who act on every private record.
pub fn narrows_writes(table: &str, props: &InteractionProps) -> bool {
    !props.is_root
        && !props.is_master_admin
        && !private_record_columns(table).is_empty()
        && !should_bypass_record_privacy(props)
}

/// What `op` on `table` by `props` reaches of the private records
/// (`PrivateRecordPermission.getReach`): read off the allow rows granting it - the table's own
/// permissions and its operational wildcard, as the table check reads them - each with the team
/// it is given on. A row no team grants reaches only what the person owns themselves, and an
/// API key owns nothing.
pub fn write_reach(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> WriteReach {
    let tenant = props.tenant_id.as_deref();
    let held = RbacEngine::held_permissions_for(props, tenant);
    let mut granting: Vec<&str> = RbacEngine::table_permissions(table, op).to_vec();
    let wildcard = operational_wildcard_for(table, op)
        .filter(|wildcard| !granting.is_empty() && !granting.contains(wildcard))
        .filter(|wildcard| !held.blocked.contains(*wildcard));
    granting.extend(wildcard);
    let rows = tenant
        .and_then(|tenant| props.tenant_access(tenant))
        .map(|access| access.permissions.as_slice())
        .unwrap_or_default();
    let granted = rows
        .iter()
        .filter(|row| !row.is_block_permission && granting.contains(&row.permission.as_str()))
        .filter_map(|row| Some((Uuid::parse_str(row.team_id.as_deref()?).ok()?, row)));
    // Each team's rows together, the teams in the order they first come.
    let mut teams: Vec<(Uuid, Option<BTreeSet<Uuid>>)> = Vec::new();
    let mut place_of: HashMap<Uuid, usize> = HashMap::new();
    for (team, row) in granted {
        let place = *place_of.entry(team).or_insert_with(|| {
            teams.push((team, Some(BTreeSet::new())));
            teams.len() - 1
        });
        // Its labels, or none once a row of it is not limited to any.
        let Some((_, labels)) = teams.get_mut(place) else {
            continue;
        };
        if !row.is_limited_to_labels() {
            *labels = None;
        } else if let Some(labels) = labels {
            labels.extend(
                row.label_ids
                    .iter()
                    .filter_map(|id| Uuid::parse_str(id).ok()),
            );
        }
    }
    let mut reach = WriteReach {
        user_id: person(props),
        ..WriteReach::default()
    };
    for (team, labels) in teams {
        match labels {
            None => reach.team_ids.push(team),
            Some(labels) if labels.is_empty() => {}
            Some(labels) => {
                let labels = labels.into_iter().collect();
                reach.labelled_teams.push((team, labels));
            }
        }
    }
    reach
}

/// What `PrivateRecordPermission` holds an update or a delete (`op`) of `table` by `props` to
/// (`addPrivateRecordScopeToQuery`): on each column naming a private record the rows are or are
/// a part of, the records the write reaches - every record that is not private, and the
/// private ones it owns. A part naming no record belongs to none, and is let through. Nothing
/// for a create or a read, or a caller the rule does not narrow.
pub fn write_narrowing(
    table: &PgTableDescriptor,
    props: &InteractionProps,
    op: DatabaseRequestType,
) -> Vec<ScopePredicate> {
    let writes = matches!(
        op,
        DatabaseRequestType::Update | DatabaseRequestType::Delete
    );
    if !writes || !narrows_writes(table.table_name, props) {
        return Vec::new();
    }
    let reach = write_reach(table, props, op);
    private_record_columns(table.table_name)
        .into_iter()
        .map(|column| {
            ScopePredicate::PrivateRecord(PrivateRecordCondition::Reachable {
                kind: column.kind,
                column: column.column.to_string(),
                allows_no_record: !column.is_record,
                reach: reach.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::props::{UserPermission, UserTenantAccessPermission};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const PROJECT: &str = "7f3b2a10-0000-4000-8000-000000000001";
    const USER: &str = "7f3b2a10-0000-4000-8000-000000000002";
    const TEAM: &str = "7f3b2a10-0000-4000-8000-000000000003";
    const OTHER_TEAM: &str = "7f3b2a10-0000-4000-8000-000000000004";
    const LABEL: &str = "7f3b2a10-0000-4000-8000-000000000005";

    fn member(permissions: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps {
            tenant_id: Some(PROJECT.to_string()),
            user_id: Some(USER.to_string()),
            ..InteractionProps::default()
        };
        let access = UserTenantAccessPermission {
            permissions,
            ..UserTenantAccessPermission::default()
        };
        props.user_tenant_access_permission = HashMap::from([(PROJECT.to_string(), access)]);
        props
    }

    fn table(name: &str) -> Result<&'static PgTableDescriptor, &'static str> {
        find_pg_table(name).ok_or("no such table")
    }

    fn many_to_one_to(
        table: &PgTableDescriptor,
        column: &str,
        target: &str,
    ) -> Option<&'static str> {
        table
            .relations()
            .iter()
            .find(|relation| {
                relation.relation_type == "many-to-one"
                    && relation.join_column == Some(column)
                    && relation.target_table == target
            })
            .map(|relation| relation.property_name)
    }

    #[test]
    fn every_kind_names_tables_and_columns_the_schema_has() -> TestResult {
        for kind in PRIVATE_RECORD_KINDS {
            let records = table(kind.table)?;
            assert!(crate::metadata::find_column(records, "isPrivate").is_some());
            assert_eq!(kind_of(kind.table), Some(kind));
            assert_eq!(kind.noun, records.singular_name.to_lowercase());
            for (owners, by) in [
                (kind.owner_user_table, "userId"),
                (kind.owner_team_table, "teamId"),
            ] {
                let owners = table(owners)?;
                assert!(crate::metadata::find_column(owners, by).is_some());
                assert!(many_to_one_to(owners, kind.key, kind.table).is_some());
            }
            let labels = records
                .relations()
                .iter()
                .find(|relation| relation.property_name == "labels")
                .ok_or("labels")?;
            assert_eq!(labels.join_table, Some(kind.label_table));
            assert_eq!(
                crate::metadata::join_table_columns(records, labels),
                (kind.key.to_string(), "labelId".to_string())
            );
        }
        assert_eq!(kind_of("IncidentInternalNote"), None);
        Ok(())
    }

    #[test]
    fn every_part_names_its_record_by_a_relation_to_it() -> TestResult {
        for (part, kind) in PARTS {
            let rows = table(part)?;
            assert!(
                many_to_one_to(rows, kind.key, kind.table).is_some(),
                "{part} names its {} by {}",
                kind.noun,
                kind.key
            );
        }
        for (part, columns) in ALSO_PART_OF {
            let rows = table(part)?;
            for (kind, column) in *columns {
                assert!(
                    many_to_one_to(rows, column, kind.table).is_some(),
                    "{part} names an {} by {column}",
                    kind.noun
                );
            }
        }
        Ok(())
    }

    /// Node's `PrivateRecordParts.getKindsOf`: a model is a part of the kind of private record
    /// its `@CanAccessIfCanReadOn` relation leads to, as the Node release's schema says.
    #[test]
    fn the_parts_are_the_models_read_through_a_private_record() -> TestResult {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema-ir");
        let doc = ou_schema_ir::SchemaIrDocument::from_path(&path)?;
        let mut read_through_one: Vec<(String, &str)> = Vec::new();
        for model in &doc.postgres_models {
            let Some(relation) = model.can_access_if_can_read_on.as_deref() else {
                continue;
            };
            let name = model.table_name.as_str();
            let target = table(name)?
                .relations()
                .iter()
                .find(|candidate| candidate.property_name == relation)
                .map(|candidate| candidate.target_table)
                .ok_or(format!("{name} has no relation {relation}"))?;
            if kind_of(target).is_some() {
                read_through_one.push((name.to_string(), target));
            }
        }
        read_through_one.sort();
        let mut parts: Vec<(String, &str)> = PARTS
            .iter()
            .map(|(part, kind)| ((*part).to_string(), kind.table))
            .collect();
        parts.sort();
        assert_eq!(parts, read_through_one);
        Ok(())
    }

    #[test]
    fn a_tables_private_record_columns_are_its_record_then_the_others_it_names() {
        assert_eq!(
            private_record_columns("Incident"),
            vec![PrivateRecordColumn {
                kind: INCIDENT,
                column: "_id",
                is_record: true
            }]
        );
        assert_eq!(
            private_record_columns("AlertEpisodeMember"),
            vec![
                PrivateRecordColumn {
                    kind: ALERT,
                    column: "alertId",
                    is_record: false
                },
                PrivateRecordColumn {
                    kind: ALERT_EPISODE,
                    column: "alertEpisodeId",
                    is_record: false
                },
            ]
        );
        let paged: Vec<&str> = private_record_columns("OnCallDutyPolicyExecutionLog")
            .iter()
            .map(|column| column.column)
            .collect();
        assert_eq!(
            paged,
            [
                "triggeredByIncidentId",
                "triggeredByAlertId",
                "triggeredByIncidentEpisodeId",
                "triggeredByAlertEpisodeId"
            ]
        );
        assert!(private_record_columns("Monitor").is_empty());
        assert_eq!(read_through("CallLog"), None);
    }

    #[test]
    fn every_table_naming_a_private_record_is_filtered_on_each_column_naming_one() -> TestResult {
        let named = PRIVATE_RECORD_KINDS
            .iter()
            .map(|kind| kind.table)
            .chain(PARTS.iter().map(|(part, _)| *part))
            .chain(ALSO_PART_OF.iter().map(|(part, _)| *part));
        for name in named {
            let service = SERVICE_FILTERS.iter().find(|service| service.table == name);
            assert!(service.is_some(), "{name} has no privacy filter");
            for column in private_record_columns(name) {
                let filtered = |service: &ServiceFilters| {
                    service.filters.iter().any(|(kind, _, filtered)| {
                        *kind == column.kind && *filtered == column.column
                    })
                };
                assert!(
                    service.is_some_and(filtered),
                    "{name} is filtered on {}",
                    column.column
                );
            }
        }
        for service in SERVICE_FILTERS {
            let rows = table(service.table)?;
            for (kind, form, column) in service.filters {
                match form {
                    Form::Itself => assert_eq!(kind_of(service.table), Some(*kind)),
                    _ => assert!(
                        many_to_one_to(rows, column, kind.table).is_some(),
                        "{} names an {} by {column}",
                        service.table,
                        kind.noun
                    ),
                }
            }
            // What PrivateRecordReadFilter.apply filters: the records a table names beside the
            // one it is read through.
            let names: Vec<&str> = service
                .filters
                .iter()
                .filter(|(_, form, _)| *form == Form::Names)
                .map(|(_, _, column)| *column)
                .collect();
            // None of them is read through a record, so each is filtered on every one it names.
            if !names.is_empty() {
                assert_eq!(read_through(service.table), None, "{}", service.table);
                let named: Vec<&str> = private_record_columns(service.table)
                    .iter()
                    .map(|column| column.column)
                    .collect();
                assert_eq!(names, named, "{}", service.table);
            }
        }
        Ok(())
    }

    #[test]
    fn project_owners_and_admins_see_every_private_record_and_a_member_does_not() -> TestResult {
        let admin = member(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(should_bypass_record_privacy(&admin));
        let owner = member(vec![UserPermission::allow("ProjectOwner")]);
        assert!(should_bypass_record_privacy(&owner));
        assert!(should_bypass_record_privacy(&InteractionProps::root()));
        let master = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        assert!(should_bypass_record_privacy(&master));

        let reader = member(vec![UserPermission::allow("ReadProjectIncident")]);
        assert!(!should_bypass_record_privacy(&reader));
        // A block with no labels on either role takes it away.
        let mut blocked = UserPermission::allow("ProjectOwner");
        blocked.is_block_permission = true;
        assert!(!should_bypass_record_privacy(&member(vec![
            UserPermission::allow("ProjectAdmin"),
            blocked
        ])));
        // A role no label narrows reaches the whole project with labels too.
        let labelled = UserPermission::allow("ProjectAdmin").with_labels([LABEL]);
        assert!(should_bypass_record_privacy(&member(vec![labelled])));
        // A workflow's step, and a request across projects, see private records by their
        // owners alone.
        let mut workflow = admin.clone();
        workflow.user_type = UserType::Workflow;
        assert!(!should_bypass_record_privacy(&workflow));
        let mut across = admin.clone();
        across.is_multi_tenant_request = true;
        assert!(!should_bypass_record_privacy(&across));
        let mut no_project = admin.clone();
        no_project.tenant_id = None;
        assert!(!should_bypass_record_privacy(&no_project));
        // A project whose SSO the session has not met is weighed with its own set alone.
        let mut awaited = member(Vec::new());
        awaited.user_global_access_permission = Some(crate::props::UserGlobalAccessPermission {
            global_permissions: vec!["ProjectAdmin".to_string()],
            ..crate::props::UserGlobalAccessPermission::default()
        });
        assert!(should_bypass_record_privacy(&awaited));
        let access = awaited.user_tenant_access_permission.get_mut(PROJECT);
        access
            .ok_or("no access to the project")?
            .is_sso_sign_in_awaited = true;
        assert!(!should_bypass_record_privacy(&awaited));
        Ok(())
    }

    #[test]
    fn the_filters_are_nodes_raw_clauses() -> TestResult {
        let reader = member(vec![UserPermission::allow("ReadProjectIncident")]);
        let user = Uuid::parse_str(USER)?;
        let compile = |predicate: Option<ScopePredicate>| -> Result<(String, usize), Box<dyn std::error::Error>> {
            let mut binder = ParamBinder::new();
            let sql = predicate
                .ok_or("no privacy filter")?
                .compile("t0", &mut binder)?;
            Ok((sql, binder.into_params().len()))
        };

        let (itself, params) = compile(INCIDENT.self_filter(&reader))?;
        assert!(itself.starts_with("(t0.\"isPrivate\" IS NULL OR t0.\"isPrivate\" = FALSE OR EXISTS (SELECT 1 FROM \"IncidentOwnerUser\" pou1 WHERE pou1.\"incidentId\" = t0.\"_id\" AND pou1.\"projectId\" = t0.\"projectId\" AND pou1.\"deletedAt\" IS NULL AND pou1.\"userId\" = $1) OR EXISTS ("));
        assert!(
            itself.contains("INNER JOIN \"TeamMember\" ptm3 ON ptm3.\"teamId\" = pot2.\"teamId\"")
        );
        assert!(itself.contains("ptm3.\"hasAcceptedInvitation\" = TRUE"));
        assert_eq!(params, 1);

        let (part, _) = compile(ALERT.related_filter("alertId", &reader))?;
        assert!(part.starts_with("(EXISTS (SELECT 1 FROM \"Alert\" pr1 WHERE pr1.\"_id\" = t0.\"alertId\" AND pr1.\"deletedAt\" IS NULL AND (pr1.\"isPrivate\" IS NULL"));
        let (optional, _) = compile(ALERT.optional_related_filter("causeAlertId", &reader))?;
        assert!(optional.starts_with("(t0.\"causeAlertId\" IS NULL OR EXISTS ("));

        let (names, _) = compile(INCIDENT_EPISODE.names_filter("incidentEpisodeId", &reader))?;
        assert!(names.starts_with("(t0.\"incidentEpisodeId\" IS NULL OR NOT EXISTS (SELECT 1 FROM \"IncidentEpisode\" pr1 WHERE pr1.\"_id\" = t0.\"incidentEpisodeId\" AND pr1.\"isPrivate\" = TRUE AND NOT EXISTS (SELECT 1 FROM \"IncidentEpisodeOwnerUser\" pou2 WHERE pou2.\"incidentEpisodeId\" = pr1.\"_id\" AND"));
        assert!(names.contains(
            ") AND NOT EXISTS (SELECT 1 FROM \"IncidentEpisodeOwnerTeam\" pot3 INNER JOIN"
        ));

        // One who is no person reads no private record.
        let mut key = reader.clone();
        key.user_id = None;
        let (keyed, params) = compile(INCIDENT.self_filter(&key))?;
        assert_eq!(
            keyed,
            "(t0.\"isPrivate\" IS NULL OR t0.\"isPrivate\" = FALSE)"
        );
        assert_eq!(params, 0);
        let (keyed_names, _) = compile(ALERT.names_filter("alertId", &key))?;
        assert_eq!(keyed_names, "(t0.\"alertId\" IS NULL OR NOT EXISTS (SELECT 1 FROM \"Alert\" pr1 WHERE pr1.\"_id\" = t0.\"alertId\" AND pr1.\"isPrivate\" = TRUE))");

        // Those who see every private record are narrowed by none.
        let admin = member(vec![UserPermission::allow("ProjectAdmin")]);
        assert_eq!(INCIDENT.self_filter(&admin), None);
        assert_eq!(
            INCIDENT.self_filter(&reader),
            Some(ScopePredicate::PrivateRecord(
                PrivateRecordCondition::Readable {
                    kind: INCIDENT,
                    reach: RecordReach::Itself,
                    user_id: Some(user)
                }
            ))
        );
        Ok(())
    }

    #[test]
    fn a_service_narrows_reads_counts_and_the_writes_it_says() {
        let reader = member(vec![UserPermission::allow("ReadProjectIncident")]);
        for request in [
            ServiceRequest::Find,
            ServiceRequest::Count,
            ServiceRequest::Update,
            ServiceRequest::Delete,
        ] {
            assert_eq!(service_narrowing("Incident", &reader, request).len(), 1);
            assert_eq!(
                service_narrowing("IncidentAlert", &reader, request).len(),
                2
            );
        }
        assert!(
            service_narrowing("IncidentStateTimeline", &reader, ServiceRequest::Update).is_empty()
        );
        assert!(
            service_narrowing("IncidentStateTimeline", &reader, ServiceRequest::Delete).is_empty()
        );
        assert!(
            service_narrowing("IncidentPostmortemVersion", &reader, ServiceRequest::Update)
                .is_empty()
        );
        assert_eq!(
            service_narrowing("IncidentPostmortemVersion", &reader, ServiceRequest::Delete).len(),
            1
        );
        assert_eq!(
            service_narrowing("WorkspaceNotificationLog", &reader, ServiceRequest::Find).len(),
            4
        );
        assert_eq!(
            service_narrowing("DataAlert", &reader, ServiceRequest::Count).len(),
            2
        );
        assert_eq!(
            service_narrowing("AutoRemediationDecision", &reader, ServiceRequest::Delete).len(),
            2
        );
        assert!(service_narrowing("Monitor", &reader, ServiceRequest::Find).is_empty());
        // ignore_hooks runs no hook - but a service's own countBy.
        let mut unhooked = reader.clone();
        unhooked.ignore_hooks = true;
        assert!(service_narrowing("Incident", &unhooked, ServiceRequest::Find).is_empty());
        assert!(service_narrowing("Incident", &unhooked, ServiceRequest::Update).is_empty());
        assert!(service_narrowing("Incident", &unhooked, ServiceRequest::Delete).is_empty());
        assert_eq!(
            service_narrowing("Incident", &unhooked, ServiceRequest::Count).len(),
            1
        );
        let admin = member(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(service_narrowing("Incident", &admin, ServiceRequest::Find).is_empty());

        // TableView personal visibility narrows Find and Count for signed-in non-admin users,
        // even for hookless PgService readers like the audit log.
        assert_eq!(
            service_narrowing("TableView", &reader, ServiceRequest::Find).len(),
            1
        );
        assert_eq!(
            service_narrowing("TableView", &reader, ServiceRequest::Count).len(),
            1
        );
        assert!(service_narrowing("TableView", &reader, ServiceRequest::Update).is_empty());
        assert!(service_narrowing("TableView", &reader, ServiceRequest::Delete).is_empty());
        assert!(service_narrowing("TableView", &unhooked, ServiceRequest::Find).is_empty());
        assert_eq!(
            service_narrowing("TableView", &unhooked, ServiceRequest::Count).len(),
            1
        );
        assert!(
            service_narrowing("TableView", &InteractionProps::root(), ServiceRequest::Find)
                .is_empty()
        );
    }

    #[test]
    fn a_relation_to_a_private_record_shows_only_those_the_reader_sees() -> TestResult {
        let reader = member(vec![UserPermission::allow("ReadProjectIncident")]);
        // A record that names an incident without being a part of it.
        let issue = table("DataSecurityIssue")?;
        assert_eq!(
            relation_conditions(issue, "incident", &reader, true),
            vec![ScopePredicate::PrivateRecord(
                PrivateRecordCondition::Readable {
                    kind: INCIDENT,
                    reach: RecordReach::Names {
                        column: "_id".to_string()
                    },
                    user_id: Some(Uuid::parse_str(USER)?)
                }
            )]
        );
        // A part through the key it is a part by: its own read keeps it - unless the read runs
        // none of its hooks, at the top level.
        let note = table("IncidentInternalNote")?;
        assert!(relation_conditions(note, "incident", &reader, true).is_empty());
        let mut unhooked = reader.clone();
        unhooked.ignore_hooks = true;
        assert_eq!(
            relation_conditions(note, "incident", &unhooked, true).len(),
            1
        );
        assert!(relation_conditions(note, "incident", &unhooked, false).is_empty());
        // A relation to a part: held on each private record the part names.
        let comment = table("IncidentPostmortemComment")?;
        assert_eq!(
            relation_conditions(comment, "thread", &reader, false).len(),
            1
        );
        // An incident's episode, through the incident.
        let incident = table("Incident")?;
        assert_eq!(
            relation_conditions(incident, "incidentEpisode", &reader, true).len(),
            1
        );
        // A person's own page; a relation to no private record; no such relation.
        let page = table("UserOnCallLog")?;
        assert!(relation_conditions(page, "triggeredByIncident", &reader, true).is_empty());
        assert!(relation_conditions(note, "createdByUser", &reader, true).is_empty());
        assert!(relation_conditions(note, "nothing", &reader, true).is_empty());
        let admin = member(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(relation_conditions(issue, "incident", &admin, true).is_empty());
        Ok(())
    }

    #[test]
    fn a_write_reaches_what_its_teams_and_its_person_own() -> TestResult {
        let note = table("IncidentInternalNote")?;
        let team = Uuid::parse_str(TEAM)?;
        let other = Uuid::parse_str(OTHER_TEAM)?;
        let label = Uuid::parse_str(LABEL)?;
        let on = |permission: UserPermission, team: &str| {
            let mut row = permission;
            row.team_id = Some(team.to_string());
            row
        };
        let mut blocked = on(
            UserPermission::allow("EditIncidentInternalNote"),
            OTHER_TEAM,
        );
        blocked.is_block_permission = true;
        let editor = member(vec![
            on(UserPermission::allow("EditIncidentInternalNote"), TEAM),
            on(
                UserPermission::allow("EditIncidentInternalNote").with_labels([LABEL]),
                OTHER_TEAM,
            ),
            on(
                UserPermission::allow("EditIncidentInternalNote").with_labels([LABEL]),
                OTHER_TEAM,
            ),
            blocked,
            on(
                UserPermission::allow("ReadIncidentInternalNote"),
                OTHER_TEAM,
            ),
            UserPermission::allow("EditIncidentInternalNote"),
            on(
                UserPermission::allow("EditIncidentInternalNote"),
                "not-a-team",
            ),
        ]);
        let reach = write_reach(note, &editor, DatabaseRequestType::Update);
        assert_eq!(reach.user_id, Some(Uuid::parse_str(USER)?));
        assert_eq!(reach.team_ids, vec![team]);
        assert_eq!(reach.labelled_teams, vec![(other, vec![label])]);
        // A team with a row reaching every record reaches every record it owns.
        let everything = member(vec![
            on(
                UserPermission::allow("EditIncidentInternalNote").with_labels([LABEL]),
                TEAM,
            ),
            on(UserPermission::allow("EditIncidentInternalNote"), TEAM),
        ]);
        let reach = write_reach(note, &everything, DatabaseRequestType::Update);
        assert_eq!(reach.team_ids, vec![team]);
        assert!(reach.labelled_teams.is_empty());

        assert_eq!(
            write_reach(note, &editor, DatabaseRequestType::Delete),
            WriteReach {
                user_id: Some(Uuid::parse_str(USER)?),
                ..WriteReach::default()
            }
        );
        let narrowing = write_narrowing(note, &editor, DatabaseRequestType::Update);
        assert_eq!(narrowing.len(), 1);
        let mut binder = ParamBinder::new();
        let condition = narrowing.first().ok_or("no condition")?;
        let sql = condition.compile("t0", &mut binder)?;
        assert!(sql.starts_with("(t0.\"incidentId\" IS NULL OR EXISTS (SELECT 1 FROM \"Incident\" r1 WHERE r1.\"_id\" = t0.\"incidentId\" AND r1.\"deletedAt\" IS NULL AND (r1.\"isPrivate\" IS NULL OR r1.\"isPrivate\" = FALSE OR EXISTS (SELECT 1 FROM \"IncidentOwnerUser\" pou2 WHERE pou2.\"incidentId\" = r1.\"_id\""));
        assert!(sql.contains("pot3.\"teamId\" = ANY($2::uuid[])"));
        assert!(sql.contains("EXISTS (SELECT 1 FROM \"IncidentOwnerTeam\" plt4 INNER JOIN \"IncidentLabel\" pl5 ON pl5.\"incidentId\" = plt4.\"incidentId\" WHERE plt4.\"incidentId\" = r1.\"_id\" AND plt4.\"projectId\" = r1.\"projectId\" AND plt4.\"deletedAt\" IS NULL AND ((plt4.\"teamId\", pl5.\"labelId\") IN (SELECT * FROM unnest((SELECT $3::uuid[]), (SELECT $4::uuid[])))) IS TRUE)"));

        // The record itself lets no row through that names none; nothing for a create or a
        // read, nor for those the rule does not narrow.
        let incident = table("Incident")?;
        let on_incident = write_narrowing(incident, &editor, DatabaseRequestType::Update);
        assert!(matches!(
            on_incident.as_slice(),
            [ScopePredicate::PrivateRecord(
                PrivateRecordCondition::Reachable {
                    allows_no_record: false,
                    ..
                }
            )]
        ));
        assert!(write_narrowing(note, &editor, DatabaseRequestType::Create).is_empty());
        assert!(write_narrowing(note, &editor, DatabaseRequestType::Read).is_empty());
        let admin = member(vec![UserPermission::allow("ProjectAdmin")]);
        assert!(write_narrowing(note, &admin, DatabaseRequestType::Update).is_empty());
        assert!(
            write_narrowing(table("Monitor")?, &editor, DatabaseRequestType::Update).is_empty()
        );
        Ok(())
    }

    /// PostgreSQL plans every part of a condition, and its connection keeps the memory of that.
    #[test]
    fn a_thousand_teams_limited_to_labels_make_no_longer_condition_than_one() -> TestResult {
        let id = Uuid::from_u128;
        let reached = |labelled_teams: Vec<(Uuid, Vec<Uuid>)>| {
            let reach = WriteReach {
                labelled_teams,
                ..WriteReach::default()
            };
            let mut binder = ParamBinder::new();
            PrivateRecordCondition::Unreachable { kind: ALERT, reach }
                .compile("t0", &mut binder)
                .map(|sql| (sql, binder.into_params()))
        };
        let (one, _) = reached(vec![(id(1), vec![id(10)])])?;
        let many = (1..=1_000).map(|team| (id(team), vec![id(5_000), id(5_001)]));
        let (many, params) = reached(many.collect())?;
        assert_eq!(one, many);
        assert_eq!(params.len(), 2);

        // Each team with its own labels, and no other's.
        let (_, params) = reached(vec![(id(1), vec![id(10), id(11)]), (id(2), vec![id(12)])])?;
        assert_eq!(
            params,
            vec![
                SqlParam::UuidArray(vec![id(1), id(1), id(2)]),
                SqlParam::UuidArray(vec![id(10), id(11), id(12)]),
            ]
        );
        Ok(())
    }

    #[test]
    fn the_unreachable_records_are_the_private_ones_the_reach_does_not_own() -> TestResult {
        let nobody = PrivateRecordCondition::Unreachable {
            kind: ALERT,
            reach: WriteReach::default(),
        };
        let mut binder = ParamBinder::new();
        assert_eq!(
            nobody.compile("t0", &mut binder)?,
            "(EXISTS (SELECT 1 FROM \"Alert\" r1 WHERE r1.\"_id\" = t0.\"_id\" AND r1.\"deletedAt\" IS NULL AND r1.\"isPrivate\" = TRUE))"
        );
        let person = PrivateRecordCondition::Unreachable {
            kind: ALERT,
            reach: WriteReach {
                user_id: Some(Uuid::parse_str(USER)?),
                ..WriteReach::default()
            },
        };
        let mut binder = ParamBinder::new();
        let sql = person.compile("t0", &mut binder)?;
        assert!(sql.ends_with("r1.\"isPrivate\" = TRUE AND NOT (EXISTS (SELECT 1 FROM \"AlertOwnerUser\" pou2 WHERE pou2.\"alertId\" = r1.\"_id\" AND pou2.\"projectId\" = r1.\"projectId\" AND pou2.\"deletedAt\" IS NULL AND pou2.\"userId\" = $1))))"));
        let reachable = PrivateRecordCondition::Reachable {
            kind: ALERT,
            column: "_id".to_string(),
            allows_no_record: false,
            reach: WriteReach::default(),
        };
        let mut binder = ParamBinder::new();
        assert_eq!(
            reachable.compile("t0", &mut binder)?,
            "(EXISTS (SELECT 1 FROM \"Alert\" r1 WHERE r1.\"_id\" = t0.\"_id\" AND r1.\"deletedAt\" IS NULL AND (r1.\"isPrivate\" IS NULL OR r1.\"isPrivate\" = FALSE)))"
        );
        Ok(())
    }

    #[test]
    fn a_kind_names_the_table_of_its_records() -> TestResult {
        assert_eq!(INCIDENT.records()?.table_name, "Incident");
        let unknown = PrivateRecordKind {
            table: "Nothing",
            ..INCIDENT
        };
        assert_eq!(
            unknown.records().err(),
            Some(DbError::Database(
                "No table holds Nothing records.".to_string()
            ))
        );
        Ok(())
    }

    #[test]
    fn the_refusals_are_nodes_words() {
        assert_eq!(
            private_parent_write_reason("incident"),
            "The incident it belongs to is private, so it is changed only with the permissions of the teams that own that incident and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner."
        );
        assert!(narrows_writes("IncidentInternalNote", &member(Vec::new())));
        assert!(!narrows_writes("Monitor", &member(Vec::new())));
        assert!(!narrows_writes("Incident", &InteractionProps::root()));
        let master = InteractionProps {
            is_master_admin: true,
            ..InteractionProps::default()
        };
        assert!(!narrows_writes("Incident", &master));
    }
}
