//! Error-path and recovery tests for `workers/monitor_and_video.rs`
//! (`requeue_waiting_workflows_on_boot`, `VideoCallJobExecutor` error paths).

use super::{requeue_waiting_workflows_on_boot, VideoCallJobExecutor};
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
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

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
