//! `NetworkDeviceDiscovery:ProcessAutoImportRules`: every minute, the scans with results no
//! rule has looked at yet - finished, or still sweeping (issue #3599) - taken through their
//! projects' auto import rules ([`crate::network_import::auto_import`]).
//!
//! The probe's report of a scan's hosts clears the scan's `autoImportProcessedAt` marker, and a
//! pass stamps it behind a compare-and-set on the run state it read, so hosts that landed
//! meanwhile are processed by the next tick. One sweep runs at a time, and a person's run of a
//! rule waits for it.

use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_import::auto_import::{Attempts, AutoImporter};
use crate::network_import::lock::{AdvisoryLock, LockSpace};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the job.
pub const PROCESS_AUTO_IMPORT_RULES: &str = "NetworkDeviceDiscovery:ProcessAutoImportRules";

/// Scans one sweep reads (`LIMIT_MAX`).
const MAX_SCANS_PER_SWEEP: i64 = 10_000;

/// What a sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AutoImportSweep {
    /// Scans reached.
    pub reached: u64,
    /// Scans whose pass failed: tried again next tick.
    pub failed: u64,
    /// Devices made, over the scans.
    pub devices_created: u64,
    /// Monitors made, over the scans.
    pub monitors_created: u64,
}

/// One sweep: every scan with unprocessed results, the oldest result first, stopping between
/// scans once the deadline passes. With it, the first failure, if any. Nothing is done while a
/// person runs a rule: the next tick does it.
pub async fn sweep(
    importer: &AutoImporter<'_>,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<(AutoImportSweep, Option<String>), sqlx::Error> {
    let lock = AdvisoryLock::try_hold(importer.pool, LockSpace::AutoImportSweep, "").await?;
    let Some(lock) = lock else {
        return Ok((AutoImportSweep::default(), None));
    };
    let swept = sweep_held(importer, deadline, now).await;
    lock.release().await;
    swept
}

async fn sweep_held(
    importer: &AutoImporter<'_>,
    deadline: &JobDeadline,
    now: DateTime<Utc>,
) -> Result<(AutoImportSweep, Option<String>), sqlx::Error> {
    let scans: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryScan"
           WHERE "deletedAt" IS NULL
             AND "status" IN ('Completed', 'In Progress')
             AND "autoImportProcessedAt" IS NULL
           ORDER BY "completedAt" ASC NULLS LAST, "_id" ASC
           LIMIT $1"#,
    )
    .bind(MAX_SCANS_PER_SWEEP)
    .fetch_all(importer.pool)
    .await?;
    let mut sweep = AutoImportSweep::default();
    let mut first_error = None;
    let mut tried: HashMap<Uuid, Attempts> = HashMap::new();
    for scan_id in &scans {
        if deadline.has_passed() {
            tracing::debug!(
                "{PROCESS_AUTO_IMPORT_RULES} - the run's deadline has passed; stopping after {} of {} scan(s). The next tick resumes the others.",
                sweep.reached,
                scans.len()
            );
            break;
        }
        sweep.reached += 1;
        match importer.process_scan(*scan_id, &mut tried, now).await {
            Ok(Some(result)) => {
                sweep.devices_created += result.devices_created;
                sweep.monitors_created += result.monitors_created;
            }
            Ok(None) => {}
            Err(err) => {
                // One bad scan never aborts the sweep: it keeps its marker for the next tick.
                tracing::error!(
                    "{PROCESS_AUTO_IMPORT_RULES} - Error processing scan {scan_id}: {err}"
                );
                first_error.get_or_insert_with(|| match err {
                    DbError::Database(message) => message,
                    other => other.to_string(),
                });
                sweep.failed += 1;
            }
        }
    }
    Ok((sweep, first_error))
}

#[derive(Debug)]
struct ProcessAutoImportRules {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for ProcessAutoImportRules {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let plans = MonitorPlanCheck::from_env(&self.deps.env, self.deps.billing_enabled);
        let importer = AutoImporter {
            service: &self.deps.service,
            pool: &self.deps.pool,
            plans: &plans,
        };
        let (sweep, first_error) = sweep(&importer, &ctx.deadline, Utc::now())
            .await
            .map_err(failed)?;
        // A run in which a scan failed ends as failed, once every other scan was worked on.
        ctx.report.partial(
            "discovery scans",
            sweep.failed,
            sweep.reached - sweep.failed,
            first_error,
        );
        Ok(JobExecutionResult {
            records_processed: sweep.reached,
            summary: format!(
                "Processed {} discovery scan(s) against their project's auto import rules; {} device(s) and {} monitor(s) made, {} scan(s) failed.",
                sweep.reached, sweep.devices_created, sweep.monitors_created, sweep.failed
            ),
        })
    }
}

/// Puts `NetworkDeviceDiscovery:ProcessAutoImportRules` on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        PROCESS_AUTO_IMPORT_RULES,
        Arc::new(ProcessAutoImportRules { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::execution::DeadlineReason;
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use std::time::Duration;

    #[tokio::test]
    async fn auto_import_job_covers_sweep_lock_contention_deadline_and_executor(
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
        let probe_id = Uuid::new_v4();
        let scan_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'AIJob', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("aij-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "name", "slug", "key", "probeVersion", "isGlobalProbe", "createdAt", "updatedAt", "version")
               VALUES ($1, 'AIProbe', $2, 'k', '1.0.0', TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(probe_id)
        .bind(format!("aip-{}", probe_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan" (
                   "_id", "projectId", "probeId", "name", "status", "cidr",
                   "completedAt", "discoveredDevices", "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, $3, 'Scan 1', 'Completed', '10.0.0.0/24', NOW(),
                   '[{"ipAddress":"10.0.0.5","hostname":"edge-1","isReachable":true}]'::jsonb,
                   NOW(), NOW(), 1
               )"#,
        )
        .bind(scan_id)
        .bind(pid)
        .bind(probe_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule" (
                   "_id", "projectId", "name", "isEnabled", "isExclusion", "ipMatchTarget",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, 'Import All', TRUE, FALSE, '10.0.0.0/24', NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .execute(&pool)
        .await?;

        let plans = MonitorPlanCheck::from_env(&deps.env, false);
        let importer = AutoImporter {
            service: &deps.service,
            pool: &deps.pool,
            plans: &plans,
        };
        let deadline = JobDeadline::with_timeout(Duration::from_secs(30));

        // 1. Advisory lock held -> sweep returns default immediately
        let held = AdvisoryLock::try_hold(&pool, LockSpace::AutoImportSweep, "")
            .await?
            .ok_or("expected lock")?;
        let (contended, err) = sweep(&importer, &deadline, Utc::now()).await?;
        assert_eq!(contended.reached, 0);
        assert!(err.is_none());
        held.release().await;

        // 2. Expired deadline stops before scanning
        let expired = JobDeadline::with_timeout(Duration::from_secs(10));
        expired.end(DeadlineReason::Timeout("test".into()));
        let (stopped, _) = sweep(&importer, &expired, Utc::now()).await?;
        assert_eq!(stopped.reached, 0);

        // 3. Executor runs full sweep over the pending scan
        let spec = ou_workers::catalog::find_job_spec(PROCESS_AUTO_IMPORT_RULES, false)
            .or_else(|| ou_workers::catalog::find_job_spec(PROCESS_AUTO_IMPORT_RULES, true))
            .ok_or("missing auto import spec")?;
        let exec = ProcessAutoImportRules { deps };
        let ctx = WorkerJobContext::new(
            PROCESS_AUTO_IMPORT_RULES,
            QueueName::Worker,
            json!({}),
            deadline,
        );
        let res = exec.execute(spec, &ctx).await?;
        assert!(res.records_processed >= 1);
        assert!(res.summary.contains("Processed"));
        Ok(())
    }
}
