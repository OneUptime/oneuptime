//! The roles people hold on an incident episode (Node's `IncidentEpisodeRoleMemberService`,
//! #14522): a role given on the episode is given on each of its incidents, one taken off is taken
//! off them, and one handed to another person (Reassign, #10191) or moved to another role (#10274)
//! in one write is changed in them the same way - each as whoever did it on the episode, so each
//! incident's feed names them (`FeedFollowOnWriteProps`). An incident on which somebody else holds
//! a role for one person keeps them. A Reassign or a move is held to one row, to a person and role
//! the episode does not have yet. Whoever holds the role now is invited to the episode's channels
//! whose rules add the people given a role, and the channels' topic is set again, naming the
//! episode's Incident Commander.
//! The roles a grouping rule gives on the episode it opens are given the same way
//! ([`give_grouping_rule_roles`]).
//!
//! What a change does in the incidents never fails the change: an incident it cannot change is
//! logged, and the others are changed. The invitation and the topic go on in the background, as
//! Node did not wait for them.

use super::incident_roles::INCIDENT_ROLES;
use super::role_feed_text::RoleCause;
use super::roles::{
    check_role_change, check_role_given, holders_of, invite_holder, is_among, refresh_topic,
    role_is_written, IncidentRole, RoleChange, RoleTable,
};
use super::{columns, find_rows, id_of, object, read, table};
use async_trait::async_trait;
use ou_db_pg::relation_id::read as read_id;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceMessagingRelay, WorkspaceRecord};
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, ProjectReferenceWrite, StepsLeft,
    UpdateBy,
};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What a person who is no member of the project is told when given a role on one of its incident
/// episodes, or handed one.
pub const NOT_A_PROJECT_MEMBER_EPISODE_ROLE_MESSAGE: &str =
    "This user is not a member of this project and cannot be assigned a role on this episode.";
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

/// An episode's role rows.
pub(super) static EPISODE_ROLES: RoleTable = RoleTable {
    table: "IncidentEpisodeRoleMember",
    record_column: "incidentEpisodeId",
    record_relation: "incidentEpisode",
    record: "episode",
    tells_holder: false,
    already_given: "This user is already assigned to this role for this episode",
    not_a_member: NOT_A_PROJECT_MEMBER_EPISODE_ROLE_MESSAGE,
    holder_required: EPISODE_ROLE_HOLDER_REQUIRED_MESSAGE,
    reassign_one_at_a_time: REASSIGN_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE,
    already_holds: ALREADY_HOLDS_EPISODE_ROLE_MESSAGE,
    role_required: EPISODE_ROLE_REQUIRED_MESSAGE,
    move_one_at_a_time: MOVE_ONE_EPISODE_ROLE_AT_A_TIME_MESSAGE,
    already_holds_target: ALREADY_HOLDS_TARGET_EPISODE_ROLE_MESSAGE,
};

/// Registers the hooks of `IncidentEpisodeRoleMember`.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    workspace_messaging: &WorkspaceMessagingRelay,
) -> Result<(), HookRegistryError> {
    registry.register(
        EPISODE_ROLES.table,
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

/// The episode, as its channels know it.
fn record_of(project_id: &str, episode_id: &str) -> WorkspaceRecord {
    WorkspaceRecord::new(project_id, WorkspaceEventType::IncidentEpisode, episode_id)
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

/// `propagateRoleToIncidentsInEpisode`: the role given on the episode, given as `props` on each of
/// its incidents where it is free for the person. A role an on-call policy gave was told by its
/// page, so its incidents tell nothing more. What fails is logged.
async fn propagate_role(
    ctx: HookContext<'_>,
    episode_id: &str,
    user_id: &str,
    role_id: &str,
    project_id: &str,
    props: &InteractionProps,
    cause: Option<&RoleCause>,
) {
    let outcome: Result<(), DbError> = async {
        let Some(role) = IncidentRole::read(ctx, project_id, role_id).await? else {
            return Ok(());
        };
        for incident_id in incidents_of_episode(ctx, episode_id, project_id).await? {
            let incident = (project_id, incident_id.as_str());
            let given = role.give(
                ctx,
                &INCIDENT_ROLES,
                incident,
                user_id,
                props.clone(),
                cause,
            );
            if let Err(error) = given.await {
                tracing::error!(
                    episode_id,
                    incident_id,
                    "Failed to give an episode's role in one of its incidents: {error}"
                );
            }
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
/// person who has not joined the project, or has left it since, is given none, nor one that is not
/// free for them on the episode ([`IncidentRole::give`]). What fails is logged and `left` to do,
/// and the other roles are given.
pub(super) async fn give_grouping_rule_roles(
    ctx: HookContext<'_>,
    project_id: &str,
    episode_id: &str,
    rule_id: &str,
    left: &StepsLeft,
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
            left.leave();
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
            left.leave_unless_refused(&error);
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
    if let Some(role) = IncidentRole::read(ctx, project_id, role_id).await? {
        let episode = (project_id, episode_id);
        let root = InteractionProps::root();
        role.give(ctx, &EPISODE_ROLES, episode, user_id, root, None)
            .await?;
    }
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
/// names; where that role is not free for them the row only goes; where nobody held it from the
/// episode it is given, if it is free.
async fn change_role_in_incident(
    ctx: HookContext<'_>,
    incident_id: &str,
    change: &RoleChange,
    to_role: &IncidentRole,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let project_id = change.project_id.as_str();
    let (from_user, from_role) = (&change.from_user_id, &change.from_role_id);
    let Some(from) = held_by(ctx, incident_id, from_user, from_role, project_id).await? else {
        let incident = (project_id, incident_id);
        let (to_user, props) = (&change.to_user_id, props.clone());
        to_role
            .give(ctx, &INCIDENT_ROLES, incident, to_user, props, None)
            .await?;
        return Ok(());
    };
    let holders = holders_of(ctx, &INCIDENT_ROLES, incident_id, &change.to_role_id).await?;
    let is_free = if change.is_moved() {
        to_role.is_free_for(&change.to_user_id, &holders)
    } else {
        // The person handing it on has it.
        !is_among(&holders, &change.to_user_id)
    };
    let members = table(INCIDENT_ROLES.table)?;
    if !is_free {
        let from = Uuid::parse_str(&from).map_err(|error| DbError::Database(error.to_string()))?;
        ctx.service
            .delete_one_by_id(members, from, false, props)
            .await?;
        return Ok(());
    }
    let mut data = Map::new();
    if change.is_handed_on() {
        data.insert("userId".to_string(), json!(change.to_user_id));
    }
    if change.is_moved() {
        data.insert("incidentRoleId".to_string(), json!(change.to_role_id));
    }
    let row = object([("_id", json!(from))]);
    ctx.service.update_one_by(members, row, data, props).await?;
    Ok(())
}

/// The change of an episode's role made in each of its incidents. One it cannot be made in is
/// logged, and the others are changed.
async fn change_role_in_incidents(
    ctx: HookContext<'_>,
    change: &RoleChange,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let project_id = change.project_id.as_str();
    let Some(to_role) = IncidentRole::read(ctx, project_id, &change.to_role_id).await? else {
        return Ok(());
    };
    for incident_id in incidents_of_episode(ctx, &change.record_id, project_id).await? {
        let changed = change_role_in_incident(ctx, &incident_id, change, &to_role, props);
        if let Err(error) = changed.await {
            tracing::error!(
                "Failed to change role {} in incident {incident_id} of episode {}: {error}",
                change.from_role_id,
                change.record_id
            );
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for EpisodeRoleHooks {
    /// Whom a role goes to is left to its own checks ([`check_role_given`],
    /// [`check_role_change`]): the general one takes somebody whose invitation still waits.
    fn relations_checked_by_service(&self, _write: ProjectReferenceWrite<'_>) -> Vec<&'static str> {
        vec!["user"]
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        check_role_given(ctx, &EPISODE_ROLES, on_create).await
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        role_is_written(on_create).await;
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
        let cause = RoleCause::read(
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
        let record = record_of(&project_id, &episode_id);
        invite_holder(&self.workspace_messaging, record.clone(), &user_id).await;
        refresh_topic(&self.workspace_messaging, record).await;
        Ok(created)
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check_role_change(ctx, &EPISODE_ROLES, update_by).await?;
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = RoleChange::take_written(&mut on_update.update_by, updated_ids) else {
            return Ok(());
        };
        let props = follow_on_props(&on_update.update_by.props, None);
        if let Err(error) = change_role_in_incidents(ctx, &change, &props).await {
            tracing::error!(
                "Failed to read the incidents of episode {} to change a role in them: {error}",
                change.record_id
            );
        }
        let record = record_of(&change.project_id, &change.record_id);
        invite_holder(
            &self.workspace_messaging,
            record.clone(),
            &change.to_user_id,
        )
        .await;
        refresh_topic(&self.workspace_messaging, record).await;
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
                refresh_topic(
                    &self.workspace_messaging,
                    record_of(&project_id, &episode_id),
                )
                .await;
            }
        }
        Ok(())
    }
}
