//! Who may change a workflow that runs with more than the default permissions (Node's
//! `WorkflowRunAsAuthority`), by what a caller may hand on
//! (`TeamPermissionService.canGrantEveryPermission`, `assertCanGrantPermission`).
//!
//! A workflow runs with the permissions of whoever chose what it runs as: a person, or one of
//! the project's API keys, its giver. Project Owner is held by a Project Owner; a custom role by
//! someone who holds every permission the role gives a workflow, at the same or a broader
//! scope. Changing such a workflow, or one of its variables, takes the same, and whoever does
//! becomes its giver.

use chrono::{SubsecRound, Utc};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PermissionScope, PgService, UserPermission, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::principal::RunAsKind;

/// `WORKFLOW_RUN_AS_GIVER_ONLY_MESSAGE`.
pub const GIVER_ONLY_MESSAGE: &str = "Only a person, or one of this project's API keys, can choose what a workflow runs as, or change a workflow that runs with more than the default permissions, because the workflow runs with their permissions. A workflow's steps and the master API key can't.";

/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// What a caller does to a workflow that runs with more than the default
/// (`WorkflowRunAsAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunAsAction {
    /// Changes it.
    Change,
    /// Runs it by hand.
    Run,
    /// Changes one of its variables.
    ChangeVariable,
}

/// Who chose what a workflow runs as (`WorkflowRunAsGiver`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAsGiver {
    /// A person, by their id.
    Person(String),
    /// One of the project's API keys, by its id.
    ApiKey(String),
}

impl RunAsGiver {
    /// The caller, when it may give (`getGiver`): a person (`isPerson`), or one of a project's
    /// API keys (`isProjectApiKey`). Never OneUptime itself, a workflow's steps, or the master
    /// API key.
    pub fn of(props: &InteractionProps) -> Option<Self> {
        let user_id = given(props.user_id.as_deref());
        let api_key_id = given(props.api_key_id.as_deref());
        let is_person = !props.is_root
            && api_key_id.is_none()
            && given(props.api_key_name.as_deref()).is_none()
            && matches!(props.user_type, UserType::User | UserType::MasterAdmin);
        if let (true, Some(user_id)) = (is_person, user_id) {
            return Some(Self::Person(user_id.to_string()));
        }
        let is_project_key = user_id.is_none()
            && !props.is_root
            && !props.is_master_admin
            && props.user_type == UserType::Api;
        api_key_id
            .filter(|_| is_project_key)
            .map(|id| Self::ApiKey(id.to_string()))
    }

    /// The columns that say who gave it (`getGivenByColumns`): the person's id or the key's.
    pub fn given_by(&self) -> (Option<&str>, Option<&str>) {
        match self {
            Self::Person(id) => (Some(id), None),
            Self::ApiKey(id) => (None, Some(id)),
        }
    }
}

/// A custom role a workflow runs as (`WorkflowRunAsRole`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunAsRole {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: String,
    /// The rows it gives a workflow (`getRoleRows`).
    pub rows: Vec<UserPermission>,
}

/// What a Run As setting reads as (`readWorkflowRunAs`): none is the default; a value that is
/// not one of the three is none of them.
pub fn read_run_as(value: Option<&Value>) -> Option<RunAsKind> {
    match value {
        None | Some(Value::Null) => Some(RunAsKind::Default),
        Some(Value::String(text)) => match text.as_str() {
            "" | "Default" => Some(RunAsKind::Default),
            "ProjectOwner" => Some(RunAsKind::ProjectOwner),
            "CustomRole" => Some(RunAsKind::CustomRole),
            _ => None,
        },
        Some(_) => None,
    }
}

/// How a refusal names what a workflow runs as (`describeWorkflowRunAs`).
pub fn describe(run_as: RunAsKind, role_name: Option<&str>) -> String {
    match (run_as, role_name.filter(|name| !name.is_empty())) {
        (RunAsKind::ProjectOwner, _) => "Project Owner".to_string(),
        (RunAsKind::CustomRole, Some(name)) => format!("the custom role \"{name}\""),
        (RunAsKind::CustomRole, None) => "a custom role".to_string(),
        (RunAsKind::Default, _) => "the default permissions".to_string(),
    }
}

/// Who holds what a workflow runs as (`describeWorkflowRunAsHolders`).
fn describe_holders(run_as: RunAsKind, role_name: Option<&str>) -> String {
    match (run_as, role_name.filter(|name| !name.is_empty())) {
        (RunAsKind::CustomRole, Some(name)) => {
            format!("people who have every permission in \"{name}\"")
        }
        (RunAsKind::CustomRole, None) => {
            "people who have every permission in its custom role".to_string()
        }
        _ => "Project Owners".to_string(),
    }
}

/// Why a caller may not `action` a workflow that runs as `run_as`
/// (`getWorkflowRunAs{Change,Run,Variable}RefusedMessage`).
pub fn act_refusal(action: RunAsAction, run_as: RunAsKind, role_name: Option<&str>) -> String {
    let runs_as = describe(run_as, role_name);
    let holders = describe_holders(run_as, role_name);
    match action {
        RunAsAction::Change => format!(
            "This workflow runs as {runs_as}, so only {holders} can change it. You can still turn it off."
        ),
        RunAsAction::Run => {
            format!("This workflow runs as {runs_as}, so only {holders} can run it by hand.")
        }
        RunAsAction::ChangeVariable => format!(
            "This variable belongs to a workflow that runs as {runs_as}, so only {holders} can change it."
        ),
    }
}

/// The rows of `table` that `query` names, `limit` of them from `skip`, read as OneUptime.
async fn read_rows(
    service: &PgService,
    table: &str,
    query: &Map<String, Value>,
    select: &Map<String, Value>,
    (skip, limit): (u64, u32),
) -> Result<Vec<Map<String, Value>>, DbError> {
    let table =
        find_table(table).ok_or(DbError::Database(format!("{table} is not in the schema")))?;
    let root = InteractionProps::root();
    let found = service.find_by(
        table,
        query.clone(),
        Some(select),
        None,
        skip,
        limit,
        &root,
        false,
    );
    Ok(found.await?.rows)
}

/// Every row of `table` that `query` names, a page of `LIMIT_MAX` at a time (`findAllBy`).
async fn find_all(
    service: &PgService,
    table: &str,
    query: &Map<String, Value>,
    select: &Map<String, Value>,
) -> Result<Vec<Map<String, Value>>, DbError> {
    let mut rows = Vec::new();
    let mut full = true;
    while full {
        let page = read_rows(
            service,
            table,
            query,
            select,
            (rows.len() as u64, LIMIT_MAX),
        )
        .await?;
        full = page.len() == LIMIT_MAX as usize;
        rows.extend(page);
    }
    Ok(rows)
}

/// The custom role `role_id` of `project_id`, with the rows it gives a workflow (`readRole`):
/// every permission but those scoped to what their holder owns, each with the labels it is
/// limited to.
pub async fn read_role(
    service: &PgService,
    role_id: &str,
    project_id: &str,
) -> Result<Option<RunAsRole>, DbError> {
    let in_project = object(json!({ "_id": role_id, "projectId": project_id }));
    let select = object(json!({ "_id": true, "name": true }));
    let roles = read_rows(service, "CustomRole", &in_project, &select, (0, 1)).await?;
    let Some(role) = roles.first() else {
        return Ok(None);
    };
    let of_role = object(json!({ "customRoleId": role_id, "projectId": project_id }));
    let select = object(json!({
        "_id": true, "permission": true, "scope": true, "labels": { "_id": true }
    }));
    let permissions = find_all(service, "CustomRolePermission", &of_role, &select).await?;
    Ok(Some(RunAsRole {
        id: role_id.to_string(),
        name: role
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        rows: permissions.iter().filter_map(role_row).collect(),
    }))
}

/// The row a role's permission gives a workflow (`getRoleRows`): none for one scoped to what
/// its holder owns (`isRolePermissionGivenToApiKeys`); its labels, lower-cased, sorted and
/// each once, only when it is scoped to labels (`getCopyScope`).
fn role_row(row: &Map<String, Value>) -> Option<UserPermission> {
    let permission = row
        .get("permission")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())?;
    let scope = match row.get("scope").and_then(Value::as_str) {
        Some("Owned") => return None,
        Some("Labels") => PermissionScope::Labels,
        _ => PermissionScope::All,
    };
    let mut label_ids: Vec<String> = Vec::new();
    if scope == PermissionScope::Labels {
        let labels = row
            .get("labels")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        label_ids = labels
            .filter_map(|label| label.get("_id").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
            .map(str::to_lowercase)
            .collect();
        label_ids.sort();
        label_ids.dedup();
    }
    Some(UserPermission {
        label_ids,
        scope: Some(scope),
        ..UserPermission::allow(permission)
    })
}

/// A caller's rows of one kind in its project (`getUserPermissions`): its allow rows, with the
/// global permissions every caller holds, or its block rows; only the project's own while it
/// waits on an SSO sign-in.
fn caller_rows(props: &InteractionProps, block: bool) -> Vec<UserPermission> {
    let tenant = props
        .tenant_id
        .as_deref()
        .and_then(|tenant| props.tenant_access(tenant));
    let sso_awaited = tenant.is_some_and(|tenant| tenant.is_sso_sign_in_awaited);
    let mut rows: Vec<UserPermission> = Vec::new();
    if !block && !sso_awaited {
        let mut global: Vec<String> = props
            .user_global_access_permission
            .as_ref()
            .map(|access| access.global_permissions.clone())
            .unwrap_or_default();
        for (permission, held) in [("Public", true), ("CurrentUser", props.user_id.is_some())] {
            if held && !global.iter().any(|row| row == permission) {
                global.push(permission.to_string());
            }
        }
        rows.extend(global.into_iter().map(|permission| UserPermission {
            scope: None,
            ..UserPermission::allow(permission)
        }));
    }
    let own = tenant
        .into_iter()
        .flat_map(|tenant| tenant.permissions.iter());
    rows.extend(own.filter(|row| row.is_block_permission == block).cloned());
    rows
}

/// Whether a caller's row covers handing on a row of its permission at `scope` with `labels`
/// (`permissionCoversGrant`).
fn covers_grant(
    caller: &UserPermission,
    scope: Option<PermissionScope>,
    labels: &[String],
) -> bool {
    if caller.scope != Some(PermissionScope::Owned) && !caller.is_limited_to_labels() {
        return true;
    }
    let target = UserPermission {
        label_ids: labels.to_vec(),
        scope,
        ..UserPermission::allow(caller.permission.clone())
    };
    if !target.is_limited_to_labels() || caller.scope == Some(PermissionScope::Owned) {
        return false;
    }
    labels.iter().all(|label| caller.label_ids.contains(label))
}

/// Whether a caller holds Project Owner at every scope, with no block of it
/// (`holdsUnblockedProjectOwner`): for a holder's own props, never OneUptime's or a master
/// admin's (`getOwnProps`), whether it may hand on every permission
/// (`canGrantEveryPermission`).
fn holds_unblocked_project_owner(props: &InteractionProps) -> bool {
    let holds = caller_rows(props, false).iter().any(|row| {
        row.permission == "ProjectOwner" && covers_grant(row, Some(PermissionScope::All), &[])
    });
    holds
        && !caller_rows(props, true)
            .iter()
            .any(|row| row.permission == "ProjectOwner")
}

/// Whether a caller who may not hand on every permission may hand on `row`
/// (`assertCanGrantPermission`): it holds the permission at the same or a broader scope, and
/// no block of it reaches the row.
fn can_grant(row: &UserPermission, props: &InteractionProps) -> bool {
    let can_delegate = caller_rows(props, false)
        .iter()
        .filter(|held| held.permission == row.permission)
        .any(|held| covers_grant(held, row.scope, &row.label_ids));
    let target_has_label_scope = row.is_limited_to_labels();
    let is_blocked = caller_rows(props, true)
        .iter()
        .filter(|held| held.permission == row.permission)
        .any(|held| {
            !target_has_label_scope
                || matches!(
                    held.scope,
                    Some(PermissionScope::All | PermissionScope::Owned)
                )
                || held.label_ids.is_empty()
                || held
                    .label_ids
                    .iter()
                    .any(|label| row.label_ids.contains(label))
        });
    can_delegate && !is_blocked
}

/// The permission a holder lacks to hand on what a workflow runs as, if one
/// (`findMissingPermission`): Project Owner for Project Owner; for a custom role, the first of
/// its rows the holder may not hand on. `holder` is a caller's own props (`getOwnProps`).
fn find_missing_permission(
    run_as: RunAsKind,
    role: Option<&RunAsRole>,
    holder: &InteractionProps,
) -> Option<String> {
    if run_as == RunAsKind::Default || holds_unblocked_project_owner(holder) {
        return None;
    }
    if run_as != RunAsKind::CustomRole {
        return Some("ProjectOwner".to_string());
    }
    role.into_iter()
        .flat_map(|role| role.rows.iter())
        .find(|row| !can_grant(row, holder))
        .map(|row| row.permission.clone())
}

/// A caller's own props in `project_id`: never OneUptime's own, or a master admin's
/// (`getOwnProps`).
fn own_props(props: &InteractionProps, project_id: &str) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(project_id.to_string()),
        is_root: false,
        is_master_admin: false,
        ..props.clone()
    }
}

/// Refuses a caller who may not `action` a workflow of `project_id` that runs as `run_as`
/// with `custom_role_id` (`assertMayAct`). A setting that cannot be read is held as Project
/// Owner; a custom role that is gone, or none, holds nobody back.
pub async fn assert_may_act(
    service: &PgService,
    run_as: Option<&Value>,
    custom_role_id: Option<&str>,
    project_id: &str,
    props: &InteractionProps,
    action: RunAsAction,
) -> Result<(), DbError> {
    if props.is_root {
        return Ok(());
    }
    let run_as = read_run_as(run_as).unwrap_or(RunAsKind::ProjectOwner);
    if run_as == RunAsKind::Default {
        return Ok(());
    }
    let mut role = None;
    if run_as == RunAsKind::CustomRole {
        if let Some(role_id) = custom_role_id {
            role = read_role(service, role_id, project_id).await?;
        }
        if role.is_none() {
            return Ok(());
        }
    }
    let refusal = act_refusal(action, run_as, role.as_ref().map(|role| role.name.as_str()));
    if RunAsGiver::of(props).is_none() {
        return Err(DbError::NotAuthorized(format!(
            "{refusal} {GIVER_ONLY_MESSAGE}"
        )));
    }
    match find_missing_permission(run_as, role.as_ref(), &own_props(props, project_id)) {
        Some(_) => Err(DbError::NotAuthorized(refusal)),
        None => Ok(()),
    }
}

/// Records `giver` as the giver of each of `workflow_ids`, now (`WorkflowService
/// .recordRunAsGiven`): its columns alone, as Node writes them without hooks, leaving the
/// workflow's update date where it was (`updateColumnsByIdWithoutHooks`,
/// `skipUpdateDateColumn`).
pub async fn record_run_as_given(
    pool: &PgPool,
    workflow_ids: &[String],
    giver: &RunAsGiver,
) -> Result<(), sqlx::Error> {
    let (user_id, api_key_id) = giver.given_by();
    for workflow_id in workflow_ids {
        sqlx::query(
            "UPDATE \"Workflow\" SET \"runAsGivenByUserId\" = $1::uuid, \
             \"runAsGivenByApiKeyId\" = $2::uuid, \"runAsGivenAt\" = $3 WHERE \"_id\" = $4::uuid",
        )
        .bind(user_id)
        .bind(api_key_id)
        .bind(Utc::now().trunc_subsecs(3))
        .bind(workflow_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A value JavaScript reads as given: one that is there and not empty.
fn given(value: Option<&str>) -> Option<&str> {
    value.filter(|value| !value.is_empty())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}
