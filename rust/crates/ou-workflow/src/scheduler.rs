//! Scheduled workflows. Every minute, each enabled, non-archived workflow with
//! `triggerId = 'schedule'` has its schedule read with its `{{local.variables.*}}` /
//! `{{global.variables.*}}` filled in, and the runs due in that minute are started: a schedule
//! with seconds runs at those seconds. A schedule that cannot be read starts nothing, and the
//! workflow's logs say so: when it is saved, when a variable it names is, and once for those an
//! installation holds when it starts on this server.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Timelike, Utc};
use ou_config::TextRoom;
use ou_workers::cron::CronExpression;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::engine::{
    enqueue_workflow_run, EnqueuedWorkflowRun, QueuedWorkflowJob, WorkflowQueue, WorkflowStore,
};
use crate::redaction::{get_secret_workflow_variable_values, redact_secrets_from_string};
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
        let minute = truncate_to_minute(now);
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
            let seconds: Vec<i64> = (0..60)
                .filter(|second| cron.matches(minute + Duration::seconds(*second)))
                .collect();
            if seconds.is_empty() {
                continue;
            }
            report.due += 1;
            if let Err(err) =
                start_due_runs(store, queue, &wf.id, (minute, &seconds), now, &mut report).await
            {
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

/// Starts the runs of the workflow `workflow_id` due at `seconds` of `minute`: at once where the
/// second has come - one run, however many have, as a late job of Node's ran once - and each
/// other one at its second. Such a run is let in, and gets its log row, when it starts.
async fn start_due_runs(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    workflow_id: &str,
    (minute, seconds): (DateTime<Utc>, &[i64]),
    now: DateTime<Utc>,
    report: &mut ScheduleTickReport,
) -> Result<(), WorkflowError> {
    let key = format!(
        "workflow-schedule:{workflow_id}:{}",
        minute.timestamp() / 60
    );
    let wait_for = |second: i64| (minute + Duration::seconds(second) - now).num_milliseconds();
    let (come, to_come): (Vec<i64>, Vec<i64>) =
        seconds.iter().partition(|second| wait_for(**second) <= 0);
    if !come.is_empty() {
        let run = scheduled_run(workflow_id);
        match enqueue_workflow_run(store, queue, run, Some(key.clone())).await? {
            EnqueuedWorkflowRun::Scheduled { .. } => report.enqueued += 1,
            EnqueuedWorkflowRun::RefusedByPlan { .. } => report.refused_by_plan += 1,
        }
    }
    for second in to_come {
        queue
            .enqueue(QueuedWorkflowJob {
                request: scheduled_run(workflow_id),
                delay_ms: u64::try_from(wait_for(second)).unwrap_or_default(),
                idempotency_key: Some(format!("{key}:{second}")),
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
        data: json!({}),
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
            step_trace: Vec::new(),
            trigger_values: Value::Null,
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
    use serde_json::Map;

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
