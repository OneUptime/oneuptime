//! The driver while PostgreSQL does not answer: its machine lost its power, a cloud failed over,
//! or a firewall forgot the connections, and what is asked over them is never answered (#17633).
//! Each loop gives a statement up and goes on, a lease is renewed beside its job, and how a job
//! ended is told until it is heard.

use crate::support::{
    backend_on, booted, config, drive, eventually, queue_db, quick, runtime_in_memory, runtime_on,
    schedule, Probe, TestResult, WITHIN,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_jobs::{ClaimedJob, EnqueueJob, NackOutcome};
use ou_runtime::app_metrics::worker::QueueSizes;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::{FnJobHandler, HandlerError, WorkerJobContext};
use ou_workers::driver::StalledJob;
use ou_workers::owner_dispatch::InMemoryOwnerProbeRunner;
use ou_workers::queues::{QueueName, QueueRetention};
use ou_workers::{
    DriverSettings, InMemoryJobStatus, InMemoryQueueBackend, WorkerError, WorkerQueueBackend,
    WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;

/// How often each statement was asked, and how often more it is asked in vain.
#[derive(Debug, Default)]
struct Asked {
    times: usize,
    in_vain: usize,
}

/// A queue whose database does not answer some of what it is asked, not even later.
#[derive(Debug, Default)]
struct SilentQueue {
    queue: InMemoryQueueBackend,
    asked: Mutex<BTreeMap<&'static str, Asked>>,
}

impl SilentQueue {
    /// The next `times` that `statement` is asked, there is no answer.
    fn does_not_answer(&self, statement: &'static str, times: usize) {
        self.asked.lock().entry(statement).or_default().in_vain = times;
    }

    /// How often `statement` was asked.
    fn times_asked(&self, statement: &'static str) -> usize {
        self.asked.lock().get(statement).map_or(0, |a| a.times)
    }

    async fn reached(&self, statement: &'static str) {
        let is_answered = {
            let mut all = self.asked.lock();
            let asked = all.entry(statement).or_default();
            asked.times += 1;
            let is_answered = asked.in_vain == 0;
            asked.in_vain = asked.in_vain.saturating_sub(1);
            is_answered
        };
        if !is_answered {
            std::future::pending::<()>().await;
        }
    }
}

#[async_trait]
impl WorkerQueueBackend for SilentQueue {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, WorkerError> {
        self.queue.enqueue(job).await
    }

    async fn claim_next(
        &self,
        queue: QueueName,
        worker_id: &str,
        lease: Duration,
    ) -> Result<Option<ClaimedJob>, WorkerError> {
        self.reached("claim_next").await;
        self.queue.claim_next(queue, worker_id, lease).await
    }

    async fn ack(&self, job_id: i64, worker_id: &str) -> Result<bool, WorkerError> {
        self.reached("ack").await;
        self.queue.ack(job_id, worker_id).await
    }

    async fn nack(
        &self,
        job_id: i64,
        worker_id: &str,
        error_msg: &str,
        base_backoff: Duration,
        max_backoff: Duration,
    ) -> Result<NackOutcome, WorkerError> {
        self.reached("nack").await;
        self.queue
            .nack(job_id, worker_id, error_msg, base_backoff, max_backoff)
            .await
    }

    async fn move_to_delayed(
        &self,
        job_id: i64,
        worker_id: &str,
        delay: Duration,
    ) -> Result<bool, WorkerError> {
        self.queue.move_to_delayed(job_id, worker_id, delay).await
    }

    async fn backlog_size(&self, queue: QueueName) -> Result<u64, WorkerError> {
        self.queue.backlog_size(queue).await
    }

    async fn pending_due_run_keys(
        &self,
        queue: QueueName,
        keys: &[String],
    ) -> Result<HashSet<String>, WorkerError> {
        self.queue.pending_due_run_keys(queue, keys).await
    }

    async fn queue_sizes(&self) -> Result<BTreeMap<String, QueueSizes>, WorkerError> {
        self.reached("queue_sizes").await;
        self.queue.queue_sizes().await
    }

    async fn purge_startup_failed_jobs(&self, queue: QueueName) -> Result<u64, WorkerError> {
        self.queue.purge_startup_failed_jobs(queue).await
    }

    async fn reclaim_expired_leases(&self, queue: QueueName) -> Result<u64, WorkerError> {
        self.queue.reclaim_expired_leases(queue).await
    }

    async fn renew_lease(
        &self,
        job_id: i64,
        worker_id: &str,
        lease: Duration,
    ) -> Result<bool, WorkerError> {
        self.reached("renew_lease").await;
        self.queue.renew_lease(job_id, worker_id, lease).await
    }

    async fn now(&self) -> Result<DateTime<Utc>, WorkerError> {
        self.reached("now").await;
        self.queue.now().await
    }

    async fn next_due_at(&self, queue: QueueName) -> Result<Option<DateTime<Utc>>, WorkerError> {
        self.reached("next_due_at").await;
        self.queue.next_due_at(queue).await
    }

    async fn enqueue_due_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        self.reached("enqueue_due_run").await;
        self.queue.enqueue_due_run(queue, job_name, due_at).await
    }

    async fn enqueue_late_run(
        &self,
        queue: QueueName,
        job_name: &str,
        due_at: DateTime<Utc>,
    ) -> Result<bool, WorkerError> {
        self.reached("enqueue_late_run").await;
        self.queue.enqueue_late_run(queue, job_name, due_at).await
    }

    async fn reclaim_stalled(
        &self,
        queue: QueueName,
        max_stalled_count: u32,
    ) -> Result<Vec<StalledJob>, WorkerError> {
        self.reached("reclaim_stalled").await;
        self.queue.reclaim_stalled(queue, max_stalled_count).await
    }

    async fn trim_finished(
        &self,
        queue: QueueName,
        retention: &QueueRetention,
    ) -> Result<u64, WorkerError> {
        self.reached("trim_finished").await;
        self.queue.trim_finished(queue, retention).await
    }

    async fn job_wakeups(&self) -> Result<Option<mpsc::Receiver<String>>, WorkerError> {
        self.queue.job_wakeups().await
    }
}

/// A server whose Worker queue is `queue`, its catalog registered and its gate open.
async fn server_on(
    queue: &Arc<SilentQueue>,
) -> Result<Arc<WorkerRuntime>, Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();
    let runtime = runtime_in_memory(
        config("worker-a", &[("WORKER_QUEUES", "Worker")]),
        Arc::clone(queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    Ok(runtime)
}

/// Queues `job_name` once on the Worker queue.
async fn queued(queue: &SilentQueue, job_name: &str) -> Result<i64, Box<dyn std::error::Error>> {
    let mut job = EnqueueJob::new("Worker", json!({"jobName": job_name, "data": {}}));
    job.max_attempts = 1;
    Ok(queue.queue.enqueue(&job).await?.ok_or("queued")?)
}

/// Each loop of the driver gives up a statement that is never answered and goes on: a job waiting
/// is taken, the next run of a schedule is queued, and the queue is looked after again.
#[tokio::test(start_paused = true)]
async fn each_loop_goes_on_after_a_statement_that_is_never_answered() -> TestResult {
    let queue = Arc::new(SilentQueue::default());
    let runtime = server_on(&queue).await?;
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Waiting", Some(30_000), probe.handler());
    schedule(&runtime, "Test:Daily", "0 4 * * *", Probe::new());
    let id = queued(&queue, "Test:Waiting").await?;
    let statements = [
        "claim_next",
        "now",
        "next_due_at",
        "enqueue_due_run",
        "reclaim_stalled",
        "trim_finished",
        "queue_sizes",
    ];
    for statement in statements {
        queue.does_not_answer(statement, 2);
    }

    let driving = drive(&runtime, quick());
    eventually("asked again", 10 * WITHIN, || async {
        Ok(statements.iter().all(|asked| queue.times_asked(asked) >= 3))
    })
    .await?;
    eventually("done", WITHIN, || async {
        let row = queue.queue.get_job(id).ok_or("kept")?;
        Ok(row.status == InMemoryJobStatus::Completed)
    })
    .await?;
    assert_eq!(probe.runs(), 1);
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.runs_queued, 1);
    Ok(())
}

/// A renewal that is never answered is given up and tried again a moment later, well before the
/// lease lapses, and the job goes on.
#[tokio::test(start_paused = true)]
async fn a_renewal_that_is_never_answered_is_tried_again_before_the_lease_lapses() -> TestResult {
    let queue = Arc::new(SilentQueue::default());
    let runtime = server_on(&queue).await?;
    let probe = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Long", None, probe.handler());
    let id = queued(&queue, "Test:Long").await?;
    queue.does_not_answer("renew_lease", 1);
    let lease = Duration::from_secs(30);
    let settings = DriverSettings {
        lock_duration: Some(lease),
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("asked", lease, || async {
        Ok(queue.times_asked("renew_lease") == 1)
    })
    .await?;
    eventually(
        "asked again",
        lease / 2 - Duration::from_secs(3),
        || async { Ok(queue.times_asked("renew_lease") == 2) },
    )
    .await?;
    probe.let_go();
    eventually("done", WITHIN, || async {
        let row = queue.queue.get_job(id).ok_or("kept")?;
        Ok(row.status == InMemoryJobStatus::Completed)
    })
    .await?;
    assert_eq!(probe.runs(), 1);
    driving.stop(WITHIN).await?;
    Ok(())
}

/// How a job ended is told again until the queue has heard it, so that the job does not run a
/// second time.
#[tokio::test(start_paused = true)]
async fn how_a_job_ended_is_told_until_it_is_heard() -> TestResult {
    let queue = Arc::new(SilentQueue::default());
    let runtime = server_on(&queue).await?;
    let (done, failing) = (Probe::new(), Probe::failing(1));
    let jobs = runtime.dictionary();
    jobs.register_handler("Test:Done", Some(30_000), done.handler());
    jobs.register_handler("Test:Failing", Some(30_000), failing.handler());
    let id = queued(&queue, "Test:Done").await?;
    let failing_id = queued(&queue, "Test:Failing").await?;
    queue.does_not_answer("ack", 3);
    queue.does_not_answer("nack", 3);

    let driving = drive(&runtime, quick());
    for (job, ends_as) in [
        (id, InMemoryJobStatus::Completed),
        (failing_id, InMemoryJobStatus::DeadLetter),
    ] {
        eventually("heard", 2 * WITHIN, || async {
            Ok(queue.queue.get_job(job).ok_or("kept")?.status == ends_as)
        })
        .await?;
    }
    assert_eq!(queue.times_asked("ack"), 4);
    assert_eq!(queue.times_asked("nack"), 4);
    assert_eq!((done.runs(), failing.runs()), (1, 1));
    driving.stop(WITHIN).await?;
    Ok(())
}

/// A job whose lease lapsed while the database was away is queued again, and claimed here again
/// while it still runs here: it goes on, and is not started a second time.
#[tokio::test]
async fn a_job_claimed_again_while_it_runs_here_is_not_started_twice() -> TestResult {
    let queue = Arc::new(SilentQueue::default());
    let runtime = server_on(&queue).await?;
    let probe = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Long", None, probe.handler());
    let id = queued(&queue, "Test:Long").await?;
    let driving = drive(&runtime, quick());
    eventually("started", WITHIN, || async { Ok(probe.runs() == 1) }).await?;

    queue.queue.expire_lease_now(id);
    eventually("claimed again", WITHIN, || async {
        let row = queue.queue.get_job(id).ok_or("kept")?;
        Ok(row.payload["stalledCounter"] == 1 && row.status == InMemoryJobStatus::Running)
    })
    .await?;
    probe.let_go();
    eventually("done", WITHIN, || async {
        let row = queue.queue.get_job(id).ok_or("kept")?;
        Ok(row.status == InMemoryJobStatus::Completed)
    })
    .await?;
    let report = driving.stop(WITHIN).await?;
    assert_eq!(probe.runs(), 1);
    assert_eq!(report.jobs_taken, 1);
    Ok(())
}

/// A job goes on while its lease is renewed. This one holds the only connection there is when the
/// renewal asks for it, and gives it back a moment later: stopped meanwhile, it never would
/// (#17591).
#[tokio::test]
async fn a_job_goes_on_while_its_lease_is_renewed() -> TestResult {
    let (db, _) = ou_testkit::or_skip!(queue_db().await?);
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(WITHIN)
        .connect(db.url())
        .await?;
    let runtime = runtime_on(&pool, config("worker-a", &[("WORKER_QUEUES", "Worker")]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let ended = Arc::new(AtomicUsize::new(0));
    let (lease, connections, ends) = (Duration::from_secs(4), pool.clone(), Arc::clone(&ended));
    let holding = FnJobHandler::new("holding", move |_: WorkerJobContext| {
        let (connections, ends) = (connections.clone(), Arc::clone(&ends));
        async move {
            let held = connections.acquire().await;
            let held = held.map_err(|err| HandlerError::Failed(err.to_string()))?;
            // The lease is renewed when half of it is over.
            tokio::time::sleep(lease / 2 + Duration::from_millis(500)).await;
            drop(held);
            ends.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    });
    runtime
        .dictionary()
        .register_handler("Test:Holding", None, holding);
    let mut job = EnqueueJob::new("Worker", json!({"jobName": "Test:Holding", "data": {}}));
    job.max_attempts = 1;
    backend_on(&pool).enqueue(&job).await?;

    let settings = DriverSettings {
        lock_duration: Some(lease),
        stalled_check_every: None,
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("ended", WITHIN / 2, || async {
        Ok(ended.load(Ordering::SeqCst) == 1)
    })
    .await?;
    driving.stop(WITHIN).await?;
    Ok(())
}
