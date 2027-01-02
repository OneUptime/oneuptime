//! The queues as the driver works them: jobs retried as Node retries them,
//! leases kept while jobs run, stalled jobs taken back, finished ones
//! trimmed, workers woken as jobs are queued, and errors said and lived with.

use crate::support::{
    backend_on, booted, config, drive, eventually, queue_db, quick, runtime_hearing_on,
    runtime_in_memory, runtime_on, schedule, Fallible, Probe, TestResult, WITHIN,
};
use chrono::{Duration as ChronoDuration, Utc};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::app_metrics::{prometheus_text, worker};
use ou_runtime::job_time;
use ou_testkit::{PreparedStatements, TransactionPooler};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::{
    CronOptions, FnJobHandler, HandlerError, WorkerJobContext, WorkerJobHandler,
};
use ou_workers::driver::STALLED_TOO_OFTEN;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::owner_dispatch::InMemoryOwnerProbeRunner;
use ou_workers::queues::{QueueName, QueueRetention};
use ou_workers::{
    DriverSettings, InMemoryQueueBackend, NamedJobRequest, PgQueueBackend, WorkerQueueBackend,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Queues `job_name` once on the Worker queue, tried at most `attempts` times.
async fn queue_job(
    pool: &PgPool,
    job_name: &str,
    attempts: i32,
) -> Result<i64, Box<dyn std::error::Error>> {
    let mut job = EnqueueJob::new("Worker", json!({"jobName": job_name, "data": {}}));
    job.max_attempts = attempts;
    Ok(backend_on(pool).enqueue(&job).await?.ok_or("queued")?)
}

/// The job's status and tries.
async fn job_row(pool: &PgPool, id: i64) -> Result<(String, i32), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "attempts" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("attempts")?))
}

/// How long the job waits for its next try, once it has had `tries`.
async fn retried_after(
    pool: &PgPool,
    id: i64,
    tries: i32,
) -> Result<i64, Box<dyn std::error::Error>> {
    eventually("be retried", Duration::from_secs(10), || async move {
        Ok(job_row(pool, id).await? == ("queued".to_string(), tries))
    })
    .await?;
    let wait: f64 = sqlx::query_scalar(
        r#"SELECT EXTRACT(EPOCH FROM ("available_at" - "updated_at"))::float8 FROM "ou_jobs" WHERE "id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((wait * 1000.0).round() as i64)
}

/// Makes the job due now, and says so.
async fn hurry(pool: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "id" = $1"#)
        .bind(id)
        .execute(pool)
        .await?;
    sqlx::query("SELECT pg_notify('ou_jobs_available', 'Worker')")
        .execute(pool)
        .await?;
    Ok(())
}

/// A job queued with three tries on a queue that sets none fails twice and
/// is tried again after 5 then 10 seconds (Node's exponential backoff from
/// 5 seconds), then fails for good, kept with its error.
#[tokio::test]
async fn a_job_is_retried_as_node_retries_it_then_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::failing(3);
    runtime
        .dictionary()
        .register_handler("Test:Flaky", Some(30_000), probe.handler());
    let id = queue_job(&pool, "Test:Flaky", 3).await?;
    let driving = drive(&runtime, quick());

    let first = retried_after(&pool, id, 1).await?;
    assert!((4_900..=5_100).contains(&first), "{first} ms");
    hurry(&pool, id).await?;
    let second = retried_after(&pool, id, 2).await?;
    assert!((9_900..=10_100).contains(&second), "{second} ms");
    hurry(&pool, id).await?;
    eventually("fail for good", Duration::from_secs(10), || async {
        Ok(job_row(&pool, id).await?.0 == "dead_letter")
    })
    .await?;
    let kept: String = sqlx::query_scalar(
        r#"SELECT "last_error" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, "job failed: flaky");
    assert_eq!(probe.runs(), 3);
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(report.jobs_taken, 3);
    Ok(())
}

/// Jobs that nobody can read are failed ones as soon as their worker comes to them, and the job
/// behind them does not wait: each cost the whole queue the time its worker rests when
/// PostgreSQL fails.
#[tokio::test]
async fn jobs_that_cannot_be_read_hold_up_no_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    runtime.also_work_raw_queue("raw-with-unreadable", QueueName::Worker, "Test:Next");
    let next = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Next", Some(30_000), next.handler());
    for queue in ["Worker", "raw-with-unreadable"] {
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload")
               SELECT $1, jsonb_build_object('jobName', 'Test:Next', 'number', 1e400)
               FROM generate_series(1, 200)"#,
        )
        .bind(queue)
        .execute(&pool)
        .await?;
        let job = EnqueueJob::new(queue, json!({ "jobName": "Test:Next", "data": {} }));
        backend_on(&pool).enqueue(&job).await?.ok_or("queued")?;
    }

    // A worker gives up twenty at a time: the rests after them would take 50 seconds.
    let driving = drive(&runtime, quick());
    eventually("run both good jobs", Duration::from_secs(40), || async {
        Ok(next.runs() == 2)
    })
    .await?;
    // Of the failed ones a queue keeps the newest hundred.
    let (still_to_do, failed): (i64, i64) = sqlx::query_as(
        r#"SELECT (SELECT COUNT(*) FROM "ou_jobs"
                   WHERE "payload"->'number' IS NOT NULL AND "status" <> 'dead_letter'),
                  (SELECT COUNT(*) FROM "ou_job_dead_letters")"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(still_to_do, 0);
    assert!(failed >= 200, "{failed}");
    driving.stop(WITHIN).await?;
    Ok(())
}

/// A panic in a job is that job's failure: it is tried again as any failed job is and then
/// kept with what the panic said, and the one worker of its queue takes the next job
/// meanwhile (#16911).
#[tokio::test]
async fn a_job_that_panics_fails_and_its_worker_takes_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[("WORKER_CONCURRENCY", "1")]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let panicking = FnJobHandler::new("panicking", |_: WorkerJobContext| async {
        tokio::task::yield_now().await;
        std::panic::resume_unwind(Box::new("no such column"))
    });
    runtime
        .dictionary()
        .register_handler("Test:Panicking", Some(30_000), panicking);
    let next = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Next", Some(30_000), next.handler());
    let id = queue_job(&pool, "Test:Panicking", 2).await?;
    queue_job(&pool, "Test:Next", 1).await?;
    let driving = drive(&runtime, quick());

    let wait = retried_after(&pool, id, 1).await?;
    assert!((4_900..=5_100).contains(&wait), "{wait} ms");
    eventually("run the next job", WITHIN, || async {
        Ok(next.runs() == 1)
    })
    .await?;
    hurry(&pool, id).await?;
    eventually("fail for good", WITHIN, || async {
        Ok(job_row(&pool, id).await?.0 == "dead_letter")
    })
    .await?;
    let kept: String = sqlx::query_scalar(
        r#"SELECT "last_error" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        kept,
        "job failed: Test:Panicking ended on an error in OneUptime's code: no such column"
    );
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.jobs_taken, 3);
    Ok(())
}

/// What a webhook's request failed for, its password in its words.
#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection refused (password=hunter2)")
    }
}

impl std::error::Error for Refused {}

/// A request that was not sent, caused by [`Refused`].
#[derive(Debug)]
struct Unsent(Refused);

impl std::fmt::Display for Unsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("error sending request")
    }
}

impl std::error::Error for Unsent {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A job that fails keeps what Node's queue kept of it: each attempt's
/// error with the error that caused it, and the lines the worker wrote of
/// each attempt, kept on the job while it is retried; then, in its dead
/// letter, those with the options it ran with, the worker that ran it and
/// when it was queued and last started - and the password its error said
/// in none of them.
#[tokio::test]
async fn a_failed_job_keeps_its_causes_its_log_and_its_options() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let unsent: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:Unsent", |_| {
        std::future::ready(Err(HandlerError::caused_by(&Unsent(Refused))))
    });
    runtime
        .dictionary()
        .register_handler("Test:Unsent", Some(30_000), unsent);
    let id = queue_job(&pool, "Test:Unsent", 2).await?;

    runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("the first attempt")?;
    let (stack, logs): (Option<Value>, Option<Value>) =
        sqlx::query_as(r#"SELECT "stack_trace", "logs" FROM "ou_jobs" WHERE "id" = $1"#)
            .bind(id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stack.as_ref().and_then(Value::as_array).map(Vec::len),
        Some(1)
    );
    assert_eq!(
        logs.as_ref().and_then(Value::as_array).map(Vec::len),
        Some(2)
    );
    hurry(&pool, id).await?;
    runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("the second attempt")?;

    let letter = PgJobQueue::new(pool.clone())
        .latest_dead_letters("Worker", 1)
        .await?
        .into_iter()
        .next()
        .ok_or("a dead letter")?;
    assert_eq!(letter.original_job_id, id);
    assert_eq!(
        letter.last_error.as_deref(),
        Some("job failed: error sending request")
    );
    assert_eq!(letter.stack_trace.len(), 2);
    for (attempt, stack) in letter.stack_trace.iter().enumerate() {
        assert!(
            stack.starts_with(&format!(
                "Attempt {}: job failed: error sending request\nCaused by: connection refused (password=",
                attempt + 1
            )),
            "{stack}"
        );
        assert!(!stack.contains("hunter2"), "{stack}");
    }
    assert_eq!(letter.logs.len(), 4, "{:?}", letter.logs);
    assert!(letter.logs[0].contains("] Started \"Test:Unsent\" (timeout: 30s"));
    assert!(letter.logs[1].ends_with("] Failed with error: error sending request"));
    assert!(letter.logs.iter().all(|line| !line.contains("hunter2")));
    assert_eq!(letter.processed_by.as_deref(), Some("worker-a"));
    assert!(letter.created_at.is_some() && letter.processed_at.is_some());
    let options = letter.options.ok_or("options")?;
    assert_eq!(options["attempts"], 2);
    assert_eq!(options["timeout"], 30_000);
    assert_eq!(
        options["backoff"],
        json!({ "type": "exponential", "delay": 5000 })
    );
    Ok(())
}

/// A handler that turns an error into a failure through `support::failed` keeps its
/// nested causes in the dead letter's stack trace, and scrubs secrets from both the
/// outermost `last_error` and every `Caused by:` line.
#[tokio::test]
async fn a_job_failed_through_support_keeps_causes_and_scrubs_outer_and_inner_secrets() -> TestResult
{
    #[derive(Debug)]
    struct SecretRefused;
    impl std::fmt::Display for SecretRefused {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("connection refused (token=tok_inner_secret_0123456789)")
        }
    }
    impl std::error::Error for SecretRefused {}

    #[derive(Debug)]
    struct SecretRequest(SecretRefused);
    impl std::fmt::Display for SecretRequest {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("error sending request for url (https://u:outerpass99@hooks.example.com)")
        }
    }
    impl std::error::Error for SecretRequest {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(&self.0)
        }
    }

    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-causes", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:SupportFailed", |_| {
        std::future::ready(Err(ou_workers::executors::support::failed(SecretRequest(
            SecretRefused,
        ))))
    });
    runtime
        .dictionary()
        .register_handler("Test:SupportFailed", Some(30_000), handler);
    let id = queue_job(&pool, "Test:SupportFailed", 1).await?;
    runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("single attempt")?;

    let letter = PgJobQueue::new(pool.clone())
        .latest_dead_letters("Worker", 1)
        .await?
        .into_iter()
        .next()
        .ok_or("a dead letter")?;
    assert_eq!(letter.original_job_id, id);
    let last_error = letter.last_error.as_deref().unwrap_or_default();
    assert!(
        last_error.contains("error sending request for url"),
        "{last_error}"
    );
    assert!(!last_error.contains("outerpass99"), "{last_error}");
    assert_eq!(letter.stack_trace.len(), 1);
    let stack = &letter.stack_trace[0];
    assert!(
        stack.contains("Caused by: connection refused"),
        "expected nested cause in dead-letter stack trace, got: {stack}"
    );
    assert!(!stack.contains("outerpass99"), "{stack}");
    assert!(!stack.contains("tok_inner_secret_0123456789"), "{stack}");
    Ok(())
}

/// What each run of a job was told: its attempt, of how many, and whether
/// it is the last.
type Attempts = Arc<Mutex<Vec<(i32, i32, bool)>>>;

/// A handler that notes what it is told and fails until its last attempt.
fn noting(name: &str, seen: &Attempts) -> Arc<dyn WorkerJobHandler> {
    let seen = Arc::clone(seen);
    FnJobHandler::new(name, move |ctx: WorkerJobContext| {
        seen.lock()
            .push((ctx.attempt, ctx.max_attempts, ctx.is_last_attempt()));
        std::future::ready(if ctx.is_last_attempt() {
            Ok(())
        } else {
            Err(HandlerError::Failed("not yet".to_string()))
        })
    })
}

/// A run is told its attempt and how many the job has (Node's
/// `attemptsMade` and `opts.attempts`): a job queued with three attempts
/// fails twice and hears on its third that it is its last; a scheduled run
/// has one, its last.
#[tokio::test]
async fn a_run_knows_its_attempt_and_how_many_it_has() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    let seen: Attempts = Arc::default();
    runtime
        .dictionary()
        .register_handler("Test:Retried", Some(30_000), noting("retried", &seen));
    let mut options = CronOptions::new("* * * * *");
    options.queue_name = Some(QueueName::Worker);
    let _ = runtime.dictionary().register_cron(
        "Test:Scheduled",
        options,
        noting("scheduled", &seen),
        false,
        &runtime.config().worker_queues,
        false,
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;

    let id = queue_job(&pool, "Test:Retried", 3).await?;
    for attempt in 1..=3 {
        // A failed attempt waits Node's backoff before the next: not here.
        if attempt > 1 {
            hurry(&pool, id).await?;
        }
        runtime
            .process_next_job(QueueName::Worker)
            .await?
            .ok_or("an attempt")?;
    }
    assert_eq!(
        *seen.lock(),
        vec![(1, 3, false), (2, 3, false), (3, 3, true)]
    );
    assert_eq!(job_row(&pool, id).await?, ("completed".to_string(), 3));

    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Test:Scheduled",
        ))
        .await?;
    runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("the run")?;
    assert_eq!(seen.lock().last(), Some(&(1, 1, true)));
    Ok(())
}

/// A job running longer than its lease keeps it, renewed every half of it:
/// the stalled-job check leaves it be, and it runs once.
#[tokio::test]
async fn a_running_job_keeps_its_lease() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Long", Some(30_000), probe.handler());
    let id = queue_job(&pool, "Test:Long", 1).await?;
    let settings = DriverSettings {
        lock_duration: Some(Duration::from_secs(2)),
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("start", Duration::from_secs(10), || async {
        Ok(probe.runs() == 1)
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(3_000)).await;
    let leased: bool = sqlx::query_scalar(
        r#"SELECT "lease_expires_at" > NOW() AND "payload" ? 'stalledCounter' = FALSE
           FROM "ou_jobs" WHERE "id" = $1"#,
    )
    .bind(id)
    .fetch_one(&pool)
    .await?;
    assert!(leased, "the lease was renewed and the job never stalled");
    probe.let_go();
    eventually("finish", Duration::from_secs(10), || async {
        Ok(job_row(&pool, id).await?.0 == "completed")
    })
    .await?;
    assert_eq!(probe.runs(), 1);
    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

/// Puts a job on the Worker queue as a worker that died while running it
/// left it: running, its lease lapsed.
async fn left_running(pool: &PgPool, payload: serde_json::Value) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "max_attempts", "locked_by", "lease_expires_at")
           VALUES ('Worker', $1, 'running', 1, 1, 'worker-that-died', NOW() - INTERVAL '1 second')
           RETURNING "id""#,
    )
    .bind(payload)
    .fetch_one(pool)
    .await
}

/// A job whose worker died goes back to its queue, its try given back, and
/// runs; one that stalled before fails, past the queue's one stall.
#[tokio::test]
async fn a_stalled_job_goes_back_and_one_that_stalls_too_often_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Orphan", Some(30_000), probe.handler());
    let orphan = left_running(&pool, json!({"jobName": "Test:Orphan"})).await?;
    let stalled_before = left_running(
        &pool,
        json!({"jobName": "Test:Orphan", "stalledCounter": 1}),
    )
    .await?;
    let not_an_object = left_running(&pool, json!(["Test:Orphan"])).await?;

    let driving = drive(&runtime, quick());
    eventually("run the orphan", Duration::from_secs(10), || async {
        Ok(job_row(&pool, orphan).await?.0 == "completed")
    })
    .await?;
    driving.stop(Duration::from_secs(10)).await?;

    assert_eq!(probe.runs(), 1);
    assert_eq!(probe.payloads()[0]["stalledCounter"], 1);
    assert_eq!(job_row(&pool, orphan).await?, ("completed".to_string(), 1));
    // Counted as Node's queue worker counted them: a stalled job of its queue that went back,
    // and its run once it did.
    let of_the_queue = [
        ("messaging.system", "bullmq"),
        ("messaging.destination.name", "Worker"),
    ];
    assert!(worker::JOB_STALLED_COUNT.sum_of(&of_the_queue) >= 1.0);
    assert_eq!(
        worker::JOB_COUNT.sum_of(&[
            ("messaging.system", "bullmq"),
            ("messaging.destination.name", "Worker"),
            ("messaging.operation.name", "Test:Orphan"),
            ("outcome", "success"),
        ]),
        1.0
    );
    assert_eq!(job_row(&pool, stalled_before).await?.0, "dead_letter");
    let why: String = sqlx::query_scalar(
        r#"SELECT "last_error" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(stalled_before)
    .fetch_one(&pool)
    .await?;
    assert_eq!(why, STALLED_TOO_OFTEN);
    // Its dead letter names the worker that died running it.
    let who: Option<String> = sqlx::query_scalar(
        r#"SELECT "processed_by" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(stalled_before)
    .fetch_one(&pool)
    .await?;
    assert_eq!(who.as_deref(), Some("worker-that-died"));
    // A payload that is no object counts no stalls, and goes back each time.
    assert_ne!(job_row(&pool, not_an_object).await?.0, "dead_letter");
    Ok(())
}

/// The stalled-job check in memory, as on PostgreSQL.
#[tokio::test]
async fn a_stalled_job_goes_back_in_memory_too() -> TestResult {
    let backend = InMemoryQueueBackend::new();
    backend
        .enqueue(&EnqueueJob::new(
            "Worker",
            json!({"jobName": "Test:Orphan"}),
        ))
        .await?;
    let lapse = Duration::from_millis(1);
    let first = backend
        .claim_next(QueueName::Worker, "worker-that-died", lapse)
        .await?
        .ok_or("queued")?;
    assert!(
        !backend
            .renew_lease(first.id, "another-worker", lapse)
            .await?
    );
    assert!(
        backend
            .renew_lease(first.id, "worker-that-died", lapse)
            .await?
    );
    tokio::time::sleep(Duration::from_millis(10)).await;
    let stalled = backend.reclaim_stalled(QueueName::Worker, 1).await?;
    assert_eq!(stalled.len(), 1);
    assert!(!stalled[0].failed);
    assert_eq!(stalled[0].job_name, "Test:Orphan");
    assert_eq!(backend.get_job(first.id).map(|job| job.attempts), Some(0));

    backend
        .claim_next(QueueName::Worker, "worker-that-died", lapse)
        .await?
        .ok_or("back in the queue")?;
    tokio::time::sleep(Duration::from_millis(10)).await;
    let failed = backend.reclaim_stalled(QueueName::Worker, 1).await?;
    assert!(failed[0].failed);
    assert_eq!(
        backend.get_job(first.id).and_then(|job| job.last_error),
        Some(STALLED_TOO_OFTEN.to_string())
    );
    assert!(backend
        .reclaim_stalled(QueueName::Worker, 1)
        .await?
        .is_empty());
    Ok(())
}

/// A job whose row went away while it ran says so: its lease can no longer
/// be renewed, and its end cannot be written.
#[tokio::test]
async fn a_job_whose_row_went_away_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::held(1);
    runtime
        .dictionary()
        .register_handler("Test:Gone", Some(30_000), probe.handler());
    // The job's lease is short, so that its renewals soon find its row gone;
    // on a loaded machine one can come late and the lease lapse. The
    // stalled-job check would then take the job back and run it again, so
    // the job is queued only once the driver's first check is done (it
    // trims the one finished job more than the queue keeps), and the next
    // check is an hour away.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status")
           SELECT 'Worker', '{}'::jsonb, 'completed' FROM generate_series(1, 501)"#,
    )
    .execute(&pool)
    .await?;
    let settings = DriverSettings {
        lock_duration: Some(Duration::from_millis(200)),
        stalled_check_every: Some(Duration::from_secs(3600)),
        ..quick()
    };
    let driving = drive(&runtime, settings);
    eventually("the first check done", WITHIN, || async {
        let finished = r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "status" = 'completed'"#;
        Ok(count(&pool, finished).await? == 500)
    })
    .await?;
    let id = queue_job(&pool, "Test:Gone", 2).await?;
    eventually("start", WITHIN, || async { Ok(probe.runs() == 1) }).await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    probe.let_go();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.jobs_taken, 1);
    assert!(report.unfinished.is_empty());
    Ok(())
}

/// Puts a finished job on `queue`, finished `minutes_ago`.
async fn finished(
    pool: &PgPool,
    queue: &str,
    status: &str,
    minutes_ago: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "updated_at")
           VALUES ($1, '{}'::jsonb, $2, NOW() - make_interval(mins => $3))"#,
    )
    .bind(queue)
    .bind(status)
    .bind(minutes_ago)
    .execute(pool)
    .await?;
    if status == "dead_letter" {
        sqlx::query(
            r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
               VALUES (0, $1, '{}'::jsonb, 1, 'failed', NOW() - make_interval(mins => $2))"#,
        )
        .bind(queue)
        .bind(minutes_ago)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn count(pool: &PgPool, sql: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .fetch_one(pool)
        .await
}

/// Finished jobs past what the queue keeps go, by count and by age, and
/// its dead letters with them; nothing else does.
#[tokio::test]
async fn finished_jobs_past_what_the_queue_keeps_are_removed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    for minutes_ago in 0..5 {
        finished(&pool, "Worker", "completed", minutes_ago).await?;
        finished(&pool, "WorkerCritical", "completed", minutes_ago).await?;
    }
    for minutes_ago in 0..4 {
        finished(&pool, "Worker", "dead_letter", minutes_ago).await?;
    }
    queue_job(&pool, "Test:Waiting", 1).await?;
    let keep = QueueRetention {
        keep_completed_count: 3,
        keep_completed_age_secs: Some(90),
        keep_failed_count: 2,
        keep_failed_age_secs: None,
        keeps_failed_jobs_on_startup: false,
    };
    let removed = backend_on(&pool)
        .trim_finished(QueueName::Worker, &keep)
        .await?;
    assert_eq!(removed, 3 + 2 + 2);
    let left = |sql| count(&pool, sql);
    assert_eq!(
        left(
            r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = 'Worker' AND "status" = 'completed'"#
        )
        .await?,
        2
    );
    assert_eq!(
        left(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = 'Worker' AND "status" = 'dead_letter'"#).await?,
        2
    );
    assert_eq!(
        left(r#"SELECT COUNT(*) FROM "ou_job_dead_letters" WHERE "queue" = 'Worker'"#).await?,
        2
    );
    assert_eq!(
        left(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "status" = 'queued'"#).await?,
        1
    );
    assert_eq!(
        left(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = 'WorkerCritical'"#).await?,
        5
    );
    Ok(())
}

/// In memory, finished jobs are trimmed by count.
#[tokio::test]
async fn finished_jobs_are_trimmed_in_memory_too() -> TestResult {
    let backend = InMemoryQueueBackend::new();
    for _ in 0..3 {
        backend
            .enqueue(&EnqueueJob::new("Worker", json!({"jobName": "Test:Done"})))
            .await?;
        let job = backend
            .claim_next(QueueName::Worker, "worker-a", Duration::from_secs(60))
            .await?
            .ok_or("queued")?;
        backend.ack(job.id, "worker-a").await?;
    }
    let keep = QueueRetention {
        keep_completed_count: 1,
        keep_completed_age_secs: None,
        keep_failed_count: 1,
        keep_failed_age_secs: None,
        keeps_failed_jobs_on_startup: false,
    };
    assert_eq!(backend.trim_finished(QueueName::Worker, &keep).await?, 2);
    assert_eq!(backend.trim_finished(QueueName::Worker, &keep).await?, 0);
    Ok(())
}

/// In memory too, whoever listens hears of a job as it is queued, and one who left is forgotten.
#[tokio::test]
async fn a_job_queued_in_memory_is_heard_of_at_once() -> TestResult {
    let backend = InMemoryQueueBackend::new();
    drop(backend.job_wakeups().await);
    let mut wakeups = backend.job_wakeups().await.ok_or("nobody would hear")?;
    for queue in ["Worker", "Telemetry"] {
        let job = EnqueueJob::new(queue, json!({"jobName": "Test:Heard"}));
        backend.enqueue(&job).await?;
        let heard = tokio::time::timeout(Duration::from_secs(5), wakeups.recv()).await?;
        assert_eq!(heard.as_deref(), Some(queue));
    }
    Ok(())
}

/// A job queued while the queue's worker waits is taken at once, well
/// before the worker would have looked again (5 seconds on Worker).
#[tokio::test]
async fn queue_workers_hear_of_jobs_as_they_are_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Heard", Some(30_000), probe.handler());
    let driving = drive(&runtime, quick());
    tokio::time::sleep(Duration::from_millis(300)).await;
    backend_on(&pool)
        .enqueue(&EnqueueJob::new(
            "Telemetry",
            json!({"jobName": "Test:Elsewhere"}),
        ))
        .await?;
    queue_job(&pool, "Test:Heard", 1).await?;
    eventually("run at once", Duration::from_millis(1_500), || async {
        Ok(probe.runs() == 1)
    })
    .await?;
    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

/// So is one behind a pooler that hands out its connections by transaction, where the server
/// hears of new jobs on a connection of its own (#17260).
#[tokio::test]
async fn behind_a_pooler_queue_workers_hear_of_jobs_as_they_are_queued() -> TestResult {
    let (db, direct) = ou_testkit::or_skip!(queue_db().await?);
    let pooler = TransactionPooler::start(db.url(), PreparedStatements::Kept).await?;
    let pool = PgPoolOptions::new()
        .max_connections(8)
        .connect(pooler.url())
        .await?;
    let runtime = Arc::new(runtime_hearing_on(
        &pool,
        Some(direct),
        config("worker-a", &[]),
    ));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler("Test:Heard", Some(30_000), probe.handler());
    let driving = drive(&runtime, quick());
    tokio::time::sleep(Duration::from_millis(300)).await;
    for queued in 1..=3 {
        queue_job(&pool, "Test:Heard", 1).await?;
        eventually("run at once", Duration::from_millis(1_500), || async {
            Ok(probe.runs() == queued)
        })
        .await?;
    }
    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

/// The listener that hears of queued jobs says so when it loses its
/// database, and stops when no one listens to it any more.
#[tokio::test]
async fn the_listener_says_when_it_loses_its_database() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let backend = PgQueueBackend::new(pool.clone());
    let heard = backend.job_wakeups().await.ok_or("PostgreSQL listens")?;
    drop(pool.close());
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    drop(heard);
    Ok(())
}

/// Without its database the driver says what failed and carries on: it
/// takes no job and queues no run, and still stops when told.
#[tokio::test]
async fn the_driver_carries_on_without_its_database() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    schedule(&runtime, "Test:EverySecond", "* * * * * *", Probe::new());
    pool.close().await;
    let driving = drive(&runtime, quick());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(runtime.refresh_schedule_claims().await, 0);
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(report.jobs_taken, 0);
    assert_eq!(report.runs_queued, 0);
    Ok(())
}

/// A queue runs no more jobs at once than its concurrency
/// (`WORKER_CONCURRENCY`): the next waits for one to end, and a worker
/// told to stop while full still waits for its jobs.
#[tokio::test]
async fn a_queue_runs_no_more_jobs_at_once_than_its_concurrency() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config("worker-a", &[("WORKER_CONCURRENCY", "1")]),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let first = Probe::held(0);
    let second = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:First", Some(30_000), first.handler());
    runtime
        .dictionary()
        .register_handler("Test:Second", Some(30_000), second.handler());
    for job_name in ["Test:First", "Test:Second"] {
        queue
            .enqueue(&EnqueueJob::new("Worker", json!({"jobName": job_name})))
            .await?;
    }
    let driving = drive(&runtime, quick());
    eventually("start the first", Duration::from_secs(5), || async {
        Ok(first.runs() == 1)
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(second.runs(), 0, "the second waits for the first");

    first.let_go();
    eventually("start the second", Duration::from_secs(5), || async {
        Ok(second.runs() == 1)
    })
    .await?;
    let letting_go = Arc::clone(&second);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        letting_go.let_go();
    });
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(report.jobs_taken, 2);
    assert!(report.unfinished.is_empty());
    Ok(())
}

/// The monitors of all projects are judged on one queue, and those of one project can take as long
/// as they like. They get three quarters of its slots; the rest judges those of the others, also
/// when theirs were due later.
#[tokio::test]
async fn slow_monitors_of_a_project_leave_slots_to_those_of_others() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config(
            "worker-a",
            &[("TELEMETRY_MONITOR_EVALUATION_CONCURRENCY", "8")],
        ),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    runtime.also_work(QueueName::TelemetryMonitorEvaluation);
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let slow = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Judge", Some(30_000), slow.handler());
    let judge = async |project: &str, times: usize| {
        for _ in 0..times {
            let payload = json!({ "jobName": "Test:Judge", "data": { "projectId": project } });
            let job = EnqueueJob::new("TelemetryMonitorEvaluation", payload);
            queue.enqueue(&job).await?;
        }
        Ok::<_, ou_workers::WorkerError>(())
    };
    let judged_of = |project: &str| {
        let payloads = slow.payloads();
        let of_project = |payload: &&Value| payload["data"]["projectId"] == project;
        payloads.iter().filter(of_project).count()
    };
    judge("slow", 20).await?;
    let driving = drive(&runtime, quick());
    eventually("judge the slow ones", WITHIN, || async {
        Ok(judged_of("slow") >= 6)
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(judged_of("slow"), 6, "two of the eight slots are left");

    for project in ["second", "third"] {
        judge(project, 1).await?;
        eventually("judge the one of another project", WITHIN, || async {
            Ok(judged_of(project) == 1)
        })
        .await?;
    }
    assert_eq!(judged_of("slow"), 6);

    // Each is judged in the end.
    slow.let_go();
    eventually("judge all of them", WITHIN, || async {
        Ok(judged_of("slow") == 20)
    })
    .await?;
    driving.stop(WITHIN).await?;
    Ok(())
}

/// One person may have several projects, and slow monitors in each. None of them has more than its
/// share, but together they would have all the slots: the project that runs the fewest goes first,
/// and the last slot is for one that runs none.
#[tokio::test]
async fn slow_monitors_of_several_projects_do_not_hold_up_those_of_another() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let slots = [("TELEMETRY_MONITOR_EVALUATION_CONCURRENCY", "8")];
    let in_memory = Arc::new(InMemoryQueueBackend::new());
    let runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let on_memory = runtime_in_memory(config("worker-a", &slots), Arc::clone(&in_memory), runner);
    let on_postgres = runtime_on(&pool, config("worker-a", &slots));
    let queues: [(_, Arc<dyn WorkerQueueBackend>); 2] =
        [(on_memory, in_memory), (on_postgres, backend_on(&pool))];
    for (runtime, queue) in queues {
        runtime.also_work(QueueName::TelemetryMonitorEvaluation);
        booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
        let checks = Probe::held(0);
        runtime
            .dictionary()
            .register_handler("Test:Judge", Some(30_000), checks.handler());
        let job = |project: &str| {
            let payload = json!({ "jobName": "Test:Judge", "data": { "projectId": project } });
            EnqueueJob::new("TelemetryMonitorEvaluation", payload)
        };
        let begun = || -> Vec<String> {
            let payloads = checks.payloads();
            let projects = payloads.iter().map(|job| &job["data"]["projectId"]);
            projects.map(|project| project.to_string()).collect()
        };
        for number in 0..20 {
            queue.enqueue(&job(&format!("slow-{}", number / 5))).await?;
        }
        let driving = drive(&runtime, quick());
        eventually("judge the slow ones", WITHIN, || async {
            Ok(begun().len() >= 7)
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(1_500)).await;
        let slow = begun();
        assert_eq!(slow.len(), 7, "{slow:?}");
        let first: BTreeSet<&String> = slow.iter().take(4).collect();
        assert_eq!(first.len(), 4, "one of each project goes first: {slow:?}");

        queue.enqueue(&job("other")).await?;
        eventually("judge the one of another project", WITHIN, || async {
            Ok(begun().len() == 8)
        })
        .await?;
        assert_eq!(begun()[7], "\"other\"");

        checks.let_go();
        eventually("judge all of them", WITHIN, || async {
            Ok(begun().len() == 21)
        })
        .await?;
        driving.stop(WITHIN).await?;
    }
    Ok(())
}

#[test]
fn a_quarter_of_the_slots_for_telemetry_monitors_is_kept_for_other_projects() {
    let judging = QueueName::TelemetryMonitorEvaluation;
    assert_eq!(judging.kept_for_others(25), 6);
    assert_eq!(judging.max_per_project_for(25), Some(6));
    // So few are for whoever comes first.
    assert_eq!(judging.kept_for_others(3), 0);
    assert_eq!(QueueName::RecordCreatedFollowUp.kept_for_others(20), 20);
    assert_eq!(QueueName::Worker.kept_for_others(20), 0);
}

/// `queue.size` as `/metrics` serves it, for `queue` in `state`.
fn queue_size_line(queue: &str, state: &str, count: u64) -> String {
    format!(
        "queue_size{{messaging_destination_name=\"{queue}\",messaging_system=\"bullmq\",state=\"{state}\"}} {count}\n"
    )
}

/// A job row of `queue` in `status`, due `due_in_secs` from now, keyed `key`.
async fn job_in(
    pool: &PgPool,
    queue: &str,
    status: &str,
    due_in_secs: i64,
    key: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, '{"jobName":"Test:Sized"}'::jsonb, $2, $3, NOW() + make_interval(secs => $4))"#,
    )
    .bind(queue)
    .bind(status)
    .bind(key)
    .bind(due_in_secs as f64)
    .execute(pool)
    .await?;
    Ok(())
}

/// Each queue's jobs are counted by state in `queue.size`, as Node's `readQueueStats` counted
/// a BullMQ queue's: ready ones waiting, a running one active, one waiting for its time
/// delayed, a scheduled job's next run scheduled until it falls due, one that failed for good
/// failed, and a finished one not at all. A partition drained for a queue counts as that
/// queue, and a queue with no job is reported at zero.
#[tokio::test]
async fn each_queue_is_counted_by_state_in_queue_size() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    runtime.also_work_raw_queue(
        "probe-monitor-test",
        QueueName::MonitorIngest,
        "probe-monitor-test",
    );
    job_in(&pool, "Worker", "queued", -1, None).await?;
    job_in(&pool, "Worker", "queued", -1, Some("repeat:Test:Sized:1")).await?;
    job_in(&pool, "Worker", "queued", 3600, None).await?;
    job_in(&pool, "Worker", "queued", 3600, Some("repeat:Test:Sized:2")).await?;
    job_in(&pool, "Worker", "running", -60, None).await?;
    job_in(&pool, "Worker", "dead_letter", -60, None).await?;
    job_in(&pool, "Worker", "completed", -60, None).await?;
    job_in(&pool, "MonitorIngest", "queued", -1, None).await?;
    job_in(&pool, "probe-monitor-test", "queued", -1, None).await?;
    job_in(&pool, "probe-monitor-test", "running", -1, None).await?;
    job_in(&pool, "a-partition-no-queue-drains", "queued", -1, None).await?;

    let read = PgQueueBackend::new(pool.clone()).queue_sizes().await?;
    assert_eq!(
        read.get("Worker").map(|sizes| sizes.by_state()),
        Some([
            ("waiting", 2),
            ("active", 1),
            ("delayed", 1),
            ("scheduled", 1),
            ("failed", 1)
        ])
    );

    runtime.read_queue_sizes().await;
    let text = prometheus_text();
    for (state, count) in [
        ("waiting", 2),
        ("active", 1),
        ("delayed", 1),
        ("scheduled", 1),
        ("failed", 1),
    ] {
        assert!(
            text.contains(&queue_size_line("Worker", state, count)),
            "{text}"
        );
    }
    assert!(
        text.contains(&queue_size_line("MonitorIngest", "waiting", 2)),
        "{text}"
    );
    assert!(
        text.contains(&queue_size_line("MonitorIngest", "active", 1)),
        "{text}"
    );
    assert!(
        text.contains(&queue_size_line("Telemetry", "waiting", 0)),
        "{text}"
    );
    assert!(!text.contains("probe-monitor-test"), "{text}");
    assert!(!text.contains("a-partition-no-queue-drains"), "{text}");
    Ok(())
}

/// The driver reads the queues' sizes as it starts, in memory as on PostgreSQL, and a read
/// that fails reports no queue's size rather than its last one.
#[tokio::test]
async fn the_driver_reports_the_queues_sizes_and_nothing_when_it_cannot_read_them() -> TestResult {
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = runtime_in_memory(
        config("worker-a", &[]),
        Arc::clone(&queue),
        Arc::new(InMemoryOwnerProbeRunner::new()),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    // The Runbook queue, which no worker here takes: what is in it stays as it is.
    assert!(!runtime.driven_queues().contains(&QueueName::Runbook));
    let mut delayed = EnqueueJob::new("Runbook", json!({"jobName": "Test:Sized"}));
    delayed.delay = Duration::from_secs(3600);
    queue.enqueue(&delayed).await?;
    for _ in 0..2 {
        queue
            .enqueue(&EnqueueJob::new(
                "Runbook",
                json!({"jobName": "Test:Sized"}),
            ))
            .await?;
    }
    queue
        .claim_next(QueueName::Runbook, "worker-b", Duration::from_secs(60))
        .await?
        .ok_or("a job to claim")?;
    let due = Utc::now() + ChronoDuration::hours(1);
    assert!(
        queue
            .enqueue_due_run(QueueName::Runbook, "Test:Scheduled", due)
            .await?
    );
    queue.seed_dead_letter(
        QueueName::Runbook,
        json!({"jobName": "Test:Sized"}),
        "failed",
    );

    let driving = drive(&runtime, quick());
    eventually(
        "report the Runbook queue",
        Duration::from_secs(10),
        || async { Ok(prometheus_text().contains(&queue_size_line("Runbook", "waiting", 1))) },
    )
    .await?;
    let text = prometheus_text();
    for (state, count) in [
        ("active", 1),
        ("delayed", 1),
        ("scheduled", 1),
        ("failed", 1),
    ] {
        assert!(
            text.contains(&queue_size_line("Runbook", state, count)),
            "{text}"
        );
    }
    driving.stop(Duration::from_secs(10)).await?;

    queue.set_fail_backlog_reads(true);
    runtime.read_queue_sizes().await;
    assert!(
        !prometheus_text().contains("queue_size{"),
        "a read that failed reports nothing"
    );
    Ok(())
}

/// Raw queues worked via `also_work_raw_queue` (such as the 18 probe ingest queues)
/// automatically reclaim stalled jobs whose leases expired AND trim old completed
/// rows on the driver's housekeeping loop (#16141).
#[tokio::test]
async fn raw_queue_reclaims_stalled_jobs_and_trims_finished_rows() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(
        &pool,
        config("worker-raw", &[("WORKER_QUEUES", "MonitorIngest")]),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;

    let raw_queue = "probe-host-collection";
    let handler_name = "Test:RawHostCollection";
    let probe = Probe::new();
    runtime
        .dictionary()
        .register_handler(handler_name, Some(30_000), probe.handler());
    runtime.also_work_raw_queue(raw_queue, QueueName::MonitorIngest, handler_name);

    // Seed 1 stalled 'running' job (lease expired 10 minutes ago) and 1 old 'completed' job (48h ago).
    let stalled_id: i64 = sqlx::query_scalar(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at", "locked_by", "lease_expires_at", "attempts", "max_attempts")
           VALUES ($1, '{"probeId":"p-stalled"}'::jsonb, 'running', NOW() - interval '10 minutes', 'dead-worker', NOW() - interval '5 minutes', 1, 3)
           RETURNING "id""#,
    )
    .bind(raw_queue)
    .fetch_one(&pool)
    .await?;

    // Seed 60 completed rows (> MonitorIngest's keep_completed_count = 50) so the oldest is trimmed.
    let mut oldest_completed_id: i64 = 0;
    for i in 0..60_i32 {
        let id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at", "updated_at")
               VALUES ($1, '{"probeId":"p-old"}'::jsonb, 'completed', NOW() - make_interval(mins => $2), NOW() - make_interval(mins => $2))
               RETURNING "id""#,
        )
        .bind(raw_queue)
        .bind(120_i32 - i)
        .fetch_one(&pool)
        .await?;
        if i == 0 {
            oldest_completed_id = id;
        }
    }

    let driving = drive(&runtime, quick());

    // Stalled row is reclaimed to 'queued', then claimed and completed by our raw queue handler.
    eventually(
        "reclaim and complete stalled raw queue job",
        Duration::from_secs(10),
        || async {
            let status: String =
                sqlx::query_scalar(r#"SELECT "status" FROM "ou_jobs" WHERE "id" = $1"#)
                    .bind(stalled_id)
                    .fetch_one(&pool)
                    .await?;
            Ok(status == "completed")
        },
    )
    .await?;
    assert_eq!(probe.runs(), 1);

    // Excess completed rows beyond keep_completed_count (50) are trimmed by the raw queue housekeeping loop.
    eventually(
        "trim excess completed raw queue jobs",
        Duration::from_secs(10),
        || async {
            let exists: Option<i64> =
                sqlx::query_scalar(r#"SELECT "id" FROM "ou_jobs" WHERE "id" = $1"#)
                    .bind(oldest_completed_id)
                    .fetch_optional(&pool)
                    .await?;
            let count: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = $1 AND "status" = 'completed'"#,
            )
            .bind(raw_queue)
            .fetch_one(&pool)
            .await?;
            Ok(exists.is_none() && count <= 50)
        },
    )
    .await?;

    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

/// The renewal of a job's lease may wait for the very connection the job has (#17591): the job
/// goes on meanwhile and gives it back, and the renewal comes in time. A job of a queue and one
/// of a raw queue.
#[tokio::test]
async fn a_job_with_the_only_connection_goes_on_while_its_lease_is_renewed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let only_one = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(WITHIN * 2)
        .connect_with(pool.connect_options().as_ref().clone())
        .await?;
    let runtime = runtime_on(
        &only_one,
        config("worker-a", &[("WORKER_QUEUES", "MonitorIngest")]),
    );
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let lease = Duration::from_secs(6);
    let (name, raw_queue) = ("Test:HasTheConnection", "probe-host-collection");
    let of_the_job = only_one.clone();
    let handler = FnJobHandler::new(name, move |_ctx| {
        let pool = of_the_job.clone();
        async move {
            let connection = pool.acquire().await;
            let connection = connection.map_err(|err| HandlerError::Failed(err.to_string()))?;
            // The renewal comes after half of the lease, and finds no connection.
            tokio::time::sleep(lease / 2 + Duration::from_millis(300)).await;
            drop(connection);
            // Longer than the lease it started with.
            tokio::time::sleep(lease / 2).await;
            Ok(())
        }
    });
    runtime
        .dictionary()
        .register_handler(name, Some(60_000), handler);
    runtime.also_work(QueueName::MonitorIngest);
    runtime.also_work_raw_queue(raw_queue, QueueName::MonitorIngest, name);
    let settings = DriverSettings {
        lock_duration: Some(lease),
        ..quick()
    };
    let driving = drive(&runtime, settings);
    for queue in [QueueName::MonitorIngest.as_str(), raw_queue] {
        let job = EnqueueJob::new(queue, json!({ "jobName": name, "data": {} }));
        let id = backend_on(&pool).enqueue(&job).await?.ok_or("queued")?;
        let what = format!("done, the job of {queue}");
        eventually(&what, WITHIN, || async {
            Ok(job_row(&pool, id).await?.0 == "completed")
        })
        .await?;
        assert_eq!(job_row(&pool, id).await?.1, 1, "it ran once");
    }
    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

/// When a non-cron one-off job loses its lease (`renew_lease` returns `Ok(false)`),
/// the driver immediately cancels the job's cooperative deadline with
/// `DeadlineReason::LeaseLost`, stops renewing, and does NOT ack/nack the lost row (#16143).
#[tokio::test]
async fn non_cron_job_is_cancelled_on_lease_loss_and_skips_ack() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let ended_with = loses_its_lease(&pool, Duration::from_secs(30), false).await?;
    assert!(
        matches!(ended_with, Some(DeadlineReason::LeaseLost(_))),
        "{ended_with:?}"
    );
    Ok(())
}

/// So is one that goes on past its time limit, although its deadline ended with that before.
#[tokio::test]
async fn a_job_past_its_time_limit_is_cancelled_on_lease_loss_too() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let ended_with = loses_its_lease(&pool, Duration::from_millis(200), true).await?;
    assert!(
        matches!(ended_with, Some(DeadlineReason::Timeout(_))),
        "{ended_with:?}"
    );
    Ok(())
}

/// Runs a job of `limit` until another worker takes its lease, once its time is up when it is
/// `past_its_limit`, and checks that the job is dropped and its row left alone. What its deadline
/// ended with.
async fn loses_its_lease(
    pool: &PgPool,
    limit: Duration,
    past_its_limit: bool,
) -> Fallible<Option<DeadlineReason>> {
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    let runtime = runtime_on(pool, config("worker-lease-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let captured_deadline: Arc<Mutex<Option<JobDeadline>>> = Arc::new(Mutex::new(None));
    let captured_deadline_cb = Arc::clone(&captured_deadline);
    let dropped_flag = Arc::new(AtomicBool::new(false));
    let dropped_flag_cb = Arc::clone(&dropped_flag);
    let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:LeaseLost", move |ctx| {
        let captured_deadline_cb = Arc::clone(&captured_deadline_cb);
        let drop_guard = DropFlag(Arc::clone(&dropped_flag_cb));
        async move {
            let _drop_guard = drop_guard;
            *captured_deadline_cb.lock() = Some(ctx.deadline.clone());
            std::future::pending::<()>().await;
            Ok(())
        }
    });
    let limit_ms = u64::try_from(limit.as_millis())?;
    runtime
        .dictionary()
        .register_handler("Test:LeaseLost", Some(limit_ms), handler);

    let id = queue_job(pool, "Test:LeaseLost", 1).await?;
    let mut settings = quick();
    settings.lock_duration = Some(Duration::from_millis(600));
    let driving = drive(&runtime, settings);
    eventually("start", Duration::from_secs(10), || async {
        let deadline = captured_deadline.lock().clone();
        Ok(deadline.is_some_and(|deadline| deadline.has_passed() == past_its_limit))
    })
    .await?;

    // Simulate another worker taking over the lease while worker-lease-a is still running.
    sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "locked_by" = 'worker-lease-b', "lease_expires_at" = NOW() + interval '5 minutes'
           WHERE "id" = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await?;

    // Next renewal tick (~200ms) detects lease loss, and cancels (drops) the running non-cron
    // handler future immediately.
    eventually(
        "cancel handler on lease loss",
        Duration::from_secs(5),
        || async { Ok(dropped_flag.load(Ordering::SeqCst)) },
    )
    .await?;

    // Give the driver a moment to finish handling the cancelled job, then verify it did NOT ack/fail it.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let row = sqlx::query(r#"SELECT "status", "locked_by" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    assert_eq!(row.try_get::<String, _>("status")?, "running");
    assert_eq!(
        row.try_get::<Option<String>, _>("locked_by")?.as_deref(),
        Some("worker-lease-b")
    );

    driving.stop(Duration::from_secs(10)).await?;
    let ended_with = captured_deadline
        .lock()
        .as_ref()
        .and_then(JobDeadline::reason);
    Ok(ended_with)
}

/// A job queued once hears that its time is up. One that stops then has succeeded; one that goes on
/// is cut off once the grace is over, and has failed.
#[tokio::test]
async fn a_job_queued_once_hears_that_its_time_is_up() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let mut config = config("worker-a", &[]);
    config.cron_lock.grace_duration = Duration::from_millis(300);
    let runtime = runtime_on(&pool, config);
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let heard = Arc::new(Mutex::new(Vec::new()));
    let mut queued = Vec::new();
    for (name, stops) in [("Test:Stops", true), ("Test:GoesOn", false)] {
        let heard = Arc::clone(&heard);
        let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new(name, move |ctx| {
            let heard = Arc::clone(&heard);
            async move {
                ctx.deadline.cancelled().await;
                heard.lock().push((name, ctx.deadline.reason()));
                if !stops {
                    std::future::pending::<()>().await;
                }
                Ok(())
            }
        });
        runtime
            .dictionary()
            .register_handler(name, Some(200), handler);
        queued.push(queue_job(&pool, name, 1).await?);
    }
    let [stops, goes_on] = queued.as_slice() else {
        return Err("two jobs were queued".into());
    };
    let driving = drive(&runtime, quick());
    eventually("end both", WITHIN, || async {
        Ok(job_row(&pool, *stops).await?.0 == "completed"
            && job_row(&pool, *goes_on).await?.0 == "dead_letter")
    })
    .await?;
    driving.stop(WITHIN).await?;

    let mut heard = std::mem::take(&mut *heard.lock());
    heard.sort_by_key(|(name, _)| *name);
    let time_is_up = |name: &str| {
        let words = format!("{name} ran out of its time limit and stopped.");
        Some(DeadlineReason::Timeout(words))
    };
    assert_eq!(
        heard,
        [
            ("Test:GoesOn", time_is_up("Test:GoesOn")),
            ("Test:Stops", time_is_up("Test:Stops")),
        ]
    );
    let error: String = sqlx::query_scalar(
        r#"SELECT "last_error" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(goes_on)
    .fetch_one(&pool)
    .await?;
    assert!(error.contains("Test:GoesOn timed out"), "{error}");
    Ok(())
}

/// What a job waits for the answer of a model is none of its time. It hears that its time is up all
/// the same, and asks for no more then.
#[tokio::test]
async fn a_job_is_not_cut_off_while_it_waits_for_the_answer_of_a_model() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let mut config = config("worker-a", &[]);
    config.cron_lock.grace_duration = Duration::from_millis(300);
    let runtime = runtime_on(&pool, config);
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let is_time_up = Arc::new(AtomicBool::new(false));
    let is_time_up_cb = Arc::clone(&is_time_up);
    let handler: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:Asks", move |ctx| {
        let is_time_up = Arc::clone(&is_time_up_cb);
        async move {
            job_time::not_counted(tokio::time::sleep(Duration::from_millis(1_500))).await;
            is_time_up.store(ctx.deadline.has_passed(), Ordering::SeqCst);
            Ok(())
        }
    });
    runtime
        .dictionary()
        .register_handler("Test:Asks", Some(200), handler);
    let id = queue_job(&pool, "Test:Asks", 1).await?;
    let driving = drive(&runtime, quick());
    eventually("end", WITHIN, || async {
        Ok(job_row(&pool, id).await?.0 != "queued" && job_row(&pool, id).await?.0 != "running")
    })
    .await?;
    driving.stop(WITHIN).await?;
    assert_eq!(job_row(&pool, id).await?.0, "completed");
    assert!(is_time_up.load(Ordering::SeqCst));
    Ok(())
}
