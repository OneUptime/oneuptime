use std::sync::Arc;

use chrono::Utc;
use ou_base_api::InMemoryAuthResolver;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::access::Repository;
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::store::pg::PgAiStore;
use crate::usage::AiUsage;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_repo(id: Uuid, name: &str) -> Repository {
    Repository {
        id,
        name: Some(name.to_string()),
        description: None,
        repository_hosted_at: Some("GitHub".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some(name.to_string()),
        main_branch_name: Some("main".to_string()),
        repository_url: None,
        is_production_review_enabled: None,
        is_github_commands_enabled: None,
    }
}

#[tokio::test]
async fn profile_fix_blocker_and_pick_repository_cover_single_and_ambiguous_repos() -> TestResult {
    let blocker = Blocker {
        kind: "no_runner",
        message: "No online runner".to_string(),
        runner_name: None,
    };
    let pf_blocker = ProfileFixBlocker::of(&blocker);
    assert_eq!(pf_blocker.kind, "no_runner");
    assert_eq!(pf_blocker.message, "No online runner");

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&db)));
    let usage = AiUsage::new(
        ai_store.clone(),
        ai_store.clone(),
        ai_store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(
        ai_store.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let code = CodeTaskApiState::new(
        Arc::new(InMemoryAuthResolver::new("jwt-pf")),
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    );

    let project_id = Uuid::new_v4();
    let now = Utc::now();
    let profile = ProfileInsightEvidence {
        service_id: Uuid::new_v4(),
        function_name: "parse".to_string(),
        file_name: "src/parser.rs".to_string(),
        line_number: 42.0,
        profile_type: "cpu".to_string(),
        category: Some(ProfileCategory::Cpu),
        reason: ProfileFixReason::Hot,
        own_share: 40.0,
        window_sample_count: 1000.0,
        window: ProfileWindow {
            start: now - chrono::Duration::hours(1),
            end: now,
        },
        before: None,
    };

    // Single repo fallback -> returns Some(only)
    let r1 = make_repo(Uuid::new_v4(), "api");
    let found_one = pick_repository(&code, project_id, &profile, std::slice::from_ref(&r1)).await;
    assert_eq!(found_one.map(|r| r.id), Some(r1.id));

    // Multiple repos with no matching tree -> returns None
    let r2 = make_repo(Uuid::new_v4(), "web");
    let found_multi = pick_repository(&code, project_id, &profile, &[r1, r2]).await;
    assert!(found_multi.is_none());

    Ok(())
}
