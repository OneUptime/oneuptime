//! The live schedules a save touches (Node's `WorkflowService.notifyWorkflowService` and
//! `WorkflowScheduleVariables`): the workflow service is told of a saved workflow's own, and of
//! those that name a saved variable, and has each workflow run by its schedule from then on. One
//! that cannot be read leaves the workflow the schedule it had, and the workflow's logs say why.
//! The schedule of a workflow that is turned off, archived or moved to another trigger is
//! forgotten.

use async_trait::async_trait;
use ou_db_pg::{
    DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate, PgRow, PgService,
};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{id_in, table, WorkflowHookDeps, WorkflowServiceNotice};
use crate::kept_schedules;
use crate::template::schedule_names_variable;

/// The most workflows of a project one read takes (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: u32 = 10_000;

/// What a schedule is read with (`SCHEDULE_SELECT`).
fn schedule_select() -> Map<String, Value> {
    let select = json!({
        "_id": true, "triggerId": true, "triggerArguments": true, "isEnabled": true, "isArchived": true
    });
    select.as_object().cloned().unwrap_or_default()
}

/// Where a variable belongs: to one workflow, its own variable, or to its project, a global one.
enum Named {
    Workflow(String),
    Project(String),
}

/// Whether `workflow` is started by a schedule, on and not archived (`isScheduleLive`).
fn is_live_schedule(workflow: &PgRow) -> bool {
    workflow.get("triggerId").and_then(Value::as_str) == Some("schedule")
        && workflow.get("isEnabled").is_some_and(crate::js::is_truthy)
        && !workflow.get("isArchived").is_some_and(crate::js::is_truthy)
}

/// Whether `workflow` runs on a schedule that names the variable `name` of `scope`
/// (`isLiveScheduleNaming`).
fn is_live_schedule_naming(workflow: &PgRow, scope: &str, name: &str) -> bool {
    let schedule = workflow
        .get("triggerArguments")
        .and_then(|arguments| arguments.get("schedule"));
    is_live_schedule(workflow)
        && schedule
            .and_then(Value::as_str)
            .is_some_and(|schedule| schedule_names_variable(schedule, scope, name))
}

/// The hooks that have a saved workflow's schedule checked.
#[derive(Debug)]
pub(super) struct WorkflowScheduleHooks {
    deps: WorkflowHookDeps,
}

impl WorkflowScheduleHooks {
    pub(super) fn new(deps: WorkflowHookDeps) -> Self {
        Self { deps }
    }

    /// Tells the workflow service of each of the workflows `ids`, just saved, that runs on a
    /// schedule. They are saved whether or not it hears of them: a failure is logged.
    async fn check_schedules(&self, ctx: &HookContext<'_>, ids: Vec<String>) {
        let limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
        let query =
            json!({ "_id": { "_type": "Includes", "value": ids }, "triggerId": "schedule" });
        let query = query.as_object().cloned().unwrap_or_default();
        let (select, root) = (schedule_select(), InteractionProps::root());
        let service = ctx.service;
        let saved = service
            .find_by(
                ctx.table,
                query,
                Some(&select),
                None,
                0,
                limit,
                &root,
                false,
            )
            .await;
        let saved = match saved {
            Ok(saved) => saved.rows,
            Err(error) => {
                tracing::error!(
                    "Could not check the schedules of the workflows just saved: {error}"
                );
                return;
            }
        };
        let live = saved.iter().filter(|workflow| is_live_schedule(workflow));
        for id in live.filter_map(|workflow| id_in(workflow, "_id")) {
            if let Err(error) = self.deps.notice.workflow_changed(&id).await {
                tracing::error!(
                    "Could not check the schedule of workflow {id}, just saved: {error}"
                );
            }
        }
    }
}

#[async_trait]
impl ModelHooks for WorkflowScheduleHooks {
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(id) = id_in(&created, "_id") {
            self.check_schedules(&ctx, vec![id]).await;
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if updated_ids.is_empty() {
            return Ok(());
        }
        let ended = kept_schedules::forget_ended(&self.deps.pool, Some(updated_ids)).await;
        if let Err(error) = ended {
            tracing::error!("Could not forget the schedules that the workflows just saved have no more; the next minute does: {error}");
        }
        let ids = updated_ids.iter().map(Uuid::to_string).collect();
        self.check_schedules(&ctx, ids).await;
        Ok(())
    }
}

/// The workflows whose live schedules name one of `variables`, each once, as first found
/// (`findSchedulesNaming`): a workflow's own variable by its workflow's schedule, a global one
/// by the schedules of its project's workflows.
async fn find_schedules_naming(
    service: &PgService,
    variables: &[PgRow],
) -> Result<Vec<String>, DbError> {
    let workflows = table("Workflow")?;
    let root = InteractionProps::root();
    let select = schedule_select();
    let mut found: Vec<String> = Vec::new();
    let named = variables.iter().filter_map(|variable| {
        let name = variable
            .get("name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())?;
        let workflow = id_in(variable, "workflowId").map(Named::Workflow);
        Some((
            name,
            workflow.or(id_in(variable, "projectId").map(Named::Project))?,
        ))
    });
    for (name, named) in named {
        let (scope, naming) = match named {
            Named::Workflow(workflow_id) => {
                let id = Uuid::parse_str(&workflow_id)
                    .map_err(|_| DbError::BadData(format!("{workflow_id} is not an id")))?;
                let workflow = service
                    .find_one_by_id(workflows, id, Some(&select), &root)
                    .await?;
                ("local", workflow.into_iter().collect::<Vec<_>>())
            }
            Named::Project(project_id) => {
                let query =
                    json!({ "projectId": project_id, "triggerId": "schedule", "isEnabled": true });
                let query = query.as_object().cloned().unwrap_or_default();
                let page = service.find_by(
                    workflows,
                    query,
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root,
                    false,
                );
                ("global", page.await?.rows)
            }
        };
        let live = naming
            .iter()
            .filter(|workflow| is_live_schedule_naming(workflow, scope, name));
        for id in live.filter_map(|workflow| id_in(workflow, "_id")) {
            if !found.contains(&id) {
                found.push(id);
            }
        }
    }
    Ok(found)
}

/// Moves the live schedules that name `variables` (`moveSchedulesNaming`): the workflow service
/// is told of each workflow whose schedule names one. A failure is logged, and the schedule
/// reconciler moves the schedule within the hour.
pub(super) async fn move_schedules_naming(
    service: &PgService,
    notice: &WorkflowServiceNotice,
    variables: &[PgRow],
) {
    let workflow_ids = match find_schedules_naming(service, variables).await {
        Ok(workflow_ids) => workflow_ids,
        Err(error) => {
            tracing::error!("Could not find the schedules that name the workflow variables just saved; the schedule reconciler moves them within the hour: {error}");
            return;
        }
    };
    for workflow_id in workflow_ids {
        if let Err(error) = notice.workflow_changed(&workflow_id).await {
            tracing::error!("Could not move the schedule of workflow {workflow_id} to its variable's new value; the schedule reconciler moves it within the hour: {error}");
        }
    }
}
