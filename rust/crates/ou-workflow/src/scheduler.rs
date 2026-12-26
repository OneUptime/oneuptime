//! Scheduled workflows. Each enabled, non-archived workflow with the Schedule trigger runs by the
//! last schedule of it that could be read, with its `{{local.variables.*}}` and
//! `{{global.variables.*}}` filled in, and the time of its next run is kept with that
//! ([`crate::kept_schedules`]), as the job of its next run was in Node's queue. Every minute, what
//! has come due is started: a schedule with seconds runs at those seconds, and a workflow whose
//! time passed while no server worked, or while the queue had no room, runs once as soon as it can,
//! however many of its times passed. A schedule that can no longer be read leaves the workflow the
//! one it had, and the workflow's logs say why: when it is saved, when a variable it names is, and
//! within a minute where it came about in another way.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Timelike, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_config::TextRoom;
use ou_workers::cron::CronExpression;
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::engine::{
    enqueue_workflow_run, waits_for_its_job, EnqueuedWorkflowRun, QueuedWorkflowJob, WorkflowQueue,
    WorkflowStore,
};
use crate::kept_schedules::{KeptSchedule, ScheduledWorkflow};
use crate::redaction::{get_secret_workflow_variable_values, redact_secrets_from_string};
use crate::run_queue::{run_id_of, run_log_time};
use crate::step_trace::WorkflowStepTrace;
use crate::template::{StorageMap, TemplateEngine};
use crate::types::{
    ExecuteWorkflowRequest, WorkflowError, WorkflowGraph, WorkflowLogRecord, WorkflowRunAs,
    WorkflowStatus, WorkflowVariable,
};

/// Scheduled cron job name registered on `WorkerRuntime` to fire due scheduled workflows.
pub const WORKFLOW_SCHEDULE_JOB_NAME: &str = "Workflow:RunScheduledWorkflows";

/// Scheduled cron job name for stuck/zombie workflow sweeping (`TimeoutJobsSweeper`).
pub const WORKFLOW_TIMEOUT_JOB_NAME: &str = "Workflow:TimeoutJobs";

/// How many workflows are read at a time (`WorkflowScheduleReconciler.PAGE_SIZE`).
const PAGE_SIZE: usize = 500;

/// How often a schedule is written that a tick changes at the same time: one tick a minute does.
const TAKE_OVER_TRIES: usize = 4;

/// Summary returned by one 1-minute tick of [`WorkflowScheduler`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleTickReport {
    /// Total enabled, non-archived scheduled workflows inspected.
    pub evaluated: usize,
    /// Workflows with a time that has come, or comes within this UTC minute.
    pub due: usize,
    /// Runs queued: one for the times that have come, and one for each second of the minute to come.
    pub enqueued: usize,
    /// Due workflows refused by the project's subscription plan (`Workflow Count Exceeded`).
    pub refused_by_plan: usize,
    /// Workflows that name no schedule, or one that cannot be read, and have none from before.
    pub skipped_invalid_cron: usize,
    /// Due workflows that failed to enqueue due to a store/queue/project-blocked error.
    pub failed: usize,
}

/// Evaluates scheduled workflows and queues due runs through [`enqueue_workflow_run`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WorkflowScheduler;

impl WorkflowScheduler {
    /// Runs one tick for the UTC minute containing `now`.
    pub async fn tick(
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        now: DateTime<Utc>,
    ) -> Result<ScheduleTickReport, WorkflowError> {
        let tick = Tick {
            due_at: now,
            now,
            is_late: false,
        };
        tick.run(store, queue, PAGE_SIZE).await
    }

    /// Runs late, `now`, the tick that was due at `due_at`. A workflow that has run since it fell
    /// due is left out: a server of a Node release may have run it, as this one started beside it
    /// (#17073).
    pub async fn tick_late(
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<ScheduleTickReport, WorkflowError> {
        let tick = Tick {
            due_at,
            now,
            is_late: true,
        };
        tick.run(store, queue, PAGE_SIZE).await
    }

    /// Has the workflow `workflow_id`, which was saved or whose variable was, run from `now` on by
    /// the schedule it names. Where that cannot be read, the workflow goes on with the one it had,
    /// and a `Not Scheduled` row in its logs says why.
    pub(crate) async fn take_saved(
        store: &dyn WorkflowStore,
        workflow_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let Some(workflow) = store.scheduled_workflow(workflow_id).await? else {
            return Ok(());
        };
        let kept = schedule_from(store, &workflow, now).await?;
        if let Some(why) = &kept.unread {
            tell_not_scheduled(store, &workflow, why).await?;
        }
        keep(store, &workflow, &kept).await
    }

    /// Has the workflow `workflow_id` go on by the schedule `pattern`, by which a Node.js release was
    /// to start it next at `due_at` (#19093): the next tick starts it where that has passed. One
    /// that names another schedule now, or was saved since, does not run for that time.
    pub(crate) async fn take_over(
        store: &dyn WorkflowStore,
        workflow_id: &str,
        pattern: &str,
        due_at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let Ok(cron) = read_cron(pattern, pattern) else {
            return Ok(());
        };
        // Again where a tick kept something else in between, until it is as it should be.
        for _ in 0..TAKE_OVER_TRIES {
            let Some(workflow) = store.scheduled_workflow(workflow_id).await? else {
                return Ok(());
            };
            let had = &workflow.kept;
            let has_another = had
                .schedule
                .as_deref()
                .is_some_and(|had| had != cron.as_str());
            let is_kept = had.next_run_at.is_some_and(|next| next <= due_at);
            if has_another || is_kept || workflow.saved_at > due_at {
                return Ok(());
            }
            let is_named = match read_schedule(store, &workflow).await? {
                Some(Ok(named)) => named.as_str() == cron.as_str(),
                // It goes on by the one it had.
                Some(Err(_)) => true,
                None => false,
            };
            if !is_named {
                return Ok(());
            }
            let kept = KeptSchedule {
                schedule: Some(cron.as_str().to_string()),
                next_run_at: Some(due_at),
                unread: had.unread.clone(),
            };
            keep(store, &workflow, &kept).await?;
        }
        Err(WorkflowError::Internal(format!(
            "The schedule of the workflow {workflow_id} is changed again and again."
        )))
    }

    /// Whether the run queued ahead for the second `due_at` of a schedule is left out, as it is to
    /// start `now`: it comes a minute late or more, and a later time of the schedule has come too,
    /// whose run stands for all that passed.
    pub(crate) async fn is_passed_over(
        store: &dyn WorkflowStore,
        workflow_id: &str,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        if now - due_at < Duration::minutes(1) {
            return Ok(false);
        }
        let workflow = store.scheduled_workflow(workflow_id).await?;
        let cron = workflow.and_then(|workflow| workflow.kept.cron());
        let next = cron.and_then(|cron| cron.next_after(due_at));
        Ok(next.is_some_and(|next| next <= now))
    }
}

/// One look at the schedules.
#[derive(Debug, Clone, Copy)]
struct Tick {
    /// When it was due.
    due_at: DateTime<Utc>,
    now: DateTime<Utc>,
    is_late: bool,
}

impl Tick {
    /// Starts what is due of every scheduled workflow, `page_size` of them at a time.
    async fn run(
        self,
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        page_size: usize,
    ) -> Result<ScheduleTickReport, WorkflowError> {
        store.forget_ended_schedules().await?;
        let mut report = ScheduleTickReport::default();
        let mut after = String::new();
        loop {
            let page = store.scheduled_workflows(&after, page_size).await?;
            for workflow in &page {
                report.evaluated += 1;
                if let Err(err) = self.look_at(store, queue, workflow, &mut report).await {
                    tracing::warn!(
                        workflow_id = %workflow.id,
                        %err,
                        "Could not look at a workflow's schedule; the next minute tries again"
                    );
                    report.failed += 1;
                }
            }
            match page.last() {
                Some(last) if page.len() == page_size => after.clone_from(&last.id),
                _ => return Ok(report),
            }
        }
    }

    /// Starts what is due of `workflow`, and keeps when it runs next. Where that fails, its time
    /// stays as it is, and the next tick starts it.
    async fn look_at(
        self,
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        workflow: &ScheduledWorkflow,
        report: &mut ScheduleTickReport,
    ) -> Result<(), WorkflowError> {
        // A schedule no server has kept yet counts from when it was saved, and from no time before
        // this tick was due: what passed before that, the queue of a Node.js release says.
        let due_from = truncate_to_minute(self.due_at) - Duration::seconds(1);
        let mut kept = schedule_from(store, workflow, workflow.saved_at.max(due_from)).await?;
        if let Some(why) = kept
            .unread
            .as_ref()
            .filter(|_| kept.unread != workflow.kept.unread)
        {
            tell_not_scheduled(store, workflow, why).await?;
        }
        let started = self
            .start_due(store, queue, &workflow.id, &mut kept, report)
            .await;
        keep(store, workflow, &kept).await?;
        started
    }

    /// Starts what is due of `kept`, the schedule of the workflow `workflow_id`, and moves it on.
    async fn start_due(
        self,
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        workflow_id: &str,
        kept: &mut KeptSchedule,
        report: &mut ScheduleTickReport,
    ) -> Result<(), WorkflowError> {
        let Some(cron) = kept.cron() else {
            report.skipped_invalid_cron += 1;
            return Ok(());
        };
        let Some(first) = kept.next_run_at else {
            return Ok(());
        };
        let due = Due::of(&cron, first, self.now);
        let is_owed = self.is_late || first < truncate_to_minute(self.now);
        let run_id = match due.last {
            Some(last) if is_owed => owed_run(store, workflow_id, first, last).await?,
            last => last.map(|_| run_at(workflow_id, first)),
        };
        if run_id.is_some() || !due.to_come.is_empty() {
            report.due += 1;
            let runs = (run_id, due.to_come.as_slice());
            match start_runs(store, queue, workflow_id, runs, self.now, report).await {
                Ok(()) => {}
                // Not let in: its project is blocked, or it was turned off since it was read.
                Err(
                    why @ (WorkflowError::NotFound(_)
                    | WorkflowError::BadData(_)
                    | WorkflowError::ProjectBlocked(_)),
                ) => {
                    tracing::warn!(%workflow_id, %why, "A scheduled run did not start");
                    report.failed += 1;
                }
                Err(err) => return Err(err),
            }
        }
        kept.next_run_at = due.next_run_at;
        Ok(())
    }
}

/// The id of the run of the workflow `workflow_id` for its time `at`, the same however often it is
/// asked for.
fn run_at(workflow_id: &str, at: DateTime<Utc>) -> String {
    run_id_of(&["schedule", workflow_id, &at.to_rfc3339()])
}

/// The id of the run for the times of the workflow `workflow_id` from `first` to `last`, which
/// passed before this minute. None where the workflow has run since: another server started it, or
/// this one, whose tick was cut off before it could note that.
async fn owed_run(
    store: &dyn WorkflowStore,
    workflow_id: &str,
    first: DateTime<Utc>,
    last: DateTime<Utc>,
) -> Result<Option<String>, WorkflowError> {
    let run_id = run_at(workflow_id, first);
    let let_in = store.get_log(&run_id).await?;
    // Its job could not be queued.
    if let_in.as_ref().is_some_and(waits_for_its_job) {
        return Ok(Some(run_id));
    }
    // The clock that stamps a run may be behind this server's.
    let since = last - Duration::seconds(5);
    if store.has_run_since(workflow_id, since).await? {
        return Ok(None);
    }
    Ok(Some(match let_in {
        None => run_id,
        Some(_) => run_at(workflow_id, last),
    }))
}

/// The schedule that `workflow` runs by from now on: the one it names, whose times count from
/// `since` where it is another than the one it had. Where that cannot be read, the one it had, with
/// why.
async fn schedule_from(
    store: &dyn WorkflowStore,
    workflow: &ScheduledWorkflow,
    since: DateTime<Utc>,
) -> Result<KeptSchedule, WorkflowError> {
    let mut kept = workflow.kept.clone();
    match read_schedule(store, workflow).await? {
        None => return Ok(KeptSchedule::default()),
        Some(Err(why)) => kept.unread = Some(why),
        Some(Ok(cron)) => {
            kept.unread = None;
            if kept.schedule.as_deref() != Some(cron.as_str()) {
                kept.next_run_at = cron.next_after(since);
                kept.schedule = Some(cron.as_str().to_string());
            }
        }
    }
    Ok(kept)
}

/// Keeps `kept` as the schedule of `workflow`, where it changed.
async fn keep(
    store: &dyn WorkflowStore,
    workflow: &ScheduledWorkflow,
    kept: &KeptSchedule,
) -> Result<(), WorkflowError> {
    if *kept == workflow.kept {
        return Ok(());
    }
    store
        .keep_schedule(&workflow.id, &workflow.kept, kept)
        .await
}

/// Starts `run_id`, the run of the workflow `workflow_id` for its times that have come, and queues
/// one for each second `to_come`, which is let in, and gets its log row, when it starts.
async fn start_runs(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    workflow_id: &str,
    (run_id, to_come): (Option<String>, &[DateTime<Utc>]),
    now: DateTime<Utc>,
    report: &mut ScheduleTickReport,
) -> Result<(), WorkflowError> {
    if let Some(run_id) = run_id {
        let key = format!("workflow-schedule:{run_id}");
        let mut run = scheduled_run(workflow_id);
        run.workflow_log_id = Some(run_id);
        match enqueue_workflow_run(store, queue, run, Some(key)).await? {
            EnqueuedWorkflowRun::Scheduled { .. } => report.enqueued += 1,
            EnqueuedWorkflowRun::RefusedByPlan { .. } => report.refused_by_plan += 1,
        }
    }
    for due_at in to_come {
        let key = format!("workflow-schedule:{workflow_id}:{}", due_at.timestamp());
        queue
            .enqueue(QueuedWorkflowJob {
                request: scheduled_run(workflow_id),
                delay_ms: u64::try_from((*due_at - now).num_milliseconds()).unwrap_or_default(),
                idempotency_key: Some(key),
                is_resume: false,
            })
            .await?;
        report.enqueued += 1;
    }
    Ok(())
}

/// A run of `workflow_id` its schedule starts.
fn scheduled_run(workflow_id: &str) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: workflow_id.to_string(),
        workflow_log_id: None,
        data: JsObject::new().into(),
        is_test_run: false,
        is_dry_run: false,
        call_chain: Vec::new(),
        run_only_component_id: None,
        pinned_step_outputs: BTreeMap::new(),
        resume_state: None,
        started_by_user_id: None,
        caller_run_as: None,
        timeout_ms: None,
        fail_on_unresolved_references: false,
    }
}

/// Writes a `Not Scheduled` row to the logs of `workflow`, whose schedule cannot be read, saying
/// `why`: its owner would not know.
async fn tell_not_scheduled(
    store: &dyn WorkflowStore,
    workflow: &ScheduledWorkflow,
    why: &str,
) -> Result<(), WorkflowError> {
    tracing::warn!(workflow_id = %workflow.id, "A workflow could not be scheduled: {why}");
    let now = Utc::now();
    store
        .save_log(WorkflowLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: workflow.project_id.clone(),
            workflow_id: workflow.id.clone(),
            workflow_status: WorkflowStatus::NotScheduled,
            logs: format!(
                "{}: Workflow could not be scheduled. {why}",
                run_log_time(now)
            ),
            step_trace: WorkflowStepTrace::default(),
            trigger_values: JsValue::Null,
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: None,
            updated_at: now,
            completed_at: None,
            started_by_user_id: None,
            run_as: WorkflowRunAs::default(),
            run_as_given_by_user_id: None,
            run_as_given_by_api_key_id: None,
            run_as_given_by_api_key_name: None,
            is_test_run: false,
            is_dry_run: false,
        })
        .await
}

/// When the runs of one workflow start in a tick.
struct Due {
    /// The last of its times that have come. That run starts at once, one for however many times:
    /// Node ran a late job once.
    last: Option<DateTime<Utc>>,
    /// The seconds of this minute that are still to come.
    to_come: Vec<DateTime<Utc>>,
    /// The first time after them.
    next_run_at: Option<DateTime<Utc>>,
}

impl Due {
    /// What is due `now` of `cron`, whose first time that has not been run for is `first`.
    fn of(cron: &CronExpression, first: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let last = (first <= now).then(|| last_time(cron, first, now));
        let mut next = match last {
            Some(_) => cron.next_after(now),
            None => Some(first),
        };
        let next_minute = truncate_to_minute(now) + Duration::minutes(1);
        let mut to_come = Vec::new();
        while let Some(second) = next.filter(|time| *time < next_minute) {
            to_come.push(second);
            next = cron.next_after(second);
        }
        Self {
            last,
            to_come,
            next_run_at: next,
        }
    }
}

/// The last time until `now` that `cron` names, as it names `first`. It halves what is left to look
/// through, so that a year is not looked through minute by minute.
fn last_time(cron: &CronExpression, first: DateTime<Utc>, now: DateTime<Utc>) -> DateTime<Utc> {
    // It names no time after `none_after`.
    let (mut last, mut none_after) = (first, now);
    while last < none_after {
        let middle = last + Duration::seconds((none_after - last).num_seconds() / 2);
        match cron.next_after(middle).filter(|time| *time <= now) {
            Some(later) => last = later,
            None => none_after = middle,
        }
    }
    last
}

/// Truncates `dt` down to the start of its UTC minute (zero seconds and nanoseconds).
pub fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    dt.with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(dt)
}

/// The schedule that a workflow's trigger names, as it was saved: in `arguments`, its trigger's
/// settings, or in the trigger of its `graph`, for a workflow saved before they had a column of
/// their own.
pub(crate) fn schedule_named(
    arguments: Option<&Map<String, Value>>,
    graph: &WorkflowGraph,
) -> Option<String> {
    let of = |arguments: &Map<String, Value>| {
        let schedule = arguments.get("schedule").and_then(Value::as_str)?.trim();
        (!schedule.is_empty()).then(|| schedule.to_string())
    };
    arguments
        .and_then(of)
        .or_else(|| of(&graph.trigger_node()?.arguments))
}

/// When `workflow` runs, its schedule read with its variables filled in, or why it cannot be read,
/// in Node's words (`QueueWorkflow.resolveScheduleCron`). `None` for one that names no schedule.
async fn read_schedule(
    store: &dyn WorkflowStore,
    workflow: &ScheduledWorkflow,
) -> Result<Option<Result<CronExpression, String>>, WorkflowError> {
    let Some(raw) = &workflow.schedule else {
        return Ok(None);
    };
    if !raw.contains("{{") {
        return Ok(Some(read_cron(raw, raw)));
    }
    let mut variables = store
        .list_variables(&workflow.project_id, &workflow.id)
        .await?;
    if workflow.withholds_global_variables {
        variables.retain(|variable| variable.workflow_id.is_some());
    }
    // The words quote the schedule as it reads with its variables, for all who read the logs.
    let secrets = get_secret_workflow_variable_values(&variables);
    let read = fill_in_variables(raw, &variables).and_then(|resolved| read_cron(raw, &resolved));
    Ok(Some(
        read.map_err(|why| redact_secrets_from_string(&why, &secrets)),
    ))
}

/// The schedule `raw` with the values of the variables it names, or why it has none.
fn fill_in_variables(raw: &str, variables: &[WorkflowVariable]) -> Result<String, String> {
    let mut storage = StorageMap::default();
    for variable in variables {
        let scope = match variable.workflow_id {
            Some(_) => &mut storage.local_variables,
            None => &mut storage.global_variables,
        };
        let value = Value::String(variable.effective_value().to_string());
        scope.insert(variable.name.clone(), value);
    }
    let schedule = Value::String(raw.to_string());
    let (storage, room) = (storage.to_json_object(), TextRoom::of_megabytes(1));
    let filled = TemplateEngine::render_value(&storage, &schedule, false, None, &room)
        .map_err(|_| format!("Failed to resolve schedule variables for \"{raw}\"."))?;
    let resolved = filled.as_str().unwrap_or_default().trim().to_string();
    if resolved.contains("{{") && resolved.contains("}}") {
        return Err(format!("The schedule \"{raw}\" references a variable that could not be resolved. Make sure the referenced workflow or global variable exists and contains a valid cron expression."));
    }
    Ok(resolved)
}

/// The schedule `raw`, which reads `resolved` with its variables filled in, or why it is none.
fn read_cron(raw: &str, resolved: &str) -> Result<CronExpression, String> {
    CronExpression::parse_as_shown(normalize_cron_alias(resolved)).map_err(|why| {
        let resolved_note = match resolved == raw {
            true => String::new(),
            false => format!(" (resolved to \"{resolved}\")"),
        };
        format!("The schedule \"{raw}\"{resolved_note} is not a valid cron expression. {why}")
    })
}

fn normalize_cron_alias(cron: &str) -> &str {
    match cron.trim() {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{InMemoryWorkflowQueue, InMemoryWorkflowStore, TimeoutJobsSweeper};
    use crate::types::{WorkflowDefinition, WorkflowEdge, WorkflowNode, WorkflowVariableType};
    use async_trait::async_trait;
    use chrono::TimeZone;
    use ou_workers::cron::CronParseError;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn scheduled_wf(id: &str, schedule: &str, enabled: bool, archived: bool) -> WorkflowDefinition {
        let mut trigger_arguments = Map::new();
        trigger_arguments.insert("schedule".to_string(), json!(schedule));
        WorkflowDefinition {
            id: id.to_string(),
            project_id: "proj-1".to_string(),
            name: format!("Scheduled {id}"),
            is_enabled: enabled,
            is_archived: archived,
            trigger_id: Some("schedule".to_string()),
            trigger_arguments,
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: WorkflowRunAs::Default,
            graph: WorkflowGraph {
                nodes: vec![
                    WorkflowNode {
                        id: "sched-1".to_string(),
                        component_id: "schedule".to_string(),
                        is_trigger: true,
                        arguments: Map::new(),
                        title: None,
                    },
                    WorkflowNode {
                        id: "log-1".to_string(),
                        component_id: "log".to_string(),
                        is_trigger: false,
                        arguments: json!({ "value": "tick" })
                            .as_object()
                            .cloned()
                            .unwrap_or_default(),
                        title: None,
                    },
                ],
                edges: vec![WorkflowEdge {
                    source_node_id: "sched-1".to_string(),
                    source_port_id: "execute".to_string(),
                    target_node_id: "log-1".to_string(),
                }],
            },
        }
    }

    #[tokio::test]
    async fn fires_due_scheduled_workflows_and_resolves_variables() -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();

        // Due at 10:15 UTC: every 15 minutes
        store.upsert_workflow(scheduled_wf("wf-due", "*/15 * * * *", true, false));
        // Not due at 10:15 UTC: only at minute 0
        store.upsert_workflow(scheduled_wf("wf-later", "0 * * * *", true, false));
        // Uses a local variable for its schedule
        store.upsert_workflow(scheduled_wf(
            "wf-var",
            "{{local.variables.cron}}",
            true,
            false,
        ));
        store.upsert_variable(WorkflowVariable {
            id: "v1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: Some("wf-var".to_string()),
            name: "cron".to_string(),
            content: "15 10 * * *".to_string(),
            is_secret: false,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        });
        // Disabled & archived are ignored
        store.upsert_workflow(scheduled_wf("wf-off", "* * * * *", false, false));
        store.upsert_workflow(scheduled_wf("wf-arch", "* * * * *", true, true));
        // Invalid cron is counted and skipped without error
        store.upsert_workflow(scheduled_wf("wf-bad", "not a cron", true, false));

        let at = Utc
            .with_ymd_and_hms(2026, 12, 15, 10, 15, 42)
            .single()
            .unwrap_or_else(Utc::now);
        let report = WorkflowScheduler::tick(&store, &queue, at).await?;

        assert_eq!(report.evaluated, 4);
        assert_eq!(report.due, 2);
        assert_eq!(report.enqueued, 2);
        assert_eq!(report.skipped_invalid_cron, 1);

        let jobs = queue.queued_jobs();
        assert_eq!(jobs.len(), 2);
        let mut ids: Vec<String> = jobs.iter().map(|j| j.request.workflow_id.clone()).collect();
        ids.sort();
        assert_eq!(ids, vec!["wf-due".to_string(), "wf-var".to_string()]);
        for job in &jobs {
            assert!(job.request.workflow_log_id.is_some());
            assert!(job
                .idempotency_key
                .as_deref()
                .is_some_and(|k| k.starts_with("workflow-schedule:")));
            if let Some(ref log_id) = job.request.workflow_log_id {
                let log = store.get_log(log_id).await?;
                assert_eq!(
                    log.map(|l| l.workflow_status),
                    Some(WorkflowStatus::Scheduled)
                );
            }
        }
        Ok(())
    }

    /// A time of the day the tests tick on, long after the runs they start are stamped.
    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2126, 12, 15, hour, minute, second)
            .single()
            .unwrap_or_default()
    }

    /// Two hours in which nobody ticked: this server left the schedules to a Node server until that
    /// stopped.
    #[tokio::test]
    async fn a_late_tick_runs_once_what_fell_due_meanwhile_and_has_not_run(
    ) -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        // Node's server ran the first at nine, and the second at ten the day before, both a
        // second early by the database's clock. The third was run by hand at ten.
        for (id, schedule, ran_at, by_hand) in [
            ("at-nine", "0 9 * * *", at(9, 0, 0), false),
            (
                "at-ten",
                "0 10 * * *",
                at(10, 0, 0) - Duration::days(1),
                false,
            ),
            ("by-hand", "0 10 * * *", at(10, 0, 0), true),
        ] {
            store.upsert_workflow(scheduled_wf(id, schedule, true, false));
            let EnqueuedWorkflowRun::Scheduled { workflow_log_id } =
                enqueue_workflow_run(&store, &queue, scheduled_run(id), None).await?
            else {
                return Err(WorkflowError::Internal(format!("{id} did not run")));
            };
            if let Some(mut run) = store.get_log(&workflow_log_id).await? {
                run.created_at = ran_at - Duration::seconds(1);
                run.started_by_user_id = by_hand.then(|| "a-person".to_string());
                store.save_log(run).await?;
            }
        }
        store.upsert_workflow(scheduled_wf("every-minute", "* * * * *", true, false));
        store.upsert_workflow(scheduled_wf("at-eleven", "0 11 * * *", true, false));
        // Schedules with seconds: one that fell due once, and one that does so again this minute.
        store.upsert_workflow(scheduled_wf("at-a-second", "30 0 10 * * *", true, false));
        store.upsert_workflow(scheduled_wf("by-seconds", "*/20 * * * * *", true, false));

        let report =
            WorkflowScheduler::tick_late(&store, &queue, at(8, 30, 0), at(10, 30, 20)).await?;
        assert_eq!((report.due, report.enqueued), (5, 6));
        let queued = queue.queued_jobs().split_off(3);
        let (at_once, to_come): (Vec<_>, Vec<_>) =
            queued.into_iter().partition(|job| job.delay_ms == 0);
        let at_once = at_once.into_iter().map(|job| job.request);
        let at_once: Vec<_> = at_once
            .map(|run| (run.workflow_id, run.workflow_log_id))
            .collect();
        // One run each, named by the first of the times it is for.
        let expected = [
            ("at-a-second", at(10, 0, 30)),
            ("at-ten", at(10, 0, 0)),
            ("by-hand", at(10, 0, 0)),
            ("by-seconds", at(8, 30, 0)),
            ("every-minute", at(8, 30, 0)),
        ]
        .map(|(id, first)| (id.to_string(), Some(run_at(id, first))));
        assert_eq!(at_once, expected);
        let to_come: Vec<_> = to_come
            .into_iter()
            .map(|job| (job.request.workflow_id, job.delay_ms))
            .collect();
        assert_eq!(to_come, [("by-seconds".to_string(), 20_000)]);
        Ok(())
    }

    /// The workflows whose runs were queued since this was last asked, in order.
    fn started(queue: &InMemoryWorkflowQueue) -> Vec<String> {
        let mut started: Vec<String> = std::iter::from_fn(|| queue.pop_front())
            .map(|job| job.request.workflow_id)
            .collect();
        started.sort();
        started
    }

    /// The tick that was due at two is taken three minutes past it, as the server was being
    /// updated, or the queue had no room.
    #[tokio::test]
    async fn a_time_that_passed_is_run_for_once_unless_the_schedule_came_after_it(
    ) -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        for (id, schedule) in [
            ("nightly", "0 2 * * *"),
            ("every-minute", "* * * * *"),
            ("turned-on", "0 2 * * *"),
            ("rescheduled", "0 9 * * *"),
        ] {
            store.upsert_workflow(scheduled_wf(id, schedule, true, false));
        }
        WorkflowScheduler::tick(&store, &queue, at(1, 58, 0)).await?;
        assert_eq!(started(&queue), ["every-minute"]);

        // Off at two, and on again a minute later.
        store.upsert_workflow(scheduled_wf("turned-on", "0 2 * * *", false, false));
        store.forget_ended_schedules().await?;
        store.upsert_workflow(scheduled_wf("turned-on", "0 2 * * *", true, false));
        // Another schedule from then on, and a new workflow of which the server never heard.
        store.upsert_workflow(scheduled_wf("rescheduled", "0 2 * * *", true, false));
        for id in ["turned-on", "rescheduled"] {
            WorkflowScheduler::take_saved(&store, id, at(2, 1, 0)).await?;
        }
        store.upsert_workflow(scheduled_wf("unheard-of", "0 2 * * *", true, false));
        store.set_saved_at("unheard-of", at(2, 1, 0));

        let late = WorkflowScheduler::tick_late(&store, &queue, at(2, 0, 0), at(2, 3, 10)).await?;
        assert_eq!(started(&queue), ["every-minute", "nightly"]);
        assert_eq!((late.evaluated, late.failed), (5, 0));
        WorkflowScheduler::tick(&store, &queue, at(2, 4, 0)).await?;
        assert_eq!(started(&queue), ["every-minute"]);

        // The next night all of them run, once each.
        let next_night = at(2, 0, 0) + Duration::days(1);
        WorkflowScheduler::tick(&store, &queue, next_night).await?;
        let all = [
            "every-minute",
            "nightly",
            "rescheduled",
            "turned-on",
            "unheard-of",
        ];
        assert_eq!(started(&queue), all);
        // Saved again as it is, a workflow still runs for a time that passed before.
        WorkflowScheduler::take_saved(&store, "nightly", next_night + Duration::hours(30)).await?;
        let later = next_night + Duration::hours(31);
        WorkflowScheduler::tick(&store, &queue, later).await?;
        assert_eq!(started(&queue), all);
        Ok(())
    }

    /// A workflow for the minute `due` of each day, and one for every minute.
    fn daily_and_every_minute(store: &InMemoryWorkflowStore, due: DateTime<Utc>) {
        let daily = format!("{} {} * * *", due.minute(), due.hour());
        store.upsert_workflow(scheduled_wf("daily", &daily, true, false));
        store.upsert_workflow(scheduled_wf("every-minute", "* * * * *", true, false));
    }

    /// A tick that is cut off after it queued its runs, before it could note that, is made up for
    /// by the next: no run is there twice, and a time that came since is another run.
    #[tokio::test]
    async fn a_tick_that_is_cut_off_starts_no_run_twice() -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        // This minute: the runs are stamped with the machine's clock.
        let due = truncate_to_minute(Utc::now());
        daily_and_every_minute(&store, due);
        WorkflowScheduler::tick(&store, &queue, due - Duration::minutes(1)).await?;
        assert_eq!(started(&queue), ["every-minute"]);

        let ids = ["daily", "every-minute"];
        let before = ids.map(|id| store.kept_schedule(id));
        for _ in 0..2 {
            WorkflowScheduler::tick(&store, &queue, due).await?;
            for (id, before) in ids.iter().zip(&before) {
                assert_eq!(before.next_run_at, Some(due), "{id}");
                let after = store.kept_schedule(id);
                assert_ne!(after.next_run_at, Some(due), "{id}");
                store.keep_schedule(id, &after, before).await?;
            }
        }
        let jobs = queue.queued_jobs();
        let runs: BTreeSet<String> = jobs
            .into_iter()
            .filter_map(|job| job.request.workflow_log_id)
            .collect();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert_eq!(
            started(&queue).len(),
            4,
            "a job of each run, asked for twice"
        );
        assert_eq!(store.list_logs_for_workflow("daily", 10).await?.len(), 1);

        for id in &runs {
            if let Some(mut run) = store.get_log(id).await? {
                run.workflow_status = WorkflowStatus::Success;
                store.save_log(run).await?;
            }
        }
        // Far enough on that none of the runs before was stamped in that minute.
        WorkflowScheduler::tick(&store, &queue, due + Duration::minutes(2)).await?;
        assert_eq!(started(&queue), ["every-minute"]);
        Ok(())
    }

    /// A queue that takes no job while it is full.
    #[derive(Debug, Default)]
    struct FullQueue {
        is_full: AtomicBool,
        queue: InMemoryWorkflowQueue,
    }

    #[async_trait]
    impl WorkflowQueue for FullQueue {
        async fn enqueue(&self, job: QueuedWorkflowJob) -> Result<(), WorkflowError> {
            match self.is_full.load(Ordering::SeqCst) {
                true => Err(WorkflowError::Internal("no room".to_string())),
                false => self.queue.enqueue(job).await,
            }
        }
    }

    /// What falls due while the queue takes nothing is one run, as soon as it does.
    #[tokio::test]
    async fn what_the_queue_had_no_room_for_runs_once_when_it_has() -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = FullQueue::default();
        let due = truncate_to_minute(Utc::now());
        daily_and_every_minute(&store, due);
        WorkflowScheduler::tick(&store, &queue, due - Duration::minutes(1)).await?;
        assert_eq!(started(&queue.queue), ["every-minute"]);

        // Longer than a run waits for its job before the clean-up ends it.
        queue.is_full.store(true, Ordering::SeqCst);
        for minute in 0..8 {
            let now = due + Duration::minutes(minute);
            let report = WorkflowScheduler::tick(&store, &queue, now).await?;
            assert_eq!((report.due, report.enqueued, report.failed), (2, 0, 2));
            TimeoutJobsSweeper::default().run_once(&store, now).await?;
        }
        queue.is_full.store(false, Ordering::SeqCst);
        WorkflowScheduler::tick(&store, &queue, due + Duration::minutes(8)).await?;
        for job in queue.queue.queued_jobs() {
            let id = job.request.workflow_log_id.unwrap_or_default();
            let run = store.get_log(&id).await?;
            assert!(run.as_ref().is_some_and(waits_for_its_job), "{run:?}");
        }
        assert_eq!(started(&queue.queue), ["daily", "every-minute"]);
        // No other run is there, which nothing would start.
        assert_eq!(store.list_logs_for_workflow("daily", 10).await?.len(), 1);
        let runs = store.list_logs_for_workflow("every-minute", 10).await?;
        assert_eq!(runs.len(), 2, "one before, and one for all the minutes");

        WorkflowScheduler::tick(&store, &queue, due + Duration::minutes(9)).await?;
        assert_eq!(started(&queue.queue), ["every-minute"]);
        Ok(())
    }

    /// More workflows than are read at a time.
    #[tokio::test]
    async fn every_page_of_the_scheduled_workflows_is_looked_at() -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        for id in ["a", "b", "c", "d", "e"] {
            store.upsert_workflow(scheduled_wf(id, "* * * * *", true, false));
        }
        store.upsert_workflow(scheduled_wf("bb", "* * * * *", false, false));
        for (page_size, minute) in [(2, 1), (5, 2), (6, 3)] {
            let now = at(4, minute, 0);
            let tick = Tick {
                due_at: now,
                now,
                is_late: false,
            };
            let report = tick.run(&store, &queue, page_size).await?;
            assert_eq!((report.evaluated, report.enqueued), (5, 5), "{page_size}");
            assert_eq!(started(&queue), ["a", "b", "c", "d", "e"], "{page_size}");
        }
        Ok(())
    }

    /// A schedule that can be read no more leaves the workflow the one it had, and its logs say why
    /// once.
    #[tokio::test]
    async fn a_schedule_that_can_be_read_no_more_leaves_the_one_before() -> Result<(), WorkflowError>
    {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        let variable = |content: &str| WorkflowVariable {
            id: "v1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: Some("by-variable".to_string()),
            name: "when".to_string(),
            content: content.to_string(),
            is_secret: false,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        };
        let by_variable = scheduled_wf("by-variable", "{{local.variables.when}}", true, false);
        store.upsert_workflow(by_variable);
        store.upsert_variable(variable("0 5 * * *"));
        store.upsert_workflow(scheduled_wf("saved-wrong", "0 5 * * *", true, false));
        store.upsert_workflow(scheduled_wf("emptied", "0 5 * * *", true, false));
        store.upsert_workflow(scheduled_wf("never-read", "at five", true, false));
        let report = WorkflowScheduler::tick(&store, &queue, at(4, 0, 0)).await?;
        assert_eq!(report.skipped_invalid_cron, 1);

        // Nobody heard of these: the next look finds them.
        store.upsert_variable(variable("at five"));
        store.upsert_workflow(scheduled_wf("saved-wrong", "0 5 *", true, false));
        store.upsert_workflow(scheduled_wf("emptied", " ", true, false));
        for minute in [1, 2] {
            WorkflowScheduler::tick(&store, &queue, at(4, minute, 0)).await?;
        }
        let mut told = Vec::new();
        for id in ["by-variable", "saved-wrong", "emptied", "never-read"] {
            let logs = store.list_logs_for_workflow(id, 10).await?;
            assert!(logs
                .iter()
                .all(|log| log.workflow_status == WorkflowStatus::NotScheduled));
            told.push(logs.len());
        }
        assert_eq!(told, [1, 1, 0, 1]);
        assert_eq!(started(&queue), Vec::<String>::new());

        // The two go on as before; the schedule that is no more starts nothing.
        WorkflowScheduler::tick(&store, &queue, at(5, 0, 0)).await?;
        assert_eq!(started(&queue), ["by-variable", "saved-wrong"]);

        // Read again, it is another one from then on.
        store.upsert_variable(variable("30 5 * * *"));
        WorkflowScheduler::take_saved(&store, "by-variable", at(5, 10, 0)).await?;
        let kept = store.kept_schedule("by-variable");
        assert_eq!(kept.schedule.as_deref(), Some("30 5 * * *"));
        assert_eq!((kept.next_run_at, kept.unread), (Some(at(5, 30, 0)), None));
        Ok(())
    }

    /// The seconds of a minute are queued ahead. Where the server is gone for longer than that,
    /// only the last of the times that passed is run for.
    #[tokio::test]
    async fn of_the_seconds_queued_ahead_only_the_last_that_passed_runs(
    ) -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        store.upsert_workflow(scheduled_wf("always", "*/20 * * * * *", true, false));
        store.upsert_workflow(scheduled_wf("nightly", "15,45 0 2 * * *", true, false));
        WorkflowScheduler::tick(&store, &queue, at(2, 0, 0)).await?;
        let mut ran = Vec::new();
        for (id, second, now) in [
            // On time, and less than a minute late.
            ("always", 20, at(2, 0, 21)),
            ("always", 20, at(2, 1, 19)),
            ("always", 20, at(2, 5, 0)),
            ("always", 40, at(2, 5, 0)),
            ("nightly", 15, at(2, 5, 0)),
            ("nightly", 45, at(2, 5, 0)),
            ("unknown", 45, at(2, 5, 0)),
        ] {
            let due_at = at(2, 0, second);
            let is_passed = WorkflowScheduler::is_passed_over(&store, id, due_at, now).await?;
            ran.push(!is_passed);
        }
        assert_eq!(ran, [true, true, false, false, false, true, true]);
        Ok(())
    }

    /// The last time that has come is found the same way whether a minute passed or years.
    #[test]
    fn the_last_time_that_has_come_is_found_however_long_ago_the_first_was(
    ) -> Result<(), CronParseError> {
        let first = at(2, 0, 0);
        for (schedule, now, last) in [
            ("0 2 * * *", first, first),
            ("0 2 * * *", at(2, 0, 59), first),
            ("0 2 * * *", at(1, 59, 59) + Duration::days(1), first),
            (
                "0 2 * * *",
                first + Duration::days(900),
                first + Duration::days(900),
            ),
            ("* * * * *", at(9, 17, 3), at(9, 17, 0)),
            ("* * * * * *", at(9, 17, 3), at(9, 17, 3)),
            (
                "0 2 15 12 *",
                first + Duration::days(700),
                first + Duration::days(365),
            ),
        ] {
            let cron = CronExpression::parse(schedule)?;
            let half_a_second = Duration::milliseconds(500);
            assert_eq!(last_time(&cron, first, now), last, "{schedule} {now}");
            assert_eq!(last_time(&cron, first, now + half_a_second), last);
        }
        Ok(())
    }

    #[tokio::test]
    async fn covers_aliases_graph_fallback_global_withholding_and_blocked_project(
    ) -> Result<(), WorkflowError> {
        assert_eq!(normalize_cron_alias("@yearly"), "0 0 1 1 *");
        assert_eq!(normalize_cron_alias("@annually"), "0 0 1 1 *");
        assert_eq!(normalize_cron_alias("@monthly"), "0 0 1 * *");
        assert_eq!(normalize_cron_alias("@weekly"), "0 0 * * 0");
        assert_eq!(normalize_cron_alias("@daily"), "0 0 * * *");
        assert_eq!(normalize_cron_alias("@midnight"), "0 0 * * *");
        assert_eq!(normalize_cron_alias("@hourly"), "0 * * * *");

        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();

        // 1. Legacy workflow whose schedule lives on the graph trigger node instead of trigger_arguments
        let mut legacy = scheduled_wf("wf-graph", "", true, false);
        legacy.trigger_arguments.clear();
        legacy.graph.nodes[0]
            .arguments
            .insert("schedule".to_string(), json!("@hourly"));
        store.upsert_workflow(legacy);

        // 2. Empty schedule in both trigger_arguments and graph -> skipped_invalid_cron
        let mut empty = scheduled_wf("wf-empty", "", true, false);
        empty.trigger_arguments.clear();
        store.upsert_workflow(empty);

        // 3. Global variable resolved for Default run_as, withheld for ProjectOwner run_as
        store.upsert_variable(WorkflowVariable {
            id: "gv-1".to_string(),
            project_id: "proj-1".to_string(),
            workflow_id: None,
            name: "global_cron".to_string(),
            content: "@hourly".to_string(),
            is_secret: false,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        });
        store.upsert_workflow(scheduled_wf(
            "wf-global-ok",
            "{{global.variables.global_cron}}",
            true,
            false,
        ));
        let mut raised = scheduled_wf(
            "wf-global-withheld",
            "{{global.variables.global_cron}}",
            true,
            false,
        );
        raised.run_as = WorkflowRunAs::ProjectOwner;
        store.upsert_workflow(raised);

        // 4. Workflow in a blocked project -> failed count incremented
        let mut blocked = scheduled_wf("wf-blocked", "@hourly", true, false);
        blocked.project_id = "proj-blocked".to_string();
        store.upsert_workflow(blocked);
        store.set_project_blocked("proj-blocked", true);

        let top_of_hour = Utc
            .with_ymd_and_hms(2026, 12, 15, 11, 0, 5)
            .single()
            .unwrap_or_else(Utc::now);
        let report = WorkflowScheduler::tick(&store, &queue, top_of_hour).await?;
        assert_eq!(report.enqueued, 2);
        assert_eq!(report.skipped_invalid_cron, 2);
        assert_eq!(report.failed, 1);
        Ok(())
    }
}
