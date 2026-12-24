//! Regression tests for Audit Round 4 findings (`A4-T2-06`, `A4-T6-16`, `A4-T6-17`,
//! `A4-T8-02`..`A4-T8-10`, `A4-T8-13`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::ai_rules::RuleEntity;
use ou_ai::ask_ai::actions::{ask_ai_action, PermissionMode};
use ou_ai::ask_ai::page_context::RequestedPageContext;
use ou_ai::ask_ai::page_infrastructure::{
    INFRASTRUCTURE_OUT_OF_VIEW_SECTION, PAGE_INFRASTRUCTURE_SECTION_HEADING,
};
use ou_ai::ask_ai::records_seen::{workflow_record_seen, WORKFLOW_DRAFT_PROPOSED_ON_KEY};
use ou_ai::ask_ai::store::{AskAiStore, FinishedAnswer, RunCounts};
use ou_ai::ask_ai::turn::{run_turn, ActionDeps, TurnDeps, TurnRequest, CHAT_TITLE_FEATURE};
use ou_ai::auto_remediation::approval::Approver;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::llm::{LLMProviderConfig, LLMToolCall, LlmType, StopReason};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::remediation::approve_and_execute_suggestion_pg;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::setup_actions::plan_limits::PlanLimits;
use ou_ai::setup_actions::SetupActionContext;
use ou_ai::store::{AiPipelineStore, LlmLogRecord, LlmLogStatus, PgAiPipelinesStore};
use ou_ai::toolbox::{
    ApproveDataSecurityProposalRequest, BranchCommitResult, CodeWriteBackend,
    CommitToBranchRequest, DataSecurityProposalBackend, DataSecurityProposalDecisionResult,
    DismissDataSecurityProposalRequest, OpenPullRequestRequest, OpenedPullRequestResult,
    PgClickHouseToolExecutor, ProjectScopedToolExecutor, ToolCallerContext,
};
use ou_ai::{apply_rules_to_new_record, ProjectBillingState};
use ou_base_api::{InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::record_entries::RecordFeeds;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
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
        &RecordFeeds::default(),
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

#[derive(Debug)]
struct TwoPersonProposalBackend {
    approvals: Arc<AtomicUsize>,
    dismissals: Arc<AtomicUsize>,
}

#[async_trait]
impl DataSecurityProposalBackend for TwoPersonProposalBackend {
    async fn approve_proposal(
        &self,
        request: ApproveDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        let count = self.approvals.fetch_add(1, Ordering::SeqCst) + 1;
        if count == 1 {
            Ok(DataSecurityProposalDecisionResult {
                proposal_id: request.proposal_id,
                status: "Proposed".to_string(),
                waits_for_second_approval: true,
            })
        } else {
            Ok(DataSecurityProposalDecisionResult {
                proposal_id: request.proposal_id,
                status: "Applied".to_string(),
                waits_for_second_approval: false,
            })
        }
    }

    async fn dismiss_proposal(
        &self,
        request: DismissDataSecurityProposalRequest,
    ) -> Result<DataSecurityProposalDecisionResult, String> {
        self.dismissals.fetch_add(1, Ordering::SeqCst);
        Ok(DataSecurityProposalDecisionResult {
            proposal_id: request.proposal_id,
            status: "Dismissed".to_string(),
            waits_for_second_approval: false,
        })
    }
}

#[tokio::test]
async fn a4_t8_02_decide_data_security_proposal_delegates_to_backend_and_refuses_without_backend(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let proposal_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataSecurityAiProposal" (
               "_id", "version", "projectId", "kind", "work", "safety", "status",
               "title", "autonomy", "planKey", "planFingerprint", "riskScore"
           )
           VALUES ($1, 1, $2, 'SetStoreOwners', 'Owners', 'ChangesWhoIsTold', 'Proposed', 'Assign store owners', 'Suggest', 'pk-a4', 'fp-ok', 30)"#,
    )
    .bind(proposal_id)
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

    let caller_ctx = ToolCallerContext {
        project_id,
        user_id: Some(user_id),
        ai_run_id: None,
        allow_mutations: true,
        shared_report_of: None,
    };

    // 1. Without backend installed -> refuses cleanly and does NOT strand status = 'Approved'.
    let unwired = PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx.clone())
        .with_record_writer(Arc::clone(&pg_service), props.clone());
    let approve_args = Map::from_iter([
        (
            "dataSecurityAiProposalId".to_string(),
            json!(proposal_id.to_string()),
        ),
        ("decision".to_string(), json!("approve")),
        ("expectedPlanFingerprint".to_string(), json!("fp-ok")),
    ]);
    let err = unwired
        .execute_observability_tool(
            &project_id.to_string(),
            "decide_data_security_proposal",
            &approve_args,
        )
        .await
        .err()
        .ok_or("expected error when proposal backend is not wired")?;
    assert!(
        err.contains("no Data Security proposal execution backend"),
        "{err}"
    );
    let status_after_unwired: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "DataSecurityAiProposal" WHERE "_id" = $1"#)
            .bind(proposal_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        status_after_unwired, "Proposed",
        "must never strand proposal in Approved without execution backend"
    );

    // 2. With backend wired -> delegates two-person approval + execution + dismiss reason checks.
    let approvals = Arc::new(AtomicUsize::new(0));
    let dismissals = Arc::new(AtomicUsize::new(0));
    let wired = PgClickHouseToolExecutor::new(pool.clone(), None, caller_ctx)
        .with_record_writer(Arc::clone(&pg_service), props)
        .with_data_security_proposal_backend(Arc::new(TwoPersonProposalBackend {
            approvals: Arc::clone(&approvals),
            dismissals: Arc::clone(&dismissals),
        }));

    let first = wired
        .execute_observability_tool(
            &project_id.to_string(),
            "decide_data_security_proposal",
            &approve_args,
        )
        .await?;
    let first_json: Value = serde_json::from_str(&first.text)?;
    assert_eq!(first_json["status"], json!("Proposed"));
    assert_eq!(first_json["waitsForSecondApproval"], json!(true));

    let second = wired
        .execute_observability_tool(
            &project_id.to_string(),
            "decide_data_security_proposal",
            &approve_args,
        )
        .await?;
    let second_json: Value = serde_json::from_str(&second.text)?;
    assert_eq!(second_json["status"], json!("Applied"));
    assert_eq!(second_json["waitsForSecondApproval"], json!(false));
    assert_eq!(approvals.load(Ordering::SeqCst), 2);

    // Dismiss without reason on non-AddDataType proposal -> refused.
    let dismiss_no_reason = Map::from_iter([
        (
            "dataSecurityAiProposalId".to_string(),
            json!(proposal_id.to_string()),
        ),
        ("decision".to_string(), json!("dismiss")),
    ]);
    assert!(wired
        .execute_observability_tool(
            &project_id.to_string(),
            "decide_data_security_proposal",
            &dismiss_no_reason,
        )
        .await
        .is_err());
    assert_eq!(dismissals.load(Ordering::SeqCst), 0);

    let dismiss_with_reason = Map::from_iter([
        (
            "dataSecurityAiProposalId".to_string(),
            json!(proposal_id.to_string()),
        ),
        ("decision".to_string(), json!("dismiss")),
        ("reason".to_string(), json!("Handled manually")),
    ]);
    let dismissed = wired
        .execute_observability_tool(
            &project_id.to_string(),
            "decide_data_security_proposal",
            &dismiss_with_reason,
        )
        .await?;
    let dismissed_json: Value = serde_json::from_str(&dismissed.text)?;
    assert_eq!(dismissed_json["status"], json!("Dismissed"));
    assert_eq!(dismissals.load(Ordering::SeqCst), 1);

    Ok(())
}

#[tokio::test]
async fn a4_t8_09_scrub_data_security_finding_enforces_scrub_impact_guard() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut owner_props =
        InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    owner_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let ctx = SetupActionContext {
        project_id,
        conversation: None,
        props: owner_props,
        service: Arc::clone(&pg_service),
        pool: pool.clone(),
        language: Some("en"),
        planned: Vec::new(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        is_outside_chat: false,
        code_tasks: None,
        enterprise_features: None,
        page: None,
        project_llm: None,
    };

    let scrub = ask_ai_action("scrub_data_security_finding")
        .ok_or("scrub_data_security_finding action missing")?;

    // 1. Missing or unknown finding -> fails closed to true (always asks).
    assert!(scrub.asks_in_every_mode(&Map::new(), &ctx).await);
    assert!(
        scrub
            .asks_in_every_mode(
                &Map::from_iter([(
                    "dataStoreFindingId".to_string(),
                    json!(Uuid::new_v4().to_string()),
                )]),
                &ctx,
            )
            .await
    );

    // 2. Seed a Logs DataStore + clean finding with NO readers -> does not need to always ask.
    let log_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "version", "projectId", "name", "kind", "storeKey"
           )
           VALUES ($1, 1, $2, 'App Logs', 'Logs', 'logs:app')"#,
    )
    .bind(log_store_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let finding_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" (
               "_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
               "location", "confidence", "isScrubbed"
           )
           VALUES ($1, 1, $2, $3, 'fk-ssn', 'ssn', 'US SSN', 'attributes.customer.ssn', 'High', FALSE)"#,
    )
    .bind(finding_id)
    .bind(project_id)
    .bind(log_store_id)
    .execute(&pool)
    .await?;

    let args = Map::from_iter([(
        "dataStoreFindingId".to_string(),
        json!(finding_id.to_string()),
    )]);
    assert!(
        !scrub.asks_in_every_mode(&args, &ctx).await,
        "unread log attribute should not force asksInEveryMode"
    );

    // 3. A Monitor reading `customer.ssn` -> asks in every mode!
    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "priority"
           )
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', TRUE, 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps"
           )
           VALUES ($1, 1, $2, 'SSN Alert Monitor', $3, 'Logs', $4, $5)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .bind(json!({"monitorStepsInstanceArray": [{"data": {"logMonitor": {"attributes": {"customer.ssn": "x"}}}}]}))
    .execute(&pool)
    .await?;
    assert!(
        scrub.asks_in_every_mode(&args, &ctx).await,
        "monitor reading attribute must force asksInEveryMode"
    );

    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
    assert!(!scrub.asks_in_every_mode(&args, &ctx).await);

    // 4. A Dashboard reading `customer.ssn` -> asks in every mode!
    let dashboard_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "version", "projectId", "name", "slug", "dashboardViewConfig"
           )
           VALUES ($1, 1, $2, 'Checkout Dashboard', $3, $4)"#,
    )
    .bind(dashboard_id)
    .bind(project_id)
    .bind(format!("dash-{}", dashboard_id.simple()))
    .bind(json!({"components": [{"arguments": {"filter": "customer.ssn"}}]}))
    .execute(&pool)
    .await?;
    assert!(
        scrub.asks_in_every_mode(&args, &ctx).await,
        "dashboard reading attribute must force asksInEveryMode"
    );

    // 5. Already-scrubbed finding -> does not need to always ask (even with dashboard present).
    sqlx::query(r#"UPDATE "DataStoreFinding" SET "isScrubbed" = TRUE WHERE "_id" = $1"#)
        .bind(finding_id)
        .execute(&pool)
        .await?;
    assert!(!scrub.asks_in_every_mode(&args, &ctx).await);

    // 6. Metrics finding -> unchecked readers -> fails closed to true.
    let metric_store_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "version", "projectId", "name", "kind", "storeKey"
           )
           VALUES ($1, 1, $2, 'App Metrics', 'Metrics', 'metrics:app')"#,
    )
    .bind(metric_store_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let metric_finding = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DataStoreFinding" (
               "_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
               "location", "confidence", "isScrubbed"
           )
           VALUES ($1, 1, $2, $3, 'fk-email', 'email', 'Email', 'attributes.user.email', 'High', FALSE)"#,
    )
    .bind(metric_finding)
    .bind(project_id)
    .bind(metric_store_id)
    .execute(&pool)
    .await?;
    assert!(
        scrub
            .asks_in_every_mode(
                &Map::from_iter([(
                    "dataStoreFindingId".to_string(),
                    json!(metric_finding.to_string()),
                )]),
                &ctx,
            )
            .await,
        "metric scrub readers are unchecked and must fail closed to asksInEveryMode"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_10_investigation_card_populates_viewer_scoped_cluster_access() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, owner_id) = seed_project_and_user(&pool).await?;

    // Second user who can read Incidents & Alerts ONLY (cannot read KubernetesCluster).
    let limited_user_id = Uuid::new_v4();
    let limited_email = format!("limited-{limited_user_id}@example.com");
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "name")
           VALUES ($1, 1, $2, $2, 'Incident Only Viewer')"#,
    )
    .bind(limited_user_id)
    .bind(&limited_email)
    .execute(&pool)
    .await?;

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
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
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
           VALUES ($1, 1, $2, 'Pod CrashLoopBackOff', $3, 1, $4, $5)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(format!("inc-{inc_id}"))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(&pool)
    .await?;

    let alert_state = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" (
               "_id", "version", "projectId", "name", "color", "order", "isCreatedState"
           )
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1, TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let alert_sev = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Sev1', $3, '#ff0000', 1)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{alert_sev}"))
    .execute(&pool)
    .await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "version", "projectId", "title", "alertNumber",
               "currentAlertStateId", "alertSeverityId"
           )
           VALUES ($1, 1, $2, 'Cluster Alert', 1, $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    // Seed an LLM provider, a linked KubernetesCluster, and an online KubernetesAiAgent.
    let llm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", "version", "projectId", "name", "slug", "llmType", "modelName", "apiKey"
           )
           VALUES ($1, 1, $2, 'OpenAI', $3, 'OpenAI', 'gpt-4o-mini', 'sk-test')"#,
    )
    .bind(llm_id)
    .bind(project_id)
    .bind(format!("llm-{llm_id}"))
    .execute(&pool)
    .await?;

    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (
               "_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "isAiInvestigationEnabled", "aiRemediationMode"
           )
           VALUES ($1, 1, $2, 'prod-us-east', 'prod-us-east', 'eks-prod-us-east', TRUE, 'RequireApproval')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (
               "_id", "version", "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion", "posture"
           )
           VALUES ($1, 1, $2, $3, 'connected', NOW(), '18.8.0', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({"inCluster": true, "allowWrites": false, "clusterIdentifier": "eks-prod-us-east"}))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           VALUES ($1, $2)"#,
    )
    .bind(inc_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertKubernetesCluster" ("alertId", "kubernetesClusterId")
           VALUES ($1, $2)"#,
    )
    .bind(alert_id)
    .bind(cluster_id)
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
    let (auth, owner_token) = make_auth(project_id, owner_id)?;
    auth.set_user_global_permissions(
        limited_user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        limited_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("IncidentViewer"),
                UserPermission::allow("AlertViewer"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let limited_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: limited_user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;

    let state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store)
            .with_auth_resolver(auth),
    );
    let app = build_app_pipelines_router(state);
    let pid_str = project_id.to_string();
    let owner_bearer = format!("Bearer {owner_token}");
    let limited_bearer = format!("Bearer {limited_token}");

    // 1. Incident card WITHOUT run: owner sees full clusterAccess details; limited viewer sees redacted summary.
    let (st_owner, owner_card) = post_json(
        &app,
        "/api/ai-investigation/incident",
        json!({ "incidentId": inc_id }),
        &[("authorization", &owner_bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(st_owner, StatusCode::OK, "owner_card={owner_card}");
    let ca_owner = owner_card["clusterAccess"]
        .as_array()
        .ok_or("clusterAccess array missing")?;
    assert_eq!(ca_owner.len(), 1);
    assert_eq!(ca_owner[0]["clusterId"], json!(cluster_id.to_string()));
    assert_eq!(ca_owner[0]["clusterName"], json!("prod-us-east"));
    assert_eq!(ca_owner[0]["clusterIdentifier"], json!("eks-prod-us-east"));
    assert_eq!(ca_owner[0]["isInvestigationReady"], json!(true));
    assert_eq!(ca_owner[0]["isRemediationReady"], json!(false));
    assert_eq!(ca_owner[0]["runner"]["kind"], json!("ai_agent"));
    assert_eq!(ca_owner[0]["accessMethod"], json!("in_cluster"));

    let (st_lim, lim_card) = post_json(
        &app,
        "/api/ai-investigation/incident",
        json!({ "incidentId": inc_id }),
        &[("authorization", &limited_bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(st_lim, StatusCode::OK, "lim_card={lim_card}");
    let ca_lim = lim_card["clusterAccess"]
        .as_array()
        .ok_or("clusterAccess array missing")?;
    assert_eq!(ca_lim.len(), 1);
    assert_eq!(ca_lim[0]["clusterName"], json!("prod-us-east"));
    assert_eq!(ca_lim[0]["isInvestigationReady"], json!(true));
    assert!(
        ca_lim[0].get("runner").is_none(),
        "viewer without KubernetesCluster read must not receive runner details: {}",
        ca_lim[0]
    );
    assert!(
        ca_lim[0].get("clusterIdentifier").is_none(),
        "viewer without KubernetesCluster read must not receive clusterIdentifier"
    );

    // 2. Alert card WITH a run also populates clusterAccess!
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "runType", "status", "triggeredByAlertId"
           )
           VALUES ($1, 1, $2, 'AlertInvestigation', 'Completed', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    let (st_alert, alert_card) = post_json(
        &app,
        "/api/ai-investigation/alert",
        json!({ "alertId": alert_id }),
        &[("authorization", &owner_bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(st_alert, StatusCode::OK, "alert_card={alert_card}");
    let ca_alert = alert_card["clusterAccess"]
        .as_array()
        .ok_or("alert clusterAccess array missing")?;
    assert_eq!(ca_alert.len(), 1);
    assert_eq!(ca_alert[0]["clusterId"], json!(cluster_id.to_string()));
    assert_eq!(ca_alert[0]["runner"]["kind"], json!("ai_agent"));

    Ok(())
}

#[derive(Debug, Clone)]
enum ScriptTurnReply {
    Call {
        id: String,
        tool: String,
        args: Map<String, Value>,
    },
    Answer(String),
}

#[derive(Debug)]
struct RecordingScriptLlm {
    replies: Mutex<VecDeque<ScriptTurnReply>>,
    seen: Mutex<Vec<AiLogRequest>>,
}

impl RecordingScriptLlm {
    fn new(replies: Vec<ScriptTurnReply>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            seen: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ProjectLlm for RecordingScriptLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        self.seen.lock().push(request.clone());
        let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Success);
        log.total_tokens = 120;
        log.cost_in_usd_cents = 1;
        if request.feature == CHAT_TITLE_FEATURE {
            return Ok(AiLogResponse {
                content: "Audit chat".to_string(),
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            });
        }
        let next = self
            .replies
            .lock()
            .pop_front()
            .unwrap_or_else(|| ScriptTurnReply::Answer("Done.".to_string()));
        match next {
            ScriptTurnReply::Call { id, tool, args } => Ok(AiLogResponse {
                content: String::new(),
                tool_calls: Some(vec![LLMToolCall {
                    id,
                    name: tool,
                    arguments: args,
                    arguments_parse_error: None,
                }]),
                stop_reason: Some(StopReason::ToolUse),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
            ScriptTurnReply::Answer(content) => Ok(AiLogResponse {
                content,
                tool_calls: None,
                stop_reason: Some(StopReason::Stop),
                reasoning: None,
                llm_log_id: Uuid::new_v4(),
                llm_log: log,
            }),
        }
    }
}

#[tokio::test]
async fn a4_t8_07_update_workflow_preserves_secrets_positions_and_enforces_graph_revision(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let wf_id = Uuid::new_v4();
    let initial_graph = json!({
        "nodes": [
            {
                "id": "node-start-existing",
                "type": "node",
                "position": { "x": 111, "y": 222 },
                "data": {
                    "id": "start",
                    "nodeType": "Node",
                    "componentType": "Trigger",
                    "metadataId": "manual",
                    "internalId": "int-start",
                    "arguments": {},
                    "returnValues": {}
                }
            },
            {
                "id": "node-notify-existing",
                "type": "node",
                "position": { "x": 333, "y": 444 },
                "data": {
                    "id": "notify",
                    "nodeType": "Node",
                    "componentType": "Component",
                    "metadataId": "slack-send-message-to-channel",
                    "internalId": "int-notify",
                    "arguments": {
                        "webhook-url": "https://hooks.slack.com/services/REAL/SECRET/123",
                        "text": "original text"
                    },
                    "returnValues": {}
                }
            }
        ],
        "edges": [
            {
                "id": "edge-keep-1",
                "source": "node-start-existing",
                "target": "node-notify-existing",
                "sourceHandle": "success",
                "targetHandle": "in"
            }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "Workflow" (
               "_id", "version", "projectId", "name", "slug", "isEnabled", "graph", "graphRevision"
           )
           VALUES ($1, 1, $2, 'Alert Relay', $3, TRUE, $4, 1)"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("wf-{wf_id}"))
    .bind(&initial_graph)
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
    .with_record_writer(Arc::clone(&pg_service), props);

    // 1. Update with `[hidden]` secret placeholder and matching graphRevision=1.
    let args_v2 = json!({
        "workflowId": wf_id.to_string(),
        "steps": [
            { "id": "start", "componentId": "manual" },
            {
                "id": "notify",
                "componentId": "slack-send-message-to-channel",
                "arguments": {
                    "webhook-url": "[hidden]",
                    "text": "updated text"
                }
            }
        ],
        "connections": [
            { "from": "start", "to": "notify", "fromOutput": "success" }
        ],
        WORKFLOW_DRAFT_PROPOSED_ON_KEY: { "graphRevision": 1, "steps": [] }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();

    let out_v2 = executor
        .execute_observability_tool(&project_id.to_string(), "update_workflow", &args_v2)
        .await?;
    let parsed_v2: Value = serde_json::from_str(&out_v2.text)?;
    assert_eq!(parsed_v2["graphRevision"], json!(2));

    let row = sqlx::query(r#"SELECT "graph", "graphRevision" FROM "Workflow" WHERE "_id" = $1"#)
        .bind(wf_id)
        .fetch_one(&pool)
        .await?;
    let rev: i32 = row.try_get("graphRevision")?;
    let saved_graph: Value = row.try_get("graph")?;
    assert_eq!(rev, 2);
    let nodes = saved_graph["nodes"]
        .as_array()
        .ok_or("nodes array missing")?;
    assert_eq!(nodes[0]["id"], json!("node-start-existing"));
    assert_eq!(nodes[0]["position"], json!({ "x": 111, "y": 222 }));
    assert_eq!(nodes[1]["id"], json!("node-notify-existing"));
    assert_eq!(nodes[1]["position"], json!({ "x": 333, "y": 444 }));
    assert_eq!(nodes[1]["data"]["internalId"], json!("int-notify"));
    assert_eq!(
        nodes[1]["data"]["arguments"]["webhook-url"],
        json!("https://hooks.slack.com/services/REAL/SECRET/123"),
        "secret argument must be restored from existing graph, not overwritten with [hidden]"
    );
    assert_eq!(nodes[1]["data"]["arguments"]["text"], json!("updated text"));
    assert_eq!(saved_graph["edges"][0]["id"], json!("edge-keep-1"));

    // 2. Stale revision (graphRevision=1 when DB is now at 2) must be rejected without overwriting!
    let stale_err = executor
        .execute_observability_tool(&project_id.to_string(), "update_workflow", &args_v2)
        .await
        .err()
        .ok_or("expected stale graphRevision conflict")?;
    assert!(
        stale_err.contains("graphRevision"),
        "stale error must explain graphRevision mismatch: {stale_err}"
    );

    // 3. Omitting arguments on an existing step preserves all saved arguments and bumps revision to 3.
    let args_v3 = json!({
        "workflowId": wf_id.to_string(),
        "steps": [
            { "id": "start", "componentId": "manual" },
            { "id": "notify", "componentId": "slack-send-message-to-channel" }
        ],
        "connections": [
            { "from": "start", "to": "notify", "fromOutput": "success" }
        ],
        WORKFLOW_DRAFT_PROPOSED_ON_KEY: { "graphRevision": 2, "steps": [] }
    })
    .as_object()
    .cloned()
    .unwrap_or_default();
    let out_v3 = executor
        .execute_observability_tool(&project_id.to_string(), "update_workflow", &args_v3)
        .await?;
    let parsed_v3: Value = serde_json::from_str(&out_v3.text)?;
    assert_eq!(parsed_v3["graphRevision"], json!(3));
    let saved_v3: Value = sqlx::query_scalar(r#"SELECT "graph" FROM "Workflow" WHERE "_id" = $1"#)
        .bind(wf_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        saved_v3["nodes"][1]["data"]["arguments"]["webhook-url"],
        json!("https://hooks.slack.com/services/REAL/SECRET/123")
    );
    assert_eq!(
        saved_v3["nodes"][1]["data"]["arguments"]["text"],
        json!("updated text")
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_07_ask_ai_turn_persists_records_seen_and_blocks_auto_run_on_unseen_workflow_or_code(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id) = seed_project_and_user(&pool).await?;

    let wf_id = Uuid::new_v4();
    let wf_graph = json!({
        "nodes": [
            {
                "id": "n-start",
                "type": "node",
                "position": { "x": 100, "y": 100 },
                "data": {
                    "id": "start",
                    "nodeType": "Node",
                    "componentType": "Trigger",
                    "metadataId": "manual",
                    "arguments": {}
                }
            },
            {
                "id": "n-log",
                "type": "node",
                "position": { "x": 300, "y": 100 },
                "data": {
                    "id": "log1",
                    "nodeType": "Node",
                    "componentType": "Component",
                    "metadataId": "log",
                    "arguments": { "value": "secret-val" }
                }
            }
        ],
        "edges": [{
            "id": "e1",
            "source": "n-start",
            "target": "n-log",
            "sourceHandle": "success",
            "targetHandle": "in"
        }]
    });
    sqlx::query(
        r#"INSERT INTO "Workflow" (
               "_id", "version", "projectId", "name", "slug", "isEnabled", "graph", "graphRevision"
           )
           VALUES ($1, 1, $2, 'AutoRun Flow', $3, TRUE, $4, 1)"#,
    )
    .bind(wf_id)
    .bind(project_id)
    .bind(format!("ar-wf-{wf_id}"))
    .bind(&wf_graph)
    .execute(&pool)
    .await?;

    let repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName"
           )
           VALUES ($1, 1, $2, 'App', 'app', 'acme', 'app', 'GitHub', 'main')"#,
    )
    .bind(repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let mut owner_props =
        InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    owner_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );

    let store = AskAiStore::new(pool.clone());
    let conv_id = store
        .create_conversation(
            project_id,
            user_id,
            &owner_props,
            "Workflow edit",
            "AutoRun",
            None,
        )
        .await?;

    // Seed an earlier completed answer carrying a `recordSeen` citation (stale rev 0) so we can
    // verify `pausedState.recordsSeenBeforeTurn` is populated from kept history instead of `[]`.
    let other_wf_id = Uuid::new_v4();
    let prior_seen = workflow_record_seen(other_wf_id, 0, Some(&wf_graph));
    let prior_run_id = store.create_chat_run(project_id, user_id, conv_id).await?;
    let prior_msg_id = store
        .create_message(
            project_id,
            conv_id,
            user_id,
            "Assistant",
            "InProgress",
            None,
            Some(prior_run_id),
        )
        .await?;
    let prior_answer = FinishedAnswer {
        content: "Looked at another workflow earlier.".to_string(),
        citations: json!([{
            "id": "C1",
            "toolName": "query_workflows",
            "label": "Workflows",
            "rowCount": 1,
            "recordSeen": prior_seen,
        }]),
        tool_actions: json!([]),
        widgets: json!([]),
    };
    let completed = store
        .complete_answer(
            prior_msg_id,
            &prior_answer,
            prior_run_id,
            RunCounts::default(),
            None,
        )
        .await?;
    assert_eq!(completed, 1);
    store
        .create_message(
            project_id,
            conv_id,
            user_id,
            "User",
            "Completed",
            Some("Update AutoRun Flow"),
            None,
        )
        .await?;

    let make_action_deps = || ActionDeps {
        service: Arc::clone(&pg_service),
        pool: pool.clone(),
        billing_enabled: false,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits::default(),
        code_tasks: None,
        enterprise_features: None,
    };

    // Part A: In AutoRun, proposing `update_workflow` WITHOUT reading `wf_id` first MUST pause!
    let run_a = store.create_chat_run(project_id, user_id, conv_id).await?;
    let msg_a = store
        .create_message(
            project_id,
            conv_id,
            user_id,
            "Assistant",
            "InProgress",
            None,
            Some(run_a),
        )
        .await?;
    let llm_a = Arc::new(RecordingScriptLlm::new(vec![ScriptTurnReply::Call {
        id: "call-unseen-wf".to_string(),
        tool: "update_workflow".to_string(),
        args: json!({
            "workflowId": wf_id.to_string(),
            "steps": [
                { "id": "start", "componentId": "manual" },
                { "id": "log1", "componentId": "log", "arguments": { "value": "changed" } }
            ],
            "connections": [{ "from": "start", "to": "log1", "fromOutput": "success" }],
            WORKFLOW_DRAFT_PROPOSED_ON_KEY: { "graphRevision": 999 }
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
    }]));
    let tools_exec = Arc::new(PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: Some(run_a),
            allow_mutations: false,
            shared_report_of: None,
        },
    ));
    run_turn(
        TurnDeps {
            store: store.clone(),
            llm: llm_a,
            tools: tools_exec,
            run_limits: None,
            external_mcp: None,
            actions: Some(make_action_deps()),
        },
        TurnRequest {
            project_id,
            user_id,
            conversation_id: conv_id,
            assistant_message_id: msg_a,
            ai_run_id: run_a,
            llm_provider_id: None,
            page_context: RequestedPageContext::Keep,
            language: Some("en"),
            timezone: None,
            offered_tools: vec!["query_workflows".to_string()],
            shared_thread: None,
            may_use_mcp_servers: false,
            permission_mode: PermissionMode::AutoRun,
            props: owner_props.clone(),
        },
    )
    .await;

    let (status_a, paused_state_a): (String, Option<Value>) =
        sqlx::query_as(r#"SELECT "status", "pausedState" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run_a)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        status_a, "WaitingForApproval",
        "AutoRun must pause for approval when updating an unseen workflow"
    );
    let paused_a = paused_state_a.ok_or("pausedState must be stored")?;
    let before_turn = paused_a["recordsSeenBeforeTurn"]
        .as_array()
        .ok_or("recordsSeenBeforeTurn array missing")?;
    assert_eq!(
        before_turn.len(),
        1,
        "pausedState.recordsSeenBeforeTurn must preserve prior turn recordSeen: {paused_a}"
    );
    assert_eq!(before_turn[0]["recordId"], json!(other_wf_id.to_string()));
    assert_eq!(
        paused_a["pendingToolCalls"][0]["arguments"][WORKFLOW_DRAFT_PROPOSED_ON_KEY]
            ["graphRevision"],
        json!(1),
        "OneUptime must overwrite spoofed model proposedOn revision with real DB revision=1"
    );
    let wf_rev_after_a: i32 =
        sqlx::query_scalar(r#"SELECT "graphRevision" FROM "Workflow" WHERE "_id" = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        wf_rev_after_a, 1,
        "unseen workflow must not have been saved"
    );

    // Part B: After reading `wf_id` via `query_workflows(includeSteps=true)` in the SAME turn,
    // `AutoRun` executes `update_workflow` unattended and attaches `recordSeen` to citations!
    let conv_b = store
        .create_conversation(
            project_id,
            user_id,
            &owner_props,
            "Read then update",
            "AutoRun",
            None,
        )
        .await?;
    store
        .create_message(
            project_id,
            conv_b,
            user_id,
            "User",
            "Completed",
            Some("Read and update AutoRun Flow"),
            None,
        )
        .await?;
    let run_b = store.create_chat_run(project_id, user_id, conv_b).await?;
    let msg_b = store
        .create_message(
            project_id,
            conv_b,
            user_id,
            "Assistant",
            "InProgress",
            None,
            Some(run_b),
        )
        .await?;
    let llm_b = Arc::new(RecordingScriptLlm::new(vec![
        ScriptTurnReply::Call {
            id: "call-read-wf".to_string(),
            tool: "query_workflows".to_string(),
            args: json!({ "workflowId": wf_id.to_string(), "includeSteps": true })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        },
        ScriptTurnReply::Call {
            id: "call-update-wf".to_string(),
            tool: "update_workflow".to_string(),
            args: json!({
                "workflowId": wf_id.to_string(),
                "steps": [
                    { "id": "start", "componentId": "manual" },
                    { "id": "log1", "componentId": "log", "arguments": { "value": "[hidden]" } }
                ],
                "connections": [{ "from": "start", "to": "log1", "fromOutput": "success" }]
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        },
        ScriptTurnReply::Answer("Updated the workflow cleanly.".to_string()),
    ]));
    let tools_exec_b = Arc::new(PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: Some(run_b),
            allow_mutations: false,
            shared_report_of: None,
        },
    ));
    run_turn(
        TurnDeps {
            store: store.clone(),
            llm: llm_b,
            tools: tools_exec_b,
            run_limits: None,
            external_mcp: None,
            actions: Some(make_action_deps()),
        },
        TurnRequest {
            project_id,
            user_id,
            conversation_id: conv_b,
            assistant_message_id: msg_b,
            ai_run_id: run_b,
            llm_provider_id: None,
            page_context: RequestedPageContext::Keep,
            language: Some("en"),
            timezone: None,
            offered_tools: vec!["query_workflows".to_string()],
            shared_thread: None,
            may_use_mcp_servers: false,
            permission_mode: PermissionMode::AutoRun,
            props: owner_props.clone(),
        },
    )
    .await;

    let status_b: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run_b)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        status_b, "Completed",
        "AutoRun must succeed once the workflow was read in the same turn"
    );
    let citations_b: Value =
        sqlx::query_scalar(r#"SELECT "citations" FROM "AIConversationMessage" WHERE "_id" = $1"#)
            .bind(msg_b)
            .fetch_one(&pool)
            .await?;
    let cits = citations_b
        .as_array()
        .ok_or("citations array missing on completed message")?;
    assert!(
        cits.iter()
            .any(|c| c["toolName"] == json!("query_workflows") && c.get("recordSeen").is_some()),
        "query_workflows citation must record recordSeen: {citations_b}"
    );
    assert!(
        cits.iter()
            .any(|c| c["toolName"] == json!("update_workflow") && c.get("recordSeen").is_some()),
        "update_workflow citation must record recordSeen: {citations_b}"
    );
    let (wf_rev_b, wf_graph_b): (i32, Value) =
        sqlx::query_as(r#"SELECT "graphRevision", "graph" FROM "Workflow" WHERE "_id" = $1"#)
            .bind(wf_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(wf_rev_b, 2);
    assert_eq!(
        wf_graph_b["nodes"][1]["data"]["arguments"]["value"],
        json!("secret-val"),
        "[hidden] argument must be preserved through AutoRun update_workflow"
    );

    // Part C: Unseen code file in AutoRun pauses instead of calling `open_code_pull_request`.
    let conv_c = store
        .create_conversation(
            project_id,
            user_id,
            &owner_props,
            "Code PR",
            "AutoRun",
            None,
        )
        .await?;
    store
        .create_message(
            project_id,
            conv_c,
            user_id,
            "User",
            "Completed",
            Some("Fix src/app.ts"),
            None,
        )
        .await?;
    let run_c = store.create_chat_run(project_id, user_id, conv_c).await?;
    let msg_c = store
        .create_message(
            project_id,
            conv_c,
            user_id,
            "Assistant",
            "InProgress",
            None,
            Some(run_c),
        )
        .await?;
    let llm_c = Arc::new(RecordingScriptLlm::new(vec![ScriptTurnReply::Call {
        id: "call-unseen-pr".to_string(),
        tool: "open_code_pull_request".to_string(),
        args: json!({
            "repositoryId": repo_id.to_string(),
            "title": "Blind fix",
            "changes": [{ "filePath": "src/app.ts", "content": "export const x = 1;\n" }]
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
    }]));
    let tools_exec_c = Arc::new(PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: Some(user_id),
            ai_run_id: Some(run_c),
            allow_mutations: false,
            shared_report_of: None,
        },
    ));
    run_turn(
        TurnDeps {
            store: store.clone(),
            llm: llm_c,
            tools: tools_exec_c,
            run_limits: None,
            external_mcp: None,
            actions: Some(make_action_deps()),
        },
        TurnRequest {
            project_id,
            user_id,
            conversation_id: conv_c,
            assistant_message_id: msg_c,
            ai_run_id: run_c,
            llm_provider_id: None,
            page_context: RequestedPageContext::Keep,
            language: Some("en"),
            timezone: None,
            offered_tools: vec!["read_code_file".to_string()],
            shared_thread: None,
            may_use_mcp_servers: false,
            permission_mode: PermissionMode::AutoRun,
            props: owner_props,
        },
    )
    .await;

    let status_c: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run_c)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        status_c, "WaitingForApproval",
        "AutoRun must pause for approval when opening a PR touching an unread code file"
    );

    Ok(())
}

#[tokio::test]
async fn a4_t8_08_personal_ask_ai_attaches_page_infra_tools_and_binds_ai_run_id() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, owner_id) = seed_project_and_user(&pool).await?;

    let limited_user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, $2, 'Limited Viewer', $3)"#,
    )
    .bind(limited_user_id)
    .bind(format!("lim-{limited_user_id}@example.test"))
    .bind(format!("lim-{limited_user_id}"))
    .execute(&pool)
    .await?;

    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isGlobalLlm")
           VALUES ($1, 1, $2, 'Project OpenAI', 'proj-openai', 'OpenAI', FALSE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState")
           VALUES ($1, 1, $2, 'Investigating', 'inv', '#dc2626', 1, TRUE)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'SEV1', 'sev1', '#dc2626', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Pod crashloop', 'pod-crash', $3, $4)"#,
    )
    .bind(inc_id)
    .bind(project_id)
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" (
               "_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "isAiInvestigationEnabled", "aiRemediationMode"
           )
           VALUES ($1, 1, $2, 'prod-eks-cluster', 'prod-eks', 'eks-prod-1', TRUE, 'Disabled')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" (
               "_id", "version", "projectId", "kubernetesClusterId",
               "connectionStatus", "lastAliveAt", "agentVersion", "posture"
           )
           VALUES ($1, 1, $2, $3, 'connected', NOW(), '18.8.0', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_id)
    .bind(json!({"inCluster": true, "allowWrites": false, "clusterIdentifier": "eks-prod-1"}))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentKubernetesCluster" ("incidentId", "kubernetesClusterId")
           VALUES ($1, $2)"#,
    )
    .bind(inc_id)
    .bind(cluster_id)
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
    let (auth, owner_token) = make_auth(project_id, owner_id)?;
    auth.set_user_global_permissions(
        limited_user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        limited_user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![
                UserPermission::allow("IncidentViewer"),
                UserPermission::allow("ProjectMember"),
                UserPermission::block("ReadKubernetesCluster"),
            ],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let limited_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: limited_user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;

    // Scripted replies:
    // Turn 1 (owner): calls `run_kubectl` on `cluster_id`, then answers.
    // Turn 2 (limited viewer): answers immediately so we can inspect offered tools + system prompt.
    let llm = Arc::new(RecordingScriptLlm::new(vec![
        ScriptTurnReply::Call {
            id: "call-kubectl".to_string(),
            tool: "run_kubectl".to_string(),
            args: json!({
                "clusterId": cluster_id.to_string(),
                "command": "kubectl get pods",
                "timeoutInMs": 10_000
            })
            .as_object()
            .cloned()
            .unwrap_or_default(),
        },
        ScriptTurnReply::Answer("Pods are healthy.".to_string()),
        ScriptTurnReply::Answer("Cluster is out of view.".to_string()),
    ]));

    let live_exec = Arc::new(ProjectScopedToolExecutor::new(pool.clone(), None));
    let state = Arc::new(
        AiState::new(test_provider())
            .with_store(pg_store)
            .with_observability_executor(live_exec)
            .with_auth_resolver(auth)
            .with_project_llm(Arc::clone(&llm) as Arc<dyn ProjectLlm>),
    );
    let app = build_app_pipelines_router(state);
    let pid_str = project_id.to_string();
    let owner_bearer = format!("Bearer {owner_token}");
    let limited_bearer = format!("Bearer {limited_token}");

    // 1. Personal Ask AI for owner on KubernetesCluster page.
    let (st_owner, body_owner) = post_json(
        &app,
        "/api/ai-chat/send-message",
        json!({
            "content": "Check pods in this cluster",
            "pageContext": {
                "type": "Resource",
                "resourceType": "KubernetesCluster",
                "entityId": cluster_id.to_string(),
                "entityTitle": "prod-eks-cluster"
            }
        }),
        &[("authorization", &owner_bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(st_owner, StatusCode::OK, "body_owner={body_owner}");
    let owner_run_id = Uuid::parse_str(
        body_owner["aiRunId"]
            .as_str()
            .ok_or("aiRunId missing in send-message response")?,
    )?;

    // Background mock agent: mark the enqueued RunnerJob as Succeeded and capture its aiRunId!
    let mut observed_job_ai_run_id: Option<Uuid> = None;
    for _ in 0..100 {
        let maybe_job = sqlx::query(
            r#"SELECT "_id", "aiRunId" FROM "RunnerJob"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "status" = 'Pending'
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .fetch_optional(&pool)
        .await?;
        if let Some(job) = maybe_job {
            let job_id: Uuid = job.try_get("_id")?;
            observed_job_ai_run_id = job.try_get("aiRunId")?;
            sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Succeeded', "output" = 'NAME   READY\nweb-1  1/1', "exitCode" = 0
                   WHERE "_id" = $1"#,
            )
            .bind(job_id)
            .execute(&pool)
            .await?;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let run_events: Vec<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "eventType", "toolName", "resultSummary" FROM "AIRunEvent" WHERE "aiRunId" = $1 ORDER BY "sequence" ASC"#,
    )
    .bind(owner_run_id)
    .fetch_all(&pool)
    .await?;
    let all_jobs: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "_id", "status", "aiRunId" FROM "RunnerJob" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        observed_job_ai_run_id,
        Some(owner_run_id),
        "RunnerJob enqueued from personal Ask AI must bind the active aiRunId (events={run_events:?}, jobs={all_jobs:?}, seen={:?})",
        llm.seen.lock().len()
    );

    // Wait for owner's AIRun to finish.
    let mut owner_status = String::new();
    for _ in 0..100 {
        owner_status = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(owner_run_id)
            .fetch_one(&pool)
            .await?;
        if owner_status != "Running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(owner_status, "Completed");

    let owner_req = llm
        .seen
        .lock()
        .iter()
        .find(|r| r.ai_run_id == Some(owner_run_id) && r.feature != CHAT_TITLE_FEATURE)
        .cloned()
        .ok_or("expected owner LLM request")?;
    let owner_tool_names: Vec<String> = owner_req
        .tools
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(
        owner_tool_names.iter().any(|n| n == "list_command_targets"),
        "personal Ask AI on cluster page must offer list_command_targets: {owner_tool_names:?}"
    );
    assert!(
        owner_tool_names.iter().any(|n| n == "run_kubectl"),
        "personal Ask AI on cluster page must offer run_kubectl: {owner_tool_names:?}"
    );
    let owner_sys = owner_req
        .messages
        .first()
        .map(|m| m.content.as_str())
        .unwrap_or("");
    assert!(
        owner_sys.contains(PAGE_INFRASTRUCTURE_SECTION_HEADING),
        "owner system prompt must include page infrastructure section"
    );
    assert!(owner_sys.contains("prod-eks-cluster"));

    // 2. Limited viewer on Incident page whose linked cluster is blocked for them:
    //    must NOT offer `run_kubectl` / `list_command_targets` and MUST include `# Infrastructure out of view`.
    let (st_lim, body_lim) = post_json(
        &app,
        "/api/ai-chat/send-message",
        json!({
            "content": "Why are pods crashing?",
            "pageContext": {
                "type": "Incident",
                "entityId": inc_id.to_string(),
                "entityTitle": "Pod crashloop"
            }
        }),
        &[("authorization", &limited_bearer), ("tenantid", &pid_str)],
    )
    .await?;
    assert_eq!(st_lim, StatusCode::OK, "body_lim={body_lim}");
    let lim_run_id = Uuid::parse_str(
        body_lim["aiRunId"]
            .as_str()
            .ok_or("aiRunId missing for limited viewer")?,
    )?;
    let mut lim_status = String::new();
    for _ in 0..100 {
        lim_status = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(lim_run_id)
            .fetch_one(&pool)
            .await?;
        if lim_status != "Running" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(lim_status, "Completed");

    let lim_req = llm
        .seen
        .lock()
        .iter()
        .find(|r| r.ai_run_id == Some(lim_run_id) && r.feature != CHAT_TITLE_FEATURE)
        .cloned()
        .ok_or("expected limited viewer LLM request")?;
    let lim_tool_names: Vec<String> = lim_req
        .tools
        .unwrap_or_default()
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert!(
        !lim_tool_names.iter().any(|n| n == "run_kubectl"),
        "viewer blocked from KubernetesCluster must NOT be offered run_kubectl"
    );
    assert!(
        !lim_tool_names.iter().any(|n| n == "list_command_targets"),
        "viewer blocked from KubernetesCluster must NOT be offered list_command_targets"
    );
    let lim_sys = lim_req
        .messages
        .first()
        .map(|m| m.content.as_str())
        .unwrap_or("");
    assert!(
        lim_sys.contains(INFRASTRUCTURE_OUT_OF_VIEW_SECTION),
        "viewer blocked from linked cluster must receive `# Infrastructure out of view` section"
    );
    assert!(
        !lim_sys.contains("prod-eks-cluster"),
        "cluster name must not be leaked into prompt of viewer blocked from KubernetesCluster"
    );

    Ok(())
}
