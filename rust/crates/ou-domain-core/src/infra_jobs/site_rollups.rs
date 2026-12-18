//! The two jobs that roll a network site's health up (`crate::network_site_rollup`), as
//! Node's `NetworkSite:RecomputeStaleRollups` and `NetworkSite:RecomputeDueRollups` do.
//!
//! - `NetworkSite:RecomputeDueRollups` is a project's rollup job: every change to what a site
//!   rolls up (a monitor's status, a device added, moved or archived, a site moved) makes the
//!   site and every site above it due and queues the job
//!   ([`crate::network_site_rollup::request_rollups_for_sites_and_ancestors`]); the job rolls
//!   up each of the project's due sites once, the deepest first, a few seconds later.
//! - `NetworkSite:RecomputeStaleRollups` is the five-minute backstop: the sites never rolled
//!   up, then the longest due - a device on the freshness fallback that went stale with no
//!   event to say so, a safety net come round, a rollup that failed - at most
//!   [`MAX_SITES_PER_RUN`] a run, each rolled up by itself.
//!
//! One rollup of a project's sites runs at a time ([`ProjectRollupLock`], a PostgreSQL
//! advisory lock held by its session): two rollups of one site at once could both write its
//! transition, and leave two open timeline rows or a second alert. A run stops between sites
//! once its deadline has passed, or its soft budget is spent; what it did not reach stays due.

use crate::network_site_rollup::{
    find_sites_due_for_rollup, recompute_rollups, SiteRollupRun, SiteRollupWriter,
    NETWORK_SITE_ROLLUP_JOB,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::DbError;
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
const SOFT_BUDGET_SHARE_PERCENT: i64 = 80;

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
    let writer = SiteRollupWriter {
        service: deps.service.as_ref(),
        pool: &deps.pool,
        alerts_disabled: alerts_disabled(deps),
    };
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
        sweep.failed += run.failed;
        sweep.left += run.not_reached.len() as u64;
    }
    Ok(sweep)
}

/// The project's due sites, the deepest first, at most [`MAX_SITES_PER_RUN`].
async fn due_sites_of_project(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Vec<Uuid>, DbError> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "NetworkSite"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND ("nextRollupDueAt" <= GREATEST($2, now()) OR "lastRollupAt" IS NULL)
           ORDER BY "depth" DESC NULLS LAST, "nextRollupDueAt" ASC, "_id" ASC
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(MAX_SITES_PER_RUN)
    .fetch_all(pool)
    .await
    .map_err(|err| DbError::Database(err.to_string()))
}

/// A project's rollup job (`recomputeDueRollups`): each of its due sites once, the deepest
/// first, again while changes during the run made more due, until the deadline. `None` when
/// another rollup of the project held its lock: that one rolls them up.
pub async fn recompute_due_rollups(
    deps: &ExecutorDeps,
    project_id: Uuid,
    deadline: &JobDeadline,
    now: &(dyn Fn() -> DateTime<Utc> + Sync),
) -> Result<Option<SiteRollupRun>, DbError> {
    let Some(lock) = ProjectRollupLock::try_acquire(&deps.pool, project_id).await? else {
        return Ok(None);
    };
    let writer = SiteRollupWriter {
        service: deps.service.as_ref(),
        pool: &deps.pool,
        alerts_disabled: alerts_disabled(deps),
    };
    let out_of_time = || deadline.has_passed();
    let mut total = SiteRollupRun::default();
    let result = async {
        // Again while changes made during a pass made more sites due, a few passes at most.
        for _ in 0..MAX_PASSES_PER_JOB {
            let started = now();
            let due = due_sites_of_project(&deps.pool, project_id, started).await?;
            if due.is_empty() || out_of_time() {
                total.not_reached.extend(due);
                return Ok::<_, DbError>(());
            }
            let run = recompute_rollups(&writer, &due, false, now, &out_of_time).await;
            total.rolled_up += run.rolled_up;
            total.failed += run.failed;
            if !run.not_reached.is_empty() {
                total.not_reached.extend(run.not_reached);
                return Ok(());
            }
            // A failed site is due at once: leave it to the sweep rather than loop on it.
            if run.failed > 0 {
                return Ok(());
            }
        }
        Ok(())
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

#[async_trait]
impl DomainJobExecutor for DueRollups {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let Some(project_id) = project_of(&ctx.payload) else {
            tracing::warn!(
                "{NETWORK_SITE_ROLLUP_JOB}: a job that does not say which project it is for was dropped."
            );
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: "A rollup job that names no project was dropped.".to_string(),
            });
        };
        let ran = recompute_due_rollups(&self.deps, project_id, &ctx.deadline, &Utc::now)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        let Some(run) = ran else {
            return Ok(JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "Another rollup of project {project_id}'s network sites was running; it rolls them up."
                ),
            });
        };
        let left = if run.not_reached.is_empty() {
            String::new()
        } else {
            format!(
                "; {} left for the next run, out of time",
                run.not_reached.len()
            )
        };
        let line = format!(
            "{NETWORK_SITE_ROLLUP_JOB}: rolled up {} network site(s) of project {project_id}{left}.",
            run.rolled_up
        );
        tracing::debug!("{line}");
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
