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
