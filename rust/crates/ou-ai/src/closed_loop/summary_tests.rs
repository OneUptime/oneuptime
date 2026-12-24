//! Live PostgreSQL and mock-cache tests covering `closed_loop/summary.rs`.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::CodeTaskApiState;
use crate::daily_usage::AiDailyUsageCounter;
use crate::llm::{LLMProviderConfig, LlmType};
use crate::store::pg::PgAiStore;
use crate::unified_approval::{
    UnifiedApprovalEngine, UnifiedApprovalItem, UnifiedApprovalRiskLevel, UnifiedApprovalState,
    UnifiedApprovalStatus, UnservedApprovals,
};
use crate::usage::AiUsage;
use crate::AiState;
use crate::PgAiPipelinesStore;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FailingCache;

#[async_trait]
impl CacheBackend for FailingCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("redis down".to_string()))
    }
}

fn owner_caller(project_id: Uuid, user_id: Uuid, read_only: bool) -> Caller {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_read_only_credential: read_only,
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectOwner".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    Caller {
        props,
        project_id: project_id.to_string(),
        project_uuid: project_id,
    }
}

fn member_caller(project_id: Uuid, user_id: Uuid) -> Caller {
    let mut props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ReadCodeRepository".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    Caller {
        props,
        project_id: project_id.to_string(),
        project_uuid: project_id,
    }
}

fn build_closed_loop(
    pool: sqlx::PgPool,
    service: Arc<PgService>,
    cache: Arc<dyn CacheBackend>,
    degraded_approvals: bool,
) -> ClosedLoopState {
    let ai_store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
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
    let auth = Arc::new(InMemoryAuthResolver::new("closed-loop-secret"));
    let pipeline_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&service),
    ));
    let code = Arc::new(CodeTaskApiState::new(
        auth,
        Arc::clone(&service),
        pool,
        ai_store.clone(),
        ai_store.clone(),
        usage,
        billing,
    ));
    let provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: None,
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let ai = Arc::new(AiState::new(provider).with_store(pipeline_store));
    let mut approvals = UnifiedApprovalState::new(Arc::clone(&ai));
    if degraded_approvals {
        approvals = approvals.with_source(Arc::new(UnservedApprovals::new(
            UnifiedApprovalEngine::AutoRemediation,
            "unavailable",
            "unavailable",
        )));
    }
    ClosedLoopState::new(ai, Arc::new(approvals), code, service, cache)
}

#[test]
fn covers_pending_approval_item_and_row_helpers() {
    let now = Utc::now();
    let mut item = UnifiedApprovalItem::new(
        UnifiedApprovalEngine::AutoRemediation,
        "1",
        &Uuid::new_v4().to_string(),
        "Restart pod".to_string(),
        now,
    );
    item.summary = "Safe rollout".to_string();
    item.risk_level = UnifiedApprovalRiskLevel::Medium;
    item.status = UnifiedApprovalStatus::Pending;
    item.required_approvals = 2;
    item.received_approvals = 1;
    item.plan_fingerprint = Some("fp-123".to_string());
    item.requires_plan_fingerprint = true;
    item.expires_at = Some(now + ChronoDuration::hours(1));
    item.deep_link_path = Some("/incidents/1".to_string());
    item.can_current_user_approve = false;
    item.cannot_approve_reason = Some("Already approved".to_string());
    item.requires_dismiss_reason = true;
    item.metadata = json!({"approvalStep": "SecondApproval"})
        .as_object()
        .cloned();
    let rendered = pending_approval_item(&item);
    assert_eq!(rendered["planFingerprint"], json!("fp-123"));
    assert_eq!(rendered["cannotApproveReason"], json!("Already approved"));
    assert_eq!(rendered["expectedApprovalStep"], json!("SecondApproval"));
    assert!(rendered.get("expiresAt").is_some());
    assert_eq!(rendered["deepLinkPath"], json!("/incidents/1"));

    let mut row = serde_json::Map::new();
    row.insert(
        "wrapped".to_string(),
        json!({"_type": "DateTime", "value": "2026-10-01T00:00:00.000Z"}),
    );
    row.insert("bad".to_string(), json!(123));
    assert!(row_time(&row, "wrapped").is_some());
    assert!(row_time(&row, "bad").is_none());
}

#[tokio::test]
async fn covers_read_summary_degraded_sources_and_update_autonomy_lifecycle() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "closed-loop-test".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Acme', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName",
               "isProductionReviewEnabled")
           VALUES ($1, 1, $2, 'api', $3, 'GitHub', 'acme', 'api', 'main', TRUE)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(format!("api-{repo_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "title", "detailMarkdown",
               "insightType", "severity", "status", "fingerprint", "firstSeenAt", "lastSeenAt")
           VALUES ($1, 1, $2, 'Slow query', 'Detail', 'TraceSlowOperation', 'High', 'Open', 'fp-1', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "windowDays", "windowType", "sliType", "sloStatus",
               "atRiskThresholdPercentage", "multiMonitorMode", "isEnabled", "isArchived", "deploymentsAllowed")
           VALUES ($1, 1, $2, 'API SLO', $3, 99.9, 30, 'Rolling', 'MonitorAvailability', 'Breached',
               20.0, 'AllMonitors', TRUE, FALSE, FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("slo-{project_id}"))
    .execute(&pool)
    .await?;

    // Seed 20 Verified Green merged FixException PRs in the last 30 days to earn Level 3 (AutoMergeCanary)!
    for i in 0..20 {
        let run_id = Uuid::new_v4();
        let pr_id = Uuid::new_v4();
        let ts = now - ChronoDuration::days(1) - ChronoDuration::hours(i);
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType", "createdAt")
               VALUES ($1, 1, $2, 'CodeFix', 'Completed', 'FixException', $3)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .bind(ts)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "codeRepositoryId",
                   "aiRunId", "title", "pullRequestNumber", "pullRequestState", "ciStatus",
                   "productionStatus", "productionStatusAt", "mergedAt", "createdAt")
               VALUES ($1, 1, $2, $3, $4, 'Verified fix', $5, 'merged', 'Green', 'Verified', $6, $6, $6)"#,
        )
        .bind(pr_id)
        .bind(project_id)
        .bind(repo_id)
        .bind(run_id)
        .bind(i + 1)
        .bind(ts)
        .execute(&pool)
        .await?;
    }

    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let state = build_closed_loop(pool.clone(), Arc::clone(&service), cache.clone(), false);
    let owner = owner_caller(project_id, user_id, false);

    // 1. read_summary project-wide + repository-scoped + unknown repo NotFound!
    let summary = state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: None,
            },
            now,
        )
        .await?;
    assert_eq!(summary["funnel"]["detected"], json!(1));
    assert_eq!(summary["funnel"]["verifiedInProduction"], json!(20));
    assert_eq!(summary["funnel"]["verificationRatePercent"], json!(100));
    assert_eq!(summary["advancedSettings"]["frozenSloCount"], json!(1));
    assert_eq!(
        summary["advancedSettings"]["sloDeploymentsAllowed"],
        json!(false)
    );
    assert_eq!(
        summary["advancedSettings"]["productionReviewEnabledRepositoryCount"],
        json!(1)
    );
    assert_eq!(summary["degradedSources"], json!([]));

    let scoped_summary = state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: Some(repo_id),
            },
            now,
        )
        .await?;
    assert_eq!(
        scoped_summary["advancedSettings"]["connectedRepositoryCount"],
        json!(1)
    );

    assert!(state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: None,
                code_repository_id: Some(Uuid::new_v4()),
            },
            now,
        )
        .await
        .is_err());

    // 2. Degraded sources: failing cache + degraded approval source!
    let degraded_state = build_closed_loop(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(FailingCache),
        true,
    );
    let deg = degraded_state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: Some(repo_id),
            },
            now,
        )
        .await?;
    let deg_sources = deg["degradedSources"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(deg_sources.contains(&json!("approvals")));
    assert!(deg_sources.contains(&json!("autonomy-opt-in")));
    assert!(deg_sources.contains(&json!("lessons")));

    // 3. update_autonomy refusals: read-only credential, insufficient permission, missing repo,
    //    non-allowlisted L3, exceeding earned level!
    let ro = owner_caller(project_id, user_id, true);
    assert!(state
        .update_autonomy(
            &ro,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoPullRequestWithCiRepair,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());

    let member = member_caller(project_id, user_id);
    assert!(state
        .update_autonomy(
            &member,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::Manual,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    assert!(state
        .update_autonomy(
            &member,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::Manual,
                code_repository_id: Some(repo_id),
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    assert!(state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::CodeRequest,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    assert!(state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixPerformance,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());

    // 4. Promote FixException to Level 3 (repo + project opt-in) -> then lower back to Level 1 (sets lane cap & removes opt-in)!
    let l3 = state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: Some(repo_id),
                window_days: Some(30),
            },
            now,
        )
        .await?;
    assert_eq!(l3["projectAutoMergeOptIn"], json!(true));

    // Lower repo-scoped lane to Level 1 -> removes from repo opt-in and sets lane cap.
    let l1_repo = state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoPullRequest,
                code_repository_id: Some(repo_id),
                window_days: Some(30),
            },
            now,
        )
        .await?;
    assert_eq!(l1_repo["lane"]["activeLevel"], json!(1));
    assert_eq!(
        state
            .lane_cap(
                &project_id.to_string(),
                CodeFixTaskType::FixException,
                Some(&repo_id.to_string())
            )
            .await,
        Some(AutonomyTrustLevel::AutoPullRequest)
    );

    // Lower project-scoped lane to Level 0 -> removes from project opt-in!
    let l0_proj = state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::Manual,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await?;
    assert_eq!(l0_proj["projectAutoMergeOptIn"], json!(false));

    // 5. Lower to Level 2 (AutoPullRequestWithCiRepair), read_summary with FailingCache + degraded approvals!
    let l2_proj = state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoPullRequestWithCiRepair,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await?;
    assert_eq!(l2_proj["lane"]["activeLevel"], json!(2));

    // Degraded summary: FailingCache + UnservedApprovals reports degradedSources without failing the call!
    let degraded_state = build_closed_loop(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(FailingCache),
        true,
    );
    let degraded_summary = degraded_state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(7),
                code_repository_id: Some(repo_id),
            },
            now,
        )
        .await?;
    assert!(!degraded_summary["degradedSources"]
        .as_array()
        .is_none_or(Vec::is_empty));
    // Cache write error surfaces cleanly from update_autonomy!
    assert!(degraded_state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());

    // 6. Seed regression demotion records in cache -> exercises parse_demotion, newer-demotion selection,
    //    and project-scoped demotion code_repository_id rewrite!
    let demotion_key = format!("{project_id}:{repo_id}:FixException");
    keep_object(
        cache.as_ref(),
        AUTONOMY_DEMOTION_NAMESPACE,
        &demotion_key,
        &json!({
            "projectId": project_id.to_string(),
            "codeRepositoryId": repo_id.to_string(),
            "taskType": "FixException",
            "demotedAt": (now - ChronoDuration::hours(2)).to_rfc3339(),
            "reason": "Production error rate spiked after auto-merge.",
            "regressedPullRequestNumber": 77
        }),
    )
    .await?;
    let demoted_summary = state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: None,
            },
            now,
        )
        .await?;
    assert!(demoted_summary["autonomyLanes"].is_array());

    // 7. Caller with no permissions exercises every is_permission_or_plan_error graceful branch!
    let bare_caller = Caller {
        project_id: project_id.to_string(),
        project_uuid: project_id,
        props: InteractionProps {
            tenant_id: Some(project_id.to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            ..InteractionProps::default()
        },
    };
    let bare_summary = state
        .read_summary(
            &bare_caller,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: None,
            },
            now,
        )
        .await?;
    assert!(bare_summary.is_object());

    // 7b. Exercise update_autonomy guard branches:
    //     read-only credential, non-manager project scope, non-allowlisted L3, demoted L3, target > earned!
    let mut ro_caller = owner.clone();
    ro_caller.props.is_read_only_credential = true;
    assert!(state
        .update_autonomy(
            &ro_caller,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoPullRequestWithCiRepair,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    assert!(state
        .update_autonomy(
            &bare_caller,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoPullRequestWithCiRepair,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    assert!(state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::CodeRequest,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    // Active demotion blocks Level 3 auto-merge for FixException
    assert!(state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::FixException,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: Some(repo_id),
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());
    // Target above earned level for a lane with no history fails cleanly
    assert!(state
        .update_autonomy(
            &owner,
            AutonomyRequest {
                task_type: CodeFixTaskType::ImproveLogging,
                target_level: AutonomyTrustLevel::AutoMergeCanary,
                code_repository_id: None,
                window_days: Some(30),
            },
            now,
        )
        .await
        .is_err());

    // 8. Closed PG pool exercises every non-permission DB error degradedSources branch!
    pool.close().await;
    let closed_summary = state
        .read_summary(
            &owner,
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: None,
            },
            now,
        )
        .await?;
    let degraded = closed_summary["degradedSources"]
        .as_array()
        .ok_or("degradedSources array")?;
    assert!(degraded.len() >= 4, "{degraded:?}");

    Ok(())
}

/// One of 151 SLOs stops deployments, the last by name: the overview says so. One that is turned
/// off or archived stops none.
#[tokio::test]
async fn an_slo_that_stops_deployments_is_told_however_many_there_are() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "closed-loop-test".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Acme', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("acme-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "targetPercentage", "isEnabled", "isArchived", "deploymentsAllowed")
           SELECT gen_random_uuid(), 1, $1, slo."name", $1::text || slo."name", 99.9,
               slo."isEnabled", slo."isArchived", slo."deploymentsAllowed"
           FROM (
               SELECT 'A' || n AS "name", TRUE AS "isEnabled", FALSE AS "isArchived",
                   TRUE AS "deploymentsAllowed"
               FROM generate_series(1, 150) n
               UNION ALL VALUES
                   ('Off', FALSE, FALSE, FALSE),
                   ('Put away', TRUE, TRUE, FALSE),
                   ('Zero budget', TRUE, FALSE, FALSE)
           ) slo"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let state = build_closed_loop(pool, service, cache, false);
    let summary = state
        .read_summary(
            &owner_caller(project_id, Uuid::new_v4(), false),
            SummaryRequest {
                window_days: Some(30),
                code_repository_id: None,
            },
            Utc::now(),
        )
        .await?;
    let told = &summary["advancedSettings"];
    assert_eq!(told["evaluatedSloCount"], json!(151));
    assert_eq!(told["frozenSloCount"], json!(1));
    assert_eq!(told["sloDeploymentsAllowed"], json!(false));
    assert_eq!(summary["degradedSources"], json!([]));
    Ok(())
}
