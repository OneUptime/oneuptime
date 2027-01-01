use std::sync::Arc;

use ou_cache::LocalCacheBackend;
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::access::Repository;
use crate::code_task::runner::Decision;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::memory::{InMemoryAiStore, InMemoryProject};
use crate::store::{LlmProviderRecord, ProjectAiRow};
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn blocker_json_errors_and_runner_blocker_cover_every_variant() {
    let mut b = Blocker::new("NoPermission", "denied");
    b.runner_name = Some("edge-1".to_string());
    assert_eq!(b.to_json()["runnerName"], json!("edge-1"));
    assert!(matches!(b.to_error(), DbError::NotAuthorized(_)));
    assert!(matches!(
        Blocker::new("PlanRequired", "upgrade").to_error(),
        DbError::PaymentRequired(_)
    ));
    assert!(matches!(
        Blocker::new("SubscriptionUnpaid", "pay").to_error(),
        DbError::PaymentRequired(_)
    ));
    assert!(matches!(
        Blocker::new("AiDisabled", "off").to_error(),
        DbError::BadData(_)
    ));

    // Online status -> None
    let online = RunnerStatus {
        decision: Decision::Global,
        is_online: true,
        takes_no_code_fixes: false,
        kept_off_reason: None,
        runner_name: None,
    };
    assert!(runner_blocker(&online).is_none());

    // Project runner: takes_no_code_fixes & offline
    let custom_no_fix = RunnerStatus {
        decision: Decision::Custom(Uuid::new_v4()),
        is_online: false,
        takes_no_code_fixes: true,
        kept_off_reason: None,
        runner_name: Some("r1".to_string()),
    };
    let rb = runner_blocker(&custom_no_fix);
    assert_eq!(rb.as_ref().map(|x| x.kind), Some("RunnerTakesNoCodeFixes"));
    assert_eq!(rb.and_then(|x| x.runner_name), Some("r1".to_string()));

    let custom_offline = RunnerStatus {
        decision: Decision::ProjectDefault(Uuid::new_v4()),
        is_online: false,
        takes_no_code_fixes: false,
        kept_off_reason: None,
        runner_name: Some("r2".to_string()),
    };
    assert_eq!(
        runner_blocker(&custom_offline).map(|x| x.kind),
        Some("RunnerNotOnline")
    );

    // NoRunner -> GlobalRunnersOff
    let no_runner = RunnerStatus {
        decision: Decision::NoRunner,
        is_online: false,
        takes_no_code_fixes: false,
        kept_off_reason: None,
        runner_name: None,
    };
    assert_eq!(
        runner_blocker(&no_runner).map(|x| x.kind),
        Some("GlobalRunnersOff")
    );

    // Global takes_no_code_fixes & NoAgent
    let global_no_fix = RunnerStatus {
        decision: Decision::Global,
        is_online: false,
        takes_no_code_fixes: true,
        kept_off_reason: None,
        runner_name: None,
    };
    assert_eq!(
        runner_blocker(&global_no_fix).map(|x| x.kind),
        Some("GlobalRunnersTakeNoCodeFixes")
    );

    let no_agent = RunnerStatus {
        decision: Decision::Global,
        is_online: false,
        takes_no_code_fixes: false,
        kept_off_reason: None,
        runner_name: None,
    };
    assert_eq!(runner_blocker(&no_agent).map(|x| x.kind), Some("NoAgent"));
}

#[tokio::test]
async fn gate_blocker_covers_billing_plan_permission_ai_off_repo_llm_credits_and_pass() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(LocalCacheBackend::new(100));
    let store = Arc::new(InMemoryAiStore::new());
    let project_id = Uuid::new_v4();
    store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: false,
                ai_current_balance_in_usd_cents: 0,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );

    let billing = AiBilling::new(
        store.clone(),
        RechargeGuard::new(cache.clone(), cache),
        true,
        None,
    );
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        true,
    );
    let gate = Gate {
        db: &service,
        pool: &pool,
        keeps_connection_tokens_off_global_runners: false,
        names_runners: true,
        projects: store.as_ref(),
        providers: store.as_ref(),
        usage: &usage,
        billing: &billing,
    };

    // 1. SubscriptionUnpaid
    let mut props = InteractionProps::root();
    props.is_subscription_unpaid = true;
    assert_eq!(
        gate.blocker(&props, project_id, None, true)
            .await
            .map(|b| b.kind),
        Some("SubscriptionUnpaid")
    );

    // 2. PlanRequired (< Growth)
    props.is_subscription_unpaid = false;
    props.current_plan = Some(PlanType::Free);
    assert_eq!(
        gate.blocker(&props, project_id, None, true)
            .await
            .map(|b| b.kind),
        Some("PlanRequired")
    );

    // 3. NoPermission
    props.current_plan = Some(PlanType::Growth);
    assert_eq!(
        gate.blocker(&props, project_id, None, false)
            .await
            .map(|b| b.kind),
        Some("NoPermission")
    );

    // 4. AiDisabled
    assert_eq!(
        gate.blocker(&props, project_id, None, true)
            .await
            .map(|b| b.kind),
        Some("AiDisabled")
    );

    // 5. Enable AI -> RepositoryNotConnected when repo passed without connection
    store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 0,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    let repo = Repository {
        id: Uuid::new_v4(),
        name: Some("api".to_string()),
        ..Repository::default()
    };
    assert_eq!(
        gate.blocker(&props, project_id, Some(&repo), true)
            .await
            .map(|b| b.kind),
        Some("RepositoryNotConnected")
    );

    // 6. NoLlmProvider
    assert_eq!(
        gate.blocker(&props, project_id, None, true)
            .await
            .map(|b| b.kind),
        Some("NoLlmProvider")
    );

    // 7. Global metered LLM with 0 balance -> NoAiCredits
    store.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Global Metered".to_string()),
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("sk-global".to_string()),
        model_name: Some("gpt-4o".to_string()),
        is_default: true,
        is_global_llm: true,
        cost_per_million_tokens_in_usd_cents: Some(500),
        ..LlmProviderRecord::default()
    });
    assert_eq!(
        gate.blocker(&props, project_id, None, true)
            .await
            .map(|b| b.kind),
        Some("NoAiCredits")
    );

    // 8. Positive balance -> passes (None)
    store.put_project(
        project_id,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 1000,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    assert_eq!(gate.blocker(&props, project_id, None, true).await, None);

    Ok(())
}
