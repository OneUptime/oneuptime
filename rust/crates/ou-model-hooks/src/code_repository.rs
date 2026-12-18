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
use async_trait::async_trait;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CreateBy, DatabaseRequestType, DbError, HookContext, InteractionProps, ModelHooks, OnCreate,
    PgRow,
};
use serde_json::Value;

/// The columns whose value a Runner of the project's own runs (`CODE_REPOSITORY_COMMAND_COLUMNS`).
pub const CODE_REPOSITORY_COMMAND_COLUMNS: &[&str] =
    &["setupCommand", "buildCommand", "testCommand"];

/// The columns that pick the Runner AI works in a repository on (`CODE_REPOSITORY_RUNNER_COLUMNS`).
pub const CODE_REPOSITORY_RUNNER_COLUMNS: &[&str] = &["runnerId", "runner", "isGlobalRunnerPicked"];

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

/// `CodeRepository`'s hooks.
#[derive(Debug, Default, Clone, Copy)]
pub struct CodeRepositoryHooks;

#[async_trait]
impl ModelHooks for CodeRepositoryHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let project_id = create_by
            .data
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| create_by.props.normalized_tenant_id());
        assert_may_write_what_runners_run(
            &create_by.data,
            &create_by.props,
            project_id.as_deref(),
        )?;
        Ok(OnCreate::new(create_by))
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
