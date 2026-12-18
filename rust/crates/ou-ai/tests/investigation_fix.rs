//! The fix pull request of an incident's investigation, from its AI card (#14464), over live
//! PostgreSQL: what the Remediation step offers (`/api/ai-investigation/code-fix-suggestion`),
//! the click that queues it (`create-fix-task`) - checked by the run written, its repository,
//! its task number and the analysis it carries - what the Runner that takes it is told
//! (`/api/ai-agent-data/get-instrumentation-task-details`), and the refusals: a stale click, an
//! investigation that did not recommend a change, a second fix while one is on its way, a pick
//! the person may not use and a private incident's fix for an older Runner.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::fix_from_incident::{
    NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE, PICK_A_REPOSITORY_FOR_AN_INCIDENT_FIX_MESSAGE,
};
use ou_ai::code_fix::start_gate::{
    PICKED_REPOSITORY_NOT_ASKABLE_MESSAGE, PICKED_REPOSITORY_NOT_FOUND_MESSAGE,
};
use ou_ai::code_fix::suggested_fixes::SuggestedFixes;
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::usage::AiUsage;
use ou_ai::{
    build_app_pipelines_router, AIBillingService, AiState, AlwaysSucceedCharger,
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LlmCompletionBackend, LlmError,
    LlmType,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::{ServerProducts, ServerProductsSource};
use ou_db_pg::{
    PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use tower::ServiceExt;
use uuid::Uuid;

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
const SECRET: &str = "investigation-fix-live-secret";
const ENCRYPTION_SECRET: &str = "investigation-fix-live-encryption";
const RUNNER_KEY: &str = "investigation-fix-runner-key-0123456789";
const REPORT: &str = "## OneUptime AI root cause\n\nThe checkout pool leaks a connection on every failed payment [C1].";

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
           VALUES ('f1a00000-0000-4000-8000-0000000000d2', 1, '{PROJ}', 'Sev1', 'sev1-fix', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ('{INCIDENT}', 1, '{PROJ}', 'Checkout is down', 'checkout-down-fix', 'f1a00000-0000-4000-8000-0000000000d1', 'f1a00000-0000-4000-8000-0000000000d2', 7);
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ('{INCIDENT}', '{MONITOR}');"#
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

async fn harness() -> Result<Option<Harness>, Failure> {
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
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, viewer) = (token(OWNER)?, token(VIEWER)?);
    let code = Arc::new(CodeTaskApiState::new(
        auth.clone(),
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store.clone(),
        usage,
        billing.clone(),
    ));
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        false,
    ));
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
        AiState::with_pipeline_store(
            provider,
            Arc::new(AIBillingService::new(
                Arc::new(LocalCacheBackend::new(64)),
                Arc::new(AlwaysSucceedCharger),
            )),
            Arc::new(NoModel),
            pipelines,
        )
        .with_auth_resolver(auth)
        .with_server_products(ServerProducts::new(Arc::clone(&service), "", false))
        .with_suggested_fixes(SuggestedFixes::new(code, readiness)),
    ));
    Ok(Some(Harness {
        _db: db,
        pool,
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

    /// What the Runner is told of the run `run_id`, saying it can do `capabilities`.
    async fn details(
        &self,
        run_id: &str,
        capabilities: Value,
    ) -> Result<(StatusCode, Value), Failure> {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/ai-agent-data/get-instrumentation-task-details")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "aiAgentId": RUNNER, "aiAgentKey": RUNNER_KEY, "taskId": run_id,
                    "codeFixCapabilities": capabilities,
                })
                .to_string(),
            ))?;
        send(&self.app, request).await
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
