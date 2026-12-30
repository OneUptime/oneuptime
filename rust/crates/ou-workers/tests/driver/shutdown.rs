//! Stopping: the driver stops taking jobs, waits for the running ones within
//! its drain, and leaves one still running then to the stalled-job check, as
//! a Node worker's process leaves it when it ends.

use crate::support::{
    booted, config, drive, eventually, queue_db, quick, runtime_in_memory, runtime_on, Probe,
    TestResult, WITHIN,
};
use async_trait::async_trait;
use ou_jobs::EnqueueJob;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::DeadlineReason;
use ou_workers::owner_dispatch::InMemoryOwnerProbeRunner;
use ou_workers::queues::QueueName;
use ou_workers::{
    DriverSettings, InMemoryQueueBackend, WorkerError, WorkerQueueBackend, WorkerRunReport,
};
use parking_lot::Mutex;
use serde_json::json;
use sqlx::PgPool;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

async fn queue_job(pool: &PgPool, job_name: &str) -> Result<i64, Box<dyn std::error::Error>> {
    let job = EnqueueJob::new("Worker", json!({"jobName": job_name, "data": {}}));
    Ok(ou_workers::PgQueueBackend::new(pool.clone())
        .enqueue(&job)
        .await
        .map_err(|err| err.to_string())?
        .ok_or("queued")?)
}

async fn status(pool: &PgPool, id: i64) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await
}

/// A job running when the driver is told to stop ends within the drain,
/// and the driver with it. The runtime says the server has begun to shut
/// down before the drain waits for the job: a job that hands its work back
/// on shutdown hears it while it runs.
#[tokio::test]
async fn shutdown_waits_for_the_running_jobs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Finishing", Some(30_000), probe.handler());
    let id = queue_job(&pool, "Test:Finishing").await?;
    // A drain the job, let go soon after the driver is told to stop, ends
    // within however loaded the machine is.
    let settings = DriverSettings {
        drain: WITHIN,
        ..quick()
    };
    let mut begun = runtime.shutdown_begun();
    assert!(!*begun.borrow());
    let driving = drive(&runtime, settings);
    eventually("start", WITHIN, || async { Ok(probe.runs() == 1) }).await?;
    assert!(!*begun.borrow());
    // The job is let go once the server has begun to shut down, and only
    // then: had the drain not said so first, it would wait for nothing.
    let releasing = Arc::clone(&probe);
    tokio::spawn(async move {
        if begun.wait_for(|begun| *begun).await.is_ok() {
            releasing.let_go();
        }
    });
    let report = driving.stop(2 * WITHIN).await?;
    assert!(report.unfinished.is_empty());
    assert_eq!(status(&pool, id).await?, "completed");
    assert!(*runtime.shutdown_begun().borrow());
    Ok(())
}

/// A job that takes minutes and can go on in its next run: it stops once it is told to.
#[derive(Debug, Default)]
struct GoesOnLater {
    has_started: AtomicBool,
    /// Why it stopped, and whether its own deadline had ended then.
    stopped: Mutex<Option<(Option<DeadlineReason>, bool)>>,
}

#[async_trait]
impl WorkerJobHandler for GoesOnLater {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let deadline = ctx.deadline_or_shutdown();
        self.has_started.store(true, Ordering::SeqCst);
        deadline.cancelled().await;
        *self.stopped.lock() = Some((deadline.reason(), ctx.deadline.has_passed()));
        Ok(())
    }
}

/// A job that asks to hear of the shutdown stops as it begins and ends well within the drain.
/// The deadline that every other job looks at does not end with the shutdown: those are waited
/// for.
#[tokio::test]
async fn a_job_that_can_go_on_later_stops_as_the_shutdown_begins() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let job = Arc::new(GoesOnLater::default());
    let handler: Arc<dyn WorkerJobHandler> = job.clone();
    runtime
        .dictionary()
        .register_handler("Test:GoesOnLater", Some(600_000), handler);
    let id = queue_job(&pool, "Test:GoesOnLater").await?;
    let settings = DriverSettings {
        drain: WITHIN,
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("start", WITHIN, || async {
        Ok(job.has_started.load(Ordering::SeqCst))
    })
    .await?;
    assert!(job.stopped.lock().is_none());

    let report = driving.stop(2 * WITHIN).await?;
    assert!(report.unfinished.is_empty(), "{:?}", report.unfinished);
    assert_eq!(status(&pool, id).await?, "completed");
    let stopped = job.stopped.lock().take();
    assert!(
        matches!(stopped, Some((Some(DeadlineReason::Shutdown(_)), false))),
        "{stopped:?}"
    );
    Ok(())
}

/// A job still running when the drain runs out is named and left running;
/// once its lease lapses another worker's stalled-job check sends it back.
#[tokio::test]
async fn a_job_past_the_drain_is_left_for_the_stalled_job_check() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Endless", Some(30_000), probe.handler());
    let id = queue_job(&pool, "Test:Endless").await?;
    // The job runs until let go, which it never is: the drain runs out
    // whatever the machine's load. Its lease outlasts the test, so no
    // stalled-job check takes it back on its own; the test lets it lapse.
    let settings = DriverSettings {
        drain: Duration::from_millis(300),
        lock_duration: Some(Duration::from_secs(600)),
        stalled_check_every: Some(Duration::from_secs(600)),
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("start", WITHIN, || async { Ok(probe.runs() == 1) }).await?;
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.unfinished.len(), 1);
    assert!(
        report.unfinished[0].starts_with(&format!("Worker/Test:Endless (job {id}, ")),
        "{:?}",
        report.unfinished
    );
    assert_eq!(status(&pool, id).await?, "running");

    sqlx::query(
        r#"UPDATE "ou_jobs" SET "lease_expires_at" = NOW() - INTERVAL '1 second'
           WHERE "id" = $1"#,
    )
    .bind(id)
    .execute(&pool)
    .await?;
    let another = runtime_on(&pool, config("worker-b", &[]));
    booted(&another, DomainExecutorRegistry::ported_only()).await?;
    another.check_queue(QueueName::Worker).await;
    assert_eq!(status(&pool, id).await?, "queued");
    Ok(())
}

/// The driver refuses to start before the boot gate opens.
#[tokio::test]
async fn the_driver_waits_for_the_boot_gate() -> TestResult {
    ou_testkit::trace_everything();
    let runtime = runtime_in_memory(
        config("worker-a", &[]),
        Arc::new(InMemoryQueueBackend::new()),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    let refused = Arc::clone(&runtime)
        .run(DriverSettings::default(), async {})
        .await;
    assert!(matches!(refused, Err(WorkerError::BootGateClosed)));
    Ok(())
}

/// An API pod (`DISABLE_QUEUE_WORKERS=true`) takes no job and queues no run
/// until it stops.
#[tokio::test]
async fn an_api_pod_takes_no_jobs() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config("worker-a", &[("DISABLE_QUEUE_WORKERS", "true")]),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    let (_executor, registry) = ou_workers::WorkerRuntime::default_in_memory_executors();
    booted(&runtime, registry).await?;
    assert!(runtime.driven_queues().is_empty());
    let report = Arc::clone(&runtime)
        .run(
            DriverSettings::default(),
            tokio::time::sleep(Duration::from_millis(100)),
        )
        .await?;
    assert_eq!(report, WorkerRunReport::default());
    Ok(())
}

/// A worker of only some queues works the catalog's queues among them, and
/// those named for jobs outside the catalog, once each; with no wakeups to
/// hear (in memory) it still takes what is queued.
#[tokio::test]
async fn a_worker_of_some_queues_works_those() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config("worker-a", &[("WORKER_QUEUES", "WorkerCritical,Telemetry")]),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    assert_eq!(runtime.driven_queues(), vec![QueueName::WorkerCritical]);
    for also in [
        QueueName::Telemetry,
        QueueName::Telemetry,
        QueueName::Workflow,
        QueueName::WorkerCritical,
    ] {
        runtime.also_work(also);
    }
    assert_eq!(
        runtime.driven_queues(),
        vec![QueueName::WorkerCritical, QueueName::Telemetry]
    );
    let critical = Probe::new();
    let telemetry = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Critical", Some(30_000), critical.handler());
    runtime
        .dictionary()
        .register_handler("Test:Telemetry", Some(30_000), telemetry.handler());
    for (on, job_name) in [
        ("WorkerCritical", "Test:Critical"),
        ("Telemetry", "Test:Telemetry"),
    ] {
        queue
            .enqueue(&EnqueueJob::new(on, json!({"jobName": job_name})))
            .await?;
    }
    let settings = DriverSettings {
        stalled_check_every: None,
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("run both", Duration::from_secs(5), || async {
        Ok(critical.runs() == 1 && telemetry.runs() == 1)
    })
    .await?;
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(
        report.queues,
        vec![QueueName::WorkerCritical, QueueName::Telemetry]
    );
    Ok(())
}

/// Node's Workers tier drains in what is left of the shutdown deadline but
/// the later tiers' reserve (8.5 s), and at least a second.
#[test]
fn the_drain_is_what_nodes_workers_tier_gets() {
    assert_eq!(
        DriverSettings::default().drain,
        Duration::from_millis(36_500)
    );
    assert_eq!(
        DriverSettings::for_shutdown_within(Duration::from_secs(25)).drain,
        Duration::from_millis(16_500)
    );
    assert_eq!(
        DriverSettings::for_shutdown_within(Duration::from_secs(5)).drain,
        Duration::from_secs(1)
    );
    let settings = DriverSettings::default();
    assert_eq!(settings.claim_refresh_every, Duration::from_secs(60));
    assert_eq!(settings.stalled_check_every, None);
    assert_eq!(settings.lock_duration, None);
    assert_eq!(settings.max_concurrent_jobs, None);
    assert_eq!(
        settings.with_max_concurrent_jobs(16).max_concurrent_jobs,
        Some(16)
    );
}

/// Regression test for `#14409` Finding 1: `DriverSettings::with_max_concurrent_jobs`
/// caps total in-flight jobs across multiple queues simultaneously.
#[tokio::test]
async fn global_max_concurrent_jobs_caps_total_in_flight_across_queues() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config(
            "worker-capped",
            &[("WORKER_QUEUES", "Worker,WorkerCritical")],
        ),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;

    let p1 = Probe::held(0);
    let p2 = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Q1", Some(30_000), p1.handler());
    runtime
        .dictionary()
        .register_handler("Test:Q2", Some(30_000), p2.handler());

    queue
        .enqueue(&EnqueueJob::new("Worker", json!({"jobName": "Test:Q1"})))
        .await?;
    queue
        .enqueue(&EnqueueJob::new(
            "WorkerCritical",
            json!({"jobName": "Test:Q2"}),
        ))
        .await?;

    let settings = quick().with_max_concurrent_jobs(1);
    let driving = drive(&runtime, settings);

    // Exactly ONE of the two queues may claim a job while the global cap is 1.
    eventually("one job running", WITHIN, || async {
        Ok(p1.runs() + p2.runs() == 1)
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        p1.runs() + p2.runs(),
        1,
        "global concurrency cap of 1 must hold back the second queue until slot frees"
    );

    // Release whichever started -> the second job immediately claims and finishes.
    p1.let_go();
    p2.let_go();
    eventually("both jobs complete", WITHIN, || async {
        Ok(p1.runs() == 1 && p2.runs() == 1)
    })
    .await?;

    let report = driving.stop(WITHIN).await?;
    assert!(report.unfinished.is_empty());
    assert_eq!(report.jobs_taken, 2);
    Ok(())
}
