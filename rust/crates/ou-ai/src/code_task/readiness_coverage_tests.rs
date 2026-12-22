use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_code_host::allowance::EVERY_CODE_REPOSITORY;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

use super::*;
use crate::billing::{AiBilling, RechargeGuard};
use crate::store::memory::{InMemoryAiStore, InMemoryProject};
use crate::store::LlmProviderRecord;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_provider(
    name: &str,
    project_id: Option<Uuid>,
    is_global_llm: bool,
    cost_cents: Option<i64>,
) -> LlmProviderRecord {
    LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id,
        name: Some(name.to_string()),
        description: None,
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("sk-test".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        fast_model_name: None,
        request_timeout_in_seconds: None,
        additional_params: None,
        is_global_llm,
        is_default: true,
        cost_per_million_tokens_in_usd_cents: cost_cents,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
    }
}

#[test]
fn runner_blocker_and_readiness_helpers_cover_every_decision_and_reason() {
    let online = RunnerStatus {
        decision: Decision::Global,
        is_online: true,
        takes_no_code_fixes: false,
        needs_own_runner_for_its_token: false,
        kept_off_reason: None,
        runner_name: None,
    };
    assert!(runner_blocker(&online).is_none());

    for (decision, takes_no, needs_own, reason, name, expected_type) in [
        (
            Decision::Custom(Uuid::nil()),
            false,
            false,
            None,
            Some("r1"),
            "RunnerNotOnline",
        ),
        (
            Decision::Custom(Uuid::nil()),
            true,
            false,
            None,
            None,
            "RunnerTakesNoCodeFixes",
        ),
        (
            Decision::ProjectDefault(Uuid::nil()),
            false,
            false,
            None,
            Some("def"),
            "RunnerNotOnline",
        ),
        (
            Decision::ProjectDefault(Uuid::nil()),
            false,
            false,
            None,
            None,
            "RunnerNotOnline",
        ),
        (
            Decision::ProjectDefault(Uuid::nil()),
            true,
            false,
            None,
            Some("def"),
            "RunnerTakesNoCodeFixes",
        ),
        (
            Decision::ProjectDefault(Uuid::nil()),
            true,
            false,
            None,
            None,
            "RunnerTakesNoCodeFixes",
        ),
        (
            Decision::Global,
            false,
            true,
            Some(KeptOffReason::TokenNotMinted),
            None,
            "RepositoryTokenNeedsOwnRunner",
        ),
        (
            Decision::Global,
            false,
            true,
            Some(KeptOffReason::ConnectionToken),
            None,
            "RepositoryTokenNeedsOwnRunner",
        ),
        (
            Decision::Global,
            true,
            false,
            None,
            None,
            "GlobalRunnersTakeNoCodeFixes",
        ),
        (Decision::Global, false, false, None, None, "NoAgent"),
        (
            Decision::NoRunner,
            false,
            false,
            None,
            None,
            "GlobalRunnersOff",
        ),
    ] {
        let st = RunnerStatus {
            decision,
            is_online: false,
            takes_no_code_fixes: takes_no,
            needs_own_runner_for_its_token: needs_own,
            kept_off_reason: reason,
            runner_name: name.map(ToString::to_string),
        };
        let b = runner_blocker(&st);
        assert_eq!(
            b.as_ref()
                .and_then(|v| v.get("type"))
                .and_then(Value::as_str),
            Some(expected_type),
            "status={st:?}"
        );
    }

    let r = Readiness {
        checks: vec![
            ReadinessCheck::new("llmProvider", true, "LLM", "ok"),
            ReadinessCheck::new("agentAvailable", false, "Runner online", "nope"),
        ],
    };
    assert!(!r.is_ready());
    assert_eq!(r.missing_titles(), vec!["Runner online"]);
    assert_eq!(r.to_json().get("ready"), Some(&json!(false)));

    let r1 = ResolvableRepository {
        id: Uuid::new_v4(),
        name: "Billing".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "billing-svc".to_string(),
    };
    let r2 = ResolvableRepository {
        id: Uuid::new_v4(),
        name: "Web".to_string(),
        organization_name: "acme".to_string(),
        repository_name: "web".to_string(),
    };
    assert_eq!(
        resolve_by_name(Some("billing_svc"), &[r1.clone(), r2.clone()]),
        Some(r1.id)
    );
    let by_name = resolve_by_name_with_evidence(Some("billing-svc"), &[r1.clone(), r2]);
    assert_eq!(by_name.as_ref().map(|x| x.method), Some("name-match"));
    let only = resolve_by_name_with_evidence(None, std::slice::from_ref(&r1));
    assert_eq!(only.as_ref().map(|x| x.method), Some("only-repository"));

    // assert_person_in_project directly across all 4 refusal branches
    assert!(assert_person_in_project(&InteractionProps::default()).is_err());
    let api_props = InteractionProps {
        user_type: UserType::Api,
        ..InteractionProps::default()
    };
    assert!(assert_person_in_project(&api_props).is_err());
    let no_tenant = InteractionProps {
        user_type: UserType::User,
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    assert!(assert_person_in_project(&no_tenant).is_err());
    let no_access = InteractionProps {
        tenant_id: Some(Uuid::new_v4().to_string()),
        ..no_tenant
    };
    assert!(assert_person_in_project(&no_access).is_err());
}

#[tokio::test]
async fn code_fix_readiness_live_pg_and_router_cover_providers_repos_exceptions_and_auth(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let service_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let runner_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'ReadyProj', $2, 0)"#,
    )
    .bind(project_id)
    .bind(format!("ready-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(service_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. llm_provider_verdict: None, Metered+CreditsUsedUp, GlobalSharedFree, ProjectOwn
    let empty_store = Arc::new(InMemoryAiStore::new());
    empty_store.put_project(project_id, InMemoryProject::default());
    let guard = || {
        let cache = Arc::new(LocalCacheBackend::new(16));
        RechargeGuard::new(cache.clone(), cache)
    };
    let billing_on = AiBilling::new(empty_store.clone(), guard(), true, None);
    assert_eq!(
        llm_provider_verdict(
            empty_store.as_ref(),
            empty_store.as_ref(),
            &billing_on,
            project_id,
            None
        )
        .await?,
        ProviderVerdict::None
    );

    let global_store = Arc::new(InMemoryAiStore::new());
    global_store.put_project(project_id, InMemoryProject::default());
    global_store.put_provider(make_provider("Global Claude", None, true, Some(300)));
    let billing_on_g = AiBilling::new(global_store.clone(), guard(), true, None);
    let billing_off_g = AiBilling::new(global_store.clone(), guard(), false, None);
    assert_eq!(
        llm_provider_verdict(
            global_store.as_ref(),
            global_store.as_ref(),
            &billing_on_g,
            project_id,
            None
        )
        .await?,
        ProviderVerdict::CreditsUsedUp
    );
    assert!(matches!(
        llm_provider_verdict(
            global_store.as_ref(),
            global_store.as_ref(),
            &billing_off_g,
            project_id,
            None
        )
        .await?,
        ProviderVerdict::Usable {
            is_global: true,
            is_metered: false,
            ..
        }
    ));

    let own_store = Arc::new(InMemoryAiStore::new());
    own_store.put_project(project_id, InMemoryProject::default());
    own_store.put_provider(make_provider(
        "Project OpenAI",
        Some(project_id),
        false,
        None,
    ));
    let billing_off = AiBilling::new(own_store.clone(), guard(), false, None);

    let readiness = Arc::new(
        CodeFixReadiness::new(
            Arc::clone(&db),
            pool.clone(),
            own_store.clone(),
            own_store,
            billing_off,
            false,
        )
        .with_readers(RepositoryReaders::new(Arc::clone(&db))),
    );
    assert!(format!("{readiness:?}").contains("CodeFixReadiness"));

    let initial = readiness.project_readiness(project_id).await?;
    assert!(!initial.is_ready());
    let (exc_r, resolved_none) = readiness
        .exception_readiness_in_repository(project_id, Uuid::new_v4())
        .await?;
    assert!(resolved_none.is_none());
    assert!(!exc_r.is_ready());

    // Seed an online Runner + GitHub CodeRepository
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "connectionStatus", "lastAlive", "isGlobalRunner")
           VALUES ($1, 1, $2, 'ci-runner', 'ci-runner', 'key-ci', 'connected', NOW(), FALSE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "runnerId"
           ) VALUES ($1, 1, $2, 'checkout', 'checkout', 'GitHub', 'acme', 'checkout', 'main', 'inst-123', $3)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .bind(runner_id)
    .execute(&pool)
    .await?;

    let ready = readiness.project_readiness(project_id).await?;
    assert!(ready
        .checks
        .iter()
        .any(|c| c.id == "repositoryConnected" && c.ok));
    assert!(ready.checks.iter().any(|c| c.id == "llmProvider" && c.ok));

    let (in_repo, picked_id) = readiness
        .exception_readiness_in_repository(project_id, repo_id)
        .await?;
    assert_eq!(picked_id, Some(repo_id));
    assert!(in_repo
        .checks
        .iter()
        .any(|c| c.id == "repositoryResolved" && c.ok));

    let _ = readiness
        .exception_readiness(
            project_id,
            ExceptionTrace {
                stack_trace: Some("Error: boom\n  at f (/app/src/index.ts:5)"),
                service_id: Some(service_id),
                last_seen_in_release: Some("v1.0.0"),
                first_seen_in_release: None,
            },
        )
        .await?;
    let _ = readiness
        .resolve_for_run(
            project_id,
            ExceptionTrace::reported(None),
            Some("checkout"),
            &EVERY_CODE_REPOSITORY,
        )
        .await?;
    let _ = readiness.resolvable(project_id).await?;

    // 2. HTTP router: anonymous -> 401, authorized user -> 200
    let auth = Arc::new(InMemoryAuthResolver::new("readiness-test-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );

    let router = build_ai_readiness_router(auth, Arc::clone(&readiness));
    let unauth_resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/ai-readiness/code-fix")
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(unauth_resp.status(), StatusCode::UNAUTHORIZED);

    let ok_resp = router
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/ai-readiness/code-fix")
                .header("authorization", format!("Bearer {token}"))
                .header("tenantid", project_id.to_string())
                .body(Body::from("{}"))?,
        )
        .await?;
    assert_eq!(ok_resp.status(), StatusCode::OK);

    Ok(())
}
