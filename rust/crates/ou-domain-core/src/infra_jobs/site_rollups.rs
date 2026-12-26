//! The two jobs that roll a network site's health up (`crate::network_site_rollup`), as
//! Node's `NetworkSite:RecomputeStaleRollups` and `NetworkSite:RecomputeDueRollups` do.
//!
//! - `NetworkSite:RecomputeDueRollups` is a project's rollup job: every change to what a site
//!   rolls up (a monitor's status, a device added, moved or archived, a site moved) makes the
//!   site and every site above it due and queues the job
//!   ([`ou_model_hooks::network_device_status::request_site_rollups`]); the job rolls up each of
//!   the project's due sites once, the deepest first, a few seconds later. What it leaves due
//!   is rolled up by the job that it queues after itself, and a site whose rollup failed by the
//!   job's next attempt. A job of its name that says what a site owes its alert
//!   (`crate::network_site_rollup::alerts`) does that, and comes again until it is done.
//! - `NetworkSite:RecomputeStaleRollups` is the five-minute backstop: the sites never rolled
//!   up, then the longest due - a device on the freshness fallback that went stale with no
//!   event to say so, a safety net come round, a rollup that failed - at most
//!   [`MAX_SITES_PER_RUN`] a run, each rolled up by itself.
//!
//! One rollup of a project's sites runs at a time ([`ProjectRollupLock`], a PostgreSQL
//! advisory lock held by its session): two rollups of one site at once could both write its
//! transition, and leave two open timeline rows or a second alert. A run stops between sites
//! once its deadline has passed, or its soft budget is spent; what it did not reach stays due.

use crate::network_site_rollup::alerts::{settle, OwedAlert, TRIED_AGAIN_IN};
use crate::network_site_rollup::{
    find_sites_due_for_rollup, mark_unfinished_rollups_due_now, recompute_rollups, SiteRollupRun,
    SiteRollupWriter,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::DbError;
use ou_model_hooks::network_device_status::{
    queue_site_rollup_job, request_site_rollups, NETWORK_SITE_ROLLUP_JOB,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::Value;
use sqlx::pool::PoolConnection;
use sqlx::{PgPool, Postgres};
use std::sync::Arc;
use uuid::Uuid;

/// Node's name of the stale-rollup sweep.
pub const RECOMPUTE_STALE_ROLLUPS: &str = "NetworkSite:RecomputeStaleRollups";

/// Node's name of a project's rollup job.
pub const RECOMPUTE_DUE_ROLLUPS: &str = NETWORK_SITE_ROLLUP_JOB;

/// Sites one sweep rolls up, at most (`MAX_SITES_PER_RUN`).
pub const MAX_SITES_PER_RUN: i64 = 500;

/// A sweep's time limit (`SWEEP_TIMEOUT_MINUTES`), mirrored by the catalog's timeout.
pub const SWEEP_TIMEOUT_MINUTES: i64 = 4;

/// How much of its time limit a sweep spends before it stops between sites
/// (`SOFT_BUDGET_SHARE`).
pub const SOFT_BUDGET_SHARE_PERCENT: i64 = 80;

/// Passes one rollup job makes over its project's due sites, at most.
const MAX_PASSES_PER_JOB: usize = 5;

/// The advisory lock's first key: the rollups' own space of keys.
const ROLLUP_LOCK_SPACE: i32 = 0x4e53_5252;

/// One rollup of a project's sites at a time: a session-level PostgreSQL advisory lock on a
/// connection of its own, freed when released or when the session ends.
pub struct ProjectRollupLock {
    conn: PoolConnection<Postgres>,
    project_id: Uuid,
}

impl std::fmt::Debug for ProjectRollupLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectRollupLock")
            .field("project_id", &self.project_id)
            .finish_non_exhaustive()
    }
}

impl ProjectRollupLock {
    /// The project's lock, or `None` while another rollup of its sites holds it.
    pub async fn try_acquire(pool: &PgPool, project_id: Uuid) -> Result<Option<Self>, DbError> {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
        let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2::text))")
            .bind(ROLLUP_LOCK_SPACE)
            .bind(project_id.to_string())
            .fetch_one(&mut *conn)
            .await
            .map_err(|err| DbError::Database(err.to_string()))?;
        if !taken {
            return Ok(None);
        }
        // Idle while the rollup works: PostgreSQL must not end the session, and free the
        // lock, before the rollup is done (#14725).
        if let Err(err) = ou_db_pg::session::keep_while_idle(&mut conn).await {
            // Not back to the pool with the lock: closed, it frees it.
            conn.close_on_drop();
            return Err(DbError::Database(err.to_string()));
        }
        Ok(Some(Self { conn, project_id }))
    }

    /// Frees the lock. A lock that cannot be freed is freed with its session.
    pub async fn release(mut self) {
        let freed = sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2::text))")
            .bind(ROLLUP_LOCK_SPACE)
            .bind(self.project_id.to_string())
            .execute(&mut *self.conn)
            .await;
        if freed.is_err()
            || ou_db_pg::session::stop_keeping_while_idle(&mut self.conn)
                .await
                .is_err()
        {
            // The session holds the lock, or the settings it kept it with: a connection
            // closed frees it.
            self.conn.close_on_drop();
        }
    }
}

/// Whether the server opens no alert on its own (`DISABLE_AUTOMATIC_ALERT_CREATION`).
fn alerts_disabled(deps: &ExecutorDeps) -> bool {
    deps.env.parse_switch(
        "DISABLE_AUTOMATIC_ALERT_CREATION",
        false,
        false,
        &mut Vec::new(),
    )
}

/// What the rollups write through.
fn writer_of(deps: &ExecutorDeps) -> SiteRollupWriter<'_> {
    SiteRollupWriter {
        service: deps.service.as_ref(),
        pool: &deps.pool,
        alerts_disabled: alerts_disabled(deps),
    }
}

/// What a sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaleRollupSweep {
    /// Sites due, as read.
    pub due: u64,
    /// Sites rolled up.
    pub rolled_up: u64,
    /// Sites whose rollup failed (each due again at once).
    pub failed: u64,
    /// Sites left for the next sweep: out of time, or their project's rollup was running.
    pub left: u64,
}

/// One sweep, started at `started` (`NetworkSite:RecomputeStaleRollups`): the due sites, each
/// rolled up by itself, a project at a time.
pub async fn sweep_stale_rollups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
) -> Result<StaleRollupSweep, DbError> {
    let started = now();
    let soft_budget_ends =
        started + Duration::seconds(SWEEP_TIMEOUT_MINUTES * 60 * SOFT_BUDGET_SHARE_PERCENT / 100);
    let why_out_of_time = || {
        if deadline.has_passed() {
            Some("the run's deadline has passed")
        } else if now() > soft_budget_ends {
            Some("out of time for this sweep")
        } else {
            None
        }
    };
    let sites = find_sites_due_for_rollup(&deps.pool, MAX_SITES_PER_RUN, started).await?;
    let mut sweep = StaleRollupSweep {
        due: sites.len() as u64,
        ..StaleRollupSweep::default()
    };
    if sites.is_empty() {
        return Ok(sweep);
    }
    tracing::debug!(
        "RecomputeStaleRollups: recomputing {} network site rollup(s) that are due.",
        sites.len()
    );
    // Each project's sites, the longest due first, in the order the projects first come.
    let mut projects: Vec<(Uuid, Vec<Uuid>)> = Vec::new();
    for site in &sites {
        match projects.iter_mut().find(|(id, _)| *id == site.project_id) {
            Some((_, ids)) => ids.push(site.site_id),
            None => projects.push((site.project_id, vec![site.site_id])),
        }
    }
    let writer = writer_of(deps);
    let out_of_time = || why_out_of_time().is_some();
    for (index, (project_id, site_ids)) in projects.iter().enumerate() {
        if let Some(why) = why_out_of_time() {
            let left: usize = projects[index..].iter().map(|(_, ids)| ids.len()).sum();
            tracing::debug!(
                "RecomputeStaleRollups: stopping after {} of {} site(s) — {why}. The rest are still due and lead the next one.",
                sweep.rolled_up,
                sites.len()
            );
            sweep.left += left as u64;
            break;
        }
        // A project's rollup job running now rolls these up; they stay due if it does not.
        let Some(lock) = ProjectRollupLock::try_acquire(&deps.pool, *project_id).await? else {
            sweep.left += site_ids.len() as u64;
            continue;
        };
        let run: SiteRollupRun =
            recompute_rollups(&writer, site_ids, false, now, &out_of_time).await;
        lock.release().await;
        sweep.rolled_up += run.rolled_up;
        sweep.failed += run.failed.len() as u64;
        sweep.left += run.not_reached.len() as u64;
        // Not left to the next sweep: one that went down has an alert to open.
        if !run.failed.is_empty() {
            request_site_rollups(&deps.pool, *project_id, &run.failed).await;
        }
    }
    Ok(sweep)
}

/// The project's due sites but `failed`, the deepest first, at most [`MAX_SITES_PER_RUN`].
async fn due_sites_of_project(
    pool: &PgPool,
    project_id: Uuid,
    failed: &[Uuid],
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DbError> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkSite"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("nextRollupDueAt" <= GREATEST($2, now()) OR "lastRollupAt" IS NULL)
             AND "_id" <> ALL($4)
           ORDER BY "depth" DESC NULLS LAST, "nextRollupDueAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(MAX_SITES_PER_RUN)
    .bind(failed)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// A project's rollup job (`recomputeDueRollups`): each of its due sites once, the deepest
/// first, again while changes during the run made more due, until the deadline. A site whose
/// rollup fails is due at once, and left to the job's next attempt. `None` when another rollup of
/// the project held its lock.
pub async fn recompute_due_rollups(
    deps: &ExecutorDeps,
    project_id: Uuid,
    deadline: &JobDeadline,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
) -> Result<Option<SiteRollupRun>, DbError> {
    let Some(lock) = ProjectRollupLock::try_acquire(&deps.pool, project_id).await? else {
        return Ok(None);
    };
    let writer = writer_of(deps);
    let out_of_time = || deadline.has_passed();
    let mut total = SiteRollupRun::default();
    let result = async {
        // Again while changes made during a pass made more sites due, a few passes at most.
        for pass in 0..=MAX_PASSES_PER_JOB {
            let due = due_sites_of_project(&deps.pool, project_id, &total.failed, now()).await?;
            if due.is_empty() || pass == MAX_PASSES_PER_JOB || out_of_time() {
                total.not_reached.extend(due);
                break;
            }
            let run = recompute_rollups(&writer, &due, false, now, &out_of_time).await;
            total.rolled_up += run.rolled_up;
            total.failed.extend(run.failed);
            if !run.not_reached.is_empty() {
                total.not_reached.extend(run.not_reached);
                break;
            }
        }
        Ok::<_, DbError>(())
    }
    .await;
    lock.release().await;
    result?;
    Ok(Some(total))
}

fn project_of(payload: &Value) -> Option<Uuid> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("projectId")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
}

#[derive(Debug)]
struct StaleRollups {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for StaleRollups {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let sweep = sweep_stale_rollups(&self.deps, &ctx.deadline, &Utc::now)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: sweep.rolled_up,
            summary: format!(
                "Rolled up {} of {} due network site(s); {} failed and are due again; {} left for the next run.",
                sweep.rolled_up, sweep.due, sweep.failed, sweep.left
            ),
        })
    }
}

#[derive(Debug)]
struct DueRollups {
    deps: ExecutorDeps,
}

impl DueRollups {
    /// Does what a site owes its alert. What fails is no attempt of the job's: it comes again
    /// until it is done.
    async fn settle(&self, owed: &OwedAlert) -> Result<JobExecutionResult, HandlerError> {
        if let Err(err) = settle(&writer_of(&self.deps), owed).await {
            let reason = format!("{owed} failed: {err}");
            tracing::error!("{NETWORK_SITE_ROLLUP_JOB}: {reason}");
            let wait = TRIED_AGAIN_IN;
            return Err(HandlerError::NotItsTurn { wait, reason });
        }
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: format!("{NETWORK_SITE_ROLLUP_JOB}: {owed} is done."),
        })
    }
}

#[async_trait]
impl DomainJobExecutor for DueRollups {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        if let Some(owed) = OwedAlert::of_job(&ctx.payload) {
            let owed = owed.map_err(|err| HandlerError::Failed(err.to_string()))?;
            return self.settle(&owed).await;
        }
        let Some(project_id) = project_of(&ctx.payload) else {
            tracing::warn!(
                "{NETWORK_SITE_ROLLUP_JOB}: a job that does not say which project it is for was dropped."
            );
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: "A rollup job that names no project was dropped.".to_string(),
            });
        };
        if ctx.attempt > 1 {
            mark_unfinished_rollups_due_now(&self.deps.pool, project_id).await;
        }
        let ran = recompute_due_rollups(&self.deps, project_id, &ctx.deadline, &Utc::now)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        let Some(run) = ran else {
            // That one may be past the sites this job was queued for.
            queue_site_rollup_job(&self.deps.pool, project_id).await;
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "Another rollup of project {project_id}'s network sites was running; those still due are rolled up after it."
                ),
            });
        };
        let left = if run.not_reached.is_empty() {
            String::new()
        } else {
            queue_site_rollup_job(&self.deps.pool, project_id).await;
            format!("; {} left for the next run", run.not_reached.len())
        };
        let line = format!(
            "{NETWORK_SITE_ROLLUP_JOB}: rolled up {} network site(s) of project {project_id}{left}.",
            run.rolled_up
        );
        tracing::debug!("{line}");
        if !run.failed.is_empty() {
            return Err(HandlerError::Failed(format!(
                "{line} {} could not be rolled up.",
                run.failed.len()
            )));
        }
        Ok(JobExecutionResult {
            records_processed: run.rolled_up,
            summary: line,
        })
    }
}

/// Puts the two rollup jobs on the worker's executors.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        RECOMPUTE_STALE_ROLLUPS,
        Arc::new(StaleRollups { deps: deps.clone() }),
    );
    registry.register_job(
        RECOMPUTE_DUE_ROLLUPS,
        Arc::new(DueRollups { deps: deps.clone() }),
    );
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::queues::QueueName;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration as StdDuration;

    #[tokio::test]
    async fn site_rollups_locks_sweeps_due_jobs_and_executors_pg_coverage_push(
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

        let pid1 = Uuid::new_v4();
        let pid2 = Uuid::new_v4();
        let site1 = Uuid::new_v4();
        let site2 = Uuid::new_v4();

        for (pid, name, slug) in [
            (pid1, "SiteRollup1", format!("sr1-{}", pid1.simple())),
            (pid2, "SiteRollup2", format!("sr2-{}", pid2.simple())),
        ] {
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
            )
            .bind(pid)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
        }

        // Empty sweep succeeds with 0 due
        let deadline = JobDeadline::with_timeout(StdDuration::from_secs(30));
        let empty = sweep_stale_rollups(&deps, &deadline, &Utc::now).await?;
        assert_eq!(empty.due, 0);

        // Seed two due sites in different projects
        for (sid, pid, name, slug) in [
            (site1, pid1, "HQ", format!("hq-{}", site1.simple())),
            (site2, pid2, "Branch", format!("br-{}", site2.simple())),
        ] {
            sqlx::query(
                r#"INSERT INTO "NetworkSite" (
                       "_id", "projectId", "name", "slug", "depth", "nextRollupDueAt",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, 0, NOW() - INTERVAL '10 minutes', NOW(), NOW(), 1)"#,
            )
            .bind(sid)
            .bind(pid)
            .bind(name)
            .bind(slug)
            .execute(&pool)
            .await?;
        }

        // 1. Advisory lock contention & Debug impl
        let held = ProjectRollupLock::try_acquire(&pool, pid1)
            .await?
            .ok_or("expected lock")?;
        assert!(format!("{held:?}").contains("ProjectRollupLock"));
        assert!(ProjectRollupLock::try_acquire(&pool, pid1).await?.is_none());

        // While pid1 is locked: recompute_due_rollups returns Ok(None), sweep skips pid1 (left >= 1) and rolls up pid2
        assert!(recompute_due_rollups(&deps, pid1, &deadline, &Utc::now)
            .await?
            .is_none());
        let sweep_contended = sweep_stale_rollups(&deps, &deadline, &Utc::now).await?;
        assert!(sweep_contended.left >= 1);
        assert!(sweep_contended.rolled_up >= 1);

        // DueRollups executor while locked reports running message; missing projectId drops cleanly
        let mut reg = DomainExecutorRegistry::ported_only();
        register_executors(&mut reg, &deps);
        let stale_spec = ou_workers::catalog::find_job_spec(RECOMPUTE_STALE_ROLLUPS, false)
            .or_else(|| ou_workers::catalog::find_job_spec(RECOMPUTE_STALE_ROLLUPS, true))
            .ok_or("stale spec")?;
        let due_spec = ou_workers::catalog::find_job_spec(RECOMPUTE_DUE_ROLLUPS, false)
            .or_else(|| ou_workers::catalog::find_job_spec(RECOMPUTE_DUE_ROLLUPS, true))
            .ok_or("due spec")?;

        let due_exec = DueRollups { deps: deps.clone() };
        let drop_ctx = WorkerJobContext::new(
            RECOMPUTE_DUE_ROLLUPS,
            QueueName::Worker,
            json!({}),
            deadline.clone(),
        );
        let dropped = due_exec.execute(due_spec, &drop_ctx).await?;
        assert_eq!(dropped.records_processed, 0);

        let locked_ctx = WorkerJobContext::new(
            RECOMPUTE_DUE_ROLLUPS,
            QueueName::Worker,
            json!({"data": {"projectId": pid1.to_string()}}),
            deadline.clone(),
        );
        let locked_res = due_exec.execute(due_spec, &locked_ctx).await?;
        assert!(locked_res.summary.contains("was running"));

        held.release().await;

        // 2. Expired deadline leaves sites in not_reached / left
        let expired = JobDeadline::with_timeout(StdDuration::from_secs(10));
        expired.end(ou_workers::execution::DeadlineReason::Timeout(
            "test".to_string(),
        ));
        let due_expired = recompute_due_rollups(&deps, pid1, &expired, &Utc::now)
            .await?
            .ok_or("expected run")?;
        assert!(!due_expired.not_reached.is_empty());

        let stale_expired = sweep_stale_rollups(&deps, &expired, &Utc::now).await?;
        assert!(stale_expired.left >= 1);

        // 3. Soft budget exhaustion stops sweep cleanly
        let first_tick = AtomicBool::new(true);
        let base_time = Utc::now();
        let jumping_clock = || {
            if first_tick.swap(false, Ordering::SeqCst) {
                base_time
            } else {
                base_time + Duration::minutes(SWEEP_TIMEOUT_MINUTES + 1)
            }
        };
        let soft_stopped = sweep_stale_rollups(&deps, &deadline, &jumping_clock).await?;
        assert!(soft_stopped.left >= 1);

        // 4. Normal DueRollups & StaleRollups executors run to completion
        let due_ok = due_exec.execute(due_spec, &locked_ctx).await?;
        assert!(due_ok.records_processed >= 1);

        let stale_exec = StaleRollups { deps: deps.clone() };
        let stale_ctx = WorkerJobContext::new(
            RECOMPUTE_STALE_ROLLUPS,
            QueueName::Worker,
            json!({}),
            deadline,
        );
        let stale_ok = stale_exec.execute(stale_spec, &stale_ctx).await?;
        assert!(stale_ok.summary.contains("Rolled up"));

        // project_of helper
        assert_eq!(
            project_of(&json!({"projectId": pid1.to_string()})),
            Some(pid1)
        );
        assert_eq!(project_of(&json!({"data": {"projectId": "bad"}})), None);
        Ok(())
    }
}
