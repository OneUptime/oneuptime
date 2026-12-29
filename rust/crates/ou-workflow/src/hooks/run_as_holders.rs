//! What Node's `WorkflowService` holds to whoever holds what a workflow runs as, once a workflow
//! runs with more than the default permissions (`holdRunAsToItsHolders`, `onBeforeDelete`,
//! `hideTriggerKeysOfRaisedWorkflows`), composed after the workflow's own hooks
//! (`ou-model-hooks`' `WorkflowHooks`, which tidy what a write sends):
//!
//! - A workflow that runs as Project Owner or a custom role is changed - its steps, what it runs
//!   as, its name, its labels, archived, turned on - or deleted only by a person or a project API
//!   key that holds what it runs as now (`WorkflowRunAsAuthority.assertMayAct`): its steps act
//!   with those permissions. Anyone else who may edit it may only turn it off.
//! - What a workflow runs as is chosen one workflow at a time.
//! - Whoever saves its steps while it runs with more than the default gives it their
//!   permissions: it runs with theirs from then on, as long as they hold them.
//! - A workflow raised - to Project Owner or a custom role from less, or from one to another -
//!   gets new trigger keys in the same write: whoever saw its webhook URL or incoming email
//!   address before may not hold what it runs as now.
//! - Its trigger keys are read only by those who may change it.
//!
//! OneUptime's own reads and writes are its business.

use async_trait::async_trait;
use chrono::{SubsecRound, Utc};
use ou_db_pg::{
    DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind,
    PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::id_in;
use crate::principal::RunAsKind;
use crate::run_as::{self, RunAsAction, RunAsGiver};

/// `WorkflowService.RUN_AS_ONE_WORKFLOW_PROBLEM`.
pub const RUN_AS_ONE_WORKFLOW_PROBLEM: &str = "Choose what one workflow runs as at a time.";

/// A workflow's trigger keys, each the secret part of an address that starts it
/// (`TRIGGER_KEY_COLUMNS`): whoever has one decides when it runs and with what.
const TRIGGER_KEY_COLUMNS: [&str; 2] = ["webhookSecretKey", "incomingEmailSecretKey"];

/// The columns only OneUptime writes into a workflow's update (`ou-model-hooks`'
/// `SERVER_ONLY_WORKFLOW_COLUMNS`): the others are the ones its caller wrote
/// (`getColumnsWrittenByCaller`).
const SERVER_WRITTEN_COLUMNS: [&str; 11] = [
    "isWebhookSigningSecretSet",
    "graphRevision",
    "runAsGivenAt",
    "runAsGivenByUserId",
    "runAsGivenByUser",
    "runAsGivenByApiKeyId",
    "runAsGivenByApiKey",
    "webhookSecretKeyHash",
    "incomingEmailSecretKeyHash",
    "triggerId",
    "triggerArguments",
];

/// The names a write gives the custom role a workflow runs as (`RUN_AS_CUSTOM_ROLE_KEYS`).
const RUN_AS_CUSTOM_ROLE_KEYS: [&str; 2] = ["runAsCustomRoleId", "runAsCustomRole"];

/// The most rows one read takes (`LIMIT_MAX`).
const LIMIT_MAX: u32 = 10_000;

/// The hooks that hold a workflow that runs with more than the default permissions to those
/// who hold what it runs as (see the module).
#[derive(Debug, Default)]
pub struct WorkflowRunAsHooks;

impl WorkflowRunAsHooks {
    /// The hooks.
    pub fn new() -> Self {
        Self
    }
}

/// The settings of a workflow that say what it runs as.
const SETTING_COLUMNS: [&str; 4] = ["_id", "projectId", "runAs", "runAsCustomRoleId"];

fn setting_select() -> Map<String, Value> {
    SETTING_COLUMNS
        .iter()
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

/// Refuses `props` changing the workflow `row` says the settings of, unless they hold what it
/// runs as (`WorkflowRunAsAuthority.assertMayAct`): one that runs with the default permissions
/// asks for an author who reaches the whole project.
async fn assert_may_change(
    ctx: &HookContext<'_>,
    row: &PgRow,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project_id) = id_in(row, "projectId") else {
        return Ok(());
    };
    let role_id = id_in(row, "runAsCustomRoleId");
    run_as::assert_may_act(
        ctx.service,
        row.get("runAs"),
        role_id.as_deref(),
        &project_id,
        props,
        RunAsAction::Change,
    )
    .await
}

/// Whether a Run As written to `row` makes it run as more than the default where it did not,
/// or as more than the default in another way: another custom role, or Project Owner instead
/// of one (`changesWhatItRunsAs`). Choosing the same again - to give it your permissions once
/// its giver has left - changes nothing it does.
fn changes_what_it_runs_as(row: &PgRow, run_as: RunAsKind, custom_role_id: Option<&str>) -> bool {
    if !matches!(run_as, RunAsKind::ProjectOwner | RunAsKind::CustomRole) {
        return false;
    }
    if run_as::read_run_as(row.get("runAs")) != Some(run_as) {
        return true;
    }
    let held = id_in(row, "runAsCustomRoleId").unwrap_or_default();
    run_as == RunAsKind::CustomRole
        && !held.eq_ignore_ascii_case(custom_role_id.unwrap_or_default())
}

#[async_trait]
impl ModelHooks for WorkflowRunAsHooks {
    /// `giveRunAsOnCreate`, asked once the create has passed its permission checks: a workflow
    /// created with raised Run As is given its permissions only by a person or project API key
    /// who holds them (`assertMayGive`), and may not reference global variables. One created to
    /// run with the default permissions is created only by a caller who reaches the whole
    /// project, and is given no giver.
    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let props = on_create.create_by.props.clone();
        if props.is_root {
            return Ok(());
        }
        let run_as = run_as::read_run_as(on_create.create_by.data.get("runAs"))
            .unwrap_or(RunAsKind::ProjectOwner);
        let project_id = id_in(&on_create.create_by.data, "projectId")
            .or_else(|| props.normalized_tenant_id())
            .ok_or_else(|| {
                DbError::BadData(
                    "This workflow does not belong to a project, so it can't run with a project's permissions."
                        .to_string(),
                )
            })?;
        let custom_role_id = ou_db_pg::relation_id::read_consistent(
            &on_create.create_by.data,
            &RUN_AS_CUSTOM_ROLE_KEYS,
            "Run As Custom Role",
        )?;
        let role = run_as::assert_may_give(
            ctx.service,
            on_create.create_by.data.get("runAs"),
            custom_role_id.as_deref(),
            &project_id,
            &props,
        )
        .await?;
        // Nobody gives a workflow the default permissions: there are no permissions of theirs
        // for its steps to act with, so its giver columns stay empty.
        if run_as == RunAsKind::Default {
            return Ok(());
        }
        run_as::assert_no_global_variables(
            run_as,
            role.as_ref().map(|r| r.name.as_str()),
            on_create.create_by.data.get("graph"),
        )?;
        if let Some(giver) = RunAsGiver::of(&props) {
            let (user_id, api_key_id) = giver.given_by();
            let id = |id: Option<&str>| id.map_or(Value::Null, |id| Value::String(id.to_string()));
            let data = &mut on_create.create_by.data;
            data.insert("runAsGivenByUserId".to_string(), id(user_id));
            data.insert("runAsGivenByApiKeyId".to_string(), id(api_key_id));
            data.insert(
                "runAsGivenAt".to_string(),
                Value::String(Utc::now().trunc_subsecs(3).to_rfc3339()),
            );
        }
        Ok(())
    }

    /// `holdRunAsToItsHolders`, asked once the update has passed its checks, of the rows it
    /// writes, which it is held to: a refused change writes nothing.
    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.props.is_root {
            return Ok(());
        }
        let data = &update_by.data;
        let written: Vec<&str> = data
            .keys()
            .map(String::as_str)
            .filter(|column| !SERVER_WRITTEN_COLUMNS.contains(column))
            .collect();
        if written.is_empty() {
            return Ok(());
        }
        let sends_run_as = written
            .iter()
            .any(|column| *column == "runAs" || RUN_AS_CUSTOM_ROLE_KEYS.contains(column));
        let sends_custom_role = ou_db_pg::relation_id::is_present(data, &RUN_AS_CUSTOM_ROLE_KEYS);
        let sent_custom_role_id =
            ou_db_pg::relation_id::read_consistent(data, &RUN_AS_CUSTOM_ROLE_KEYS, "Custom Role")?;
        let sends_graph = written.contains(&"graph");
        // Turning a workflow off stops what it does: anyone who may edit it may.
        let turns_off_only = written.iter().all(|column| *column == "isEnabled")
            && data.get("isEnabled") == Some(&Value::Bool(false));
        let sent_run_as = data.get("runAs").cloned();
        let sent_graph = data.get("graph").cloned();

        let mut select = setting_select();
        if sends_run_as {
            select.insert("graph".to_string(), Value::Bool(true));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        if sends_run_as && rows.len() > 1 {
            return Err(DbError::BadData(RUN_AS_ONE_WORKFLOW_PROBLEM.to_string()));
        }

        let mut gives_run_as = false;
        let mut raised = Vec::new();
        let mut clear_custom_role = false;
        for row in &rows {
            let Some(project_id) = id_in(row, "projectId") else {
                continue;
            };
            if !turns_off_only {
                assert_may_change(&ctx, row, &update_by.props).await?;
            }
            let next_role = if sends_custom_role {
                sent_custom_role_id.clone()
            } else {
                id_in(row, "runAsCustomRoleId")
            };
            let next_raw = sent_run_as.as_ref().or(row.get("runAs"));
            let next = run_as::read_run_as(next_raw).unwrap_or(RunAsKind::ProjectOwner);
            if next != RunAsKind::CustomRole && sends_run_as {
                clear_custom_role = true;
            }
            let role = if sends_run_as {
                run_as::assert_may_give(
                    ctx.service,
                    next_raw,
                    next_role.as_deref(),
                    &project_id,
                    &update_by.props,
                )
                .await?
            } else if next == RunAsKind::CustomRole {
                match next_role.as_deref() {
                    Some(role_id) => run_as::read_role(ctx.service, role_id, &project_id).await?,
                    None => None,
                }
            } else {
                None
            };
            if next == RunAsKind::Default || (!sends_run_as && !sends_graph) {
                continue;
            }
            run_as::assert_no_global_variables(
                next,
                role.as_ref().map(|r| r.name.as_str()),
                if sends_graph {
                    sent_graph.as_ref()
                } else {
                    row.get("graph")
                },
            )?;
            if sends_run_as && changes_what_it_runs_as(row, next, next_role.as_deref()) {
                raised.extend(id_in(row, "_id"));
            }
            gives_run_as = true;
        }

        if clear_custom_role {
            update_by
                .data
                .insert("runAsCustomRoleId".to_string(), Value::Null);
            update_by.data.remove("runAsCustomRole");
        }
        if !raised.is_empty() {
            give_new_trigger_keys(&ctx, &raised, &mut update_by.data).await?;
        }
        // Whoever passed `assertMayAct` and `assertMayGive` is a person or a project API key:
        // the one who gives it its permissions from now on.
        if let Some(giver) = RunAsGiver::of(&update_by.props).filter(|_| gives_run_as) {
            let (user_id, api_key_id) = giver.given_by();
            let id = |id: Option<&str>| id.map_or(Value::Null, |id| Value::String(id.to_string()));
            let data = &mut update_by.data;
            data.insert("runAsGivenByUserId".to_string(), id(user_id));
            data.insert("runAsGivenByApiKeyId".to_string(), id(api_key_id));
            data.insert(
                "runAsGivenAt".to_string(),
                Value::String(Utc::now().trunc_subsecs(3).to_rfc3339()),
            );
        } else if sends_run_as
            && run_as::read_run_as(
                sent_run_as
                    .as_ref()
                    .or_else(|| rows.first().and_then(|row| row.get("runAs"))),
            ) == Some(RunAsKind::Default)
        {
            let data = &mut update_by.data;
            data.insert("runAsGivenByUserId".to_string(), Value::Null);
            data.insert("runAsGivenByApiKeyId".to_string(), Value::Null);
            data.insert("runAsGivenAt".to_string(), Value::Null);
        }
        Ok(())
    }

    /// A workflow that runs as more than the default is deleted only by who holds what it runs
    /// as, as it is changed only by them: of the rows the delete removes, which it is held to.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.is_root {
            return Ok(OnDelete::new(delete_by));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &setting_select())
            .await?;
        for row in &rows {
            // Deleting a workflow stops what it does and authors no step, so one that runs with
            // the default permissions is deleted wherever the table's own RBAC lets the caller
            // delete it.
            if run_as::read_run_as(row.get("runAs")) == Some(RunAsKind::Default) {
                continue;
            }
            assert_may_change(&ctx, row, &delete_by.props).await?;
        }
        Ok(OnDelete::new(delete_by))
    }

    /// The trigger keys of a workflow are shown only to who may change it: with a key anyone
    /// starts the workflow, with a payload of their own, and its steps act with its permissions
    /// (`hideTriggerKeysOfRaisedWorkflows`). A workflow that runs with the default permissions
    /// acts on the whole project, so its keys are shown only to an author who reaches the whole
    /// project as well.
    async fn on_find_success(
        &self,
        ctx: HookContext<'_>,
        on_find: &mut OnFind,
        mut rows: Vec<PgRow>,
    ) -> Result<Vec<PgRow>, DbError> {
        let props = &on_find.find_by.props;
        if props.is_root {
            return Ok(rows);
        }
        let shows_keys = |row: &PgRow| {
            TRIGGER_KEY_COLUMNS
                .iter()
                .any(|column| row.contains_key(*column))
        };
        let ids: Vec<String> = rows
            .iter()
            .filter(|row| shows_keys(row))
            .filter_map(|row| id_in(row, "_id"))
            .collect();
        if ids.is_empty() {
            return Ok(rows);
        }
        // What each one runs as, read as OneUptime: the read may not have asked.
        let query = object(json!({ "_id": { "_type": "Includes", "value": ids } }));
        let settings = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&setting_select()),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?
            .rows;
        for row in rows.iter_mut().filter(|row| shows_keys(row)) {
            // A row read without its id cannot be told apart: its keys are not shown.
            let Some(id) = id_in(row, "_id") else {
                hide_trigger_keys(row);
                continue;
            };
            let Some(setting) = settings
                .iter()
                .find(|setting| id_in(setting, "_id").is_some_and(|found| found == id))
            else {
                hide_trigger_keys(row);
                continue;
            };
            if id_in(setting, "projectId").is_none() {
                hide_trigger_keys(row);
                continue;
            }
            match assert_may_change(&ctx, setting, props).await {
                Ok(()) => {}
                Err(DbError::NotAuthorized(_)) => hide_trigger_keys(row),
                Err(other) => return Err(other),
            }
        }
        Ok(rows)
    }
}

/// Takes a workflow's trigger keys out of a row read.
fn hide_trigger_keys(row: &mut PgRow) {
    for column in TRIGGER_KEY_COLUMNS {
        row.remove(column);
    }
}

/// New trigger keys for the workflows `ids` an update raises, in the update itself
/// (`giveNewTriggerKeys`): anyone who could edit one before - while it ran as the default - may
/// have copied its webhook URL or incoming email address, and would otherwise go on starting it
/// with a payload of their choosing once it runs with permissions they do not hold. An address
/// only where it has one: the Incoming Email trigger gives one when it is saved.
async fn give_new_trigger_keys(
    ctx: &HookContext<'_>,
    ids: &[String],
    data: &mut Map<String, Value>,
) -> Result<(), DbError> {
    data.insert(
        "webhookSecretKey".to_string(),
        Value::String(Uuid::new_v4().to_string()),
    );
    let query = object(json!({ "_id": { "_type": "Includes", "value": ids } }));
    let select = object(json!({ "_id": true, "incomingEmailSecretKey": true }));
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            LIMIT_MAX,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    let has_address = found.iter().any(|row| {
        row.get("incomingEmailSecretKey")
            .and_then(ou_db_pg::relation_id::read)
            .is_some()
    });
    if has_address {
        data.insert(
            "incomingEmailSecretKey".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
    }
    Ok(())
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}
