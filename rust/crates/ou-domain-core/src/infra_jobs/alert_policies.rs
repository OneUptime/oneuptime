//! The two jobs that give the devices of Network Alert Policies their monitors
//! ([`crate::network_alert_policy_engine`]).
//!
//! `NetworkAlertPolicy:SyncSavedPolicy` syncs one policy that was just saved: a policy may cover
//! hundreds of devices, and whoever saves it does not wait for the monitor of each.
//!
//! `NetworkAlertPolicy:ReconcilePolicies` runs every five minutes, as Node's: the policies an
//! event could not finish - a bulk write of devices, a run its monitor budget capped, a plan that
//! has room again - are synced: those that were turned off and still have monitors that run, then
//! those never synced, then the stalest.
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
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const RECONCILE_POLICIES: &str = "NetworkAlertPolicy:ReconcilePolicies";

/// The job that syncs a policy that was just saved.
pub const SYNC_SAVED_POLICY: &str = "NetworkAlertPolicy:SyncSavedPolicy";

/// The jobs of alert policies that Node's catalog does not have.
static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: SYNC_SAVED_POLICY,
    domain: JobDomain::Network,
    kind: JobKind::OneOff,
    queue: QueueName::Worker,
    timeout_ms: 900_000,
    allow_overlap: false,
    is_enterprise: false,
}];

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

/// Queues the job that syncs a policy that was just saved. `is_on_new_template` says that it was
/// made, or pointed at another template
/// ([`PolicyEngine::sync_policy_on_new_template`]). A save that comes while the job of the one
/// before runs is synced after it. Never fails the save: the sweep syncs a policy whose job could
/// not be queued.
pub(crate) async fn queue_policy_sync(pool: &PgPool, policy_id: Uuid, is_on_new_template: bool) {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": SYNC_SAVED_POLICY,
            "data": {
                "networkAlertPolicyId": policy_id,
                "isOnNewTemplate": is_on_new_template,
            },
        }),
    );
    job.waiting_dedup_key = Some(format!(
        "network-alert-policy:{policy_id}:{is_on_new_template}"
    ));
    if let Err(error) = PgJobQueue::new(pool.clone()).enqueue(&job).await {
        tracing::warn!(
            policy_id = %policy_id,
            error = %error,
            "Could not queue the sync of network alert policy {policy_id}; the next sweep syncs it"
        );
    }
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
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    "NetworkAlertPolicy:ReconcilePolicies - Error syncing policy {policy_id}: {err}"
                );
                one_failed("network alert policies", &err);
            }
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

#[derive(Debug)]
struct SyncSavedPolicy {
    deps: ExecutorDeps,
    plans: MonitorPlanCheck,
}

#[async_trait]
impl DomainJobExecutor for SyncSavedPolicy {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = &ctx.payload["data"];
        let policy_id = data["networkAlertPolicyId"].as_str();
        let policy_id = policy_id
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| HandlerError::Failed("The job names no alert policy.".to_string()))?;
        let engine = PolicyEngine::new(self.deps.service.as_ref(), &self.deps.pool, &self.plans);
        let mut run = PolicyRunContext::new(Uuid::nil());
        let synced = if data["isOnNewTemplate"] == Value::Bool(true) {
            engine
                .sync_policy_on_new_template(policy_id, &mut run)
                .await
        } else {
            engine.sync_policy(policy_id, &mut run).await
        };
        let synced = synced.map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: u64::from(synced.is_some()),
            summary: synced.map_or_else(
                || format!("Network alert policy {policy_id} is gone."),
                |done| {
                    format!(
                        "Network alert policy {policy_id} covers {} device(s): {} monitor(s) provisioned, {} adopted, {} paused or resumed, {} removed.",
                        done.covered_devices,
                        done.monitors_created,
                        done.monitors_adopted,
                        done.monitors_updated,
                        done.monitors_deleted
                    )
                },
            ),
        })
    }
}

/// Puts the two jobs on the worker's executors, holding the policies' monitors to the plans the
/// server's settings define.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let plans = MonitorPlanCheck::from_env(&deps.env, deps.billing_enabled);
    registry.register_job(
        RECONCILE_POLICIES,
        Arc::new(ReconcilePolicies {
            deps: deps.clone(),
            plans: plans.clone(),
        }),
    );
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
    registry.register_job(
        SYNC_SAVED_POLICY,
        Arc::new(SyncSavedPolicy {
            deps: deps.clone(),
            plans,
        }),
    );
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::execution::DeadlineReason;
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use std::time::Duration as StdDuration;

    #[tokio::test]
    async fn alert_policies_reconcile_sweep_and_executor_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ExecutorDeps::new(pool.clone(), service, cache);

        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);

        let pid = Uuid::new_v4();
        let tpl1 = Uuid::new_v4();
        let tpl2 = Uuid::new_v4();
        let pol1 = Uuid::new_v4();
        let pol2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'AlertPol', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ap-{}", pid.simple()))
        .execute(&pool)
        .await?;
        let status_id = Uuid::new_v4();
        let probe_id = Uuid::new_v4();
        let dev_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "isGlobalProbe", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'APProbe', $3, 'k', '1.0', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(probe_id)
        .bind(pid)
        .bind(format!("pr-{}", probe_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Operational', $3, '#00ff00', 1, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(status_id)
        .bind(pid)
        .bind(format!("op-{}", status_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "probeId", "name", "slug", "hostname", "isArchived", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, 'core-sw', $4, '10.10.0.1', FALSE, NOW(), NOW(), 1)"#,
        )
        .bind(dev_id)
        .bind(pid)
        .bind(probe_id)
        .bind(format!("dev-{}", dev_id.simple()))
        .execute(&pool)
        .await?;
        for (tpl_id, tpl_name, pol_id, pol_name) in [
            (tpl1, "Net Tpl 1", pol1, "Pol 1"),
            (tpl2, "Net Tpl 2", pol2, "Pol 2"),
        ] {
            sqlx::query(
                r#"INSERT INTO "MonitorTemplate" (
                       "_id", "projectId", "templateName", "slug", "monitorType", "monitorSteps",
                       "createdAt", "updatedAt", "version"
                   ) VALUES (
                       $1, $2, $3, $4, 'Network Device',
                       '{"_type":"MonitorSteps","value":{"monitorStepsInstanceArray":[{"_type":"MonitorStep","value":{"id":"s1","networkDeviceMonitor":{"networkDeviceId":""}}}]}}'::jsonb,
                       NOW(), NOW(), 1
                   )"#,
            )
            .bind(tpl_id)
            .bind(pid)
            .bind(tpl_name)
            .bind(format!("mt-{}", tpl_id.simple()))
            .execute(&pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "NetworkAlertPolicy" (
                       "_id", "projectId", "monitorTemplateId", "name", "scope", "isEnabled",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, '{}'::jsonb, TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(pol_id)
            .bind(pid)
            .bind(tpl_id)
            .bind(pol_name)
            .execute(&pool)
            .await?;
        }

        let plans = MonitorPlanCheck::from_env(&deps.env, false);

        // 1. Expired deadline stops before syncing any policy
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(10));
        expired.end(DeadlineReason::Timeout("test".into()));
        let stopped = sweep(&deps, &plans, &expired).await?;
        assert_eq!(stopped.synced, 0);

        // 2. Billing-stopped project (unpaid) stops after first policy and skips second (run.is_stopped)
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid', "paymentProviderPlanId" = 'plan_free_m' WHERE "_id" = $1"#,
        )
        .bind(pid)
        .execute(&pool)
        .await?;
        let env_bill = ou_config::EnvSource::from_pairs([
            (
                "SUBSCRIPTION_PLAN_FREE",
                "Free,plan_free_m,plan_free_y,0,0,0",
            ),
            ("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "1"),
        ]);
        let plans_bill = MonitorPlanCheck::from_env(&env_bill, true);
        let bill_res = sweep(
            &deps,
            &plans_bill,
            &JobDeadline::with_timeout(StdDuration::from_secs(30)),
        )
        .await?;
        assert!(bill_res.runs.iter().any(|r| r.is_stopped));

        // 3. Normal ReconcilePolicies executor syncs both policies and provisions monitors
        let spec = ou_workers::catalog::find_job_spec(RECONCILE_POLICIES, false)
            .or_else(|| ou_workers::catalog::find_job_spec(RECONCILE_POLICIES, true))
            .ok_or("missing reconcile spec")?;
        let exec = ReconcilePolicies { deps, plans };
        let ctx = WorkerJobContext::new(
            RECONCILE_POLICIES,
            QueueName::Worker,
            json!({}),
            JobDeadline::with_timeout(StdDuration::from_secs(30)),
        );
        let res = exec.execute(spec, &ctx).await?;
        assert!(res.records_processed >= 2);
        assert!(res.summary.contains("Synced"));
        Ok(())
    }
}
