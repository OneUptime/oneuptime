//! Scheduled workflows. Every minute, each enabled, non-archived workflow with
//! `triggerId = 'schedule'` has its schedule read with its `{{local.variables.*}}` /
//! `{{global.variables.*}}` filled in, and the runs due in that minute are started: a schedule
//! with seconds runs at those seconds. A schedule that cannot be read starts nothing, and the
//! workflow's logs say so: when it is saved, when a variable it names is, and once for those an
//! installation holds when it starts on this server.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Timelike, Utc};
use ou_config::js_json::{JsObject, JsValue};
use ou_config::TextRoom;
use ou_workers::cron::CronExpression;
use serde_json::Value;
use uuid::Uuid;

use crate::engine::{
    enqueue_workflow_run, EnqueuedWorkflowRun, QueuedWorkflowJob, WorkflowQueue, WorkflowStore,
};
use crate::redaction::{get_secret_workflow_variable_values, redact_secrets_from_string};
use crate::step_trace::WorkflowStepTrace;
use crate::template::{StorageMap, TemplateEngine};
use crate::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError, WorkflowLogRecord, WorkflowRunAs,
    WorkflowStatus, WorkflowVariable,
};

/// Scheduled cron job name registered on `WorkerRuntime` to fire due scheduled workflows.
pub const WORKFLOW_SCHEDULE_JOB_NAME: &str = "Workflow:RunScheduledWorkflows";

/// Scheduled cron job name for stuck/zombie workflow sweeping (`TimeoutJobsSweeper`).
pub const WORKFLOW_TIMEOUT_JOB_NAME: &str = "Workflow:TimeoutJobs";

/// Recorded once the logs of every workflow whose schedule cannot be read say so.
const UNREAD_SCHEDULES_TOLD: &str = "Workflow:TellUnreadSchedules";

/// Summary returned by one 1-minute tick of [`WorkflowScheduler`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleTickReport {
    /// Total enabled, non-archived scheduled workflows inspected.
    pub evaluated: usize,
    /// Workflows whose schedule names a second of the current UTC minute.
    pub due: usize,
    /// Runs queued: one for each second of the minute a due workflow's schedule names.
    pub enqueued: usize,
    /// Due workflows refused by the project's subscription plan (`Workflow Count Exceeded`).
    pub refused_by_plan: usize,
    /// Workflows skipped because their schedule was empty, unresolved, or invalid cron.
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
        Self::tick_since(store, queue, now, now, false).await
    }

    /// Runs late, `now`, the tick that was due at `due_at`: each workflow that fell due since, as
    /// no server took the tick in time, runs once, as BullMQ ran a late job once. One that has
    /// run since it fell due is left out: a server of a Node release may have run it, as this one
    /// started beside it (#17073).
    pub async fn tick_late(
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<ScheduleTickReport, WorkflowError> {
        Self::tick_since(store, queue, due_at, now, true).await
    }

    async fn tick_since(
        store: &dyn WorkflowStore,
        queue: &dyn WorkflowQueue,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
        is_late: bool,
    ) -> Result<ScheduleTickReport, WorkflowError> {
        let workflows = store.list_scheduled_workflows().await?;
        let mut report = ScheduleTickReport {
            evaluated: workflows.len(),
            ..ScheduleTickReport::default()
        };

        for wf in workflows {
            if !is_live_schedule(&wf) {
                continue;
            }
            let cron = match read_schedule(store, &wf).await {
                Ok(Some(Ok(cron))) => cron,
                Ok(unread) => {
                    // Its own logs said so when it was saved (`tell_if_not_scheduled`).
                    if let Some(Err(why)) = unread {
                        tracing::debug!(workflow_id = %wf.id, "Skipped a schedule: {why}");
                    }
                    report.skipped_invalid_cron += 1;
                    continue;
                }
                Err(err) => {
                    tracing::warn!(
                        workflow_id = %wf.id,
                        %err,
                        "Could not resolve variables for scheduled workflow"
                    );
                    report.failed += 1;
                    continue;
                }
            };
            let mut due = Due::since(&cron, since, now);
            if is_late {
                if let Some(last) = due.last {
                    if has_run_since(store, &wf.id, last).await? {
                        due.last = None;
                    }
                }
            }
            if due.last.is_none() && due.to_come.is_empty() {
                continue;
            }
            report.due += 1;
            if let Err(err) = start_due_runs(store, queue, &wf.id, &due, now, &mut report).await {
                tracing::warn!(
                    workflow_id = %wf.id,
                    %err,
                    "Could not enqueue scheduled workflow run"
                );
                report.failed += 1;
            }
        }

        Ok(report)
    }

    /// Tells the workflows whose stored schedule cannot be read, each in its logs, and records
    /// that they are told: the schedules saved from then on are checked as they are saved. Asked
    /// after every tick, and does nothing once it is recorded. Answers how many it told.
    pub async fn tell_unread_schedules_once(
        store: &dyn WorkflowStore,
    ) -> Result<usize, WorkflowError> {
        if store.is_done_once(UNREAD_SCHEDULES_TOLD).await? {
            return Ok(0);
        }
        let mut told = 0;
        for wf in store.list_scheduled_workflows().await? {
            match tell_if_not_scheduled(store, &wf).await {
                Ok(is_told) => told += usize::from(is_told),
                Err(err) => tracing::warn!(
                    workflow_id = %wf.id,
                    %err,
                    "Could not tell whether a workflow's schedule can be read"
                ),
            }
        }
        store.record_done_once(UNREAD_SCHEDULES_TOLD).await?;
        Ok(told)
    }
}

/// Starts the runs of the workflow `workflow_id` that are `due`: at once for the last time that
/// has come, and at its second for each to come, which is let in, and gets its log row, when it
/// starts.
async fn start_due_runs(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    workflow_id: &str,
    due: &Due,
    now: DateTime<Utc>,
    report: &mut ScheduleTickReport,
) -> Result<(), WorkflowError> {
    let key = |due_at: DateTime<Utc>| {
        let minute = due_at.timestamp() / 60;
        format!("workflow-schedule:{workflow_id}:{minute}")
    };
    if let Some(last) = due.last {
        let run = scheduled_run(workflow_id);
        match enqueue_workflow_run(store, queue, run, Some(key(last))).await? {
            EnqueuedWorkflowRun::Scheduled { .. } => report.enqueued += 1,
            EnqueuedWorkflowRun::RefusedByPlan { .. } => report.refused_by_plan += 1,
        }
    }
    for due_at in &due.to_come {
        queue
            .enqueue(QueuedWorkflowJob {
                request: scheduled_run(workflow_id),
                delay_ms: u64::try_from((*due_at - now).num_milliseconds()).unwrap_or_default(),
                idempotency_key: Some(format!("{}:{}", key(*due_at), due_at.second())),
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

/// Whether the schedule of `wf` starts it: it is on, not archived, and has the Schedule trigger
/// (`isScheduleLive`).
fn is_live_schedule(wf: &WorkflowDefinition) -> bool {
    wf.is_enabled && !wf.is_archived && wf.trigger_id.as_deref() == Some("schedule")
}

/// Writes a `Not Scheduled` row to the logs of `wf` where its schedule cannot be read, saying
/// why: nothing starts such a workflow, and its owner would not know. Answers whether it did.
pub(crate) async fn tell_if_not_scheduled(
    store: &dyn WorkflowStore,
    wf: &WorkflowDefinition,
) -> Result<bool, WorkflowError> {
    if !is_live_schedule(wf) {
        return Ok(false);
    }
    let Some(Err(why)) = read_schedule(store, wf).await? else {
        return Ok(false);
    };
    tracing::warn!(workflow_id = %wf.id, "A workflow could not be scheduled: {why}");
    let now = Utc::now();
    store
        .save_log(WorkflowLogRecord {
            id: Uuid::new_v4().to_string(),
            project_id: wf.project_id.clone(),
            workflow_id: wf.id.clone(),
            workflow_status: WorkflowStatus::NotScheduled,
            logs: format!(
                "{}: Workflow could not be scheduled. {why}",
                crate::run_queue::run_log_time(now)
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
        .await?;
    Ok(true)
}

/// When the runs of one workflow start in a tick.
struct Due {
    /// The last time it fell due from the minute the tick was due in until now. That run starts
    /// at once, one for however many times: Node ran a late job once.
    last: Option<DateTime<Utc>>,
    /// The seconds of this minute that are still to come.
    to_come: Vec<DateTime<Utc>>,
}

impl Due {
    fn since(cron: &CronExpression, since: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        let named = |minute| seconds_named(cron, minute);
        let mut minute = truncate_to_minute(now);
        let (come, to_come): (Vec<_>, Vec<_>) = named(minute).partition(|second| *second <= now);
        let mut last = come.last().copied();
        let since = truncate_to_minute(since);
        // Whether it did at all, so that a schedule that did not is not sought minute by minute.
        let fell_due = |since| cron.next_after(since).is_some_and(|due| due <= now);
        if last.is_none() && since < minute && fell_due(since - Duration::seconds(1)) {
            while last.is_none() && minute > since {
                minute -= Duration::minutes(1);
                last = named(minute).last();
            }
        }
        Self { last, to_come }
    }
}

/// The seconds of `minute` that `cron` names.
fn seconds_named(
    cron: &CronExpression,
    minute: DateTime<Utc>,
) -> impl Iterator<Item = DateTime<Utc>> + '_ {
    (0..60)
        .map(move |second| minute + Duration::seconds(second))
        .filter(|second| cron.matches(*second))
}

/// Whether a run of the workflow was queued since it fell due at `due_at`.
async fn has_run_since(
    store: &dyn WorkflowStore,
    workflow_id: &str,
    due_at: DateTime<Utc>,
) -> Result<bool, WorkflowError> {
    // The clock that stamps a run may be behind this server's.
    let since = due_at - Duration::seconds(5);
    let runs = store.list_logs_for_workflow(workflow_id, 1).await?;
    Ok(runs.iter().any(|run| run.created_at >= since))
}

/// Truncates `dt` down to the start of its UTC minute (zero seconds and nanoseconds).
pub fn truncate_to_minute(dt: DateTime<Utc>) -> DateTime<Utc> {
    dt.with_second(0)
        .and_then(|d| d.with_nanosecond(0))
        .unwrap_or(dt)
}

/// Extracts the raw `schedule` cron string from `wf.trigger_arguments` or falls back to the
/// trigger node inside `wf.graph` (handling legacy pre-upgrade workflows).
pub fn extract_schedule_pattern(wf: &WorkflowDefinition) -> Option<String> {
    let from_args = wf
        .trigger_arguments
        .get("schedule")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let Some(s) = from_args {
        return Some(s.to_string());
    }
    wf.graph
        .trigger_node()
        .and_then(|node| node.arguments.get("schedule"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// When `wf` runs, its schedule read with its variables filled in, or why it cannot be read, in
/// Node's words (`QueueWorkflow.resolveScheduleCron`). `None` for one that names no schedule.
async fn read_schedule(
    store: &dyn WorkflowStore,
    wf: &WorkflowDefinition,
) -> Result<Option<Result<CronExpression, String>>, WorkflowError> {
    let Some(raw) = extract_schedule_pattern(wf) else {
        return Ok(None);
    };
    if !raw.contains("{{") {
        return Ok(Some(read_cron(&raw, &raw)));
    }
    let mut variables = store.list_variables(&wf.project_id, &wf.id).await?;
    if wf.run_as.should_withhold_global_variables() {
        variables.retain(|variable| variable.workflow_id.is_some());
    }
    // The words quote the schedule as it reads with its variables, for all who read the logs.
    let secrets = get_secret_workflow_variable_values(&variables);
    let read = fill_in_variables(&raw, &variables).and_then(|resolved| read_cron(&raw, &resolved));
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
    use crate::engine::{InMemoryWorkflowQueue, InMemoryWorkflowStore};
    use crate::types::{
        WorkflowEdge, WorkflowGraph, WorkflowNode, WorkflowRunAs, WorkflowStatus, WorkflowVariable,
        WorkflowVariableType,
    };
    use chrono::TimeZone;
    use serde_json::{json, Map};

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

    /// A time of the day the tests tick on.
    fn at(hour: u32, minute: u32, second: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 15, hour, minute, second)
            .single()
            .unwrap_or_default()
    }

    /// Two hours in which nobody ticked: a server that was off, or that left the schedules to a
    /// Node server until that stopped.
    #[tokio::test]
    async fn a_late_tick_runs_once_what_fell_due_meanwhile_and_has_not_run(
    ) -> Result<(), WorkflowError> {
        let store = InMemoryWorkflowStore::default();
        let queue = InMemoryWorkflowQueue::default();
        // Node's server ran the first at nine, and the second at ten the day before, both a
        // second early by the database's clock.
        for (id, schedule, ran_at) in [
            ("at-nine", "0 9 * * *", at(9, 0, 0)),
            ("at-ten", "0 10 * * *", at(10, 0, 0) - Duration::days(1)),
        ] {
            store.upsert_workflow(scheduled_wf(id, schedule, true, false));
            WorkflowScheduler::tick(&store, &queue, ran_at).await?;
            if let Some(mut run) = store.list_logs_for_workflow(id, 1).await?.pop() {
                run.created_at = ran_at - Duration::seconds(1);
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
        assert_eq!((report.due, report.enqueued), (4, 5));
        let queued = |id: &str, due_at: DateTime<Utc>| {
            let key = format!("workflow-schedule:{id}:{}", due_at.timestamp() / 60);
            queue
                .queued_jobs()
                .iter()
                .any(|job| job.idempotency_key.as_ref() == Some(&key))
        };
        assert!(queued("every-minute", at(10, 30, 0)));
        assert!(queued("at-ten", at(10, 0, 0)));
        assert!(queued("at-a-second", at(10, 0, 30)));
        assert!(queued("by-seconds", at(10, 30, 20)));
        let to_come: Vec<u64> = queue
            .queued_jobs()
            .iter()
            .filter(|job| job.delay_ms > 0)
            .map(|job| job.delay_ms)
            .collect();
        assert_eq!(to_come, [20_000]);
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
