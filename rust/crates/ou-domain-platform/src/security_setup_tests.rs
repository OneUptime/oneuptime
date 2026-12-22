use super::*;
use crate::pg_store::PgPlatformStore;
use crate::state::{
    CallerPrincipal, CredentialKind, InMemoryDataSourceExecutor, InMemoryHealthProbe,
    InMemoryOAuthProvider, PlatformConfig, PlatformDomainState, PlatformStore,
};
use axum::http::{HeaderMap, HeaderValue};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use std::collections::HashSet;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn build_headers(project_id: Uuid, user_id: Uuid, perms: Vec<UserPermission>) -> RequestHeaders {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str.to_ascii_lowercase(),
        UserTenantAccessPermission {
            permissions: perms.clone(),
            is_sso_sign_in_awaited: false,
        },
    );
    let perm_names: HashSet<String> = perms.iter().map(|p| p.permission.clone()).collect();
    let project_wide: HashSet<String> = perms
        .iter()
        .filter(|p| p.label_ids.is_empty())
        .map(|p| p.permission.clone())
        .collect();
    let principal = CallerPrincipal {
        kind: CredentialKind::HumanSession,
        user_id: Some(user_id.to_string()),
        user_name: Some("SetupTester".to_string()),
        project_id: Some(project_str.clone()),
        permissions: perm_names,
        project_wide_permissions: project_wide,
        blocked_permissions: HashSet::new(),
        label_blocked_permissions: HashSet::new(),
        is_project_member: true,
        is_master_admin: false,
        is_read_only: false,
    };
    let mut hdrs = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&project_str) {
        hdrs.insert("tenantid", v);
    }
    RequestHeaders::for_test(hdrs, Some(principal), props)
}

fn pg_state(
    pool: &PgPool,
    ch: Option<ClickHouseClient>,
    is_enterprise: bool,
) -> Arc<PlatformDomainState> {
    let config = PlatformConfig {
        is_enterprise_edition: is_enterprise,
        ..PlatformConfig::default()
    };
    let mut store = PgPlatformStore::new(pool.clone(), &config);
    if let Some(ch) = ch {
        store = store.with_clickhouse(ch);
    }
    Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store) as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
}

#[test]
fn bad_data_project_uuid_and_record_problem_cover_error_and_warn_branches() {
    let err = bad_data("missing field");
    assert!(matches!(
        err,
        PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            ..
        }
    ));

    let empty_props = InteractionProps::default();
    assert!(project_uuid(&empty_props).is_err());

    let mut result = TurnOnRecommendedResult::default();
    let pid = Uuid::new_v4();
    record_problem(
        &mut result,
        pid,
        "logs",
        "add",
        "",
        &DbError::Database("db down".to_string()),
    );
    record_problem(
        &mut result,
        pid,
        "rule",
        "turn-on",
        "Rule A",
        &DbError::NotAuthorized("denied".to_string()),
    );
    assert_eq!(result.problems.len(), 2);
    assert_eq!(result.problems[0].reason, "failed");
    assert_eq!(result.problems[1].reason, "not-allowed");
}

#[tokio::test]
async fn turn_on_recommended_covers_permission_problems_re_enable_enterprise_and_setup_test(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SecurityEventItemV1"]).await?);

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Setup Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("set-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'admin@setup.test', 'Admin', $2, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("adm-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    // Seed SecurityCaseStatus + SecurityCasePriority so CaseValues::read succeeds
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("st-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', $3, '#ea580c', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(format!("pr-{}", Uuid::new_v4().simple()))
    .execute(&pool)
    .await?;

    let state = pg_state(&pool, Some(ch), true);
    let service = service_of(&state, &pool);
    let all_opts = TurnOnRecommendedOptions {
        logs: true,
        detections: true,
        playbook: true,
    };

    // 1. Caller with NO permissions -> hits `check` record_problem across ALL 4 helpers!
    let nobody_hdrs = build_headers(project_id, user_id, Vec::new());
    let check_probs = handle_turn_on_recommended(&state, &nobody_hdrs, all_opts).await?;
    assert!(check_probs
        .problems
        .iter()
        .any(|p| p.part == "logs" && p.action == "check"));
    assert!(check_probs
        .problems
        .iter()
        .any(|p| p.part == "telemetry-sources" && p.action == "check"));
    assert!(check_probs
        .problems
        .iter()
        .any(|p| p.part == "rule" && p.action == "check"));
    assert!(check_probs
        .problems
        .iter()
        .any(|p| p.part == "playbook" && p.action == "check"));

    // 2. Caller with SecurityViewer (read-only) when NO rows exist -> hits `add` record_problem across ALL 4 helpers!
    let viewer_hdrs = build_headers(
        project_id,
        user_id,
        vec![UserPermission::allow("SecurityViewer")],
    );
    let add_probs = handle_turn_on_recommended(&state, &viewer_hdrs, all_opts).await?;
    assert!(add_probs
        .problems
        .iter()
        .any(|p| p.part == "logs" && p.action == "add"));
    assert!(add_probs
        .problems
        .iter()
        .any(|p| p.part == "telemetry-sources" && p.action == "add"));
    assert!(add_probs
        .problems
        .iter()
        .any(|p| p.part == "rule" && p.action == "add"));
    assert!(add_probs
        .problems
        .iter()
        .any(|p| p.part == "playbook" && p.action == "add"));

    // 3. Seed disabled SecurityLogSource, disabled SecurityTelemetrySource, disabled Enrich New Cases playbook,
    //    and disabled recommended DetectionRule -> SecurityViewer hits `turn-on` record_problem across ALL 4 helpers!
    let owner_hdrs = build_headers(
        project_id,
        user_id,
        vec![UserPermission::allow("ProjectOwner")],
    );
    let created = handle_turn_on_recommended(&state, &owner_hdrs, all_opts).await?;
    assert!(created.logs_turned_on);
    assert!(created.telemetry_sources_turned_on > 0);
    assert!(created.rules_added > 0);
    assert!(created.playbook_added);
    assert!(created.problems.is_empty());

    // Disable all 4 created rows so we can test both viewer `turn-on` refusal AND owner re-enable!
    sqlx::query(r#"UPDATE "SecurityLogSource" SET "isEnabled" = FALSE WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"UPDATE "SecurityTelemetrySource" SET "isEnabled" = FALSE WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "DetectionRule" SET "isEnabled" = FALSE WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "SecurityPlaybook" SET "isEnabled" = FALSE WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    let turn_on_probs = handle_turn_on_recommended(&state, &viewer_hdrs, all_opts).await?;
    assert!(turn_on_probs
        .problems
        .iter()
        .any(|p| p.part == "logs" && p.action == "turn-on"));
    assert!(turn_on_probs
        .problems
        .iter()
        .any(|p| p.part == "telemetry-sources" && p.action == "turn-on"));
    assert!(turn_on_probs
        .problems
        .iter()
        .any(|p| p.part == "rule" && p.action == "turn-on"));
    assert!(turn_on_probs
        .problems
        .iter()
        .any(|p| p.part == "playbook" && p.action == "turn-on"));

    // Owner re-enables everything cleanly!
    let reenabled = handle_turn_on_recommended(&state, &owner_hdrs, all_opts).await?;
    assert!(reenabled.logs_turned_on);
    assert!(reenabled.telemetry_sources_turned_on > 0);
    assert!(reenabled.rules_turned_on > 0);
    assert!(reenabled.playbook_turned_on);

    // 4. Direct call to turn_on_enrich_new_cases with closed pool for CaseValues::read error branch
    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let empty_project = Uuid::new_v4();
    let mut err_res = TurnOnRecommendedResult::default();
    turn_on_enrich_new_cases(
        &service,
        &dead_pool,
        empty_project,
        &InteractionProps::root(),
        &mut err_res,
    )
    .await;
    assert!(err_res
        .problems
        .iter()
        .any(|p| p.part == "playbook" && p.reason == "failed"));

    // 5. handle_setup_status (partial perms vs owner) and handle_setup_test (live PG + CH!)
    let viewer_status = handle_setup_status(&state, &viewer_hdrs).await?;
    assert!(viewer_status.logs_source_enabled);
    let owner_status = handle_setup_status(&state, &owner_hdrs).await?;
    assert!(owner_status.enabled_rules > 0);

    let test_run = handle_setup_test(&state, &owner_hdrs).await?;
    assert_eq!(test_run.events_sent, SETUP_TEST_EVENT_COUNT);

    Ok(())
}
