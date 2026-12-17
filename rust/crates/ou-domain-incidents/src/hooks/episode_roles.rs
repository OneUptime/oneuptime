//! The roles people hold on an incident episode (Node's `IncidentEpisodeRoleMemberService`,
//! #14522): a role given on the episode is given on each of its incidents, one taken off is taken
//! off them, and one handed to another person (Reassign, #10191) or moved to another role (#10274)
//! in one write is changed in them the same way - each as whoever did it on the episode, so each
//! incident's feed names them (`FeedFollowOnWriteProps`). A Reassign or a move is held to one row,
//! to a person and role the episode does not have yet. Whoever holds the role now is invited to
//! the episode's channels whose rules add the people given a role, and the channels' topic is set
//! again: Node's named the episode's Incident Commander, which the engine's does not yet (#14853).
//! The roles a grouping rule gives on the episode it opens are given the same way
//! ([`give_grouping_rule_roles`]).
//!
//! What a change does in the incidents never fails the change: an incident it cannot change is
//! logged, and the others are changed. The invitation and the topic go on in the background, as
//! Node did not wait for them.

use super::{columns, find_rows, id_of, is_project_member, object, read, refuse, table};
use async_trait::async_trait;
use ou_db_pg::relation_id::{is_present, read as read_id, read_into_id_column};
use ou_db_pg::workspace_messaging::{
    WorkspaceEventType, WorkspaceInviteReason, WorkspaceMessaging, WorkspaceMessagingRelay,
    WorkspaceRecord,
};
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A Reassign that names nobody (`EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE`).
pub const EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE: &str =
    "An episode role is always held by someone. To take this person off the role, remove them from it instead.";
/// A Reassign of more than one row (`REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE`).
pub const REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE: &str =
    "Reassign one episode role at a time.";
/// A Reassign to someone who holds the role already (`ALREADY_HOLDS_EPISODE_ROLE_MESSAGE`).
pub const ALREADY_HOLDS_EPISODE_ROLE_MESSAGE: &str =
    "This person already holds this role on this episode. Choose someone else to hand it to.";
/// A move to no role (`EPISODE_ROLE_REQUIRED_MESSAGE`).
pub const EPISODE_ROLE_REQUIRED_MESSAGE: &str =
    "A person on an episode always holds a role. To take them off this one, remove them from it instead.";
/// A move of more than one row (`MOVE_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE`).
pub const MOVE_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE: &str =
    "Move one person to another episode role at a time.";
/// A move to a role the person holds already (`ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE`).
pub const ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE: &str =
    "This person already holds that role on this episode. To take them off the role they hold now, remove them from it instead.";

/// The names a role row's person and role are written under: the id column first.
const USER_KEYS: [&str; 2] = ["userId", "user"];
const ROLE_KEYS: [&str; 2] = ["incidentRoleId", "incidentRole"];

/// Where a Reassign's or a move's change rides from `on_update_permitted` to
/// `on_update_success` (Node's `roleChanges`, keyed by the update). Only `on_update_permitted`
/// writes it: it drops the request's own first.
const ROLE_CHANGE_KEY: &str = "__incidentEpisodeRoleChange";

/// Where the reason OneUptime gave a role by itself rides (`INCIDENT_ROLE_CAUSE_KEY`).
const INCIDENT_ROLE_CAUSE_KEY: &str = "incidentRoleAssignmentCause";

/// Registers the hooks of `IncidentEpisodeRoleMember`.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    workspace_messaging: &WorkspaceMessagingRelay,
) -> Result<(), HookRegistryError> {
    registry.register(
        "IncidentEpisodeRoleMember",
        Arc::new(EpisodeRoleHooks {
            workspace_messaging: workspace_messaging.clone(),
        }),
    )
}

/// The hooks of `IncidentEpisodeRoleMember`.
#[derive(Debug)]
struct EpisodeRoleHooks {
    workspace_messaging: WorkspaceMessagingRelay,
}

/// The role rows a delete removes, read before it.
#[derive(Debug)]
struct RolesToRemove {
    rows: Vec<PgRow>,
}

/// A role row changed in one write (`EpisodeRoleChange`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct EpisodeRoleChange {
    member_id: String,
    episode_id: String,
    project_id: String,
    from_user_id: String,
    to_user_id: String,
    from_role_id: String,
    to_role_id: String,
}

impl EpisodeRoleChange {
    fn to_value(&self) -> Value {
        json!({
            "memberId": self.member_id,
            "episodeId": self.episode_id,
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
            episode_id: text("episodeId")?,
            project_id: text("projectId")?,
            from_user_id: text("fromUserId")?,
            to_user_id: text("toUserId")?,
            from_role_id: text("fromRoleId")?,
            to_role_id: text("toRoleId")?,
        })
    }
}

/// Two ids are one id in any case.
fn is_same_id(first: &str, second: &str) -> bool {
    !first.is_empty() && first.eq_ignore_ascii_case(second)
}

/// `FeedFollowOnWriteProps.get`: OneUptime's own write, following a change made by `props` -
/// naming `user_id` (who the change's row says made it) or the props' person, else the API key
/// or the workflow that made it.
fn follow_on_props(props: &InteractionProps, user_id: Option<&str>) -> InteractionProps {
    let mut follow_on = InteractionProps::root();
    let user_id = user_id
        .filter(|user_id| !user_id.is_empty())
        .map(str::to_string)
        .or_else(|| props.user_id.clone().filter(|user_id| !user_id.is_empty()));
    if let Some(user_id) = user_id {
        follow_on.user_id = Some(user_id);
        return follow_on;
    }
    if props.api_key_id.as_deref().is_some_and(|id| !id.is_empty()) {
        follow_on.api_key_id.clone_from(&props.api_key_id);
        follow_on.api_key_name.clone_from(&props.api_key_name);
        return follow_on;
    }
    let workflow_name = props
        .workflow_name
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    if !workflow_name.is_empty() {
        follow_on.workflow_id.clone_from(&props.workflow_id);
        follow_on.workflow_name = Some(workflow_name.to_string());
    }
    follow_on
}

/// `IncidentRoleFeedText.readCause`: why OneUptime gave the role by itself, from a create's
/// `miscDataProps` - for OneUptime's own write only.
fn read_cause(misc: &Map<String, Value>, props: &InteractionProps) -> Option<Map<String, Value>> {
    if !props.is_root {
        return None;
    }
    let cause = misc.get(INCIDENT_ROLE_CAUSE_KEY)?.as_object()?;
    let named = |key: &str| {
        cause
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|name| !name.trim().is_empty())
    };
    let valid = match cause.get("kind").and_then(Value::as_str) {
        Some("stateChange") => named("stateName"),
        Some("monitor") => named("monitorName"),
        Some("onCallPolicy") => named("policyName"),
        _ => false,
    };
    valid.then(|| cause.clone())
}

/// Runs `work` in the background where a Tokio runtime runs the write, else before it answers.
async fn in_the_background(work: impl std::future::Future<Output = ()> + Send + 'static) {
    match tokio::runtime::Handle::try_current() {
        Ok(runtime) => {
            runtime.spawn(work);
        }
        Err(_) => work.await,
    }
}

/// The incidents of the episode (`IncidentEpisodeMember`), read as OneUptime.
async fn incidents_of_episode(
    ctx: HookContext<'_>,
    episode_id: &str,
    project_id: &str,
) -> Result<Vec<String>, DbError> {
    let rows = read(
        ctx,
        "IncidentEpisodeMember",
        object([
            ("incidentEpisodeId", json!(episode_id)),
            ("projectId", json!(project_id)),
        ]),
        &["incidentId"],
        None,
    )
    .await?;
    Ok(rows
        .iter()
        .map(|row| id_of(row, "incidentId"))
        .filter(|id| !id.is_empty())
        .collect())
}

/// The incident's role row of `user_id` in `role_id`, if any.
async fn held_by(
    ctx: HookContext<'_>,
    incident_id: &str,
    user_id: &str,
    role_id: &str,
    project_id: &str,
) -> Result<Option<String>, DbError> {
    let rows = find_rows(
        ctx,
        "IncidentMember",
        object([
            ("incidentId", json!(incident_id)),
            ("userId", json!(user_id)),
            ("incidentRoleId", json!(role_id)),
            ("projectId", json!(project_id)),
        ]),
        columns(&["_id"]),
        None,
        1,
    )
    .await?;
    Ok(rows
        .first()
        .map(|row| id_of(row, "_id"))
        .filter(|id| !id.is_empty()))
}

impl EpisodeRoleHooks {
    /// The episode, as its channels know it.
    fn episode(project_id: &str, episode_id: &str) -> WorkspaceRecord {
        WorkspaceRecord::new(project_id, WorkspaceEventType::IncidentEpisode, episode_id)
    }

    /// `inviteToEpisodeChannels`: `user_id` into the episode's channels whose rules add the
    /// people given a role, in the background.
    async fn invite(&self, project_id: &str, episode_id: &str, user_id: &str) {
        let messaging = self.workspace_messaging.clone();
        let record = Self::episode(project_id, episode_id);
        let users = vec![user_id.to_string()];
        in_the_background(async move {
            messaging
                .invite_users(&record, &users, WorkspaceInviteReason::Roles)
                .await;
        })
        .await;
    }

    /// `refreshChannelTopic`: the topic of the episode's channels set again, in the background.
    async fn refresh_topic(&self, project_id: &str, episode_id: &str) {
        let messaging = self.workspace_messaging.clone();
        let record = Self::episode(project_id, episode_id);
        in_the_background(async move {
            messaging.refresh_channel_topic(&record).await;
        })
        .await;
    }
}

/// `propagateRoleToIncidentsInEpisode`: the role given on the episode, given on each of its
/// incidents where the person does not hold it yet, as `props`. A role an on-call policy gave
/// was told by its page, so its incidents tell nothing more. What fails is logged.
async fn propagate_role(
    ctx: HookContext<'_>,
    episode_id: &str,
    user_id: &str,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
    cause: Option<&Map<String, Value>>,
) {
    let outcome: Result<(), DbError> = async {
        for incident_id in incidents_of_episode(ctx, episode_id, project_id).await? {
            if held_by(ctx, &incident_id, user_id, role_id, project_id)
                .await?
                .is_some()
            {
                continue;
            }
            let mut member = object([
                ("incidentId", json!(incident_id)),
                ("userId", json!(user_id)),
                ("incidentRoleId", json!(role_id)),
                ("projectId", json!(project_id)),
            ]);
            if cause
                .and_then(|cause| cause.get("kind"))
                .and_then(Value::as_str)
                == Some("onCallPolicy")
            {
                member.insert("isMemberNotified".to_string(), json!(true));
            }
            let mut create_by = CreateBy::new(member, props.clone());
            if let Some(cause) = cause {
                create_by.misc_data_props.insert(
                    INCIDENT_ROLE_CAUSE_KEY.to_string(),
                    Value::Object(cause.clone()),
                );
            }
            ctx.service
                .create_with(table("IncidentMember")?, create_by)
                .await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        tracing::error!("Failed to propagate role to incidents in episode: {error}");
    }
}

/// The people `assignments` (a grouping rule's `episodeMemberRoleAssignments`) names, each with
/// the role they are given (`GroupingRuleEpisodeAdditions.memberRolesOf`): an assignment that
/// names no person or no role is left out.
fn member_roles_of(assignments: Option<&Value>) -> Vec<(String, String)> {
    let id = |assignment: &Value, key: &str| {
        assignment
            .get(key)
            .and_then(read_id)
            .filter(|id| !id.is_empty())
    };
    assignments
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|assignment| {
            Some((id(assignment, "userId")?, id(assignment, "incidentRoleId")?))
        })
        .collect()
}

/// Gives the episode `episode_id` the roles the grouping rule that opened it names
/// (`GroupingRuleEpisodeAdditions.applyToIncidentEpisode`): each as OneUptime, through the
/// service, so that its incidents are given them too and the person is invited to its channels. A
/// person who has left the project is given none, nor a role they hold on the episode already.
/// What fails is logged, and the other roles are given.
pub(super) async fn give_grouping_rule_roles(
    ctx: HookContext<'_>,
    project_id: &str,
    episode_id: &str,
    rule_id: &str,
) {
    let rule = find_rows(
        ctx,
        "IncidentGroupingRule",
        object([("_id", json!(rule_id)), ("projectId", json!(project_id))]),
        columns(&["episodeMemberRoleAssignments"]),
        None,
        1,
    )
    .await;
    let rule = match rule {
        Ok(rows) => rows.into_iter().next(),
        Err(error) => {
            tracing::error!(
                episode_id,
                rule_id,
                "Error reading the roles a grouping rule gives its episode: {error}"
            );
            return;
        }
    };
    let assignments = rule
        .as_ref()
        .and_then(|rule| rule.get("episodeMemberRoleAssignments"));
    for (user_id, role_id) in member_roles_of(assignments) {
        if let Err(error) =
            give_grouping_rule_role(ctx, project_id, episode_id, &user_id, &role_id).await
        {
            tracing::error!(
                episode_id,
                rule_id,
                user_id,
                role_id,
                "Error adding member role assignment to episode: {error}"
            );
        }
    }
}

/// One of a grouping rule's roles (`addMemberRole`).
async fn give_grouping_rule_role(
    ctx: HookContext<'_>,
    project_id: &str,
    episode_id: &str,
    user_id: &str,
    role_id: &str,
) -> Result<(), DbError> {
    // The rule can name a person who has since left the project.
    if !is_project_member(ctx, project_id, user_id).await? {
        return Ok(());
    }
    let given = find_rows(
        ctx,
        "IncidentEpisodeRoleMember",
        object([
            ("incidentEpisodeId", json!(episode_id)),
            ("userId", json!(user_id)),
            ("incidentRoleId", json!(role_id)),
        ]),
        columns(&["_id"]),
        None,
        1,
    )
    .await?;
    if !given.is_empty() {
        return Ok(());
    }
    let role = object([
        ("projectId", json!(project_id)),
        ("incidentEpisodeId", json!(episode_id)),
        ("userId", json!(user_id)),
        ("incidentRoleId", json!(role_id)),
    ]);
    ctx.service
        .create(
            table("IncidentEpisodeRoleMember")?,
            role,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(())
}

/// `removeRoleFromIncidentsInEpisode`: the role taken off the episode, taken off each of its
/// incidents, as `props`. What fails is logged.
async fn remove_role(
    ctx: HookContext<'_>,
    episode_id: &str,
    user_id: &str,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
) {
    let outcome: Result<(), DbError> = async {
        for incident_id in incidents_of_episode(ctx, episode_id, project_id).await? {
            let query = object([
                ("incidentId", json!(incident_id)),
                ("userId", json!(user_id)),
                ("incidentRoleId", json!(role_id)),
                ("projectId", json!(project_id)),
            ]);
            let mut delete_by = DeleteBy::new(query, props.clone());
            delete_by.limit = 1;
            ctx.service
                .delete_by(table("IncidentMember")?, delete_by)
                .await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        tracing::error!("Failed to remove role from incidents in episode: {error}");
    }
}

/// `changeRoleInIncident`: the episode's change in one of its incidents - the row of the
/// person in the role the episode gave them now names the person and role the episode's row
/// names; where that is held already the other row only goes; where nobody held it from the
/// episode it is given.
async fn change_role_in_incident(
    ctx: HookContext<'_>,
    incident_id: &str,
    change: &EpisodeRoleChange,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let from = held_by(
        ctx,
        incident_id,
        &change.from_user_id,
        &change.from_role_id,
        &change.project_id,
    )
    .await?;
    let to = held_by(
        ctx,
        incident_id,
        &change.to_user_id,
        &change.to_role_id,
        &change.project_id,
    )
    .await?;
    let members = table("IncidentMember")?;
    match (from, to) {
        (Some(from), None) => {
            let mut data = Map::new();
            if !is_same_id(&change.from_user_id, &change.to_user_id) {
                data.insert("userId".to_string(), json!(change.to_user_id));
            }
            if !is_same_id(&change.from_role_id, &change.to_role_id) {
                data.insert("incidentRoleId".to_string(), json!(change.to_role_id));
            }
            let row = object([("_id", json!(from))]);
            ctx.service.update_one_by(members, row, data, props).await?;
        }
        (Some(from), Some(_)) => {
            let id =
                Uuid::parse_str(&from).map_err(|error| DbError::Database(error.to_string()))?;
            ctx.service
                .delete_one_by_id(members, id, false, props)
                .await?;
        }
        (None, Some(_)) => {}
        (None, None) => {
            let member = object([
                ("incidentId", json!(incident_id)),
                ("userId", json!(change.to_user_id)),
                ("incidentRoleId", json!(change.to_role_id)),
                ("projectId", json!(change.project_id)),
            ]);
            ctx.service
                .create(members, member, props, Vec::new())
                .await?;
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for EpisodeRoleHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let episode_id = id_of(&created, "incidentEpisodeId");
        let project_id = id_of(&created, "projectId");
        let user_id = id_of(&created, "userId");
        let role_id = id_of(&created, "incidentRoleId");
        if episode_id.is_empty()
            || project_id.is_empty()
            || user_id.is_empty()
            || role_id.is_empty()
        {
            return Ok(created);
        }
        let creator = id_of(&created, "createdByUserId");
        let props = follow_on_props(&on_create.create_by.props, Some(&creator));
        let cause = read_cause(
            &on_create.create_by.misc_data_props,
            &on_create.create_by.props,
        );
        propagate_role(
            ctx,
            &episode_id,
            &user_id,
            &role_id,
            &project_id,
            &props,
            cause.as_ref(),
        )
        .await;
        self.invite(&project_id, &episode_id, &user_id).await;
        self.refresh_topic(&project_id, &episode_id).await;
        Ok(created)
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        // What the write changes is read here, from the row, never taken from the request's misc
        // data, which the API hands over as it came.
        update_by.misc_data_props.remove(ROLE_CHANGE_KEY);
        let names_person = is_present(&update_by.data, &USER_KEYS);
        let names_role = is_present(&update_by.data, &ROLE_KEYS);
        if !names_person && !names_role {
            return Ok(());
        }
        let to_user = if names_person {
            match read_into_id_column(&mut update_by.data, &USER_KEYS, "User")? {
                Some(user) => Some(user),
                None => return refuse(EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE),
            }
        } else {
            None
        };
        let to_role = if names_role {
            match read_into_id_column(&mut update_by.data, &ROLE_KEYS, "Incident Role")? {
                Some(role) => Some(role),
                None => return refuse(EPISODE_ROLE_REQUIRED_MESSAGE),
            }
        } else {
            None
        };
        let select = columns(&[
            "_id",
            "projectId",
            "incidentEpisodeId",
            "userId",
            "incidentRoleId",
        ]);
        let written = ctx
            .service
            .find_one_row_and_hold_update_to_it(ctx.table, update_by, &select)
            .await?;
        if written.writes_more {
            return refuse(if names_person {
                REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE
            } else {
                MOVE_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE
            });
        }
        let Some(row) = written.row else {
            return Ok(());
        };
        let from_user_id = id_of(&row, "userId");
        let from_role_id = id_of(&row, "incidentRoleId");
        let change = EpisodeRoleChange {
            member_id: id_of(&row, "_id"),
            episode_id: id_of(&row, "incidentEpisodeId"),
            project_id: id_of(&row, "projectId"),
            to_user_id: to_user.unwrap_or_else(|| from_user_id.clone()),
            to_role_id: to_role.unwrap_or_else(|| from_role_id.clone()),
            from_user_id,
            from_role_id,
        };
        if [
            &change.member_id,
            &change.episode_id,
            &change.project_id,
            &change.from_user_id,
            &change.from_role_id,
        ]
        .iter()
        .any(|id| id.is_empty())
        {
            return Ok(());
        }
        let is_handed_on = !is_same_id(&change.from_user_id, &change.to_user_id);
        let is_moved = !is_same_id(&change.from_role_id, &change.to_role_id);
        if !is_handed_on && !is_moved {
            return Ok(());
        }
        let holds_it_already = find_rows(
            ctx,
            "IncidentEpisodeRoleMember",
            object([
                ("incidentEpisodeId", json!(change.episode_id)),
                ("userId", json!(change.to_user_id)),
                ("incidentRoleId", json!(change.to_role_id)),
            ]),
            columns(&["_id"]),
            None,
            1,
        )
        .await?;
        if !holds_it_already.is_empty() {
            return refuse(if is_handed_on {
                ALREADY_HOLDS_EPISODE_ROLE_MESSAGE
            } else {
                ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE
            });
        }
        update_by
            .misc_data_props
            .insert(ROLE_CHANGE_KEY.to_string(), change.to_value());
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = on_update
            .update_by
            .misc_data_props
            .remove(ROLE_CHANGE_KEY)
            .as_ref()
            .and_then(EpisodeRoleChange::from_value)
        else {
            return Ok(());
        };
        let was_written = updated_ids
            .iter()
            .any(|id| is_same_id(&id.to_string(), &change.member_id));
        if !was_written {
            return Ok(());
        }
        let props = follow_on_props(&on_update.update_by.props, None);
        match incidents_of_episode(ctx, &change.episode_id, &change.project_id).await {
            Ok(incidents) => {
                for incident_id in incidents {
                    if let Err(error) =
                        change_role_in_incident(ctx, &incident_id, &change, &props).await
                    {
                        tracing::error!(
                            "Failed to change role {} in incident {incident_id} of episode {}: {error}",
                            change.from_role_id,
                            change.episode_id
                        );
                    }
                }
            }
            Err(error) => tracing::error!(
                "Failed to read the incidents of episode {} to change a role in them: {error}",
                change.episode_id
            ),
        }
        self.invite(&change.project_id, &change.episode_id, &change.to_user_id)
            .await;
        self.refresh_topic(&change.project_id, &change.episode_id)
            .await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&[
            "_id",
            "incidentEpisodeId",
            "projectId",
            "userId",
            "incidentRoleId",
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(RolesToRemove { rows }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(removed) = on_delete.carry_forward.take::<RolesToRemove>() else {
            return Ok(());
        };
        let props = follow_on_props(&on_delete.delete_by.props, None);
        for row in &removed.rows {
            let episode_id = id_of(row, "incidentEpisodeId");
            let project_id = id_of(row, "projectId");
            remove_role(
                ctx,
                &episode_id,
                &id_of(row, "userId"),
                &id_of(row, "incidentRoleId"),
                &project_id,
                &props,
            )
            .await;
            if !episode_id.is_empty() {
                self.refresh_topic(&project_id, &episode_id).await;
            }
        }
        Ok(())
    }
}
