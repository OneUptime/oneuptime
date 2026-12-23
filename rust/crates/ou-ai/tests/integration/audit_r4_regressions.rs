//! Regression tests for Audit Round 4 findings (`A4-T2-06`, `A4-T6-16`, `A4-T6-17`,
//! `A4-T8-02`..`A4-T8-10`, `A4-T8-13`).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::llm::{LLMProviderConfig, LlmType};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::remediation::approve_and_execute_suggestion_pg;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::{apply_rules_to_new_record, ProjectBillingState};
use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const AUTH_SECRET: &str = "audit-r4-test-secret";

fn test_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: Some("http://127.0.0.1:9/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    }
}

fn make_auth(
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
    let auth = Arc::new(InMemoryAuthResolver::new(AUTH_SECRET));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    Ok((auth, token))
}

async fn post_json(
    app: &axum::Router,
    uri: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, *v);
    }
    let resp = app
        .clone()
        .oneshot(req.body(Body::from(body.to_string()))?)
        .await?;
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
    let json = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes).to_string() }));
    Ok((status, json))
}

async fn seed_project_and_user(pool: &PgPool) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let email = format!("audit-{user_id}@example.com");
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $2, 'Audit Tester')"#,
    )
    .bind(user_id)
    .bind(&email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug", "enableAi", "enableAiInsights",
               "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation"
           )
           VALUES ($1, 1, 'Audit R4 Project', $2, TRUE, TRUE, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("audit-r4-{project_id}"))
    .execute(pool)
    .await?;
    Ok((project_id, user_id))
}

#[tokio::test]
async fn a4_t2_06_apply_rules_to_new_record_skips_resolved_incidents_and_alerts() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _) = seed_project_and_user(&pool).await?;

    let inc_state_created = Uuid::new_v4();
    let inc_state_resolved = Uuid::new_v4();
    let inc_state_closed = Uuid::new_v4();
    for (id, name, order, is_created, is_resolved) in [
        (inc_state_created, "Investigating", 1, true, false),
        (inc_state_resolved, "Resolved", 2, false, true),
        (inc_state_closed, "Closed", 3, false, false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentState" (
                   "_id", "version", "projectId", "name", "slug", "color", "order",
                   "isCreatedState", "isResolvedState"
               )
               VALUES ($1, 1, $2, $3, $4, '#ff0000', $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(format!("{name}-{id}"))
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(&pool)
        .await?;
    }

    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{inc_sev}"))
    .execute(&pool)
    .await?;

    let alert_state_created = Uuid::new_v4();
    let alert_state_resolved = Uuid::new_v4();
    for (id, name, order, is_created, is_resolved) in [
        (alert_state_created, "Triggered", 1, true, false),
        (alert_state_resolved, "Resolved", 2, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" (
                   "_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isResolvedState"
               )
               VALUES ($1, 1, $2, $3, '#ff0000', $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(name)
        .bind(order)
        .bind(is_created)
        .bind(is_resolved)
        .execute(&pool)
        .await?;
    }

    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{alert_sev}"))
    .execute(&pool)
    .await?;

    let inc_resolved = Uuid::new_v4();
    let inc_closed = Uuid::new_v4();
    let inc_open = Uuid::new_v4();
    for (num, (id, state_id)) in [
        (inc_resolved, inc_state_resolved),
        (inc_closed, inc_state_closed),
        (inc_open, inc_state_created),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "version", "projectId", "title", "slug", "incidentNumber",
                   "currentIncidentStateId", "incidentSeverityId"
               )
               VALUES ($1, 1, $2, 'Test Incident', $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("inc-{id}"))
        .bind(i32::try_from(num + 1).unwrap_or(1))
        .bind(state_id)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
    }

    let alert_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "alertNumber",
               "currentAlertStateId", "alertSeverityId"
           )
           VALUES ($1, 1, $2, 'Test Resolved Alert', 1, $3, $4)"#,
    )
    .bind(alert_resolved)
    .bind(project_id)
    .bind(alert_state_resolved)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Resolved & post-resolved ("Closed", order >= resolved order) incidents and resolved alerts
    // must all skip auto-remediation completely, whether investigation was queued or not.
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_resolved, false).await?;
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_resolved, true).await?;
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_closed, false).await?;
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Alert, alert_resolved, false).await?;

    let skipped_decisions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationDecision"
           WHERE "projectId" = $1 AND ("incidentId" IN ($2, $3) OR "alertId" = $4)"#,
    )
    .bind(project_id)
    .bind(inc_resolved)
    .bind(inc_closed)
    .bind(alert_resolved)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        skipped_decisions, 0,
        "resolved/closed records must not record AutoRemediationDecision"
    );

    // Ongoing incident STILL evaluates auto-remediation rules normally.
    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_open, false).await?;
    let open_decisions: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationDecision" WHERE "incidentId" = $1"#,
    )
    .bind(inc_open)
    .fetch_one(&pool)
    .await?;
    assert_eq!(open_decisions, 1);

    Ok(())
}

#[tokio::test]
async fn a4_t8_03_triage_try_again_refuses_read_only_credential() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let llm_provider_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "modelName", "apiKey"
           )
           VALUES ($1, 1, $2, 'Test LLM', $3, 'OpenAI', 'gpt-4o-mini', 'sk-test')"#,
    )
    .bind(llm_provider_id)
    .bind(project_id)
    .bind(format!("llm-{llm_provider_id}"))
    .execute(&pool)
    .await?;

    let failed_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "llmProviderId"
           )
           VALUES ($1, 1, $2, 'InsightTriage', 'Error', $3)"#,
    )
    .bind(failed_run_id)
    .bind(project_id)
    .bind(llm_provider_id)
    .execute(&pool)
    .await?;

    let insight_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "title", "detailMarkdown",
               "severity", "status", "fingerprint", "firstSeenAt", "lastSeenAt", "triageAiRunId"
           )
           VALUES ($1, 1, $2, 'LatencyRegression', 'Slow API', 'P99 jumped', 'High', 'Open', 'fp-ro', NOW(), NOW(), $3)"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(failed_run_id)
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_service),
    ));
    let (auth, writable_token) = make_auth(project_id, user_id)?;
    auth.add_mcp_token(
        "ro-triage-token",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-ro".to_string(),
            client_name: "Read-Only MCP".to_string(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            can_write: false,
        },
    );
    let state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store)
            .with_auth_resolver(auth),
    );
    state.register_project(project_id.to_string(), 10_000);
    let app = build_app_pipelines_router(state);

    let pid_str = project_id.to_string();
    let (ro_status, ro_body) = post_json(
        &app,
        "/api/ai-insight/triage-try-again",
        json!({ "insightId": insight_id }),
        &[
            ("x-oneuptime-mcp-delegation", "ro-triage-token"),
            ("tenantid", &pid_str),
        ],
    )
    .await?;
    assert_eq!(ro_status, StatusCode::FORBIDDEN, "ro_body={ro_body}");

    let runs_after_ro: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        runs_after_ro, 1,
        "read-only credential must not queue AIRun"
    );

    let bearer = format!("Bearer {writable_token}");
    let (ok_status, ok_body) = post_json(
        &app,
        "/api/ai-insight/triage-try-again",
        json!({ "insightId": insight_id }),
        &[("authorization", &bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(ok_status, StatusCode::OK, "ok_body={ok_body}");
    assert!(ok_body["runId"].is_string());

    Ok(())
}

#[tokio::test]
async fn a4_t8_04_round_try_again_enforces_ai_gate_and_rolls_back_on_queue_failure() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let inc_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState"
           )
           VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .bind(format!("st-{inc_state}"))
    .execute(&pool)
    .await?;
    let inc_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', $3, '#ff0000', 1)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("sev-{inc_sev}"))
    .execute(&pool)
    .await?;
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug", "incidentNumber",
               "currentIncidentStateId", "incidentSeverityId"
           )
           VALUES ($1, 1, $2, 'Retry Incident', $3, 1, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{inc_id}"))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let prior_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "triggeredByIncidentId"
           )
           VALUES ($1, 1, $2, 'RemediationExecution', 'Error', $3)"#,
    )
    .bind(prior_run)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    let sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "incidentId", "aiRunId",
               "status", "executionMode", "suggestionType", "rationaleMarkdown"
           )
           VALUES ($1, 1, $2, $3, $4, 'NoneApplicable', 'Suggest', 'CommandPlan', 'Previous reason')"#,
    )
    .bind(sugg_id)
    .bind(project_id)
    .bind(inc_id)
    .bind(prior_run)
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_service),
    ));
    let (auth, token) = make_auth(project_id, user_id)?;
    let pid_str = project_id.to_string();
    let bearer = format!("Bearer {token}");
    let hdrs = [("authorization", bearer.as_str()), ("tenantid", &pid_str)];

    // 1. Project AI disabled in billing state -> rejected BEFORE mutating suggestion or inserting AIRun.
    let disabled_state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store.clone())
            .with_auth_resolver(auth.clone()),
    );
    let mut disabled_billing = ProjectBillingState::enabled(pid_str.clone(), 10_000);
    disabled_billing.enable_ai = false;
    disabled_state.billing.upsert_project(disabled_billing);
    let disabled_app = build_app_pipelines_router(disabled_state);
    let (st_dis, body_dis) = post_json(
        &disabled_app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        &hdrs,
    )
    .await?;
    assert_eq!(st_dis, StatusCode::BAD_REQUEST, "body_dis={body_dis}");
    let status_after_dis: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(sugg_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_after_dis, "NoneApplicable");

    // 2. Enabled project, but `ou_jobs` enqueue fails -> returns 500 AND rolls back suggestion + AIRun.
    let jobs = ou_jobs::PgJobQueue::new(pool.clone());
    jobs.ensure_schema().await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_test_ou_jobs_insert() RETURNS trigger AS $$
           BEGIN
               IF NEW.queue = 'AIInvestigation' THEN
                   RAISE EXCEPTION 'simulated ou_jobs enqueue failure';
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_fail_test_ou_jobs_insert
           BEFORE INSERT ON "ou_jobs"
           FOR EACH ROW EXECUTE FUNCTION fail_test_ou_jobs_insert()"#,
    )
    .execute(&pool)
    .await?;

    let enabled_state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store)
            .with_auth_resolver(auth),
    );
    enabled_state.register_project(pid_str.clone(), 10_000);
    let enabled_app = build_app_pipelines_router(enabled_state);

    let (st_qerr, body_qerr) = post_json(
        &enabled_app,
        "/api/auto-remediation/round-try-again",
        json!({ "projectId": project_id, "suggestionId": sugg_id }),
        &hdrs,
    )
    .await?;
    assert_eq!(
        st_qerr,
        StatusCode::INTERNAL_SERVER_ERROR,
        "body_qerr={body_qerr}"
    );

    let (restored_status, restored_run, restored_rationale): (
        String,
        Option<Uuid>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT "status", "aiRunId", "rationaleMarkdown"
           FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#,
    )
    .bind(sugg_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(restored_status, "NoneApplicable");
    assert_eq!(restored_run, Some(prior_run));
    assert_eq!(restored_rationale.as_deref(), Some("Previous reason"));

    let total_runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        total_runs, 1,
        "failed enqueue must delete newly inserted Queued AIRun"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_05_server_products_enforced_on_first_responder_insights_and_remediation_try_again(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _) = seed_project_and_user(&pool).await?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_service),
    ));
    let make_app = |enabled_products: &str| {
        let state = Arc::new(
            AiState::new(test_provider())
                .with_store(pg_store.clone())
                .with_server_products(ServerProducts::new(
                    Arc::clone(&pg_service),
                    enabled_products,
                    false,
                )),
        );
        state.register_project(project_id.to_string(), 10_000);
        build_app_pipelines_router(state)
    };

    let fake_id = Uuid::new_v4();

    // 1. /ai-first-responder/page-now requires OnCall + (Incidents | Alerts).
    let app_no_oncall = make_app("incidents,alerts");
    let (st, body) = post_json(
        &app_no_oncall,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": fake_id }),
        &[],
    )
    .await?;
    assert!(
        st.is_client_error(),
        "expected product refusal, got {st}: {body}"
    );

    let app_oncall_no_incidents = make_app("on-call,alerts");
    let (st, body) = post_json(
        &app_oncall_no_incidents,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "incidentId": fake_id }),
        &[],
    )
    .await?;
    assert!(
        st.is_client_error(),
        "expected incidents off refusal, got {st}: {body}"
    );

    let app_oncall_no_alerts = make_app("on-call,incidents");
    let (st, body) = post_json(
        &app_oncall_no_alerts,
        "/api/ai-first-responder/page-now",
        json!({ "projectId": project_id, "alertId": fake_id }),
        &[],
    )
    .await?;
    assert!(
        st.is_client_error(),
        "expected alerts off refusal, got {st}: {body}"
    );

    // 2. AI Insight routes require AIInsights.
    let app_no_ai_insights = make_app("incidents,alerts,on-call");
    for (path, payload) in [
        (
            "/api/ai-insight/verdict",
            json!({ "insightId": fake_id, "verdict": "Confirmed" }),
        ),
        ("/api/ai-insight/resolve", json!({ "insightId": fake_id })),
        ("/api/ai-insight/reopen", json!({ "insightId": fake_id })),
        (
            "/api/ai-insight/triage-run",
            json!({ "insightId": fake_id }),
        ),
    ] {
        let (st, body) = post_json(&app_no_ai_insights, path, payload, &[]).await?;
        assert!(
            st.is_client_error(),
            "expected AIInsights off refusal on {path}, got {st}: {body}"
        );
    }

    // 3. /auto-remediation/try-again requires Incidents or Alerts.
    let (st, body) = post_json(
        &app_oncall_no_incidents,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "incidentId": fake_id }),
        &[],
    )
    .await?;
    assert!(
        st.is_client_error(),
        "expected incidents off refusal, got {st}: {body}"
    );

    let (st, body) = post_json(
        &app_oncall_no_alerts,
        "/api/auto-remediation/try-again",
        json!({ "projectId": project_id, "alertId": fake_id }),
        &[],
    )
    .await?;
    assert!(
        st.is_client_error(),
        "expected alerts off refusal, got {st}: {body}"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_13_approve_runbook_logs_best_effort_when_execution_id_persist_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let runbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", "version", "projectId", "name", "slug", "isEnabled", "steps")
           VALUES ($1, 1, $2, 'Restart API', $3, TRUE, $4)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("rb-{runbook_id}"))
    .bind(json!([{"id": "s1", "title": "Restart", "type": "Manual", "order": 1}]))
    .execute(&pool)
    .await?;

    let sugg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" (
               "_id", "version", "projectId", "runbookId", "runbookNameSnapshot",
               "status", "executionMode", "suggestionType"
           )
           VALUES ($1, 1, $2, $3, 'Restart API', 'Suggested', 'Suggest', 'Runbook')"#,
    )
    .bind(sugg_id)
    .bind(project_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    // Reject only the follow-up UPDATE persisting runbookExecutionId to exercise the error log path.
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_runbook_exec_id_persist() RETURNS trigger AS $$
           BEGIN
               IF NEW."runbookExecutionId" IS NOT NULL AND OLD."runbookExecutionId" IS NULL THEN
                   RAISE EXCEPTION 'simulated runbookExecutionId persist failure';
               END IF;
               RETURN NEW;
           END;
           $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_fail_runbook_exec_id_persist
           BEFORE UPDATE ON "AutoRemediationSuggestion"
           FOR EACH ROW EXECUTE FUNCTION fail_runbook_exec_id_persist()"#,
    )
    .execute(&pool)
    .await?;

    let outcome = approve_and_execute_suggestion_pg(
        &pool,
        project_id,
        sugg_id,
        Approver::NotSignedIn(Some(user_id)),
        None,
        None,
        "Dashboard",
    )
    .await
    .map_err(|(st, msg)| format!("unexpected error {st}: {msg}"))?;
    assert_eq!(outcome.status, "Approved");
    assert!(outcome.runbook_execution_id.is_some());

    Ok(())
}
