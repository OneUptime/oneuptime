//! The convergence half of Network Alert Policies, as Node's
//! `NetworkAlertPolicy:ReconcilePolicies` job runs it every five minutes: the policies an event
//! could not finish - a bulk write of devices, a run its monitor budget capped, a plan that has
//! room again - are synced ([`crate::network_alert_policy_engine`]), those never synced first,
//! then the stalest.
//!
//! The budget and the plan's verdict are a project's, shared by its policies in one sweep: a
//! project whose plan refused another monitor, or whose budget is spent, is left for the next
//! sweep after its first such policy. A sweep stops between policies once its deadline passes or
//! it has spent [`SOFT_BUDGET_SHARE_PERCENT`] of its time limit: what it did not reach is still
//! the stalest, and leads the next one.

use crate::network_alert_policy_engine::{
    policies_to_sync, MonitorPlanCheck, PolicyEngine, PolicyRunContext,
};
use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const RECONCILE_POLICIES: &str = "NetworkAlertPolicy:ReconcilePolicies";

/// A sweep's time limit (`SWEEP_TIMEOUT_MINUTES`), the catalog's timeout.
pub const SWEEP_TIMEOUT_MINUTES: i64 = 4;

/// How much of its time limit a sweep spends before it stops between policies.
pub const SOFT_BUDGET_SHARE_PERCENT: i64 = 80;

/// What a sweep did, by project.
#[derive(Debug, Clone, Default)]
pub struct ReconcileSweep {
    /// Policies synced.
    pub synced: u64,
    /// Each project's run.
    pub runs: Vec<PolicyRunContext>,
}

/// One sweep (`NetworkAlertPolicy:ReconcilePolicies`).
pub async fn sweep(
    deps: &ExecutorDeps,
    plans: &MonitorPlanCheck,
    deadline: &JobDeadline,
) -> Result<ReconcileSweep, HandlerError> {
    let started = Utc::now();
    let soft_budget_ends =
        started + Duration::seconds(SWEEP_TIMEOUT_MINUTES * 60 * SOFT_BUDGET_SHARE_PERCENT / 100);
    let policies = policies_to_sync(&deps.pool)
        .await
        .map_err(|err| HandlerError::Failed(err.to_string()))?;
    let engine = PolicyEngine::new(deps.service.as_ref(), &deps.pool, plans);
    let mut runs: HashMap<Uuid, PolicyRunContext> = HashMap::new();
    let mut order: Vec<Uuid> = Vec::new();
    let mut synced = 0u64;
    for (policy_id, project_id) in &policies {
        if deadline.has_passed() || Utc::now() > soft_budget_ends {
            tracing::debug!(
                "NetworkAlertPolicy:ReconcilePolicies - stopping after {synced} of {} policies — {}. The rest are still the stalest and lead the next one.",
                policies.len(),
                if deadline.has_passed() {
                    "the run's deadline has passed"
                } else {
                    "out of time for this sweep"
                }
            );
            break;
        }
        let run = runs.entry(*project_id).or_insert_with(|| {
            order.push(*project_id);
            PolicyRunContext::new(*project_id)
        });
        // A project whose plan refused another monitor, or whose budget is spent, is skipped
        // for the rest of the sweep.
        if run.is_stopped || run.is_truncated {
            continue;
        }
        match engine.sync_policy(*policy_id, run).await {
            Ok(_) => synced += 1,
            Err(err) => tracing::error!(
                project_id = %project_id,
                "NetworkAlertPolicy:ReconcilePolicies - Error syncing policy {policy_id}: {err}"
            ),
        }
    }
    let runs: Vec<PolicyRunContext> = order
        .into_iter()
        .filter_map(|project_id| runs.remove(&project_id))
        .collect();
    for run in &runs {
        if run.monitors_created == 0
            && run.monitors_deleted == 0
            && run.monitors_adopted == 0
            && run.monitors_paused == 0
            && !run.is_stopped
        {
            continue;
        }
        let capped = if run.is_truncated {
            "; capped — the next tick will continue"
        } else {
            ""
        };
        let stopped = run
            .plan_exception
            .as_deref()
            .map(|exception| format!("; stopped: {exception}"))
            .unwrap_or_default();
        tracing::info!(
            project_id = %run.project_id,
            "NetworkAlertPolicy:ReconcilePolicies - project {}: {} monitor(s) provisioned, {} adopted, {} removed, {} paused{capped}{stopped}.",
            run.project_id,
            run.monitors_created,
            run.monitors_adopted,
            run.monitors_deleted,
            run.monitors_paused
        );
    }
    Ok(ReconcileSweep { synced, runs })
}

#[derive(Debug)]
struct ReconcilePolicies {
    deps: ExecutorDeps,
    plans: MonitorPlanCheck,
}

#[async_trait]
impl DomainJobExecutor for ReconcilePolicies {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let swept = sweep(&self.deps, &self.plans, &ctx.deadline).await?;
        let created: usize = swept.runs.iter().map(|run| run.monitors_created).sum();
        Ok(JobExecutionResult {
            records_processed: swept.synced,
            summary: format!(
                "Synced {} network alert polic(ies) across {} project(s); {created} monitor(s) provisioned.",
                swept.synced,
                swept.runs.len()
            ),
        })
    }
}

/// Puts `NetworkAlertPolicy:ReconcilePolicies` on the worker's executors, holding the policies'
/// monitors to the plans the server's settings define.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let plans = MonitorPlanCheck::from_env(&deps.env, deps.billing_enabled);
    registry.register_job(
        RECONCILE_POLICIES,
        Arc::new(ReconcilePolicies {
            deps: deps.clone(),
            plans,
        }),
    );
}
