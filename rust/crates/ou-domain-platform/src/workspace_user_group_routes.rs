//! What the on-call schedule page's user group card calls (Node's
//! `WorkspaceUserGroupAPI`, beside the CRUD routes of `WorkspaceUserGroup`):
//!
//! - `GET /workspace-user-group/schedule/:scheduleId`: the groups following it;
//! - `GET /workspace-user-group/available`: the Connect form's list;
//! - `POST /workspace-user-group/connect`: connect one;
//! - `POST /workspace-user-group/disconnect`: disconnect one;
//! - `POST /workspace-user-group/sync/:workspaceUserGroupId`: Try again.
//!
//! Each asks for a signed-in member of the project or one of its API keys,
//! reads and writes with the caller's own permissions in that one project,
//! and answers a schedule or group they may not read like one that is not
//! there. Connecting, disconnecting and Try again change a group in Slack or
//! Microsoft Teams, so they ask what changing the record asks: its create
//! permission and its plan - and, a group being On-Call's, are refused while
//! the server has On-Call switched off, before anything is changed in the
//! chat. The work is `ou_notifications::workspace_user_groups::manager`'s.

use crate::caller_guard::{first_refusal, Check, Envelope};
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{InteractionProps, PlanType};
use ou_notifications::workspace_user_groups::manager::{parse_object_id, ConnectRequest};
use ou_notifications::workspace_user_groups::{
    GroupWorkspace, ManagerError, WorkspaceUserGroupManager, WorkspaceUserGroupSync,
};
use ou_wire::ExceptionCode;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// `WorkspaceUserGroupAPI`'s `USER_GROUP_PERMISSION_MESSAGE`.
pub const USER_GROUP_PERMISSION_MESSAGE: &str =
    "You do not have permission to change the user groups of this project's on-call schedules.";

/// What a `workspaceType` that names neither workspace is refused with
/// (`readWorkspaceType`).
pub const WORKSPACE_TYPE_REQUIRED: &str = "workspaceType must be Slack or MicrosoftTeams.";

/// The routes, relative to `/api`.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/workspace-user-group/schedule/{scheduleId}",
            get(views_for_schedule),
        )
        .route("/workspace-user-group/available", get(available))
        .route("/workspace-user-group/connect", post(connect))
        .route("/workspace-user-group/disconnect", post(disconnect))
        .route(
            "/workspace-user-group/sync/{workspaceUserGroupId}",
            post(sync_again),
        )
}

/// `GET /workspace-user-group/schedule/:scheduleId`: a member of the
/// project or one of its API keys.
static USER_GROUPS_OF_SCHEDULE: &[Check] = &[Check::SignedIn, Check::Principal];

/// `GET /workspace-user-group/available`: whoever could create a group, on
/// the plan groups are sold on (`assertMayChange`).
static USER_GROUPS_AVAILABLE: &[Check] = &[
    Check::SignedIn,
    Check::Principal,
    Check::OnPlan(PlanType::Growth),
    Check::CanCreate("WorkspaceUserGroup", USER_GROUP_PERMISSION_MESSAGE),
];

/// `POST /workspace-user-group/connect`, `/disconnect` and
/// `/sync/:workspaceUserGroupId`: refused while On-Call is switched off,
/// then as `/available`.
static USER_GROUP_CHANGE: &[Check] = &[
    Check::SignedIn,
    Check::ProductOn(ProductKey::OnCall),
    Check::Principal,
    Check::OnPlan(PlanType::Growth),
    Check::CanCreate("WorkspaceUserGroup", USER_GROUP_PERMISSION_MESSAGE),
];

/// An exception a route throws, as Express's error handler answers it.
fn thrown(code: ExceptionCode, message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code,
        message: message.into(),
    }
    .into_response()
}

fn refused(error: ManagerError) -> Response {
    thrown(error.code(), error.message())
}

/// The caller - a signed-in member of the project or one of its API keys -
/// with their permissions for that one project, after Node's refusals of
/// `checks` (`getCaller`, then `assertMayChange` for the routes that change
/// a group).
async fn caller(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    checks: &'static [Check],
    body: &Value,
) -> Result<(InteractionProps, Uuid), Response> {
    let no_params = HashMap::new();
    if let Some(refused) =
        first_refusal(checks, Envelope::Thrown, state, headers, &no_params, body).await
    {
        return Err(refused);
    }
    let mut props = headers
        .props()
        .map_err(IntoResponse::into_response)?
        .clone();
    props.is_multi_tenant_request = false;
    let project_id = props
        .tenant_id
        .as_deref()
        .and_then(|tenant| Uuid::parse_str(tenant.trim()).ok())
        .ok_or_else(|| thrown(ExceptionCode::BadDataException, "Project ID is required"))?;
    Ok((props, project_id))
}

/// The engine the card's routes work through: the server's, else one over
/// the store's database.
fn engine(state: &PlatformDomainState) -> Result<Arc<WorkspaceUserGroupSync>, Response> {
    if let Some(engine) = &state.workspace_user_groups {
        return Ok(Arc::clone(engine));
    }
    let Some(pool) = state.store.pg_pool() else {
        return Err(PlatformError::Internal(
            "On-call user groups are kept in the database, which this server does not have."
                .to_string(),
        )
        .into_response());
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    Ok(Arc::new(WorkspaceUserGroupSync::new(pool.clone(), service)))
}

/// A request's text field, trimmed; empty for anything else (`readText`).
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string()
}

/// A request's id, or Node's refusal of it (`readId`).
fn read_id(value: Option<&Value>, name: &str) -> Result<Uuid, Response> {
    parse_object_id(&read_text(value)).ok_or_else(|| {
        thrown(
            ExceptionCode::BadDataException,
            format!("A valid {name} is required."),
        )
    })
}

/// A request's workspace (`readWorkspaceType`).
fn read_workspace_type(value: Option<&Value>) -> Result<GroupWorkspace, Response> {
    value
        .and_then(Value::as_str)
        .and_then(GroupWorkspace::parse)
        .ok_or_else(|| thrown(ExceptionCode::BadDataException, WORKSPACE_TYPE_REQUIRED))
}

/// The request's body as Node's JSON parser reads it: what is not an
/// object is an empty one.
fn read_body(body: &Bytes) -> Value {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(body)) => Value::Object(body),
        _ => Value::Object(Map::new()),
    }
}

fn json_of(value: &impl Serialize) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// The groups that follow a schedule, as the card draws them:
/// `{ userGroups: [...] }`.
async fn views_for_schedule(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(schedule_id): Path<String>,
) -> Response {
    let (props, project_id) =
        match caller(&state, &headers, USER_GROUPS_OF_SCHEDULE, &Value::Null).await {
            Ok(caller) => caller,
            Err(refused) => return refused,
        };
    let schedule_id = match read_id(Some(&json!(schedule_id)), "scheduleId") {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let engine = match engine(&state) {
        Ok(engine) => engine,
        Err(refused) => return refused,
    };
    match WorkspaceUserGroupManager::new(&engine)
        .views_for_schedule(schedule_id, project_id, &props)
        .await
    {
        Ok(views) => no_cache_json(json!({ "userGroups": json_of(&views) })),
        Err(error) => refused(error),
    }
}

/// What the Connect form offers in a workspace (and a Teams team's tags):
/// `{ groups: [...], teams: [...] }`.
async fn available(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let (props, project_id) =
        match caller(&state, &headers, USER_GROUPS_AVAILABLE, &Value::Null).await {
            Ok(caller) => caller,
            Err(refused) => return refused,
        };
    let workspace = match read_workspace_type(
        query
            .get("workspaceType")
            .map(|value| json!(value))
            .as_ref(),
    ) {
        Ok(workspace) => workspace,
        Err(refused) => return refused,
    };
    let engine = match engine(&state) {
        Ok(engine) => engine,
        Err(refused) => return refused,
    };
    match WorkspaceUserGroupManager::new(&engine)
        .available(
            workspace,
            query.get("teamId").map(String::as_str),
            project_id,
            &props,
        )
        .await
    {
        Ok(available) => no_cache_json(json!({
            "groups": json_of(&available.groups),
            "teams": json_of(&available.teams),
        })),
        Err(error) => refused(error),
    }
}

/// Connects a group to a schedule: `{ userGroup }`, as the card draws it.
async fn connect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = read_body(&body);
    let (props, project_id) = match caller(&state, &headers, USER_GROUP_CHANGE, &body).await {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let workspace = match read_workspace_type(body.get("workspaceType")) {
        Ok(workspace) => workspace,
        Err(refused) => return refused,
    };
    let optional = |key: &str| Some(read_text(body.get(key))).filter(|value| !value.is_empty());
    let request = ConnectRequest {
        on_call_duty_policy_schedule_id: read_text(body.get("onCallDutyPolicyScheduleId")),
        workspace_type: Some(workspace),
        workspace_group_id: optional("workspaceGroupId"),
        new_group_name: optional("newGroupName"),
        new_group_handle: optional("newGroupHandle"),
        workspace_team_id: optional("workspaceTeamId"),
        tag_name: optional("tagName"),
    };
    let engine = match engine(&state) {
        Ok(engine) => engine,
        Err(refused) => return refused,
    };
    match WorkspaceUserGroupManager::new(&engine)
        .connect(&request, project_id, &props)
        .await
    {
        Ok(view) => no_cache_json(json!({ "userGroup": json_of(&view) })),
        Err(error) => refused(error),
    }
}

/// Disconnects a group from a schedule: `{}`.
async fn disconnect(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    body: Bytes,
) -> Response {
    let body = read_body(&body);
    let (props, project_id) = match caller(&state, &headers, USER_GROUP_CHANGE, &body).await {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let ids = read_id(body.get("workspaceUserGroupId"), "workspaceUserGroupId").and_then(|group| {
        read_id(
            body.get("onCallDutyPolicyScheduleId"),
            "onCallDutyPolicyScheduleId",
        )
        .map(|schedule| (group, schedule))
    });
    let (group_id, schedule_id) = match ids {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let engine = match engine(&state) {
        Ok(engine) => engine,
        Err(refused) => return refused,
    };
    match WorkspaceUserGroupManager::new(&engine)
        .disconnect(group_id, schedule_id, project_id, &props)
        .await
    {
        Ok(()) => Json(json!({})).into_response(),
        Err(error) => refused(error),
    }
}

/// Try again: the group looked at now, `{ userGroup }`.
async fn sync_again(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(group_id): Path<String>,
    body: Bytes,
) -> Response {
    let body = read_body(&body);
    let (props, project_id) = match caller(&state, &headers, USER_GROUP_CHANGE, &body).await {
        Ok(caller) => caller,
        Err(refused) => return refused,
    };
    let schedule_id = parse_object_id(&read_text(body.get("onCallDutyPolicyScheduleId")));
    let group_id = match read_id(Some(&json!(group_id)), "workspaceUserGroupId") {
        Ok(id) => id,
        Err(refused) => return refused,
    };
    let engine = match engine(&state) {
        Ok(engine) => engine,
        Err(refused) => return refused,
    };
    match WorkspaceUserGroupManager::new(&engine)
        .sync_again(group_id, schedule_id, project_id, &props)
        .await
    {
        Ok(view) => no_cache_json(json!({ "userGroup": json_of(&view) })),
        Err(error) => refused(error),
    }
}
