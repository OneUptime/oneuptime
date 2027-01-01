//! Who may change a workflow that runs with more than the default permissions (Node's
//! `WorkflowRunAsAuthority`), by what a caller may hand on
//! (`TeamPermissionService.canGrantEveryPermission`, `assertCanGrantPermission`).
//!
//! A workflow runs with the permissions of whoever chose what it runs as: a person, or one of
//! the project's API keys, its giver. Project Owner is held by a Project Owner; a custom role by
//! someone who holds every permission the role gives a workflow, at the same or a broader
//! scope, and no block of theirs takes a part of one. Changing such a workflow, or one of its
//! variables, takes the same, and whoever does becomes its giver. For a run, its giver still has to
//! hold what it runs as, where a block counts for the permission it names alone: a workflow that
//! was set before a block counted for more goes on.

use chrono::{DateTime, SubsecRound, Utc};
use ou_config::each_once;
use ou_db_pg::grant_ceiling;
use ou_db_pg::{
    find_table, holds_project_wide, DbError, InteractionProps, PermissionScope, PgService,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::js::js_trim;
use crate::principal::{RunAsAudit, RunAsGrant, RunAsKind, RunPrincipal};
use crate::types::{WorkflowError, WorkflowRunAs};

/// `WORKFLOW_RUN_AS_GIVER_ONLY_MESSAGE`.
pub const GIVER_ONLY_MESSAGE: &str = "Only a person, or one of this project's API keys, can choose what a workflow runs as, or change a workflow that runs with more than the default permissions, because the workflow runs with their permissions. A workflow's steps and the master API key can't.";

/// `WORKFLOW_RUN_AS_OWNER_REFUSED_MESSAGE`.
pub const OWNER_REFUSED_MESSAGE: &str =
    "Only a Project Owner can let a workflow run as Project Owner. Ask a Project Owner to choose it.";

/// `WORKFLOW_RUN_AS_ROLE_MISSING_MESSAGE`.
pub const ROLE_MISSING_MESSAGE: &str = "Pick the custom role this workflow runs as.";

/// `WORKFLOW_RUN_AS_ROLE_NOT_FOUND_MESSAGE`.
pub const ROLE_NOT_FOUND_MESSAGE: &str =
    "That custom role isn't one of this project's. Pick one of the project's custom roles.";

/// `WORKFLOW_RUN_AS_UNKNOWN_MESSAGE`.
pub const UNKNOWN_RUN_AS_MESSAGE: &str = "Run As is one of: Default, ProjectOwner, CustomRole.";

/// `getWorkflowRunAsRoleRefusedMessage`.
pub fn role_refused_message(role_name: &str, permission: &str) -> String {
    let title = grant_ceiling::permission_title_for_sentence(permission);
    format!(
        "You can't let this workflow run as \"{role_name}\": the role has {title}, and your own access doesn't include that permission at the same or a broader scope."
    )
}

/// Finds every `global.variables` / `global.variables.<name>` reference in `graph` in the order
/// first seen (matching Node's `findGlobalVariableReferences`).
pub fn find_global_variable_references(graph: Option<&Value>) -> Vec<String> {
    let Some(graph) = graph.filter(|v| v.is_object()) else {
        return Vec::new();
    };
    let Ok(text) = serde_json::to_string(graph) else {
        return Vec::new();
    };
    let needle = "global.variables";
    each_once(text.match_indices(needle).map(|(idx, _)| {
        let rest = &text[idx + needle.len()..];
        if let Some(after_dot) = rest.strip_prefix('.') {
            let end = after_dot
                .find(|c: char| {
                    c.is_whitespace()
                        || matches!(c, '.' | '{' | '}' | '"' | '\'' | '\\' | '[' | ']')
                })
                .unwrap_or(after_dot.len());
            after_dot[..end].to_string()
        } else {
            String::new()
        }
    }))
}

/// Refuses a graph of a raised workflow that references the project's global variables
/// (`WorkflowService.assertNoGlobalVariables`).
pub fn assert_no_global_variables(
    run_as: RunAsKind,
    custom_role_name: Option<&str>,
    graph: Option<&Value>,
) -> Result<(), DbError> {
    if run_as == RunAsKind::Default {
        return Ok(());
    }
    let names = find_global_variable_references(graph);
    if names.is_empty() {
        return Ok(());
    }
    let concrete: Vec<String> = names
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(|name| format!("{{{{global.variables.{name}}}}}"))
        .collect();
    let named = if concrete.is_empty() {
        String::new()
    } else {
        format!(" ({})", concrete.join(", "))
    };
    Err(DbError::BadData(format!(
        "A workflow that runs as {} can't use the project's global variables{named}, because anyone who can edit workflow variables can change them. Add the values it needs as this workflow's own variables and use {{{{local.variables...}}}} instead.",
        describe(run_as, custom_role_name)
    )))
}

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
    /// Decides what a run of it asks for approval.
    Decide,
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

/// The line the log of a run says as what it acts, when that is more than the default, and whose
/// permissions those are (`getWorkflowRunAsRunLogLine`).
pub(crate) fn run_line(run_as: RunAsKind, audit: &RunAsAudit) -> String {
    let runs_as = describe(run_as, audit.custom_role_name.as_deref());
    let name = js_trim(audit.given_by_name.as_deref().unwrap_or_default());
    let giver = match (audit.given_by_api_key_id.is_some(), name) {
        (true, "") => "an API key".to_string(),
        (true, name) => format!("the API key \"{name}\""),
        (false, "") => "a person".to_string(),
        (false, name) => name.to_string(),
    };
    format!("Running as {runs_as}, with the permissions {giver} gave this workflow.")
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
        RunAsAction::Decide => format!(
            "This workflow runs as {runs_as}, so only {holders} can approve or reject its requests."
        ),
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
pub(crate) async fn find_all(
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
/// its holder owns (`isRolePermissionGivenToApiKeys`), or to labels that are all deleted; its
/// labels, lower-cased, sorted and each once, only when it is scoped to labels (`getCopyScope`).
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
        if label_ids.is_empty() {
            return None;
        }
    }
    Some(UserPermission {
        label_ids,
        scope: Some(scope),
        ..UserPermission::allow(permission)
    })
}

/// Whether a caller holds Project Owner at every scope, with no block of it
/// (`holdsUnblockedProjectOwner`): for a holder's own props, never OneUptime's or a master
/// admin's (`getOwnProps`), whether it may hand on every permission
/// (`canGrantEveryPermission`).
fn holds_unblocked_project_owner(props: &InteractionProps) -> bool {
    props
        .normalized_tenant_id()
        .is_some_and(|project| grant_ceiling::holds_unblocked_project_owner(props, &project))
}

/// The permissions a caller must hold across the whole project to create a workflow that runs
/// with the default permissions, or to choose those permissions for one
/// (`DEFAULT_GIVE_PERMISSIONS`): the permissions that create or edit workflows.
const DEFAULT_GIVE_PERMISSIONS: [&str; 8] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "WorkflowAdmin",
    "CreateWorkflow",
    "EditWorkflow",
    "CreateAllOperationalResources",
    "EditAllOperationalResources",
];

/// The permissions a caller must hold across the whole project to change a workflow that runs
/// with the default permissions, read its trigger keys, or run one step of it on its own
/// (`DEFAULT_CHANGE_PERMISSIONS`).
const DEFAULT_CHANGE_PERMISSIONS: [&str; 5] = [
    "ProjectOwner",
    "ProjectAdmin",
    "WorkflowAdmin",
    "EditWorkflow",
    "EditAllOperationalResources",
];

/// The permissions accepted by [`assert_may_act`] for `RunAsAction::ChangeVariable` on a
/// workflow that runs with the default permissions.
const DEFAULT_CHANGE_VARIABLE_PERMISSIONS: [&str; 9] = [
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "WorkflowAdmin",
    "EditWorkflow",
    "EditAllOperationalResources",
    "CreateWorkflowVariable",
    "EditWorkflowVariable",
    "DeleteWorkflowVariable",
];

/// Why a caller may not choose the default permissions for a workflow
/// (`getWorkflowRunAsDefaultGiveRefusedMessage`).
pub const DEFAULT_GIVE_REFUSED_MESSAGE: &str = "A workflow that runs with the project's default permissions acts on every record of the project, so choosing that for one takes a permission that builds workflows across the whole project - Project Owner, Project Admin, Project Member, Workflow Admin, Create Workflow or Edit Workflow - with no label scope, owned-only scope or team block narrowing it.";

/// Why a caller may not change a workflow that runs with the default permissions, or one of its
/// variables (`getWorkflowRunAsDefaultChangeRefusedMessage`).
pub const DEFAULT_CHANGE_REFUSED_MESSAGE: &str = "A workflow that runs with the project's default permissions acts on every record of the project, so changing it, or one of its variables, takes a permission that edits workflows across the whole project - Project Owner, Project Admin, Workflow Admin or Edit Workflow - with no label scope, owned-only scope or team block narrowing it.";

/// Whether `props` holds one of `accepted` across the whole of `project_id`, with no block the
/// project's teams place on it (`holdsUnblockedProjectWide`). OneUptime's own writes and a master
/// admin do; a workflow's own steps do not. A grant narrowed to some labels, or to what its
/// holder owns, reaches only those records, while a workflow that runs with the default
/// permissions acts on every record of the project: such a grant may not author one.
pub fn holds_unblocked_project_wide(
    props: &InteractionProps,
    project_id: &str,
    accepted: &[&str],
) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    if props.user_type == UserType::Workflow {
        return false;
    }
    let own = own_props(props, project_id);
    if own
        .tenant_access(project_id)
        .is_some_and(|access| access.is_sso_sign_in_awaited)
    {
        return false;
    }
    if !grant_ceiling::caller_rows(&own, project_id, true).is_empty() {
        return false;
    }
    holds_project_wide(
        &grant_ceiling::caller_rows(&own, project_id, false),
        accepted,
    )
}

/// What a caller lacks to have a workflow run as `run_as` from now on, if anything: Project Owner,
/// or the first permission of a custom role that is not theirs to hand on, and which block is in
/// the way, if one is. `holder` is a caller's own props (`getOwnProps`).
fn find_not_theirs_to_give(
    run_as: RunAsKind,
    role: Option<&RunAsRole>,
    holder: &InteractionProps,
) -> Option<(String, String)> {
    let owner = [UserPermission::allow("ProjectOwner")];
    let rows: &[UserPermission] = match run_as {
        RunAsKind::Default => &[],
        RunAsKind::ProjectOwner => &owner,
        RunAsKind::CustomRole => role.map(|role| role.rows.as_slice()).unwrap_or_default(),
    };
    rows.iter().find_map(|row| {
        let (permission, labels) = (&row.permission, &row.label_ids);
        let weighed =
            grant_ceiling::weigh_team_permission(holder, permission, row.scope, labels, None);
        weighed.err().map(|block| (permission.clone(), block))
    })
}

/// The permission a holder lacks for what a workflow was given to run as to go on, if one
/// (`findMissingPermission`): Project Owner for Project Owner; for a custom role, the first of
/// its rows the holder does not hold, or that a block of the same permission takes from them.
/// `holder` is a caller's own props (`getOwnProps`).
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
        .find(|row| {
            let (permission, labels) = (&row.permission, &row.label_ids);
            !grant_ceiling::still_holds_what_they_gave(holder, permission, row.scope, labels)
        })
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

/// Refuses `props` giving a workflow of `project_id` this Run As (`WorkflowRunAsAuthority.assertMayGive`),
/// returning the resolved custom role when `run_as == CustomRole`.
pub async fn assert_may_give(
    service: &PgService,
    run_as: Option<&Value>,
    custom_role_id: Option<&str>,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Option<RunAsRole>, DbError> {
    let run_as =
        read_run_as(run_as).ok_or_else(|| DbError::BadData(UNKNOWN_RUN_AS_MESSAGE.to_string()))?;
    if run_as == RunAsKind::Default {
        // A workflow that runs with the default permissions acts on every record of the project,
        // so whoever chooses those permissions for it must reach the whole project too
        // (`assertMayGive`), with no label scope, owned-only scope or team block narrowing them.
        if !holds_unblocked_project_wide(props, project_id, &DEFAULT_GIVE_PERMISSIONS) {
            return Err(DbError::NotAuthorized(
                DEFAULT_GIVE_REFUSED_MESSAGE.to_string(),
            ));
        }
        return Ok(None);
    }
    let role = if run_as == RunAsKind::CustomRole {
        let role_id = custom_role_id
            .filter(|id| !id.is_empty())
            .ok_or_else(|| DbError::BadData(ROLE_MISSING_MESSAGE.to_string()))?;
        let loaded = read_role(service, role_id, project_id)
            .await?
            .ok_or_else(|| DbError::BadData(ROLE_NOT_FOUND_MESSAGE.to_string()))?;
        Some(loaded)
    } else {
        None
    };
    if RunAsGiver::of(props).is_none() {
        return Err(DbError::NotAuthorized(GIVER_ONLY_MESSAGE.to_string()));
    }
    if let Some((missing, block)) =
        find_not_theirs_to_give(run_as, role.as_ref(), &own_props(props, project_id))
    {
        let message = if run_as == RunAsKind::ProjectOwner {
            OWNER_REFUSED_MESSAGE.to_string()
        } else {
            role_refused_message(role.as_ref().map_or("", |r| r.name.as_str()), &missing)
        };
        return Err(DbError::NotAuthorized(grant_ceiling::naming_the_block(
            &message, &block,
        )));
    }
    Ok(role)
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
        // Anyone the workflow's own permissions let run or decide keeps running it: a full run
        // authors no steps. Changing it, running a single step with pinned outputs, or changing
        // one of its variables takes an unblocked project-wide holder (`assertMayAct`).
        let accepted: Option<&[&str]> = match action {
            RunAsAction::Change => Some(&DEFAULT_CHANGE_PERMISSIONS),
            RunAsAction::ChangeVariable => Some(&DEFAULT_CHANGE_VARIABLE_PERMISSIONS),
            RunAsAction::Run | RunAsAction::Decide => None,
        };
        if let Some(accepted) = accepted {
            if !holds_unblocked_project_wide(props, project_id, accepted) {
                return Err(DbError::NotAuthorized(
                    DEFAULT_CHANGE_REFUSED_MESSAGE.to_string(),
                ));
            }
        }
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
    let holder = own_props(props, project_id);
    let refused = match action {
        // Whoever changes what it does is its giver from then on.
        RunAsAction::Change | RunAsAction::ChangeVariable => {
            find_not_theirs_to_give(run_as, role.as_ref(), &holder).map(|(_, block)| block)
        }
        RunAsAction::Run | RunAsAction::Decide => {
            find_missing_permission(run_as, role.as_ref(), &holder).map(|_| String::new())
        }
    };
    refused.map_or(Ok(()), |block| {
        Err(DbError::NotAuthorized(grant_ceiling::naming_the_block(
            &refusal, &block,
        )))
    })
}

/// Refuses a run of a workflow of `project_id` that acts as `caller` starting, with its Run
/// Workflow step, one that runs as `child`, called `child_name`
/// (`WorkflowRunAsAuthority.assertMayStart`). One that runs as the default is started by any
/// workflow, and a caller that runs as the default starts no other: anyone who may edit
/// workflows decides what it does. A raised one starts another only when it holds what that
/// one runs as, weighed as a person's or an API key's access is: whoever may change the caller
/// decides what the other is started with, and holds only the caller's permissions.
pub fn assert_may_start(
    project_id: &str,
    caller: &WorkflowRunAs,
    child: &WorkflowRunAs,
    child_name: Option<&str>,
) -> Result<(), WorkflowError> {
    let (run_as, role) = match child {
        WorkflowRunAs::Default => return Ok(()),
        WorkflowRunAs::ProjectOwner => (RunAsKind::ProjectOwner, None),
        WorkflowRunAs::CustomRole {
            role_id,
            role_name,
            permissions,
        } => {
            let role = RunAsRole {
                id: role_id.clone(),
                name: role_name.clone().unwrap_or_default(),
                rows: permissions.clone(),
            };
            (RunAsKind::CustomRole, Some(role))
        }
    };
    if caller.is_raised() {
        let run = RunPrincipal {
            project_id: project_id.to_string(),
            ..RunPrincipal::default()
        };
        let holder = run.props(&grant_from_workflow_run_as(caller));
        if find_missing_permission(run_as, role.as_ref(), &holder).is_none() {
            return Ok(());
        }
    }
    let child = child_name.filter(|name| !name.is_empty()).map_or_else(
        || "The workflow this step starts".to_string(),
        |name| format!("\"{name}\""),
    );
    let runs_as = describe(run_as, role.as_ref().map(|role| role.name.as_str()));
    Err(WorkflowError::BadData(format!(
        "{child} runs as {runs_as}, which this workflow's own permissions don't include, so this workflow can't start it. Start it from a workflow that runs with the same permissions or more."
    )))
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

/// Converts a `TeamPermission` or `ApiKeyPermission` row (with optional `labels` array) into a
/// [`UserPermission`] including block and scope fields.
fn permission_row_to_user_permission(row: &Map<String, Value>) -> Option<UserPermission> {
    let permission = row
        .get("permission")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())?;
    let is_block = row.get("isBlockPermission") == Some(&Value::Bool(true));
    let scope = match row.get("scope").and_then(Value::as_str) {
        Some("Owned") => Some(PermissionScope::Owned),
        Some("Labels") => Some(PermissionScope::Labels),
        Some("All") => Some(PermissionScope::All),
        _ => None,
    };
    let mut label_ids: Vec<String> = row
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|label| {
            label
                .as_str()
                .or_else(|| label.get("_id").and_then(Value::as_str))
        })
        .filter(|id| !id.is_empty())
        .map(str::to_lowercase)
        .collect();
    label_ids.sort();
    label_ids.dedup();
    let effective_scope = if scope.is_none() && !label_ids.is_empty() {
        Some(PermissionScope::Labels)
    } else {
        scope
    };
    Some(UserPermission {
        permission: permission.to_string(),
        label_ids,
        is_block_permission: is_block,
        scope: effective_scope,
        team_id: row
            .get("teamId")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        team_name: None,
    })
}

/// Builds an [`InteractionProps`] holding `permissions` for `project_id` so
/// [`find_missing_permission`] evaluates them identically to a live request.
fn props_for_holder(
    project_id: &str,
    user_type: UserType,
    user_id: Option<String>,
    api_key_id: Option<String>,
    permissions: Vec<UserPermission>,
) -> InteractionProps {
    let project_key = project_id.to_lowercase();
    let mut props = InteractionProps {
        tenant_id: Some(project_key.clone()),
        user_type,
        user_id,
        api_key_id,
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: vec![project_key.clone()],
            global_permissions: vec!["Public".to_string(), "User".to_string()],
        }),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_key,
        UserTenantAccessPermission {
            permissions,
            ..UserTenantAccessPermission::default()
        },
    );
    props
}

/// Resolves what a workflow run acts as when it starts or resumes
/// (`WorkflowRunAsAuthority.resolveForRun`), checking that the person or project API key who
/// granted a raised `runAs` (`ProjectOwner` or `CustomRole`) still exists, is active/unexpired,
/// and still holds every permission required to grant it.
pub async fn resolve_for_run(
    pool: &PgPool,
    service: &PgService,
    project_id: &str,
    run_as_raw: Option<&Value>,
    custom_role_id: Option<&str>,
    given_by_user_id: Option<&str>,
    given_by_api_key_id: Option<&str>,
) -> Result<RunAsGrant, WorkflowError> {
    let Some(run_as) = read_run_as(run_as_raw) else {
        return Err(WorkflowError::NotAuthorized(
            "This workflow's Run As setting could not be read, so this run was stopped."
                .to_string(),
        ));
    };
    if run_as == RunAsKind::Default {
        return Ok(RunAsGrant::default());
    }

    let role = if run_as == RunAsKind::CustomRole {
        let role_id = custom_role_id.filter(|id| Uuid::parse_str(id).is_ok());
        let loaded = match role_id {
            Some(id) => read_role(service, id, project_id)
                .await
                .map_err(|e| WorkflowError::Internal(e.to_string()))?,
            None => None,
        };
        let Some(role) = loaded else {
            return Err(WorkflowError::NotAuthorized(
                "This workflow runs as a custom role that no longer exists, so this run was stopped. Choose a new role in the workflow's Settings."
                    .to_string(),
            ));
        };
        Some(role)
    } else {
        None
    };

    let role_name = role.as_ref().map(|r| r.name.as_str());
    let runs_as_desc = describe(run_as, role_name);
    let holders_desc = describe_holders(run_as, role_name);

    let giver_ctx = GiverResolveContext {
        pool,
        service,
        project_id,
        run_as,
        role: role.as_ref(),
        runs_as_desc: &runs_as_desc,
        holders_desc: &holders_desc,
    };

    let mut grant = if let Some(api_key_id) = given_by_api_key_id.filter(|s| !s.is_empty()) {
        resolve_api_key_giver(&giver_ctx, api_key_id).await?
    } else {
        resolve_person_giver(&giver_ctx, given_by_user_id.filter(|s| !s.is_empty())).await?
    };

    if let Some(role) = role {
        grant.custom_role_id = Some(role.id);
        grant.custom_role_name = Some(role.name);
        grant.role_permissions = role.rows;
    }
    Ok(grant)
}

struct GiverResolveContext<'a> {
    pool: &'a PgPool,
    service: &'a PgService,
    project_id: &'a str,
    run_as: RunAsKind,
    role: Option<&'a RunAsRole>,
    runs_as_desc: &'a str,
    holders_desc: &'a str,
}

async fn resolve_person_giver(
    ctx: &GiverResolveContext<'_>,
    user_id: Option<&str>,
) -> Result<RunAsGrant, WorkflowError> {
    let GiverResolveContext {
        pool,
        service,
        project_id,
        run_as,
        role,
        runs_as_desc,
        holders_desc,
    } = *ctx;
    let Some(uid) = user_id.filter(|id| Uuid::parse_str(id).is_ok()) else {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, but who gave it those permissions is no longer recorded. Have one of {holders_desc} save the workflow's Settings again."
        )));
    };
    let Ok(user_uuid) = Uuid::parse_str(uid) else {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, but the person who gave it those permissions could not be found."
        )));
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return Err(WorkflowError::NotAuthorized(
            "Invalid project ID.".to_string(),
        ));
    };

    type UserRow = (Option<String>, Option<String>, Option<bool>, Option<bool>);
    let user_row: Option<UserRow> = sqlx::query_as(
        "SELECT \"name\", \"email\", \"isBlocked\", \"isDisabled\" FROM \"User\" \
             WHERE \"_id\" = $1 AND \"deletedAt\" IS NULL",
    )
    .bind(user_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| WorkflowError::Internal(e.to_string()))?;

    let Some((name, email, is_blocked, is_disabled)) = user_row else {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, but the person who gave it those permissions is gone. Have one of {holders_desc} save the workflow's Settings again."
        )));
    };
    let giver_name = name
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| email.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or("the person")
        .to_string();

    let team_ids: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT \"teamId\"::text FROM \"TeamMember\" \
         WHERE \"userId\" = $1 AND \"projectId\" = $2 \
         AND \"hasAcceptedInvitation\" = true AND \"deletedAt\" IS NULL",
    )
    .bind(user_uuid)
    .bind(project_uuid)
    .fetch_all(pool)
    .await
    .map_err(|e| WorkflowError::Internal(e.to_string()))?;

    if team_ids.is_empty() {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, given by {giver_name}, who is no longer a member of this project. Have one of {holders_desc} save the workflow's Settings again."
        )));
    }

    if is_blocked == Some(true) || is_disabled == Some(true) {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, given by {giver_name}, whose account can no longer sign in. Have one of {holders_desc} save the workflow's Settings again."
        )));
    }

    let mut permissions: Vec<UserPermission> = Vec::new();
    let team_perm_query = object(json!({
        "projectId": project_id,
        "teamId": { "_type": "Includes", "value": team_ids },
    }));
    let team_perm_select = object(json!({
        "_id": true,
        "permission": true,
        "isBlockPermission": true,
        "scope": true,
        "teamId": true,
        "labels": { "_id": true },
    }));
    let team_perm_rows = find_all(
        service,
        "TeamPermission",
        &team_perm_query,
        &team_perm_select,
    )
    .await
    .map_err(|e| WorkflowError::Internal(e.to_string()))?;
    permissions.extend(
        team_perm_rows
            .iter()
            .filter_map(permission_row_to_user_permission),
    );

    if find_table("TeamCustomRole").is_some() {
        let tcr_query = object(json!({
            "projectId": project_id,
            "teamId": { "_type": "Includes", "value": team_ids },
        }));
        let tcr_select = object(json!({ "_id": true, "customRoleId": true }));
        let tcr_rows = find_all(service, "TeamCustomRole", &tcr_query, &tcr_select)
            .await
            .map_err(|e| WorkflowError::Internal(e.to_string()))?;
        let mut seen_roles = std::collections::BTreeSet::new();
        for tcr in tcr_rows {
            if let Some(cr_id) = tcr
                .get("customRoleId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                if seen_roles.insert(cr_id.to_string()) {
                    if let Some(cr) = read_role(service, cr_id, project_id)
                        .await
                        .map_err(|e| WorkflowError::Internal(e.to_string()))?
                    {
                        permissions.extend(cr.rows);
                    }
                }
            }
        }
    }

    let holder_props = props_for_holder(
        project_id,
        UserType::User,
        Some(uid.to_string()),
        None,
        permissions,
    );
    if let Some(missing) =
        find_missing_permission(run_as, role, &own_props(&holder_props, project_id))
    {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, given by {giver_name}, who no longer holds {missing}. Have one of {holders_desc} save the workflow's Settings again."
        )));
    }

    Ok(RunAsGrant {
        run_as,
        custom_role_id: None,
        custom_role_name: None,
        role_permissions: Vec::new(),
        given_by_user_id: Some(uid.to_string()),
        given_by_api_key_id: None,
        given_by_name: Some(giver_name),
    })
}

async fn resolve_api_key_giver(
    ctx: &GiverResolveContext<'_>,
    api_key_id: &str,
) -> Result<RunAsGrant, WorkflowError> {
    let GiverResolveContext {
        pool,
        service,
        project_id,
        run_as,
        role,
        runs_as_desc,
        holders_desc,
    } = *ctx;
    let Ok(key_uuid) = Uuid::parse_str(api_key_id) else {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, but the API key that gave it those permissions is invalid."
        )));
    };
    let Ok(project_uuid) = Uuid::parse_str(project_id) else {
        return Err(WorkflowError::NotAuthorized(
            "Invalid project ID.".to_string(),
        ));
    };

    let key_row: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT \"name\", \"expiresAt\" FROM \"ApiKey\" \
         WHERE \"_id\" = $1 AND \"projectId\" = $2 AND \"deletedAt\" IS NULL",
    )
    .bind(key_uuid)
    .bind(project_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| WorkflowError::Internal(e.to_string()))?;

    let Some((name, expires_at)) = key_row else {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, but the API key that gave it those permissions was deleted. Have one of {holders_desc} save the workflow's Settings again."
        )));
    };
    let key_name = name.unwrap_or_default();
    if expires_at.is_none_or(|exp| exp <= Utc::now()) {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, given by the API key \"{key_name}\", which has expired. Have one of {holders_desc} save the workflow's Settings again."
        )));
    }

    let mut permissions: Vec<UserPermission> = Vec::new();
    let perm_query = object(json!({
        "projectId": project_id,
        "apiKeyId": api_key_id,
    }));
    let perm_select = object(json!({
        "_id": true,
        "permission": true,
        "isBlockPermission": true,
        "labels": { "_id": true },
    }));
    let perm_rows = find_all(service, "ApiKeyPermission", &perm_query, &perm_select)
        .await
        .map_err(|e| WorkflowError::Internal(e.to_string()))?;
    permissions.extend(
        perm_rows
            .iter()
            .filter_map(permission_row_to_user_permission),
    );

    if find_table("ApiKeyCustomRole").is_some() {
        let acr_query = object(json!({
            "projectId": project_id,
            "apiKeyId": api_key_id,
        }));
        let acr_select = object(json!({ "_id": true, "customRoleId": true }));
        let acr_rows = find_all(service, "ApiKeyCustomRole", &acr_query, &acr_select)
            .await
            .map_err(|e| WorkflowError::Internal(e.to_string()))?;
        for acr in acr_rows {
            if let Some(cr_id) = acr
                .get("customRoleId")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
            {
                if let Some(cr) = read_role(service, cr_id, project_id)
                    .await
                    .map_err(|e| WorkflowError::Internal(e.to_string()))?
                {
                    permissions.extend(cr.rows);
                }
            }
        }
    }

    let holder_props = props_for_holder(
        project_id,
        UserType::Api,
        None,
        Some(api_key_id.to_string()),
        permissions,
    );
    if let Some(missing) =
        find_missing_permission(run_as, role, &own_props(&holder_props, project_id))
    {
        return Err(WorkflowError::NotAuthorized(format!(
            "This workflow runs as {runs_as_desc}, given by the API key \"{key_name}\", which no longer holds {missing}. Have one of {holders_desc} save the workflow's Settings again."
        )));
    }

    Ok(RunAsGrant {
        run_as,
        custom_role_id: None,
        custom_role_name: None,
        role_permissions: Vec::new(),
        given_by_user_id: None,
        given_by_api_key_id: Some(api_key_id.to_string()),
        given_by_name: Some(key_name),
    })
}

/// What a run that runs as `run_as` acts with, of no giver: for a caller whose own run checked
/// its giver, and for a store with no people to check.
pub fn grant_from_workflow_run_as(run_as: &WorkflowRunAs) -> RunAsGrant {
    match run_as {
        WorkflowRunAs::Default => RunAsGrant::default(),
        WorkflowRunAs::ProjectOwner => RunAsGrant {
            run_as: RunAsKind::ProjectOwner,
            ..RunAsGrant::default()
        },
        WorkflowRunAs::CustomRole {
            role_id,
            role_name,
            permissions,
        } => RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(role_id.clone()),
            custom_role_name: role_name.clone(),
            role_permissions: permissions.clone(),
            ..RunAsGrant::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_row_converts_allow_block_and_labels() {
        let row = object(json!({
            "permission": "ReadIncident",
            "isBlockPermission": false,
            "scope": "Labels",
            "labels": [{ "_id": "LBL-1" }, { "_id": "lbl-1" }, { "_id": "lbl-2" }]
        }));
        let parsed = permission_row_to_user_permission(&row);
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(p.permission, "ReadIncident");
            assert!(!p.is_block_permission);
            assert_eq!(p.scope, Some(PermissionScope::Labels));
            assert_eq!(p.label_ids, vec!["lbl-1".to_string(), "lbl-2".to_string()]);
        }
    }

    #[test]
    fn many_variables_are_named_in_a_time_in_line_with_their_number() {
        const MANY: usize = 300_000;
        let names = (0..MANY).map(|n| format!("{{{{global.variables.v{n}}}}}"));
        let graph = json!({ "nodes": [names.collect::<String>()] });
        let found = find_global_variable_references(Some(&graph));
        assert_eq!(found.len(), MANY);
        assert_eq!(found.first().map(String::as_str), Some("v0"));
    }

    #[test]
    fn a_runs_line_names_what_it_runs_as_and_whose_permissions_those_are() {
        let audit = |role: Option<&str>, key: Option<&str>, name: Option<&str>| RunAsAudit {
            custom_role_name: role.map(str::to_string),
            given_by_api_key_id: key.map(str::to_string),
            given_by_name: name.map(str::to_string),
            ..RunAsAudit::default()
        };
        let role = Some("Incident Bot");
        for (run_as, audit, line) in [
            (
                RunAsKind::ProjectOwner,
                audit(None, None, Some(" Ann Fox ")),
                "Running as Project Owner, with the permissions Ann Fox gave this workflow.",
            ),
            (
                RunAsKind::CustomRole,
                audit(role, None, None),
                "Running as the custom role \"Incident Bot\", with the permissions a person gave this workflow.",
            ),
            (
                RunAsKind::CustomRole,
                audit(role, Some("key-1"), Some("Terraform")),
                "Running as the custom role \"Incident Bot\", with the permissions the API key \"Terraform\" gave this workflow.",
            ),
            (
                RunAsKind::ProjectOwner,
                audit(None, Some("key-1"), None),
                "Running as Project Owner, with the permissions an API key gave this workflow.",
            ),
        ] {
            assert_eq!(run_line(run_as, &audit), line);
        }
    }

    #[test]
    fn find_missing_permission_checks_project_owner_and_custom_role() {
        let owner_props = props_for_holder(
            "proj-1",
            UserType::User,
            Some("u1".to_string()),
            None,
            vec![UserPermission::allow("ProjectOwner")],
        );
        assert!(find_missing_permission(
            RunAsKind::ProjectOwner,
            None,
            &own_props(&owner_props, "proj-1")
        )
        .is_none());

        let member_props = props_for_holder(
            "proj-1",
            UserType::User,
            Some("u2".to_string()),
            None,
            vec![UserPermission::allow("ProjectMember")],
        );
        assert_eq!(
            find_missing_permission(
                RunAsKind::ProjectOwner,
                None,
                &own_props(&member_props, "proj-1")
            ),
            Some("ProjectOwner".to_string())
        );

        let custom_role = RunAsRole {
            id: "r1".to_string(),
            name: "Incident Bot".to_string(),
            rows: vec![UserPermission {
                scope: Some(PermissionScope::All),
                ..UserPermission::allow("CreateIncident")
            }],
        };
        assert_eq!(
            find_missing_permission(
                RunAsKind::CustomRole,
                Some(&custom_role),
                &own_props(&member_props, "proj-1")
            ),
            Some("CreateIncident".to_string())
        );
        assert!(find_missing_permission(
            RunAsKind::CustomRole,
            Some(&custom_role),
            &own_props(&owner_props, "proj-1")
        )
        .is_none());
    }

    /// The project these checks read.
    const PROJECT: &str = "proj-1";

    /// A person of `PROJECT` holding `permissions`.
    fn caller(permissions: Vec<UserPermission>) -> InteractionProps {
        props_for_holder(
            PROJECT,
            UserType::User,
            Some("u1".to_string()),
            None,
            permissions,
        )
    }

    /// A service with no database behind it: the checks of the default permissions read no row.
    fn service() -> Result<PgService, sqlx::Error> {
        let pool = sqlx::PgPool::connect_lazy("postgres://nobody@127.0.0.1:1/none")?;
        Ok(PgService::new(
            std::sync::Arc::new(ou_db_pg::SqlxPgExecutor::new(pool, None)),
            ou_db_pg::PgServiceConfig::default(),
        ))
    }

    /// A grant narrowed to some labels builds workflows only on those labels, while a workflow
    /// that runs with the default permissions acts on every record of the project: the grant may
    /// not choose those permissions, change one that has them, or change its variables - though
    /// it may still hand on a custom role held at its own labels.
    #[tokio::test]
    async fn a_label_scoped_author_may_not_choose_or_change_the_default_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = service().map_err(|error| error.to_string())?;
        let default_value = json!("Default");
        let default = Some(&default_value);
        let on_team_a = ["team-a"];
        for permission in [
            "CreateWorkflow",
            "EditWorkflow",
            "WorkflowAdmin",
            "ProjectMember",
            "CreateAllOperationalResources",
            "EditAllOperationalResources",
        ] {
            let props = caller(vec![
                UserPermission::allow("ReadWorkflow"),
                UserPermission::allow(permission).with_labels(on_team_a),
            ]);
            let given = assert_may_give(&service, default, None, PROJECT, &props).await;
            assert!(
                matches!(given, Err(DbError::NotAuthorized(_))),
                "{permission} chose the default permissions: {given:?}"
            );
            for action in [RunAsAction::Change, RunAsAction::ChangeVariable] {
                let acted = assert_may_act(&service, default, None, PROJECT, &props, action).await;
                assert!(
                    matches!(acted, Err(DbError::NotAuthorized(_))),
                    "{permission} {action:?}: {acted:?}"
                );
            }
            // A custom role held at those same labels is still theirs to give.
            let role = RunAsRole {
                id: "role-1".to_string(),
                name: "Team A Bot".to_string(),
                rows: vec![UserPermission {
                    scope: Some(PermissionScope::Labels),
                    ..UserPermission::allow(permission).with_labels(on_team_a)
                }],
            };
            assert_eq!(
                find_missing_permission(
                    RunAsKind::CustomRole,
                    Some(&role),
                    &own_props(&props, PROJECT)
                ),
                None,
                "{permission} may not hand on a custom role held at its own labels"
            );
        }
        Ok(())
    }

    /// A grant held over what its holder owns, one the project's teams block, an awaited SSO
    /// session, or a workflow's own step reaches less than the whole project, so it may not
    /// choose or change the default permissions either.
    #[tokio::test]
    async fn an_owned_blocked_or_workflow_caller_may_not_choose_or_change_default(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = service().map_err(|error| error.to_string())?;
        let default_value = json!("Default");
        let default = Some(&default_value);
        let on_team_a = ["team-a"];
        for (who, permissions) in [
            (
                "owned",
                vec![UserPermission::allow("EditWorkflow").with_scope(PermissionScope::Owned)],
            ),
            (
                "owned project member",
                vec![UserPermission::allow("ProjectMember").with_scope(PermissionScope::Owned)],
            ),
            (
                "blocked",
                vec![
                    UserPermission::allow("EditWorkflow"),
                    UserPermission::block("DeleteMonitor"),
                ],
            ),
            (
                "blocked for a label",
                vec![
                    UserPermission::allow("WorkflowAdmin"),
                    UserPermission::block("WorkflowAdmin").with_labels(on_team_a),
                ],
            ),
            (
                "blocked variable editor",
                vec![
                    UserPermission::allow("EditWorkflowVariable"),
                    UserPermission::block("DeleteMonitor"),
                ],
            ),
            (
                "labelled project admin",
                vec![UserPermission::allow("ProjectAdmin")
                    .with_scope(PermissionScope::Labels)
                    .with_labels(on_team_a)],
            ),
        ] {
            let props = caller(permissions);
            let given = assert_may_give(&service, default, None, PROJECT, &props).await;
            assert!(
                matches!(given, Err(DbError::NotAuthorized(_))),
                "{who} chose the default permissions: {given:?}"
            );
            for action in [RunAsAction::Change, RunAsAction::ChangeVariable] {
                let acted = assert_may_act(&service, default, None, PROJECT, &props, action).await;
                assert!(
                    matches!(acted, Err(DbError::NotAuthorized(_))),
                    "{who} {action:?}: {acted:?}"
                );
            }
        }

        // A workflow step cannot author or change a default-permission workflow.
        let workflow_step = props_for_holder(
            PROJECT,
            UserType::Workflow,
            None,
            None,
            vec![
                UserPermission::allow("CreateWorkflow"),
                UserPermission::allow("EditWorkflow"),
                UserPermission::allow("WorkflowAdmin"),
            ],
        );
        assert!(matches!(
            assert_may_give(&service, default, None, PROJECT, &workflow_step).await,
            Err(DbError::NotAuthorized(_))
        ));
        for action in [RunAsAction::Change, RunAsAction::ChangeVariable] {
            assert!(matches!(
                assert_may_act(&service, default, None, PROJECT, &workflow_step, action).await,
                Err(DbError::NotAuthorized(_))
            ));
        }

        // A session awaiting SSO sign-in is refused as well.
        let mut sso_awaited = caller(vec![UserPermission::allow("WorkflowAdmin")]);
        if let Some(access) = sso_awaited.user_tenant_access_permission.get_mut(PROJECT) {
            access.is_sso_sign_in_awaited = true;
        }
        assert!(matches!(
            assert_may_give(&service, default, None, PROJECT, &sso_awaited).await,
            Err(DbError::NotAuthorized(_))
        ));
        Ok(())
    }

    /// A caller who builds workflows across the whole project, unblocked, keeps choosing the
    /// default permissions and changing a workflow that has them - as whoever deletes a custom
    /// role's workflows does - and a workflow member, even one limited to a label and blocked
    /// from editing operational resources, keeps running and approving one that has them: a run
    /// authors no step.
    #[tokio::test]
    async fn a_project_wide_author_still_chooses_and_changes_the_default_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = service().map_err(|error| error.to_string())?;
        let default_value = json!("Default");
        let default = Some(&default_value);
        for permission in [
            "ProjectOwner",
            "ProjectAdmin",
            "WorkflowAdmin",
            "EditWorkflow",
            "EditAllOperationalResources",
        ] {
            let props = caller(vec![UserPermission::allow(permission)]);
            assert_may_give(&service, default, None, PROJECT, &props)
                .await
                .map_err(|error| error.to_string())?;
            for action in [RunAsAction::Change, RunAsAction::ChangeVariable] {
                assert_may_act(&service, default, None, PROJECT, &props, action)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
        for permission in [
            "ProjectMember",
            "CreateWorkflow",
            "CreateAllOperationalResources",
        ] {
            let props = caller(vec![UserPermission::allow(permission)]);
            assert_may_give(&service, default, None, PROJECT, &props)
                .await
                .map_err(|error| error.to_string())?;
            // Create-only workflow permissions do not pass `RunAsAction::Change`.
            assert!(matches!(
                assert_may_act(
                    &service,
                    default,
                    None,
                    PROJECT,
                    &props,
                    RunAsAction::Change
                )
                .await,
                Err(DbError::NotAuthorized(_))
            ));
        }
        // A project-wide variable holder passes `ChangeVariable` on a default workflow.
        for permission in [
            "CreateWorkflowVariable",
            "EditWorkflowVariable",
            "DeleteWorkflowVariable",
        ] {
            let props = caller(vec![UserPermission::allow(permission)]);
            assert_may_act(
                &service,
                default,
                None,
                PROJECT,
                &props,
                RunAsAction::ChangeVariable,
            )
            .await
            .map_err(|error| error.to_string())?;
        }
        // A label-scoped ProjectMember + label-scoped EditWorkflow cannot edit a Default workflow,
        // and even a project-wide ProjectMember with only label-scoped EditWorkflow cannot pass
        // `RunAsAction::Change` on a Default workflow.
        let on_team_a = ["team-a"];
        let mixed = caller(vec![
            UserPermission::allow("ProjectMember"),
            UserPermission::allow("EditWorkflow").with_labels(on_team_a),
        ]);
        assert!(matches!(
            assert_may_act(
                &service,
                default,
                None,
                PROJECT,
                &mixed,
                RunAsAction::Change
            )
            .await,
            Err(DbError::NotAuthorized(_))
        ));

        let member = caller(vec![
            UserPermission::allow("WorkflowMember").with_labels(on_team_a),
            UserPermission::block("EditAllOperationalResources"),
        ]);
        for action in [RunAsAction::Run, RunAsAction::Decide] {
            assert_may_act(&service, default, None, PROJECT, &member, action)
                .await
                .map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}
