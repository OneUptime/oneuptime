//! Hooks for `CodeRepository` (Node's `CodeRepositoryService.assertMayWriteWhatRunnersRun`):
//! who may set what a project's Runner runs for a repository.
//!
//! A repository's setup, build and test commands run on one of the project's own Runners, with
//! that Runner's access, and the Runner it picks decides which. The columns' create lists are the
//! table's, so that whoever may connect a repository may create it with no commands and no Runner
//! of its own - a client that sends every column it read sends them empty. A create that sets a
//! command, or picks a Runner, takes what writing those columns on an update takes: their update
//! list (Project Owner, Project Admin, Runbook Admin, Edit Runbook), as writing a runbook step that
//! runs does.

use crate::column_writers::{column_permissions, holds_column_permission, permission_titles};
use crate::runner::is_kubernetes_agent_runner_row;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DatabaseRequestType, DbError, DeleteBy, HookContext, InteractionProps,
    ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

/// The columns whose value a Runner of the project's own runs (`CODE_REPOSITORY_COMMAND_COLUMNS`).
pub const CODE_REPOSITORY_COMMAND_COLUMNS: &[&str] =
    &["setupCommand", "buildCommand", "testCommand"];

/// The columns that pick the Runner AI works in a repository on (`CODE_REPOSITORY_RUNNER_COLUMNS`).
pub const CODE_REPOSITORY_RUNNER_COLUMNS: &[&str] = &["runnerId", "runner", "isGlobalRunnerPicked"];

/// Refusal when a repository picks an in-cluster Kubernetes agent Runner
/// (`KUBERNETES_AGENT_RUNNER_FOR_CODE_MESSAGE`).
pub const KUBERNETES_AGENT_RUNNER_FOR_CODE_MESSAGE: &str = "This Runner is the in-cluster Runner the Kubernetes agent chart installed. It runs kubectl for its own cluster only and never works in a code repository, so a repository cannot pick it. Pick another of your Runners, or none for a global Runner.";

/// Refusal when a repository references a GitHub App installation not bound to its project
/// (`GitHubInstallationBinding.assertInstallationBoundToProject`).
pub const GITHUB_INSTALLATION_NOT_BOUND_MESSAGE: &str = "This GitHub App installation is not connected to this project. Please connect the repository from Project Settings using the GitHub App.";

/// Whether AI works in a code repository of the project `project_id` on its Runner `runner_id`
/// (`CodeRepositoryRunnerChoice.doesRunnerWorkInARepository`): a repository picks it, or it is
/// the project's default Runner and a repository that picks no Runner, a global one neither,
/// follows it. One that may no longer run runbooks is no default. Not asked for the Kubernetes
/// agent's Runner, which does no code work whatever picks it.
pub async fn does_runner_work_in_a_repository(
    pool: &PgPool,
    project_id: Uuid,
    runner_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1
               FROM "CodeRepository" repository
               WHERE repository."projectId" = $1
                 AND repository."deletedAt" IS NULL
                 AND (
                     repository."runnerId" = $2
                     OR (
                         repository."runnerId" IS NULL
                         AND repository."isGlobalRunnerPicked" IS NOT TRUE
                         AND EXISTS (
                             SELECT 1
                             FROM "Runner" runner
                             WHERE runner."_id" = $2
                               AND runner."isProjectDefault" = TRUE
                               AND runner."isGlobalRunner" IS NOT TRUE
                               AND runner."canRunRunbooks" IS NOT FALSE
                               AND runner."deletedAt" IS NULL
                         )
                     )
                 )
           )"#,
    )
    .bind(project_id)
    .bind(runner_id)
    .fetch_one(pool)
    .await
}

/// Whether a command column's value is a command (`isCommandSet`): text that is not blank, or any
/// other value but none.
fn is_command_set(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    }
}

/// Whether a write sets any of a repository's commands (`setsCommand`).
pub fn sets_command(data: &PgRow) -> bool {
    CODE_REPOSITORY_COMMAND_COLUMNS
        .iter()
        .any(|column| is_command_set(data.get(*column)))
}

/// Whether a write picks a Runner (`picksRunner`): an id, or a relation naming one.
pub fn picks_runner(data: &PgRow) -> bool {
    ["runnerId", "runner"]
        .iter()
        .any(|column| match data.get(*column) {
            None | Some(Value::Null) => false,
            Some(Value::String(text)) => !text.trim().is_empty(),
            Some(Value::Object(record))
                if record.contains_key("_id") || record.contains_key("id") =>
            {
                relation_id::read(&Value::Object(record.clone()))
                    .is_some_and(|id| !id.trim().is_empty())
            }
            Some(_) => true,
        })
}

/// Whether a write touches ANY command or runner column (`writesRunnerWork`), including clearing
/// a column to `null` or `""`.
pub fn writes_runner_work(data: &PgRow) -> bool {
    CODE_REPOSITORY_COMMAND_COLUMNS
        .iter()
        .chain(CODE_REPOSITORY_RUNNER_COLUMNS.iter())
        .any(|column| data.contains_key(*column))
}

/// Refusal for a default-permissions workflow attempting to write runner work columns
/// (`getDefaultWorkflowRunnerWorkRefusal`).
pub fn default_workflow_runner_work_refusal(is_create: bool) -> String {
    let verb = if is_create { "create" } else { "change" };
    format!(
        "Workflows that run with the default permissions don't change what the project's Runners run, so this step can't {verb} a code repository's setup, build or test commands or its Runner. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Edit Runbook or Runbook Admin as well as the repository's own permissions."
    )
}

/// What a refused create says (`getRunnerWorkRefusal`).
pub fn runner_work_refusal(
    sets_command: bool,
    picks_runner: bool,
    permission_titles: &str,
) -> String {
    let who = format!("You need one of these permissions: {permission_titles}.");
    if sets_command && picks_runner {
        return format!(
            "You may not set this repository's setup, build or test commands, or pick the Runner AI works in it on: they decide what runs on the project's Runners, with each Runner's own access, so writing them takes what writing a runbook step that runs takes. {who} Create the repository without commands and without a Runner of its own, or ask someone who holds one of these permissions to set them."
        );
    }
    if sets_command {
        return format!(
            "You may not set this repository's setup, build or test commands: a Runner of the project's own runs them, with its own access, so writing them takes what writing a runbook step that runs takes. {who} Create the repository without commands, or ask someone who holds one of these permissions to set them."
        );
    }
    format!(
        "You may not pick the Runner AI works in this repository on: it decides which of the project's Runners runs the repository's commands and OneUptime AI's, so picking it takes what writing a runbook step that runs takes. {who} Create the repository without a Runner of its own - it then works on the project's default Runner - or ask someone who holds one of these permissions to pick one."
    )
}

async fn is_workflow_raised(
    ctx: HookContext<'_>,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<bool, DbError> {
    if let (Some(wf_id), Some(wf_table)) = (props.workflow_id.as_deref(), find_table("Workflow")) {
        if Uuid::try_parse(wf_id).is_ok() {
            let mut query = Map::new();
            query.insert("_id".to_string(), Value::String(wf_id.to_string()));
            let mut select = Map::new();
            select.insert("runAs".to_string(), Value::Bool(true));
            let found = ctx
                .service
                .find_by(
                    wf_table,
                    query,
                    Some(&select),
                    None,
                    0,
                    1,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?;
            if let Some(row) = found.rows.first() {
                let run_as = row.get("runAs").and_then(Value::as_str).unwrap_or("");
                return Ok(matches!(run_as, "ProjectOwner" | "CustomRole"));
            }
        }
    }

    // Fallback when workflow_id is absent or no Workflow row exists (synthetic test props):
    // default workflows hold ProjectAdmin without ProjectOwner/RunbookAdmin/EditRunbook.
    let pid = project_id
        .map(str::to_ascii_lowercase)
        .or_else(|| props.normalized_tenant_id());
    if let Some(pid) = pid {
        if let Some(tenant) = props.user_tenant_access_permission.get(&pid) {
            let has_raised_perm = tenant.permissions.iter().any(|p| {
                !p.is_block_permission
                    && matches!(
                        p.permission.as_str(),
                        "ProjectOwner" | "RunbookAdmin" | "EditRunbook"
                    )
            });
            return Ok(has_raised_perm);
        }
    }
    Ok(false)
}

/// Refuses default-permissions workflows writing command or runner columns on create or update
/// (`CodeRepositoryService.assertWorkflowDoesNotWriteWhatRunnersRun`).
async fn assert_workflow_does_not_write_what_runners_run(
    ctx: HookContext<'_>,
    data: &PgRow,
    props: &InteractionProps,
    project_id: Option<&str>,
    is_create: bool,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin || props.user_type != UserType::Workflow {
        return Ok(());
    }
    let writes = if is_create {
        sets_command(data) || picks_runner(data)
    } else {
        writes_runner_work(data)
    };
    if !writes {
        return Ok(());
    }
    if is_workflow_raised(ctx, props, project_id).await? {
        return Ok(());
    }
    Err(DbError::NotAuthorized(
        default_workflow_runner_work_refusal(is_create),
    ))
}

/// A create that sets a command or picks a Runner, by somebody who may not write those columns on
/// an update, is refused (`assertMayWriteWhatRunnersRun`). OneUptime and a master admin are not
/// asked, as no column check asks them.
pub fn assert_may_write_what_runners_run(
    data: &PgRow,
    props: &InteractionProps,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let (writes_command, writes_runner) = (sets_command(data), picks_runner(data));
    if !writes_command && !writes_runner {
        return Ok(());
    }
    if holds_column_permission(
        props,
        project_id,
        "CodeRepository",
        "setupCommand",
        DatabaseRequestType::Update,
    ) {
        return Ok(());
    }
    Err(DbError::NotAuthorized(runner_work_refusal(
        writes_command,
        writes_runner,
        &permission_titles(&column_permissions(
            "CodeRepository",
            "setupCommand",
            DatabaseRequestType::Update,
        )),
    )))
}

fn is_in_cluster_kubernetes_runner(name: Option<&str>, host_info: Option<&Value>) -> bool {
    if is_kubernetes_agent_runner_row(name, host_info) {
        return true;
    }
    host_info
        .and_then(Value::as_object)
        .and_then(|host| host.get("kubernetes"))
        .and_then(Value::as_object)
        .and_then(|k8s| k8s.get("inCluster"))
        == Some(&Value::Bool(true))
}

/// Refuses picking an in-cluster Kubernetes agent Runner for a code repository
/// (`CodeRepositoryService.assertRunnerCanWorkInRepositories`).
async fn assert_runner_can_work_in_repositories(
    ctx: HookContext<'_>,
    data: &PgRow,
) -> Result<(), DbError> {
    let Some(runner_table) = find_table("Runner") else {
        return Ok(());
    };
    let mut runner_ids = BTreeSet::new();
    for key in ["runnerId", "runner"] {
        if let Some(id) = data.get(key).and_then(relation_id::read) {
            let trimmed = id.trim().to_string();
            if Uuid::try_parse(&trimmed).is_ok() {
                runner_ids.insert(trimmed);
            }
        }
    }
    for runner_id in runner_ids {
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(runner_id));
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("name".to_string(), Value::Bool(true));
        select.insert("hostInfo".to_string(), Value::Bool(true));
        let found = ctx
            .service
            .find_by(
                runner_table,
                query,
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?;
        if let Some(runner) = found.rows.first() {
            let name = runner.get("name").and_then(Value::as_str);
            let host_info = runner.get("hostInfo");
            if is_in_cluster_kubernetes_runner(name, host_info) {
                return Err(DbError::BadData(
                    KUBERNETES_AGENT_RUNNER_FOR_CODE_MESSAGE.to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Verifies `Project.gitHubAppInstallationId == installation_id` for `project_id`, even for root
/// writes (`GitHubInstallationBinding.assertInstallationBoundToProject`).
async fn assert_installation_bound_to_project(
    ctx: HookContext<'_>,
    project_id: &str,
    installation_id: &str,
) -> Result<(), DbError> {
    let Some(project_table) = find_table("Project") else {
        return Err(DbError::BadData(
            GITHUB_INSTALLATION_NOT_BOUND_MESSAGE.to_string(),
        ));
    };
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(project_id.to_string()));
    query.insert(
        "gitHubAppInstallationId".to_string(),
        Value::String(installation_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    let found = ctx
        .service
        .find_by(
            project_table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData(
            GITHUB_INSTALLATION_NOT_BOUND_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn non_empty_installation_id(data: &PgRow) -> Option<String> {
    data.get("gitHubAppInstallationId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

#[derive(Debug, Clone)]
struct DeletedReposCarry {
    /// `(repo_id, project_id)` for deleted repos that held a `codeRepositoryConnectionId`.
    connected_repos: Vec<(String, String)>,
}

async fn delete_unused_connections(ctx: HookContext<'_>, project_id: &str) {
    let Some(conn_table) = find_table("CodeRepositoryConnection") else {
        return;
    };
    let Some(repo_table) = find_table("CodeRepository") else {
        return;
    };

    let mut conn_query = Map::new();
    conn_query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut conn_select = Map::new();
    conn_select.insert("_id".to_string(), Value::Bool(true));
    let connections = match ctx
        .service
        .find_by(
            conn_table,
            conn_query,
            Some(&conn_select),
            None,
            0,
            1_000,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                error = %err,
                "Could not list CodeRepositoryConnection rows for unused cleanup"
            );
            return;
        }
    };
    if connections.is_empty() {
        return;
    }

    let conn_ids: Vec<String> = connections
        .iter()
        .filter_map(|row| row.get("_id").and_then(relation_id::read))
        .collect();
    if conn_ids.is_empty() {
        return;
    }

    let mut used_query = Map::new();
    used_query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    used_query.insert(
        "codeRepositoryConnectionId".to_string(),
        json!({ "_type": "Includes", "value": conn_ids }),
    );
    let mut used_select = Map::new();
    used_select.insert("_id".to_string(), Value::Bool(true));
    used_select.insert("codeRepositoryConnectionId".to_string(), Value::Bool(true));
    let used_rows = match ctx
        .service
        .find_by(
            repo_table,
            used_query,
            Some(&used_select),
            None,
            0,
            1_000,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await
    {
        Ok(found) => found.rows,
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                error = %err,
                "Could not check used CodeRepositoryConnection rows"
            );
            return;
        }
    };
    let used_ids: BTreeSet<String> = used_rows
        .iter()
        .filter_map(|row| {
            row.get("codeRepositoryConnectionId")
                .and_then(relation_id::read)
                .map(|id| id.to_ascii_lowercase())
        })
        .collect();

    for conn_id in conn_ids {
        if used_ids.contains(&conn_id.to_ascii_lowercase()) {
            continue;
        }
        let Ok(uuid) = Uuid::try_parse(&conn_id) else {
            continue;
        };
        if let Err(err) = ctx
            .service
            .delete_by(conn_table, DeleteBy::by_id(uuid, InteractionProps::root()))
            .await
        {
            tracing::error!(
                connection_id = %conn_id,
                error = %err,
                "Could not delete unused CodeRepositoryConnection"
            );
        }
    }
}

/// `CodeRepository`'s hooks.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodeRepositoryHooks;

#[async_trait]
impl ModelHooks for CodeRepositoryHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        assert_workflow_does_not_write_what_runners_run(
            ctx,
            &create_by.data,
            &create_by.props,
            project_id.as_deref(),
            true,
        )
        .await?;
        assert_may_write_what_runners_run(
            &create_by.data,
            &create_by.props,
            project_id.as_deref(),
        )?;
        assert_runner_can_work_in_repositories(ctx, &create_by.data).await?;

        if let Some(installation_id) = non_empty_installation_id(&create_by.data) {
            let Some(pid) = project_id.as_deref() else {
                return Err(DbError::BadData(
                    "A project is required to connect a GitHub App installation to a repository."
                        .to_string(),
                ));
            };
            assert_installation_bound_to_project(ctx, pid, &installation_id).await?;
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let project_id = update_by.props.normalized_tenant_id();
        assert_workflow_does_not_write_what_runners_run(
            ctx,
            &update_by.data,
            &update_by.props,
            project_id.as_deref(),
            false,
        )
        .await?;
        assert_runner_can_work_in_repositories(ctx, &update_by.data).await?;

        if let Some(installation_id) = non_empty_installation_id(&update_by.data) {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("projectId".to_string(), Value::Bool(true));
            let repos = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            for repo in &repos {
                let Some(pid) = repo.get("projectId").and_then(relation_id::read) else {
                    return Err(DbError::BadData(
                        "A project is required to connect a GitHub App installation to a repository."
                            .to_string(),
                    ));
                };
                assert_installation_bound_to_project(ctx, &pid, &installation_id).await?;
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("codeRepositoryConnectionId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let connected_repos: Vec<(String, String)> = rows
            .into_iter()
            .filter_map(|row| {
                let _conn_id = row
                    .get("codeRepositoryConnectionId")
                    .and_then(relation_id::read)?;
                let repo_id = row.get("_id").and_then(relation_id::read)?;
                let project_id = row.get("projectId").and_then(relation_id::read)?;
                Some((repo_id, project_id))
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(DeletedReposCarry { connected_repos }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if deleted_ids.is_empty() {
            return Ok(());
        }
        let Some(carry) = on_delete.carry_forward.take::<DeletedReposCarry>() else {
            return Ok(());
        };
        let deleted_set: BTreeSet<String> = deleted_ids
            .iter()
            .map(|id| id.to_string().to_ascii_lowercase())
            .collect();
        let project_ids: BTreeSet<String> = carry
            .connected_repos
            .into_iter()
            .filter(|(repo_id, _)| deleted_set.contains(&repo_id.to_ascii_lowercase()))
            .map(|(_, pid)| pid)
            .collect();
        for project_id in project_ids {
            delete_unused_connections(ctx, &project_id).await;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn data(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn a_create_that_leaves_commands_and_runner_empty_writes_nothing_a_runner_runs() {
        for empty in [
            json!({}),
            json!({ "setupCommand": "", "buildCommand": "  ", "testCommand": null }),
            json!({ "runnerId": null, "runner": { "_id": "" } }),
        ] {
            let empty = data(empty);
            assert!(!sets_command(&empty) && !picks_runner(&empty), "{empty:?}");
        }
        assert!(sets_command(&data(json!({ "buildCommand": "make" }))));
        assert!(picks_runner(&data(json!({
            "runner": { "_id": "7f1f5a1e-2c3b-4d5e-8f90-a1b2c3d4e5f6" }
        }))));
        assert!(picks_runner(&data(json!({ "runnerId": "x" }))));
    }

    #[test]
    fn the_refusal_says_what_was_refused() {
        assert!(runner_work_refusal(true, false, "Project Owner")
            .starts_with("You may not set this repository's setup, build or test commands: "));
        assert!(runner_work_refusal(false, true, "Project Owner")
            .starts_with("You may not pick the Runner AI works in this repository on: "));
        assert!(runner_work_refusal(true, true, "Project Owner")
            .contains("or pick the Runner AI works in it on"));
    }
}
