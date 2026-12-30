//! What the roles people hold on an incident and on an incident episode share (Node's
//! `IncidentMemberService` and `IncidentEpisodeRoleMemberService`).
//!
//! A role changed in one write - handed to another person (Reassign, #10191), its person moved to
//! another role (#10274), or both at once - is held to one row, and refused when it names nobody,
//! no role, or what the record has already ([`check_role_change`]). Whoever holds the role now is
//! invited to the record's channels whose rules add the people given a role, and the channels'
//! topic is set again ([`invite_holder`], [`refresh_topic`]).
//!
//! A role is given and handed on only to a member of the project, somebody who has accepted their
//! invitation. A request for anybody else is refused, and what OneUptime gives by itself leaves
//! them out.
//!
//! A role that takes one person has one at a time on a record. Where OneUptime gives it by itself -
//! from the episode, for a page, by a rule, a monitor or a first answer - whoever has it keeps it
//! ([`IncidentRole::give`]); a request for a second person is told who that is
//! ([`check_role_given`], [`check_role_change`]). Those who share one already keep it, and it can
//! be handed on from each of them.

use super::role_feed_text::RoleCause;
use super::{
    columns, find_rows, id_of, in_the_background, is_project_member, is_set, object, project_of,
    read, refuse, table,
};
use crate::policy_runs::schedule_handoff::join_names;
use crate::record_locks::{LockName, LockTimes, RecordLock};
use ou_db_pg::relation_id::{is_present, read_into_id_column};
use ou_db_pg::workspace_messaging::{
    WorkspaceInviteReason, WorkspaceMessaging, WorkspaceMessagingRelay, WorkspaceRecord,
};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, InteractionProps, OnCreate, UpdateBy,
};
use ou_model_hooks::feed::{member_name, user_name_parts};
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

/// The names a role row's person and role are written under: the id column first.
const USER_KEYS: [&str; 2] = ["userId", "user"];
const ROLE_KEYS: [&str; 2] = ["incidentRoleId", "incidentRole"];

/// Where a change rides from `on_update_permitted` to `on_update_success` (Node's `roleChanges`,
/// keyed by the update). Only [`check_role_change`] writes it: it drops the request's own first.
const ROLE_CHANGE_KEY: &str = "__incidentRoleChange";

/// Held from the check of a role that is given until its row is written: two who are given one role
/// at the same moment would both find it free. The name is the one Node's policies take it under
/// (`ON_CALL_POLICY_INCIDENT_ROLE_LOCK_NAMESPACE`).
const ROLE_LOCK: &str = "OnCallPolicyIncidentRole";
const ROLE_LOCK_TIMES: LockTimes = LockTimes {
    lasts: Duration::from_secs(15),
    wait: Duration::from_secs(30),
};

/// Two ids are one id in any case.
pub(super) fn is_same_id(first: &str, second: &str) -> bool {
    !first.is_empty() && first.eq_ignore_ascii_case(second)
}

/// Invites `user_id`, who was given a role on `record`, to its channels whose rules add the people
/// given a role (`inviteUsersBasedOnRulesAndWorkspaceChannels`), in the background.
pub(super) async fn invite_holder(
    messaging: &WorkspaceMessagingRelay,
    record: WorkspaceRecord,
    user_id: &str,
) {
    let messaging = messaging.clone();
    let users = vec![user_id.to_string()];
    in_the_background(async move {
        messaging
            .invite_users(&record, &users, WorkspaceInviteReason::Roles)
            .await;
    })
    .await;
}

/// Sets the topic of `record`'s channels again (`WorkspaceChannelTopic.refreshInBackground`), in
/// the background: it names who leads the record.
pub(super) async fn refresh_topic(messaging: &WorkspaceMessagingRelay, record: WorkspaceRecord) {
    let messaging = messaging.clone();
    in_the_background(async move {
        messaging.refresh_channel_topic(&record).await;
    })
    .await;
}

/// The table of a record's role rows, and what a row given or changed is refused with.
#[derive(Debug)]
pub(super) struct RoleTable {
    /// The table.
    pub table: &'static str,
    /// The column naming the record.
    pub record_column: &'static str,
    /// The record a row can name in its place.
    pub record_relation: &'static str,
    /// What a refusal calls the record.
    pub record: &'static str,
    /// Whether a row says that its person was told of the role (`isMemberNotified`).
    pub tells_holder: bool,
    /// A role given to somebody who holds it already.
    pub already_given: &'static str,
    /// A role given or handed on to somebody who is not a member of the project.
    pub not_a_member: &'static str,
    /// A Reassign that names nobody.
    pub holder_required: &'static str,
    /// A Reassign of more than one row.
    pub reassign_one_at_a_time: &'static str,
    /// A Reassign to somebody who holds the role already.
    pub already_holds: &'static str,
    /// A move to no role.
    pub role_required: &'static str,
    /// A move of more than one row.
    pub move_one_at_a_time: &'static str,
    /// A move to a role the person holds already.
    pub already_holds_target: &'static str,
}

/// Who holds the role `role_id` on the record `record_id` of `roles`, whoever has it longest first.
pub(super) async fn holders_of(
    ctx: HookContext<'_>,
    roles: &RoleTable,
    record_id: &str,
    role_id: &str,
) -> Result<Vec<String>, DbError> {
    let on_record = object([
        (roles.record_column, json!(record_id)),
        ("incidentRoleId", json!(role_id)),
    ]);
    let oldest_first = Some(("createdAt", "ASC"));
    let rows = read(ctx, roles.table, on_record, &["userId"], oldest_first).await?;
    let holders = rows.iter().map(|row| id_of(row, "userId"));
    Ok(holders.filter(|user_id| !user_id.is_empty()).collect())
}

/// Whether `user_id` is among `holders`.
pub(super) fn is_among(holders: &[String], user_id: &str) -> bool {
    holders.iter().any(|holder| is_same_id(holder, user_id))
}

/// A role people are given on an incident or an episode.
#[derive(Debug)]
pub(super) struct IncidentRole {
    id: String,
    name: String,
    takes_one_person: bool,
}

impl IncidentRole {
    /// The project's role `role_id`; none when it is gone.
    pub(super) async fn read(
        ctx: HookContext<'_>,
        project_id: &str,
        role_id: &str,
    ) -> Result<Option<Self>, DbError> {
        let query = object([("_id", json!(role_id)), ("projectId", json!(project_id))]);
        let select = columns(&["name", "isPrimaryRole", "canAssignMultipleUsers"]);
        let found = find_rows(ctx, "IncidentRole", query, select, None, 1).await?;
        Ok(found.first().map(|role| Self {
            id: role_id.to_string(),
            name: role
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            // The Incident Commander is one person, whatever the role says.
            takes_one_person: is_set(role, "isPrimaryRole")
                || !is_set(role, "canAssignMultipleUsers"),
        }))
    }

    /// Whether `user_id` can be given it where `holders` have it: nobody holds a role twice, and
    /// one that takes one person is free once nobody has it.
    pub(super) fn is_free_for(&self, user_id: &str, holders: &[String]) -> bool {
        if self.takes_one_person {
            holders.is_empty()
        } else {
            !is_among(holders, user_id)
        }
    }

    /// Gives it to `user_id` on a record of `roles`, named by its project and its id, as OneUptime
    /// does by itself: to a member of the project, where it is free for them. Answers whether it
    /// was given.
    pub(super) async fn give(
        &self,
        ctx: HookContext<'_>,
        roles: &RoleTable,
        (project_id, record_id): (&str, &str),
        user_id: &str,
        props: InteractionProps,
        cause: Option<&RoleCause>,
    ) -> Result<bool, DbError> {
        let holders = holders_of(ctx, roles, record_id, &self.id).await?;
        if !self.is_free_for(user_id, &holders) {
            return Ok(false);
        }
        let mut member = object([
            ("projectId", json!(project_id)),
            (roles.record_column, json!(record_id)),
            ("userId", json!(user_id)),
            ("incidentRoleId", json!(self.id)),
        ]);
        // Whom a policy paged was told of the incident by the page.
        if roles.tells_holder && matches!(cause, Some(RoleCause::OnCallPolicy { .. })) {
            member.insert("isMemberNotified".to_string(), json!(true));
        }
        let mut create_by = CreateBy::new(member, props);
        if let Some(cause) = cause {
            create_by.misc_data_props = cause.to_misc();
        }
        let given = ctx.service.create_with(table(roles.table)?, create_by);
        let Err(error) = given.await else {
            return Ok(true);
        };
        if error.is_refusal() {
            // They have not joined the project yet, or have left it.
            if !is_project_member(ctx, project_id, user_id).await? {
                return Ok(false);
            }
            // Somebody was given it a moment before.
            let holders = holders_of(ctx, roles, record_id, &self.id).await?;
            if !self.is_free_for(user_id, &holders) {
                return Ok(false);
            }
        }
        Err(error)
    }

    /// What a request for somebody else than `holders` is told, who have it on a record of `roles`.
    async fn taken_message(
        &self,
        ctx: HookContext<'_>,
        roles: &RoleTable,
        holders: &[String],
    ) -> Result<String, DbError> {
        let mut names = Vec::with_capacity(holders.len());
        for holder in holders {
            if let Some((name, email)) = user_name_parts(ctx.service, holder).await? {
                names.push(member_name(name.as_deref(), email.as_deref()));
            }
        }
        let names = Some(join_names(&names)).filter(|names| !names.is_empty());
        Ok(format!(
            "{} takes one person, and is held by {} on this {}. To give it to someone else, reassign it instead of adding a second person.",
            self.name,
            names.as_deref().unwrap_or("someone"),
            roles.record
        ))
    }
}

/// Refuses the role `on_create` gives on a record of `roles` to somebody who is no member of the
/// project, or holds it there already, and to a second person where it takes one. Who holds it
/// stays the same until the row is written: the role is given there by nobody else before
/// [`role_is_written`], or before the create failed.
pub(super) async fn check_role_given(
    ctx: HookContext<'_>,
    roles: &RoleTable,
    on_create: &mut OnCreate,
) -> Result<(), DbError> {
    let CreateBy { data, props, .. } = &mut on_create.create_by;
    let project_id = project_of(data, props.tenant_id.as_deref());
    let record_keys = [roles.record_column, roles.record_relation];
    let record_id = read_into_id_column(data, &record_keys, roles.record)?;
    let user_id = read_into_id_column(data, &USER_KEYS, "User")?;
    let role_id = read_into_id_column(data, &ROLE_KEYS, "Incident Role")?;
    let (Some(project_id), Some(record_id), Some(user_id), Some(role_id)) =
        (project_id, record_id, user_id, role_id)
    else {
        // A row that lacks one of them is refused as it is written.
        return Ok(());
    };
    if !is_project_member(ctx, &project_id, &user_id).await? {
        return refuse(roles.not_a_member);
    }
    let name = LockName::new(ROLE_LOCK, format!("{record_id}-{role_id}").to_lowercase());
    let lock = RecordLock::take(name, ROLE_LOCK_TIMES).outside().await;
    on_create.carry_forward = CarryForward::new(lock);

    let holders = holders_of(ctx, roles, &record_id, &role_id).await?;
    if is_among(&holders, &user_id) {
        return refuse(roles.already_given);
    }
    refuse_second_person(ctx, roles, &project_id, &role_id, &holders).await
}

/// The role `on_create` gave is written: whoever waited to give it on the record goes on.
pub(super) async fn role_is_written(on_create: &mut OnCreate) {
    if let Some(lock) = on_create.carry_forward.take::<RecordLock>() {
        lock.release().await;
    }
}

/// Refuses somebody else than `holders` the role they have on a record of `roles`, where it takes
/// one person.
async fn refuse_second_person(
    ctx: HookContext<'_>,
    roles: &RoleTable,
    project_id: &str,
    role_id: &str,
    holders: &[String],
) -> Result<(), DbError> {
    if holders.is_empty() {
        return Ok(());
    }
    match IncidentRole::read(ctx, project_id, role_id).await? {
        Some(role) if role.takes_one_person => {
            refuse(role.taken_message(ctx, roles, holders).await?)
        }
        _ => Ok(()),
    }
}

/// A role row changed in one write (Node's `RoleChange` and `EpisodeRoleChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoleChange {
    /// The row.
    pub member_id: String,
    /// The incident or episode.
    pub record_id: String,
    /// Its project.
    pub project_id: String,
    /// Who held the role.
    pub from_user_id: String,
    /// Who holds it now.
    pub to_user_id: String,
    /// The role the row gave.
    pub from_role_id: String,
    /// The role it gives now.
    pub to_role_id: String,
}

impl RoleChange {
    /// Whether the role goes to another person.
    pub(super) fn is_handed_on(&self) -> bool {
        !is_same_id(&self.from_user_id, &self.to_user_id)
    }

    /// Whether the person goes to another role.
    pub(super) fn is_moved(&self) -> bool {
        !is_same_id(&self.from_role_id, &self.to_role_id)
    }

    fn to_value(&self) -> Value {
        json!({
            "memberId": self.member_id,
            "recordId": self.record_id,
            "projectId": self.project_id,
            "fromUserId": self.from_user_id,
            "toUserId": self.to_user_id,
            "fromRoleId": self.from_role_id,
            "toRoleId": self.to_role_id,
        })
    }

    fn from_value(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            member_id: text("memberId")?,
            record_id: text("recordId")?,
            project_id: text("projectId")?,
            from_user_id: text("fromUserId")?,
            to_user_id: text("toUserId")?,
            from_role_id: text("fromRoleId")?,
            to_role_id: text("toRoleId")?,
        })
    }

    /// Takes the change `update_by` carries, when the write made it: its row is among
    /// `updated_ids`.
    pub(super) fn take_written(update_by: &mut UpdateBy, updated_ids: &[Uuid]) -> Option<Self> {
        let change = Self::from_value(&update_by.misc_data_props.remove(ROLE_CHANGE_KEY)?)?;
        updated_ids
            .iter()
            .any(|id| is_same_id(&id.to_string(), &change.member_id))
            .then_some(change)
    }
}

/// The change `update_by` makes of one of `roles`' rows, checked and carried to its
/// `on_update_success` ([`RoleChange::take_written`]); none when it changes neither the person
/// nor the role.
pub(super) async fn check_role_change(
    ctx: HookContext<'_>,
    roles: &RoleTable,
    update_by: &mut UpdateBy,
) -> Result<Option<RoleChange>, DbError> {
    // What the write changes is read here, from the row, never taken from the request's misc
    // data: the API drops a request's key, and this drops one any other caller sets.
    update_by.misc_data_props.remove(ROLE_CHANGE_KEY);
    let names_person = is_present(&update_by.data, &USER_KEYS);
    let names_role = is_present(&update_by.data, &ROLE_KEYS);
    if !names_person && !names_role {
        return Ok(None);
    }
    let to_user = if names_person {
        match read_into_id_column(&mut update_by.data, &USER_KEYS, "User")? {
            Some(user) => Some(user),
            None => return refuse(roles.holder_required),
        }
    } else {
        None
    };
    let to_role = if names_role {
        match read_into_id_column(&mut update_by.data, &ROLE_KEYS, "Incident Role")? {
            Some(role) => Some(role),
            None => return refuse(roles.role_required),
        }
    } else {
        None
    };
    let select = columns(&[
        "_id",
        "projectId",
        roles.record_column,
        "userId",
        "incidentRoleId",
    ]);
    let written = ctx
        .service
        .find_one_row_and_hold_update_to_it(ctx.table, update_by, &select)
        .await?;
    if written.writes_more {
        return refuse(if names_person {
            roles.reassign_one_at_a_time
        } else {
            roles.move_one_at_a_time
        });
    }
    let Some(row) = written.row else {
        return Ok(None);
    };
    let from_user_id = id_of(&row, "userId");
    let from_role_id = id_of(&row, "incidentRoleId");
    let change = RoleChange {
        member_id: id_of(&row, "_id"),
        record_id: id_of(&row, roles.record_column),
        project_id: id_of(&row, "projectId"),
        to_user_id: to_user.unwrap_or_else(|| from_user_id.clone()),
        to_role_id: to_role.unwrap_or_else(|| from_role_id.clone()),
        from_user_id,
        from_role_id,
    };
    let is_whole = [
        &change.member_id,
        &change.record_id,
        &change.project_id,
        &change.from_user_id,
        &change.from_role_id,
    ]
    .iter()
    .all(|id| !id.is_empty());
    // The same person in the same role: nothing changes.
    if !is_whole || (!change.is_handed_on() && !change.is_moved()) {
        return Ok(None);
    }
    if change.is_handed_on()
        && !is_project_member(ctx, &change.project_id, &change.to_user_id).await?
    {
        return refuse(roles.not_a_member);
    }
    let holders = holders_of(ctx, roles, &change.record_id, &change.to_role_id).await?;
    if is_among(&holders, &change.to_user_id) {
        return refuse(if change.is_handed_on() {
            roles.already_holds
        } else {
            roles.already_holds_target
        });
    }
    // A role handed on has as many people as before. One that somebody is moved to gets one more.
    if change.is_moved() {
        let (project_id, role_id) = (&change.project_id, &change.to_role_id);
        refuse_second_person(ctx, roles, project_id, role_id, &holders).await?;
    }
    update_by
        .misc_data_props
        .insert(ROLE_CHANGE_KEY.to_string(), change.to_value());
    Ok(Some(change))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(to_user: &str, to_role: &str) -> RoleChange {
        RoleChange {
            member_id: "a0000000-0000-4000-8000-00000000000a".to_string(),
            record_id: "record".to_string(),
            project_id: "project".to_string(),
            from_user_id: "ada".to_string(),
            to_user_id: to_user.to_string(),
            from_role_id: "responder".to_string(),
            to_role_id: to_role.to_string(),
        }
    }

    #[test]
    fn a_change_hands_the_role_on_moves_its_person_or_both() {
        for (to_user, to_role, handed_on, moved) in [
            ("bo", "responder", true, false),
            ("ADA", "commander", false, true),
            ("bo", "commander", true, true),
            ("Ada", "Responder", false, false),
        ] {
            let change = change(to_user, to_role);
            assert_eq!(
                (change.is_handed_on(), change.is_moved()),
                (handed_on, moved),
                "{to_user} {to_role}"
            );
        }
    }

    #[test]
    fn a_change_is_taken_once_and_only_when_it_was_written() -> Result<(), uuid::Error> {
        let change = change("bo", "responder");
        let row = Uuid::parse_str(&change.member_id)?;
        let mut update_by = UpdateBy::new(
            serde_json::Map::new(),
            serde_json::Map::new(),
            ou_db_pg::InteractionProps::root(),
        );
        update_by
            .misc_data_props
            .insert(ROLE_CHANGE_KEY.to_string(), change.to_value());
        assert_eq!(
            RoleChange::take_written(&mut update_by, &[row]),
            Some(change.clone())
        );
        assert_eq!(RoleChange::take_written(&mut update_by, &[row]), None);
        update_by
            .misc_data_props
            .insert(ROLE_CHANGE_KEY.to_string(), change.to_value());
        assert_eq!(RoleChange::take_written(&mut update_by, &[]), None);
        Ok(())
    }
}
