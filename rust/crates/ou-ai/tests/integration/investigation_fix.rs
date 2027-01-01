//! The fix pull request of an incident's investigation, from its AI card, and a trace's
//! performance fix (#14464), over live PostgreSQL: what the page offers
//! (`/api/ai-investigation/code-fix-suggestion`, `performance-fix-suggestion`), the click that
//! queues it (`create-fix-task`, `create-performance-fix-task`) - checked by the run written, its
//! repository, its task number and the evidence it carries - what the Runner that takes it is
//! told (`/api/ai-agent-data/get-instrumentation-task-details`), and the refusals: a stale click,
//! an investigation that did not recommend a change, a trace with nothing worth fixing, a second
//! fix while one is on its way or after one did its work, a pick the person may not use, a
//! private incident's fix for an older Runner, and a feature change in a change freeze (the
//! policy gateway).

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::fix_from_incident::{
    auto_enqueue_from_recommended_investigation, FixSubject,
    NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE, PICK_A_REPOSITORY_FOR_AN_INCIDENT_FIX_MESSAGE,
};
use ou_ai::code_fix::fix_performance::{
    PERFORMANCE_FIX_ALREADY_DONE_MESSAGE, TRACE_NOT_WORTH_FIXING_MESSAGE,
};
use ou_ai::code_fix::instrumentation_fix::enqueue_for_inconclusive_investigation;
use ou_ai::code_fix::lessons::model::{LessonCandidate, LessonCategory, LessonSource};
use ou_ai::code_fix::lessons::store::LessonStore;
use ou_ai::code_fix::start_gate::{
    NO_REPOSITORY_YOU_MAY_USE_MESSAGE, PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE,
    PICKED_REPOSITORY_NOT_FOUND_MESSAGE,
};
use ou_ai::code_fix::suggested_fixes::SuggestedFixes;
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::code_task::{CodeTaskApiState, RepositoryReaders};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::investigation_card::SubjectKind;
use ou_ai::investigation_fix::OPEN_CODE_FIX_PULL_REQUEST_ACTION;
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::unified_approval::private_record_refusal;
use ou_ai::usage::AiUsage;
use ou_ai::{
    build_app_pipelines_router, AiState, LLMCompletionRequest, LLMCompletionResponse,
    LLMProviderConfig, LlmCompletionBackend, LlmError, LlmType,
};
use ou_base_api::{
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
    HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
};
use ou_cache::LocalCacheBackend;
use ou_code_host::github::app::GitHubApp;
use ou_db_pg::server_products::{ServerProducts, ServerProductsSource};
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt;
use uuid::Uuid;

use super::held_level::{free, hold};
use super::profile_fix::serve_github;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

const PROJ: &str = "f1a00000-0000-4000-8000-000000000001";
const OWNER: &str = "f1a00000-0000-4000-8000-0000000000a1";
const VIEWER: &str = "f1a00000-0000-4000-8000-0000000000a2";
const REPO_CHECKOUT: &str = "f1a00000-0000-4000-8000-0000000000b1";
const REPO_BILLING: &str = "f1a00000-0000-4000-8000-0000000000b2";
const RUNNER: &str = "f1a00000-0000-4000-8000-0000000000e1";
const MONITOR: &str = "f1a00000-0000-4000-8000-0000000000d3";
const INCIDENT: &str = "f1a00000-0000-4000-8000-0000000000f1";
const INVESTIGATION: &str = "f1a00000-0000-4000-8000-0000000000c1";
const SERVICE: &str = "f1a00000-0000-4000-8000-0000000000e2";
/// A trace whose six queries, one per item, are most of the request.
const SLOW_TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
/// A trace with nothing worth fixing.
const FAST_TRACE: &str = "00f067aa0ba902b700f067aa0ba902b7";
const SECRET: &str = "investigation-fix-live-secret";
const ENCRYPTION_SECRET: &str = "investigation-fix-live-encryption";
const RUNNER_KEY: &str = "investigation-fix-runner-key-0123456789";
/// The token of the owner's MCP client, which they connected for reading only.
const READING_CLIENT: &str = "investigation-fix-reading-client";
/// What a merged fix taught in the checkout repository.
const LESSON: &str = "Release the connection in a finally block";
/// What the team wrote about a service that the incident's monitor watches.
const TEAM_NOTE: &str = "Refunds go through the ledger queue.";
const REPORT: &str = "## OneUptime AI root cause\n\nThe checkout pool leaks a connection on every failed payment [C1].";

/// The traces a person reads: the slow one and the fast one, to everyone.
#[derive(Debug, Default)]
struct Traces;

impl Traces {
    fn span(id: &str, parent: &str, name: &str, from_ms: u64, to_ms: u64) -> TraceSpan {
        let at = |ms: u64| (1_700_000_000_000 + ms) as f64 * 1_000_000.0;
        TraceSpan {
            span_id: id.to_string(),
            parent_span_id: parent.to_string(),
            name: name.to_string(),
            start_time_unix_nano: at(from_ms),
            end_time_unix_nano: at(to_ms),
            duration_unix_nano: (to_ms - from_ms) as f64 * 1_000_000.0,
            primary_entity_id: Uuid::parse_str(SERVICE).ok(),
            ..TraceSpan::default()
        }
    }
}

#[async_trait::async_trait]
impl TelemetryReads for Traces {
    async fn trace_spans(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        let mut spans = Vec::new();
        match trace_id {
            SLOW_TRACE => {
                spans.push(Self::span("root", "", "GET /orders", 0, 1000));
                for item in 0..6u64 {
                    let from = 50 + item * 150;
                    let mut query = Self::span(
                        &format!("q{item}"),
                        "root",
                        &format!("SELECT user {item}"),
                        from,
                        from + 120,
                    );
                    query.attributes = HashMap::from([
                        (
                            "db.statement".to_string(),
                            format!("SELECT * FROM users WHERE id = {item}"),
                        ),
                        (
                            "code.filepath".to_string(),
                            "src/orders/list.ts".to_string(),
                        ),
                        ("code.lineno".to_string(), "42".to_string()),
                    ]);
                    spans.push(query);
                }
            }
            FAST_TRACE => {
                spans.push(Self::span("root", "", "GET /health", 0, 20));
                spans.push(Self::span("db", "root", "SELECT 1", 2, 4));
            }
            _ => {}
        }
        Ok(spans)
    }

    async fn log_lines(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _search: &LogSearch,
    ) -> Result<Vec<LogLine>, DbError> {
        Ok(Vec::new())
    }
}

/// A model that is never asked: nothing here calls one.
#[derive(Debug)]
struct NoModel;

#[async_trait::async_trait]
impl LlmCompletionBackend for NoModel {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::Unanswered("no model in this test".to_string()))
    }
}

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    auth: Arc<InMemoryAuthResolver>,
    app: Router,
    owner: String,
    viewer: String,
}

async fn seed(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada-fix@example.com', 'ada-fix', 1, now(), now()),
                  ('{VIEWER}', 'Vic Viewer', 'vic-fix@example.com', 'vic-fix', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Fix Co', 'fix-co', '4242', true, 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Own model', 'own-model-fix', 'OpenAI', 'gpt-4o-mini', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-fix', '{runner_key}', false, false, true, true, now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "setupCommand", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_CHECKOUT}', '{PROJ}', 'checkout', 'checkout-fix', 'acme', 'checkout', 'GitHub', '4242', 'main', 'npm ci', '{RUNNER}', 1, now(), now()),
                  ('{REPO_BILLING}', '{PROJ}', 'billing', 'billing-fix', 'acme', 'billing', 'GitHub', '4242', 'main', NULL, '{RUNNER}', 1, now(), now());
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ('f1a00000-0000-4000-8000-0000000000d4', 1, '{PROJ}', 'Operational', 'operational-fix', '#22c55e', 1);
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           VALUES ('{MONITOR}', 1, '{PROJ}', 'Checkout', 'checkout-monitor-fix', 'Manual', 'f1a00000-0000-4000-8000-0000000000d4');
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('f1a00000-0000-4000-8000-0000000000d1', 1, '{PROJ}', 'Created', 'created-fix', '#ef4444', 1, true, false);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('f1a00000-0000-4000-8000-0000000000d2', 1, '{PROJ}', 'Minor', 'minor-fix', '#f59e0b', 2);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ('{INCIDENT}', 1, '{PROJ}', 'Checkout is down', 'checkout-down-fix', 'f1a00000-0000-4000-8000-0000000000d1', 'f1a00000-0000-4000-8000-0000000000d2', 7);
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INCIDENT}', '{MONITOR}');
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{SERVICE}', 1, '{PROJ}', 'checkout', 'checkout-service-fix');"#
    )))
    .execute(pool)
    .await?;
    investigate(
        pool,
        INVESTIGATION,
        "Recommended",
        REPORT,
        Utc::now() - Duration::minutes(5),
    )
    .await?;
    Ok(())
}

/// An investigation of the incident that completed with `recommendation`, its report posted
/// and kept with it.
async fn investigate(
    pool: &PgPool,
    run: &str,
    recommendation: &str,
    report: &str,
    at: chrono::DateTime<Utc>,
) -> TestResult {
    let snapshot = json!({
        "sourceInvestigationRunId": run,
        "sourceInvestigationAnalysisMarkdown": report,
    });
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixRecommendation", "triggeredByIncidentId", "taskContext", "completedAt", "createdAt", "updatedAt")
           VALUES ($1::uuid, 1, $2::uuid, 'Investigation', 'Completed', $3, $4::uuid, $5, $6, $6, $6)"#,
    )
    .bind(run)
    .bind(PROJ)
    .bind(recommendation)
    .bind(INCIDENT)
    .bind((recommendation == "Recommended").then_some(snapshot))
    .bind(at)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" ("_id", "version", "projectId", "incidentId", "feedInfoInMarkdown", "incidentFeedEventType", "displayColor", "postedAt", "aiRunId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3, 'RootCause', '#3b82f6', $4, $5::uuid, $4, $4)"#,
    )
    .bind(PROJ)
    .bind(INCIDENT)
    .bind(report)
    .bind(at)
    .bind(run)
    .execute(pool)
    .await?;
    Ok(())
}

/// The lessons kept of the checkout repository.
async fn learned() -> LessonStore {
    let lessons = LessonStore::new(Arc::new(LocalCacheBackend::new(16)));
    let lesson = LessonCandidate {
        source: LessonSource::HumanMergedEdit,
        category: LessonCategory::CodingConvention,
        summary: LESSON.to_string(),
        guidance: "Reviewers moved every release into a finally block.".to_string(),
        file_patterns: Vec::new(),
        pull_request_number: Some(12),
        pull_request_url: None,
        confidence: Some(0.8),
        human_confirmed: true,
    };
    lessons
        .record(PROJ, REPO_CHECKOUT, &[lesson], Utc::now())
        .await;
    lessons
}

async fn harness() -> Result<Option<Harness>, Failure> {
    harness_reading(None).await
}

/// The server, its repositories' files read on `github`.
async fn harness_reading(github: Option<GitHubApp>) -> Result<Option<Harness>, Failure> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    // The server's hooks of AIRun: a fix's first turn is numbered, and one at a time.
    let mut hooks = PgHookRegistry::new();
    ou_ai::hooks::register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (user, permission) in [(OWNER, "ProjectOwner"), (VIEWER, "Viewer")] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            user,
            PROJ,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow(permission)],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    }
    auth.add_mcp_token(
        READING_CLIENT,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client".to_string(),
            client_name: "An MCP client".to_string(),
            user_id: OWNER.to_string(),
            project_id: PROJ.to_string(),
            can_write: false,
        },
    );
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, viewer) = (token(OWNER)?, token(VIEWER)?);
    let code = Arc::new(
        CodeTaskApiState::new(
            auth.clone(),
            Arc::clone(&service),
            pool.clone(),
            store.clone(),
            store.clone(),
            usage,
            billing.clone(),
        )
        .with_telemetry(Arc::new(Traces)),
    );
    let mut readiness = CodeFixReadiness::new(
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        false,
    );
    if let Some(github) = github {
        readiness = readiness.with_readers(
            RepositoryReaders::new(Arc::clone(&service)).with_github_app(Arc::new(github)),
        );
    }
    let readiness = Arc::new(readiness);
    let pipelines = Arc::new(
        PgAiPipelinesStore::with_service(pool.clone(), Arc::clone(&service))
            .with_encryption_keys(ENCRYPTION_SECRET, None),
    );
    let provider = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("test-key".to_string()),
        base_url: None,
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: true,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let app = build_app_pipelines_router(Arc::new(
        AiState::over_store(provider, Arc::new(NoModel), pipelines)
            .with_auth_resolver(auth.clone())
            .with_dashboard_url("https://oneuptime.example.com/dashboard")
            .with_server_products(ServerProducts::new(Arc::clone(&service), "", false))
            .with_suggested_fixes(SuggestedFixes::new(code, readiness))
            .with_lesson_store(learned().await),
    ));
    Ok(Some(Harness {
        _db: db,
        pool,
        service,
        auth,
        app,
        owner,
        viewer,
    }))
}

async fn send(router: &Router, request: Request<Body>) -> Result<(StatusCode, Value), Failure> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, json))
}

impl Harness {
    /// A card route, as `token`'s person calls it in the project.
    async fn post(
        &self,
        path: &str,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(body.to_string()))?;
        send(&self.app, request).await
    }

    /// The same, as the owner's MCP client calls it.
    async fn post_as_reading_client(
        &self,
        path: &str,
        body: &Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json")
            .header(HEADER_MCP_DELEGATION, READING_CLIENT)
            .body(Body::from(body.to_string()))?;
        send(&self.app, request).await
    }

    /// Somebody of the project whom each of these teams gives a permission: their token.
    async fn member(&self, held: &[(&str, Uuid)]) -> Result<String, Failure> {
        let user = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1::uuid, 1, 'Someone', $1 || '@example.com', $1)"#,
        )
        .bind(&user)
        .execute(&self.pool)
        .await?;
        for (_, team) in held {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                       "hasAcceptedInvitation")
                   VALUES (gen_random_uuid(), 1, $1::uuid, $2, $3::uuid, TRUE)"#,
            )
            .bind(PROJ)
            .bind(team)
            .bind(&user)
            .execute(&self.pool)
            .await?;
        }
        self.auth.set_user_global_permissions(
            &user,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        let permissions = held.iter().map(|(permission, team)| {
            UserPermission::allow(*permission).with_team(team.to_string(), None::<&str>)
        });
        self.auth.set_user_tenant_permissions(
            &user,
            PROJ,
            UserTenantAccessPermission {
                permissions: permissions.collect(),
                is_sso_sign_in_awaited: false,
            },
            held.iter().map(|(_, team)| team.to_string()).collect(),
        );
        Ok(self.auth.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?)
    }

    async fn suggestion(&self, token: &str) -> Result<Value, Failure> {
        let (status, body) = self
            .post(
                "/api/ai-investigation/code-fix-suggestion",
                token,
                json!({ "subjectType": "incident", "subjectId": INCIDENT }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    async fn open_fix(&self, token: &str, more: Value) -> Result<(StatusCode, Value), Failure> {
        let mut body = json!({
            "subjectType": "incident", "subjectId": INCIDENT, "aiRunId": INVESTIGATION,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        self.post("/api/ai-investigation/create-fix-task", token, body)
            .await
    }

    async fn trace_suggestion(&self, trace_id: &str) -> Result<Value, Failure> {
        let (status, body) = self
            .post(
                "/api/ai-investigation/performance-fix-suggestion",
                &self.owner,
                json!({ "traceId": trace_id }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    async fn fix_trace(&self, trace_id: &str) -> Result<(StatusCode, Value), Failure> {
        self.post(
            "/api/ai-investigation/create-performance-fix-task",
            &self.owner,
            json!({ "traceId": trace_id }),
        )
        .await
    }

    /// What the Runner is told of the run `run_id`, saying it can do `capabilities`.
    async fn details(
        &self,
        run_id: &str,
        capabilities: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let more = json!({ "taskId": run_id, "codeFixCapabilities": capabilities });
        self.as_runner("get-instrumentation-task-details", more)
            .await
    }

    /// A route of the Runners, as the project's own asks it.
    async fn as_runner(&self, route: &str, more: Value) -> Result<(StatusCode, Value), Failure> {
        let mut body = json!({ "aiAgentId": RUNNER, "aiAgentKey": RUNNER_KEY });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/ai-agent-data/{route}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        send(&self.app, request).await
    }

    /// Has the Runner work on the run `run_id`, and answers what it is told of it.
    async fn details_of_claimed(&self, run_id: &str) -> Result<Value, Failure> {
        sqlx::query(
            r#"UPDATE "AIRun" SET "status" = 'Running', "aiAgentId" = $2::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(run_id)
        .bind(RUNNER)
        .execute(&self.pool)
        .await?;
        let (status, details) = self
            .details(run_id, json!(["keepsPrivateRecordsOutOfPullRequests"]))
            .await?;
        assert_eq!(status, StatusCode::OK, "{details}");
        Ok(details)
    }

    /// The fix runs of the incident: their status, who asked, the repository, the context
    /// and the task number.
    async fn fixes(&self) -> Result<Vec<sqlx::postgres::PgRow>, Failure> {
        Ok(sqlx::query(
            r#"SELECT "_id", "status", "userId", "codeRepositoryId", "taskContext", "taskNumber"
                 FROM "AIRun"
                WHERE "triggeredByIncidentId" = $1::uuid AND "runType" = 'CodeFix'
                ORDER BY "createdAt""#,
        )
        .bind(INCIDENT)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_investigation_that_blames_the_code_offers_its_fix_and_a_click_queues_it() -> TestResult
{
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // Offered: the investigation recommends it, and the person may use the repositories.
    // OneUptime AI did not open it on its own: fixing new incidents is off.
    let offered = h.suggestion(&h.owner).await?;
    assert_eq!(
        offered,
        json!({
            "offer": "Act", "fixOutcome": null, "blocker": null, "aiRunId": null,
            "isAutomatic": false, "automaticBlocker": "FixOff", "repositories": [],
        })
    );

    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    let fixes = h.fixes().await?;
    assert_eq!(fixes.len(), 1);
    let fix = &fixes[0];
    assert_eq!(fix.try_get::<Uuid, _>("_id")?.to_string(), run_id);
    assert_eq!(fix.try_get::<String, _>("status")?, "Queued");
    assert_eq!(
        fix.try_get::<Option<Uuid>, _>("userId")?
            .map(|id| id.to_string()),
        Some(OWNER.to_string())
    );
    // In the repository named like the incident's monitor, held to it when it starts.
    assert_eq!(
        fix.try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    assert_eq!(
        fix.try_get::<Option<Value>, _>("taskContext")?,
        Some(json!({
            "sourceInvestigationRunId": INVESTIGATION,
            "sourceInvestigationAnalysisMarkdown": REPORT,
            "pickedCodeRepositoryId": REPO_CHECKOUT,
        }))
    );
    assert!(fix.try_get::<Option<i32>, _>("taskNumber")?.is_some());

    // On its way: the step links to it, and a second click is refused.
    let working = h.suggestion(&h.owner).await?;
    assert_eq!(
        (
            &working["offer"],
            &working["aiRunId"],
            &working["isAutomatic"]
        ),
        (&json!("InProgress"), &json!(run_id), &json!(false))
    );
    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("A fix pull request task is already queued or running for this incident. Track its progress in Code.")
    );

    // Done: it opened its pull request.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1::uuid"#)
        .bind(&run_id)
        .execute(&h.pool)
        .await?;
    let done = h.suggestion(&h.owner).await?;
    assert_eq!(
        (&done["offer"], &done["fixOutcome"], &done["aiRunId"]),
        (&json!("Done"), &json!("Fixed"), &json!(run_id))
    );
    Ok(())
}

/// While people hold a kind of fix at Level 0 under AI Insights > Autonomy, an investigation
/// opens no pull request of it on its own, and the incident's card says so. A person's own click
/// opens it as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kind_held_at_level_0_waits_for_a_person_after_an_investigation() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = TRUE"#)
        .execute(&h.pool)
        .await?;
    let project = Uuid::parse_str(PROJ)?;
    let investigation = Uuid::parse_str(INVESTIGATION)?;
    let incident = FixSubject {
        kind: SubjectKind::Incident,
        id: Uuid::parse_str(INCIDENT)?,
    };
    // One in the repository named like the incident's monitor, the other everywhere.
    hold(&h.pool, PROJ, Some(REPO_CHECKOUT), "FixFromIncident", 0).await?;
    hold(&h.pool, PROJ, None, "ImproveInstrumentation", 0).await?;
    for is_held in [true, false] {
        auto_enqueue_from_recommended_investigation(
            &h.service,
            &h.pool,
            project,
            investigation,
            REPORT,
            incident,
        )
        .await;
        enqueue_for_inconclusive_investigation(&h.service, &h.pool, project, incident).await;
        let fixes = h.fixes().await?;
        if !is_held {
            assert_eq!(fixes.len(), 2);
            continue;
        }
        assert!(fixes.is_empty());
        let offered = h.suggestion(&h.owner).await?;
        assert_eq!(
            (&offered["offer"], &offered["automaticBlocker"]),
            (&json!("Act"), &json!("HeldAtManual")),
            "{offered}"
        );
        let (status, body) = h.open_fix(&h.owner, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(h.fixes().await?.len(), 1);

        // Without that one, and the kinds raised, both open on their own.
        sqlx::query(r#"DELETE FROM "AIRun" WHERE "runType" = 'CodeFix'"#)
            .execute(&h.pool)
            .await?;
        hold(&h.pool, PROJ, Some(REPO_CHECKOUT), "FixFromIncident", 1).await?;
        free(&h.pool, PROJ, None, "ImproveInstrumentation").await?;
    }
    Ok(())
}

/// The pull requests that an AI rule opens after an investigation name the rule, whose notes
/// their agent reads. A rule that only investigates the incident opens none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pull_request_names_the_ai_rules_that_opened_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "Project" SET "enableAutomaticIncidentRemediation" = TRUE"#)
        .execute(&h.pool)
        .await?;
    let project = Uuid::parse_str(PROJ)?;
    let incident = FixSubject {
        kind: SubjectKind::Incident,
        id: Uuid::parse_str(INCIDENT)?,
    };
    let mut rules = Vec::new();
    for (name, fixes) in [("Investigates", false), ("Fixes", true)] {
        let rule: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "triggerEntityType",
                   investigates, fixes, "openCodeFixPullRequests", "openTelemetryPullRequests")
               VALUES (1, $1, $2, 'Incident', NOT $3, $3, TRUE, TRUE) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(fixes)
        .fetch_one(&h.pool)
        .await?;
        rules.push(rule);
    }

    auto_enqueue_from_recommended_investigation(
        &h.service,
        &h.pool,
        project,
        Uuid::parse_str(INVESTIGATION)?,
        REPORT,
        incident,
    )
    .await;
    enqueue_for_inconclusive_investigation(&h.service, &h.pool, project, incident).await;
    let fixes = h.fixes().await?;
    assert_eq!(fixes.len(), 2);
    for fix in &fixes {
        let context: Value = fix.try_get("taskContext")?;
        assert_eq!(context["aiRuleIds"], json!(rules[1..]), "{context}");
    }
    Ok(())
}

/// A fix that was queued before anybody knew its repository is not made where people hold its
/// kind at Level 0, and its Runner is told why - unless a person asked for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_held_in_the_repository_it_turns_out_to_be_made_in() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (_, of_incident) = h.open_fix(&h.owner, json!({})).await?;
    let (_, of_trace) = h.fix_trace(SLOW_TRACE).await?;
    for (kind, name, asked) in [
        ("FixFromIncident", "Incident Root Cause Fixes", of_incident),
        ("FixPerformance", "Performance Fixes", of_trace),
    ] {
        let run = asked["aiRunId"].as_str().ok_or("aiRunId")?;
        hold(&h.pool, PROJ, Some(REPO_CHECKOUT), kind, 0).await?;
        let told = h.details_of_claimed(run).await?;
        assert_eq!(only_repository(&told)?["id"], json!(REPO_CHECKOUT));

        sqlx::query(
            r#"UPDATE "AIRun" SET "userId" = NULL, "codeRepositoryId" = NULL WHERE "_id" = $1::uuid"#,
        )
        .bind(run)
        .execute(&h.pool)
        .await?;
        let told = h.details_of_claimed(run).await?;
        assert_eq!(told["repositories"], json!([]), "{told}");
        assert_eq!(
            told["resolutionError"],
            json!(format!("\"{name}\" is held at \"Level 0: Manual\" under AI Insights > Autonomy, so OneUptime AI opens no pull request for it on its own."))
        );

        free(&h.pool, PROJ, Some(REPO_CHECKOUT), kind).await?;
        let told = h.details_of_claimed(run).await?;
        assert_eq!(only_repository(&told)?["id"], json!(REPO_CHECKOUT));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runner_is_told_the_analysis_the_fix_was_made_from() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    sqlx::query(
        r#"UPDATE "AIRun" SET "status" = 'Running', "aiAgentId" = $2::uuid WHERE "_id" = $1::uuid"#,
    )
    .bind(&run_id)
    .bind(RUNNER)
    .execute(&h.pool)
    .await?;
    // A later investigation posts another report: the fix is still made from the one it was
    // asked from.
    investigate(
        &h.pool,
        "f1a00000-0000-4000-8000-0000000000c2",
        "NotRecommended",
        "## Something else entirely",
        Utc::now(),
    )
    .await?;
    let (status, details) = h.details(&run_id, json!([])).await?;
    assert_eq!(status, StatusCode::OK, "{details}");
    assert_eq!(details["subjectType"], json!("incident"));
    assert_eq!(details["subjectTitle"], json!("Checkout is down"));
    assert_eq!(details["analysisMarkdown"], json!(REPORT));
    assert_eq!(details["serviceName"], json!("Checkout"));
    assert_eq!(details["subjectIsPrivate"], json!(false));
    let repositories = details["repositories"].as_array().ok_or("repositories")?;
    assert_eq!(repositories.len(), 1);
    assert_eq!(repositories[0]["id"], json!(REPO_CHECKOUT));
    assert_eq!(repositories[0]["setupCommand"], json!("npm ci"));
    assert_eq!(repositories[0]["resolutionMethod"], json!("name-match"));

    // A private incident's fix is not handed to a Runner that would write it into the pull
    // request; one that keeps it out is told it is private.
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(INCIDENT)
        .execute(&h.pool)
        .await?;
    let (status, refused) = h
        .details(&run_id, json!(["serverOpensPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("This incident is private, and this Runner would write its title"),
        "{refused}"
    );
    let (status, private) = h
        .details(&run_id, json!(["keepsPrivateRecordsOutOfPullRequests"]))
        .await?;
    assert_eq!(status, StatusCode::OK, "{private}");
    assert_eq!(private["subjectIsPrivate"], json!(true));
    Ok(())
}

/// The one repository `answer` names.
fn only_repository(answer: &Value) -> Result<&Value, Failure> {
    match answer["repositories"].as_array().map(Vec::as_slice) {
        Some([only]) => Ok(only),
        _ => Err(format!("not one repository: {answer}").into()),
    }
}

/// The fix of an exception starts in the folder its stack trace's files are in, and its Runner
/// is told where the exception is in OneUptime and what started the fix.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runner_of_an_exceptions_fix_is_told_its_folder_its_page_and_what_started_it(
) -> TestResult {
    const EXCEPTION: &str = "f1a00000-0000-4000-8000-0000000000f5";
    const FIX: &str = "f1a00000-0000-4000-8000-0000000000c5";
    const FINDING: &str = "f1a00000-0000-4000-8000-0000000000c6";
    let h = ou_testkit::or_skip!(harness_reading(Some(serve_github().await?)).await?);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Service" SET "name" = 'Payments API', "description" = 'Takes payments' WHERE "_id" = '{SERVICE}';
           INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "message", "exceptionType", "stackTrace", "fingerprint", "isResolved")
           VALUES ('{EXCEPTION}', 1, '{PROJ}', '{SERVICE}', 'Cannot read properties of undefined', 'TypeError',
                   E'TypeError: Cannot read properties of undefined\n    at pay (/app/src/pay.js:4:16)', 'pay', false);
           INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
           VALUES ('{FINDING}', 1, '{PROJ}', 'NewException', 'ActionRequired', 'High', 'new-exception:pay', 'New exception in Payments API', 'It started today', now(), now());
           INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "codeFixTaskType", "status", "userId", "aiAgentId", "codeRepositoryId", "triggeredByTelemetryExceptionId", "startedAt", "lastHeartbeatAt")
           VALUES ('{FIX}', 1, '{PROJ}', 'CodeFix', 'FixException', 'Running', '{OWNER}', '{RUNNER}', '{REPO_BILLING}', '{EXCEPTION}', now(), now());"#
    )))
    .execute(&h.pool)
    .await?;
    let ask = json!({ "taskId": FIX });

    // Started in its repository, and one no repository was decided for: the same answer.
    for own in ["", r#""codeRepositoryId" = NULL"#] {
        if !own.is_empty() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "AIRun" SET {own} WHERE "_id" = '{FIX}'"#
            )))
            .execute(&h.pool)
            .await?;
        }
        let (status, answer) = h.as_runner("get-code-repositories", ask.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let repository = only_repository(&answer)?;
        assert_eq!(repository["id"], json!(REPO_BILLING));
        for (field, value) in [
            ("servicePathInRepository", "services/billing"),
            ("resolutionMethod", "stack-trace"),
            ("resolutionEvidence", "Matched src/pay.js in acme/billing"),
            ("gitHubAppInstallationId", "4242"),
        ] {
            assert_eq!(repository[field], json!(value), "{field}: {repository}");
        }
    }

    // A person started it from the exception's page.
    let (status, details) = h.as_runner("get-exception-details", ask.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{details}");
    assert_eq!(
        details["exception"]["url"],
        json!(format!(
            "https://oneuptime.example.com/dashboard/{PROJ}/exceptions/{EXCEPTION}"
        ))
    );
    assert_eq!(
        details["service"],
        json!({ "id": SERVICE, "name": "Payments API", "description": "Takes payments" })
    );
    assert_eq!(details["startedBy"], Value::Null);

    // The fix of a finding: a person's, then one OneUptime started itself.
    for (user, is_started_by_oneuptime) in [(Some(OWNER), false), (None, true)] {
        sqlx::query(
            r#"UPDATE "AIRun" SET "triggeredByAiInsightId" = $2::uuid, "userId" = $3::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(FIX)
        .bind(FINDING)
        .bind(user)
        .execute(&h.pool)
        .await?;
        let (_, details) = h.as_runner("get-exception-details", ask.clone()).await?;
        assert_eq!(
            details["startedBy"],
            json!({
                "finding": "New exception in Payments API",
                "findingUrl": format!(
                    "https://oneuptime.example.com/dashboard/{PROJ}/exceptions/ai/insights/{FINDING}"
                ),
                "isStartedByOneUptime": is_started_by_oneuptime,
            })
        );
    }

    // Files no repository has, of a service no repository is named like: none is guessed at, but
    // a fix keeps the repository it was started in.
    sqlx::query(r#"UPDATE "TelemetryException" SET "stackTrace" = 'at refund (/app/src/refund.js:9:1)' WHERE "_id" = $1::uuid"#)
        .bind(EXCEPTION)
        .execute(&h.pool)
        .await?;
    let (status, answer) = h.as_runner("get-code-repositories", ask.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["repositories"], json!([]));
    assert!(
        answer["resolutionError"].as_str().is_some_and(
            |error| error.starts_with("Could not resolve a repository for this exception:")
        ),
        "{answer}"
    );
    sqlx::query(r#"UPDATE "AIRun" SET "codeRepositoryId" = $2::uuid WHERE "_id" = $1::uuid"#)
        .bind(FIX)
        .bind(REPO_BILLING)
        .execute(&h.pool)
        .await?;
    let (_, answer) = h.as_runner("get-code-repositories", ask).await?;
    let repository = only_repository(&answer)?;
    assert_eq!(repository["id"], json!(REPO_BILLING));
    assert_eq!(repository["servicePathInRepository"], Value::Null);
    assert_eq!(
        repository["resolutionEvidence"],
        json!("The repository this task was started in")
    );
    Ok(())
}

/// The fix of an incident and of an alert starts in the folder of the files its analysis names.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runner_of_an_incidents_or_alerts_fix_is_told_the_folder_of_its_code() -> TestResult {
    const ALERT: &str = "f1a00000-0000-4000-8000-0000000000f6";
    const NEWEST: &str = "f1a00000-0000-4000-8000-0000000000c7";
    let h = ou_testkit::or_skip!(harness_reading(Some(serve_github().await?)).await?);
    investigate(
        &h.pool,
        NEWEST,
        "Recommended",
        "## Root cause\n\nThe pool is never released in `/app/src/pool.ts:41:7`.",
        Utc::now(),
    )
    .await?;
    let (status, body) = h.open_fix(&h.owner, json!({ "aiRunId": NEWEST })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "AIRun" SET "status" = 'Running', "aiAgentId" = '{RUNNER}' WHERE "_id" = '{run_id}';
           INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('f1a00000-0000-4000-8000-0000000000d6', 1, '{PROJ}', 'Created', '#ef4444', 1, true, false);
           INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('f1a00000-0000-4000-8000-0000000000d7', 1, '{PROJ}', 'Low', 'alert-low-fix', '#f59e0b', 1);
           INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId", "monitorId", "alertNumber")
           VALUES ('{ALERT}', 1, '{PROJ}', 'Checkout is slow', 'f1a00000-0000-4000-8000-0000000000d6', 'f1a00000-0000-4000-8000-0000000000d7', '{MONITOR}', 3);"#
    )))
    .execute(&h.pool)
    .await?;
    for subject in ["incident", "alert"] {
        if subject == "alert" {
            sqlx::query(
                r#"UPDATE "AIRun" SET "triggeredByIncidentId" = NULL, "triggeredByAlertId" = $2::uuid WHERE "_id" = $1::uuid"#,
            )
            .bind(&run_id)
            .bind(ALERT)
            .execute(&h.pool)
            .await?;
        }
        let (status, details) = h.details(&run_id, json!([])).await?;
        assert_eq!(status, StatusCode::OK, "{details}");
        assert_eq!(details["subjectType"], json!(subject));
        let repository = only_repository(&details)?;
        assert_eq!(repository["id"], json!(REPO_CHECKOUT));
        assert_eq!(
            repository["servicePathInRepository"],
            json!("services/payments"),
            "{subject}: {repository}"
        );
        assert_eq!(
            repository["resolutionEvidence"],
            json!("Matched src/pool.ts in acme/checkout")
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_refused_unless_the_latest_investigation_recommends_it() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // A click from a page that showed another investigation.
    let (status, body) = h
        .open_fix(
            &h.owner,
            json!({ "aiRunId": "f1a00000-0000-4000-8000-0000000000c9" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("A newer AI investigation is now available for this incident. Refresh the page before creating a fix task.")
    );
    // A newer investigation that did not blame the code: nothing offered, nothing queued.
    let newer = "f1a00000-0000-4000-8000-0000000000c3";
    investigate(
        &h.pool,
        newer,
        "NotRecommended",
        "## Not the code",
        Utc::now(),
    )
    .await?;
    assert_eq!(h.suggestion(&h.owner).await?["offer"], json!("None"));
    let (status, body) = h.open_fix(&h.owner, json!({ "aiRunId": newer })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("The latest AI investigation for this incident did not recommend a code fix, so a fix pull request task cannot be created from it.")
    );
    // Still deciding.
    sqlx::query(r#"UPDATE "AIRun" SET "codeFixRecommendation" = 'Pending' WHERE "_id" = $1::uuid"#)
        .bind(newer)
        .execute(&h.pool)
        .await?;
    let (_, body) = h.open_fix(&h.owner, json!({ "aiRunId": newer })).await?;
    assert_eq!(
        body["message"],
        json!("The latest AI investigation for this incident is still deciding whether a code fix is appropriate. Wait for that recommendation to finish before creating a fix task.")
    );
    // Recommended, but its posted report is not the one it kept.
    sqlx::query(
        r#"UPDATE "AIRun" SET "codeFixRecommendation" = 'Recommended', "taskContext" = $2 WHERE "_id" = $1::uuid"#,
    )
    .bind(newer)
    .bind(json!({
        "sourceInvestigationRunId": newer,
        "sourceInvestigationAnalysisMarkdown": "## Another analysis",
    }))
    .execute(&h.pool)
    .await?;
    let (_, body) = h.open_fix(&h.owner, json!({ "aiRunId": newer })).await?;
    assert_eq!(
        body["message"],
        json!("The posted investigation analysis for this incident does not match its durable recommendation snapshot. Run a new investigation before creating a fix task.")
    );
    assert!(h.fixes().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_made_only_in_a_repository_the_person_may_use() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // A viewer may read the incident, and may ask OneUptime AI in none of the repositories:
    // nothing is offered, and a click is refused.
    assert_eq!(h.suggestion(&h.viewer).await?["offer"], json!("None"));
    let (status, body) = h.open_fix(&h.viewer, json!({})).await?;
    assert_ne!(status, StatusCode::OK, "{body}");
    let (status, body) = h
        .open_fix(&h.viewer, json!({ "repositoryId": REPO_CHECKOUT }))
        .await?;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(
        body["message"],
        json!(PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE)
    );
    // A pick that is no repository of the project.
    let (status, body) = h
        .open_fix(
            &h.owner,
            json!({ "repositoryId": "f1a00000-0000-4000-8000-0000000000b9" }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["message"], json!(PICKED_REPOSITORY_NOT_FOUND_MESSAGE));
    let (status, body) = h
        .open_fix(&h.owner, json!({ "repositoryId": "acme/web" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("repositoryId must be a repository's ID.")
    );

    // The monitor names none of the repositories: the step lists them to pick from, a click
    // without a pick is refused, and the pick is where the fix is made.
    sqlx::query(r#"UPDATE "Monitor" SET "name" = 'Payments' WHERE "_id" = $1::uuid"#)
        .bind(MONITOR)
        .execute(&h.pool)
        .await?;
    let offered = h.suggestion(&h.owner).await?;
    assert_eq!(offered["offer"], json!("Act"));
    assert_eq!(
        offered["repositories"],
        json!([
            { "id": REPO_BILLING, "name": "billing" },
            { "id": REPO_CHECKOUT, "name": "checkout" },
        ])
    );
    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!(PICK_A_REPOSITORY_FOR_AN_INCIDENT_FIX_MESSAGE)
    );
    let (status, body) = h
        .open_fix(&h.owner, json!({ "repositoryId": REPO_BILLING }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let fixes = h.fixes().await?;
    assert_eq!(
        fixes[0]
            .try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_BILLING.to_string())
    );
    Ok(())
}

/// A private incident's fix is opened by whom a team that owns the incident lets approve one. To
/// anybody else of the project there is no such incident, and whoever only sees it through that
/// team is refused, whatever another team of theirs gives them. Nor is a permission to write
/// something else, to create alerts, enough for a fix of any kind, for a person or an API key:
/// each of these left a run in the project, and on the incident.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_private_incidents_fix_is_opened_through_a_team_that_owns_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let [observers, engineering] = [(); 2].map(|()| Uuid::new_v4());
    for team in [observers, engineering] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2::uuid, 'Team', $1::text)"#,
        )
        .bind(team)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerTeam" ("_id", "version", "projectId", "incidentId", "teamId")
           VALUES (gen_random_uuid(), 1, $1::uuid, $2::uuid, $3)"#,
    )
    .bind(PROJ)
    .bind(INCIDENT)
    .bind(observers)
    .execute(&h.pool)
    .await?;
    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(INCIDENT)
        .execute(&h.pool)
        .await?;

    let missing = (
        StatusCode::BAD_REQUEST,
        json!("Incident not found (or you do not have access to it)."),
    );
    let refused = (
        StatusCode::UNPROCESSABLE_ENTITY,
        json!(private_record_refusal(
            OPEN_CODE_FIX_PULL_REQUEST_ACTION,
            "Incident"
        )),
    );
    for (held, answer) in [
        (vec![("ProjectMember", engineering)], &missing),
        (
            vec![("Viewer", observers), ("ProjectMember", engineering)],
            &refused,
        ),
    ] {
        let somebody = h.member(&held).await?;
        for picked in [json!({}), json!({ "repositoryId": REPO_CHECKOUT })] {
            let (status, body) = h.open_fix(&somebody, picked).await?;
            assert_eq!(&(status, body["message"].clone()), answer, "{held:?}");
        }
    }

    let alerts_only = h.member(&[("CreateAlert", observers)]).await?;
    let api_key = Uuid::new_v4();
    h.auth.add_project_api_key(
        api_key,
        PROJ,
        Uuid::new_v4().to_string(),
        "CI",
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("CreateAlert")],
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    for (task, asked, not_theirs) in [
        (
            "create-fix-task",
            json!({ "subjectType": "incident", "subjectId": INCIDENT, "aiRunId": INVESTIGATION }),
            "You do not have permission to read incidents.",
        ),
        (
            "create-performance-fix-task",
            json!({ "traceId": SLOW_TRACE, "repositoryId": REPO_CHECKOUT }),
            PICKED_REPOSITORY_NOT_FOUND_MESSAGE,
        ),
        (
            "create-telemetry-improvement-task",
            json!({ "telemetryServiceId": SERVICE, "taskType": "ImproveLogging" }),
            "You do not have permission to read services.",
        ),
    ] {
        let key_is_no_person = "A logged-in user session is required.";
        for (header, credential, why) in [
            ("authorization", format!("Bearer {alerts_only}"), not_theirs),
            ("apikey", api_key.to_string(), key_is_no_person),
        ] {
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/api/ai-investigation/{task}"))
                .header(HEADER_PROJECT_ID, PROJ)
                .header("content-type", "application/json")
                .header(header, credential)
                .body(Body::from(asked.to_string()))?;
            let (status, body) = send(&h.app, request).await?;
            let said = body["message"].as_str().unwrap_or_default();
            assert!(
                status.is_client_error() && said.starts_with(why),
                "{header} {task}: {status} {body}"
            );
        }
    }
    let queued: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "runType" = 'CodeFix'"#)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(queued, 0);

    let responder = h.member(&[("ProjectMember", observers)]).await?;
    let (status, body) = h.open_fix(&responder, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(h.fixes().await?.len(), 1);
    Ok(())
}

/// An MCP client somebody connected for reading only reads their repositories and may change
/// none of them, so it asks OneUptime AI to work in none: it is told what anybody is who may not
/// edit them, and nothing is queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_client_connected_for_reading_only_opens_no_fix() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    for (task, asked) in [
        (
            "create-fix-task",
            json!({ "subjectType": "incident", "subjectId": INCIDENT, "aiRunId": INVESTIGATION }),
        ),
        (
            "create-performance-fix-task",
            json!({ "traceId": SLOW_TRACE }),
        ),
        (
            "create-telemetry-improvement-task",
            json!({ "telemetryServiceId": SERVICE, "taskType": "ImproveLogging" }),
        ),
    ] {
        let path = format!("/api/ai-investigation/{task}");
        let mut picked = asked.clone();
        picked["repositoryId"] = json!(REPO_CHECKOUT);
        for (body, refusal) in [
            (&asked, NO_REPOSITORY_YOU_MAY_USE_MESSAGE),
            (&picked, PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE),
        ] {
            let (status, answer) = h.post_as_reading_client(&path, body).await?;
            assert_eq!(
                (status, answer["message"].clone()),
                (StatusCode::UNPROCESSABLE_ENTITY, json!(refusal)),
                "{path} {body}"
            );
        }
    }
    let queued: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "runType" = 'CodeFix'"#)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(queued, 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_connected_repository_the_step_asks_for_one() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "projectId" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    let offered = h.suggestion(&h.owner).await?;
    assert_eq!(
        (
            &offered["offer"],
            &offered["blocker"],
            &offered["automaticBlocker"]
        ),
        (&json!("SetUp"), &Value::Null, &json!("FixOff"))
    );
    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!(NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_trace_offers_its_performance_fix_and_a_click_queues_it_once() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // Offered with the finding it fixes: six queries, one per item.
    let offered = h.trace_suggestion(SLOW_TRACE).await?;
    assert_eq!(offered["offer"], json!("Act"), "{offered}");
    assert_eq!(offered["findingCount"], json!(1));
    assert_eq!(offered["finding"]["findingType"], json!("NPlusOneQuery"));
    assert_eq!(
        offered["finding"]["headline"],
        json!("N+1: 6× \"SELECT user {n}\" under \"GET /orders\"")
    );
    assert_eq!(offered["repositories"], json!([]));

    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    let run = sqlx::query(
        r#"SELECT "codeFixTaskType", "status", "userId", "codeRepositoryId", "taskContext", "taskNumber"
             FROM "AIRun" WHERE "_id" = $1::uuid"#,
    )
    .bind(&run_id)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        run.try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("FixPerformance")
    );
    assert_eq!(run.try_get::<String, _>("status")?, "Queued");
    // In the repository named like the trace's service, with the evidence kept.
    assert_eq!(
        run.try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    let context = run
        .try_get::<Option<Value>, _>("taskContext")?
        .unwrap_or_default();
    assert_eq!(context["traceId"], json!(SLOW_TRACE));
    assert_eq!(context["serviceName"], json!("checkout"));
    assert_eq!(context["pickedCodeRepositoryId"], json!(REPO_CHECKOUT));
    assert_eq!(
        context["codeLocations"],
        json!([{ "filePath": "src/orders/list.ts", "lineNumber": 42 }])
    );
    assert_eq!(
        context["performanceFindings"][0]["normalizedDbStatement"],
        json!("SELECT * FROM users WHERE id = ?")
    );
    assert!(run.try_get::<Option<i32>, _>("taskNumber")?.is_some());

    // On its way: linked, and not asked twice.
    let working = h.trace_suggestion(SLOW_TRACE).await?;
    assert_eq!(
        (&working["offer"], &working["aiRunId"]),
        (&json!("InProgress"), &json!(run_id))
    );
    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("A performance fix task is already queued or running for this trace. Track its progress in Code.")
    );

    // What the Runner that takes it is told: the evidence, rendered once.
    sqlx::query(
        r#"UPDATE "AIRun" SET "status" = 'Running', "aiAgentId" = $2::uuid WHERE "_id" = $1::uuid"#,
    )
    .bind(&run_id)
    .bind(RUNNER)
    .execute(&h.pool)
    .await?;
    let (status, details) = h.details(&run_id, json!([])).await?;
    assert_eq!(status, StatusCode::OK, "{details}");
    assert_eq!(details["subjectType"], json!("trace"));
    assert_eq!(details["subjectTitle"], offered["finding"]["headline"]);
    assert!(details["analysisMarkdown"]
        .as_str()
        .unwrap_or_default()
        .starts_with("### Finding 1: N+1: 6×"));
    assert_eq!(details["traceId"], json!(SLOW_TRACE));
    assert_eq!(details["repositories"][0]["id"], json!(REPO_CHECKOUT));
    assert_eq!(details["spanSummaries"].as_array().map(Vec::len), Some(6));

    // Done: linked as done, and a second fix of the trace is refused.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1::uuid"#)
        .bind(&run_id)
        .execute(&h.pool)
        .await?;
    let done = h.trace_suggestion(SLOW_TRACE).await?;
    assert_eq!(
        (&done["offer"], &done["fixOutcome"]),
        (&json!("Done"), &json!("Fixed"))
    );
    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!(PERFORMANCE_FIX_ALREADY_DONE_MESSAGE));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trace_with_nothing_worth_fixing_offers_nothing() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    assert_eq!(
        h.trace_suggestion(FAST_TRACE).await?["offer"],
        json!("None")
    );
    let (status, body) = h.fix_trace(FAST_TRACE).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["message"], json!(TRACE_NOT_WORTH_FIXING_MESSAGE));
    // A trace the person may not read, or that is not there.
    let missing = "0123456789abcdef0123456789abcdef";
    assert_eq!(h.trace_suggestion(missing).await?["offer"], json!("None"));
    let (status, body) = h.fix_trace(missing).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("Trace not found (or you do not have access to it).")
    );
    // AI off: nothing is offered, nothing read.
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    assert_eq!(
        h.trace_suggestion(SLOW_TRACE).await?["offer"],
        json!("None")
    );
    assert!(h.fixes().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_services_logging_is_improved_once_in_the_repository_named_like_it() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let ask = |path: &'static str, task_type: &'static str| {
        let h = &h;
        async move {
            h.post(
                path,
                &h.owner,
                json!({ "telemetryServiceId": SERVICE, "taskType": task_type }),
            )
            .await
        }
    };
    let offer = "/api/ai-investigation/telemetry-improvement-suggestion";
    let create = "/api/ai-investigation/create-telemetry-improvement-task";
    let (status, offered) = ask(offer, "ImproveLogging").await?;
    assert_eq!(status, StatusCode::OK, "{offered}");
    assert_eq!(
        offered,
        json!({ "offer": "Act", "aiRunId": null, "repositories": [] })
    );

    let (status, body) = ask(create, "ImproveLogging").await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    let (recipe, repository, context): (Option<String>, Option<Uuid>, Option<Value>) =
        sqlx::query_as(
            r#"SELECT "codeFixTaskType", "codeRepositoryId", "taskContext" FROM "AIRun" WHERE "_id" = $1::uuid"#,
        )
        .bind(&run_id)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(recipe.as_deref(), Some("ImproveLogging"));
    assert_eq!(
        repository.map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    assert_eq!(
        context,
        Some(json!({
            "telemetryServiceId": SERVICE,
            "serviceName": "checkout",
            "pickedCodeRepositoryId": REPO_CHECKOUT,
        }))
    );

    // On its way: linked, and not asked twice - while tracing is other work.
    let (_, working) = ask(offer, "ImproveLogging").await?;
    assert_eq!(
        (&working["offer"], &working["aiRunId"]),
        (&json!("InProgress"), &json!(run_id))
    );
    let (status, body) = ask(create, "ImproveLogging").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("An improve-logging task is already queued or running for this service. Track its progress in Code.")
    );
    let (_, tracing) = ask(offer, "ImproveTracing").await?;
    assert_eq!(tracing["offer"], json!("Act"));

    // What the Runner is told.
    sqlx::query(
        r#"UPDATE "AIRun" SET "status" = 'Running', "aiAgentId" = $2::uuid WHERE "_id" = $1::uuid"#,
    )
    .bind(&run_id)
    .bind(RUNNER)
    .execute(&h.pool)
    .await?;
    let (status, details) = h.details(&run_id, json!([])).await?;
    assert_eq!(status, StatusCode::OK, "{details}");
    assert_eq!(details["subjectType"], json!("service"));
    assert_eq!(
        details["subjectTitle"],
        json!("Improve logging for checkout")
    );
    assert_eq!(details["repositories"][0]["id"], json!(REPO_CHECKOUT));
    assert_eq!(
        details["repositories"][0]["resolutionMethod"],
        json!("name-match")
    );

    // A service that is not there, or a recipe of no service's telemetry.
    let (status, body) = h
        .post(
            create,
            &h.owner,
            json!({ "telemetryServiceId": "f1a00000-0000-4000-8000-0000000000e9", "taskType": "ImproveLogging" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("Telemetry service not found (or you do not have access to it).")
    );
    let (status, body) = ask(create, "FixPerformance").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["message"],
        json!("taskType must be ImproveLogging or ImproveTracing.")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_freeze_holds_a_performance_fix_and_not_an_incidents_fix() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    // The project's maintenance event in progress.
    let (ongoing, completed) = (Uuid::new_v4(), Uuid::new_v4());
    for (id, name, order, is_ongoing, is_resolved) in [
        (ongoing, "Ongoing", 2_i16, true, false),
        (completed, "Completed", 4, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isOngoingState", "isResolvedState")
               VALUES ($1, 1, $2::uuid, $3, $4, '#3b82f6', $5, $6, $7)"#,
        )
        .bind(id)
        .bind(PROJ)
        .bind(name)
        .bind(format!("{}-freeze", name.to_lowercase()))
        .bind(order)
        .bind(is_ongoing)
        .bind(is_resolved)
        .execute(&h.pool)
        .await?;
    }
    let event = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "version", "projectId", "title", "slug", "currentScheduledMaintenanceStateId", "startsAt", "endsAt")
           VALUES ($1, 1, $2::uuid, 'Database upgrade', 'database-upgrade-freeze', $3, now() - interval '1 hour', now() + interval '1 hour')"#,
    )
    .bind(event)
    .bind(PROJ)
    .bind(ongoing)
    .execute(&h.pool)
    .await?;
    let frozen = "Action blocked by active change-freeze window \"Database upgrade\".";

    // A performance fix is a feature change: the page says what holds it, and a click is
    // refused in the same words (Node's NotAuthorizedException, 422), queuing nothing.
    let offered = h.trace_suggestion(SLOW_TRACE).await?;
    assert_eq!(offered["offer"], json!("SetUp"), "{offered}");
    assert_eq!(
        offered["blocker"],
        json!({ "type": "NoPermission", "message": frozen, "repositoryId": REPO_CHECKOUT })
    );
    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], json!(frozen));
    // So is improving a service's logging.
    let (status, body) = h
        .post(
            "/api/ai-investigation/create-telemetry-improvement-task",
            &h.owner,
            json!({ "telemetryServiceId": SERVICE, "taskType": "ImproveLogging" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["message"], json!(frozen));
    let queued: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1::uuid AND "runType" = 'CodeFix'"#,
    )
    .bind(PROJ)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(queued, 0);

    // The incident's fix restores reliability: offered and queued in the freeze.
    assert_eq!(h.suggestion(&h.owner).await?["offer"], json!("Act"));
    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Completed, the event freezes nothing - but an open critical incident does.
    sqlx::query(
        r#"UPDATE "ScheduledMaintenance" SET "currentScheduledMaintenanceStateId" = $2 WHERE "_id" = $1"#,
    )
    .bind(event)
    .bind(completed)
    .execute(&h.pool)
    .await?;
    sqlx::query(r#"UPDATE "IncidentSeverity" SET "order" = 1 WHERE "_id" = 'f1a00000-0000-4000-8000-0000000000d2'::uuid"#)
        .execute(&h.pool)
        .await?;
    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["message"],
        json!("Action blocked during active critical incident freeze (Checkout is down).")
    );
    sqlx::query(r#"UPDATE "IncidentSeverity" SET "order" = 2 WHERE "_id" = 'f1a00000-0000-4000-8000-0000000000d2'::uuid"#)
        .execute(&h.pool)
        .await?;
    assert_eq!(h.trace_suggestion(SLOW_TRACE).await?["offer"], json!("Act"));
    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// What the brief of a task says OneUptime learned.
fn brief(details: &Value) -> &str {
    details["memoryBrief"].as_str().unwrap_or_default()
}

/// What was learned in a repository goes with a fix from an investigation and of a slow
/// trace. The services of an incident add what their team wrote - never those of a private
/// one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_is_told_what_was_learned_in_its_repository() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('f1a00000-0000-4000-8000-0000000000e3', 1, '{PROJ}', 'ledger', 'ledger-service-fix');
           INSERT INTO "MonitorService" ("monitorId", "serviceId")
           VALUES ('{MONITOR}', 'f1a00000-0000-4000-8000-0000000000e3');
           INSERT INTO "ServiceAINote" ("projectId", "serviceId", "note", "version")
           VALUES ('{PROJ}', 'f1a00000-0000-4000-8000-0000000000e3', '{TEAM_NOTE}', 1);"#
    )))
    .execute(&h.pool)
    .await?;

    let (status, body) = h.fix_trace(SLOW_TRACE).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    let details = h.details_of_claimed(&run_id).await?;
    assert_eq!(details["subjectType"], json!("trace"));
    assert_eq!(details["repositories"][0]["id"], json!(REPO_CHECKOUT));
    assert!(brief(&details).contains(LESSON), "{details}");

    let (status, body) = h.open_fix(&h.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let run_id = body["aiRunId"].as_str().ok_or("aiRunId")?.to_string();
    let details = h.details_of_claimed(&run_id).await?;
    assert_eq!(details["subjectType"], json!("incident"));
    assert!(brief(&details).contains(LESSON), "{details}");
    assert!(brief(&details).contains(TEAM_NOTE), "{details}");

    sqlx::query(r#"UPDATE "Incident" SET "isPrivate" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(INCIDENT)
        .execute(&h.pool)
        .await?;
    let details = h.details_of_claimed(&run_id).await?;
    assert_eq!(details["subjectIsPrivate"], json!(true));
    assert!(brief(&details).contains(LESSON), "{details}");
    assert!(!brief(&details).contains(TEAM_NOTE), "{details}");
    Ok(())
}

/// A fix of Data Security is told the request a person confirmed as its task, the folder to
/// start in and what was learned in its repository; without its repository, how to go on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_of_data_security_gets_its_request_and_where_to_start() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let started = async |task_type: &str, context: &Value, repository: Option<&str>| {
        let run_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "codeFixTaskType", "codeRepositoryId", "taskContext")
               VALUES ($1::uuid, 1, $2::uuid, 'CodeFix', 'Queued', $3, $4::uuid, $5)"#,
        )
        .bind(&run_id)
        .bind(PROJ)
        .bind(task_type)
        .bind(repository)
        .bind(context)
        .execute(&h.pool)
        .await?;
        h.details_of_claimed(&run_id).await
    };
    let infrastructure = json!({ "infrastructureFix": {
        "groupId": "group-1", "checkId": "encrypted-at-rest", "title": "Encrypt the buckets",
        "cause": "module storage", "request": "Turn on encryption in the storage module.",
        "paths": ["infra/storage/main.tf", "infra/storage/logs/bucket.tf"],
        "stores": [], "storeCount": 2,
    } });
    let leaks = json!({ "telemetryLeakFix": {
        "serviceId": SERVICE, "serviceName": "checkout", "title": "Stop writing card numbers",
        "request": "Card numbers are written by charge().", "strategy": "CallSites",
        "folder": "services/checkout", "leaks": [], "issues": [], "hasSecrets": false,
    } });
    for (task_type, field, context, subject_type, title, request, folder) in [
        (
            "FixInfrastructureCode",
            "infrastructureFix",
            &infrastructure,
            "infrastructure",
            "Encrypt the buckets",
            "Turn on encryption in the storage module.",
            "infra/storage",
        ),
        (
            "FixSensitiveDataInTelemetry",
            "telemetryLeakFix",
            &leaks,
            "service",
            "Stop writing card numbers",
            "Card numbers are written by charge().",
            "services/checkout",
        ),
    ] {
        let details = started(task_type, context, Some(REPO_CHECKOUT)).await?;
        assert_eq!(details["subjectType"], json!(subject_type), "{details}");
        assert_eq!(details["subjectTitle"], json!(title));
        assert_eq!(details["analysisMarkdown"], json!(request));
        assert_eq!(details[field], context[field]);
        let repository = &details["repositories"][0];
        assert_eq!(repository["id"], json!(REPO_CHECKOUT));
        assert_eq!(repository["servicePathInRepository"], json!(folder));
        assert_eq!(repository["setupCommand"], json!("npm ci"));
        assert!(brief(&details).contains(LESSON), "{details}");

        let details = started(task_type, context, None).await?;
        assert_eq!(details["repositories"], json!([]));
        assert!(
            details["resolutionError"]
                .as_str()
                .unwrap_or_default()
                .starts_with("The repository this fix was asked in is no longer connected"),
            "{details}"
        );
    }
    Ok(())
}
