//! `MonitorIngest` waits in parts, one for each kind of report (`incoming-email`). OneUptime
//! Health counts, lists, retries and discards them with their queue.

use axum::http::{Method, StatusCode};
use chrono::{Duration as ChronoDuration, Utc};
use ou_admin::build_admin_router;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::{HealthThresholds, PgInstallationHealthFindings};
use ou_admin::instance_capacity_read::read_queue_waits;
use ou_admin::support_bundle_probes::queue_diagnostics;
use ou_jobs::{NackOutcome, PgJobQueue};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use crate::audit_coverage::{master_auth, req_json, state_with_pg, StubSessionConfirmation};
use crate::support::{seed_master_admin, TestResult};

const FAILED_JOBS: &str = "/api/admin/health/queues/MonitorIngest/failed-jobs";

/// Three jobs wait in `MonitorIngest`, two of them in its parts, one runs and four failed. One
/// waits and one failed in another queue.
async fn seed(pool: &PgPool) -> TestResult {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('incoming-email', '{}', 'queued', NOW() - INTERVAL '1 minute'),
                  ('incoming-email', '{}', 'running', NOW()),
                  ('server-monitor-ingest', '{}', 'queued', NOW() - INTERVAL '1 minute'),
                  ('MonitorIngest', '{}', 'queued', NOW() - INTERVAL '1 minute'),
                  ('Worker', '{}', 'queued', NOW() - INTERVAL '1 minute')"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters"
               ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at", "options")
           VALUES (1, 'incoming-email', '{"subject":"Down"}', 3, 'refused', NOW() - INTERVAL '1 minute',
                   '{"attempts":3,"priority":7}'),
                  (2, 'incoming-email', '{"subject":"Up"}', 1, 'refused', NOW() - INTERVAL '2 minutes',
                   '{"attempts":1}'),
                  (3, 'server-monitor-ingest', '{"host":"a"}', 3, 'refused', NOW() - INTERVAL '3 minutes',
                   NULL),
                  (4, 'MonitorIngest', '{"jobName":"Process"}', 3, 'refused', NOW() - INTERVAL '4 minutes',
                   NULL),
                  (5, 'Worker', '{"jobName":"Clean"}', 3, 'refused', NOW() - INTERVAL '5 minutes', NULL)"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

fn of_queue<'a>(rows: &'a Value, key: &str, queue: &str) -> Vec<&'a Value> {
    let rows = rows.as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter().filter(|row| row[key] == queue).collect()
}

#[tokio::test]
async fn the_support_bundle_and_the_findings_count_each_kind_of_report_with_its_queue() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;

    let bundle = queue_diagnostics(Some(&pool)).await;
    let ingest = of_queue(&bundle, "name", "MonitorIngest");
    let worker = of_queue(&bundle, "name", "Worker");
    assert_eq!((ingest.len(), worker.len()), (1, 1));
    for (queue, waiting, active, failed) in [(ingest[0], 3, 1, 4), (worker[0], 1, 0, 1)] {
        assert_eq!(queue["waiting"], waiting, "{queue}");
        assert_eq!(queue["active"], active, "{queue}");
        assert_eq!(queue["failed"], failed, "{queue}");
        assert_eq!(queue["recentFailedJobsReturned"], failed, "{queue}");
    }
    let failed = ingest[0]["recentFailedJobs"].as_array();
    let names: Vec<&Value> = failed
        .into_iter()
        .flatten()
        .map(|job| &job["name"])
        .collect();
    assert_eq!(
        names,
        [
            "incoming-email",
            "incoming-email",
            "server-monitor-ingest",
            "Process"
        ]
    );

    let findings = PgInstallationHealthFindings::new(pool.clone())
        .with_thresholds(HealthThresholds {
            queue_job_failures: 4,
            ..HealthThresholds::default()
        })
        .evaluate_detailed()
        .await
        .findings;
    let failing = findings
        .iter()
        .find(|finding| finding.id == "background-jobs-failing")
        .ok_or("the queue whose jobs fail")?;
    assert!(
        failing.sentence.contains("in the MonitorIngest queue")
            && failing
                .sentence
                .contains("The latest, incoming-email, failed with: refused"),
        "{}",
        failing.sentence
    );
    let retry = failing.action.as_ref().ok_or("its action")?;
    assert_eq!(
        retry.values.get("queue").map(String::as_str),
        Some("MonitorIngest")
    );
    Ok(())
}

#[tokio::test]
async fn failed_reports_are_listed_retried_and_discarded_with_their_queue() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed(&pool).await?;
    let (auth, authorization) = master_auth(seed_master_admin(&pool).await?, Some("sess-queues"))?;
    let headers = [("authorization", authorization.as_str())];
    let state = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None));
    // Putting back and discarding jobs waits for a session that confirmed it is theirs.
    let confirmed = Arc::new(StubSessionConfirmation {
        allow: AtomicBool::new(true),
    });
    let state = state
        .with_auth_resolver(auth)
        .with_session_confirmation(confirmed);
    let router = build_admin_router(state);

    let failures = "/api/admin/health/queue-failures";
    let (status, answer) = req_json(&router, Method::GET, failures, &headers, None).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let queues = &answer["queues"];
    assert_eq!(queues.as_array().map(Vec::len), Some(2), "{answer}");
    let ingest = of_queue(queues, "queueName", "MonitorIngest");
    assert_eq!(ingest[0]["failed"], 4, "{answer}");
    assert_eq!(ingest[0]["waiting"], 3, "{answer}");

    let jobs = "/api/admin/health/job-failures";
    let (status, answer) = req_json(&router, Method::GET, jobs, &headers, None).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let listed: Vec<_> = of_queue(&answer["jobs"], "queue", "MonitorIngest")
        .into_iter()
        .map(|job| (job["job"].as_str(), job["kept"].as_u64()))
        .collect();
    assert_eq!(
        listed,
        [
            (Some("incoming-email"), Some(2)),
            (Some("server-monitor-ingest"), Some(1)),
            (Some("Process"), Some(1)),
        ]
    );

    // One kind of report alone, back under the name it was kept under, with its priority and one
    // attempt more than it had.
    let one_kind = Some(json!({ "job": "incoming-email" }));
    let retry = format!("{FAILED_JOBS}/retry");
    let (status, answer) = req_json(&router, Method::POST, &retry, &headers, one_kind).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["count"], 2, "{answer}");
    let waiting: Vec<(i32, i32, i32)> = sqlx::query_as(
        r#"SELECT "priority", "attempts", "max_attempts" FROM "ou_jobs"
           WHERE "queue" = 'incoming-email' AND "status" = 'queued' AND "payload" ? 'subject'
           ORDER BY "priority" DESC"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(waiting, [(7, 3, 4), (0, 1, 2)]);
    // One that fails again is a failed job again.
    let (jobs, minute) = (PgJobQueue::new(pool.clone()), Duration::from_secs(60));
    let job = jobs
        .claim_next("incoming-email", "worker-1", minute)
        .await?;
    let job = job.ok_or("no job waits")?;
    let failed = jobs.nack(job.id, "worker-1", "refused again", minute, minute);
    assert_eq!(failed.await?, NackOutcome::DeadLettered);

    // Then all that is left of the queue, and nothing of another.
    let all = Some(json!({}));
    let discard = format!("{FAILED_JOBS}/discard");
    let (status, answer) = req_json(&router, Method::POST, &discard, &headers, all).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["count"], 3, "{answer}");
    let left: Vec<String> = sqlx::query_scalar(r#"SELECT "queue" FROM "ou_job_dead_letters""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(left, ["Worker"]);
    Ok(())
}

/// Regression for #21813: `GET /api/admin/health/queue-failures` counts only due waiting jobs
/// (`available_at <= now`), ignoring future scheduled runs, and returns `waiting: null` instead
/// of `0` when reading `ou_jobs` fails.
#[tokio::test]
async fn queue_failures_counts_only_due_waiting_jobs_and_returns_null_on_read_error() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    // Seed 1 failed job in Worker, 3 future scheduled queued rows (NOT due yet), and 0 due rows.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('Worker', '{"jobName":"SchedA","isScheduledRun":true}', 'queued', NOW() + INTERVAL '10 seconds'),
                  ('Worker', '{"jobName":"SchedB","isScheduledRun":true}', 'queued', NOW() + INTERVAL '1 hour'),
                  ('Worker', '{"jobName":"RetryLater"}', 'queued', NOW() + INTERVAL '5 minutes')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters"
               ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at", "options")
           VALUES (10, 'Worker', '{"jobName":"Clean"}', 3, 'boom', NOW() - INTERVAL '1 minute', NULL)"#,
    )
    .execute(&pool)
    .await?;

    let (auth, authorization) = master_auth(seed_master_admin(&pool).await?, None)?;
    let headers = [("authorization", authorization.as_str())];
    let state = state_with_pg(pool.clone(), EncryptionSecrets::new("enc-secret", None));
    let router = build_admin_router(state.with_auth_resolver(auth));

    let (status, answer) = req_json(
        &router,
        Method::GET,
        "/api/admin/health/queue-failures",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let worker = of_queue(&answer["queues"], "queueName", "Worker");
    assert_eq!(worker.len(), 1, "{answer}");
    assert_eq!(worker[0]["failed"], 1, "{answer}");
    assert_eq!(
        worker[0]["waiting"], 0,
        "future scheduled runs must not inflate waiting count: {answer}"
    );

    // Add 1 actually due job -> waiting becomes 1.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('Worker', '{"jobName":"DueNow"}', 'queued', NOW() - INTERVAL '2 seconds')"#,
    )
    .execute(&pool)
    .await?;
    let (status, answer) = req_json(
        &router,
        Method::GET,
        "/api/admin/health/queue-failures",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let worker = of_queue(&answer["queues"], "queueName", "Worker");
    assert_eq!(worker[0]["waiting"], 1, "{answer}");

    // Break `ou_jobs` read by dropping its `available_at` column while keeping the table present
    // so `read_waiting_jobs` returns Err -> `waiting` must be `null`, never `0`.
    sqlx::query(r#"ALTER TABLE "ou_jobs" DROP COLUMN "available_at""#)
        .execute(&pool)
        .await?;
    let (status, answer) = req_json(
        &router,
        Method::GET,
        "/api/admin/health/queue-failures",
        &headers,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let worker = of_queue(&answer["queues"], "queueName", "Worker");
    assert!(
        worker[0]["waiting"].is_null(),
        "read failure must report waiting: null, got: {answer}"
    );
    Ok(())
}

/// Regression for #21815: after OneUptime restarts from a stop, waiting jobs that fell due while
/// the server was off have their wait counted from startup (`InstanceReceivingPeriod`) instead of
/// from the outage, while a genuine backlog during continuous uptime still triggers critical wait.
#[tokio::test]
async fn queue_wait_counts_from_resume_after_stop_while_real_backlog_still_triggers() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let now = Utc::now();

    // Job fell due 2 hours ago while the server was stopped.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('Worker', '{"jobName":"ScheduledCheck","isScheduledRun":true}', 'queued', $1)"#,
    )
    .bind(now - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;

    // Case 1: Server just came back 5 seconds ago after a 2-hour stop (new receiving period).
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
           VALUES ($1, $2, 1), ($3, $4, 1)"#,
    )
    .bind(now - ChronoDuration::hours(5))
    .bind(now - ChronoDuration::hours(2))
    .bind(now - ChronoDuration::seconds(5))
    .bind(now - ChronoDuration::seconds(1))
    .execute(&pool)
    .await?;

    let waits = read_queue_waits(&pool, now).await;
    let worker_ms = waits
        .iter()
        .find(|q| q.queue == "Worker")
        .and_then(|q| q.oldest_waiting_ms)
        .ok_or("Worker queue reading missing")?;
    assert!(
        worker_ms < 15_000.0,
        "after a 2-hour stop, wait must count from startup (~5s), got {worker_ms}ms"
    );

    // Case 2: Check runs right after startup before the new receiving period is written
    // (latest period ended 2 hours ago -> gap > 90s -> counted from now).
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
           VALUES ($1, $2, 1)"#,
    )
    .bind(now - ChronoDuration::hours(5))
    .bind(now - ChronoDuration::hours(2))
    .execute(&pool)
    .await?;
    let waits_before_first_hb = read_queue_waits(&pool, now).await;
    let worker_ms_before_hb = waits_before_first_hb
        .iter()
        .find(|q| q.queue == "Worker")
        .and_then(|q| q.oldest_waiting_ms)
        .ok_or("Worker queue reading missing")?;
    assert!(
        worker_ms_before_hb < 1_000.0,
        "before first receiving heartbeat after a stop, wait must count from now, got {worker_ms_before_hb}ms"
    );

    // Case 3: Genuine backlog while server has been running continuously for 4 hours ->
    // wait is the full 2 hours (7,200,000 ms), so capacity alerts still fire!
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "InstanceReceivingPeriod" ("startedAt", "lastReceivingAt", "version")
           VALUES ($1, $2, 1)"#,
    )
    .bind(now - ChronoDuration::hours(4))
    .bind(now - ChronoDuration::seconds(10))
    .execute(&pool)
    .await?;
    let waits_real = read_queue_waits(&pool, now).await;
    let worker_ms_real = waits_real
        .iter()
        .find(|q| q.queue == "Worker")
        .and_then(|q| q.oldest_waiting_ms)
        .ok_or("Worker queue reading missing")?;
    assert!(
        worker_ms_real >= 7_190_000.0,
        "real backlog during continuous uptime must keep full 2h wait, got {worker_ms_real}ms"
    );
    Ok(())
}
