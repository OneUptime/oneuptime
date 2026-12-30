use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_base_api::auth::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

use crate::ask_ai::routes::{cancel_active_run, resume_from_inbox};
use crate::ask_ai::store::AskAiStore;
use crate::auto_remediation::approval::{fix_not_found, Approver, Decision, Person};
use crate::auto_remediation::command_plan::{
    CommandPlan, CommandStepType, PlanCommand, PolicyVerdict,
};
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::suggestion::Subject;
use crate::billing::{AiBilling, RechargeGuard};
use crate::code_task::{
    build_code_task_router, read_message, read_task_branch, read_task_message, CodeTaskApiState,
};
use crate::daily_usage::AiDailyUsageCounter;
use crate::evidence_for_viewer::{run_for_viewer, ViewerScopedToolExecutor};
use crate::insights_api::{build_insight_highlights, find_accessible_insight};
use crate::investigation_card::{
    assert_subject_readable, bad_data, database, displayed_run_id, investigation_wait,
    posted_report_of, refuse_while_product_off, row_uuid, subject_of_body, viewer, SubjectKind,
    TenantCheck,
};
use crate::llm::{LLMProviderConfig, LlmType};
use crate::pipelines::{build_app_pipelines_router, AiState};
use crate::report_text::{flatten_summary, summary_section};
use crate::store::pg::PgAiStore;
use crate::store::{AiInsightHighlightRow, PgAiPipelinesStore};
use crate::usage::AiUsage;
use crate::{LLMClient, ObservabilityToolExecutor};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn map_of(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    }
}

fn build_pg_state(
    pool: sqlx::PgPool,
    db: Arc<PgService>,
    auth: Arc<InMemoryAuthResolver>,
) -> AiState {
    let llm_client = Arc::new(LLMClient::new());
    let store = Arc::new(PgAiPipelinesStore::with_service(pool, db));
    AiState::over_store(default_provider(), llm_client, store).with_auth_resolver(auth)
}

async fn post_json(
    router: &Router,
    uri: &str,
    token: Option<&str>,
    api_key: Option<&str>,
    tenant: Option<Uuid>,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    if let Some(tok) = token {
        builder = builder.header("authorization", format!("Bearer {tok}"));
    }
    if let Some(key) = api_key {
        builder = builder.header("apikey", key);
    }
    if let Some(tid) = tenant {
        builder = builder.header("tenantid", tid.to_string());
    }
    let req = builder.body(Body::from(body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

fn make_user_props(
    project_id: Uuid,
    user_id: Uuid,
    permissions: Vec<UserPermission>,
    is_master_admin: bool,
) -> InteractionProps {
    let mut props = InteractionProps {
        user_type: UserType::User,
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        is_master_admin,
        ..InteractionProps::default()
    };
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn make_plan_command(
    sequence: i64,
    step_type: CommandStepType,
    cluster_id: Option<String>,
    resource_type: Option<AiResourceType>,
    resource_id: Option<String>,
) -> PlanCommand {
    PlanCommand {
        sequence,
        step_type,
        runner_id: Uuid::new_v4().to_string(),
        runner_name_snapshot: "agent".to_string(),
        kubernetes_cluster_id: cluster_id,
        kubernetes_cluster_name_snapshot: Some("prod-k8s".to_string()),
        kubectl_tier: None,
        resource_type,
        resource_id,
        resource_name_snapshot: Some("prod-db".to_string()),
        resource_command_tier: None,
        managed_as_code: None,
        command: "kubectl rollout restart deploy/api".to_string(),
        timeout_in_ms: 30_000,
        rationale: "fix".to_string(),
        expected_effect: "healthy".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::RequiresApproval,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        reach: None,
        dry_run: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    }
}

#[tokio::test]
async fn investigation_card_and_thread_routes_cover_card_verdict_evidence_try_again_now_and_chat(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // Pure helpers in investigation_card
    let _ = bad_data("invalid input");
    let sample_uuid = Uuid::new_v4();
    assert_eq!(
        row_uuid(Some(&json!(sample_uuid.to_string()))),
        Some(sample_uuid)
    );
    assert_eq!(
        row_uuid(Some(&json!({"value": sample_uuid.to_string()}))),
        Some(sample_uuid)
    );
    assert_eq!(row_uuid(Some(&json!(123))), None);
    assert_eq!(row_uuid(None), None);

    assert!(subject_of_body(&map_of(
        json!({"subjectType": "incident", "subjectId": sample_uuid.to_string()})
    ))
    .is_ok());
    assert!(subject_of_body(&map_of(
        json!({"subjectType": "alert", "subjectId": sample_uuid.to_string()})
    ))
    .is_ok());
    assert!(subject_of_body(&map_of(json!({"subjectType": "incident"}))).is_err());
    assert!(subject_of_body(&map_of(
        json!({"subjectType": "incident", "subjectId": "not-a-uuid"})
    ))
    .is_err());
    assert!(subject_of_body(&map_of(
        json!({"subjectType": "other", "subjectId": sample_uuid.to_string()})
    ))
    .is_err());

    assert!(displayed_run_id(&Map::new()).is_err());
    assert!(displayed_run_id(&map_of(json!({"aiRunId": "bad"}))).is_err());
    assert!(displayed_run_id(&map_of(json!({
        "aiRunId": sample_uuid.to_string(),
        "investigationRunId": Uuid::new_v4().to_string()
    })))
    .is_err());
    assert_eq!(
        displayed_run_id(&map_of(json!({"aiRunId": sample_uuid.to_string()}))).ok(),
        Some(sample_uuid)
    );
    assert_eq!(
        displayed_run_id(&map_of(
            json!({"investigationRunId": sample_uuid.to_string()})
        ))
        .ok(),
        Some(sample_uuid)
    );

    // database() on non-PG in-memory store -> error
    let mem_state = AiState::new(default_provider());
    assert!(database(&mem_state).is_err());

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let outsider_id = Uuid::new_v4();
    let now = Utc::now();

    for (pid, slug) in [(project_id, "ic-a"), (other_project_id, "ic-b")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "enableAutomaticIncidentInvestigation")
               VALUES ($1, 1, 'CardProj', $2, TRUE, TRUE)"#,
        )
        .bind(pid)
        .bind(format!("{slug}-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }
    for (uid, email, slug) in [
        (owner_id, "owner-ic@acme.com", "owner-ic"),
        (outsider_id, "outsider-ic@acme.com", "outsider-ic"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Firing', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let inc_waiting = Uuid::new_v4();
    let inc_completed = Uuid::new_v4();
    let inc_failed = Uuid::new_v4();
    let inc_running = Uuid::new_v4();
    let inc_other = Uuid::new_v4();
    let alert_completed = Uuid::new_v4();

    // Waiting incident with wait_until < 30s -> wait_minutes clamps to 1
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
               "aiInvestigationWaitUntil", "aiInvestigationDecision"
           ) VALUES ($1, $2, $2, 1, $3, 'Wait Inc', 'wait-inc', $4, $5, 1, $6, $7)"#,
    )
    .bind(inc_waiting)
    .bind(now)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .bind(now + Duration::seconds(10))
    .bind(json!({"outcome": "Skipped", "reason": "NoLlmProvider", "decidedAt": now.to_rfc3339()}))
    .execute(&pool)
    .await?;

    for (iid, num, slug) in [
        (inc_completed, 2, "comp-inc"),
        (inc_failed, 3, "fail-inc"),
        (inc_running, 4, "run-inc"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "title", "slug",
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
               ) VALUES ($1, $2, $2, 1, $3, 'Inc', $6, $4, $5, $7)"#,
        )
        .bind(iid)
        .bind(now)
        .bind(project_id)
        .bind(inc_state)
        .bind(inc_sev)
        .bind(slug)
        .bind(num)
        .execute(&pool)
        .await?;
    }

    // Foreign-project incident
    let other_inc_state = Uuid::new_v4();
    let other_inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created-b', '#ff0000', 1, TRUE)"#,
    )
    .bind(other_inc_state)
    .bind(other_project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1-b', '#ff0000', 1)"#,
    )
    .bind(other_inc_sev)
    .bind(other_project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, 1, $2, 'Other', 'other-inc', $3, $4, 1)"#,
    )
    .bind(inc_other)
    .bind(other_project_id)
    .bind(other_inc_state)
    .bind(other_inc_sev)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId", "alertNumber"
           ) VALUES ($1, $2, $2, 1, $3, 'Alert Comp', $4, $5, 1)"#,
    )
    .bind(alert_completed)
    .bind(now)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Seed IncidentFeed & AlertFeed reports
    let completed_run_id = Uuid::new_v4();
    let failed_run_id = Uuid::new_v4();
    let running_run_id = Uuid::new_v4();
    let alert_run_id = Uuid::new_v4();
    for (rid, inc, alert, status, summary) in [
        (
            completed_run_id,
            Some(inc_completed),
            None,
            "Completed",
            Some("## Root Cause\nConnection pool exhausted"),
        ),
        (failed_run_id, Some(inc_failed), None, "Failed", None),
        (running_run_id, Some(inc_running), None, "Running", None),
        (
            alert_run_id,
            None,
            Some(alert_completed),
            "Completed",
            Some("Alert root cause: high CPU"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status",
                   "triggeredByIncidentId", "triggeredByAlertId", "analysisTldr",
                   "startedAt", "completedAt"
               ) VALUES ($1, $2, $2, 1, $3, 'Investigation', $4, $5, $6, $7, $2, $2)"#,
        )
        .bind(rid)
        .bind(now)
        .bind(project_id)
        .bind(status)
        .bind(inc)
        .bind(alert)
        .bind(summary)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId", "aiRunId",
               "feedInfoInMarkdown", "incidentFeedEventType", "displayColor"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, '## Root Cause\nPool exhausted', 'RootCause', '#ff0000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(inc_completed)
    .bind(completed_run_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "alertId", "aiRunId",
               "feedInfoInMarkdown", "alertFeedEventType", "displayColor"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, '## Root Cause\nCPU pegged', 'RootCause', '#ff0000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(alert_completed)
    .bind(alert_run_id)
    .execute(&pool)
    .await?;

    // Seed AIRunEvent for evidence re-run
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "sequence", "eventType", "toolName", "toolArguments", "resultSummary"
           ) VALUES ($1, $2, $2, 1, $3, $4, 1, 'ToolCall', 'query_incidents', $5, $6)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(completed_run_id)
    .bind(json!({"limit": 5}))
    .bind(json!({"rowCount": 1}))
    .execute(&pool)
    .await?;

    // Verify investigation_wait & posted_report_of directly
    let wait = investigation_wait(&pool, SubjectKind::Incident, project_id, inc_waiting)
        .await?
        .ok_or("expected wait")?;
    assert_eq!(wait.wait_minutes, 1);
    assert!(
        investigation_wait(&pool, SubjectKind::Incident, project_id, Uuid::new_v4())
            .await?
            .is_none()
    );
    assert!(posted_report_of(
        &pool,
        SubjectKind::Incident,
        inc_completed,
        completed_run_id,
        None
    )
    .await?
    .is_some());
    assert!(posted_report_of(
        &pool,
        SubjectKind::Alert,
        alert_completed,
        alert_run_id,
        None
    )
    .await?
    .is_some());

    // Build AuthResolver + AiState
    let auth = Arc::new(InMemoryAuthResolver::new("p0-routes-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let outsider_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: outsider_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let state = build_pg_state(pool.clone(), Arc::clone(&db), Arc::clone(&auth));
    // viewer() checks: unauth, missing tenant (Member vs Scoped), non-member, valid
    let empty_headers = HeaderMap::new();
    assert!(
        viewer(&state, &empty_headers, &Map::new(), TenantCheck::Scoped)
            .await
            .is_err()
    );
    let mut owner_headers_no_tenant = HeaderMap::new();
    owner_headers_no_tenant.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {owner_tok}"))?,
    );
    assert!(viewer(
        &state,
        &owner_headers_no_tenant,
        &Map::new(),
        TenantCheck::Member
    )
    .await
    .is_err());
    assert!(viewer(
        &state,
        &owner_headers_no_tenant,
        &Map::new(),
        TenantCheck::Scoped
    )
    .await
    .is_err());
    let mut outsider_headers = HeaderMap::new();
    outsider_headers.insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {outsider_tok}"))?,
    );
    outsider_headers.insert("tenantid", HeaderValue::from_str(&project_id.to_string())?);
    assert!(viewer(
        &state,
        &outsider_headers,
        &Map::new(),
        TenantCheck::ScopedMember
    )
    .await
    .is_err());

    let mut owner_headers = owner_headers_no_tenant.clone();
    owner_headers.insert("tenantid", HeaderValue::from_str(&project_id.to_string())?);
    let ok_viewer = viewer(
        &state,
        &owner_headers,
        &Map::new(),
        TenantCheck::ScopedMember,
    )
    .await
    .map_err(|e| format!("{e:?}"))?;
    assert_subject_readable(&db, SubjectKind::Incident, inc_completed, &ok_viewer)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(
        assert_subject_readable(&db, SubjectKind::Incident, Uuid::new_v4(), &ok_viewer)
            .await
            .is_err()
    );
    assert!(
        assert_subject_readable(&db, SubjectKind::Incident, inc_other, &ok_viewer)
            .await
            .is_err()
    );

    // refuse_while_product_off: only "alerts" on -> incidents & AIChat refused!
    let state_alerts_only = build_pg_state(pool.clone(), Arc::clone(&db), Arc::clone(&auth))
        .with_server_products(ServerProducts::new(Arc::clone(&db), "alerts", false));
    assert!(refuse_while_product_off(
        &state_alerts_only,
        &map_of(json!({"subjectType": "incident"})),
        false
    )
    .await
    .is_err());
    assert!(refuse_while_product_off(
        &state_alerts_only,
        &map_of(json!({"incidentId": inc_completed.to_string()})),
        false
    )
    .await
    .is_err());
    assert!(refuse_while_product_off(
        &state_alerts_only,
        &map_of(json!({"subjectType": "alert"})),
        true
    )
    .await
    .is_err());
    assert!(refuse_while_product_off(
        &state_alerts_only,
        &map_of(json!({"subjectType": "alert"})),
        false
    )
    .await
    .is_ok());

    // Mount full router and exercise investigation_card + investigation_thread HTTP routes!
    let router = build_app_pipelines_router(Arc::new(state));

    // Card for incidents (waiting, completed, failed, running, unauth) and alert
    let (st, _) = post_json(
        &router,
        "/api/ai-investigation/incident",
        None,
        None,
        Some(project_id),
        json!({"incidentId": inc_completed.to_string()}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    for iid in [inc_waiting, inc_completed, inc_failed, inc_running] {
        let (st, body) = post_json(
            &router,
            "/api/ai-investigation/incident",
            Some(&owner_tok),
            None,
            Some(project_id),
            json!({"incidentId": iid.to_string()}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "incident card {iid}: {body}");
    }
    let (st, _) = post_json(
        &router,
        "/api/ai-investigation/alert",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"alertId": alert_completed.to_string()}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Verdict: invalid verdict, Confirmed, Rejected
    let (st, _) = post_json(
        &router,
        "/api/ai-investigation/verdict",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "verdict": "Maybe"}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    for v in ["Confirmed", "Rejected"] {
        let (st, _) = post_json(
            &router,
            "/api/ai-investigation/verdict",
            Some(&owner_tok),
            None,
            Some(project_id),
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "verdict": v}),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    // Evidence: unknown run + valid completed run
    let (st, _) = post_json(
        &router,
        "/api/ai-investigation/evidence",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": Uuid::new_v4().to_string(), "sequence": 1}),
    )
    .await?;
    assert!(st.is_client_error());

    let (st, _) = post_json(
        &router,
        "/api/ai-investigation/evidence",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "sequence": 1}),
    )
    .await?;
    assert!(st == StatusCode::OK || st.is_client_error());

    // Try again: no run (inc_waiting), running (inc_running), finished (inc_completed), failed (inc_failed)
    for iid in [inc_waiting, inc_running, inc_completed, inc_failed] {
        let _ = post_json(
            &router,
            "/api/ai-investigation/try-again",
            Some(&owner_tok),
            None,
            Some(project_id),
            json!({"subjectType": "incident", "subjectId": iid.to_string()}),
        )
        .await?;
    }

    // Investigate now: already investigated (inc_completed) & waiting (inc_waiting)
    for iid in [inc_completed, inc_waiting] {
        let _ = post_json(
            &router,
            "/api/ai-investigation/investigate-now",
            Some(&owner_tok),
            None,
            Some(project_id),
            json!({"subjectType": "incident", "subjectId": iid.to_string()}),
        )
        .await?;
    }

    // Conversation load + thread send/cancel/respond-to-approval for Incident & Alert
    let (st_conv, conv_body) = post_json(
        &router,
        "/api/ai-investigation/conversation",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string()}),
    )
    .await?;
    assert_eq!(st_conv, StatusCode::OK, "conv: {conv_body}");

    for (path, payload) in [
        (
            "/api/ai-investigation/conversation/send-message",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "message": "Why did pool exhaust?"}),
        ),
        (
            "/api/ai-investigation/conversation/send-message",
            json!({"subjectType": "alert", "subjectId": alert_completed.to_string(), "aiRunId": alert_run_id.to_string(), "message": ""}),
        ),
        (
            "/api/ai-investigation/conversation/cancel-run",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string()}),
        ),
        (
            "/api/ai-investigation/conversation/respond-to-approval",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "messageId": Uuid::new_v4().to_string(), "decisions": []}),
        ),
    ] {
        let _ = post_json(
            &router,
            path,
            Some(&owner_tok),
            None,
            Some(project_id),
            payload,
        )
        .await?;
    }

    Ok(())
}

#[tokio::test]
async fn insights_api_and_llm_connection_routes_cover_highlights_revert_test_and_read_now(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // Pure helpers: summary_section, flatten_summary, build_insight_highlights
    assert!(
        summary_section("## Summary\n- Pool hit 100%\n- Retries spiked\n## Details\nMore")
            .is_some()
    );
    assert!(summary_section("## TL;DR\nBad index on orders\n").is_some());
    assert!(summary_section("## Root Cause\nBad index on orders\n").is_none());
    assert!(flatten_summary(
        "**Bold** `code` [link](https://example.com)\n```sql\nSELECT 1\n```\n- Bullet one"
    )
    .is_some());
    assert!(flatten_summary("   \n\n  ").is_none());

    let now = Utc::now();
    let rows = vec![
        AiInsightHighlightRow {
            id: Uuid::new_v4().to_string(),
            title: "High DB Latency".to_string(),
            insight_type: "TraceLatencyRegression".to_string(),
            severity: "High".to_string(),
            telemetry_service_id: Some("svc-1".to_string()),
            resource_id: Some("svc-1".to_string()),
            service_name: Some("billing".to_string()),
            occurrence_count: Some(25),
            first_seen_at: Some(now - Duration::hours(2)),
            last_seen_at: Some(now),
            triage_summary_markdown: Some("## Summary\nSlow query in billing".to_string()),
        },
        AiInsightHighlightRow {
            id: Uuid::new_v4().to_string(),
            title: "Medium Spike".to_string(),
            insight_type: "ExceptionSpike".to_string(),
            severity: "Medium".to_string(),
            telemetry_service_id: Some("svc-1".to_string()),
            resource_id: Some("svc-1".to_string()),
            service_name: Some("billing".to_string()),
            occurrence_count: Some(12),
            first_seen_at: Some(now - Duration::hours(1)),
            last_seen_at: Some(now - Duration::minutes(5)),
            triage_summary_markdown: None,
        },
        AiInsightHighlightRow {
            id: Uuid::new_v4().to_string(),
            title: "Billing N+1".to_string(),
            insight_type: "SlowQuery".to_string(),
            severity: "Low".to_string(),
            telemetry_service_id: Some("svc-1".to_string()),
            resource_id: Some("svc-1".to_string()),
            service_name: Some("billing".to_string()),
            occurrence_count: Some(4),
            first_seen_at: Some(now - Duration::hours(3)),
            last_seen_at: Some(now - Duration::minutes(10)),
            triage_summary_markdown: None,
        },
        AiInsightHighlightRow {
            id: Uuid::new_v4().to_string(),
            title: "Checkout Info".to_string(),
            insight_type: "CustomType".to_string(),
            severity: "Unknown".to_string(),
            telemetry_service_id: Some("svc-2".to_string()),
            resource_id: Some("svc-2".to_string()),
            service_name: Some("checkout".to_string()),
            occurrence_count: Some(1),
            first_seen_at: None,
            last_seen_at: None,
            triage_summary_markdown: None,
        },
    ];
    let highlights = build_insight_highlights(now, &rows, true);
    assert_eq!(highlights["isPartial"], json!(true));
    assert_eq!(highlights["topService"]["name"], json!("billing"));

    let project_id = Uuid::new_v4();
    let other_project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    let sso_user_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    let deploy_insight_id = Uuid::new_v4();
    let conn_enabled = Uuid::new_v4();
    let conn_disabled = Uuid::new_v4();

    for (pid, slug) in [(project_id, "ins-a"), (other_project_id, "ins-b")] {
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'InsProj', $2)"#,
        )
        .bind(pid)
        .bind(format!("{slug}-{}", pid.simple()))
        .execute(&pool)
        .await?;
    }
    for (uid, email, slug) in [
        (owner_id, "ins-owner@acme.com", "ins-owner"),
        (viewer_id, "ins-viewer@acme.com", "ins-viewer"),
        (sso_user_id, "ins-sso@acme.com", "ins-sso"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(slug)
        .execute(&pool)
        .await?;
    }

    for (iid, itype, fp) in [
        (insight_id, "ExceptionSpike", "fp-exc-1"),
        (deploy_insight_id, "DeployRegression", "fp-dep-1"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "title",
                   "insightType", "severity", "status", "fingerprint", "detailMarkdown",
                   "firstSeenAt", "lastSeenAt"
               ) VALUES ($1, $2, $2, 1, $3, 'Insight', $4, 'High', 'Detected', $5, 'details', $2, $2)"#,
        )
        .bind(iid)
        .bind(now)
        .bind(project_id)
        .bind(itype)
        .bind(fp)
        .execute(&pool)
        .await?;
    }

    let conn_table = ou_db_pg::metadata::find_table("LlmObservabilityConnection")
        .ok_or("no LlmObservabilityConnection table")?;
    for (cid, name, enabled) in [
        (conn_enabled, "Cursor Prod", true),
        (conn_disabled, "Cursor Off", false),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "name": name,
                "provider": "cursor",
                "isEnabled": enabled,
                "config": "{}",
                "secrets": json!({"apiKey": "key_1234567890"}).to_string()
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }

    let auth = Arc::new(InMemoryAuthResolver::new("ins-routes-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let api_key_uuid = Uuid::new_v4();
    let api_key_str = api_key_uuid.to_string();
    auth.add_project_api_key(
        api_key_uuid,
        project_id.to_string(),
        Uuid::new_v4().to_string(),
        "test-api-key",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    auth.set_user_tenant_permissions(
        owner_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.set_user_tenant_permissions(
        viewer_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProject")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    auth.set_user_tenant_permissions(
        sso_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: true,
        },
        Vec::new(),
    );
    let owner_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let viewer_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: viewer_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let sso_tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: sso_user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let state = build_pg_state(pool.clone(), Arc::clone(&db), Arc::clone(&auth));
    // Direct find_accessible_insight checks
    let owner_props = make_user_props(
        project_id,
        owner_id,
        vec![UserPermission::allow("ProjectOwner")],
        false,
    );
    assert!(
        find_accessible_insight(&state, Some(&owner_props), &Map::new())
            .await
            .is_err()
    );
    assert!(find_accessible_insight(
        &state,
        Some(&owner_props),
        &map_of(json!({"insightId": "not-uuid", "projectId": project_id.to_string()}))
    )
    .await
    .is_err());
    assert!(find_accessible_insight(
        &state,
        Some(&owner_props),
        &map_of(
            json!({"insightId": insight_id.to_string(), "projectId": other_project_id.to_string()})
        )
    )
    .await
    .is_err());
    let found = find_accessible_insight(
        &state,
        Some(&owner_props),
        &map_of(json!({"insightId": insight_id.to_string(), "projectId": project_id.to_string()})),
    )
    .await?;
    assert_eq!(found.id, insight_id.to_string());

    let router = build_app_pipelines_router(Arc::new(state));

    // /api/ai-insight/highlights: API key -> 422, owner -> 200
    let (st, _) = post_json(
        &router,
        "/api/ai-insight/highlights",
        None,
        Some(&api_key_str),
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = post_json(
        &router,
        "/api/ai-insight/highlights",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // /api/ai-insight/deploy-regression-revert: non-DeployRegression -> 400; DeployRegression without code_tasks -> 500
    let (st, _) = post_json(
        &router,
        "/api/ai-insight/deploy-regression-revert",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"insightId": insight_id.to_string()}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = post_json(
        &router,
        "/api/ai-insight/deploy-regression-revert",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"insightId": deploy_insight_id.to_string()}),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // /api/llm-observability-connection/test: auth/SSO/permission/form-validation/saved-conn paths
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        None,
        Some(&api_key_str),
        Some(project_id),
        json!({"provider": "OpenAI"}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        Some(&sso_tok),
        None,
        Some(project_id),
        json!({"provider": "OpenAI"}),
    )
    .await?;
    assert_eq!(st, StatusCode::NOT_ACCEPTABLE);
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        Some(&viewer_tok),
        None,
        Some(project_id),
        json!({"provider": "OpenAI"}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"projectId": other_project_id.to_string(), "provider": "OpenAI"}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        Some(&owner_tok),
        None,
        None,
        json!({"provider": "OpenAI"}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Unknown provider & bad connectionId & invalid config -> Form error JSON (200)
    for body in [
        json!({"provider": "UnknownLlm"}),
        json!({"provider": "cursor", "connectionId": "not-a-uuid"}),
        json!({"provider": "cursor", "config": "not-json-object", "secrets": {}}),
        json!({"provider": "cursor", "config": {}, "secrets": "not-json-object"}),
    ] {
        let (st, resp) = post_json(
            &router,
            "/api/llm-observability-connection/test",
            Some(&owner_tok),
            None,
            Some(project_id),
            body,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "form error resp: {resp}");
    }

    // Saved connectionId merged with form overrides (no transport configured -> 500)
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/test",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"provider": "cursor", "connectionId": conn_enabled.to_string(), "config": {}, "secrets": {}}),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR);

    // /api/llm-observability-connection/{id}/read-now: bad UUID, missing, disabled, enabled
    let (st, _) = post_json(
        &router,
        "/api/llm-observability-connection/not-a-uuid/read-now",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = post_json(
        &router,
        &format!(
            "/api/llm-observability-connection/{}/read-now",
            Uuid::new_v4()
        ),
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let (st, _) = post_json(
        &router,
        &format!("/api/llm-observability-connection/{conn_disabled}/read-now"),
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, resp) = post_json(
        &router,
        &format!("/api/llm-observability-connection/{conn_enabled}/read-now"),
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({}),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "read-now: {resp}");
    assert_eq!(resp["queued"], json!(true));

    // Product-off checks for AIInsights & Llm
    let off_state = build_pg_state(pool.clone(), Arc::clone(&db), Arc::clone(&auth))
        .with_server_products(ServerProducts::new(Arc::clone(&db), "alerts", false));
    let off_router = build_app_pipelines_router(Arc::new(off_state));
    let (st, _) = post_json(
        &off_router,
        "/api/llm-observability-connection/test",
        Some(&owner_tok),
        None,
        Some(project_id),
        json!({"provider": "OpenAI"}),
    )
    .await?;
    assert!(st.is_client_error());

    Ok(())
}

#[tokio::test]
async fn ask_ai_routes_and_helpers_cover_cancel_resume_from_inbox_and_http_guards() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let conv_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'AskProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("ask-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ask@acme.com', 'Ask', 'ask')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title", "permissionMode")
           VALUES ($1, 1, $2, $3, 'My Chat', 'Act')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;

    let ask_store = AskAiStore::new(pool.clone());
    // cancel_active_run with no active run -> None
    assert!(cancel_active_run(&ask_store, project_id, conv_id, user_id)
        .await?
        .is_none());

    // Insert active run + message, then cancel_active_run -> Some((run_id, true))
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status", "conversationId")
           VALUES ($1, $2, $2, 1, $3, 'Chat', 'Running', $4)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(conv_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId", "userId",
               "aiRunId", "role", "status", "contentInMarkdown", "toolActions"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, $6, 'Assistant', 'WaitingForApproval', '', $7)"#,
    )
    .bind(msg_id)
    .bind(now)
    .bind(project_id)
    .bind(conv_id)
    .bind(user_id)
    .bind(run_id)
    .bind(json!([]))
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("ask-routes-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let props = make_user_props(
        project_id,
        user_id,
        vec![UserPermission::allow("ProjectOwner")],
        false,
    );

    let state = build_pg_state(pool.clone(), Arc::clone(&db), Arc::clone(&auth));
    // resume_from_inbox: missing message -> NotFound
    assert!(matches!(
        resume_from_inbox(
            &state,
            &props,
            (project_id, user_id),
            (Some(conv_id), Uuid::new_v4()),
            |_| Vec::new(),
        )
        .await,
        Err(DbError::NotFound(_))
    ));
    // Empty tool_actions -> BadData ("no actions waiting for approval")
    assert!(matches!(
        resume_from_inbox(
            &state,
            &props,
            (project_id, user_id),
            (Some(conv_id), msg_id),
            |_| Vec::new(),
        )
        .await,
        Err(DbError::BadData(_))
    ));
    // Add pending tool action while run is still Running (not WaitingForApproval) -> BadData
    sqlx::query(
        r#"UPDATE "AIConversationMessage" SET "toolActions" = $2 WHERE "_id" = $1"#,
    )
    .bind(msg_id)
    .bind(json!([{"id": "a1", "status": "Pending", "requiresApproval": true, "toolName": "create_monitor"}]))
    .execute(&pool)
    .await?;
    assert!(matches!(
        resume_from_inbox(
            &state,
            &props,
            (project_id, user_id),
            (Some(conv_id), msg_id),
            |_| Vec::new(),
        )
        .await,
        Err(DbError::BadData(_))
    ));
    // Move run to WaitingForApproval without LLM service configured -> ServiceUnavailable
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'WaitingForApproval' WHERE "_id" = $1"#)
        .bind(run_id)
        .execute(&pool)
        .await?;
    let state_without_llm = AiState::with_pipeline_store(
        Arc::new(LLMClient::new()),
        Arc::new(PgAiPipelinesStore::with_service(
            pool.clone(),
            Arc::clone(&db),
        )),
    )
    .with_auth_resolver(auth.clone());
    assert!(matches!(
        resume_from_inbox(
            &state_without_llm,
            &props,
            (project_id, user_id),
            (Some(conv_id), msg_id),
            |_| Vec::new(),
        )
        .await,
        Err(DbError::ServiceUnavailable(_))
    ));

    // Move back to Running and exercise cancel_active_run!
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Running' WHERE "_id" = $1"#)
        .bind(run_id)
        .execute(&pool)
        .await?;
    let cancelled = cancel_active_run(&ask_store, project_id, conv_id, user_id).await?;
    assert_eq!(cancelled, Some((run_id, true)));

    // Exercise HTTP routes on build_app_pipelines_router
    let router = build_app_pipelines_router(Arc::new(state));
    for (path, body) in [
        ("/api/ai-chat/send-message", json!({"message": ""})),
        (
            "/api/ai-chat/respond-to-approval",
            json!({"conversationId": conv_id.to_string(), "messageId": msg_id.to_string(), "decisions": []}),
        ),
        (
            "/api/ai-chat/cancel-run",
            json!({"conversationId": conv_id.to_string()}),
        ),
        (
            "/api/ai-chat/message-feedback",
            json!({"messageId": msg_id.to_string(), "feedback": "Helpful"}),
        ),
        (
            "/api/ai-chat/message-test-page",
            json!({"messageId": msg_id.to_string(), "url": "https://example.com"}),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({"conversationId": conv_id.to_string(), "title": "Renamed Chat"}),
        ),
    ] {
        let _ = post_json(&router, path, Some(&tok), None, Some(project_id), body).await?;
    }

    Ok(())
}

#[tokio::test]
async fn evidence_for_viewer_and_auto_remediation_approval_cover_rbac_and_place_validation(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let label_other = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let priv_inc = Uuid::new_v4();
    let priv_alert = Uuid::new_v4();
    let sug_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'EvProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ev-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ev@acme.com', 'Ev', 'ev')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1, 1, $2, 'Other', 'other', '#000000')"#,
    )
    .bind(label_other)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber", "isPrivate"
           ) VALUES ($1, 1, $2, 'Secret Inc', 'secret-inc', $3, $4, 1, TRUE)"#,
    )
    .bind(priv_inc)
    .bind(project_id)
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Firing', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId", "alertNumber", "isPrivate"
           ) VALUES ($1, 1, $2, 'Secret Alert', $3, $4, 1, TRUE)"#,
    )
    .bind(priv_alert)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "status", "executionMode", "suggestionType"
           ) VALUES ($1, 1, $2, 'Pending', 'Suggest', 'CommandPlan')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-k8s', 'prod-k8s', 'prod-k8s')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. evidence_for_viewer: ViewerScopedToolExecutor + run_for_viewer
    let owner_props = make_user_props(
        project_id,
        user_id,
        vec![UserPermission::allow("ProjectOwner")],
        false,
    );
    let blocked_props = make_user_props(
        project_id,
        user_id,
        vec![UserPermission {
            is_block_permission: true,
            ..UserPermission::allow("ReadAIRun")
        }],
        false,
    );
    let exec_owner = ViewerScopedToolExecutor::new(
        pool.clone(),
        Arc::clone(&db),
        None,
        None,
        owner_props.clone(),
        project_id,
    );
    assert!(format!("{exec_owner:?}").contains("ViewerScopedToolExecutor"));
    assert!(exec_owner
        .execute_observability_tool(&project_id.to_string(), "no_such_tool", &Map::new())
        .await
        .is_err());
    for (tool, args) in [
        ("get_ai_investigation", json!({})),
        ("query_incidents", json!({"limit": 5})),
        ("query_alerts", json!({"limit": 5})),
        ("query_change_events", json!({"limit": 5})),
        (
            "query_resource_telemetry",
            json!({"signal": "logs", "resourceType": "KubernetesCluster"}),
        ),
        (
            "query_resource_telemetry",
            json!({"signal": "traces", "resourceType": "UnknownResource"}),
        ),
        ("query_resource_telemetry", json!({"signal": "metrics"})),
    ] {
        let _ = exec_owner
            .execute_observability_tool(&project_id.to_string(), tool, &map_of(args))
            .await;
    }

    let exec_blocked = ViewerScopedToolExecutor::new(
        pool.clone(),
        Arc::clone(&db),
        None,
        None,
        blocked_props.clone(),
        project_id,
    );
    // The model is told which permission is missing.
    let refused = exec_blocked
        .execute_observability_tool(&project_id.to_string(), "get_ai_investigation", &Map::new())
        .await?;
    assert!(
        !refused.success
            && refused
                .text
                .contains(" It needs one of these permissions: Project Owner, "),
        "{refused:?}"
    );
    assert!(exec_blocked
        .execute_observability_tool(&project_id.to_string(), "query_change_events", &Map::new())
        .await
        .is_err());

    let auth = Arc::new(InMemoryAuthResolver::new("ev-secret"));
    let state = build_pg_state(pool.clone(), Arc::clone(&db), auth);
    assert!(run_for_viewer(
        &state,
        &db,
        &pool,
        &owner_props,
        project_id,
        "unknown_evidence_tool",
        &Map::new()
    )
    .await
    .is_err());
    let _ = run_for_viewer(
        &state,
        &db,
        &pool,
        &owner_props,
        project_id,
        "query_incidents",
        &map_of(json!({"limit": 5})),
    )
    .await;

    // 2. auto_remediation::approval: Approver & Person RBAC + Place validation
    assert!(fix_not_found("abc").contains("abc"));
    let anon = Approver::NotSignedIn(Some(user_id));
    assert_eq!(anon.user_id()?, Some(user_id));
    anon.assert_may_approve(project_id, sug_id, None).await?;
    let empty_plan = CommandPlan {
        commands: Vec::new(),
        execution_status: None,
        execution_started_at: None,
        execution_completed_at: None,
        rollback_status: None,
        rollback_heartbeat_at: None,
        telemetry_verification_baseline: None,
    };
    anon.assert_may_change_what(project_id, &empty_plan).await?;

    // Person without user_id -> BadData
    let no_uid_props = InteractionProps::default();
    let approver_no_uid = Approver::Person(Person {
        service: &db,
        props: &no_uid_props,
    });
    assert!(matches!(
        approver_no_uid.user_id(),
        Err(DbError::BadData(_))
    ));

    // Root person approves existing suggestion, missing suggestion -> NotFound
    let root_props = InteractionProps::root();
    let root_person = Person {
        service: &db,
        props: &root_props,
    };
    assert!(matches!(
        root_person
            .assert_may_decide(Decision::Approve, project_id, Uuid::new_v4(), None)
            .await,
        Err(DbError::NotFound(_))
    ));
    root_person
        .assert_may_decide(Decision::Approve, project_id, sug_id, None)
        .await?;

    // Person with ProjectMember (in RUNBOOK_RUN_PERMISSIONS) -> Ok for non-private subject;
    // blocked when ProjectMember is blocked on CreateRunbookExecution or private subject!
    let read_only_props = make_user_props(
        project_id,
        user_id,
        vec![UserPermission::allow("ProjectMember")],
        false,
    );
    let read_only_person = Person {
        service: &db,
        props: &read_only_props,
    };
    read_only_person
        .assert_may_decide(Decision::Approve, project_id, sug_id, None)
        .await?;
    read_only_person
        .assert_may_decide(Decision::Dismiss, project_id, sug_id, None)
        .await?;

    // Label-scoped user with CreateRunbookExecution on another label -> blocked on private Incident & private Alert!
    let scoped_props = make_user_props(
        project_id,
        user_id,
        vec![
            UserPermission::allow("ProjectMember"),
            UserPermission {
                label_ids: vec![label_other.to_string()],
                ..UserPermission::allow("CreateRunbookExecution")
            },
        ],
        false,
    );
    let scoped_person = Person {
        service: &db,
        props: &scoped_props,
    };
    assert!(matches!(
        scoped_person
            .assert_may_decide(
                Decision::Approve,
                project_id,
                sug_id,
                Some(Subject::Incident(priv_inc))
            )
            .await,
        Err(DbError::NotAuthorized(_))
    ));
    assert!(matches!(
        scoped_person
            .assert_may_decide(
                Decision::Dismiss,
                project_id,
                sug_id,
                Some(Subject::Alert(priv_alert))
            )
            .await,
        Err(DbError::NotAuthorized(_))
    ));

    // assert_may_change_what: missing cluster_id, missing resource_type, Bash/Ssh skip, duplicate cluster dedup, unauthorized edit
    let bad_k8s_plan = CommandPlan {
        commands: vec![make_plan_command(
            1,
            CommandStepType::Kubectl,
            None,
            None,
            None,
        )],
        ..empty_plan.clone()
    };
    assert!(matches!(
        scoped_person
            .assert_may_change_what(project_id, &bad_k8s_plan)
            .await,
        Err(DbError::BadData(_))
    ));
    let bad_res_plan = CommandPlan {
        commands: vec![make_plan_command(
            1,
            CommandStepType::ResourceCommand,
            None,
            None,
            None,
        )],
        ..empty_plan.clone()
    };
    assert!(matches!(
        scoped_person
            .assert_may_change_what(project_id, &bad_res_plan)
            .await,
        Err(DbError::BadData(_))
    ));
    let bash_only_plan = CommandPlan {
        commands: vec![
            make_plan_command(1, CommandStepType::Bash, None, None, None),
            make_plan_command(2, CommandStepType::Ssh, None, None, None),
        ],
        ..empty_plan.clone()
    };
    scoped_person
        .assert_may_change_what(project_id, &bash_only_plan)
        .await?;

    let k8s_plan = CommandPlan {
        commands: vec![
            make_plan_command(
                1,
                CommandStepType::Kubectl,
                Some(cluster_id.to_string()),
                None,
                None,
            ),
            make_plan_command(
                2,
                CommandStepType::Kubectl,
                Some(cluster_id.to_string()),
                None,
                None,
            ),
        ],
        ..empty_plan.clone()
    };
    // Root passes; viewer without EditKubernetesCluster is refused!
    let no_edit_props = make_user_props(
        project_id,
        user_id,
        vec![UserPermission::allow("ReadProject")],
        false,
    );
    let no_edit_person = Person {
        service: &db,
        props: &no_edit_props,
    };
    root_person
        .assert_may_change_what(project_id, &k8s_plan)
        .await?;
    assert!(matches!(
        no_edit_person
            .assert_may_change_what(project_id, &k8s_plan)
            .await,
        Err(DbError::NotAuthorized(_))
    ));

    let aws_plan = CommandPlan {
        commands: vec![make_plan_command(
            1,
            CommandStepType::ResourceCommand,
            None,
            Some(AiResourceType::AwsAccount),
            Some(Uuid::new_v4().to_string()),
        )],
        ..empty_plan
    };
    assert!(matches!(
        no_edit_person
            .assert_may_change_what(project_id, &aws_plan)
            .await,
        Err(DbError::NotAuthorized(_))
    ));

    Ok(())
}

#[tokio::test]
async fn code_task_writes_and_routes_cover_parsers_and_write_guards() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));

    // Pure code_task::writes helpers
    assert!(read_message(None).is_err());
    assert!(read_message(Some(&json!("   "))).is_err());
    assert!(read_message(Some(&json!(42))).is_err());
    assert_eq!(
        read_message(Some(&json!("  Fix timeout  ")))?,
        "Fix timeout"
    );
    assert_eq!(
        read_task_message(Some(&json!("Fix timeout")))?,
        "Fix timeout"
    );
    assert_eq!(read_task_branch(None)?, None);
    assert_eq!(read_task_branch(Some(&json!("  ")))?, None);
    assert_eq!(
        read_task_branch(Some(&json!("feature/fix-1")))?,
        Some("feature/fix-1".to_string())
    );
    assert!(read_task_branch(Some(&json!("bad..branch"))).is_err());

    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi") VALUES ($1, 1, 'CTProj', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("ct-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'ct@acme.com', 'CT', 'ct')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName"
           ) VALUES ($1, 1, $2, 'api', 'api', 'GitHub', 'acme', 'api', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "codeRepositoryId",
               "title", "runType", "status", "codeFixTaskType"
           ) VALUES ($1, 1, $2, $3, 'Fix bug', 'CodeFix', 'Completed', 'FixException')"#,
    )
    .bind(task_id)
    .bind(project_id)
    .bind(repo_id)
    .execute(&pool)
    .await?;

    let auth = Arc::new(InMemoryAuthResolver::new("ct-routes-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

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
    let ct_state = Arc::new(CodeTaskApiState::new(
        auth,
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));
    let router = build_code_task_router(ct_state);

    // Exercise code_task routes & writes guards
    for (path, body) in [
        ("/code-task/repositories", json!({})),
        ("/code-task/list", json!({})),
        ("/code-task/summaries", json!({})),
        (&format!("/code-task/get/{task_id}"), json!({})),
        (&format!("/code-task/turns/{task_id}"), json!({})),
        (&format!("/code-task/progress/{task_id}"), json!({})),
        ("/code-task/create", json!({"repositoryId": "bad"})),
        ("/code-task/retry-many", json!({"taskIds": []})),
        (
            "/code-task/retry-many",
            json!({"taskIds": [Uuid::new_v4().to_string()]}),
        ),
        (
            &format!("/code-task/reply/{task_id}"),
            json!({"message": ""}),
        ),
        (&format!("/code-task/retry/{task_id}"), json!({})),
        (&format!("/code-task/stop/{task_id}"), json!({})),
        (&format!("/code-task/review-again/{task_id}"), json!({})),
        (
            &format!("/code-task/review-pull-request/{repo_id}"),
            json!({"pullRequestNumber": 0}),
        ),
    ] {
        let _ = post_json(&router, path, Some(&tok), None, Some(project_id), body).await?;
    }

    Ok(())
}
