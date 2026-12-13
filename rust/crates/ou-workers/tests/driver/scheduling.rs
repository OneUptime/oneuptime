//! Scheduled runs: queued ahead of their time, once per due time however
//! many replicas queue them, never again for a time gone by, and run once,
//! late, when they fell due while no worker ran; and the claims on the
//! schedules a server runs, renewed.

use crate::support::{
    backend_on, booted, config, drive, eventually, queue_db, quick, runtime_on, schedule, Probe,
    TestResult,
};
use chrono::{Duration as ChronoDuration, Utc};
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::SCHEDULE_CLAIM_TTL_MS;
use ou_workers::queues::QueueName;
use ou_workers::{due_run_key, InMemoryQueueBackend, WorkerQueueBackend};
use sqlx::{PgPool, Row};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

const EVERY_SECOND: &str = "* * * * * *";

/// Two replicas run one every-second schedule on one database: each due time
/// is queued once, by one of them, and run once.
#[tokio::test]
async fn a_due_run_is_queued_and_run_once_however_many_replicas_queue_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let probe = Probe::new();
    let mut replicas = Vec::new();
    for worker in ["worker-a", "worker-b"] {
        let runtime = runtime_on(&pool, config(worker, &[]));
        booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
        schedule(
            &runtime,
            "Test:EverySecond",
            EVERY_SECOND,
            Arc::clone(&probe),
        );
        replicas.push(drive(&runtime, quick()));
    }
    eventually("run four times", Duration::from_secs(15), || async {
        Ok(probe.runs() >= 4)
    })
    .await?;
    let mut queued_here = 0;
    let mut taken = 0;
    for driving in replicas {
        let report = driving.stop(Duration::from_secs(10)).await?;
        assert_eq!(
            report.queues,
            vec![
                QueueName::Worker,
                QueueName::WorkerCritical,
                QueueName::WorkerNotifications
            ]
        );
        assert!(report.unfinished.is_empty());
        queued_here += report.runs_queued;
        taken += report.jobs_taken;
    }

    let due_times: Vec<String> = probe
        .payloads()
        .iter()
        .filter_map(|payload| payload["dueAt"].as_str().map(str::to_string))
        .collect();
    let once: BTreeSet<&String> = due_times.iter().collect();
    assert_eq!(
        once.len(),
        due_times.len(),
        "each due time ran once: {due_times:?}"
    );
    assert_eq!(taken, u64::try_from(due_times.len())?);

    let rows = sqlx::query(
        r#"SELECT "idempotency_key", COUNT(*) AS "runs" FROM "ou_jobs"
           WHERE "idempotency_key" LIKE 'repeat:Test:EverySecond:%'
           GROUP BY "idempotency_key""#,
    )
    .fetch_all(&pool)
    .await?;
    for row in &rows {
        assert_eq!(row.try_get::<i64, _>("runs")?, 1);
    }
    assert_eq!(
        queued_here,
        u64::try_from(rows.len())?,
        "each run queued by one replica"
    );
    Ok(())
}

/// A run queued for a time that comes while no worker runs is run once when
/// a worker comes, late; the due times missed meanwhile are not made up.
#[tokio::test]
async fn a_run_that_fell_due_while_no_worker_ran_runs_once_late() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let due = Utc::now() + ChronoDuration::milliseconds(200);
    assert!(
        backend_on(&pool)
            .enqueue_due_run(QueueName::Worker, "Test:Late", due)
            .await?
    );
    tokio::time::sleep(Duration::from_millis(2_500)).await;

    let started = Utc::now();
    let probe = Probe::new();
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    schedule(&runtime, "Test:Late", EVERY_SECOND, Arc::clone(&probe));
    let driving = drive(&runtime, quick());
    eventually("run twice", Duration::from_secs(10), || async {
        Ok(probe.runs() >= 2)
    })
    .await?;
    driving.stop(Duration::from_secs(10)).await?;

    let due_times: Vec<String> = probe
        .payloads()
        .iter()
        .filter_map(|payload| payload["dueAt"].as_str().map(str::to_string))
        .collect();
    assert_eq!(due_times.first(), Some(&due.to_rfc3339()));
    for later in due_times.iter().skip(1) {
        assert!(
            chrono::DateTime::parse_from_rfc3339(later)? > started,
            "{later} is not made up"
        );
    }
    Ok(())
}

/// A schedule that never falls due is never queued.
#[tokio::test]
async fn a_schedule_that_never_falls_due_is_never_queued() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    schedule(&runtime, "Test:Never", "0 0 30 2 *", Probe::new());
    let driving = drive(&runtime, quick());
    tokio::time::sleep(Duration::from_millis(300)).await;
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(report.runs_queued, 0);
    let queued: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(queued, 0);
    Ok(())
}

/// On either backend: a run is queued once for its time, is no backlog until
/// it falls due, and is not queued again once taken, done, or gone by.
async fn due_runs_on(backend: &dyn WorkerQueueBackend) -> TestResult {
    let gone_by = Utc::now() - ChronoDuration::seconds(1);
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", gone_by)
            .await?
    );
    let soon = Utc::now() + ChronoDuration::milliseconds(400);
    assert!(
        backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", soon)
            .await?
    );
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", soon)
            .await?
    );
    assert_eq!(backend.backlog_size(QueueName::Worker).await?, 0);
    assert_eq!(
        backend
            .next_due_at(QueueName::Worker)
            .await?
            .map(|at| at.timestamp_millis()),
        Some(soon.timestamp_millis())
    );
    assert_eq!(backend.next_due_at(QueueName::WorkerCritical).await?, None);

    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(backend.backlog_size(QueueName::Worker).await?, 1);
    let run = backend
        .claim_next(QueueName::Worker, "worker-a", Duration::from_secs(60))
        .await?
        .ok_or("the run fell due")?;
    assert_eq!(run.payload["jobName"], "Test:Due");
    assert_eq!(run.payload["isScheduledRun"], true);
    assert_eq!(run.payload["dueAt"], soon.to_rfc3339());
    assert_eq!(run.max_attempts, 1);
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", soon)
            .await?
    );
    assert!(backend.ack(run.id, "worker-a").await?);
    assert!(
        !backend
            .enqueue_due_run(QueueName::Worker, "Test:Due", soon)
            .await?
    );
    assert_eq!(backend.next_due_at(QueueName::Worker).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_run_is_queued_once_for_its_time_on_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    due_runs_on(backend_on(&pool).as_ref()).await
}

#[tokio::test]
async fn a_run_is_queued_once_for_its_time_in_memory() -> TestResult {
    due_runs_on(&InMemoryQueueBackend::new()).await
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
    let (_, left) = claim_row(&pool, row).await?.ok_or("renewed")?;
    let ttl = Duration::from_millis(SCHEDULE_CLAIM_TTL_MS).as_secs_f64();
    assert!(left > ttl - 5.0, "{left}");
    assert!(claim_row(&pool, "schedule-claim:Worker:Test:Later")
        .await?
        .is_some());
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
