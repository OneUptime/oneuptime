//! Regression tests for Audit Round 4 findings (`A4-T2-06`, `A4-T6-16`, `A4-T6-17`,
//! `A4-T8-02`..`A4-T8-10`, `A4-T8-13`).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::ai_rules::RuleEntity;
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::llm::{LLMProviderConfig, LlmType};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::remediation::approve_and_execute_suggestion_pg;
use ou_ai::store::{AiPipelineStore, PgAiPipelinesStore};
use ou_ai::toolbox::{
    BranchCommitResult, CodeWriteBackend, CommitToBranchRequest, OpenPullRequestRequest,
    OpenedPullRequestResult, PgClickHouseToolExecutor, ToolCallerContext,
};
use ou_ai::{apply_rules_to_new_record, ProjectBillingState};
use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use serde_json::{json, Map, Value};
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

#[derive(Debug, Default)]
struct CountingCodeHostTransport {
    requests: Arc<AtomicUsize>,
}

#[async_trait]
impl CodeHostTransport for CountingCodeHostTransport {
    async fn send(
        &self,
        _req: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        Ok(CodeHostHttpResponse::new(
            201,
            json!({
                "id": 999,
                "token": "glpat-minted-should-not-happen",
            })
            .to_string(),
            BTreeMap::new(),
        ))
    }
}

#[derive(Debug)]
struct CountingCodeWriteBackend {
    open_calls: Arc<AtomicUsize>,
}

#[async_trait]
impl CodeWriteBackend for CountingCodeWriteBackend {
    async fn open_pull_request(
        &self,
        request: OpenPullRequestRequest,
    ) -> Result<OpenedPullRequestResult, String> {
        let n = self.open_calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(OpenedPullRequestResult {
            pull_request_number: i64::try_from(n).unwrap_or(1) + 40,
            pull_request_url: format!(
                "https://github.com/{}/{}/pull/{}",
                request.organization_name,
                request.repository_name,
                n + 40
            ),
            branch_name: format!("oneuptime-ai/fix-{n}"),
            commit_sha: format!("deadbeef{n:04}"),
        })
    }

    async fn commit_to_branch(
        &self,
        _request: CommitToBranchRequest,
    ) -> Result<BranchCommitResult, String> {
        Err("commit_to_branch not expected in this test".to_string())
    }
}

#[tokio::test]
async fn a4_t6_16_open_pr_cap_counts_by_code_repository_id_not_org_repo_name() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _) = seed_project_and_user(&pool).await?;

    let runner_id = Uuid::new_v4();
    let runner_key = "runner-key-a4-t6-16-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "connectionStatus", "lastAlive", "canRunCodeFixes"
           )
           VALUES ($1, 1, $2, 'Code Runner', $3, $4, 'connected', NOW(), TRUE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("runner-{runner_id}"))
    .bind(runner_key)
    .execute(&pool)
    .await?;

    sqlx::query(r#"UPDATE "Project" SET "gitHubAppInstallationId" = 'inst-99' WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;

    let repo_a = Uuid::new_v4();
    let repo_b = Uuid::new_v4();
    for (repo_id, slug, cap) in [
        (repo_a, "repo-a", Some(1_i32)),
        (repo_b, "repo-b", Some(1_i32)),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "version", "projectId", "name", "slug",
                   "organizationName", "repositoryName", "repositoryHostedAt",
                   "gitHubAppInstallationId", "mainBranchName", "runnerId",
                   "maxOpenFixPullRequests"
               )
               VALUES ($1, 1, $2, $3, $3, 'Acme', 'API', 'GitHub', 'inst-99', 'main', $4, $5)"#,
        )
        .bind(repo_id)
        .bind(project_id)
        .bind(slug)
        .bind(runner_id)
        .bind(cap)
        .execute(&pool)
        .await?;
    }

    // Insert an open PR for repo_a with DIFFERENT casing ("acme"/"api") in repoOrganizationName/repoName.
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId",
               "title", "pullRequestState", "repoOrganizationName", "repoName"
           )
           VALUES ($1, 1, $2, $3, 'Mixed case PR', 'open', 'acme', 'api')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(repo_a)
    .execute(&pool)
    .await?;

    // Insert an open PR for repo_b with matching 'Acme'/'API' names, which must NOT count against repo_a.
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_service),
    ));

    assert_eq!(
        pg_store
            .count_open_pull_requests_for_code_repository(&repo_a.to_string())
            .await?,
        1
    );
    assert_eq!(
        pg_store
            .count_open_pull_requests_for_code_repository(&repo_b.to_string())
            .await?,
        0
    );

    // Run on repo_a hits cap (1 open of 1) despite lowercase repoOrganizationName/repoName.
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "aiAgentId", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixException', $3, $4)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(runner_id)
    .bind(repo_a)
    .execute(&pool)
    .await?;

    let state = Arc::new(AiState::new(test_provider()).with_store(pg_store));
    let app = build_app_pipelines_router(state);
    let (st, body) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": run_id,
            "codeRepositoryId": repo_a,
        }),
        &[],
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "body={body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap_or("")
            .contains("1 open of a maximum 1"),
        "cap must count by codeRepositoryId regardless of org/repo casing: {body}"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t6_17_gitlab_token_is_not_minted_when_repo_binding_or_cap_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, _) = seed_project_and_user(&pool).await?;

    let runner_id = Uuid::new_v4();
    let runner_key = "runner-key-a4-t6-17-0123456789abcdef";
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "connectionStatus", "lastAlive", "canRunCodeFixes"
           )
           VALUES ($1, 1, $2, 'GitLab Runner', $3, $4, 'connected', NOW(), TRUE)"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(format!("gl-runner-{runner_id}"))
    .bind(runner_key)
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let conn_id = Uuid::new_v4();
    let conn_row: Map<String, Value> = json!({
        "_id": conn_id.to_string(),
        "projectId": project_id.to_string(),
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example.test",
        "accountLogin": "oneuptime-bot",
        "credentials": json!({"token": "glpat-conn-secret", "username": "oneuptime-bot"}).to_string(),
        "isReachableFromServer": true,
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let conn_table = ou_db_pg::metadata::find_table("CodeRepositoryConnection")
        .ok_or("CodeRepositoryConnection table missing")?;
    pg_service
        .create(conn_table, conn_row, &InteractionProps::root(), Vec::new())
        .await?;

    let repo_asked = Uuid::new_v4();
    let repo_other = Uuid::new_v4();
    for (repo_id, slug, cap) in [
        (repo_asked, "gl-asked", Some(0_i32)),
        (repo_other, "gl-other", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CodeRepository" (
                   "_id", "version", "projectId", "name", "slug",
                   "organizationName", "repositoryName", "repositoryHostedAt",
                   "codeRepositoryConnectionId", "gitLabProjectId",
                   "mainBranchName", "runnerId", "maxOpenFixPullRequests"
               )
               VALUES ($1, 1, $2, $3, $3, 'acme', $3, 'GitLab', $4, '12345', 'main', $5, $6)"#,
        )
        .bind(repo_id)
        .bind(project_id)
        .bind(slug)
        .bind(conn_id)
        .bind(runner_id)
        .bind(cap)
        .execute(&pool)
        .await?;
    }

    let req_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "aiAgentId", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'CodeRequest', $3, $4)"#,
    )
    .bind(req_run)
    .bind(project_id)
    .bind(runner_id)
    .bind(repo_asked)
    .execute(&pool)
    .await?;

    let fix_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status",
               "codeFixTaskType", "aiAgentId", "codeRepositoryId"
           )
           VALUES ($1, 1, $2, 'CodeFix', 'Running', 'FixException', $3, $4)"#,
    )
    .bind(fix_run)
    .bind(project_id)
    .bind(runner_id)
    .bind(repo_asked)
    .execute(&pool)
    .await?;

    let pg_store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&pg_service),
    ));
    let transport_hits = Arc::new(AtomicUsize::new(0));
    let code_hosts = CodeHosts::new(
        Arc::clone(&pg_service),
        Arc::new(CountingCodeHostTransport {
            requests: Arc::clone(&transport_hits),
        }),
    )
    .with_private_addresses_blocked(false);

    let state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store)
            .with_code_hosts(code_hosts),
    );
    let app = build_app_pipelines_router(state);

    // 1. CodeRequest bound to repo_asked asking for token on repo_other -> rejected BEFORE GitLab mint.
    let (st_wrong, body_wrong) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": req_run,
            "codeRepositoryId": repo_other,
            "supportedCodeHosts": ["GitLab"],
            "codeFixCapabilities": ["serverOpensPullRequests"],
        }),
        &[],
    )
    .await?;
    assert_eq!(st_wrong, StatusCode::BAD_REQUEST, "body_wrong={body_wrong}");
    assert_eq!(
        transport_hits.load(Ordering::SeqCst),
        0,
        "must not call GitLab token mint API when CodeRequest targets wrong repository"
    );

    // 2. FixException on repo_asked where maxOpenFixPullRequests = 0 -> rejected BEFORE GitLab mint.
    let (st_cap, body_cap) = post_json(
        &app,
        "/api/ai-agent-data/get-repository-token",
        json!({
            "aiAgentId": runner_id,
            "aiAgentKey": runner_key,
            "taskId": fix_run,
            "codeRepositoryId": repo_asked,
            "supportedCodeHosts": ["GitLab"],
            "codeFixCapabilities": ["serverOpensPullRequests"],
        }),
        &[],
    )
    .await?;
    assert_eq!(st_cap, StatusCode::BAD_REQUEST, "body_cap={body_cap}");
    assert_eq!(
        transport_hits.load(Ordering::SeqCst),
        0,
        "must not call GitLab token mint API when OpenPullRequestCap rejects"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_06_open_code_pull_request_enforces_cap_and_records_pr_row() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt",
               "mainBranchName", "maxOpenFixPullRequests"
           )
           VALUES ($1, 1, $2, 'Checkout', 'checkout', 'acme', 'checkout', 'GitHub', 'main', 0)"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );

    let open_calls = Arc::new(AtomicUsize::new(0));
    let executor = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: None,
            allow_mutations: true,
            shared_report_of: None,
        },
    )
    .with_record_writer(Arc::clone(&pg_service), props)
    .with_code_writer(Arc::new(CountingCodeWriteBackend {
        open_calls: Arc::clone(&open_calls),
    }));

    let long_title = "T".repeat(130);
    let long_desc = "D".repeat(600);
    let mut args = Map::new();
    args.insert("repositoryId".to_string(), json!(repo_id.to_string()));
    args.insert("title".to_string(), json!(long_title));
    args.insert("description".to_string(), json!(long_desc));
    args.insert(
        "changes".to_string(),
        json!([{ "filePath": "src/fix.ts", "content": "export const ok = true;\n" }]),
    );

    // 1. maxOpenFixPullRequests = 0 -> paused; backend NOT called.
    let err_paused = executor
        .execute_observability_tool(&project_id.to_string(), "open_code_pull_request", &args)
        .await
        .err()
        .ok_or("expected paused cap error")?;
    assert!(
        err_paused.contains("Max Open Fix Pull Requests"),
        "{err_paused}"
    );
    assert_eq!(open_calls.load(Ordering::SeqCst), 0);

    // 2. Raise cap to 1 -> first PR succeeds and persists AIAgentTaskPullRequest row.
    sqlx::query(r#"UPDATE "CodeRepository" SET "maxOpenFixPullRequests" = 1 WHERE "_id" = $1"#)
        .bind(repo_id)
        .execute(&pool)
        .await?;
    let outcome = executor
        .execute_observability_tool(&project_id.to_string(), "open_code_pull_request", &args)
        .await
        .map_err(|e| format!("first PR failed: {e}"))?;
    assert!(outcome.success);
    assert_eq!(open_calls.load(Ordering::SeqCst), 1);

    let row: (
        Uuid,
        String,
        Option<String>,
        Option<i32>,
        String,
        Option<Uuid>,
    ) = sqlx::query_as(
        r#"SELECT "codeRepositoryId", "title", "description", "pullRequestNumber",
                  "pullRequestState", "createdByUserId"
           FROM "AIAgentTaskPullRequest"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.0, repo_id);
    assert_eq!(row.1.chars().count(), 100, "title truncated to 100 chars");
    assert_eq!(
        row.2.as_deref().map(|s| s.chars().count()),
        Some(500),
        "description truncated to 500 chars"
    );
    assert_eq!(row.3, Some(41));
    assert_eq!(row.4, "open");
    assert_eq!(row.5, Some(user_id));

    // 3. Second PR immediately hits the open cap (1 open of a maximum 1); backend NOT called again!
    let err_capped = executor
        .execute_observability_tool(&project_id.to_string(), "open_code_pull_request", &args)
        .await
        .err()
        .ok_or("expected cap reached error on second PR")?;
    assert!(
        err_capped.contains("1 open of a maximum 1"),
        "expected cap error, got: {err_capped}"
    );
    assert_eq!(open_calls.load(Ordering::SeqCst), 1);

    Ok(())
}
