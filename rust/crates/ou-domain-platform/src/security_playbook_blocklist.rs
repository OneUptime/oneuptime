//! Blocklist Reconciler (`#14476`, `#14511`). The playbook runs are `ou-domain-security`'s.
//!
//! - `SecurityBlocklist:ReconcileSecurityBlocklist`: queues one deduplicated
//!   `SecurityBlocklist:ReconcileProject` job per due project across the 10-minute UUID sweep, due
//!   enforcement rows (respecting `retryAt`, read-back intervals, pending watch, and feed lag),
//!   and Cloudflare connections with pending setup/check/removal work.
//! - `SecurityBlocklist:ReconcileProject`: reconciles one project's blocklist across all 8
//!   destination kinds (Cloudflare, AWS WAF, Azure WAF, Cloud Armor, Firewall Feeds, Microsoft
//!   Defender, CrowdStrike Falcon, and CrowdSec), respecting per-destination locks, held-back
//!   protections, exponential retry backoff, and destination confirmations.
//! - `SecurityBlocklist:ExpireSecurityBlocks`: marks active blocks past `expiresAt` as `Expired`,
//!   writes case timeline entries, and reconciles affected projects.
//! - `SecurityAutomaticResponse:RecordBlocksTakingHold`, `SecurityAutomaticResponse:LiftOnDoubt`,
//!   `SecurityAutomaticResponse:FinishTrials`: the automatic response policies' sweeps
//!   ([`crate::security_automatic_response`]); their decisions are `ou-domain-security`'s.

use crate::security_automatic_response::{doubt, recorder, trial};
use crate::security_blocklist_reconciler::{queue_due_projects, reconcile_project, ReconcileDeps};
use crate::security_data_hooks::security_block_timeline::{
    block_expired_markdown, write as write_timeline, TimelineLine, COLOR_ENDED,
};
use crate::security_data_hooks::security_blocklist_jobs::take_whole_pass_request;
use crate::security_detection::{default_ssrf_policy, job_data, job_uuid};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::AtomicCacheBackend;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, RecordChange};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_runtime::job_failures::one_failed;
use ou_security_connectors::transport::ConnectorTransport;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Blocklist Reconciler & Expiration
// ============================================================================

/// Summary returned by [`reconcile_project_blocklist`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct BlocklistReconcileSummary {
    /// Enforcements removed for expired/lifted/gone blocks.
    pub removed: u64,
    /// Enforcements actively applied to destinations.
    pub applied: u64,
    /// Enforcements pending provider propagation or firewall poll.
    pub pending: u64,
    /// Enforcements that failed against an external API or were unsupported/overflowed.
    pub failed: u64,
}

/// Enqueues one `SecurityBlocklist:ReconcileProject` job per due project across all sources
/// (`SecurityBlocklist:ReconcileSecurityBlocklist`).
pub async fn queue_due_project_blocklists(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<usize, String> {
    let reconcile_deps = ReconcileDeps::from_executor_deps(deps, ssrf_policy.clone());
    queue_due_projects(&reconcile_deps, Utc::now()).await
}

/// Reconciles all projects with pending/active/lifted/expired `"SecurityBlock"` rows directly.
pub async fn reconcile_all_project_blocklists(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId" FROM "SecurityBlock"
           WHERE "deletedAt" IS NULL
             AND "state" IN ('Active', 'Expired', 'Lifted')
           LIMIT 200"#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to list projects for blocklist reconcile: {err}"))?;

    let mut total = BlocklistReconcileSummary::default();
    for pid in project_ids {
        let one = reconcile_project_blocklist(deps, pid, ssrf_policy).await?;
        total.removed += one.removed;
        total.applied += one.applied;
        total.pending += one.pending;
        total.failed += one.failed;
    }
    Ok(total)
}

/// Reconciles one project's blocklist across all 8 destination kinds (Cloudflare, AWS WAF, Azure
/// WAF, Cloud Armor, Firewall Feeds, Microsoft Defender, CrowdStrike Falcon, and CrowdSec).
pub async fn reconcile_project_blocklist(
    deps: &ExecutorDeps,
    project_id: Uuid,
    ssrf_policy: &SsrfPolicy,
) -> Result<BlocklistReconcileSummary, String> {
    reconcile_project_blocklist_with_transport(deps, project_id, ssrf_policy, None).await
}

/// Reconciles one project's blocklist using an optional custom [`ConnectorTransport`] (for tests).
pub async fn reconcile_project_blocklist_with_transport(
    deps: &ExecutorDeps,
    project_id: Uuid,
    ssrf_policy: &SsrfPolicy,
    transport: Option<Arc<dyn ConnectorTransport>>,
) -> Result<BlocklistReconcileSummary, String> {
    let mut reconcile_deps = ReconcileDeps::from_executor_deps(deps, ssrf_policy.clone())
        .with_fast_polling(ssrf_policy.allow_private_networks);
    if let Some(transport) = transport {
        reconcile_deps = reconcile_deps.with_transport(transport);
    }
    let pass = reconcile_project(&reconcile_deps, project_id, Utc::now(), false).await?;
    Ok(BlocklistReconcileSummary {
        removed: pass.removed,
        applied: pass.applied,
        pending: pass.pending,
        failed: pass.failed,
    })
}

/// Expires active `"SecurityBlock"` rows whose `expiresAt <= NOW()`, writes case
/// timeline entries, and runs blocklist reconciliation for affected projects.
pub async fn expire_security_blocks(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
) -> Result<u64, String> {
    expire_security_blocks_with_transport(deps, ssrf_policy, None).await
}

/// Expires active `"SecurityBlock"` rows and reconciles affected projects using an optional
/// custom [`ConnectorTransport`] (for tests).
pub async fn expire_security_blocks_with_transport(
    deps: &ExecutorDeps,
    ssrf_policy: &SsrfPolicy,
    transport: Option<Arc<dyn ConnectorTransport>>,
) -> Result<u64, String> {
    let now = Utc::now();
    let rows = sqlx::query(
        r#"UPDATE "SecurityBlock"
           SET "state" = 'Expired', "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "state" = 'Active'
             AND "expiresAt" IS NOT NULL
             AND "expiresAt" <= NOW()
           RETURNING "_id", "projectId", "securityCaseId", "value", "createdAt", "expiresAt""#,
    )
    .fetch_all(&deps.pool)
    .await
    .map_err(|err| format!("Failed to expire SecurityBlocks: {err}"))?;

    let mut affected_projects: BTreeSet<Uuid> = BTreeSet::new();
    for r in &rows {
        let project_id: Uuid = r.try_get("projectId").map_err(|e| e.to_string())?;
        let case_id: Option<Uuid> = r.try_get("securityCaseId").unwrap_or(None);
        let value: String = r.try_get("value").unwrap_or_default();
        let created_at: DateTime<Utc> = r
            .try_get::<Option<DateTime<Utc>>, _>("createdAt")
            .ok()
            .flatten()
            .unwrap_or(now);
        let expires_at: Option<DateTime<Utc>> = r.try_get("expiresAt").ok().flatten();
        affected_projects.insert(project_id);
        let block_id: Uuid = r.try_get("_id").map_err(|e| e.to_string())?;
        tell_block_ended(&deps.service, project_id, block_id).await;
        if let Some(cid) = case_id {
            let pid_str = project_id.to_string();
            let cid_str = cid.to_string();
            let markdown = block_expired_markdown(&value, created_at, expires_at);
            write_timeline(
                deps.service.as_ref(),
                Some(&deps.pool),
                &TimelineLine {
                    project_id: &pid_str,
                    security_case_id: Some(&cid_str),
                    markdown: &markdown,
                    color: COLOR_ENDED,
                    user_id: None,
                    posted_at: Some(now),
                },
            )
            .await;
        }
    }

    for pid in affected_projects {
        if let Err(error) =
            reconcile_project_blocklist_with_transport(deps, pid, ssrf_policy, transport.clone())
                .await
        {
            tracing::warn!(
                project_id = %pid,
                %error,
                "SecurityBlocklist: failed to reconcile project after expiring blocks"
            );
            one_failed("blocklists", &error);
        }
    }
    Ok(rows.len() as u64)
}

/// Tells the project's audit log that a block ended by itself: OneUptime's own change
/// (`SecurityBlockExpiry.expireBlock`).
async fn tell_block_ended(service: &PgService, project_id: Uuid, block_id: Uuid) {
    let Some(table) = find_table("SecurityBlock") else {
        return;
    };
    let state = |state: &str| PgRow::from_iter([("state".to_string(), json!(state))]);
    let (before, after) = (state("Active"), state("Expired"));
    let ended = RecordChange::new(block_id, Some(project_id), Some(before), after);
    service
        .record_update_in_audit_log(table, ended, &InteractionProps::root())
        .await;
}

// ============================================================================
// Worker Executor
// ============================================================================

/// `DomainJobExecutor` for `SecurityBlocklist:*` and `SecurityAutomaticResponse:*` jobs
/// (`#14476`, `#14511`).
pub struct SecurityPlaybookBlocklistExecutor {
    deps: ExecutorDeps,
    clouds: Option<Arc<Clouds>>,
    transport: Option<Arc<dyn ConnectorTransport>>,
    lock_cache: Option<Arc<dyn AtomicCacheBackend>>,
    fast_polling: bool,
}

impl std::fmt::Debug for SecurityPlaybookBlocklistExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecurityPlaybookBlocklistExecutor")
            .field("has_clouds_override", &self.clouds.is_some())
            .field("has_transport_override", &self.transport.is_some())
            .field("has_lock_cache_override", &self.lock_cache.is_some())
            .field("fast_polling", &self.fast_polling)
            .finish_non_exhaustive()
    }
}

impl SecurityPlaybookBlocklistExecutor {
    /// Creates a new blocklist executor.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self {
            deps,
            clouds: None,
            transport: None,
            lock_cache: None,
            fast_polling: false,
        }
    }

    /// Overrides the `Clouds` client (used by mock-server integration tests).
    #[must_use]
    pub fn with_clouds(mut self, clouds: Arc<Clouds>) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Overrides the `ConnectorTransport` (used by mock-server integration tests).
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = Some(transport);
        self
    }

    /// Overrides the atomic lock backend (used by lock-contention tests).
    #[must_use]
    pub fn with_lock_cache(mut self, lock_cache: Arc<dyn AtomicCacheBackend>) -> Self {
        self.lock_cache = Some(lock_cache);
        self
    }

    /// Enables fast bulk-operation polling (used by tests).
    #[must_use]
    pub fn with_fast_polling(mut self, fast: bool) -> Self {
        self.fast_polling = fast;
        self
    }

    fn build_reconcile_deps(&self, policy: SsrfPolicy) -> ReconcileDeps {
        let mut rdeps = ReconcileDeps::from_executor_deps(&self.deps, policy)
            .with_fast_polling(self.fast_polling);
        if let Some(ref c) = self.clouds {
            rdeps = rdeps.with_clouds(Arc::clone(c));
        }
        if let Some(ref t) = self.transport {
            rdeps = rdeps.with_transport(Arc::clone(t));
        }
        if let Some(ref l) = self.lock_cache {
            rdeps = rdeps.with_lock_cache(Some(Arc::clone(l)));
        }
        rdeps
    }
}

#[async_trait]
impl DomainJobExecutor for SecurityPlaybookBlocklistExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let policy = default_ssrf_policy(&self.deps);
        match spec.name {
            "SecurityBlocklist:ReconcileSecurityBlocklist" => {
                let rdeps = self.build_reconcile_deps(policy);
                let queued = queue_due_projects(&rdeps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: queued as u64,
                    summary: format!("Queued {queued} project blocklist reconcile job(s)"),
                })
            }
            "SecurityBlocklist:ReconcileProject" => {
                let pid = job_uuid(ctx, "projectId").ok_or_else(|| {
                    HandlerError::Failed(
                        "SecurityBlocklist:ReconcileProject requires `projectId`.".to_string(),
                    )
                })?;
                let rdeps = self.build_reconcile_deps(policy);
                let payload_only_due = job_data(ctx)
                    .get("onlyDue")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                // Always take any pending whole-pass request; when one was requested, upgrade
                // an only-due job to a full pass (matching Node's ReconcileProject worker).
                let whole_pass_requested =
                    take_whole_pass_request(rdeps.lock_cache.as_deref(), &pid.to_string()).await;
                let only_due = payload_only_due && !whole_pass_requested;
                let pass = reconcile_project(&rdeps, pid, Utc::now(), only_due)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: pass.removed + pass.applied + pass.pending + pass.failed,
                    summary: format!(
                        "Reconciled project {pid} blocklist (destinations={}, skipped={}, removed={}, applied={}, pending={}, failed={})",
                        pass.destinations, pass.skipped, pass.removed, pass.applied, pass.pending, pass.failed
                    ),
                })
            }
            "SecurityBlocklist:ExpireSecurityBlocks" => {
                let count = expire_security_blocks(&self.deps, &policy)
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: count,
                    summary: format!("Expired {count} security block(s) and queued removal"),
                })
            }
            "SecurityAutomaticResponse:RecordBlocksTakingHold" => {
                let sweep = recorder::record_blocks_taking_hold(
                    &self.deps,
                    Utc::now(),
                    &ctx.deadline,
                    recorder::RECORDS_PER_PAGE,
                )
                .await
                .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: sweep.held,
                    summary: format!(
                        "{} automatic block(s) took hold, {} record(s) left for the next run",
                        sweep.held, sweep.left
                    ),
                })
            }
            "SecurityAutomaticResponse:LiftOnDoubt" => {
                let lifted = doubt::lift_on_doubt(&self.deps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: lifted,
                    summary: format!(
                        "Lifted {lifted} automatic block(s) a signed-in user was seen from"
                    ),
                })
            }
            "SecurityAutomaticResponse:FinishTrials" => {
                let finished = trial::finish_due_trials(&self.deps, Utc::now())
                    .await
                    .map_err(HandlerError::Failed)?;
                Ok(JobExecutionResult {
                    records_processed: finished,
                    summary: format!("Finished {finished} trial run(s)"),
                })
            }
            other => Err(HandlerError::Failed(format!(
                "SecurityPlaybookBlocklistExecutor does not handle `{other}`"
            ))),
        }
    }
}
