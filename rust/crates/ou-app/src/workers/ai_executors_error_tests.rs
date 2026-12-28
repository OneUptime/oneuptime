//! Error-path tests for `workers/ai_executors.rs` (postmortem draft busy guard & error,
//! `VerifyFixesInProductionExecutor`, `SyncPullRequestStatesExecutor`, and GitHub App wiring).

use super::{AiRunQueueExecutor, SyncPullRequestStatesExecutor, VerifyFixesInProductionExecutor};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::fix_production::verifier::FixProductionVerifier;
use ou_ai::code_fix::pull_request_sync::PullRequestSync;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{AiService, LLMClient, LlmCompletionBackend, ProjectLlm};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_incidents::postmortem_drafts::PostmortemDrafter;
use ou_workers::catalog::{DomainJobExecutor, JobDomain, JobKind, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn job_spec(name: &'static str) -> &'static JobSpec {
    Box::leak(Box::new(JobSpec {
        name,
        domain: JobDomain::Ai,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 30_000,
        allow_overlap: false,
        is_enterprise: false,
    }))
}

#[tokio::test]
async fn ai_executors_postmortem_draft_guard_and_dead_pool_errors() -> TestResult {
    crate::test_logged();
    let dead_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let dead_svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(dead_pool.clone(), None)),
        PgServiceConfig::default(),
    ));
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
    let products = ServerProducts::new(Arc::clone(&dead_svc), "", false);
    let drafter = Arc::new(PostmortemDrafter::new(
        dead_pool.clone(),
        Arc::clone(&dead_svc),
        Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
        "sec",
    ));

    // 1. write_postmortem_drafts busy guard returns immediately, then dead-pool logs error & resets flag.
    let busy = Arc::new(AtomicBool::new(true));
    let rq = AiRunQueueExecutor {
        pool: dead_pool.clone(),
        project_llm: Arc::clone(&ai_service) as Arc<dyn ProjectLlm>,
        server_products: products,
        drafter,
        is_drafting: Arc::clone(&busy),
    };
    rq.write_postmortem_drafts().await;
    assert!(busy.load(Ordering::SeqCst));

    busy.store(false, Ordering::SeqCst);
    rq.write_postmortem_drafts().await;
    // Wait briefly for spawned task to log error on dead_pool and clear is_drafting.
    for _ in 0..40 {
        if !busy.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(!busy.load(Ordering::SeqCst));

    // 2. VerifyFixesInProductionExecutor & SyncPullRequestStatesExecutor surface dead-pool errors.
    let ctx = WorkerJobContext::new(
        "test",
        QueueName::Worker,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(10)),
    );
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let verify_exec = VerifyFixesInProductionExecutor {
        verifier: FixProductionVerifier::new(dead_pool.clone(), Arc::clone(&dead_svc), ch),
    };
    assert!(verify_exec
        .execute(job_spec("AIAgent:VerifyFixesInProduction"), &ctx)
        .await
        .is_err());

    let sync_exec = SyncPullRequestStatesExecutor {
        sync: PullRequestSync::new(dead_pool, dead_svc, Arc::new(LocalCacheBackend::new(16))),
    };
    assert!(sync_exec
        .execute(job_spec("AIAgent:SyncPullRequestStates"), &ctx)
        .await
        .is_err());

    Ok(())
}
