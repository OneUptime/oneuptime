//! Scheduled workflow discovery and execution (`#14457` Finding 2): evaluates enabled,
//! non-archived workflows with `triggerId = 'schedule'` every minute, resolves any
//! `{{local.variables.*}}` / `{{global.variables.*}}` references in their cron expression,
//! and queues due runs through [`enqueue_workflow_run`] under a per-(workflow, minute)
//! deduplication key.

use std::collections::BTreeMap;

use chrono::{DateTime, Timelike, Utc};
use ou_workers::cron::CronExpression;
use serde_json::{json, Value};

use crate::engine::{enqueue_workflow_run, EnqueuedWorkflowRun, WorkflowQueue, WorkflowStore};
use crate::template::{StorageMap, TemplateEngine};
use crate::types::{ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError};

/// Scheduled cron job name registered on `WorkerRuntime` to fire due scheduled workflows.
pub const WORKFLOW_SCHEDULE_JOB_NAME: &str = "Workflow:RunScheduledWorkflows";

/// Scheduled cron job name for stuck/zombie workflow sweeping (`TimeoutJobsSweeper`).
pub const WORKFLOW_TIMEOUT_JOB_NAME: &str = "Workflow:TimeoutJobs";

/// Summary returned by one 1-minute tick of [`WorkflowScheduler`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScheduleTickReport {
    /// Total enabled, non-archived scheduled workflows inspected.
    pub evaluated: usize,
    /// Workflows whose cron expression matched the current UTC minute.
    pub due: usize,
    /// Due workflows successfully enqueued with a `Scheduled` `WorkflowLog`.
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
        let minute_dt = truncate_to_minute(now);
        let minute_epoch = minute_dt.timestamp() / 60;
        let workflows = store.list_scheduled_workflows().await?;
        let mut report = ScheduleTickReport {
            evaluated: workflows.len(),
            ..ScheduleTickReport::default()
        };

        for wf in workflows {
            if !wf.is_enabled || wf.is_archived || wf.trigger_id.as_deref() != Some("schedule") {
                continue;
            }
            let Some(raw_schedule) = extract_schedule_pattern(&wf) else {
                report.skipped_invalid_cron += 1;
                continue;
            };
            let resolved_cron = match resolve_schedule_pattern(store, &wf, &raw_schedule).await {
                Ok(Some(cron)) => cron,
                Ok(None) => {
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

            let normalized_cron = normalize_cron_alias(&resolved_cron);
            let expr = match CronExpression::parse(normalized_cron) {
                Ok(expr) => expr,
                Err(err) => {
                    tracing::warn!(
                        workflow_id = %wf.id,
                        schedule = %resolved_cron,
                        %err,
                        "Skipping scheduled workflow with invalid cron expression"
                    );
                    report.skipped_invalid_cron += 1;
                    continue;
                }
            };

            if !expr.matches(minute_dt) {
                continue;
            }

            report.due += 1;
            let dedup_key = format!("workflow-schedule:{}:{minute_epoch}", wf.id);
            let req = ExecuteWorkflowRequest {
                workflow_id: wf.id.clone(),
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
            };

            match enqueue_workflow_run(store, queue, req, Some(dedup_key)).await {
                Ok(EnqueuedWorkflowRun::Scheduled { .. }) => {
                    report.enqueued += 1;
                }
                Ok(EnqueuedWorkflowRun::RefusedByPlan { .. }) => {
                    report.refused_by_plan += 1;
                }
                Err(err) => {
                    tracing::warn!(
                        workflow_id = %wf.id,
                        %err,
                        "Could not enqueue scheduled workflow run"
                    );
                    report.failed += 1;
                }
            }
        }

        Ok(report)
    }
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

async fn resolve_schedule_pattern(
    store: &dyn WorkflowStore,
    wf: &WorkflowDefinition,
    raw_schedule: &str,
) -> Result<Option<String>, WorkflowError> {
    if !raw_schedule.contains("{{") {
        return Ok(Some(raw_schedule.trim().to_string()));
    }
    let variables = store.list_variables(&wf.project_id, &wf.id).await?;
    let withhold_global = wf.run_as.should_withhold_global_variables();
    let mut storage = StorageMap::default();
    for var in &variables {
        if var.workflow_id.is_some() {
            storage.local_variables.insert(
                var.name.clone(),
                Value::String(var.effective_value().to_string()),
            );
        } else if !withhold_global {
            storage.global_variables.insert(
                var.name.clone(),
                Value::String(var.effective_value().to_string()),
            );
        }
    }
    let storage_obj = storage.to_json_object();
    let rendered = TemplateEngine::render_value(
        &storage_obj,
        &Value::String(raw_schedule.to_string()),
        false,
        None,
    )
    .map_err(|err| WorkflowError::BadData(err.reason))?;
    let resolved = rendered
        .as_str()
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    if resolved.is_empty() || resolved.contains("{{") {
        return Ok(None);
    }
    Ok(Some(resolved))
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
