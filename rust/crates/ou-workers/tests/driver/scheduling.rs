//! Scheduled runs: queued ahead of their time, once per due time however
//! many replicas queue them and however late, and run once, late, when they
//! fell due while no worker ran; the run after each queued when it falls
//! due; and the claims on the schedules a server runs, renewed.
//!
//! A loaded machine can take longer than any margin of seconds to queue a
//! run, which is then due at once. So these runs are due a day or an hour
//! ahead, and a test that needs one to fall due moves it to now rather than
//! wait for it.

use crate::support::{
    backend_on, booted, config, drive, eventually, queue_db, quick, runtime_on, schedule, Driving,
    Fallible, Probe, TestResult, WITHIN,
};
use chrono::{DateTime, Duration as ChronoDuration, SubsecRound, Timelike, Utc};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::SCHEDULE_CLAIM_TTL_MS;
use ou_workers::queues::QueueName;
use ou_workers::{due_run_key, InMemoryQueueBackend, WorkerQueueBackend};
use sqlx::{PgPool, Row};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// A schedule that never falls due (February 30th).
const NEVER: &str = "0 0 30 2 *";

/// A schedule that runs daily at `at`'s time of day, and `at`, to the second.
fn daily_at(at: DateTime<Utc>) -> (String, DateTime<Utc>) {
    let at = at.trunc_subsecs(0);
    let daily = format!("{} {} {} * * *", at.second(), at.minute(), at.hour());
    (daily, at)
}

/// The status of each job queued under `key`, oldest first.
async fn runs_of(pool: &PgPool, key: &str) -> Fallible<Vec<String>> {
    let statuses = sqlx::query_scalar(
        r#"SELECT "status" FROM "ou_jobs" WHERE "idempotency_key" = $1 ORDER BY "id""#,
    )
    .bind(key)
    .fetch_all(pool)
    .await?;
    Ok(statuses)
}

/// Makes the run queued under `key` due now, as its time coming would.
async fn falls_due(pool: &PgPool, key: &str) -> TestResult {
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "idempotency_key" = $1"#)
        .bind(key)
        .execute(pool)
        .await?;
    Ok(())
}

/// The due time of each run `probe` ran, in the order they ran.
fn due_times(probe: &Probe) -> Vec<String> {
    probe
        .payloads()
        .iter()
        .filter_map(|payload| payload["dueAt"].as_str().map(str::to_string))
        .collect()
}

/// The job that only the replica `worker` has.
fn own_job(worker: &str) -> String {
    format!("Test:Own job of {worker}")
}

/// Starts a replica for each of `workers` on `pool`, each running `probe` as
/// `Test:Daily` on `spec`, and as a job of its own, whose run it queues after
/// that one's: a scheduler goes through its jobs by name.
async fn start_replicas(
    pool: &PgPool,
    workers: &[&str],
    spec: &str,
    probe: &Arc<Probe>,
) -> Fallible<Vec<Driving>> {
    let mut replicas = Vec::new();
    for worker in workers {
        let runtime = runtime_on(pool, config(worker, &[]));
        booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
        schedule(&runtime, "Test:Daily", spec, Arc::clone(probe));
        schedule(&runtime, &own_job(worker), spec, Arc::clone(probe));
        replicas.push(drive(&runtime, quick()));
    }
    Ok(replicas)
}

/// Stops each replica: how many runs they queued, and how many jobs they
/// took, between them.
async fn stop_replicas(replicas: Vec<Driving>) -> Fallible<(u64, u64)> {
    let (mut queued, mut taken) = (0, 0);
    for driving in replicas {
        let report = driving.stop(WITHIN).await?;
        assert_eq!(
            report.queues,
            vec![
                QueueName::Worker,
                QueueName::WorkerCritical,
                QueueName::WorkerNotifications
            ]
        );
        assert!(report.unfinished.is_empty());
        queued += report.runs_queued;
        taken += report.jobs_taken;
    }
    Ok((queued, taken))
}

/// Two replicas run one schedule on one database: its next run is queued
/// once, by one of them, and when it falls due it is run once, by one of
/// them.
#[tokio::test]
async fn a_due_run_is_queued_and_run_once_however_many_replicas_queue_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let (daily, an_hour_ago) = daily_at(Utc::now() - ChronoDuration::hours(1));
    let due = an_hour_ago + ChronoDuration::days(1);
    let key = due_run_key("Test:Daily", due);
    let probe = Probe::new();

    // Each replica queues the run as it starts, or finds it queued. Once its
    // own job's run is queued too, it has.
    let workers = ["worker-a", "worker-b"];
    let replicas = start_replicas(&pool, &workers, &daily, &probe).await?;
    for worker in workers {
        let own = due_run_key(&own_job(worker), due);
        eventually("queue the run of its own job", WITHIN, || async {
            Ok(runs_of(&pool, &own).await? == ["queued"])
        })
        .await?;
    }
    assert_eq!(stop_replicas(replicas).await?, (3, 0));
    assert_eq!(runs_of(&pool, &key).await?, ["queued"]);

    // Its time comes. Replicas whose schedule never falls due queue nothing
    // more, and one of them runs it.
    falls_due(&pool, &key).await?;
    let replicas = start_replicas(&pool, &["worker-c", "worker-d"], NEVER, &probe).await?;
    eventually("run it", WITHIN, || async {
        Ok(runs_of(&pool, &key).await? == ["completed"])
    })
    .await?;
    assert_eq!(stop_replicas(replicas).await?, (0, 1));
    assert_eq!(due_times(&probe), [due.to_rfc3339()]);
    Ok(())
}

/// A run whose time came while no worker ran is run once when a worker
/// comes, late; the due times its schedule missed meanwhile are not made up.
#[tokio::test]
async fn a_run_that_fell_due_while_no_worker_ran_runs_once_late() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let ahead = Utc::now() + ChronoDuration::hours(1);
    assert!(
        backend_on(&pool)
            .enqueue_due_run(QueueName::Worker, "Test:Late", ahead)
            .await?
    );
    let late = due_run_key("Test:Late", ahead);
    // Its time came a while ago, and the schedule's run due a second ago
    // went by meanwhile, while no worker ran.
    sqlx::query(
        r#"UPDATE "ou_jobs" SET "available_at" = NOW() - INTERVAL '2 seconds'
           WHERE "idempotency_key" = $1"#,
    )
    .bind(&late)
    .execute(&pool)
    .await?;
    let (daily, missed) = daily_at(Utc::now() - ChronoDuration::seconds(1));

    let probe = Probe::new();
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    schedule(&runtime, "Test:Late", &daily, Arc::clone(&probe));
    let driving = drive(&runtime, quick());
    let next = due_run_key("Test:Late", missed + ChronoDuration::days(1));
    eventually("run it, and queue the next", WITHIN, || async {
        Ok(runs_of(&pool, &late).await? == ["completed"]
            && runs_of(&pool, &next).await? == ["queued"])
    })
    .await?;
    driving.stop(WITHIN).await?;

    assert_eq!(due_times(&probe), [ahead.to_rfc3339()]);
    let made_up = runs_of(&pool, &due_run_key("Test:Late", missed)).await?;
    assert!(made_up.is_empty(), "{made_up:?}");
    Ok(())
}

/// When a run falls due the scheduler queues the run after it: here a day
/// later, far enough ahead to be queued however loaded the machine is.
#[tokio::test]
async fn when_a_run_falls_due_the_run_after_it_is_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    // The first run is due in a few seconds. Should the machine take longer
    // to start the driver, the scheduler queues the run after it as it
    // starts instead, which is what this test waits for either way.
    let (daily, first) = daily_at(Utc::now() + ChronoDuration::seconds(3));
    schedule(&runtime, "Test:Daily", &daily, Probe::new());
    let driving = drive(&runtime, quick());
    let next = due_run_key("Test:Daily", first + ChronoDuration::days(1));
    eventually("queue the run after the first", WITHIN, || async {
        Ok(runs_of(&pool, &next).await? == ["queued"])
    })
    .await?;
    driving.stop(WITHIN).await?;
    Ok(())
}

/// A schedule that never falls due is never queued.
#[tokio::test]
async fn a_schedule_that_never_falls_due_is_never_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    schedule(&runtime, "Test:Never", NEVER, Probe::new());
    let driving = drive(&runtime, quick());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let report = driving.stop(WITHIN).await?;
    assert_eq!(report.runs_queued, 0);
    let queued: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(queued, 0);
    Ok(())
}

/// On either backend: a time just gone by is queued to run at once, and not
/// again once it ran; a time ahead is queued once, is no backlog until it
/// falls due, and is its queue's next due time. Then `fall_due` makes it fall
/// due: it is backlog, is taken, is not queued again while taken or once it
/// is done, and then its queue has nothing due.
async fn due_runs_on<F, Fut>(backend: &dyn WorkerQueueBackend, fall_due: F) -> TestResult
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = TestResult>,
{
    let gone_by = Utc::now() - ChronoDuration::seconds(1);
    let queue_gone_by = || backend.enqueue_due_run(QueueName::Worker, "Test:Due", gone_by);
    assert!(queue_gone_by().await?);
    assert!(!queue_gone_by().await?);
    let late = backend
        .claim_next(QueueName::Worker, "worker-a", Duration::from_secs(60))
        .await?
        .ok_or("the run is due already")?;
    assert_eq!(late.payload["dueAt"], gone_by.to_rfc3339());
    assert!(!queue_gone_by().await?);
    assert!(backend.ack(late.id, "worker-a").await?);
    assert!(!queue_gone_by().await?);
    let ahead = Utc::now() + ChronoDuration::hours(1);
    assert!(
        backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", ahead)
            .await?
    );
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", ahead)
            .await?
    );
    assert_eq!(backend.backlog_size(QueueName::Worker).await?, 0);
    assert_eq!(
        backend
            .next_due_at(QueueName::Worker)
            .await?
            .map(|at| at.timestamp_millis()),
        Some(ahead.timestamp_millis())
    );
    assert_eq!(backend.next_due_at(QueueName::WorkerCritical).await?, None);

    fall_due(due_run_key("Test:Due", ahead)).await?;
    assert_eq!(backend.backlog_size(QueueName::Worker).await?, 1);
    let run = backend
        .claim_next(QueueName::Worker, "worker-a", Duration::from_secs(60))
        .await?
        .ok_or("the run fell due")?;
    assert_eq!(run.payload["jobName"], "Test:Due");
    assert_eq!(run.payload["isScheduledRun"], true);
    assert_eq!(run.payload["dueAt"], ahead.to_rfc3339());
    assert_eq!(run.max_attempts, 1);
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", ahead)
            .await?
    );
    assert!(backend.ack(run.id, "worker-a").await?);
    assert_eq!(backend.next_due_at(QueueName::Worker).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_run_is_queued_once_for_its_time_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let fall_due = |key: String| {
        let pool = pool.clone();
        async move { falls_due(&pool, &key).await }
    };
    due_runs_on(backend_on(&pool).as_ref(), fall_due).await
}

#[tokio::test]
async fn a_run_is_queued_once_for_its_time_in_memory() -> TestResult {
    let backend = InMemoryQueueBackend::new();
    let fall_due = |_key: String| async {
        for job in backend.jobs_in_queue(QueueName::Worker) {
            backend.make_due_now(job.id);
        }
        Ok(())
    };
    due_runs_on(&backend, fall_due).await
}

/// A run's key is its job and its due time to the millisecond, as BullMQ
/// names a repeatable job's run.
#[test]
fn a_run_is_keyed_by_its_job_and_due_time() -> TestResult {
    let due = chrono::DateTime::parse_from_rfc3339("2026-12-13T10:15:00.250Z")?.to_utc();
    assert_eq!(
        due_run_key("Monitor:Check", due),
        "repeat:Monitor:Check:1797156900250"
    );
    Ok(())
}

/// A server claims the schedules it runs when it starts, and renews them
/// (Node's `SCHEDULE_CLAIM_REFRESH_MS`), as its claims' rows say.
#[tokio::test]
async fn a_server_renews_the_schedule_claims_it_made() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    let mut registry = DomainExecutorRegistry::ported_only();
    registry.register_job("ScheduledMaintenance:ChangeStateToOngoing", Probe::new());
    booted(&runtime, registry).await?;
    let row = "schedule-claim:WorkerCritical:ScheduledMaintenance:ChangeStateToOngoing";
    let (owner, _) = claim_row(&pool, row).await?.ok_or("claimed at start")?;
    assert_eq!(owner, "18.7.0");

    schedule(&runtime, "Test:Later", "* * * * *", Probe::new());
    sqlx::query(r#"UPDATE "ou_cron_leases" SET "lease_expires_at" = NOW() + INTERVAL '1 minute'"#)
        .execute(&pool)
        .await?;
    assert_eq!(runtime.refresh_schedule_claims().await, 2);
    // Renewed for the claim's whole term: far past the minute it had left.
    let (_, left) = claim_row(&pool, row).await?.ok_or("renewed")?;
    let ttl = Duration::from_millis(SCHEDULE_CLAIM_TTL_MS).as_secs_f64();
    assert!(left > 60.0 && left <= ttl, "{left}");
    assert!(claim_row(&pool, "schedule-claim:Worker:Test:Later")
        .await?
        .is_some());
    Ok(())
}

/// Regression test for `#14409` Finding 8: when a queue is saturated with
/// long-running work so an already-due scheduled run cannot be claimed yet,
/// `queue_due_runs` MUST NOT pile up duplicate queued runs on every tick.
#[tokio::test]
async fn saturated_worker_does_not_pile_up_scheduled_runs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-saturated", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;

    let blocker = Probe::held(0);
    runtime
        .dictionary()
        .register_handler("Test:Blocker", Some(30_000), blocker.handler());
    let fast_cron = Probe::new();
    // Fires every second: without the pile-up guard, >3 runs would pile up in 3.5s.
    schedule(
        &runtime,
        "Test:EverySecond",
        "* * * * * *",
        Arc::clone(&fast_cron),
    );

    // Enqueue the blocker before starting the driver so it occupies the only worker slot.
    let blocker_job = ou_jobs::EnqueueJob::new(
        "Worker",
        serde_json::json!({"jobName": "Test:Blocker", "data": {}}),
    );
    backend_on(&pool).enqueue(&blocker_job).await?;

    let driving = drive(&runtime, quick().with_max_concurrent_jobs(1));
    eventually("blocker running", WITHIN, || async {
        Ok(blocker.runs() == 1)
    })
    .await?;

    let queued_runs = || async {
        sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "queue" = 'Worker'
                 AND "status" = 'queued'
                 AND "payload"->>'jobName' = 'Test:EverySecond'"#,
        )
        .fetch_one(&pool)
        .await
    };
    // The first run is waited for, not a time: a loaded machine can take a
    // while to queue it (see this file's head).
    eventually("a scheduled run waiting", WITHIN, || async {
        Ok(queued_runs().await? >= 1)
    })
    .await?;

    // Wait > 3 seconds (3+ ticks of the 1-second schedule) while the worker stays saturated.
    tokio::time::sleep(Duration::from_millis(3_300)).await;
    let queued_cron_runs = queued_runs().await?;
    assert_eq!(
        queued_cron_runs, 1,
        "saturated worker must keep at most 1 waiting scheduled run, not pile up {queued_cron_runs}"
    );

    // Release the blocker -> the waiting scheduled run claims, completes, and queues the next run.
    blocker.let_go();
    eventually("scheduled run executes once slot frees", WITHIN, || async {
        Ok(fast_cron.runs() >= 1)
    })
    .await?;

    driving.stop(WITHIN).await?;
    Ok(())
}

/// A claim's row: who holds it, and for how many more seconds.
async fn claim_row(pool: &PgPool, row: &str) -> Result<Option<(String, f64)>, sqlx::Error> {
    let found = sqlx::query(
        r#"SELECT "owner_id", EXTRACT(EPOCH FROM ("lease_expires_at" - NOW()))::float8 AS "left"
           FROM "ou_cron_leases" WHERE "job_name" = $1"#,
    )
    .bind(row)
    .fetch_optional(pool)
    .await?;
    found
        .map(|found| Ok((found.try_get("owner_id")?, found.try_get("left")?)))
        .transpose()
}
