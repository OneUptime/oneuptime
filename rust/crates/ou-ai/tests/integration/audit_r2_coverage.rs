use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::rsa::{KeyPair, KeySize};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::routing::{get, post};
use axum::Router;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::lessons::capture::{CaptureOutcome, LessonCapture};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::{build_code_task_router, CodeTaskApiState};
use ou_ai::code_webhooks::code_host::{CodeHostDelivery, CodeHostProvider};
use ou_ai::code_webhooks::github::DEFAULT_GITHUB_TRIGGER_LABEL;
use ou_ai::code_webhooks::CodeWebhooks;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::fix_rules::{
    apply_rules_to_new_record, evaluate_rules_for_alert, evaluate_rules_for_incident,
};
use ou_ai::insight_scan::store::{
    upsert_candidates_with_options, UpsertOptions, MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN,
    STATUS_DISMISSED,
};
use ou_ai::insight_scan::InsightCandidate;
use ou_ai::llm::{LLMProviderConfig, LlmType};
use ou_ai::llm_connections::{test_connection, Settings, TestedProvider};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::toolbox::ProjectScopedToolExecutor;
use ou_ai::usage::AiUsage;
use ou_ai::{
    AIBillingService, AlwaysSucceedCharger, ClickHouseQueryClient, GitHubApp,
    HttpClickHouseQueryClient, LLMClient, ObservabilityToolExecutor,
};
use ou_base_api::auth::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_security_connectors::{ConnectorTransport, HttpRequest, HttpResponse, TransportError};
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;
use tower::ServiceExt as _;
use uuid::Uuid;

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

fn ephemeral_github_app(base: &str) -> Result<GitHubApp, Box<dyn std::error::Error>> {
    let key = KeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa keygen failed")?;
    let der = key.as_der().map_err(|_| "rsa pkcs8 failed")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::engine::general_purpose::STANDARD.encode(der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(base))
}

async fn post_json(
    router: &Router,
    uri: &str,
    token: Option<&str>,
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

#[tokio::test]
async fn int_investigation_card_thread_ask_ai_and_code_task_routes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let inc_waiting = Uuid::new_v4();
    let inc_completed = Uuid::new_v4();
    let inc_failed = Uuid::new_v4();
    let inc_running = Uuid::new_v4();
    let alert_completed = Uuid::new_v4();
    let repo_id = Uuid::new_v4();
    let task_id = Uuid::new_v4();
    let conv_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "enableAutomaticIncidentInvestigation")
           VALUES ($1, 1, 'IntCardProj', $2, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("icint-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug") VALUES ($1, 1, 'icint@acme.com', 'Owner', 'icint')"#,
    )
    .bind(owner_id)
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
        r#"INSERT INTO "Incident" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
               "aiInvestigationWaitUntil", "aiInvestigationDecision"
           ) VALUES ($1, $2, $2, 1, $3, 'Wait', 'wait-int', $4, $5, 1, $6, $7)"#,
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
        (inc_completed, 2, "comp-int"),
        (inc_failed, 3, "fail-int"),
        (inc_running, 4, "run-int"),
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
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId", "alertNumber"
           ) VALUES ($1, $2, $2, 1, $3, 'Alert', $4, $5, 1)"#,
    )
    .bind(alert_completed)
    .bind(now)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    let completed_run_id = Uuid::new_v4();
    let failed_run_id = Uuid::new_v4();
    let running_run_id = Uuid::new_v4();
    let alert_run_id = Uuid::new_v4();
    for (rid, inc, alert, status) in [
        (completed_run_id, Some(inc_completed), None, "Completed"),
        (failed_run_id, Some(inc_failed), None, "Failed"),
        (running_run_id, Some(inc_running), None, "Running"),
        (alert_run_id, None, Some(alert_completed), "Completed"),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "runType", "status",
                   "triggeredByIncidentId", "triggeredByAlertId", "startedAt", "completedAt"
               ) VALUES ($1, $2, $2, 1, $3, 'Investigation', $4, $5, $6, $2, $2)"#,
        )
        .bind(rid)
        .bind(now)
        .bind(project_id)
        .bind(status)
        .bind(inc)
        .bind(alert)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "incidentId", "aiRunId",
               "feedInfoInMarkdown", "incidentFeedEventType", "displayColor"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, '## Root Cause\nPool full', 'RootCause', '#ff0000')"#,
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
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, '## Root Cause\nCPU high', 'RootCause', '#ff0000')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(alert_completed)
    .bind(alert_run_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "sequence", "eventType", "toolName", "toolArguments", "resultSummary"
           ) VALUES ($1, $2, $2, 1, $3, $4, 1, 'ToolCall', 'query_incidents', '{"limit":5}', '{"rowCount":1}')"#,
    )
    .bind(Uuid::new_v4())
    .bind(now)
    .bind(project_id)
    .bind(completed_run_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title", "permissionMode")
           VALUES ($1, 1, $2, $3, 'Int Chat', 'Act')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "conversationId", "userId",
               "role", "status", "contentInMarkdown", "toolActions"
           ) VALUES ($1, $2, $2, 1, $3, $4, $5, 'Assistant', 'Completed', 'hi', '[]')"#,
    )
    .bind(msg_id)
    .bind(now)
    .bind(project_id)
    .bind(conv_id)
    .bind(owner_id)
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

    let auth = Arc::new(InMemoryAuthResolver::new("int-r2-secret"));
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
    let tok = auth.sign_user_jwt(&UserSessionClaims {
        user_id: owner_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let lock = Arc::new(LocalCacheBackend::new(128));
    let billing_svc = Arc::new(AIBillingService::new(lock, Arc::new(AlwaysSucceedCharger)));
    let store = Arc::new(PgAiPipelinesStore::with_service(
        pool.clone(),
        Arc::clone(&db),
    ));
    let state = AiState::with_pipeline_store(
        default_provider(),
        billing_svc,
        Arc::new(LLMClient::new()),
        store,
    )
    .with_auth_resolver(Arc::clone(&auth) as Arc<dyn AuthResolver>);
    let router = build_app_pipelines_router(Arc::new(state));

    // Exercise investigation_card, investigation_thread, and ask_ai routes in INT binary!
    for (path, body) in [
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": inc_waiting.to_string()}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": inc_completed.to_string()}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": inc_failed.to_string()}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": inc_running.to_string()}),
        ),
        (
            "/api/ai-investigation/alert",
            json!({"alertId": alert_completed.to_string()}),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "verdict": "Confirmed"}),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "verdict": "Rejected"}),
        ),
        (
            "/api/ai-investigation/evidence",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "sequence": 1}),
        ),
        (
            "/api/ai-investigation/try-again",
            json!({"subjectType": "incident", "subjectId": inc_failed.to_string()}),
        ),
        (
            "/api/ai-investigation/try-again",
            json!({"subjectType": "incident", "subjectId": inc_running.to_string()}),
        ),
        (
            "/api/ai-investigation/investigate-now",
            json!({"subjectType": "incident", "subjectId": inc_waiting.to_string()}),
        ),
        (
            "/api/ai-investigation/conversation",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string()}),
        ),
        (
            "/api/ai-investigation/conversation/send-message",
            json!({"subjectType": "incident", "subjectId": inc_completed.to_string(), "aiRunId": completed_run_id.to_string(), "message": "Why?"}),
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
            json!({"conversationId": conv_id.to_string(), "title": "Renamed"}),
        ),
    ] {
        let _ = post_json(&router, path, Some(&tok), Some(project_id), body).await?;
    }

    // Exercise code_task routes & writes in INT binary!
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
    let ct_router = build_code_task_router(Arc::new(CodeTaskApiState::new(
        auth,
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    )));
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
        let _ = post_json(&ct_router, path, Some(&tok), Some(project_id), body).await?;
    }

    Ok(())
}

#[derive(Debug)]
struct IntMockCodeHostTransport {
    mr_state: &'static str,
    is_fork: bool,
}

#[async_trait]
impl CodeHostTransport for IntMockCodeHostTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let url = request.url.as_str();
        let body = if url.contains("/members/all") {
            json!([{"username": "alice", "access_level": 30}])
        } else if url.contains("/notes") {
            json!({"id": 701, "body": "ok"})
        } else if url.contains("/merge_requests/") {
            json!({
                "iid": 10,
                "title": "Fix checkout",
                "state": self.mr_state,
                "web_url": "https://gitlab.example.test/acme/api/-/merge_requests/10",
                "source_branch": "fix-1",
                "target_branch": "main",
                "source_project_id": if self.is_fork { 999 } else { 42 },
                "target_project_id": 42,
                "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "author": {"username": "alice"}
            })
        } else if url.contains("/collaborators/") && url.contains("/permission") {
            json!({"permission": "write"})
        } else if url.contains("/pulls/") && url.contains("/commits") {
            json!([
                {"sha": "f0001", "commit": {"message": "AI fix", "author": {"name": "oneuptime-bot", "email": "bot@oneuptime.com"}}, "author": {"login": "oneuptime-bot"}},
                {"sha": "f0002", "commit": {"message": "Merge branch 'main' into fix", "author": {"name": "Alice", "email": "alice@acme.com"}}, "author": {"login": "alice"}},
                {"sha": "f0003", "commit": {"message": "Human edit", "author": {"name": "Alice", "email": "alice@acme.com"}}, "author": {"login": "alice"}}
            ])
        } else if url.contains("/git/commits/") {
            json!({
                "sha": "f0003",
                "commit": {"message": "Human edit", "author": {"name": "Alice", "email": "alice@acme.com"}},
                "files": [{"filename": "src/app.ts", "status": "modified", "additions": 4, "deletions": 1}]
            })
        } else if url.contains("/pulls/") {
            json!({
                "number": 5,
                "title": "Forgejo PR",
                "state": self.mr_state,
                "html_url": "https://code.example.test/acme/api/pulls/5",
                "head": {"ref": "fix-fg", "sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "repo": {"full_name": if self.is_fork { "other/api" } else { "acme/api" }}},
                "base": {"ref": "main", "repo": {"full_name": "acme/api"}},
                "user": {"login": "alice"}
            })
        } else if url.contains("/comments") {
            json!({"id": 801, "html_url": "https://code.example.test/acme/api/issues/5#comment-801"})
        } else {
            json!([])
        };
        Ok(CodeHostHttpResponse::new(
            200,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn int_code_host_github_webhooks_and_lesson_capture() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "int-wh-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let gh_router = Router::new()
        .route(
            "/app",
            get(|| async { (StatusCode::OK, json!({"slug": "oneuptime-app"}).to_string()) }),
        )
        .route(
            "/app/installations/4242/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({"token": "ghs_int_tok", "expires_at": "2099-01-01T00:00:00Z"})
                        .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/collaborators/alice/permission",
            get(|| async { (StatusCode::OK, json!({"permission": "write"}).to_string()) }),
        )
        .route(
            "/repos/acme/web/pulls/15",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "number": 15,
                        "title": "Closed PR",
                        "state": "closed",
                        "html_url": "https://github.com/acme/web/pull/15",
                        "head": {"ref": "fix-15", "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "repo": {"full_name": "acme/web"}},
                        "base": {"ref": "main", "repo": {"full_name": "acme/web"}},
                        "user": {"login": "alice"}
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/pulls/16",
            get(|| async {
                (
                    StatusCode::OK,
                    json!({
                        "number": 16,
                        "title": "Fork PR",
                        "state": "open",
                        "html_url": "https://github.com/acme/web/pull/16",
                        "head": {"ref": "fork-16", "sha": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", "repo": {"full_name": "outsider/web"}},
                        "base": {"ref": "main", "repo": {"full_name": "acme/web"}},
                        "user": {"login": "alice"}
                    })
                    .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/issues/{num}/comments",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({"id": 9001, "html_url": "https://github.com/acme/web/issues/15#issuecomment-9001"})
                        .to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/issues/comments/{id}/reactions",
            post(|| async { (StatusCode::CREATED, json!({"id": 1}).to_string()) }),
        );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, gh_router).await;
    });

    let project_id = Uuid::new_v4();
    let gl_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    let gl_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();
    let gh_repo = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'IntWH', $2, TRUE, '4242')"#,
    )
    .bind(project_id)
    .bind(format!("iwh-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let conn_table = find_table("CodeRepositoryConnection").ok_or("no conn table")?;
    for (cid, prov, host, tok) in [
        (gl_conn, "GitLab", "https://gitlab.example.test", "glpat-i"),
        (fg_conn, "Forgejo", "https://code.example.test", "fg-i"),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "provider": prov,
                "hostUrl": host,
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": tok, "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "gitHubAppInstallationId", "codeRepositoryConnectionId", "repositoryUrl",
               "gitLabProjectId", "isGitHubCommandsEnabled"
           ) VALUES
           ($1, 1, $4, 'gl', 'gl', 'GitLab', 'acme', 'api', 'main', NULL, $5, 'https://gitlab.example.test/acme/api', '42', TRUE),
           ($2, 1, $4, 'fg', 'fg', 'Forgejo', 'acme', 'api', 'main', NULL, $6, 'https://code.example.test/acme/api', NULL, TRUE),
           ($3, 1, $4, 'web', 'web', 'GitHub', 'acme', 'web', 'main', '4242', NULL, NULL, NULL, TRUE)"#,
    )
    .bind(gl_repo)
    .bind(fg_repo)
    .bind(gh_repo)
    .bind(project_id)
    .bind(gl_conn)
    .bind(fg_conn)
    .execute(&pool)
    .await?;

    let cache = Arc::new(LocalCacheBackend::new(256));
    let gh_app = Arc::new(ephemeral_github_app(&format!("http://{addr}"))?);
    let make_wh = |mr_state: &'static str, is_fork: bool| {
        CodeWebhooks::new(
            pool.clone(),
            Arc::clone(&db),
            cache.clone(),
            "https://dash.example.com",
        )
        .with_github_app(Arc::clone(&gh_app), Some("OneUptime".to_string()))
        .with_code_hosts(CodeHosts::new(
            Arc::clone(&db),
            Arc::new(IntMockCodeHostTransport { mr_state, is_fork }),
        ))
    };

    let wh_open = make_wh("opened", false);
    let gl_note = |note: &str, kind: &str| {
        json!({
            "object_kind": "note",
            "user": {"username": "alice"},
            "object_attributes": {"id": 99, "note": note, "noteable_type": kind, "url": "https://gitlab.example.test/acme/api/-/merge_requests/10#note_99"},
            "merge_request": {"iid": 10, "title": "Fix checkout", "url": "https://gitlab.example.test/acme/api/-/merge_requests/10"},
            "issue": {"iid": 3, "title": "Bug", "url": "https://gitlab.example.test/acme/api/-/issues/3"}
        })
    };
    for (note, kind, del) in [
        ("@oneuptime help", "MergeRequest", "i-1"),
        ("@oneuptime cancel", "MergeRequest", "i-2"),
        ("@oneuptime implement fix bug", "Issue", "i-3"),
        ("@oneuptime review", "MergeRequest", "i-4"),
    ] {
        let out = wh_open
            .handle_code_host_event(CodeHostDelivery {
                provider: CodeHostProvider::GitLab,
                repository_id: gl_repo,
                event: "Note Hook",
                delivery_id: Some(del),
                payload: &gl_note(note, kind),
            })
            .await?;
        assert!(out.handled);
    }
    let out_closed = make_wh("closed", false)
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("i-closed"),
            payload: &gl_note("@oneuptime review", "MergeRequest"),
        })
        .await?;
    assert_eq!(out_closed.outcome, "pull-request-not-open");
    let out_fork = make_wh("opened", true)
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("i-fork"),
            payload: &gl_note("@oneuptime revise style", "MergeRequest"),
        })
        .await?;
    assert_eq!(out_fork.outcome, "pull-request-from-fork");
    let out_off = make_wh("opened", false)
        .with_server_products(ServerProducts::new(Arc::clone(&db), "alerts", false))
        .handle_code_host_event(CodeHostDelivery {
            provider: CodeHostProvider::GitLab,
            repository_id: gl_repo,
            event: "Note Hook",
            delivery_id: Some("i-off"),
            payload: &gl_note("@oneuptime review", "MergeRequest"),
        })
        .await?;
    assert_eq!(out_off.outcome, "refused");

    // GitHub webhook events in INT binary!
    for (body, num, is_pr, del) in [
        ("@oneuptime-app help", 15, true, "gh-1"),
        ("@oneuptime-app cancel", 15, true, "gh-2"),
        ("@oneuptime-app review", 15, true, "gh-3"),
        ("@oneuptime-app revise types", 16, true, "gh-4"),
        ("@oneuptime-app production review", 16, true, "gh-5"),
        ("@oneuptime-app implement retry", 17, false, "gh-6"),
    ] {
        let mut issue = json!({"number": num, "title": "T", "html_url": format!("https://github.com/acme/web/issues/{num}")});
        if is_pr {
            issue["pull_request"] = json!({"url": "https://api.github.com/..."});
        }
        let out = wh_open
            .handle_github_event(
                "issue_comment",
                Some(del),
                &json!({
                    "action": "created",
                    "installation": {"id": 4242},
                    "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
                    "sender": {"login": "alice", "type": "User"},
                    "comment": {"id": 500 + num, "body": body, "html_url": "https://github.com/acme/web/issues/15#comment-500"},
                    "issue": issue
                }),
            )
            .await?;
        assert!(out.handled);
    }
    let _ = wh_open
        .handle_github_event(
            "issues",
            Some("gh-iss"),
            &json!({
                "action": "labeled",
                "installation": {"id": 4242},
                "repository": {"full_name": "acme/web", "name": "web", "owner": {"login": "acme"}},
                "sender": {"login": "alice", "type": "User"},
                "label": {"name": DEFAULT_GITHUB_TRIGGER_LABEL},
                "issue": {"number": 22, "title": "Bug", "body": "Desc", "html_url": "https://github.com/acme/web/issues/22"}
            }),
        )
        .await?;

    // LessonCapture Forgejo merge-commit individual-file path inside INT binary!
    let run_id = Uuid::new_v4();
    let pr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeRepositoryId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
    )
    .bind(run_id)
    .bind(project_id)
    .bind(fg_repo)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "codeRepositoryId", "aiRunId", "title",
               "pullRequestState", "pullRequestNumber", "headRefName", "baseRefName"
           ) VALUES ($1, 1, $2, $3, $4, 'Fix', 'merged', 5, 'fix-fg', 'main')"#,
    )
    .bind(pr_id)
    .bind(project_id)
    .bind(fg_repo)
    .bind(run_id)
    .execute(&pool)
    .await?;
    let capture = LessonCapture::new(
        LessonStore::new(Arc::new(LocalCacheBackend::new(64))),
        pool.clone(),
        Arc::clone(&db),
    )
    .with_code_hosts(Some(CodeHosts::new(
        Arc::clone(&db),
        Arc::new(IntMockCodeHostTransport {
            mr_state: "closed",
            is_fork: false,
        }),
    )));
    let _ = capture
        .capture(pr_id, PullRequestState::Merged, Utc::now())
        .await;
    assert_eq!(
        capture
            .capture(Uuid::new_v4(), PullRequestState::Open, Utc::now())
            .await,
        CaptureOutcome::Skipped("still-open")
    );

    server.abort();
    Ok(())
}

#[derive(Debug)]
struct StubConnectorTransport;

#[async_trait]
impl ConnectorTransport for StubConnectorTransport {
    async fn send(&self, _request: HttpRequest) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse::new(
            401,
            json!({"error": {"message": "invalid key"}}).to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn int_llm_connections_insight_store_fix_rules_and_resource_telemetry() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();

    // 1. llm_connections::test_connection across all 8 TestedProvider variants inside INT binary!
    let transport = StubConnectorTransport;
    for (provider, config, secrets) in [
        (
            TestedProvider::OpenAi,
            json!({}),
            json!({"adminApiKey": "sk-admin-test-1234567890"}),
        ),
        (
            TestedProvider::Anthropic,
            json!({}),
            json!({"adminApiKey": "sk-ant-admin-1234567890"}),
        ),
        (
            TestedProvider::AzureOpenAi,
            json!({"tenantId": "t1", "clientId": "c1", "subscriptionId": "s1", "resourceGroup": "rg", "accountName": "acct"}),
            json!({"clientSecret": "sec-123"}),
        ),
        (
            TestedProvider::GoogleVertexAi,
            json!({"projectId": "gcp-proj", "location": "us-central1"}),
            json!({"serviceAccountJson": "not-valid-sa-json"}),
        ),
        (
            TestedProvider::AwsBedrock,
            json!({"accessKeyId": "AKIA1234567890", "regions": "us-east-1"}),
            json!({"secretAccessKey": "secret-123456"}),
        ),
        (
            TestedProvider::Cursor,
            json!({}),
            json!({"apiKey": "key_1234567890"}),
        ),
        (
            TestedProvider::ClaudeEnterprise,
            json!({}),
            json!({"complianceAccessKey": "ck-1234567890"}),
        ),
        (
            TestedProvider::Microsoft365Copilot,
            json!({"tenantId": "t1", "clientId": "c1", "cloud": "global"}),
            json!({"clientSecret": "sec-123"}),
        ),
    ] {
        let settings = Settings {
            provider,
            config: map_of(config),
            secrets: map_of(secrets),
        };
        let res = test_connection(&settings, &transport, now, None).await;
        assert!(!res.provider.is_empty());
    }

    // 2. insight_scan::upsert_candidates_with_options inside INT binary!
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let cloud_id = Uuid::new_v4();
    let db_id = Uuid::new_v4();
    let k8s_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug", "enableAi",
               "enableAutomaticIncidentRemediation", "enableAutomaticAlertRemediation")
           VALUES ($1, $2, $2, 1, 'IntScan', $3, TRUE, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(now)
    .bind(format!("isc-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug")
           VALUES ($1, $2, $2, 1, $3, 'billing', 'billing')"#,
    )
    .bind(svc_id)
    .bind(now)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown",
               "occurrenceCount", "firstSeenAt", "lastSeenAt", "telemetryServiceId", "serviceName"
           ) VALUES
           ($1, $3, $3, 1, $4, 'DeployRegression', $5, 'High', 'int-fp-primary', 'Primary', 'D', 5, $3, $3, $6, 'billing'),
           ($2, $3, $3, 1, $4, 'LogVolumeSpike', 'ActionRequired', 'Low', 'int-fp-open', 'Open', 'D', 2, $3, $3, $6, 'billing')"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(now - Duration::minutes(10))
    .bind(project_id)
    .bind(STATUS_DISMISSED)
    .bind(svc_id)
    .execute(&pool)
    .await?;

    let mk =
        |fp: &str, itype: &'static str, sev: &'static str, svc: Option<Uuid>| InsightCandidate {
            insight_type: itype,
            severity: sev,
            fingerprint: fp.to_string(),
            title: format!("T {fp}"),
            detail_markdown: "D".to_string(),
            telemetry_service_id: svc,
            telemetry_exception_id: None,
            service_name: svc.map(|_| "billing".to_string()),
            metric_name: None,
            trace_id: None,
            evidence: json!({"source": "int"}),
        };
    let res1 = upsert_candidates_with_options(
        &pool,
        project_id,
        &[
            mk("int-fp-primary", "DeployRegression", "High", Some(svc_id)),
            mk("int-fp-sib-1", "ExceptionSpike", "High", Some(svc_id)),
            mk(
                "int-fp-sib-2",
                "TraceLatencyRegression",
                "Medium",
                Some(svc_id),
            ),
        ],
        now,
        UpsertOptions::default(),
    )
    .await;
    assert_eq!(res1.suppressed, 1);
    assert_eq!(res1.created.len(), 2);

    let mut cap_items = Vec::new();
    for i in 0..=(MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN + 1) {
        cap_items.push(mk(&format!("int-cap-{i}"), "ExceptionSpike", "Low", None));
    }
    let res2 = upsert_candidates_with_options(
        &pool,
        project_id,
        &cap_items,
        now,
        UpsertOptions {
            skip_correlation: true,
            window_minutes: None,
        },
    )
    .await;
    assert!(res2.dropped_by_cap >= 2);

    // 3. fix_rules inside INT binary (incident, alert, waiting decision)!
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
               "currentIncidentStateId", "incidentSeverityId", "incidentNumber"
           ) VALUES ($1, 1, $2, 'Outage', 'outage-int', $3, $4, 1)"#,
    )
    .bind(inc_id)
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
               "currentAlertStateId", "alertSeverityId", "alertNumber"
           ) VALUES ($1, 1, $2, 'Alert', $3, $4, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;

    apply_rules_to_new_record(&pool, project_id, RuleEntity::Incident, inc_id, true).await?;
    let inc_out = evaluate_rules_for_incident(&pool, project_id, inc_id).await?;
    assert!(inc_out.settled_waiting_decision);
    let _ = evaluate_rules_for_alert(&pool, project_id, alert_id).await?;

    // 4. resource_telemetry inside INT binary (Cloud resource with/without attributes, Cloud env, Database, K8s)!
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let ch_addr = listener.local_addr()?;
    let ch_router = Router::new().route("/", post(|| async { (StatusCode::OK, String::new()) }));
    let ch_server = tokio::spawn(async move {
        let _ = axum::serve(listener, ch_router).await;
    });
    let ch_query: Arc<dyn ClickHouseQueryClient> = Arc::new(
        HttpClickHouseQueryClient::new(format!("http://{ch_addr}"), "default", "", "oneuptime")
            .map_err(|e| format!("ch client: {e}"))?,
    );

    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'int-k8s', 'int-k8s', 'int-k8s')"#,
    )
    .bind(k8s_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
           VALUES ($1, 1, $2, 'int-db', 'int-db', 'int-db', 'postgresql')"#,
    )
    .bind(db_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let cloud_empty_id = Uuid::new_v4();
    let cloud_env_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudResourceKind", "telemetryAttributes"
           ) VALUES
           ($1, 1, $4, 'int-cr', 'int-cr', 'arn:aws:rds:us-east-1:123:db:prod', 'AWS', 'resource', '{"cloud.provider":"aws","db.instance":"prod"}'::jsonb),
           ($2, 1, $4, 'int-cr-empty', 'int-cr-empty', 'arn:aws:rds:us-east-1:123:db:empty', 'AWS', 'resource', '{}'::jsonb),
           ($3, 1, $4, 'int-cr-env', 'int-cr-env', 'aws-account-123', 'AWS', 'account', NULL)"#,
    )
    .bind(cloud_id)
    .bind(cloud_empty_id)
    .bind(cloud_env_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let exec = ProjectScopedToolExecutor::new(pool.clone(), Some(ch_query));
    for args in [
        json!({"resourceType": "KubernetesCluster", "resourceId": k8s_id.to_string(), "signal": "metrics"}),
        json!({"resourceType": "KubernetesCluster", "resourceId": k8s_id.to_string(), "signal": "logs"}),
        json!({"resourceType": "KubernetesCluster", "resourceId": k8s_id.to_string(), "signal": "traces"}),
        json!({"resourceType": "DatabaseServer", "resourceId": db_id.to_string(), "signal": "metrics"}),
        json!({"resourceType": "CloudResource", "resourceId": cloud_id.to_string(), "signal": "metrics", "attributes": {"env": "prod"}}),
        json!({"resourceType": "CloudResource", "resourceId": cloud_empty_id.to_string(), "signal": "metrics"}),
        json!({"resourceType": "CloudResource", "resourceId": cloud_env_id.to_string(), "signal": "metrics"}),
        json!({"resourceType": "CloudResource", "resourceId": cloud_id.to_string(), "signal": "logs"}),
    ] {
        let _ = exec
            .execute_observability_tool(
                &project_id.to_string(),
                "query_resource_telemetry",
                &map_of(args),
            )
            .await;
    }

    ch_server.abort();
    Ok(())
}
