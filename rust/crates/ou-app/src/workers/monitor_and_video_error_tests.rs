//! Error-path and recovery tests for `workers/monitor_and_video.rs`
//! (`requeue_waiting_workflows_on_boot`, `VideoCallJobExecutor` error paths).

use super::{
    recover_waiting_workflows, requeue_waiting_workflows_on_boot, VideoCallJobExecutor,
    WAITING_RUNS_AT_A_TIME,
};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{AiService, LLMClient, LlmCompletionBackend};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_workers::catalog::{DomainJobExecutor, JobDomain, JobKind, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::PgQueueBackend;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Far more than any step of a test takes on a busy machine.
const LIMIT: Duration = Duration::from_secs(60);

fn job_spec(name: &'static str) -> &'static JobSpec {
    Box::leak(Box::new(JobSpec {
        name,
        domain: JobDomain::Monitor,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 30_000,
        allow_overlap: false,
        is_enterprise: false,
    }))
}

#[tokio::test]
async fn recover_waiting_workflows_and_video_call_executor_error_paths() -> TestResult {
    crate::test_logged();

    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let dead_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let dead_queue = PgQueueBackend::new(dead_pool.clone());

    // 1. requeue_waiting_workflows_on_boot errors cleanly on unreachable DB.
    assert!(requeue_waiting_workflows_on_boot(&dead_pool, &dead_queue)
        .await
        .is_err());
    // A server that stops no longer tries.
    let tries = recover_waiting_workflows(
        dead_pool.clone(),
        Arc::new(dead_queue),
        Duration::from_secs(600),
        Duration::ZERO,
        std::future::pending(),
        tokio::time::sleep(Duration::from_millis(100)),
    );
    tokio::time::timeout(LIMIT, tries).await?;

    // 2. VideoCallJobExecutor surfaces errors on unreachable DB for all 3 jobs.
    let env = EnvSource::new();
    let local = Arc::new(LocalCacheBackend::new(16));
    let store = Arc::new(PgAiStore::new(dead_pool.clone(), Arc::clone(&dead_svc)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        store.clone(),
        RechargeGuard::new(local.clone(), local),
        false,
        None,
    );
    let llm: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
    let ai_service = Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store,
        usage,
        billing,
        llm,
    ));
    let transcripts = crate::call_transcripts::call_transcripts(
        &dead_pool,
        &dead_svc,
        &env,
        ai_service,
        Arc::new(ou_db_pg::NotPortedWorkspaceMessaging),
    );
    let vc = VideoCallJobExecutor {
        pool: dead_pool,
        env,
        transcripts,
    };
    let ctx = WorkerJobContext::new(
        "test",
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(10)),
    );
    for name in [
        "VideoCall:KeepVideoCallSignInsAlive",
        "VideoCall:GetIncidentCallTranscripts",
        "VideoCall:DeleteTranscriptsOfRemovedSignIns",
    ] {
        assert!(
            vc.execute(job_spec(name), &ctx).await.is_err(),
            "{name} should fail on unreachable DB"
        );
    }

    // 3. Live PG: recover a Waiting WorkflowLog row on boot (covers enqueued > 0 branch).
    if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
        crate::workers::ensure_queue(&pool).await?;
        let queue = PgQueueBackend::new(pool.clone());
        let proj = Uuid::new_v4();
        let wf = Uuid::new_v4();
        let log_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'RecWf', 'rec-wf')"#,
        )
        .bind(proj)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled")
               VALUES ($1, 1, $2, 'SleepWf', 'sleep-wf', true)"#,
        )
        .bind(wf)
        .bind(proj)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "WorkflowLog" ("_id", "version", "projectId", "workflowId", "workflowStatus", "logs", "resumeData", "resumeAt")
               VALUES ($1, 1, $2, $3, 'Waiting', 'sleeping', '{}'::jsonb, now() + interval '5 seconds')"#,
        )
        .bind(log_id)
        .bind(proj)
        .bind(wf)
        .execute(&pool)
        .await?;

        let recovered = requeue_waiting_workflows_on_boot(&pool, &queue).await?;
        assert_eq!(recovered, 1);
        // Second call is idempotent (already queued in ou_jobs).
        assert_eq!(requeue_waiting_workflows_on_boot(&pool, &queue).await?, 0);
    }

    Ok(())
}

/// A project, and a workflow of it.
async fn workflow(pool: &PgPool) -> TestResult<(Uuid, Uuid)> {
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("version", "name", "slug") VALUES (1, 'Asleep', 'asleep')
           RETURNING "_id""#,
    )
    .fetch_one(pool)
    .await?;
    let workflow: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Workflow" ("version", "projectId", "name", "slug", "isEnabled")
           VALUES (1, $1, 'Asleep', 'asleep', true) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    Ok((project, workflow))
}

/// Puts `count` runs of `workflow` to sleep without a job, as a Node.js server leaves them: they
/// wake in one to nine hours, and one in ten does not say when.
async fn put_to_sleep(pool: &PgPool, workflow: (Uuid, Uuid), count: i64) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "WorkflowLog" ("version", "projectId", "workflowId", "workflowStatus",
                                      "logs", "resumeData", "resumeAt")
           SELECT 1, $1, $2, 'Waiting', 'sleeping', '{}'::jsonb,
                  CASE WHEN n % 10 > 0 THEN now() + (n % 10) * interval '1 hour' END
             FROM generate_series(1, $3) AS n"#,
    )
    .bind(workflow.0)
    .bind(workflow.1)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// How many sleeping runs have a job, how many jobs these have, and by how many seconds at most
/// one of the jobs misses the time of its run (at once, where that has none).
async fn jobs_of_sleeping_runs(pool: &PgPool) -> TestResult<(i64, i64, f64)> {
    let found = sqlx::query_as(
        r#"SELECT count(DISTINCT run."_id"), count(*),
                  COALESCE(max(abs(extract(epoch FROM job."available_at"
                      - COALESCE(run."resumeAt", job."created_at")))), 0)::float8
             FROM "WorkflowLog" AS run
             JOIN "ou_jobs" AS job
               ON job."queue" = 'Workflow'
              AND job."payload"->'data'->>'workflowLogId' = run."_id"::text"#,
    );
    Ok(found.fetch_one(pool).await?)
}

/// More runs than a server reads at a time sleep without a job, and many wake at the same time.
/// Each gets one job, for its own time (#18853).
#[tokio::test]
async fn every_sleeping_workflow_run_gets_its_job_however_many_there_are() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::workers::ensure_queue(&pool).await?;
    let queue = PgQueueBackend::new(pool.clone());
    let workflow = workflow(&pool).await?;
    let count = 2 * WAITING_RUNS_AT_A_TIME + 321;
    put_to_sleep(&pool, workflow, count).await?;
    // One has its job already.
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "available_at")
           SELECT 'Workflow', jsonb_build_object('data', jsonb_build_object('workflowLogId', "_id")),
                  "resumeAt"
             FROM "WorkflowLog" WHERE "resumeAt" IS NOT NULL LIMIT 1"#,
    )
    .execute(&pool)
    .await?;

    let recovered = requeue_waiting_workflows_on_boot(&pool, &queue).await?;
    assert_eq!(i64::try_from(recovered)?, count - 1);
    let (runs, jobs, missed_by) = jobs_of_sleeping_runs(&pool).await?;
    assert_eq!((runs, jobs), (count, count));
    assert!(missed_by < LIMIT.as_secs_f64(), "{missed_by}");

    // The server that puts a run to sleep from now on queues its job itself.
    put_to_sleep(&pool, workflow, 1).await?;
    sqlx::query(
        r#"UPDATE "WorkflowLog" SET "updatedAt" = now() + interval '1 hour'
            WHERE "createdAt" = (SELECT max("createdAt") FROM "WorkflowLog")"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(requeue_waiting_workflows_on_boot(&pool, &queue).await?, 0);
    Ok(())
}

/// A page that cannot be read is read again. What a Node.js server puts to sleep that goes on
/// longer than it is waited for gets its job as soon as that has stopped (#18853).
#[tokio::test]
async fn sleeping_workflow_runs_are_looked_for_until_none_is_without_a_job() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::workers::ensure_queue(&pool).await?;
    let workflow = workflow(&pool).await?;
    put_to_sleep(&pool, workflow, 3).await?;
    sqlx::query(r#"ALTER TABLE "WorkflowLog" RENAME TO "NotThereYet""#)
        .execute(&pool)
        .await?;
    let (node_stops, node_has_stopped) = oneshot::channel::<()>();
    let recovery = tokio::spawn(recover_waiting_workflows(
        pool.clone(),
        Arc::new(PgQueueBackend::new(pool.clone())),
        Duration::from_millis(20),
        Duration::ZERO,
        async move { node_has_stopped.await.is_ok() },
        std::future::pending(),
    ));
    tokio::time::sleep(Duration::from_millis(300)).await;
    sqlx::query(r#"ALTER TABLE "NotThereYet" RENAME TO "WorkflowLog""#)
        .execute(&pool)
        .await?;
    let first_jobs = async {
        while jobs_of_sleeping_runs(&pool).await?.1 < 3 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        TestResult::Ok(())
    };
    tokio::time::timeout(LIMIT, first_jobs).await??;

    put_to_sleep(&pool, workflow, 2).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!recovery.is_finished());
    assert_eq!(jobs_of_sleeping_runs(&pool).await?.1, 3);
    node_stops
        .send(())
        .map_err(|()| "nobody waits for Node's server")?;
    tokio::time::timeout(LIMIT, recovery).await??;
    let (runs, jobs, _) = jobs_of_sleeping_runs(&pool).await?;
    assert_eq!((runs, jobs), (5, 5));
    Ok(())
}

/// While a Node.js server runs beside this one, its queue wakes what sleeps: a second job would
/// have a run do its remaining steps twice (#18877).
#[tokio::test]
async fn sleeping_workflow_runs_are_left_to_a_node_server_until_it_has_stopped() -> TestResult {
    crate::test_logged();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    crate::workers::ensure_queue(&pool).await?;
    put_to_sleep(&pool, workflow(&pool).await?, 3).await?;
    let (node_stops, node_has_stopped) = oneshot::channel::<()>();
    let recovery = tokio::spawn(recover_waiting_workflows(
        pool.clone(),
        Arc::new(PgQueueBackend::new(pool.clone())),
        Duration::from_millis(20),
        2 * LIMIT,
        async move { node_has_stopped.await.is_ok() },
        std::future::pending(),
    ));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!recovery.is_finished());
    assert_eq!(jobs_of_sleeping_runs(&pool).await?.1, 0);

    node_stops
        .send(())
        .map_err(|()| "nobody waits for Node's server")?;
    tokio::time::timeout(LIMIT, recovery).await??;
    let (runs, jobs, _) = jobs_of_sleeping_runs(&pool).await?;
    assert_eq!((runs, jobs), (3, 3));
    Ok(())
}
