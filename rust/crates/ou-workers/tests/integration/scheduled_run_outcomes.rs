//! How a scheduled run's record says it ended (`getScheduledJobOutcome` in
//! `Cron.ts`): timed out when it failed for its time limit after its deadline
//! passed, or was still going past its time limit and grace; failed when it
//! failed otherwise; succeeded else.

use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_jobs::{EnqueueJob, NackOutcome};
use ou_runtime::app_metrics::{cron, worker};
use ou_runtime::job_failures::one_failed;
use ou_workers::cron::{CronOptions, FnJobHandler, HandlerError, WorkerJobContext};
use ou_workers::execution::{
    execute_scheduled_job, turn_wait, CronLeaseStore, CronLockConfig, InMemoryCronLeaseStore,
    InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks, ScheduledExecutionParams,
    ScheduledJobOutcome, ScheduledJobRunRecorder,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    InMemoryJobStatus, InMemoryQueueBackend, JobProcessOutcome, NamedJobRequest, WorkerConfig,
    WorkerQueueBackend, WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn params(job_name: &str, timeout: Duration, grace: Duration) -> ScheduledExecutionParams {
    ScheduledExecutionParams {
        job_name: job_name.to_string(),
        queue: QueueName::Worker,
        payload: json!({}),
        attempt: 1,
        max_attempts: 1,
        timeout,
        allow_overlap: false,
        owner_id: format!("{job_name}:run-1"),
        lock_config: CronLockConfig {
            lease_duration: Duration::from_secs(60),
            renew_interval: Duration::from_secs(15),
            grace_duration: grace,
        },
        waits_for_its_turn: None,
    }
}

fn leases() -> Arc<dyn CronLeaseStore> {
    Arc::new(InMemoryCronLeaseStore::new())
}

/// Each run is counted in the scheduled-job metrics of the Monitor OneUptime page, as
/// Node's `Cron.ts` counted it (`cron.runner` `bullmq`): by how it ended, with how long it
/// took; one skipped because another run held the job's lock as skipped, with no duration,
/// and as a skip for that reason.
#[tokio::test]
async fn each_scheduled_run_is_counted_in_the_cron_metrics() -> TestResult {
    let of = |job: &'static str, outcome: &'static str| {
        [
            ("cron.job", job),
            ("cron.runner", "bullmq"),
            ("outcome", outcome),
        ]
    };
    let limit = Duration::from_secs(60);
    let grace = Duration::from_secs(30);

    let ran = execute_scheduled_job(
        params("Job:CountedOk", limit, grace),
        FnJobHandler::new("ok", |_| async { Ok(()) }),
        leases(),
        None,
    )
    .await?;
    assert_eq!(ran.outcome, ScheduledJobOutcome::Success);
    assert_eq!(cron::RUN_COUNT.sum_of(&of("Job:CountedOk", "success")), 1.0);
    assert_eq!(
        cron::RUN_DURATION.count_of(&of("Job:CountedOk", "success")),
        1
    );

    // A failure, and one its report says of a run that returned: errors, as their queue
    // jobs fail.
    let failed = execute_scheduled_job(
        params("Job:CountedFails", limit, grace),
        FnJobHandler::new("fails", |_| async {
            Err(HandlerError::Failed("it broke".to_string()))
        }),
        leases(),
        None,
    )
    .await;
    assert!(failed.is_err());
    let reported = execute_scheduled_job(
        params("Job:CountedFails", limit, grace),
        FnJobHandler::new("reports", |ctx: WorkerJobContext| async move {
            ctx.report.failed("one of its items broke");
            Ok(())
        }),
        leases(),
        None,
    )
    .await;
    assert!(reported.is_err());
    assert_eq!(
        cron::RUN_COUNT.sum_of(&of("Job:CountedFails", "error")),
        2.0
    );
    assert_eq!(
        cron::RUN_DURATION.count_of(&of("Job:CountedFails", "error")),
        2
    );
    assert_eq!(
        cron::RUN_COUNT.sum_of(&of("Job:CountedFails", "success")),
        0.0
    );

    // Skipped: the previous run still holds the job's lock.
    let store = leases();
    assert!(
        store
            .try_acquire("Job:CountedHeld", "the-previous-run", limit)
            .await?
    );
    let skipped = execute_scheduled_job(
        params("Job:CountedHeld", limit, grace),
        FnJobHandler::new("never-runs", |_| async {
            Err(HandlerError::Failed("should not run".to_string()))
        }),
        Arc::clone(&store),
        None,
    )
    .await?;
    assert_eq!(skipped.outcome, ScheduledJobOutcome::Skipped);
    assert_eq!(
        cron::RUN_COUNT.sum_of(&of("Job:CountedHeld", "skipped")),
        1.0
    );
    assert_eq!(
        cron::RUN_DURATION.count_of(&of("Job:CountedHeld", "skipped")),
        0
    );
    assert_eq!(
        cron::SKIPPED_COUNT.sum_of(&[
            ("cron.job", "Job:CountedHeld"),
            ("reason", "held_by_another_run"),
        ]),
        1.0
    );
    Ok(())
}

/// A `TimeoutException` of the job's own (an HTTP call that timed out) before
/// its deadline passed is a failure, not the run timing out.
#[tokio::test]
async fn a_run_that_fails_with_a_timeout_of_its_own_failed() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let result = execute_scheduled_job(
        params(
            "Job:OwnTimeout",
            Duration::from_secs(60),
            Duration::from_secs(30),
        ),
        FnJobHandler::new("own-timeout", |_| async {
            Err(HandlerError::Timeout("the HTTP call timed out".to_string()))
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await;
    assert!(result.is_err());

    let records = recorder.records_for("Job:OwnTimeout");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, ScheduledJobOutcome::Failed);
    assert_eq!(records[0].error.as_deref(), Some("the HTTP call timed out"));
    Ok(())
}

/// Failing for its time limit once the deadline passed is timing out.
#[tokio::test]
async fn a_run_that_fails_for_its_passed_deadline_timed_out() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let result = execute_scheduled_job(
        params(
            "Job:OutOfTime",
            Duration::from_millis(20),
            Duration::from_secs(30),
        ),
        FnJobHandler::new("out-of-time", |ctx| async move {
            ctx.deadline.cancelled().await;
            Err(HandlerError::Timeout(
                ctx.deadline
                    .reason()
                    .map(|r| r.to_string())
                    .unwrap_or_default(),
            ))
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await;
    assert!(result.is_err());

    let records = recorder.records_for("Job:OutOfTime");
    assert_eq!(records[0].outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(
        records[0].error.as_deref(),
        Some("Job:OutOfTime ran out of its time limit and stopped. Its next run carries on with what is left.")
    );
    Ok(())
}

/// A run that returns, but only past its time limit and grace (it blocked its
/// thread, so nothing could cut it off), timed out: its queue job still
/// succeeds, and its record says it was still running.
#[tokio::test]
async fn a_run_that_returns_past_its_limit_and_grace_timed_out() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let done = execute_scheduled_job(
        params(
            "Job:Blocking",
            Duration::from_millis(10),
            Duration::from_millis(10),
        ),
        FnJobHandler::new("blocking", |_| async {
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await?;
    let late = "Job:Blocking was still running past its time limit.";
    assert_eq!(done.outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(done.error.as_deref(), Some(late));

    let records = recorder.records_for("Job:Blocking");
    assert_eq!(records[0].outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(records[0].error.as_deref(), Some(late));
    Ok(())
}

/// The outcome the worker reports for a run is the one its record has: a run
/// that failed past its time limit and grace timed out in both.
#[tokio::test]
async fn the_worker_reports_the_outcome_the_record_has() -> TestResult {
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    config.cron_lock.grace_duration = Duration::from_millis(10);
    let worker_queues = config.worker_queues.clone();
    let runtime = WorkerRuntime::in_memory(config);

    let mut options = CronOptions::new("* * * * *");
    options.timeout_ms = Some(10);
    options.queue_name = Some(QueueName::Worker);
    let _ = runtime.dictionary().register_cron(
        "Job:LateFailure",
        options,
        FnJobHandler::new("late-failure", |_| async {
            std::thread::sleep(Duration::from_millis(80));
            Err(HandlerError::Failed("the last page failed".to_string()))
        }),
        false,
        &worker_queues,
        false,
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Job:LateFailure",
        ))
        .await?;

    match runtime.process_next_job(QueueName::Worker).await? {
        Some(JobProcessOutcome::Scheduled { outcome, nack, .. }) => {
            assert_eq!(outcome, ScheduledJobOutcome::TimedOut);
            assert!(nack.is_some(), "a failed run fails its queue job");
        }
        other => return Err(format!("expected a scheduled run, got {other:?}").into()),
    }
    Ok(())
}

/// A context made for a test is a first and only attempt, with an empty
/// report, until told otherwise.
#[test]
fn a_context_made_for_a_test_is_a_first_and_only_attempt() {
    let first = WorkerJobContext::new(
        "Job:Made",
        QueueName::Worker,
        json!({"data": {}}),
        ou_workers::execution::JobDeadline::none(),
    );
    assert_eq!(first.job_name, "Job:Made");
    assert_eq!((first.attempt, first.max_attempts), (1, 1));
    assert!(first.is_last_attempt());
    assert!(first.report.into_failure().is_none());
    let second = WorkerJobContext::new(
        "Job:Made",
        QueueName::Worker,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    )
    .with_attempt(2, 3);
    assert!(!second.is_last_attempt());
    assert!(second.with_attempt(3, 3).is_last_attempt());
}

/// A catalog job's successful run is recorded with what its executor said
/// it did (how many records, and its summary), so its history tells a job
/// that never finds anything to do from one that works.
#[tokio::test]
async fn a_catalog_runs_record_keeps_what_its_executor_did() -> TestResult {
    let dictionary = ou_workers::cron::JobDictionary::new();
    let (_ran, registry) = WorkerRuntime::default_in_memory_executors();
    let queues = ou_workers::queues::read_worker_queues(None, None);
    let _ = ou_workers::catalog::register_catalog(
        &dictionary,
        Arc::new(registry),
        false,
        false,
        false,
        &queues,
        false,
    );
    let job = ou_workers::catalog::core_job_catalog()
        .iter()
        .find(|spec| dictionary.has(spec.name))
        .ok_or("a job that runs")?;
    let handler = dictionary.get_handler(job.name).ok_or("its handler")?;
    let recorder = Arc::new(InMemoryRunRecorder::new());
    execute_scheduled_job(
        params(job.name, Duration::from_secs(60), Duration::from_secs(30)),
        handler,
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await
    .map_err(|failure| format!("{failure:?}"))?;
    let records = recorder.records_for(job.name);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, ScheduledJobOutcome::Success);
    let done = records[0].done.clone().ok_or("what it did is kept")?;
    assert_eq!(done.records_processed, 1);
    assert_eq!(
        done.summary,
        format!("executed {} ({})", job.name, job.domain)
    );
    Ok(())
}

/// A run that goes on past what it could not do ends as failed, and its record says what failed:
/// how a run ended is all that OneUptime Health and the master admins hear of it (#12930).
#[tokio::test]
async fn a_run_that_goes_on_past_a_failure_ends_as_failed() -> TestResult {
    let goes_on = FnJobHandler::new("goes on", |ctx: WorkerJobContext| async move {
        one_failed("monitors", &"the database closed the connection");
        one_failed("monitors", &"no such monitor");
        ctx.report.partial("probes", 1, 4, None);
        Ok(())
    });
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let run = execute_scheduled_job(
        params(
            "Job:GoesOn",
            Duration::from_secs(60),
            Duration::from_secs(30),
        ),
        goes_on,
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await;
    assert!(run.is_err());
    let records = recorder.records_for("Job:GoesOn");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, ScheduledJobOutcome::Failed);
    assert_eq!(
        records[0].error.as_deref(),
        Some(
            "1 of 5 probes failed; 2 of the monitors failed, the first: the database closed the connection"
        )
    );
    Ok(())
}

/// A job queued with a wait of its own before its second try (Node's `addJob` option
/// `backoffDelayInMs`) waits that long after its first failure, and twice as long after
/// its second, as BullMQ's exponential backoff does; one queued without waits its queue's.
#[tokio::test]
async fn a_job_queued_with_its_own_backoff_is_tried_again_after_it() -> TestResult {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = WorkerRuntime::new(
        config,
        Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime.dictionary().register_handler(
        "Job:RefusedByTheMailServer",
        None,
        FnJobHandler::new("refused", |_| async {
            Err(HandlerError::Failed(
                "the mail server refused it".to_string(),
            ))
        }),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    for (backoff, waits) in [
        (
            Some(30_000),
            [Duration::from_secs(30), Duration::from_secs(60)],
        ),
        (None, [Duration::from_secs(5), Duration::from_secs(10)]),
    ] {
        let mut payload = json!({ "jobName": "Job:RefusedByTheMailServer", "data": {} });
        if let Some(backoff) = backoff {
            payload[ou_workers::JOB_BACKOFF_DELAY_FIELD] = json!(backoff);
        }
        let mut job = EnqueueJob::new(QueueName::Worker.as_str(), payload);
        job.max_attempts = 6;
        let id = queue.enqueue(&job).await?.ok_or("not queued")?;
        for wait in waits {
            match runtime.process_next_job(QueueName::Worker).await? {
                Some(JobProcessOutcome::OneOff {
                    succeeded: false,
                    nack: Some(NackOutcome::ScheduledRetry { retry_delay }),
                    ..
                }) => assert_eq!(retry_delay, wait, "{backoff:?}"),
                other => return Err(format!("expected a retry, got {other:?}").into()),
            }
            queue.make_due_now(id);
        }
        // Done with: the next job is tried by itself.
        let claimed = queue
            .claim_next(QueueName::Worker, "test", Duration::from_secs(60))
            .await?
            .ok_or("not claimed")?;
        queue.ack(claimed.id, "test").await?;
    }
    Ok(())
}

/// Each job a worker runs is counted in the background jobs metrics of the Monitor OneUptime
/// page, as Node's queue worker counted it: running while it runs, how long it waited to start,
/// a retry when it is one, and once when it ends, by how it ended.
#[tokio::test]
async fn each_job_a_worker_runs_is_counted_in_the_worker_metrics() -> TestResult {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = WorkerRuntime::new(
        config,
        Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    let dictionary = runtime.dictionary();
    dictionary.register_handler(
        "Job:CountedRuns",
        None,
        FnJobHandler::new("ok", |_| async { Ok(()) }),
    );
    dictionary.register_handler(
        "Job:CountedFailures",
        None,
        FnJobHandler::new("fails", |_| async {
            Err(HandlerError::Failed("the server refused it".to_string()))
        }),
    );
    dictionary.register_handler(
        "Job:CountedTimeouts",
        None,
        FnJobHandler::new("late", |_| async {
            Err(HandlerError::Timeout("it ran out of time".to_string()))
        }),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    let queued = |name: &str, max_attempts: i32| {
        let mut job = EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({ "jobName": name, "data": {} }),
        );
        job.max_attempts = max_attempts;
        job
    };

    queue.enqueue(&queued("Job:CountedRuns", 1)).await?;
    runtime.process_next_job(QueueName::Worker).await?;
    let failing = queue
        .enqueue(&queued("Job:CountedFailures", 2))
        .await?
        .ok_or("not queued")?;
    runtime.process_next_job(QueueName::Worker).await?;
    queue.make_due_now(failing);
    runtime.process_next_job(QueueName::Worker).await?;
    queue.enqueue(&queued("Job:CountedTimeouts", 1)).await?;
    runtime.process_next_job(QueueName::Worker).await?;

    let job = |name: &'static str| {
        [
            ("messaging.system", "bullmq"),
            ("messaging.destination.name", "Worker"),
            ("messaging.operation.name", name),
        ]
    };
    let run = |name: &'static str, outcome: &'static str| {
        [
            ("messaging.system", "bullmq"),
            ("messaging.destination.name", "Worker"),
            ("messaging.operation.name", name),
            ("outcome", outcome),
        ]
    };
    assert_eq!(
        worker::JOB_COUNT.sum_of(&run("Job:CountedRuns", "success")),
        1.0
    );
    assert_eq!(
        worker::JOB_COUNT.sum_of(&run("Job:CountedFailures", "failure")),
        2.0
    );
    assert_eq!(
        worker::JOB_COUNT.sum_of(&run("Job:CountedTimeouts", "timeout")),
        1.0
    );
    assert_eq!(
        worker::JOB_DURATION.count_of(&run("Job:CountedFailures", "failure")),
        2
    );
    // The second attempt of the failing job is a retry; no other run is.
    assert_eq!(
        worker::JOB_RETRY_COUNT.sum_of(&job("Job:CountedFailures")),
        1.0
    );
    assert_eq!(worker::JOB_RETRY_COUNT.sum_of(&job("Job:CountedRuns")), 0.0);
    for name in [
        "Job:CountedRuns",
        "Job:CountedFailures",
        "Job:CountedTimeouts",
    ] {
        // How long each run waited for a worker, and none still running.
        assert!(
            worker::JOB_WAIT_DURATION.count_of(&job(name)) >= 1,
            "{name}"
        );
        assert_eq!(worker::JOB_ACTIVE.sum_of(&job(name)), 0.0, "{name}");
    }
    Ok(())
}

// ============================================================================
// #16585 (R3-T6-01): HA Cron Scheduler Per-Schedule Pending Check
// ============================================================================

#[tokio::test]
async fn r3_t6_01_pg_pending_due_run_keys_ignores_unrelated_jobs_and_claimed_runs(
) -> Result<(), Box<dyn std::error::Error>> {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let backend = ou_workers::PgQueueBackend::new(pool.clone());
    backend.ensure_schema().await?;

    let due_unclaimed = chrono::Utc::now() + chrono::Duration::seconds(30);
    let due_claimed = chrono::Utc::now() + chrono::Duration::seconds(31);
    let key_unclaimed = ou_workers::due_run_key("Job:UnclaimedCron", due_unclaimed);
    let key_claimed = ou_workers::due_run_key("Job:ClaimedCron", due_claimed);

    // Enqueue two scheduled runs + one unrelated delayed retry job on the same queue.
    assert!(
        backend
            .enqueue_due_run(QueueName::Worker, "Job:UnclaimedCron", due_unclaimed)
            .await?
    );
    assert!(
        backend
            .enqueue_due_run(QueueName::Worker, "Job:ClaimedCron", due_claimed)
            .await?
    );
    let mut unrelated = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": "Job:UnrelatedDelayedRetry", "data": {} }),
    );
    unrelated.delay = Duration::from_secs(600);
    assert!(backend.enqueue(&unrelated).await?.is_some());

    // Make the claimed cron due now and claim it as another replica ("replica-2").
    sqlx::query(
        r#"UPDATE "ou_jobs" SET "available_at" = NOW() - INTERVAL '5 seconds'
           WHERE "idempotency_key" = $1"#,
    )
    .bind(&key_claimed)
    .execute(&pool)
    .await?;
    let claimed = backend
        .claim_next(QueueName::Worker, "replica-2", Duration::from_secs(60))
        .await?
        .ok_or("expected replica-2 to claim due run")?;
    assert_eq!(
        claimed.idempotency_key.as_deref(),
        Some(key_claimed.as_str())
    );

    // Unrelated delayed retry keeps backlog_size > 0, which previously starved HA cron scheduling!
    assert!(
        backend.backlog_size(QueueName::Worker).await? >= 1,
        "unrelated delayed retry must keep backlog_size >= 1"
    );

    // Per-schedule pending_due_run_keys returns ONLY the genuinely queued due-run key.
    let pending = backend
        .pending_due_run_keys(
            QueueName::Worker,
            &[key_unclaimed.clone(), key_claimed.clone()],
        )
        .await?;
    assert!(
        pending.contains(&key_unclaimed),
        "still-queued due run must remain in pending set: {pending:?}"
    );
    assert!(
        !pending.contains(&key_claimed),
        "claimed due run must NOT appear in pending set even when unrelated jobs sit in queue: {pending:?}"
    );

    // Empty input returns empty set without error.
    assert!(backend
        .pending_due_run_keys(QueueName::Worker, &[])
        .await?
        .is_empty());

    Ok(())
}

#[tokio::test]
async fn r3_t6_01_ha_cron_scheduler_advances_despite_unrelated_delayed_backlog() -> TestResult {
    let backend = Arc::new(InMemoryQueueBackend::new());
    let queue: Arc<dyn WorkerQueueBackend> = backend.clone();

    // Seed an unrelated delayed retry job on QueueName::Worker so backlog_size(Worker) is permanently >= 1.
    let mut delayed_retry = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": "Job:SlowRetry", "data": {} }),
    );
    delayed_retry.delay = Duration::from_secs(3600);
    backend.enqueue(&delayed_retry).await?;
    assert_eq!(backend.backlog_size(QueueName::Worker).await?, 1);

    // Build Replica 1 with a 1-second schedule on QueueName::Worker.
    // Registering a blocking slow job on Replica 1 (concurrency=1) guarantees Replica 1's own
    // worker loop cannot claim the scheduled runs — only Replica 2 claims them, forcing
    // Replica 1's scheduler through the `awaiting_claim` -> `pending_due_run_keys` path!
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "Worker"),
        ("WORKER_CONCURRENCY", "1"),
    ]));
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        queue,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    ));
    let release_blocker = Arc::new(tokio::sync::Notify::new());
    let release_blocker_c = Arc::clone(&release_blocker);
    let blocker_started = Arc::new(tokio::sync::Notify::new());
    let blocker_started_c = Arc::clone(&blocker_started);
    runtime.dictionary().register_handler(
        "Job:PinWorkerSlot",
        Some(30_000),
        FnJobHandler::new("pin-slot", move |_| {
            let started = Arc::clone(&blocker_started_c);
            let release = Arc::clone(&release_blocker_c);
            async move {
                started.notify_one();
                release.notified().await;
                Ok(())
            }
        }),
    );
    runtime.dictionary().register_cron(
        "Job:HaHeartbeat",
        CronOptions {
            queue_name: Some(QueueName::Worker),
            ..CronOptions::new("* * * * * *")
        },
        FnJobHandler::new("ha-heartbeat", |_| async { Ok(()) }),
        false,
        &runtime.config().worker_queues,
        false,
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;

    // Occupy Replica 1's single worker slot so Replica 1 never claims `Job:HaHeartbeat` itself.
    let mut blocker = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({ "jobName": "Job:PinWorkerSlot", "data": {} }),
    );
    blocker.priority = 100;
    backend.enqueue(&blocker).await?;

    // Start Replica 1 driver.
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let run_handle = tokio::spawn({
        let rt = Arc::clone(&runtime);
        async move {
            rt.run(
                ou_workers::DriverSettings {
                    drain: Duration::from_millis(500),
                    claim_refresh_every: Duration::from_secs(60),
                    stalled_check_every: Some(Duration::from_secs(60)),
                    lock_duration: Some(Duration::from_secs(30)),
                    max_concurrent_jobs: Some(1),
                },
                async move {
                    let _ = stop_rx.await;
                },
            )
            .await
        }
    });

    // Wait until Replica 1 holds the blocker slot, then have Replica 2 claim the scheduled runs.
    tokio::time::timeout(Duration::from_secs(3), blocker_started.notified()).await?;

    let replica2_claimed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
    while tokio::time::Instant::now() < deadline {
        if let Some(job) = backend
            .claim_next(QueueName::Worker, "replica-2", Duration::from_secs(30))
            .await?
        {
            backend.ack(job.id, "replica-2").await?;
            let n = replica2_claimed.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if n >= 2 {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    release_blocker.notify_waiters();
    let _ = stop_tx.send(());
    let report = run_handle.await??;

    // Unrelated delayed job remained in queue the whole time (`backlog_size >= 1`).
    assert!(backend.backlog_size(QueueName::Worker).await? >= 1);
    let claimed_by_r2 = replica2_claimed.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        claimed_by_r2 >= 2 && report.runs_queued >= 2,
        "HA cron scheduler must keep advancing schedules when another replica claims them despite unrelated backlog (claimed_by_r2={claimed_by_r2}, runs_queued={})",
        report.runs_queued
    );
    Ok(())
}

/// A run that was asked for, as a saved budget asks for its check, is not lost because another run
/// of its job is under way. It goes back to its queue with all its attempts, leaves no record of
/// a skipped run, and runs once the other one is over. A run that comes again by itself, of the
/// schedule or of a dispatcher that looks every minute, is left out: the next one does its work.
#[tokio::test]
async fn a_run_that_was_asked_for_waits_for_the_one_under_way() -> TestResult {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queues = config.worker_queues.clone();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let leases = Arc::new(InMemoryCronLeaseStore::new());
    let history = Arc::new(InMemoryRunRecorder::new());
    let runtime = WorkerRuntime::new(
        config,
        Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
        Arc::clone(&leases) as Arc<dyn CronLeaseStore>,
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::clone(&history) as Arc<dyn ScheduledJobRunRecorder>,
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    let checked = Arc::new(Mutex::new(Vec::new()));
    for (job, dispatcher) in [
        ("Job:ChecksBudgets", None),
        ("Job:TellsOwners", Some("Job:Dispatches")),
    ] {
        let mut options = CronOptions::new("0 * * * *");
        options.queue_name = Some(QueueName::Worker);
        options.dispatched_by = dispatcher.map(str::to_owned);
        let checked = Arc::clone(&checked);
        let handler = FnJobHandler::new("checks", move |ctx: WorkerJobContext| {
            checked.lock().push(ctx.payload["data"]["budget"].clone());
            async { Ok(()) }
        });
        let _ = runtime
            .dictionary()
            .register_cron(job, options, handler, false, &queues, false);
        let is_held = leases
            .try_acquire(job, "the run under way", Duration::from_secs(600))
            .await?;
        assert!(is_held);
    }
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;

    let asked_for = |job: &str, budget: &str| {
        let mut job = EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({ "jobName": job, "isScheduledRun": false, "data": { "budget": budget } }),
        );
        job.max_attempts = 3;
        job
    };
    let mut budgets = Vec::new();
    for budget in ["the first", "the second"] {
        let job = asked_for("Job:ChecksBudgets", budget);
        budgets.push(queue.enqueue(&job).await?.ok_or("not queued")?);
    }
    for _ in &budgets {
        match runtime.process_next_job(QueueName::Worker).await? {
            Some(JobProcessOutcome::WaitsItsTurn { wait, .. }) => {
                assert_eq!(wait, Duration::from_secs(1));
            }
            other => return Err(format!("expected a run that waits, got {other:?}").into()),
        }
    }
    for id in &budgets {
        let job = queue.get_job(*id).ok_or("the job is gone")?;
        assert_eq!((job.status, job.attempts), (InMemoryJobStatus::Queued, 0));
    }
    assert!(history.records_for("Job:ChecksBudgets").is_empty());

    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Job:ChecksBudgets",
        ))
        .await?;
    queue
        .enqueue(&asked_for("Job:TellsOwners", "of no budget"))
        .await?;
    let mut left_out = Vec::new();
    while left_out.len() < 2 {
        match runtime.process_next_job(QueueName::Worker).await? {
            Some(JobProcessOutcome::Scheduled {
                job_name,
                outcome: ScheduledJobOutcome::Skipped,
                ..
            }) => left_out.push(job_name),
            // A second later the budgets ask again.
            Some(JobProcessOutcome::WaitsItsTurn { .. }) => {}
            other => return Err(format!("expected a run left out, got {other:?}").into()),
        }
    }
    left_out.sort();
    assert_eq!(left_out, ["Job:ChecksBudgets", "Job:TellsOwners"]);
    assert!(checked.lock().is_empty());

    leases.force_revoke("Job:ChecksBudgets");
    for id in &budgets {
        queue.make_due_now(*id);
    }
    for _ in &budgets {
        match runtime.process_next_job(QueueName::Worker).await? {
            Some(JobProcessOutcome::Scheduled {
                outcome: ScheduledJobOutcome::Success,
                ..
            }) => {}
            other => return Err(format!("expected a run, got {other:?}").into()),
        }
    }
    assert_eq!(*checked.lock(), [json!("the first"), json!("the second")]);
    Ok(())
}

/// The longer a run waits for its turn, the longer it leaves it until it asks again, up to half a
/// minute: a run behind a long one does not ask the database every second.
#[test]
fn a_run_asks_for_its_turn_less_often_the_longer_it_waits() {
    let now = Utc::now();
    let after = |seconds: i64| {
        let queued_at = now - chrono::Duration::seconds(seconds);
        turn_wait(Some(queued_at), now).as_secs()
    };
    let waits = [after(-60), after(0), after(40), after(3_600)];
    assert_eq!(waits, [1, 1, 10, 30]);
    assert_eq!(turn_wait(None, now), Duration::from_secs(1));
}
