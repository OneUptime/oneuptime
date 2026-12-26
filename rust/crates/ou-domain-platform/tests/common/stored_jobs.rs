//! A server's worker on a test's own database: it takes jobs off `ou_jobs` as they were queued
//! and runs them with this crate's executors, through `ou-workers`' own runtime. A test that
//! hands an executor its job itself does not see when the two do not fit (#16970, #17444).

use async_trait::async_trait;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_domain_platform::register_executors;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{
    core_job_catalog, DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{ExecutorDeps, PgQueueBackend, WorkerConfig, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// How a job ended: what it says it did, or why it failed.
pub type Ended = Result<String, String>;

/// An executor whose jobs' ends are kept.
#[derive(Debug)]
struct Watched {
    executor: Arc<dyn DomainJobExecutor>,
    ended: Arc<Mutex<Option<Ended>>>,
}

#[async_trait]
impl DomainJobExecutor for Watched {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let done = self.executor.execute(spec, ctx).await;
        *self.ended.lock() = Some(match &done {
            Ok(done) => Ok(done.summary.clone()),
            Err(error) => Err(error.to_string()),
        });
        done
    }
}

/// A worker's runtime over the queue in `pool`, which is made where it is missing.
pub async fn worker(pool: &PgPool) -> TestResult<WorkerRuntime> {
    let queue = PgQueueBackend::new(pool.clone());
    queue.ensure_schema().await?;
    Ok(WorkerRuntime::new(
        WorkerConfig::from_env(&EnvSource::from_pairs([
            ("APP_VERSION", "18.8.0"),
            ("WORKER_QUEUES", "all"),
        ])),
        Arc::new(queue),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    ))
}

/// The worker, and the queue it takes jobs from.
pub struct StoredJobs {
    runtime: WorkerRuntime,
    pool: PgPool,
    ended: Arc<Mutex<Option<Ended>>>,
}

impl StoredJobs {
    /// A worker that runs this crate's jobs with `deps`, its queue empty.
    pub async fn new(deps: &ExecutorDeps) -> TestResult<Self> {
        let mut executors = DomainExecutorRegistry::ported_only();
        register_executors(&mut executors, deps);
        Self::with(executors, deps).await
    }

    /// The same, running jobs with `executors`.
    pub async fn with(
        mut executors: DomainExecutorRegistry,
        deps: &ExecutorDeps,
    ) -> TestResult<Self> {
        let runtime = worker(&deps.pool).await?;
        let ended = Arc::new(Mutex::new(None));
        let mut specs: Vec<&'static JobSpec> = core_job_catalog().iter().collect();
        specs.extend(executors.extra_jobs());
        for spec in specs {
            if executors.runs(spec) {
                let executor = executors.resolve(spec);
                let ended = Arc::clone(&ended);
                executors.register_job(spec.name, Arc::new(Watched { executor, ended }));
            }
        }
        runtime.init_catalog(executors).await?;
        runtime
            .boot(true, true, &NoopBootMigrationHooks, &[])
            .await?;
        // The jobs a server runs as it starts are not the test's.
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&deps.pool)
            .await?;
        Ok(Self {
            runtime,
            pool: deps.pool.clone(),
            ended,
        })
    }

    /// Runs the waiting jobs named `name`, due or not, and those they queue under the same name:
    /// how each ended. Jobs of other names keep waiting.
    pub async fn run(&self, name: &str) -> TestResult<Vec<Ended>> {
        let mut ends = Vec::new();
        while let Some(end) = self.run_next(name).await? {
            ends.push(end);
        }
        Ok(ends)
    }

    /// Runs the next waiting job named `name`, due or not: how it ended, or none when none waits.
    pub async fn run_next(&self, name: &str) -> TestResult<Option<Ended>> {
        sqlx::query(
            r#"UPDATE "ou_jobs"
               SET "available_at" = CASE WHEN "payload"->>'jobName' = $1 THEN NOW()
                                         ELSE NOW() + interval '1 day' END
               WHERE "status" = 'queued'"#,
        )
        .bind(name)
        .execute(&self.pool)
        .await?;
        let Some(outcome) = self.runtime.process_next_job(QueueName::Worker).await? else {
            return Ok(None);
        };
        let ended = self.ended.lock().take();
        Ok(Some(ended.unwrap_or_else(|| {
            Err(format!("no executor ran it: {outcome:?}"))
        })))
    }

    /// Runs the job that lies in the queue as `entry`, tried once and nothing waiting beside it:
    /// how it ended, and the jobs of its own name it queued.
    pub async fn run_alone(&self, entry: &Value) -> TestResult<Vec<Ended>> {
        sqlx::query(r#"DELETE FROM "ou_jobs""#)
            .execute(&self.pool)
            .await?;
        let mut job = EnqueueJob::new(QueueName::Worker.as_str(), entry.clone());
        job.max_attempts = 1;
        PgJobQueue::new(self.pool.clone()).enqueue(&job).await?;
        self.run(entry["jobName"].as_str().ok_or("an entry without a job")?)
            .await
    }
}

/// Runs `work` until it has taken threats out of their line and is about to open the cases of
/// `project`, and stops it there, as a server stops. Another run takes them five minutes later,
/// which are over at once.
pub async fn stop_as_it_opens_cases<Work>(pool: &PgPool, project: Uuid, work: Work) -> TestResult
where
    Work: Future + Send + 'static,
    Work::Output: Send + 'static,
{
    // One at a time opens the cases of a project.
    let semaphore = Semaphore::in_process();
    let mut turn = LockRequest::new("SecurityCaseIngest", project.to_string());
    turn.lock_timeout = Some(Duration::from_secs(300));
    let turn = semaphore.lock(turn).await?;
    let work = tokio::spawn(work);
    let mut has_taken = false;
    while !has_taken {
        if work.is_finished() {
            return Err("it ended without opening a case".into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        has_taken = sqlx::query_scalar::<_, bool>(
            r#"SELECT EXISTS (SELECT 1 FROM "ou_threats_waiting" WHERE "taken_at" IS NOT NULL)"#,
        )
        .fetch_one(pool)
        .await?;
    }
    work.abort();
    if work.await.is_ok() {
        return Err("it was not stopped".into());
    }
    semaphore.release(&turn).await?;
    sqlx::query(r#"UPDATE "ou_threats_waiting" SET "taken_at" = now() - INTERVAL '6 minutes'"#)
        .execute(pool)
        .await?;
    Ok(())
}
