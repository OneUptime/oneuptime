//! The hooks of incidents' models.

use super::{
    columns, id_of, is_project_member, is_set, moment_of, object, project_of, read, refuse,
    IncidentsHookDeps,
};
use crate::sla::IncidentSlaEngine;
use crate::state::{StateDefinition, StateTimelineRecordKind, StateTimelineRow};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::relation_id::{read as read_id, read_consistent};
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, OnDelete, OnUpdate, PgHookRegistry, PgRow, UpdateBy,
};
use ou_model_hooks::{archivable_value_guard, archivable_values, js};
use serde_json::{json, Value};
use std::sync::Arc;

/// Registers the hooks of incidents' models.
pub(super) fn register(
    registry: &mut PgHookRegistry,
    _deps: &IncidentsHookDeps,
) -> Result<(), HookRegistryError> {
    registry.register("IncidentInternalNote", Arc::new(InternalNoteHooks))?;
    registry.register("IncidentMember", Arc::new(MemberHooks))?;
    registry.register("IncidentRole", Arc::new(RoleHooks))?;
    registry.register("IncidentSla", Arc::new(SlaHooks))?;
    Ok(())
}

/// What a person who is no member of the project is told when given a role on one of its
/// incidents (`NOT_A_PROJECT_MEMBER_ROLE_MESSAGE`).
pub const NOT_A_PROJECT_MEMBER_ROLE_MESSAGE: &str =
    "This user is not a member of this project and cannot be assigned a role on this incident.";

/// A private note on an incident (`IncidentInternalNoteService`).
struct InternalNoteHooks;

#[async_trait]
impl ModelHooks for InternalNoteHooks {
    /// A note is filed in the timeline at `postedAt`: when it is written, unless the create
    /// says otherwise (a message saved as a note: when it was posted).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if !is_set(&create_by.data, "postedAt") {
            create_by
                .data
                .insert("postedAt".to_string(), json!(Utc::now().to_rfc3339()));
        }
        Ok(OnCreate::new(create_by))
    }
}

/// A person holding a role on an incident (`IncidentMemberService`).
struct MemberHooks;

/// The id `data` holds under `column`, refused as Node refuses a create without it.
fn required_id(data: &PgRow, column: &str) -> Result<String, DbError> {
    match data.get(column).and_then(read_id) {
        Some(id) => Ok(id),
        None => refuse(format!("{column} is required")),
    }
}

#[async_trait]
impl ModelHooks for MemberHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let incident_id = required_id(data, "incidentId")?;
        let user_id = required_id(data, "userId")?;
        let role_id = required_id(data, "incidentRoleId")?;

        // Only a member of the project can hold a role on its incidents. The automatic
        // paths (commander auto-assignment, monitor criteria, episode roles) skip a person
        // who left before getting here; this is the backstop.
        if let Some(project_id) = project_of(data, create_by.props.tenant_id.as_deref()) {
            if !is_project_member(ctx, &project_id, &user_id).await? {
                return refuse(NOT_A_PROJECT_MEMBER_ROLE_MESSAGE);
            }
        }

        // Nobody holds one role on one incident twice.
        let query = object([
            ("incidentId", json!(incident_id)),
            ("userId", json!(user_id)),
            ("incidentRoleId", json!(role_id)),
        ]);
        let select = object([("_id", json!(true))]);
        let root = InteractionProps::root();
        let existing = ctx
            .service
            .find_by(ctx.table, query, Some(&select), None, 0, 1, &root, false)
            .await?;
        if !existing.rows.is_empty() {
            return refuse("This user is already assigned to this role for this incident");
        }
        Ok(OnCreate::new(create_by))
    }
}

/// The two names of an SLA's incident and of its rule, ID columns first.
const SLA_INCIDENT_KEYS: [&str; 2] = ["incidentId", "incident"];
const SLA_RULE_KEYS: [&str; 2] = ["incidentSlaRuleId", "incidentSlaRule"];

/// What a primary role that would take more than one person is told.
pub const PRIMARY_ROLE_TAKES_ONE_MESSAGE: &str =
    "Primary roles cannot allow multiple users to be assigned.";

/// A role people hold on incidents (`IncidentRoleService`).
struct RoleHooks;

#[async_trait]
impl ModelHooks for RoleHooks {
    /// A primary role - the one person who leads an incident - takes one person, and is
    /// never created archived.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let says = |column: &str| {
            create_by
                .data
                .get(column)
                .is_some_and(|value| !js::is_falsy(Some(value)))
        };
        if says("isPrimaryRole") && says("canAssignMultipleUsers") {
            return refuse(PRIMARY_ROLE_TAKES_ONE_MESSAGE);
        }
        let roles = &archivable_values::INCIDENT_ROLE;
        archivable_value_guard::before_create(ctx, roles, &create_by).await?;
        Ok(OnCreate::new(create_by))
    }

    /// A role made to take several people is no primary role, read for every role the update
    /// writes, and the update held to them; the primary role is never archived.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.get("canAssignMultipleUsers") == Some(&Value::Bool(true)) {
            let select = columns(&["_id", "isPrimaryRole"]);
            let roles = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if roles.iter().any(|role| is_set(role, "isPrimaryRole")) {
                return refuse(PRIMARY_ROLE_TAKES_ONE_MESSAGE);
            }
        }
        let roles = &archivable_values::INCIDENT_ROLE;
        archivable_value_guard::before_update(ctx, roles, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }

    /// A role incident management requires is never deleted: read for every role the delete
    /// removes, and the delete held to them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = columns(&["_id", "name", "isDeleteable"]);
        let roles = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let required = roles
            .iter()
            .find(|role| role.get("isDeleteable") == Some(&Value::Bool(false)));
        if let Some(role) = required {
            let name = role
                .get("name")
                .filter(|name| !js::is_falsy(Some(name)))
                .and_then(Value::as_str)
                .unwrap_or("This");
            return refuse(format!(
                "{name} role cannot be deleted because it is a required role for incident management."
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

/// An SLA of an incident (`IncidentSlaService`).
struct SlaHooks;

/// The moment `row` holds under `column`.
fn time_of(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.get(column).and_then(moment_of)
}

/// The whole minutes `row` holds under `column`.
fn minutes_of(row: &PgRow, column: &str) -> Option<i64> {
    row.get(column)
        .and_then(|minutes| minutes.get("value").unwrap_or(minutes).as_f64())
        .map(|minutes| minutes as i64)
}

#[async_trait]
impl ModelHooks for SlaHooks {
    /// An SLA a person adds to an incident (Incidents > SLA > Add SLA rule, the API,
    /// Terraform) names the incident and the rule; when the create leaves its start out,
    /// it starts as the rule and the incident's timeline so far have it, as OneUptime's
    /// values: an incident or a rule that is not the project's is left for the create's
    /// checks to refuse.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // base: ProjectReferencesService.onBeforeCreate, in PgService's shared layer.
        let incident_id = read_consistent(&create_by.data, &SLA_INCIDENT_KEYS, "incident")?;
        let rule_id = read_consistent(&create_by.data, &SLA_RULE_KEYS, "SLA rule")?;
        let project_id = project_of(&create_by.data, create_by.props.tenant_id.as_deref());
        if let (false, Some(incident_id), Some(rule_id), Some(project_id)) = (
            is_set(&create_by.data, "slaStartedAt"),
            incident_id,
            rule_id,
            project_id,
        ) {
            let start = start_from_rule(ctx, &incident_id, &rule_id, &project_id).await?;
            if let Some(start) = start {
                let data = &mut create_by.data;
                let moments = [
                    ("slaStartedAt", Some(start.sla_started_at)),
                    ("responseDeadline", start.response_deadline),
                    ("resolutionDeadline", start.resolution_deadline),
                    ("respondedAt", start.responded_at),
                    ("resolvedAt", start.resolved_at),
                ];
                for (column, at) in moments {
                    if let Some(at) = at {
                        data.insert(column.to_string(), json!(at.to_rfc3339()));
                    }
                }
                data.insert(
                    "status".to_string(),
                    serde_json::to_value(start.status).unwrap_or_default(),
                );
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// What an SLA of `rule_id` on `incident_id` starts with (`fillInFromRule`): `None` when
/// either is not the project's.
async fn start_from_rule(
    ctx: HookContext<'_>,
    incident_id: &str,
    rule_id: &str,
    project_id: &str,
) -> Result<Option<crate::sla::IncidentSlaStart>, DbError> {
    let of_project = |id: &str| object([("_id", json!(id)), ("projectId", json!(project_id))]);
    let incident = read(
        ctx,
        "Incident",
        of_project(incident_id),
        &["_id", "declaredAt", "createdAt"],
        None,
    )
    .await?;
    let rule = read(
        ctx,
        "IncidentSlaRule",
        of_project(rule_id),
        &["_id", "responseTimeInMinutes", "resolutionTimeInMinutes"],
        None,
    )
    .await?;
    let (Some(incident), Some(rule)) = (incident.first(), rule.first()) else {
        return Ok(None);
    };
    let timeline = read(
        ctx,
        "IncidentStateTimeline",
        object([
            ("incidentId", json!(incident_id)),
            ("projectId", json!(project_id)),
        ]),
        &["_id", "startsAt", "incidentStateId"],
        Some(("startsAt", "ASC")),
    )
    .await?;
    let states: Vec<StateDefinition> = read(
        ctx,
        "IncidentState",
        object([("projectId", json!(project_id))]),
        &["_id", "isCreatedState", "isResolvedState", "order"],
        Some(("order", "ASC")),
    )
    .await?
    .iter()
    .map(|state| StateDefinition {
        id: id_of(state, "_id"),
        project_id: project_id.to_string(),
        name: String::new(),
        order: minutes_of(state, "order").and_then(|order| i32::try_from(order).ok()),
        is_created_state: state.get("isCreatedState") == Some(&json!(true)),
        is_acknowledged_state: false,
        is_resolved_state: state.get("isResolvedState") == Some(&json!(true)),
    })
    .collect();
    let rows: Vec<StateTimelineRow> = timeline
        .iter()
        .filter_map(|row| {
            let state_id = id_of(row, "incidentStateId");
            let is_created_state = states
                .iter()
                .any(|state| state.id.eq_ignore_ascii_case(&state_id) && state.is_created_state);
            Some(StateTimelineRow {
                id: id_of(row, "_id"),
                project_id: project_id.to_string(),
                record_kind: StateTimelineRecordKind::Incident,
                record_id: incident_id.to_string(),
                state_id,
                state_name: String::new(),
                is_created_state,
                is_resolved_state: false,
                starts_at: time_of(row, "startsAt")?,
                ends_at: None,
                deleted_at: None,
            })
        })
        .collect();
    let now = Utc::now();
    Ok(Some(IncidentSlaEngine::compute_start(
        time_of(incident, "declaredAt"),
        time_of(incident, "createdAt").unwrap_or(now),
        minutes_of(rule, "responseTimeInMinutes"),
        minutes_of(rule, "resolutionTimeInMinutes"),
        IncidentSlaEngine::get_responded_at(&rows),
        IncidentSlaEngine::get_resolved_at(&rows, &states),
        now,
    )))
}
