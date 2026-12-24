//! What the driver's tests share: a database of their own, runtimes on it,
//! a job that does what its test tells it, and waits with a bound.

use async_trait::async_trait;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{CronOptions, HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
    PgCronLeaseStore,
};
use ou_workers::owner_dispatch::{
    InMemoryOwnerProbeRunner, OwnerNotificationDispatcher, OwnerProbeRunner,
};
use ou_workers::queues::QueueName;
use ou_workers::{
    DriverSettings, InMemoryQueueBackend, PgProcessRegistry, PgQueueBackend, WorkerConfig,
    WorkerError, WorkerQueueBackend, WorkerRunReport, WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

pub type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
pub type TestResult = Fallible<()>;

/// How long a test waits for what a driver does, and for one to stop: far
/// more than they take on a loaded machine, so that only a fault reaches it.
pub const WITHIN: Duration = Duration::from_secs(60);

/// A database of the test's own holding the queue's tables; `None` to skip.
pub async fn queue_db() -> Fallible<Option<(TestPgDatabase, PgPool)>> {
    ou_testkit::trace_everything();
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;
    Ok(Some((db, pool)))
}

/// A worker's settings: release 18.7.0, every queue, schedules unstaggered.
pub fn config(worker: &str, pairs: &[(&str, &str)]) -> WorkerConfig {
    let mut all = vec![
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("WORKER_CRON_STAGGER_ENABLED", "false"),
    ];
    all.extend_from_slice(pairs);
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs(all));
    config.worker_id = worker.to_string();
    config
}

/// A runtime on `pool`, as a server builds it.
pub fn runtime(pool: &PgPool, config: WorkerConfig) -> WorkerRuntime {
    runtime_hearing_on(pool, None, config)
}

/// [`runtime`], one that hears of new jobs on `session`, as a server's behind a pooler does.
pub fn runtime_hearing_on(
    pool: &PgPool,
    session: Option<PgPool>,
    config: WorkerConfig,
) -> WorkerRuntime {
    WorkerRuntime::new(
        config,
        Arc::new(PgQueueBackend::new(pool.clone()).hearing_on(session)),
        Arc::new(PgCronLeaseStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(PgProcessRegistry::new(pool.clone())),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    )
}

/// [`runtime`], as its driver takes it.
pub fn runtime_on(pool: &PgPool, config: WorkerConfig) -> Arc<WorkerRuntime> {
    Arc::new(runtime(pool, config))
}

/// A runtime on memory alone, its owner probe `runner`.
pub fn runtime_in_memory(
    config: WorkerConfig,
    queue: Arc<InMemoryQueueBackend>,
    runner: Arc<dyn OwnerProbeRunner>,
) -> Arc<WorkerRuntime> {
    Arc::new(WorkerRuntime::new(
        config,
        queue,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(runner)),
    ))
}

/// Registers the catalog on `registry` and opens the boot gate.
pub async fn booted(runtime: &WorkerRuntime, registry: DomainExecutorRegistry) -> TestResult {
    runtime.init_catalog(registry).await?;
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    Ok(())
}

/// Schedules `probe` as `job_name` on the Worker queue, on `schedule`.
pub fn schedule(runtime: &WorkerRuntime, job_name: &str, schedule: &str, probe: Arc<Probe>) {
    let mut options = CronOptions::new(schedule);
    options.queue_name = Some(QueueName::Worker);
    options.timeout_ms = Some(30_000);
    runtime.dictionary().register_cron(
        job_name,
        options,
        probe,
        false,
        &runtime.config().worker_queues,
        false,
    );
}

/// The driver as tests run it: quick to look after its queues.
pub fn quick() -> DriverSettings {
    DriverSettings {
        drain: Duration::from_secs(5),
        claim_refresh_every: Duration::from_millis(200),
        stalled_check_every: Some(Duration::from_millis(100)),
        lock_duration: None,
        max_concurrent_jobs: None,
    }
}

/// A driver running, and how to stop it.
pub struct Driving {
    stop: Option<oneshot::Sender<()>>,
    task: JoinHandle<Result<WorkerRunReport, WorkerError>>,
}

/// Runs `runtime`'s driver until told to stop.
pub fn drive(runtime: &Arc<WorkerRuntime>, settings: DriverSettings) -> Driving {
    let (stop, stopped) = oneshot::channel::<()>();
    let shutdown = async move {
        let _ = stopped.await;
    };
    Driving {
        stop: Some(stop),
        task: tokio::spawn(Arc::clone(runtime).run(settings, shutdown)),
    }
}

impl Driving {
    /// Stops the driver, and what it did, within `within`.
    pub async fn stop(mut self, within: Duration) -> Fallible<WorkerRunReport> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        Ok(tokio::time::timeout(within, self.task).await???)
    }
}

/// Waits for `check` to hold, failing after `within`.
pub async fn eventually<F, Fut>(what: &str, within: Duration, mut check: F) -> TestResult
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Fallible<bool>>,
{
    let deadline = tokio::time::Instant::now() + within;
    loop {
        if check().await? {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("not {what} within {within:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A job that does what its test says: it keeps each run's payload, fails
/// its first runs as told, and waits while held.
#[derive(Debug)]
pub struct Probe {
    runs: Mutex<Vec<Value>>,
    failures_left: Mutex<usize>,
    held: watch::Sender<bool>,
}

impl Probe {
    /// A job that runs and is done.
    pub fn new() -> Arc<Self> {
        Self::failing(0)
    }

    /// A job whose first `times` runs fail.
    pub fn failing(times: usize) -> Arc<Self> {
        Arc::new(Self {
            runs: Mutex::new(Vec::new()),
            failures_left: Mutex::new(times),
            held: watch::Sender::new(false),
        })
    }

    /// A job that waits, once started, until let go.
    pub fn held(failing: usize) -> Arc<Self> {
        let probe = Self::failing(failing);
        probe.held.send_replace(true);
        probe
    }

    /// The job, as the dictionary takes it.
    pub fn handler(self: &Arc<Self>) -> Arc<dyn WorkerJobHandler> {
        Arc::clone(self) as Arc<dyn WorkerJobHandler>
    }

    /// Lets a held job end.
    pub fn let_go(&self) {
        self.held.send_replace(false);
    }

    /// How many times it ran.
    pub fn runs(&self) -> usize {
        self.runs.lock().len()
    }

    /// The payload of each run.
    pub fn payloads(&self) -> Vec<Value> {
        self.runs.lock().clone()
    }

    async fn run_once(&self, payload: Value) -> Result<(), HandlerError> {
        self.runs.lock().push(payload);
        let mut held = self.held.subscribe();
        let _ = held.wait_for(|held| !*held).await;
        let failing = {
            let mut left = self.failures_left.lock();
            let failing = *left > 0;
            *left = left.saturating_sub(1);
            failing
        };
        if failing {
            return Err(HandlerError::Failed("flaky".to_string()));
        }
        Ok(())
    }
}

#[async_trait]
impl WorkerJobHandler for Probe {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        self.run_once(ctx.payload).await
    }
}

#[async_trait]
impl DomainJobExecutor for Probe {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        self.run_once(ctx.payload.clone()).await?;
        Ok(JobExecutionResult {
            records_processed: 1,
            summary: "ran".to_string(),
        })
    }
}

/// The queue backend tests work on directly.
pub fn backend_on(pool: &PgPool) -> Arc<dyn WorkerQueueBackend> {
    Arc::new(PgQueueBackend::new(pool.clone()))
}
