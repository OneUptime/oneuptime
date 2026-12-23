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
use chrono::{DateTime, Duration, Utc};
use ou_ai::ai_memory::{read_code_fix_outcomes, MemoryReader, MemorySubjectKind};
use ou_ai::ai_rules::RuleEntity;
use ou_ai::ask_ai::actions::{PermissionMode, ToolActions};
use ou_ai::ask_ai::page_context::RequestedPageContext;
use ou_ai::ask_ai::store::AskAiStore;
use ou_ai::ask_ai::turn::{run_turn, ActionDeps, TurnDeps, TurnRequest};
use ou_ai::auto_remediation::command_plan::{CommandStepType, PlanCommand, PolicyVerdict};
use ou_ai::auto_remediation::command_rollback::undo_commands;
use ou_ai::auto_remediation::git_ops::{RevertWatch, WatchedField};
use ou_ai::auto_remediation::git_ops_inspector::put_back_now;
use ou_ai::auto_remediation::lasting_fix::{
    after_verification as lasting_after_verification, LastingFixOutcome, LastingFixSkip,
};
use ou_ai::auto_remediation::runbook_rollback::roll_back_runbook;
use ou_ai::auto_remediation::suggestion::{Suggestion, SuggestionType};
use ou_ai::auto_remediation::RemediationServices;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::change_impact::{ChangeWindowStats, NewExceptionType};
use ou_ai::closed_loop::ClosedLoopState;
use ou_ai::cloud_live_read::{CloudLiveReadOutcome, CloudLiveReadRequest, CloudLiveReader};
use ou_ai::code_fix::code_host_run_reply::CodeHostSweepReport;
use ou_ai::code_fix::exception_insight_fix::suggestion as suggest_exception_insight_fix;
use ou_ai::code_fix::fix_production::store_configuration_verdict::is_a_day_after_merge;
use ou_ai::code_fix::lessons::capture::{CaptureOutcome, LessonCapture};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_ai::code_fix::on_its_way::FixesOnTheirWay;
use ou_ai::code_fix::profile_evidence::{read_function, ProfileFunctionAsk, ProfileWindow};
use ou_ai::code_fix::profile_fix::{suggestion as suggest_profile_fix, ProfileFixRequest};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_fix::suggested_fixes::SuggestedFixes;
use ou_ai::code_fix::telemetry_scope::{RepositoryServices, RepositoryServicesGap, ScopedService};
use ou_ai::code_host_commits::{CodeHostCommitReader, GitHubCommitReader};
use ou_ai::code_task::readiness::{CodeFixReadiness, ExceptionTrace, ResolvableRepository};
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::code_task::{build_code_task_router, CodeTaskApiState, RepositoryReaders};
use ou_ai::code_webhooks::code_host::{CodeHostDelivery, CodeHostProvider};
use ou_ai::code_webhooks::github::DEFAULT_GITHUB_TRIGGER_LABEL;
use ou_ai::code_webhooks::CodeWebhooks;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::external_mcp::error::{FailureKind as McpFailureKind, McpError};
use ou_ai::fix_rules::{
    apply_rules_to_new_record, evaluate_rules_for_alert, evaluate_rules_for_incident,
};
use ou_ai::governance::{AIAgentRunLimits, AIRunLane, AIRunStopReason, AIRunTimeLimitSource};
use ou_ai::incidents_tool_reads::{IncidentsToolRead, IncidentsToolReader};
use ou_ai::insight_scan::scanner::{InsightScanner, ScannedProject};
use ou_ai::insight_scan::store::{
    upsert_candidates_with_options, UpsertOptions, MAX_NEW_INSIGHTS_PER_PROJECT_PER_SCAN,
    STATUS_DISMISSED,
};
use ou_ai::insight_scan::trace_insight::TraceTracingGap;
use ou_ai::insight_scan::InsightCandidate;
use ou_ai::investigation_start::{InvestigationStarter, InvestigationTriggerOutcome};
use ou_ai::llm::{LLMProviderConfig, LLMToolCall, LlmType, StopReason};
use ou_ai::llm_connections::azure::MonitorClient;
use ou_ai::llm_connections::bedrock::CloudWatchClient;
use ou_ai::llm_connections::chats::{ChatFetchOptions, PullState};
use ou_ai::llm_connections::copilot::GraphCopilotClient;
use ou_ai::llm_connections::entra::{EntraTokenClient, MicrosoftCloud};
use ou_ai::llm_connections::error::{FailureKind as LlmFailureKind, LlmProviderError};
use ou_ai::llm_connections::{test_connection, Settings, TestedProvider};
use ou_ai::notifications::should_send_ai_credit_recharge_failed_notice;
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::production_review::diff::{ChangedCode, ChangedCodeFile};
use ou_ai::production_review::findings::{FindingsInput, FindingsReads};
use ou_ai::production_review::host::{
    GitHubReviewedRepository, LineSuggestion, ProductionReviewHost, ProductionReviewHosts,
};
use ou_ai::production_review::queue::{
    ProductionReviewQueue, ProductionReviewRequest, ReviewRun, ReviewedHost,
};
use ou_ai::production_review::report::ProductionReviewTrigger;
use ou_ai::production_review::repository_profile::{
    CodeLocation, ProfiledFunction, RepositoryProductionProfile, RepositoryProfile,
    RepositoryReads, ServiceOperation, ServiceTraffic,
};
use ou_ai::production_review::runner::ProductionReviewRunner;
use ou_ai::production_review::scope::{ProductionReviewScope, RumApplicationFacts, ScopeReads};
use ou_ai::production_review::task_context::ProductionReviewTaskContext;
use ou_ai::recent_changes::{ChangeTelemetry, RecordedChange};
use ou_ai::run_limits::AiRunLimitsSource;
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm, ProjectLlmRelay};
use ou_ai::setup_actions::plan_limits::PlanLimits;
use ou_ai::setup_actions::runner::RunRefusal;
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::{
    AiLogStore, LlmLogRecord, LlmLogStatus, LlmProviderRecord, LlmProviderStore,
    PgAiPipelinesStore, ProjectAiStore,
};
use ou_ai::suspect_commits::CommitReader;
use ou_ai::telemetry_ai::duplicate_check::{DuplicateVerdict, DuplicateVerdictKind};
use ou_ai::toolbox::{PgClickHouseToolExecutor, ProjectScopedToolExecutor, ToolCallerContext};
use ou_ai::unified_approval::{
    ApprovalContext, ApprovalSource, AskAiApprovals, UnifiedApprovalState,
};
use ou_ai::usage::AiUsage;
use ou_ai::{
    AIBillingService, AlwaysSucceedCharger, ClickHouseQueryClient, GitHubApp,
    HttpClickHouseQueryClient, LLMClient, ObservabilityToolExecutor,
};
use ou_base_api::auth::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, LocalCacheBackend};
use ou_code_host::github::app::check_runs::{CheckRunConclusion, CheckRunContent};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_code_host::hosts::types::{CodeHostLineComment, CodeHostPullRequestDetails};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::on_call_run_feed::OnCallRunFeedRelay;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::NotPortedWorkspaceMessaging;
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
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

struct StubProfileTelemetry {
    empty_file: bool,
    zero_line: bool,
    anonymous: bool,
}

#[async_trait]
impl TelemetryReads for StubProfileTelemetry {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        Ok(Vec::new())
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(Vec::new())
    }

    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        Ok(json!({
            "profileTypes": [
                { "profileType": "cpu", "unit": "nanoseconds", "sampleCount": 1200, "category": "cpu" }
            ]
        }))
    }

    async fn function_list(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        let fn_name = if self.anonymous { "" } else { "renderCart" };
        let primary_file = if self.empty_file { "" } else { "src/cart.ts" };
        Ok(json!({
            "functions": [
                { "functionName": fn_name, "fileName": primary_file, "totalValue": 500 },
                { "functionName": fn_name, "fileName": "src/cart_alt.ts", "totalValue": 120 }
            ]
        }))
    }

    async fn function_focus(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
        let line_num = if self.zero_line { 0 } else { 42 };
        let fn_name = if self.anonymous { "" } else { "renderCart" };
        let file_name = if self.empty_file { "" } else { "src/cart.ts" };
        Ok(json!({
            "lineNumber": line_num,
            "selfValue": 300.0,
            "totalValue": 900.0,
            "sampleCount": 150.0,
            "windowTotal": 1000.0,
            "windowSampleCount": 1200.0,
            "truncated": true,
            "callers": {
                "functionName": fn_name,
                "fileName": file_name,
                "totalValue": 900.0,
                "children": [{
                    "functionName": "handleCheckout",
                    "fileName": "src/checkout.ts",
                    "totalValue": 800.0,
                    "children": []
                }]
            },
            "callees": {
                "functionName": fn_name,
                "fileName": file_name,
                "frameType": "app",
                "totalValue": 900.0,
                "children": [{
                    "functionName": "jsonParse",
                    "fileName": "node_modules/json/index.js",
                    "frameType": "library",
                    "totalValue": 600.0,
                    "children": []
                }]
            }
        }))
    }
}

#[derive(Debug)]
struct NoServicesStub;

#[async_trait]
impl ScopeReads for NoServicesStub {
    async fn repository_services(
        &self,
        _project_id: Uuid,
        _code_repository_id: Uuid,
    ) -> Result<RepositoryServices, DbError> {
        Ok(RepositoryServices {
            repository: None,
            services: Vec::new(),
            gap: Some(RepositoryServicesGap::NoServiceMapped),
        })
    }

    async fn resolvable_repositories(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ResolvableRepository>, DbError> {
        Ok(Vec::new())
    }

    async fn rum_applications(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<RumApplicationFacts>, DbError> {
        Ok(Vec::new())
    }
}

#[derive(Debug)]
struct NoTelemetryStub;

#[async_trait]
impl ChangeTelemetry for NoTelemetryStub {
    async fn window_stats(
        &self,
        _project_id: Uuid,
        _service_id: Uuid,
        _from: DateTime<Utc>,
        _to: DateTime<Utc>,
    ) -> Result<ChangeWindowStats, String> {
        Err("not read".to_string())
    }

    async fn new_exception_types(
        &self,
        _project_id: Uuid,
        _service_id: Uuid,
        _version: &str,
        _from: DateTime<Utc>,
        _to: DateTime<Utc>,
    ) -> Result<Vec<NewExceptionType>, String> {
        Err("not read".to_string())
    }
}

#[async_trait]
impl RepositoryReads for NoTelemetryStub {
    async fn traffic(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ServiceTraffic>, String> {
        Err("not read".to_string())
    }

    async fn operations(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ServiceOperation>, String> {
        Err("not read".to_string())
    }

    async fn code_locations(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<CodeLocation>, String> {
        Err("not read".to_string())
    }

    async fn functions(
        &self,
        _: Uuid,
        _: Uuid,
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<ProfiledFunction>, String> {
        Err("not read".to_string())
    }

    async fn changes(
        &self,
        _: Uuid,
        _: &[Uuid],
        _: DateTime<Utc>,
        _: DateTime<Utc>,
    ) -> Result<Vec<RecordedChange>, String> {
        Err("not read".to_string())
    }
}

#[derive(Debug)]
struct NoModelStub;

#[async_trait]
impl ProjectLlm for NoModelStub {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("no model".to_string()))
    }
}

#[tokio::test]
async fn int_batch_10c_covers_profile_evidence_ai_memory_lasting_fix_review_starter_and_scanner(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let inc_id = Uuid::new_v4();
    let inc_other = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let inc_state = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi",
               "enableAutomaticIncidentInvestigation", "enableAutomaticAlertInvestigation",
               "enableInsightFixTasks")
           VALUES ($1, 1, 'Int10C', $2, TRUE, TRUE, TRUE, TRUE)"#,
    )
    .bind(project_id)
    .bind(format!("int10c-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'cart-svc', 'cart-svc')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. profile_evidence::read_function + ProfileFunctionEvidence::to_text() inside INT binary!
    let root = InteractionProps::root();
    let win = ProfileWindow {
        start: now - Duration::hours(1),
        end: now,
    };
    let prev = ProfileWindow {
        start: now - Duration::hours(2),
        end: now - Duration::hours(1),
    };
    for (empty_file, zero_line, anonymous, fn_name, file_opt) in [
        (false, false, false, "renderCart", None),
        (false, true, false, "renderCart", Some("src/cart.ts")),
        (true, true, true, "", Some("")),
    ] {
        let tel = StubProfileTelemetry {
            empty_file,
            zero_line,
            anonymous,
        };
        let ev = read_function(
            &tel,
            &root,
            project_id,
            &ProfileFunctionAsk {
                service_id: svc_id,
                function_name: fn_name,
                file_name: file_opt,
                profile_type: Some("cpu"),
                window: win,
                before_window: Some(prev),
            },
        )
        .await?
        .ok_or("expected profile evidence")?;
        let text = ev.to_text();
        assert!(text.contains("Own-code time:"));
        assert!(text.contains("Compared with"));
        assert!(text.contains("Called from"));
        assert!(text.contains("Spends its time calling:"));
        assert!(text.contains("smallest ones are left out"));
    }

    // 2. ai_memory::read_code_fix_outcomes inside INT binary (linked run, carried-only, security-case skip, empty)
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Sev1', 'sev1', 1, '#ef4444')"#,
    )
    .bind(inc_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "order", "color", "isCreatedState")
           VALUES ($1, 1, $2, 'Created', 'created', 1, '#ef4444', TRUE)"#,
    )
    .bind(inc_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (iid, num, title, slug) in [
        (inc_id, 1i32, "Cart crash", "cart-crash"),
        (inc_other, 2, "Other", "other-inc"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "incidentNumber",
                   "currentIncidentStateId", "incidentSeverityId")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(iid)
        .bind(project_id)
        .bind(title)
        .bind(slug)
        .bind(num)
        .bind(inc_state)
        .bind(inc_sev)
        .execute(&pool)
        .await?;
    }
    let code_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'CodeFix', 'Completed', $3)"#,
    )
    .bind(code_run_id)
    .bind(project_id)
    .bind(inc_id)
    .execute(&pool)
    .await?;
    // PR linked via aiRunId
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "aiRunId", "title", "pullRequestNumber",
               "pullRequestState", "productionStatus", "productionSummary", "mergedAt"
           ) VALUES ($1, 1, $2, $3, 'Fix cart null', 101, 'merged', 'Verified', 'Errors stopped', $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(code_run_id)
    .bind(now)
    .execute(&pool)
    .await?;
    // PR without aiRunId using carriedIncidentIds
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "title", "pullRequestNumber",
               "pullRequestState", "productionStatus", "productionSummary",
               "carriedIncidentIds", "mergedAt"
           ) VALUES ($1, 1, $2, 'Chat fix cart', 102, 'merged', 'Regressed', 'Spiked', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!([inc_id.to_string()]))
    .bind(now)
    .execute(&pool)
    .await?;
    // PR carrying disallowed incident (filtered out)
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "title", "pullRequestNumber",
               "pullRequestState", "productionStatus", "productionSummary",
               "carriedIncidentIds", "mergedAt"
           ) VALUES ($1, 1, $2, 'Cross fix', 103, 'merged', 'Verified', 'Mixed', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(json!([inc_id.to_string(), inc_other.to_string()]))
    .bind(now)
    .execute(&pool)
    .await?;

    let empty_outcomes = read_code_fix_outcomes(
        &db,
        MemoryReader::Person(&root),
        project_id,
        MemorySubjectKind::Incident,
        &[],
    )
    .await;
    assert!(empty_outcomes.is_empty());
    let outcomes = read_code_fix_outcomes(
        &db,
        MemoryReader::Person(&root),
        project_id,
        MemorySubjectKind::Incident,
        &[inc_id],
    )
    .await;
    assert_eq!(outcomes.get(&inc_id).map(Vec::len), Some(2));

    // 3. auto_remediation::lasting_fix::after_verification inside INT binary (withdraw_under_lock with + without change)
    let rem_services = RemediationServices::new(
        pool.clone(),
        Arc::clone(&db),
        Arc::new(NotPortedWorkspaceMessaging),
    );
    let sug_with = Uuid::new_v4();
    let sug_without = Uuid::new_v4();
    let plan_with_change = json!({
        "rollbackStatus": "Completed",
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": "k8s-agent",
            "command": "kubectl scale deployment/cart --replicas=4 -n prod",
            "timeoutInMs": 5000,
            "rationale": "scale up",
            "expectedEffect": "more capacity",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "gitOps": {
                "controller": "ArgoCD",
                "ownerKind": "Application",
                "ownerName": "cart",
                "evidence": "argocd.argoproj.io/instance=cart",
                "objectKind": "Deployment",
                "objectName": "cart",
                "objectNamespace": "prod",
                "putsBack": true,
                "reconcilesOnItsOwn": true,
                "summary": "Argo CD reconciles Deployment/cart"
            },
            "gitOpsLastingFix": {
                "status": "proposed",
                "triggerReason": "temporary-mutation",
                "repositoryId": Uuid::new_v4().to_string(),
                "repositoryFullName": "acme/gitops",
                "triggeredAt": now.to_rfc3339()
            },
            "execution": { "status": "Succeeded", "exitCode": 0 }
        }]
    });
    let plan_without_change = json!({
        "rollbackStatus": "Completed",
        "commands": [{
            "sequence": 1,
            "stepType": "Kubectl",
            "kubernetesClusterId": Uuid::new_v4().to_string(),
            "runnerId": Uuid::new_v4().to_string(),
            "runnerNameSnapshot": "k8s-agent",
            "command": "kubectl rollout restart deployment/cart -n prod",
            "timeoutInMs": 5000,
            "rationale": "restart",
            "expectedEffect": "fresh pods",
            "policyVerdict": "AutoApproved",
            "wasAutoExecuted": true,
            "gitOps": {
                "controller": "ArgoCD",
                "ownerKind": "Application",
                "ownerName": "cart",
                "evidence": "argocd.argoproj.io/instance=cart",
                "objectKind": "Deployment",
                "objectName": "cart",
                "objectNamespace": "prod",
                "putsBack": true,
                "reconcilesOnItsOwn": true,
                "summary": "Argo CD reconciles Deployment/cart"
            },
            "gitOpsLastingFix": {
                "status": "proposed",
                "triggerReason": "temporary-mutation",
                "repositoryId": Uuid::new_v4().to_string(),
                "repositoryFullName": "acme/gitops",
                "triggeredAt": now.to_rfc3339()
            },
            "execution": { "status": "Succeeded", "exitCode": 0 }
        }]
    });
    for (sid, plan_val) in [
        (sug_with, plan_with_change),
        (sug_without, plan_without_change),
    ] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "status", "executionMode", "suggestionType", "commandPlan"
               ) VALUES ($1, 1, $2, $3, 'RolledBack', 'FullAuto', 'CommandPlan', $4)"#,
        )
        .bind(sid)
        .bind(project_id)
        .bind(inc_id)
        .bind(&plan_val)
        .execute(&pool)
        .await?;
        let sug = Suggestion {
            id: sid,
            project_id,
            incident_id: Some(inc_id),
            alert_id: None,
            ai_run_id: None,
            auto_remediation_rule_id: None,
            rule_name_snapshot: None,
            suggestion_type: SuggestionType::CommandPlan,
            command_plan: Some(plan_val),
            mcp_tool_call_plan: None,
            verification_window_minutes: None,
            resource_type: None,
            resource_id: None,
            kubernetes_cluster_id: None,
            created_at: Some(now),
            updated_at: Some(now),
            approved_at: None,
            runbook_id: None,
            runbook_name_snapshot: None,
            runbook_execution_id: None,
            runbook_track_record: None,
            verification_deadline_at: None,
            verification_note: None,
            auto_resolve_on_recovery: false,
        };
        let out = lasting_after_verification(&rem_services, &sug).await;
        assert_eq!(out, LastingFixOutcome::Withdrawn { sequence: 1 });
        // Second call sees Withdrawn (no longer Proposed) -> Skipped(RolledBack)
        let again = lasting_after_verification(&rem_services, &sug).await;
        assert_eq!(
            again,
            LastingFixOutcome::Skipped(LastingFixSkip::RolledBack)
        );
    }

    // 4. ProductionReviewRunner::review inside INT binary (missing context -> NOTHING_TO_REVIEW, missing repo -> skipped)
    let pr_queue = ProductionReviewQueue::new(pool.clone(), Semaphore::in_process());
    let pr_runner = ProductionReviewRunner::new(
        pool.clone(),
        pr_queue.clone(),
        ProductionReviewHosts::new(Arc::clone(&db)),
        Arc::new(ProductionReviewScope::new(Arc::new(NoServicesStub))),
        Arc::new(RepositoryProfile::new(Arc::new(NoTelemetryStub), None)),
        Arc::new(FindingsReads::new(pool.clone(), None)),
        Arc::new(NoModelStub),
        "https://dash.example.com",
        "OneUptime",
    );
    let empty_rev_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'ProductionReview', 'Running')"#,
    )
    .bind(empty_rev_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let empty_res = pr_runner
        .review(&ReviewRun {
            id: empty_rev_run_id,
            project_id,
            status: Some("Running".to_string()),
            attempt_count: 1,
            task_context: Some(json!({})),
            task_outcome: None,
            code_repository_id: None,
            created_at: Some(now),
        })
        .await
        .map_err(|e| format!("empty review: {e:?}"))?;
    assert!(empty_res.report.is_none());

    let pr_repo_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName"
           ) VALUES ($1, 1, $2, 'cart-repo', 'cart-repo', 'GitLab', 'acme', 'cart-repo', 'main')"#,
    )
    .bind(pr_repo_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let missing_repo_req = pr_queue
        .request(&ProductionReviewRequest {
            project_id,
            code_repository_id: pr_repo_id,
            pull_request_number: 7,
            pull_request_title: "Test PR".to_string(),
            head_sha: "a".repeat(40),
            is_from_fork: false,
            trigger: ProductionReviewTrigger::OneUptime,
            is_author_trusted: true,
            requested_by_login: None,
            requested_by_user_id: None,
            is_immediate: true,
            host: ReviewedHost::CodeHost {
                provider: ou_code_host::kind::CodeRepositoryType::GitLab,
                pull_request_url: None,
            },
        })
        .await?;
    let missing_repo_run = pr_queue
        .read(missing_repo_req.id)
        .await?
        .ok_or("missing queued review run")?;
    let skip_res = pr_runner
        .review(&missing_repo_run)
        .await
        .map_err(|e| format!("skip review: {e:?}"))?;
    assert!(skip_res.skipped_because.is_some());

    // 5. InvestigationStarter::investigate_new inside INT binary (product_off + alert queue + already investigated)
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "order", "color")
           VALUES ($1, 1, $2, 'Crit', 'crit', 1, '#ef4444')"#,
    )
    .bind(alert_sev)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "order", "color", "isCreatedState")
           VALUES ($1, 1, $2, 'Firing', 1, '#ef4444', TRUE)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumber",
               "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'High CPU', 1, $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'DefaultLLM', 'default-llm', 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let disabled_products = ServerProducts::new(Arc::clone(&db), "incidents", false);
    let starter_off = InvestigationStarter {
        pool: &pool,
        project_llm: None,
        server_products: Some(&disabled_products),
    };
    let off_out = starter_off
        .investigate_new(project_id, RuleEntity::Alert, alert_id, None)
        .await?;
    assert!(matches!(
        off_out,
        InvestigationTriggerOutcome::Skipped { ref code, .. } if code == "product_off"
    ));

    let starter_on = InvestigationStarter {
        pool: &pool,
        project_llm: None,
        server_products: None,
    };
    let queued_out = starter_on
        .investigate_new(project_id, RuleEntity::Alert, alert_id, None)
        .await?;
    assert!(matches!(
        queued_out,
        InvestigationTriggerOutcome::Queued { .. }
    ));
    let dup_out = starter_on
        .investigate_new(project_id, RuleEntity::Alert, alert_id, None)
        .await?;
    assert!(matches!(
        dup_out,
        InvestigationTriggerOutcome::AlreadyInvestigated
    ));

    // 6. InsightScanner::scan_project inside INT binary (routes open DeployRegression insight!)
    let dr_ins = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "telemetryServiceId", "serviceName",
               "evidence", "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, 1, $2, 'DeployRegression', 'Detected', 'High',
                     'fp-dr-int-1', 'Deploy regression on cart-svc', 'Errors jumped', $3, 'cart-svc',
                     $4, 1, $5, $5)"#,
    )
    .bind(dr_ins)
    .bind(project_id)
    .bind(svc_id)
    .bind(json!({
        "deployRegression": {
            "serviceId": svc_id.to_string(),
            "serviceName": "cart-svc",
            "changeTitle": "v2.0.0",
            "commitSha": "abcdef1234567890abcdef1234567890abcdef12"
        }
    }))
    .bind(now)
    .execute(&pool)
    .await?;

    let scanner = InsightScanner::new(
        pool.clone(),
        None,
        ServerProducts::new(Arc::clone(&db), "", false),
        Some(Arc::new(LocalCacheBackend::new(64))),
    );
    let summary = scanner
        .scan_project(&ScannedProject {
            id: project_id,
            enable_ai_insights: true,
            enable_profile_insights: false,
            enable_trace_insights: false,
            enable_exception_insights: false,
            enable_log_insights: false,
            enable_metric_insights: false,
        })
        .await;
    assert_eq!(summary.dropped_by_cap, 0);

    Ok(())
}

#[derive(Debug)]
struct MockLessonMergeTransport;

#[async_trait]
impl CodeHostTransport for MockLessonMergeTransport {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let u = &request.url;
        let ok = |v: Value| {
            Ok(CodeHostHttpResponse::new(
                200,
                v.to_string(),
                BTreeMap::new(),
            ))
        };
        // GitLab endpoints
        if u.contains("/merge_requests/51/commits") {
            return ok(json!([
                {
                    "id": "1111111111111111111111111111111111111111",
                    "title": "fix: initial AI fix",
                    "message": "fix: initial AI fix",
                    "author_name": "OneUptime AI",
                    "author_email": "ai@oneuptime.com"
                },
                {
                    "id": "2222222222222222222222222222222222222222",
                    "title": "Merge branch 'main' into fix-branch",
                    "message": "Merge branch 'main' into fix-branch",
                    "author_name": "Alice",
                    "author_email": "alice@acme.test"
                },
                {
                    "id": "3333333333333333333333333333333333333333",
                    "title": "refactor: tighten guard",
                    "message": "refactor: tighten guard",
                    "author_name": "Alice",
                    "author_email": "alice@acme.test"
                },
                {
                    "id": "4444444444444444444444444444444444444444",
                    "title": "fix: add null check",
                    "message": "fix: add null check",
                    "author_name": "Alice",
                    "author_email": "alice@acme.test"
                }
            ]));
        }
        if u.contains("/merge_requests/51/changes") || u.contains("/merge_requests/51/diffs") {
            return ok(json!([
                {
                    "old_path": "src/pay.ts",
                    "new_path": "src/pay.ts",
                    "new_file": false,
                    "deleted_file": false,
                    "renamed_file": false,
                    "diff": "@@ -1,2 +1,3 @@\n-old()\n+new()\n+guard()\n"
                }
            ]));
        }
        if u.contains("/repository/commits/") && u.contains("/diff") {
            return ok(json!([
                {
                    "old_path": "src/pay.ts",
                    "new_path": "src/pay.ts",
                    "new_file": false,
                    "deleted_file": false,
                    "renamed_file": false,
                    "diff": "@@ -2,1 +2,2 @@\n+check()\n"
                }
            ]));
        }
        if u.contains("/merge_requests/51/notes") {
            return ok(json!([]));
        }
        // Forgejo endpoints
        if u.contains("/pulls/52/commits") {
            return ok(json!([
                {
                    "sha": "1111111111111111111111111111111111111111",
                    "commit": {
                        "message": "fix: initial AI fix",
                        "author": { "name": "OneUptime AI", "email": "ai@oneuptime.com" }
                    },
                    "author": { "login": "oneuptime-bot" }
                },
                {
                    "sha": "2222222222222222222222222222222222222222",
                    "commit": {
                        "message": "Merge branch 'main' into fix-branch",
                        "author": { "name": "Alice", "email": "alice@acme.test" }
                    },
                    "author": { "login": "alice" }
                },
                {
                    "sha": "3333333333333333333333333333333333333333",
                    "commit": {
                        "message": "refactor: tighten guard",
                        "author": { "name": "Alice", "email": "alice@acme.test" }
                    },
                    "author": { "login": "alice" }
                },
                {
                    "sha": "4444444444444444444444444444444444444444",
                    "commit": {
                        "message": "fix: add null check",
                        "author": { "name": "Alice", "email": "alice@acme.test" }
                    },
                    "author": { "login": "alice" }
                }
            ]));
        }
        if u.contains("/pulls/52/files") {
            return ok(json!([
                {
                    "filename": "src/pay.ts",
                    "status": "modified",
                    "additions": 2,
                    "deletions": 1
                }
            ]));
        }
        if u.contains("/git/commits/") {
            return ok(json!({
                "sha": "3333333333333333333333333333333333333333",
                "commit": {
                    "message": "refactor: tighten guard",
                    "author": { "name": "Alice", "email": "alice@acme.test" }
                },
                "files": [
                    { "filename": "src/pay.ts", "status": "modified" }
                ]
            }));
        }
        if u.contains("/pulls/52/reviews") || u.contains("/issues/52/comments") {
            return ok(json!([]));
        }
        Ok(CodeHostHttpResponse::new(
            404,
            "{}".to_string(),
            BTreeMap::new(),
        ))
    }
}

#[tokio::test]
async fn int_batch_11d_covers_lessons_merge_profile_fix_code_task_sort_readiness_and_gh_host(
) -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let secret = "int-11d-secret";
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    let now = Utc::now();

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId",
               "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Int11D', $2, 'enterprise', TRUE, 'inst-11d')"#,
    )
    .bind(project_id)
    .bind(format!("int11d-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'Owner11D', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("o11d-{}@example.com", user_id.simple()))
    .bind(format!("o11d-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'checkout', 'checkout')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai-11d', 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. LessonCapture with intermediate branch merge + multi-commit same-file merging on GitLab & Forgejo!
    let gl_conn = Uuid::new_v4();
    let fg_conn = Uuid::new_v4();
    let conn_table = find_table("CodeRepositoryConnection").ok_or("no conn table")?;
    for (cid, prov, host) in [
        (gl_conn, "GitLab", "https://gitlab.example.test"),
        (fg_conn, "Forgejo", "https://forgejo.example.test"),
    ] {
        db.create(
            conn_table,
            map_of(json!({
                "_id": cid.to_string(),
                "projectId": project_id.to_string(),
                "provider": prov,
                "hostUrl": host,
                "accountLogin": "oneuptime-bot",
                "credentials": json!({"token": "tok-11d", "username": "oneuptime-bot"}).to_string(),
                "isReachableFromServer": true
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    }
    let gl_repo = Uuid::new_v4();
    let fg_repo = Uuid::new_v4();
    let disconnected_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName",
               "codeRepositoryConnectionId", "repositoryUrl", "gitLabProjectId"
           ) VALUES
           ($1, 1, $4, 'gl-pay', 'gl-pay', 'GitLab', 'acme', 'gl-pay', 'main', $5, 'https://gitlab.example.test/acme/gl-pay', 'acme/gl-pay'),
           ($2, 1, $4, 'fg-pay', 'fg-pay', 'Forgejo', 'acme', 'fg-pay', 'main', $6, 'https://forgejo.example.test/acme/fg-pay', NULL),
           ($3, 1, $4, 'unconn', 'unconn', 'GitLab', 'acme', 'unconn', 'main', NULL, NULL, NULL)"#,
    )
    .bind(gl_repo)
    .bind(fg_repo)
    .bind(disconnected_repo)
    .bind(project_id)
    .bind(gl_conn)
    .bind(fg_conn)
    .execute(&pool)
    .await?;

    let lesson_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "codeRepositoryId", "runType",
               "codeFixTaskType", "status", "codeChanges"
           ) VALUES ($1, 1, $2, $3, 'CodeFix', 'FixException', 'Completed', $4)"#,
    )
    .bind(lesson_run)
    .bind(project_id)
    .bind(gl_repo)
    .bind(json!({
        "files": [
            { "path": "src/pay.ts", "status": "modified", "additions": 2, "deletions": 1, "patch": "@@ -1,1 +1,2 @@\n+guard()\n" }
        ]
    }))
    .execute(&pool)
    .await?;

    let gl_pr = Uuid::new_v4();
    let fg_pr = Uuid::new_v4();
    for (pr_id, rid, num, url) in [
        (
            gl_pr,
            gl_repo,
            51i32,
            "https://gitlab.example.test/acme/gl-pay/-/merge_requests/51",
        ),
        (
            fg_pr,
            fg_repo,
            52i32,
            "https://forgejo.example.test/acme/fg-pay/pulls/52",
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId", "aiRunId",
                   "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "mergedAt"
               ) VALUES ($1, 1, $2, $3, $4, 'Fix pay', $5, $6, 'merged', $7)"#,
        )
        .bind(pr_id)
        .bind(project_id)
        .bind(rid)
        .bind(lesson_run)
        .bind(num)
        .bind(url)
        .bind(now)
        .execute(&pool)
        .await?;
    }

    let capture = LessonCapture::new(
        LessonStore::new(Arc::new(LocalCacheBackend::new(64))),
        pool.clone(),
        Arc::clone(&db),
    )
    .with_code_hosts(Some(CodeHosts::new(
        Arc::clone(&db),
        Arc::new(MockLessonMergeTransport),
    )));
    let gl_cap = capture.capture(gl_pr, PullRequestState::Merged, now).await;
    assert!(matches!(gl_cap, CaptureOutcome::Recorded(_)));
    let fg_cap = capture.capture(fg_pr, PullRequestState::Merged, now).await;
    assert!(matches!(fg_cap, CaptureOutcome::Recorded(_)));

    // 2. code_task/routes.rs POST /code-task/repositories?sortBy=activity + CodeFixReadiness runner checks!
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
    let auth = Arc::new(InMemoryAuthResolver::new("int-11d-jwt"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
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
    let token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;

    let tel = Arc::new(StubProfileTelemetry {
        empty_file: false,
        zero_line: false,
        anonymous: false,
    });
    let code_state = Arc::new(
        CodeTaskApiState::new(
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&db),
            pool.clone(),
            ai_store.clone(),
            ai_store.clone(),
            usage,
            billing.clone(),
        )
        .with_telemetry(tel),
    );
    let code_router = build_code_task_router(Arc::clone(&code_state));

    // Seed an active CodeRequest profile-fix AIRun on gl_repo (used for both sortBy=activity AND profile_fix!)
    let active_prof_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "codeRepositoryId", "runType",
               "codeFixTaskType", "status", "taskContext", "carriedIncidentIds"
           ) VALUES ($1, 1, $2, $3, 'CodeFix', 'CodeRequest', 'Queued', $4, $5)"#,
    )
    .bind(active_prof_run)
    .bind(project_id)
    .bind(gl_repo)
    .bind(json!({
        "request": {
            "context": [{
                "type": "Profile",
                "serviceId": svc_id.to_string(),
                "functionName": "renderCart",
                "fileName": "src/cart.ts"
            }]
        }
    }))
    .bind(json!([Uuid::new_v4().to_string()]))
    .execute(&pool)
    .await?;

    for payload in [
        json!({ "order": "activity", "skip": 0, "limit": 10 }),
        json!({ "order": "activity", "group": "connected", "skip": 0, "limit": 10 }),
        json!({ "order": "activity", "group": "notConnected", "skip": 0, "limit": 10 }),
    ] {
        let sort_req = Request::builder()
            .method(Method::POST)
            .uri("/code-task/repositories")
            .header("content-type", "application/json")
            .header("tenantid", project_id.to_string())
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(payload.to_string()))?;
        let sort_resp = code_router.clone().oneshot(sort_req).await?;
        assert_eq!(sort_resp.status(), StatusCode::OK);
    }

    // CodeFixReadiness: project runner with takesCodeFixes = FALSE -> blocker with RUNNER_TAKES_CODE_FIXES_CHECK_TITLE,
    // then takesCodeFixes = TRUE -> "Runner online: ..."!
    let runner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive"
           ) VALUES ($1, 1, $2, 'ProjectRunner11D', 'pr-11d', $3, FALSE, TRUE, TRUE, FALSE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .bind(ou_crypto::encrypt("rk", secret))
    .execute(&pool)
    .await?;
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        billing,
        false,
    ));
    let (r_off, _) = readiness
        .exception_readiness_in_repository(project_id, gl_repo)
        .await?;
    assert!(!r_off.is_ready());
    sqlx::query(r#"UPDATE "Runner" SET "takesCodeFixes" = TRUE WHERE "_id" = $1"#)
        .bind(runner_id)
        .execute(&pool)
        .await?;
    let (r_on, _) = readiness
        .exception_readiness_in_repository(project_id, gl_repo)
        .await?;
    assert!(r_on.is_ready());

    // 3. code_fix::profile_fix::suggestion inside INT binary:
    //    (a) active FixProfile task visible to root owner AND hidden from zero-perm viewer
    //    (b) cancelled task + zero-perm viewer with connected repo -> returns none
    //    (c) project AI disabled -> returns none
    let fixes = SuggestedFixes::new(Arc::clone(&code_state), Arc::clone(&readiness));
    let root_props = InteractionProps::root();
    let other_label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'OtherLbl', 'other-lbl', '#112233')"#,
    )
    .bind(other_label)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut bare_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::default()
    };
    bare_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ReadCodeRepository".to_string(),
                label_ids: vec![other_label.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let win = ProfileWindow {
        start: now - Duration::hours(1),
        end: now,
    };
    let req_owner = ProfileFixRequest {
        project_id,
        person: &root_props,
        service_id: svc_id,
        function_name: "renderCart",
        file_name: "src/cart.ts",
        profile_type: Some("cpu"),
        window: win,
        before_window: None,
    };
    let sug_owner = suggest_profile_fix(&fixes, &req_owner).await?;
    assert_eq!(sug_owner.task_id, Some(active_prof_run));
    assert!(!sug_owner.is_hidden);

    let req_bare = ProfileFixRequest {
        person: &bare_props,
        ..req_owner
    };
    let sug_bare_active = suggest_profile_fix(&fixes, &req_bare).await?;
    assert!(sug_bare_active.is_hidden);
    assert!(sug_bare_active.task_id.is_none());

    // Cancel active task -> bare viewer has locatable.is_empty() while connected repo exists -> returns none
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Cancelled' WHERE "_id" = $1"#)
        .bind(active_prof_run)
        .execute(&pool)
        .await?;
    let sug_bare_no_repo = suggest_profile_fix(&fixes, &req_bare).await?;
    assert!(sug_bare_no_repo.evidence.is_none());

    // Delete all repositories -> owner sees offer with has_connected_repository = false
    sqlx::query(r#"UPDATE "CodeRepository" SET "deletedAt" = NOW() WHERE "projectId" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let sug_no_conn = suggest_profile_fix(&fixes, &req_owner).await?;
    assert!(sug_no_conn.evidence.is_some());

    // Disable AI -> returns none immediately
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let sug_ai_off = suggest_profile_fix(&fixes, &req_owner).await?;
    assert!(sug_ai_off.evidence.is_none());

    // 4. GitHubReviewHost::write_suggestions, line_suggestion_format, and commit_reader inside INT binary!
    let gh_router = Router::new()
        .route(
            "/app/installations/{inst}/access_tokens",
            post(|| async {
                (
                    StatusCode::CREATED,
                    json!({ "token": "ghs_11d", "expires_at": "2099-01-01T00:00:00Z" }).to_string(),
                )
            }),
        )
        .route(
            "/repos/acme/web/pulls/7/reviews",
            post(|| async { (StatusCode::OK, json!({ "id": 999 }).to_string()) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, gh_router).await;
    });
    let gh_app = Arc::new(ephemeral_github_app(&format!("http://{addr}"))?);
    let hosts = ProductionReviewHosts::new(Arc::clone(&db)).with_github_app(gh_app, None);
    let gh_host = hosts
        .github(GitHubReviewedRepository {
            installation_id: "inst-11d".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "web".to_string(),
        })
        .ok_or("expected github review host")?;
    assert!(gh_host.writes_suggestions());
    let _ = gh_host.line_suggestion_format().await;
    assert!(gh_host.commit_reader().is_some());
    let pr_details = CodeHostPullRequestDetails {
        number: 7,
        title: "Fix".to_string(),
        is_open: true,
        is_merged: false,
        is_draft: false,
        html_url: "https://github.com/acme/web/pull/7".to_string(),
        author_login: "alice".to_string(),
        author_id: "42".to_string(),
        head_sha: "a".repeat(40),
        head_ref_name: "fix".to_string(),
        base_ref_name: "main".to_string(),
        is_from_fork: false,
        changed_files_count: 1,
        changed_line_count: 2,
        updated_at: now.to_rfc3339(),
        labels: Vec::new(),
        body: Some(String::new()),
        diff_refs: None,
    };
    let posted_keys = gh_host
        .write_suggestions(
            &pr_details,
            "Review body",
            &[LineSuggestion {
                key: "sug-1".to_string(),
                comment: CodeHostLineComment {
                    path: "src/pay.ts".to_string(),
                    old_path: None,
                    line: 12,
                    body: "Check null".to_string(),
                },
            }],
        )
        .await
        .map_err(|e| format!("write_suggestions: {e:?}"))?;
    assert_eq!(posted_keys, vec!["sug-1".to_string()]);

    srv.abort();
    Ok(())
}

#[derive(Debug)]
struct NoopConnTransport;

#[async_trait]
impl ConnectorTransport for NoopConnTransport {
    async fn send(&self, _req: HttpRequest) -> Result<HttpResponse, TransportError> {
        Err(TransportError::new("unused"))
    }
}

#[tokio::test]
async fn int_batch_11e_covers_public_debug_parse_builders_and_helpers() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();

    // 1. ProjectScopedToolExecutor Debug
    let exec = ProjectScopedToolExecutor::new(pool.clone(), None);
    assert!(format!("{exec:?}").contains("ProjectScopedToolExecutor"));

    // 2. llm_connections Debug/Display impls (ChatFetchOptions, Entra, Copilot, Bedrock, Azure, LlmProviderError)
    let transport = NoopConnTransport;
    let opts = ChatFetchOptions {
        transport: &transport,
        now,
        state: PullState::default(),
        backfill_start: now - Duration::days(1),
        window_end: now,
        max_requests: 1,
        max_duration: std::time::Duration::from_secs(5),
        timeout: None,
    };
    assert!(format!("{opts:?}").contains("ChatFetchOptions"));

    let guid = Uuid::new_v4().to_string();
    let entra = EntraTokenClient::new(
        &transport,
        &guid,
        &guid,
        "secret-1",
        MicrosoftCloud::Public,
        "Azure",
        None,
    )
    .map_err(|e| format!("entra: {e}"))?;
    assert!(format!("{entra:?}").contains("EntraTokenClient"));

    let mut ms_cfg = Map::new();
    ms_cfg.insert("tenantId".to_string(), json!(guid));
    ms_cfg.insert("clientId".to_string(), json!(guid));
    ms_cfg.insert("subscriptionId".to_string(), json!(guid));
    ms_cfg.insert("cloud".to_string(), json!("public"));
    let mut ms_sec = Map::new();
    ms_sec.insert("clientSecret".to_string(), json!("sec-ms"));
    let ms_settings = Settings {
        provider: TestedProvider::AzureOpenAi,
        config: ms_cfg,
        secrets: ms_sec,
    };
    let copilot = GraphCopilotClient::new(&transport, &ms_settings, None)
        .map_err(|e| format!("copilot: {e}"))?;
    assert!(format!("{copilot:?}").contains("GraphCopilotClient"));
    let azure =
        MonitorClient::new(&transport, &ms_settings, None).map_err(|e| format!("azure: {e}"))?;
    assert!(format!("{azure:?}").contains("MonitorClient"));

    let mut aws_cfg = Map::new();
    aws_cfg.insert("accessKeyId".to_string(), json!("AKIAIOSFODNN7EXAMPLE"));
    let mut aws_sec = Map::new();
    aws_sec.insert("secretAccessKey".to_string(), json!("secret-aws-key"));
    let aws_settings = Settings {
        provider: TestedProvider::AwsBedrock,
        config: aws_cfg,
        secrets: aws_sec,
    };
    let bedrock = CloudWatchClient::new(&transport, &aws_settings, "us-east-1", None, now)
        .map_err(|e| format!("bedrock: {e}"))?;
    assert!(format!("{bedrock:?}").contains("CloudWatchClient"));

    let llm_err = LlmProviderError::new("bad config", LlmFailureKind::Settings, &[]);
    assert_eq!(format!("{llm_err}"), "bad config");
    let mcp_err = McpError::new(McpFailureKind::Unreachable, "cannot connect");
    assert_eq!(format!("{mcp_err}"), "cannot connect");

    // 3. TraceTracingGap::parse, DuplicateVerdict::to_json, CodeHostSweepReport::summary,
    //    is_a_day_after_merge, ToolActions::is_empty, ProjectLlmRelay, InMemoryAiStore
    assert_eq!(
        TraceTracingGap::parse("NoChildSpans"),
        Some(TraceTracingGap::NoChildSpans)
    );
    assert_eq!(
        TraceTracingGap::parse("UntracedTime"),
        Some(TraceTracingGap::UntracedTime)
    );
    assert_eq!(
        TraceTracingGap::parse("SilentFailures"),
        Some(TraceTracingGap::SilentFailures)
    );
    assert_eq!(TraceTracingGap::parse("Other"), None);

    let dup_v = DuplicateVerdict {
        telemetry_exception_id: Uuid::new_v4().to_string(),
        verdict: DuplicateVerdictKind::Duplicate,
        reason: "same stack".to_string(),
    };
    assert_eq!(dup_v.to_json()["reason"], "same stack");

    let sweep_rep = CodeHostSweepReport {
        answered: 2,
        deferred: 1,
        failed: 0,
        ..CodeHostSweepReport::default()
    };
    assert!(sweep_rep.summary().contains("answered 2"));
    assert!(is_a_day_after_merge(now - Duration::hours(25), now));
    assert!(!is_a_day_after_merge(now - Duration::hours(1), now));
    assert!(ToolActions::default().is_empty());

    let relay = ProjectLlmRelay::new();
    assert!(relay.get().is_none());
    relay.set(Arc::new(NoModelStub));
    assert!(relay.get().is_some());

    let mem_store = InMemoryAiStore::new();
    mem_store.put_project_run_limits(Uuid::new_v4(), Default::default());

    // 4. ProductionReview & CodeFix Debug/builder methods
    let pr_hosts = ProductionReviewHosts::new(Arc::clone(&db))
        .with_github_app_name(Some("ou-bot".to_string()));
    assert!(format!("{pr_hosts:?}").contains("ProductionReviewHosts"));
    let findings = FindingsReads::new(pool.clone(), None);
    assert!(format!("{findings:?}").contains("FindingsReads"));
    let profile = RepositoryProfile::new(Arc::new(NoTelemetryStub), None);
    assert!(format!("{profile:?}").contains("RepositoryProfile"));
    let scope = ProductionReviewScope::new(Arc::new(NoServicesStub));
    assert!(format!("{scope:?}").contains("ProductionReviewScope"));
    let queue = ProductionReviewQueue::new(pool.clone(), Semaphore::in_process());
    assert!(format!("{queue:?}").contains("ProductionReviewQueue"));

    let mut pr_ctx = ProductionReviewTaskContext::read(Some(&json!({
        "productionReview": {
            "requestNumber": 1,
            "requestedAt": now.to_rfc3339(),
            "headSha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "requestedByLogin": "alice"
        },
        "codeHostPullRequest": {
            "provider": "GitLab",
            "codeRepositoryId": Uuid::new_v4().to_string(),
            "pullRequestNumber": 9
        }
    })))
    .ok_or("expected task context")?;
    assert_eq!(pr_ctx.requested_by_login(), Some("alice"));
    pr_ctx.as_map_mut().insert("extra".to_string(), json!(true));
    assert_eq!(pr_ctx.into_value()["extra"], json!(true));

    let code_hosts = CodeHosts::guarded(Arc::clone(&db), true);
    assert!(format!("{code_hosts:?}").contains("CodeHosts"));
    let on_its_way = FixesOnTheirWay::hold(&pool, Uuid::new_v4()).await?;
    assert!(format!("{on_its_way:?}").contains("FixesOnTheirWay"));
    let lesson_store = LessonStore::new(Arc::new(LocalCacheBackend::new(16)));
    assert!(format!("{lesson_store:?}").contains("LessonStore"));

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
    let auth = Arc::new(InMemoryAuthResolver::new("11e-jwt"));
    let code_state = Arc::new(CodeTaskApiState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store.clone(),
        usage,
        billing.clone(),
    ));
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        billing,
        false,
    ));
    assert!(format!("{readiness:?}").contains("CodeFixReadiness"));
    let fixes = SuggestedFixes::new(Arc::clone(&code_state), Arc::clone(&readiness));
    assert!(format!("{fixes:?}").contains("SuggestedFixes"));

    let local_cache = Arc::new(LocalCacheBackend::new(16));
    let webhooks = CodeWebhooks::new(
        pool.clone(),
        Arc::clone(&db),
        local_cache.clone(),
        "https://dash.example.com",
    )
    .with_lessons(LessonCapture::new(
        lesson_store,
        pool.clone(),
        Arc::clone(&db),
    ));
    let _ = webhooks;

    let ai_state = Arc::new(AiState::new(default_provider()));
    let approvals = Arc::new(UnifiedApprovalState::new(Arc::clone(&ai_state)));
    let cl = ClosedLoopState::new(
        ai_state,
        approvals,
        Arc::clone(&code_state),
        Arc::clone(&db),
        local_cache,
    )
    .with_server_products(ServerProducts::new(Arc::clone(&db), "", false));
    assert!(format!("{cl:?}").contains("ClosedLoopState"));

    Ok(())
}

#[derive(Debug)]
struct FailingCache;

#[async_trait]
impl CacheBackend for FailingCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
    async fn set(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("cache down".to_string()))
    }
}

#[async_trait]
impl AtomicCacheBackend for FailingCache {
    async fn set_if_absent(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<bool, CacheError> {
        Err(CacheError::Backend("atomic down".to_string()))
    }
    async fn take(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("atomic down".to_string()))
    }
    async fn delete_if_value(&self, _key: &str, _expected: &str) -> Result<bool, CacheError> {
        Err(CacheError::Backend("atomic down".to_string()))
    }
}

#[derive(Debug)]
struct StubCloudLiveReader;

#[async_trait]
impl CloudLiveReader for StubCloudLiveReader {
    async fn read(&self, _request: CloudLiveReadRequest) -> CloudLiveReadOutcome {
        CloudLiveReadOutcome {
            ok: false,
            error_message: Some("stub".to_string()),
            ..CloudLiveReadOutcome::default()
        }
    }
}

#[derive(Debug)]
struct StubIncidentsReader;

#[async_trait]
impl IncidentsToolReader for StubIncidentsReader {
    async fn setup_health(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _include_dismissed: bool,
    ) -> Result<IncidentsToolRead, String> {
        Err("stub".to_string())
    }
    async fn who_is_told(
        &self,
        _project_id: Uuid,
        _props: &InteractionProps,
        _query: &str,
    ) -> Result<IncidentsToolRead, String> {
        Err("stub".to_string())
    }
}

#[derive(Debug)]
struct TinyRunLimits;

#[async_trait]
impl AiRunLimitsSource for TinyRunLimits {
    async fn read(&self, _project_id: &str, _lane: Option<AIRunLane>) -> AIAgentRunLimits {
        AIAgentRunLimits {
            max_llm_calls: Some(2),
            max_tool_calls: Some(1),
            max_tokens: None,
            max_wall_clock_ms: 60_000,
            time_limit_source: AIRunTimeLimitSource::Default,
        }
    }
    fn settings_url(
        &self,
        _project_id: &str,
        _reason: AIRunStopReason,
        _limits: &AIAgentRunLimits,
    ) -> Option<String> {
        Some("https://dash.example.com/settings/ai".to_string())
    }
}

#[derive(Debug)]
struct AlwaysToolLlm;

#[async_trait]
impl ProjectLlm for AlwaysToolLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let mut args = Map::new();
        args.insert("nodes".to_string(), json!([]));
        args.insert("edges".to_string(), json!([]));
        Ok(AiLogResponse {
            content: "Working on it".to_string(),
            tool_calls: Some(vec![LLMToolCall {
                id: Uuid::new_v4().to_string(),
                name: "check_workflow_draft".to_string(),
                arguments: args,
                arguments_parse_error: None,
            }]),
            stop_reason: Some(StopReason::ToolUse),
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }
}

#[derive(Debug)]
struct StubTurnLlm {
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ProjectLlm for StubTurnLlm {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        let idx = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut args = Map::new();
        args.insert("nodes".to_string(), json!([]));
        args.insert("edges".to_string(), json!([]));
        let (content, tool_calls, stop_reason) = if idx == 0 {
            (
                String::new(),
                vec![LLMToolCall {
                    id: "tc-wf-1".to_string(),
                    name: "check_workflow_draft".to_string(),
                    arguments: args,
                    arguments_parse_error: None,
                }],
                Some(StopReason::ToolUse),
            )
        } else {
            (
                "Partial answer".to_string(),
                Vec::new(),
                Some(StopReason::Length),
            )
        };
        Ok(AiLogResponse {
            content,
            tool_calls: if tool_calls.is_empty() {
                None
            } else {
                Some(tool_calls)
            },
            stop_reason,
            reasoning: None,
            llm_log_id: Uuid::new_v4(),
            llm_log: LlmLogRecord::new(request.project_id, LlmLogStatus::Success),
        })
    }
}

#[tokio::test]
async fn int_batch_12a_covers_commit_reader_host_memory_lessons_gh_and_closed_pool() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_closed_guard, closed_pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    closed_pool.close().await;

    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let closed_db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(closed_pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();

    // 1. InMemoryAiStore remaining trait methods (100% coverage of store/memory.rs!)
    let mem = InMemoryAiStore::new();
    let pid_m = Uuid::new_v4();
    let run_m = Uuid::new_v4();
    mem.put_project(pid_m, InMemoryProject::default());
    mem.put_project_run_limits(pid_m, Default::default());
    assert!(mem.project_run_limit_settings(pid_m).await?.is_some());
    assert!(!mem.claim_not_enabled_ai_notice(Uuid::new_v4()).await?);
    assert!(mem.claim_not_enabled_ai_notice(pid_m).await?);
    assert!(!mem.claim_not_enabled_ai_notice(pid_m).await?);
    mem.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Zeta".to_string()),
        description: None,
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        fast_model_name: None,
        is_global_llm: true,
        is_default: true,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });
    mem.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: None,
        description: None,
        llm_type: Some("OpenAI".to_string()),
        api_key: Some("k2".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        fast_model_name: None,
        is_global_llm: true,
        is_default: false,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });
    let globals = mem.unowned_global_providers().await?;
    assert_eq!(globals.len(), 2);
    assert!(mem.resolve_pipeline_provider(pid_m).await?.is_some());
    let mut rec = LlmLogRecord::new(pid_m, LlmLogStatus::Success);
    rec.ai_run_id = Some(run_m);
    rec.model_name = Some("gpt-4o".to_string());
    rec.completion_tokens = 42;
    rec.total_tokens = 100;
    let log_id = mem.record_pipeline_llm_log(rec).await?;
    assert!(log_id.is_some());
    let usage_m = mem.run_completion_usage(run_m).await?;
    assert_eq!(usage_m.completion_calls, 1);
    assert_eq!(usage_m.output_tokens, 42);

    // 2. Local fake GitHub server for GitHubCommitReader, GitHubReviewHost::write_check_run (403 + caches),
    //    AND GitHub LessonCapture with intermediate branch merge + eligibility skips!
    let gh_router = Router::new()
        .route(
            "/app/installations/{id}/access_tokens",
            post(|axum::Json(body): axum::Json<Value>| async move {
                if body.pointer("/permissions/checks").is_some() {
                    return (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        axum::Json(json!({
                            "message": "The permissions requested are not granted to this installation."
                        })),
                    );
                }
                (
                    StatusCode::CREATED,
                    axum::Json(json!({
                        "token": "ghs_12a_tok",
                        "expires_at": "2099-01-01T00:00:00Z"
                    })),
                )
            }),
        )
        .route(
            "/repos/{owner}/{repo}/compare/{spec}",
            get(|| async {
                axum::Json(json!({
                    "commits": [{
                        "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                        "commit": {
                            "message": "fix: compare",
                            "author": { "name": "Alice", "email": "alice@acme.test", "date": "2026-01-01T00:00:00Z" }
                        },
                        "author": { "login": "alice" }
                    }],
                    "files": [{
                        "filename": "src/pay.ts",
                        "status": "modified",
                        "additions": 3,
                        "deletions": 1,
                        "patch": "@@ -1,1 +1,2 @@\n+guard()\n"
                    }]
                }))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/commits",
            get(|| async {
                axum::Json(json!([{
                    "sha": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    "commit": {
                        "message": "fix: file commit",
                        "author": { "name": "Alice", "email": "alice@acme.test", "date": "2026-01-01T00:00:00Z" }
                    },
                    "author": { "login": "alice" }
                }]))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/commits/{sha}",
            get(|| async {
                axum::Json(json!({
                    "sha": "3333333333333333333333333333333333333333",
                    "commit": {
                        "message": "refactor: human edit",
                        "author": { "name": "Alice", "email": "alice@acme.test", "date": "2026-01-01T00:00:00Z" }
                    },
                    "author": { "login": "alice" },
                    "files": [{
                        "filename": "src/pay.ts",
                        "status": "modified",
                        "additions": 2,
                        "deletions": 0,
                        "patch": "@@ -1,1 +1,3 @@\n+check()\n"
                    }]
                }))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/commits/{sha}/pulls",
            get(|| async {
                axum::Json(json!([{
                    "number": 77,
                    "title": "Fix pay",
                    "html_url": "https://github.com/acme/api/pull/77"
                }]))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/pulls/{num}/commits",
            get(|| async {
                axum::Json(json!([
                    {
                        "sha": "1111111111111111111111111111111111111111",
                        "commit": {
                            "message": "fix: initial AI fix",
                            "author": { "name": "OneUptime AI", "email": "ai@oneuptime.com" }
                        },
                        "author": { "login": "oneuptime[bot]", "type": "Bot" }
                    },
                    {
                        "sha": "2222222222222222222222222222222222222222",
                        "commit": {
                            "message": "Merge branch 'main' into fix-branch",
                            "author": { "name": "Alice", "email": "alice@acme.test" }
                        },
                        "author": { "login": "alice", "type": "User" }
                    },
                    {
                        "sha": "3333333333333333333333333333333333333333",
                        "commit": {
                            "message": "refactor: tighten guard",
                            "author": { "name": "Alice", "email": "alice@acme.test" }
                        },
                        "author": { "login": "alice", "type": "User" }
                    }
                ]))
            }),
        )
        .route(
            "/repos/{owner}/{repo}/pulls/{num}/comments",
            get(|| async { axum::Json(json!([])) }),
        )
        .route(
            "/repos/{owner}/{repo}/issues/{num}/comments",
            get(|| async { axum::Json(json!([])) }),
        )
        .route(
            "/repos/{owner}/{repo}/check-runs",
            post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    axum::Json(json!({ "message": "Resource not accessible by integration" })),
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, gh_router).await;
    });
    let app = Arc::new(ephemeral_github_app(&format!("http://{addr}"))?);

    // 2a. GitHubCommitReader (both CommitReader AND CodeHostCommitReader methods!)
    let gh_reader = GitHubCommitReader::new(Arc::clone(&app), "inst-12a", "acme", "api");
    assert!(gh_reader.lists_commits_of_file());
    assert!(gh_reader.reads_patches());
    let cmp = CommitReader::compare(&gh_reader, "base1", "head1")
        .await
        .map_err(|e| format!("compare: {e:?}"))?;
    assert_eq!(cmp.commits.len(), 1);
    let (_, cfiles) = CommitReader::commit(&gh_reader, "3333333333333333333333333333333333333333")
        .await
        .map_err(|e| format!("commit: {e:?}"))?;
    assert_eq!(cfiles.len(), 1);
    let prs = CommitReader::pull_requests_of_commit(
        &gh_reader,
        "3333333333333333333333333333333333333333",
    )
    .await
    .map_err(|e| format!("prs: {e:?}"))?;
    assert_eq!(prs.len(), 1);
    let fcommits = CommitReader::commits_of_file(&gh_reader, "src/pay.ts", Some("main"), 5)
        .await
        .map_err(|e| format!("commits_of_file: {e:?}"))?;
    assert_eq!(fcommits.len(), 1);
    let (_, pfiles) =
        CommitReader::commit_with_patches(&gh_reader, "3333333333333333333333333333333333333333")
            .await
            .map_err(|e| format!("commit_with_patches: {e:?}"))?;
    assert_eq!(pfiles.len(), 1);
    let crange = CodeHostCommitReader::compare_range(&gh_reader, "base1", "head1")
        .await
        .map_err(|e| format!("compare_range: {e:?}"))?;
    assert_eq!(crange.files.len(), 1);
    let (_, cfiles2) = CodeHostCommitReader::commit_and_files(
        &gh_reader,
        "3333333333333333333333333333333333333333",
    )
    .await
    .map_err(|e| format!("commit_and_files: {e:?}"))?;
    assert_eq!(cfiles2.len(), 1);

    // 2b. GitHubReviewHost::write_check_run 403 PermissionMissing -> note_checks_permission_missing + cache hit + failing cache!
    let check_content = CheckRunContent {
        name: "OneUptime Review".to_string(),
        head_sha: "3333333333333333333333333333333333333333".to_string(),
        conclusion: CheckRunConclusion::Success,
        title: "Clean".to_string(),
        summary: "No issues".to_string(),
        details_url: "https://dash.example.com".to_string(),
        external_id: Uuid::new_v4().to_string(),
    };
    let ok_cache = Arc::new(LocalCacheBackend::new(16));
    let gh_host_cached = ProductionReviewHosts::new(Arc::clone(&db))
        .with_github_app(Arc::clone(&app), Some("oneuptime".to_string()))
        .with_cache(ok_cache)
        .github(GitHubReviewedRepository {
            installation_id: "inst-12a".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
        })
        .ok_or("expected cached github host")?;
    assert!(gh_host_cached
        .write_check_run(None, None, &check_content)
        .await
        .map_err(|e| format!("write_check_run 1: {e:?}"))?
        .is_none());
    // Second call hits is_checks_permission_known_missing() == true!
    assert!(gh_host_cached
        .write_check_run(None, None, &check_content)
        .await
        .map_err(|e| format!("write_check_run 2: {e:?}"))?
        .is_none());

    let gh_host_bad_cache = ProductionReviewHosts::new(Arc::clone(&db))
        .with_github_app(Arc::clone(&app), Some("oneuptime".to_string()))
        .with_cache(Arc::new(FailingCache))
        .github(GitHubReviewedRepository {
            installation_id: "inst-12a-fail".to_string(),
            organization_name: "acme".to_string(),
            repository_name: "api".to_string(),
        })
        .ok_or("expected failing-cache github host")?;
    assert!(gh_host_bad_cache
        .write_check_run(None, None, &check_content)
        .await
        .map_err(|e| format!("write_check_run 3: {e:?}"))?
        .is_none());

    // 2c. GitHub LessonCapture with intermediate branch merge + eligibility skip branches!
    let project_id = Uuid::new_v4();
    let gh_repo = Uuid::new_v4();
    let git_repo = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Int12A', $2, TRUE, 'inst-12a')"#,
    )
    .bind(project_id)
    .bind(format!("int12a-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           ) VALUES
           ($1, 1, $3, 'gh-api', 'gh-api', 'GitHub', 'acme', 'api', 'main', 'inst-12a'),
           ($2, 1, $3, 'raw-git', 'raw-git', 'Git', 'acme', 'raw', 'main', NULL)"#,
    )
    .bind(gh_repo)
    .bind(git_repo)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let gh_run = Uuid::new_v4();
    let non_codefix_run = Uuid::new_v4();
    let restricted_run = Uuid::new_v4();
    let orphan_reply_run = Uuid::new_v4();
    let restricted_reply_run = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "version", "projectId", "codeRepositoryId", "runType",
               "codeFixTaskType", "status", "codeChanges", "codeTaskId"
           ) VALUES
           ($1, 1, $6, $7, 'CodeFix', 'FixException', 'Completed', $8, NULL),
           ($2, 1, $6, $7, 'Investigation', NULL, 'Completed', NULL, NULL),
           ($3, 1, $6, $7, 'CodeFix', 'FixSensitiveDataInTelemetry', 'Completed', NULL, NULL),
           ($4, 1, $6, $7, 'CodeFix', 'FixException', 'Completed', NULL, $9),
           ($5, 1, $6, $7, 'CodeFix', 'FixException', 'Completed', NULL, $3)"#,
    )
    .bind(gh_run)
    .bind(non_codefix_run)
    .bind(restricted_run)
    .bind(orphan_reply_run)
    .bind(restricted_reply_run)
    .bind(project_id)
    .bind(gh_repo)
    .bind(json!({"files": [{"path": "src/pay.ts", "status": "modified", "additions": 2, "deletions": 1, "patch": "@@ -1,1 +1,2 @@\n+guard()\n"}]}))
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let gh_pr = Uuid::new_v4();
    let git_pr = Uuid::new_v4();
    let no_run_pr = Uuid::new_v4();
    let non_cf_pr = Uuid::new_v4();
    let restricted_pr = Uuid::new_v4();
    let orphan_pr = Uuid::new_v4();
    let restricted_reply_pr = Uuid::new_v4();
    for (pr_id, rid, run_opt, num) in [
        (gh_pr, gh_repo, Some(gh_run), 77i32),
        (git_pr, git_repo, Some(gh_run), 78i32),
        (no_run_pr, gh_repo, None, 79i32),
        (non_cf_pr, gh_repo, Some(non_codefix_run), 80i32),
        (restricted_pr, gh_repo, Some(restricted_run), 81i32),
        (orphan_pr, gh_repo, Some(orphan_reply_run), 82i32),
        (
            restricted_reply_pr,
            gh_repo,
            Some(restricted_reply_run),
            83i32,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" (
                   "_id", "version", "projectId", "codeRepositoryId", "aiRunId",
                   "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "mergedAt"
               ) VALUES ($1, 1, $2, $3, $4, 'PR', $5, 'https://github.com/acme/api/pull/77', 'merged', $6)"#,
        )
        .bind(pr_id)
        .bind(project_id)
        .bind(rid)
        .bind(run_opt)
        .bind(num)
        .bind(now)
        .execute(&pool)
        .await?;
    }
    let gh_capture = LessonCapture::new(
        LessonStore::new(Arc::new(LocalCacheBackend::new(64))),
        pool.clone(),
        Arc::clone(&db),
    )
    .with_github_app(Some(Arc::clone(&app)));
    assert!(matches!(
        gh_capture
            .capture(gh_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Recorded(_)
    ));
    assert_eq!(
        gh_capture
            .capture(git_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("code-host-reader-unavailable")
    );
    assert_eq!(
        gh_capture
            .capture(no_run_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("no-codefix-run")
    );
    assert_eq!(
        gh_capture
            .capture(non_cf_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("non-codefix-run")
    );
    assert_eq!(
        gh_capture
            .capture(restricted_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("restricted-security-run")
    );
    assert_eq!(
        gh_capture
            .capture(orphan_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("first-turn-not-found")
    );
    assert_eq!(
        gh_capture
            .capture(restricted_reply_pr, PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("restricted-first-turn")
    );
    assert_eq!(
        gh_capture
            .capture(Uuid::new_v4(), PullRequestState::Merged, now)
            .await,
        CaptureOutcome::Skipped("pull-request-not-found")
    );

    // 3. Closed-pool graceful degradation across command_rollback, runbook_rollback,
    //    git_ops_inspector, insight_scan::store, FindingsReads, notifications, CodeFixReadiness!
    let closed_rem = RemediationServices::new(
        closed_pool.clone(),
        Arc::clone(&closed_db),
        Arc::new(RecordedChannels::default()),
    );
    let stub_fix = Suggestion {
        id: Uuid::new_v4(),
        project_id,
        incident_id: Some(Uuid::new_v4()),
        alert_id: None,
        ai_run_id: None,
        auto_remediation_rule_id: None,
        rule_name_snapshot: Some("Rule".to_string()),
        suggestion_type: SuggestionType::CommandPlan,
        command_plan: None,
        mcp_tool_call_plan: None,
        verification_window_minutes: Some(15),
        resource_type: None,
        resource_id: None,
        kubernetes_cluster_id: Some(Uuid::new_v4()),
        created_at: Some(now),
        updated_at: Some(now),
        approved_at: Some(now),
        runbook_id: Some(Uuid::new_v4()),
        runbook_name_snapshot: Some("RB".to_string()),
        runbook_execution_id: None,
        runbook_track_record: Some(json!({
            "rollbackRunbookId": Uuid::new_v4().to_string(),
            "rollbackStatus": "NotAttempted"
        })),
        verification_deadline_at: None,
        verification_note: None,
        auto_resolve_on_recovery: false,
    };
    let undone = undo_commands(&closed_rem, &stub_fix).await;
    assert!(undone.is_some());
    let rb_res = roll_back_runbook(&closed_rem, &stub_fix, None, now).await;
    assert!(rb_res.as_deref().is_some_and(|s| s.contains("failed")));
    let plan_cmd = PlanCommand {
        sequence: 1,
        step_type: CommandStepType::Kubectl,
        runner_id: Uuid::new_v4().to_string(),
        runner_name_snapshot: "agent".to_string(),
        kubernetes_cluster_id: stub_fix.kubernetes_cluster_id.map(|u| u.to_string()),
        kubernetes_cluster_name_snapshot: Some("prod".to_string()),
        kubectl_tier: None,
        resource_type: None,
        resource_id: None,
        resource_name_snapshot: None,
        resource_command_tier: None,
        managed_as_code: None,
        command: "kubectl rollout restart deployment/web -n prod".to_string(),
        timeout_in_ms: 5000,
        rationale: "restart".to_string(),
        expected_effect: "healthy".to_string(),
        rollback_command: None,
        policy_verdict: PolicyVerdict::AutoApproved,
        rolled_back_change_id: None,
        was_auto_executed: false,
        git_ops: None,
        revert_watch: None,
        git_ops_lasting_fix: None,
        dry_run: None,
        reach: None,
        track_record: None,
        execution: None,
        rollback_execution: None,
    };
    let watch = RevertWatch {
        kind: "Deployment".to_string(),
        name: "web".to_string(),
        namespace: "prod".to_string(),
        deleted: false,
        fields: vec![WatchedField {
            path: "spec.replicas".to_string(),
            before: Some("2".to_string()),
            after: Some("4".to_string()),
        }],
        more_fields: false,
        captured_at: now.to_rfc3339(),
        last_checked_at: None,
        put_back_at: None,
        put_back_fields: Vec::new(),
    };
    assert!(put_back_now(&closed_pool, &stub_fix, &plan_cmd, &watch)
        .await
        .is_none());

    // insight_scan::store FK error on unopened primary (lines 584-594)
    let bad_proj = Uuid::new_v4();
    let fk_res = upsert_candidates_with_options(
        &pool,
        bad_proj,
        &[InsightCandidate {
            insight_type: "DeployRegression",
            severity: "High",
            fingerprint: "fk-fail-primary".to_string(),
            title: "FK fail".to_string(),
            detail_markdown: "D".to_string(),
            telemetry_service_id: None,
            telemetry_exception_id: None,
            service_name: Some("api".to_string()),
            metric_name: None,
            trace_id: None,
            evidence: json!({}),
        }],
        now,
        UpsertOptions::default(),
    )
    .await;
    assert_eq!(fk_res.failed, 1);

    // production_review::FindingsReads on closed pool -> unread_sections includes Exceptions & Incidents
    let findings_reads = FindingsReads::new(closed_pool.clone(), None);
    let scoped = vec![ScopedService {
        id: Uuid::new_v4(),
        name: "api".to_string(),
        method: "stack-trace",
        evidence: "src/pay.ts".to_string(),
        path_in_repository: Some("src".to_string()),
    }];
    let changed = ChangedCode {
        files: vec![ChangedCodeFile {
            path: "src/pay.ts".to_string(),
            previous_path: None,
            status: "modified".to_string(),
            base_lines: Vec::new(),
            function_names: Vec::new(),
            routes: Vec::new(),
            has_patch: true,
        }],
        file_count: 1,
        code_file_count: 1,
        is_truncated: false,
    };
    let empty_profile = RepositoryProductionProfile {
        read_at: now.to_rfc3339(),
        traffic: Vec::new(),
        operations: Vec::new(),
        code_locations: Vec::new(),
        functions: Vec::new(),
        suspect_deploys: Vec::new(),
        unread: Vec::new(),
    };
    let fin = FindingsInput {
        project_id,
        changed: &changed,
        services: &scoped,
        touched: &scoped,
        profile: &empty_profile,
        now,
        commit_reader: None,
        base_commit_sha: None,
        base_ref_name: None,
        pull_request: None,
        slo_freeze_check_enforcement: None,
    };
    assert!(format!("{fin:?}").contains("FindingsInput"));
    let findings = findings_reads.find(fin).await;
    assert!(findings.unread_sections.len() >= 2);

    // notifications::should_send_ai_credit_recharge_failed_notice fails open on FailingAtomicCache
    let failing_atomic: Arc<dyn AtomicCacheBackend> = Arc::new(FailingCache);
    assert!(
        should_send_ai_credit_recharge_failed_notice(project_id, Some(&failing_atomic), None).await
    );

    // CodeFixReadiness::exception_readiness_and_repository on closed pool with InMemoryAiStore -> Err(DbError::Database) caught!
    let mem_arc = Arc::new(mem);
    let closed_billing = AiBilling::new(
        mem_arc.clone(),
        RechargeGuard::without_valkey(),
        false,
        None,
    );
    let closed_readiness = CodeFixReadiness::new(
        Arc::clone(&closed_db),
        closed_pool.clone(),
        mem_arc.clone(),
        mem_arc,
        closed_billing,
        false,
    );
    let closed_readiness_res = closed_readiness
        .exception_readiness_and_repository(
            pid_m,
            ExceptionTrace {
                stack_trace: Some("at pay (src/pay.ts:10:1)"),
                service_id: None,
                last_seen_in_release: None,
                first_seen_in_release: None,
            },
        )
        .await;
    assert!(closed_readiness_res.is_err());

    // 4. RunRefusal::status & message + PgClickHouseToolExecutor builders!
    for (r, expected_code, expected_msg) in [
        (RunRefusal::BadData("b".to_string()), 400u16, "b"),
        (RunRefusal::Forbidden("f".to_string()), 403u16, "f"),
        (RunRefusal::PaymentRequired("p".to_string()), 402u16, "p"),
        (RunRefusal::Conflict("c".to_string()), 409u16, "c"),
    ] {
        assert_eq!(r.status(), expected_code);
        assert_eq!(r.message(), expected_msg);
    }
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
    let auth = Arc::new(InMemoryAuthResolver::new("12a-jwt"));
    let code_state = Arc::new(CodeTaskApiState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store.clone(),
        usage,
        billing,
    ));
    let _pg_exec = PgClickHouseToolExecutor::new(
        pool.clone(),
        None,
        ToolCallerContext {
            project_id,
            user_id: None,
            ai_run_id: None,
            allow_mutations: false,
            shared_report_of: None,
        },
    )
    .with_cloud_live_reader(Arc::new(StubCloudLiveReader))
    .with_incidents_tool_reader(Arc::new(StubIncidentsReader))
    .with_code_readers(Arc::new(RepositoryReaders::new(Arc::clone(&db))))
    .with_code_tasks(Arc::clone(&code_state));

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn int_batch_12b_covers_ask_ai_turn_approvals_and_exception_insight_fix() -> TestResult {
    let (_db_guard, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let db = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let svc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderPlanId",
               "enableAi", "gitHubAppInstallationId")
           VALUES ($1, 1, 'Int12B', $2, 'enterprise', TRUE, 'inst-12b')"#,
    )
    .bind(project_id)
    .bind(format!("int12b-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
           VALUES ($1, 1, 'User12B', $2, $3)"#,
    )
    .bind(user_id)
    .bind(format!("u12b-{}@example.com", user_id.simple()))
    .bind(format!("u12b-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'orders', 'orders')"#,
    )
    .bind(svc_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug",
               "llmType", "modelName", "isDefault")
           VALUES ($1, 1, $2, 'OpenAI', 'openai-12b', 'OpenAI', 'gpt-4o', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    // 1. AskAiApprovals multi-action normalization (unified_approval/ask_ai.rs lines 205-213)
    let conv_id = Uuid::new_v4();
    let run_id = Uuid::new_v4();
    let msg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title")
           VALUES ($1, 1, $2, $3, 'Multi action chat')"#,
    )
    .bind(conv_id)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'ObservabilityChat', 'WaitingForApproval')"#,
    )
    .bind(run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "version", "projectId", "conversationId", "userId", "aiRunId",
               "role", "contentInMarkdown", "status", "toolActions"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'Assistant', 'Waiting', 'WaitingForApproval', $6)"#,
    )
    .bind(msg_id)
    .bind(project_id)
    .bind(conv_id)
    .bind(user_id)
    .bind(run_id)
    .bind(json!([
        {
            "toolCallId": "a1",
            "toolName": "set_up_monitor",
            "title": "Create monitor",
            "description": "Watch orders",
            "status": "Pending",
            "requiresApproval": true
        },
        {
            "toolCallId": "a2",
            "toolName": "delete_old_rule",
            "status": "Pending",
            "requiresApproval": true
        }
    ]))
    .execute(&pool)
    .await?;
    let approvals = AskAiApprovals::new(Arc::clone(&db));
    let root_props_a = InteractionProps::root();
    let ctx = ApprovalContext::new(
        &project_id.to_string(),
        &user_id.to_string(),
        &root_props_a,
        now,
    );
    let pending = approvals.list_pending(&ctx, 10).await?;
    assert_eq!(pending.len(), 1);
    assert!(pending[0].title.contains("2 Ask AI actions"));
    assert!(pending[0].summary.contains("Create monitor"));

    // 2. Ask AI run_turn: ActionDeps::fmt + Workflows product OFF (run_workflow_read) + StopReason::Length!
    let turn_conv = Uuid::new_v4();
    let turn_run = Uuid::new_v4();
    let user_msg = Uuid::new_v4();
    let asst_msg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title")
           VALUES ($1, 1, $2, $3, 'Turn 12B')"#,
    )
    .bind(turn_conv)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'ObservabilityChat', 'Running')"#,
    )
    .bind(turn_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "version", "projectId", "conversationId", "userId", "role", "contentInMarkdown", "status"
           ) VALUES
           ($1, 1, $3, $4, $5, 'User', 'Check workflow draft', 'Completed'),
           ($2, 1, $3, $4, $5, 'Assistant', '', 'InProgress')"#,
    )
    .bind(user_msg)
    .bind(asst_msg)
    .bind(project_id)
    .bind(turn_conv)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let action_deps = ActionDeps {
        service: Arc::clone(&db),
        pool: pool.clone(),
        billing_enabled: false,
        // Allowlist only "incidents" -> Workflows is OFF!
        products: Some(ServerProducts::new(Arc::clone(&db), "incidents", false)),
        public_origin: Some("https://app.example.com".to_string()),
        plan_limits: PlanLimits::default(),
        run_feed: OnCallRunFeedRelay::default(),
        code_tasks: None,
        enterprise_features: None,
    };
    assert!(format!("{action_deps:?}").contains("ActionDeps"));
    let turn_deps = TurnDeps {
        store: AskAiStore::new(pool.clone()),
        llm: Arc::new(StubTurnLlm {
            calls: std::sync::atomic::AtomicUsize::new(0),
        }),
        tools: Arc::new(ProjectScopedToolExecutor::new(pool.clone(), None)),
        run_limits: None,
        external_mcp: None,
        actions: Some(action_deps),
    };
    run_turn(
        turn_deps,
        TurnRequest {
            project_id,
            user_id,
            conversation_id: turn_conv,
            assistant_message_id: asst_msg,
            ai_run_id: turn_run,
            llm_provider_id: None,
            page_context: RequestedPageContext::of_body(None),
            language: None,
            timezone: None,
            offered_tools: vec!["check_workflow_draft".to_string()],
            shared_thread: None,
            may_use_mcp_servers: false,
            permission_mode: PermissionMode::AskForApproval,
            props: InteractionProps::root(),
        },
    )
    .await;
    let final_content: String = sqlx::query_scalar(
        r#"SELECT "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(asst_msg)
    .fetch_one(&pool)
    .await?;
    assert!(final_content.contains("Partial answer"));

    // 2b. Second turn stopped by TinyRunLimits (max_llm_calls = 1) -> hits turn.rs:1201-1215!
    let stop_conv = Uuid::new_v4();
    let stop_run = Uuid::new_v4();
    let stop_user_msg = Uuid::new_v4();
    let stop_asst_msg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "createdByUserId", "title")
           VALUES ($1, 1, $2, $3, 'Stop Turn 12B')"#,
    )
    .bind(stop_conv)
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status")
           VALUES ($1, 1, $2, 'ObservabilityChat', 'Running')"#,
    )
    .bind(stop_run)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIConversationMessage" (
               "_id", "version", "projectId", "conversationId", "userId", "role", "contentInMarkdown", "status"
           ) VALUES
           ($1, 1, $3, $4, $5, 'User', 'Hit limit', 'Completed'),
           ($2, 1, $3, $4, $5, 'Assistant', '', 'InProgress')"#,
    )
    .bind(stop_user_msg)
    .bind(stop_asst_msg)
    .bind(project_id)
    .bind(stop_conv)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let stop_deps = TurnDeps {
        store: AskAiStore::new(pool.clone()),
        llm: Arc::new(AlwaysToolLlm),
        tools: Arc::new(ProjectScopedToolExecutor::new(pool.clone(), None)),
        run_limits: Some(Arc::new(TinyRunLimits)),
        external_mcp: None,
        actions: None,
    };
    run_turn(
        stop_deps,
        TurnRequest {
            project_id,
            user_id,
            conversation_id: stop_conv,
            assistant_message_id: stop_asst_msg,
            ai_run_id: stop_run,
            llm_provider_id: None,
            page_context: RequestedPageContext::of_body(None),
            language: None,
            timezone: None,
            offered_tools: vec!["check_workflow_draft".to_string()],
            shared_thread: None,
            may_use_mcp_servers: false,
            permission_mode: PermissionMode::AskForApproval,
            props: InteractionProps::root(),
        },
    )
    .await;
    let stopped_content: String = sqlx::query_scalar(
        r#"SELECT "contentInMarkdown" FROM "AIConversationMessage" WHERE "_id" = $1"#,
    )
    .bind(stop_asst_msg)
    .fetch_one(&pool)
    .await?;
    assert!(!stopped_content.is_empty());

    // 3. code_fix::exception_insight_fix::suggestion when 2 connected repos do NOT resolve trace -> askable picker!
    let repo_id = Uuid::new_v4();
    let repo_id_2 = Uuid::new_v4();
    let runner_id = Uuid::new_v4();
    let exc_id = Uuid::new_v4();
    let insight_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (
               "_id", "version", "projectId", "name", "slug", "repositoryHostedAt",
               "organizationName", "repositoryName", "mainBranchName", "gitHubAppInstallationId"
           ) VALUES
           ($1, 1, $3, 'unmatched-a', 'unmatched-a', 'GitHub', 'acme', 'unmatched-a', 'main', 'inst-12b'),
           ($2, 1, $3, 'unmatched-b', 'unmatched-b', 'GitHub', 'acme', 'unmatched-b', 'main', 'inst-12b')"#,
    )
    .bind(repo_id)
    .bind(repo_id_2)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "version", "projectId", "name", "slug", "key",
               "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive"
           ) VALUES ($1, 1, $2, 'Runner12B', 'r-12b', 'enc-k', FALSE, TRUE, TRUE, TRUE, NOW())"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "exceptionType", "message",
               "stackTrace", "fingerprint", "occuranceCount", "firstSeenAt", "lastSeenAt",
               "unhandled", "isResolved", "isArchived"
           ) VALUES ($1, 1, $2, $3, 'TypeError', 'boom', 'at unknown (other/file.ts:10:1)',
                     'fp-12b', 5, $4, $4, TRUE, FALSE, FALSE)"#,
    )
    .bind(exc_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(now)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" (
               "_id", "version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "telemetryServiceId", "telemetryExceptionId",
               "occurrenceCount", "firstSeenAt", "lastSeenAt"
           ) VALUES ($1, 1, $2, 'ExceptionSpike', 'ActionRequired', 'High', 'ins-fp-12b',
                     'Spike', 'D', $3, $4, 5, $5, $5)"#,
    )
    .bind(insight_id)
    .bind(project_id)
    .bind(svc_id)
    .bind(exc_id)
    .bind(now)
    .execute(&pool)
    .await?;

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
    let auth = Arc::new(InMemoryAuthResolver::new("12b-jwt"));
    let code_state = Arc::new(CodeTaskApiState::new(
        Arc::clone(&auth) as Arc<dyn AuthResolver>,
        Arc::clone(&db),
        pool.clone(),
        ai_store.clone(),
        ai_store,
        usage,
        billing,
    ));
    let root_props = InteractionProps::root();
    let sug =
        suggest_exception_insight_fix(&code_state, &root_props, project_id, insight_id).await?;
    assert_eq!(sug.repositories.len(), 2);

    // Also hit askable.is_empty() branch: label-scoped ProjectMember sees insight & exception
    // but zero CodeRepository rows!
    let other_lbl = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Lbl12B', 'lbl-12b', '#224466')"#,
    )
    .bind(other_lbl)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mut no_repo_props = InteractionProps {
        tenant_id: Some(project_id.to_string()),
        user_id: Some(user_id.to_string()),
        ..InteractionProps::default()
    };
    no_repo_props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                permission: "ProjectMember".to_string(),
                label_ids: vec![other_lbl.to_string()],
                is_block_permission: false,
                scope: None,
                team_id: None,
                team_name: None,
            }],
            is_sso_sign_in_awaited: false,
        },
    );
    let sug_empty =
        suggest_exception_insight_fix(&code_state, &no_repo_props, project_id, insight_id).await?;
    assert!(sug_empty.repositories.is_empty());

    Ok(())
}
