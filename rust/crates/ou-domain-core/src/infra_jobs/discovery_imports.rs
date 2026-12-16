//! Imports of discovered hosts (Network > Discovery > Review Results > Import), run as jobs, and
//! their backstop, as Node's `NetworkDeviceDiscovery:RunDiscoveryImports` and
//! `NetworkDeviceDiscovery:SweepDiscoveryImports` run them (`DiscoveryImportRunner`).
//!
//! - `RunDiscoveryImports` runs a project's queued imports, oldest first, one at a time.
//! - `SweepDiscoveryImports`, every minute, picks up what a worker that died mid-import left
//!   behind: an import Running and silent for [`DISCOVERY_IMPORT_STALE_RUNNING`] is picked up
//!   again - what it created is found again, never made twice - at most
//!   [`MAX_DISCOVERY_IMPORT_RESUMES`] times, then failed with a sentence saying what was kept;
//!   an import whose job never ran is queued again, and failed once it has waited
//!   [`DISCOVERY_IMPORT_MAX_QUEUED`] to start.

use crate::network_parity::run_discovery_import_job;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of a project's import job (`DISCOVERY_IMPORT_JOB`).
pub const RUN_DISCOVERY_IMPORTS: &str = "NetworkDeviceDiscovery:RunDiscoveryImports";

/// Node's name of the sweep.
pub const SWEEP_DISCOVERY_IMPORTS: &str = "NetworkDeviceDiscovery:SweepDiscoveryImports";

/// How many times one import is picked up again before it is failed
/// (`MAX_DISCOVERY_IMPORT_RESUMES`).
pub const MAX_DISCOVERY_IMPORT_RESUMES: i32 = 3;

/// A Running import silent this long has lost its worker (`DISCOVERY_IMPORT_STALE_RUNNING_MS`).
pub const DISCOVERY_IMPORT_STALE_RUNNING: Duration = Duration::minutes(5);

/// A Queued import whose job never ran is queued again after this long
/// (`DISCOVERY_IMPORT_STALE_QUEUED_MS`).
pub const DISCOVERY_IMPORT_STALE_QUEUED: Duration = Duration::minutes(2);

/// An import still waiting to start after this long is failed (`DISCOVERY_IMPORT_MAX_QUEUED_MS`).
pub const DISCOVERY_IMPORT_MAX_QUEUED: Duration = Duration::hours(6);

/// Imports one project's job runs, at most, before it leaves the rest to the next job.
const MAX_IMPORTS_PER_JOB: i64 = 50;

/// Why an import picked up too often was failed.
pub const IMPORT_STOPPED_TOO_OFTEN_MESSAGE: &str = "The import stopped before it finished, more often than it is picked up again. What it created is kept: try the hosts it did not reach again.";

/// Why an import that never started was failed.
pub const IMPORT_WAITED_TOO_LONG_MESSAGE: &str =
    "The import waited too long to start. Nothing was imported: start it again.";

/// Queues `project_id`'s import job, one waiting per project (`DiscoveryImportRunner.enqueue`).
pub async fn enqueue_project_imports(pool: &PgPool, project_id: Uuid) -> Result<(), String> {
    let queue = PgJobQueue::new(pool.clone());
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": RUN_DISCOVERY_IMPORTS,
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.idempotency_key = Some(format!(
        "discovery-import-{project_id}-{}",
        Utc::now().timestamp() / 60
    ));
    queue
        .enqueue(&job)
        .await
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Runs the queued imports of `project_id` (or, with none, of every project), oldest first
/// (`runProjectImports`). Returns how many ran.
pub async fn run_project_imports(
    pool: &PgPool,
    project_id: Option<Uuid>,
) -> Result<u64, sqlx::Error> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkDeviceDiscoveryImport"
           WHERE "status" = 'Queued' AND "deletedAt" IS NULL
             AND ($1::uuid IS NULL OR "projectId" = $1)
           ORDER BY "createdAt" ASC, "_id" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_IMPORTS_PER_JOB)
    .fetch_all(pool)
    .await?;
    let mut ran = 0;
    for id in ids {
        match run_discovery_import_job(pool, id).await {
            Ok(_) => ran += 1,
            Err(err) => tracing::error!("Discovery import {id} failed: {err}"),
        }
    }
    Ok(ran)
}

/// Fails `import_id` with `message`, keeping what it created and what it recorded.
async fn fail_import(pool: &PgPool, import_id: Uuid, message: &str) -> Result<bool, sqlx::Error> {
    let failed = sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport"
           SET "status" = 'Failed', "error" = $2, "completedAt" = now(), "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL"#,
    )
    .bind(import_id)
    .bind(message)
    .execute(pool)
    .await?;
    Ok(failed.rows_affected() > 0)
}

/// What a sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryImportSweep {
    /// Running imports picked up again.
    pub resumed: u64,
    /// Imports failed: picked up too often, or waited too long to start.
    pub failed: u64,
    /// The projects whose import job was queued again.
    pub projects: BTreeSet<Uuid>,
}

/// One sweep as of `now` (`DiscoveryImportRunner.sweep`). The projects with imports to run
/// are returned; [`SweepDiscoveryImports`] queues their jobs.
pub async fn sweep(pool: &PgPool, now: DateTime<Utc>) -> Result<DiscoveryImportSweep, sqlx::Error> {
    let stale = sqlx::query(
        r#"SELECT "_id", "projectId", "status", "resumeCount", "createdAt", "updatedAt"
           FROM "NetworkDeviceDiscoveryImport"
           WHERE "deletedAt" IS NULL AND "status" IN ('Queued', 'Running')
             AND "updatedAt" < $1
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(now - DISCOVERY_IMPORT_STALE_QUEUED)
    .fetch_all(pool)
    .await?;
    let mut sweep = DiscoveryImportSweep::default();
    for row in stale {
        let id: Uuid = row.try_get("_id")?;
        let project_id: Uuid = row.try_get("projectId")?;
        let status: String = row.try_get("status")?;
        let resume_count: i32 = row.try_get("resumeCount")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt")?;
        let updated_at: DateTime<Utc> = row.try_get("updatedAt")?;
        if status == "Running" {
            if now - updated_at < DISCOVERY_IMPORT_STALE_RUNNING {
                continue;
            }
            if resume_count >= MAX_DISCOVERY_IMPORT_RESUMES {
                if fail_import(pool, id, IMPORT_STOPPED_TOO_OFTEN_MESSAGE).await? {
                    sweep.failed += 1;
                }
                continue;
            }
            // Picked up again where its worker left it: queued for the project's job, which
            // finds what it created already and makes nothing twice.
            let resumed = sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryImport"
                   SET "resumeCount" = "resumeCount" + 1, "status" = 'Queued',
                       "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Running' AND "updatedAt" = $2"#,
            )
            .bind(id)
            .bind(updated_at)
            .execute(pool)
            .await?;
            if resumed.rows_affected() > 0 {
                sweep.resumed += 1;
                sweep.projects.insert(project_id);
            }
            continue;
        }
        // Queued.
        if now - created_at > DISCOVERY_IMPORT_MAX_QUEUED {
            if fail_import(pool, id, IMPORT_WAITED_TOO_LONG_MESSAGE).await? {
                sweep.failed += 1;
            }
            continue;
        }
        sweep.projects.insert(project_id);
    }
    Ok(sweep)
}

fn project_of(payload: &Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("projectId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

#[derive(Debug)]
struct RunDiscoveryImports {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for RunDiscoveryImports {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let project_id = project_of(&ctx.payload);
        let ran = run_project_imports(&self.deps.pool, project_id)
            .await
            .map_err(failed)?;
        Ok(JobExecutionResult {
            records_processed: ran,
            summary: format!("Ran {ran} discovery import(s)."),
        })
    }
}

#[derive(Debug)]
struct SweepDiscoveryImports {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for SweepDiscoveryImports {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let swept = sweep(&self.deps.pool, Utc::now()).await.map_err(|err| {
            tracing::error!("Discovery import: the sweep of stalled imports failed.");
            failed(err)
        })?;
        for project_id in &swept.projects {
            if let Err(err) = enqueue_project_imports(&self.deps.pool, *project_id).await {
                tracing::error!(
                    "Discovery import: could not queue project {project_id} again: {err}"
                );
            }
        }
        Ok(JobExecutionResult {
            records_processed: swept.resumed + swept.failed,
            summary: format!(
                "Picked up {} stalled discovery import(s) again, failed {}, and queued the imports of {} project(s).",
                swept.resumed,
                swept.failed,
                swept.projects.len()
            ),
        })
    }
}

/// Puts the import jobs on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        RUN_DISCOVERY_IMPORTS,
        Arc::new(RunDiscoveryImports { deps: deps.clone() }),
    );
    registry.register_job(
        SWEEP_DISCOVERY_IMPORTS,
        Arc::new(SweepDiscoveryImports { deps: deps.clone() }),
    );
}
