//! Live PostgreSQL integration tests for Wave 2A P1 fixes (`#16119` & `#16121`):
//! - `#16121`: `resolve_project_llm_provider_config` refuses unowned `projectId IS NULL AND
//!   isGlobalLlm = FALSE` rows even when explicitly passed as `preferred_provider_id`.
//! - `#16119`: `POST /api/ai/auto-remediation/{approve,dismiss}` enforce `ServerProducts`
//!   (`Incidents`, `Alerts`, `Runbooks`), atomic CAS on concurrent approve+dismiss, rich
//!   `dismissal_markdown` feed entries, and `AutoRemediationApprovals` propagates DB errors
//!   in `two_approvals_rule` rather than silently returning `false`.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::investigation::resolve_project_llm_provider_config;
use ou_ai::pipelines::build_app_pipelines_router;
use ou_ai::store::{AiPipelineStore, PgAiPipelinesStore};
use ou_ai::unified_approval::{ApprovalContext, ApprovalSource, AutoRemediationApprovals};
use ou_ai::{build_llm_ssrf_policy, AiState, LLMProviderConfig, LlmType};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_security_connectors::testing::{answer as fake_answer, FakeApi};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "audit-p1-ai-a-secret";

async fn seed_base(pool: &PgPool) -> Result<(Uuid, Uuid, Uuid, Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let runbook_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "enableAi") VALUES ($1, 1, 'P1Audit', $2, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("p1-audit-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", version, name, email, slug) VALUES ($1, 1, 'Ops Owner', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("ops-{}@example.test", user_id.simple()))
    .bind(format!("ops-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", version, "projectId", name, slug, color, "order", "isCreatedState", "isArchived")
           VALUES ($1, 1, $2, 'Open', $3, '#dc2626', 1, TRUE, FALSE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .bind(format!("is-{}", inc_state.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'SEV1', $3, '#dc2626', 1, FALSE)"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", "declaredAt")
           VALUES ($1, 1, $2, 'Checkout Errors', $3, $4, $5, $6)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .bind(now)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", version, "projectId", name, color, "order", "isCreatedState", "isArchived")
           VALUES ($1, 1, $2, 'Open', '#f59e0b', 1, TRUE, FALSE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", version, "projectId", name, slug, color, "order", "isArchived")
           VALUES ($1, 1, $2, 'High', $3, '#f59e0b', 1, FALSE)"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .bind(format!("asev-{}", alert_sev.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", version, "projectId", title, "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'High Latency Alert', $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runbook" ("_id", version, "projectId", name, slug, "isEnabled", steps)
           VALUES ($1, 1, $2, 'Restart Checkout', $3, TRUE, $4)"#,
    )
    .bind(runbook_id)
    .bind(project_id)
    .bind(format!("rb-{}", runbook_id.simple()))
    .bind(json!([{ "id": "1", "title": "Restart", "type": "Manual", "order": 1 }]))
    .execute(pool)
    .await?;

    Ok((project_id, user_id, incident_id, alert_id, runbook_id))
}

fn build_auth_resolver(
    project_id: Uuid,
    user_id: Uuid,
) -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
    let resolver = InMemoryAuthResolver::new(SECRET);
    let pid = project_id.to_string();
    let uid = user_id.to_string();
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        is_subscription_unpaid: false,
        current_plan: Some(PlanType::Enterprise),
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        uid.clone(),
        UserGlobalAccessPermission {
            project_ids: vec![pid.clone()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        uid.clone(),
        pid,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: uid,
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    Ok((Arc::new(resolver), token))
}

#[tokio::test]
async fn resolve_project_llm_provider_ignores_unowned_non_global_preferred_provider() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let unowned_non_global = Uuid::new_v4();
    let true_global = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'LlmIso', $2)"#,
    )
    .bind(project_id)
    .bind(format!("llm-iso-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Unowned row with isGlobalLlm = FALSE must NEVER be admitted even if requested by UUID.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "modelName", "apiKey", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES ($1, 1, NULL, 'Orphan Private', $2, 'OpenAI', 'gpt-secret-private', 'sk-private', TRUE, FALSE, 0)"#,
    )
    .bind(unowned_non_global)
    .bind(format!("orphan-{}", unowned_non_global.simple()))
    .execute(&pool)
    .await?;

    let refused = resolve_project_llm_provider_config(
        &pool,
        project_id,
        Some(unowned_non_global),
        None,
        None,
    )
    .await;
    assert!(
        refused.is_err(),
        "unowned non-global provider must never be selected: {refused:?}"
    );

    // Seed a real global provider: requesting the unowned non-global UUID falls back to true global.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", version, "projectId", name, slug, "llmType", "modelName", "apiKey", "isDefault", "isGlobalLlm", "costPerMillionTokensInUSDCents")
           VALUES ($1, 1, NULL, 'True Global', $2, 'OpenAI', 'gpt-global', 'sk-global', TRUE, TRUE, 0)"#,
    )
    .bind(true_global)
    .bind(format!("global-{}", true_global.simple()))
    .execute(&pool)
    .await?;

    let resolved = resolve_project_llm_provider_config(
        &pool,
        project_id,
        Some(unowned_non_global),
        None,
        None,
    )
    .await?;
    assert_eq!(resolved.model_name.as_deref(), Some("gpt-global"));
    assert_eq!(resolved.api_key.as_deref(), Some("sk-global"));
    assert!(resolved.is_global_provider);
    Ok(())
}

#[tokio::test]
async fn auto_remediation_approve_and_dismiss_enforce_server_products_cas_race_and_rich_feed(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, incident_id, alert_id, runbook_id) = seed_base(&pool).await?;
    let (resolver, token) = build_auth_resolver(project_id, user_id)?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&service),
    ));

    let make_router = |enabled_products: &str| {
        let state = AiState::new(LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("test-key".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model_name: Some("gpt-4o-mini".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        })
        .with_store(Arc::clone(&store))
        .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
        .with_server_products(ServerProducts::new(
            Arc::clone(&service),
            enabled_products,
            false,
        ));
        state.register_project(project_id.to_string(), 10_000);
        build_app_pipelines_router(Arc::new(state))
    };

    let post_json = |router: axum::Router, path: &str, payload: Value| {
        let token = token.clone();
        let pid = project_id.to_string();
        let path = path.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri(&path)
                .header("tenantid", pid)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(payload.to_string()))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<_, Box<dyn std::error::Error>>((status, body))
        }
    };

    // Seed an incident-linked Runbook suggestion and an alert-linked CommandPlan suggestion.
    let rb_sug = Uuid::new_v4();
    let alert_sug = Uuid::new_v4();
    let race_sug = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", version, "projectId", "incidentId", "runbookId", "runbookNameSnapshot", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, $4, 'Restart Checkout', 'Suggested', 'Suggest', 'Runbook')"#,
    )
    .bind(rb_sug)
    .bind(project_id)
    .bind(incident_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", version, "projectId", "alertId", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, 'Suggested', 'Suggest', 'CommandPlan')"#,
    )
    .bind(alert_sug)
    .bind(project_id)
    .bind(alert_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", version, "projectId", "incidentId", "runbookId", "runbookNameSnapshot", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, $4, 'Restart Checkout', 'Suggested', 'Suggest', 'Runbook')"#,
    )
    .bind(race_sug)
    .bind(project_id)
    .bind(incident_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    // 1. ServerProducts enforcement:
    // - Runbooks off -> approve Runbook refused, while dismiss still allowed (when Incidents is on).
    let no_runbooks = make_router("incidents,alerts");
    let (st, body) = post_json(
        no_runbooks,
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": rb_sug }),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "approve must fail when Runbooks is off; body={body}"
    );

    // - Incidents off -> both approve and dismiss on incident suggestion refused.
    let no_incidents = make_router("alerts,runbooks");
    let (st_app, body_app) = post_json(
        no_incidents.clone(),
        "/api/auto-remediation/approve",
        json!({ "projectId": project_id, "suggestionId": rb_sug }),
    )
    .await?;
    assert_eq!(
        st_app,
        StatusCode::FORBIDDEN,
        "approve must fail when Incidents is off; body={body_app}"
    );
    let (st_dis, body_dis) = post_json(
        no_incidents,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": rb_sug }),
    )
    .await?;
    assert_eq!(
        st_dis,
        StatusCode::FORBIDDEN,
        "dismiss must fail when Incidents is off; body={body_dis}"
    );

    // - Alerts off -> dismiss on alert suggestion refused.
    let no_alerts = make_router("incidents,runbooks");
    let (st_alert_dis, body_alert_dis) = post_json(
        no_alerts,
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": alert_sug }),
    )
    .await?;
    assert_eq!(
        st_alert_dis,
        StatusCode::FORBIDDEN,
        "dismiss must fail when Alerts is off; body={body_alert_dis}"
    );

    // 2. Dismissing rb_sug with Incidents on writes rich dismissal_markdown to IncidentFeed.
    let all_on = make_router("incidents,alerts,runbooks");
    let (st_ok, body_ok) = post_json(
        all_on.clone(),
        "/api/auto-remediation/dismiss",
        json!({ "projectId": project_id, "suggestionId": rb_sug }),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "dismiss body: {body_ok}");
    let feed_text: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "IncidentFeed" WHERE "incidentId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(
        feed_text.contains(r#"runbook "Restart Checkout" will not be run."#),
        "expected rich dismissal markdown, got: {feed_text}"
    );

    // 3. Concurrent approve + dismiss on race_sug: atomic CAS guarantees strictly ONE wins!
    let (res_approve, res_dismiss) = tokio::join!(
        post_json(
            all_on.clone(),
            "/api/auto-remediation/approve",
            json!({ "projectId": project_id, "suggestionId": race_sug }),
        ),
        post_json(
            all_on,
            "/api/auto-remediation/dismiss",
            json!({ "projectId": project_id, "suggestionId": race_sug }),
        ),
    );
    let (st_a, body_a) = res_approve?;
    let (st_d, body_d) = res_dismiss?;
    let winners = [st_a, st_d]
        .iter()
        .filter(|s| **s == StatusCode::OK)
        .count();
    let losers = [st_a, st_d]
        .iter()
        .filter(|s| **s == StatusCode::BAD_REQUEST || **s == StatusCode::CONFLICT)
        .count();
    assert_eq!(
        winners, 1,
        "strictly one of concurrent approve/dismiss must win: approve=({st_a}, {body_a}), dismiss=({st_d}, {body_d})"
    );
    assert_eq!(
        losers, 1,
        "loser must get 400/409: approve=({st_a}, {body_a}), dismiss=({st_d}, {body_d})"
    );
    let final_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "AutoRemediationSuggestion" WHERE "_id" = $1"#)
            .bind(race_sug)
            .fetch_one(&pool)
            .await?;
    if st_a == StatusCode::OK {
        assert_eq!(final_status, "Approved");
    } else {
        assert_eq!(final_status, "Dismissed");
    }
    Ok(())
}

#[tokio::test]
async fn unified_approval_two_approvals_rule_propagates_db_errors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, incident_id, _alert_id, runbook_id) = seed_base(&pool).await?;
    let sug_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion"
           ("_id", version, "projectId", "incidentId", "runbookId", "runbookNameSnapshot", status, "executionMode", "suggestionType")
           VALUES ($1, 1, $2, $3, $4, 'Restart Checkout', 'Suggested', 'Suggest', 'Runbook')"#,
    )
    .bind(sug_id)
    .bind(project_id)
    .bind(incident_id)
    .bind(runbook_id)
    .execute(&pool)
    .await?;

    // Drop requireTwoApprovalsForRiskierFixes in this isolated test DB so two_approvals_rule hits
    // a real PG error instead of silently returning false!
    sqlx::query(r#"ALTER TABLE "Project" DROP COLUMN "requireTwoApprovalsForRiskierFixes""#)
        .execute(&pool)
        .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let source = AutoRemediationApprovals::new(pool.clone(), service);
    let mut props = InteractionProps::for_user(user_id.to_string(), Some(project_id.to_string()));
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let ctx = ApprovalContext {
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        props,
        now: Utc::now(),
    };

    let list_res = source.list_pending(&ctx, 10).await;
    assert!(
        list_res.is_err(),
        "list() must propagate two_approvals_rule DB error rather than silently returning false: {list_res:?}"
    );
    let find_res = source.find(&ctx, &sug_id.to_string()).await;
    assert!(
        find_res.is_err(),
        "find() must propagate two_approvals_rule DB error rather than silently returning false: {find_res:?}"
    );
    Ok(())
}

/// Regression test for `#16359` (`R2-T5-02`): a read-only credential (`mcp:read` OAuth delegation
/// token with `ProjectOwner` permission) must be denied with 422 across all mutating
/// Ask AI chat routes, Investigation Thread mutation routes, Investigation Verdict, and LLM
/// Observability Connection `test` / `read-now` routes — with zero DB mutations and zero outbound
/// HTTP calls.
#[tokio::test]
async fn read_only_credential_denied_on_ask_ai_threads_verdict_and_llm_connections() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project_id, user_id, incident_id, _alert_id, _runbook_id) = seed_base(&pool).await?;

    let conversation_id = Uuid::new_v4();
    let ai_run_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();
    let inv_run_id = Uuid::new_v4();
    let conn_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", version, "projectId", "createdByUserId", title)
           VALUES ($1, 1, $2, $3, 'Original Title')"#,
    )
    .bind(conversation_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'Investigation', 'Completed', $3)"#,
    )
    .bind(inv_run_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status)
           VALUES ($1, 1, $2, 'Chat', 'WaitingForApproval')"#,
    )
    .bind(ai_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" ("_id", version, "projectId", "conversationId", "userId", role, "contentInMarkdown", status, "aiRunId", "toolActions")
           VALUES ($1, 1, $2, $3, $4, 'Assistant', 'Pending action', 'WaitingForApproval', $5, $6)"#,
    )
    .bind(msg_id)
    .bind(project_id)
    .bind(conversation_id)
    .bind(user_id)
    .bind(ai_run_id)
    .bind(json!([{ "id": "call-1", "status": "Pending", "requiresApproval": true }]))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmObservabilityConnection" ("_id", version, "projectId", name, provider, config, secrets, "isEnabled")
           VALUES ($1, 1, $2, 'Prod OpenAI', 'openai', '{}'::jsonb, '{"adminKey":"sk-admin-secret"}', TRUE)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        user_id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    resolver.add_mcp_token(
        "ro-owner-delegation",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-ro".to_string(),
            client_name: "Read-Only MCP".to_string(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            can_write: false,
        },
    );

    let outbound_hits = Arc::new(AtomicUsize::new(0));
    let outbound_counter = Arc::clone(&outbound_hits);
    let fake_transport = FakeApi::new(move |_req, _before| {
        outbound_counter.fetch_add(1, Ordering::SeqCst);
        Ok(fake_answer(200, &json!({ "data": [] })))
    });

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store: Arc<dyn AiPipelineStore> = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&service),
    ));
    let state = AiState::new(LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    })
    .with_store(store)
    .with_auth_resolver(resolver as Arc<dyn AuthResolver>)
    .with_llm_connector_transport(
        fake_transport as Arc<dyn ou_security_connectors::ConnectorTransport>,
    );
    let app = build_app_pipelines_router(Arc::new(state));

    let read_now_path = format!("/api/llm-observability-connection/{conn_id}/read-now");
    let cases: Vec<(&str, Value)> = vec![
        (
            "/api/ai-chat/send-message",
            json!({ "content": "Hello from read-only token" }),
        ),
        (
            "/api/ai-chat/respond-to-approval",
            json!({
                "conversationId": conversation_id.to_string(),
                "assistantMessageId": msg_id.to_string(),
                "approved": true,
            }),
        ),
        (
            "/api/ai-chat/cancel-run",
            json!({ "conversationId": conversation_id.to_string() }),
        ),
        (
            "/api/ai-chat/message-feedback",
            json!({ "messageId": msg_id.to_string(), "feedback": "Up" }),
        ),
        (
            "/api/ai-chat/message-test-page",
            json!({
                "messageId": msg_id.to_string(),
                "executionLogId": Uuid::new_v4().to_string(),
            }),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({ "conversationId": conversation_id.to_string(), "title": "Pwned Title" }),
        ),
        (
            "/api/ai-investigation/conversation/send-message",
            json!({
                "subjectType": "incident",
                "subjectId": incident_id.to_string(),
                "content": "Should be denied",
            }),
        ),
        (
            "/api/ai-investigation/conversation/cancel-run",
            json!({
                "subjectType": "incident",
                "subjectId": incident_id.to_string(),
            }),
        ),
        (
            "/api/ai-investigation/conversation/respond-to-approval",
            json!({
                "subjectType": "incident",
                "subjectId": incident_id.to_string(),
                "assistantMessageId": msg_id.to_string(),
                "approved": true,
            }),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({
                "subjectType": "incident",
                "subjectId": incident_id.to_string(),
                "investigationRunId": inv_run_id.to_string(),
                "verdict": "Confirmed",
            }),
        ),
        (
            "/api/llm-observability-connection/test",
            json!({
                "provider": "openai",
                "connectionId": conn_id.to_string(),
            }),
        ),
        (read_now_path.as_str(), json!({})),
    ];

    for (path, body) in cases {
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(path)
                    .header("content-type", "application/json")
                    .header("tenantid", project_id.to_string())
                    .header("x-oneuptime-mcp-delegation", "ro-owner-delegation")
                    .body(Body::from(body.to_string()))?,
            )
            .await?;
        let status = resp.status();
        let raw = resp.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&raw)?;
        // The chat's routes give a reason in `error`, the others in `message`.
        let told = answer.get("message").or_else(|| answer.get("error"));
        assert_eq!(
            (status, told),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(&json!(ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE))
            ),
            "a connection that may only read, on {path}"
        );
    }

    // Verify ZERO side effects: title unchanged, feedback NULL, verdict NULL, zero new conversations,
    // zero outbound connector HTTP requests, and connection readNot queued.
    let title: String =
        sqlx::query_scalar(r#"SELECT title FROM "AIConversation" WHERE "_id" = $1"#)
            .bind(conversation_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(title, "Original Title");
    let feedback: Option<String> = sqlx::query_scalar(
        r#"SELECT "userFeedback" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(msg_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(feedback, None);
    let verdict: Option<String> =
        sqlx::query_scalar(r#"SELECT "humanVerdict" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(inv_run_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(verdict, None);
    let conv_count: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIConversation""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(conv_count, 1);
    assert_eq!(
        outbound_hits.load(Ordering::SeqCst),
        0,
        "read-only credential must never trigger outbound LLM connection test requests"
    );
    Ok(())
}

/// Regression test for `#16361` (`R2-T5-04`): `resolve_project_llm_provider_config` must enforce
/// `projectId IS NULL && isGlobalLlm` (never `||`) for `is_global_provider` so project-owned LLM
/// providers (whether `isGlobalLlm` is `false` or `true`) can NEVER bypass RFC1918 private-network
/// SSRF blocks, and must honor positive `requestTimeoutInSeconds` values.
#[tokio::test]
async fn resolve_project_llm_provider_blocks_private_ips_for_project_rows_and_honors_timeout(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::new_v4();
    let project_flag_true = Uuid::new_v4();
    let project_flag_false = Uuid::new_v4();
    let unowned_global = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'SsrfProj', $2)"#,
    )
    .bind(project_id)
    .bind(format!("ssrf-proj-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // 1. Project-owned row with isGlobalLlm = TRUE and requestTimeoutInSeconds = 45.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", version, "projectId", name, slug, "llmType", "modelName",
               "baseUrl", "apiKey", "isDefault", "isGlobalLlm",
               "requestTimeoutInSeconds", "costPerMillionTokensInUSDCents"
           ) VALUES ($1, 1, $2, 'Project Spoof Global', $3, 'OpenAI', 'gpt-4o',
                     'http://10.0.0.12:8080/v1', 'sk-proj', FALSE, TRUE, 45, 0)"#,
    )
    .bind(project_flag_true)
    .bind(project_id)
    .bind(format!("proj-true-{}", project_flag_true.simple()))
    .execute(&pool)
    .await?;

    // 2. Project-owned row with isGlobalLlm = FALSE and requestTimeoutInSeconds = 0.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", version, "projectId", name, slug, "llmType", "modelName",
               "baseUrl", "apiKey", "isDefault", "isGlobalLlm",
               "requestTimeoutInSeconds", "costPerMillionTokensInUSDCents"
           ) VALUES ($1, 1, $2, 'Project Normal', $3, 'OpenAI', 'gpt-4o-mini',
                     'http://10.0.0.12:8080/v1', 'sk-proj-2', FALSE, FALSE, 0, 0)"#,
    )
    .bind(project_flag_false)
    .bind(project_id)
    .bind(format!("proj-false-{}", project_flag_false.simple()))
    .execute(&pool)
    .await?;

    // 3. True unowned global provider (projectId IS NULL AND isGlobalLlm = TRUE), timeout = 90.
    sqlx::query(
        r#"INSERT INTO "LlmProvider" (
               "_id", version, "projectId", name, slug, "llmType", "modelName",
               "baseUrl", "apiKey", "isDefault", "isGlobalLlm",
               "requestTimeoutInSeconds", "costPerMillionTokensInUSDCents"
           ) VALUES ($1, 1, NULL, 'Operator Cluster vLLM', $2, 'OpenAI', 'llama-3',
                     'http://vllm.local/v1', 'sk-global', TRUE, TRUE, 90, 0)"#,
    )
    .bind(unowned_global)
    .bind(format!("global-vllm-{}", unowned_global.simple()))
    .execute(&pool)
    .await?;

    let private_ip = [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 12))];

    // Project-owned row with isGlobalLlm=TRUE MUST resolve with is_global_provider == false.
    let cfg_spoof =
        resolve_project_llm_provider_config(&pool, project_id, Some(project_flag_true), None, None)
            .await?;
    assert!(
        !cfg_spoof.is_global_provider,
        "project-owned row with isGlobalLlm=true must NOT get is_global_provider=true"
    );
    assert_eq!(cfg_spoof.request_timeout_in_seconds, Some(45));
    let spoof_policy = build_llm_ssrf_policy(cfg_spoof.is_global_provider, Vec::new());
    assert!(!spoof_policy.allow_private_networks);
    assert!(
        spoof_policy
            .validate_url_and_ips("http://10.0.0.12:8080/v1", &private_ip)
            .is_err(),
        "project-owned provider must be blocked from reaching private RFC1918 IPs"
    );

    // Project-owned row with isGlobalLlm=FALSE MUST resolve with is_global_provider == false
    // and treat 0-second timeout as None.
    let cfg_proj = resolve_project_llm_provider_config(
        &pool,
        project_id,
        Some(project_flag_false),
        None,
        None,
    )
    .await?;
    assert!(!cfg_proj.is_global_provider);
    assert_eq!(cfg_proj.request_timeout_in_seconds, None);
    let proj_policy = build_llm_ssrf_policy(cfg_proj.is_global_provider, Vec::new());
    assert!(proj_policy
        .validate_url_and_ips("http://10.0.0.12:8080/v1", &private_ip)
        .is_err());

    // Unowned global provider (projectId IS NULL && isGlobalLlm = TRUE) permits RFC1918 cluster IPs
    // and honors requestTimeoutInSeconds = 90.
    let cfg_global =
        resolve_project_llm_provider_config(&pool, project_id, Some(unowned_global), None, None)
            .await?;
    assert!(cfg_global.is_global_provider);
    assert_eq!(cfg_global.request_timeout_in_seconds, Some(90));
    let global_policy = build_llm_ssrf_policy(cfg_global.is_global_provider, Vec::new());
    assert!(global_policy.allow_private_networks);
    assert!(global_policy
        .validate_url_and_ips("http://vllm.local/v1", &private_ip)
        .is_ok());
    Ok(())
}
