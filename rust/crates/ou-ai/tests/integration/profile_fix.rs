//! The Profiler's "Fix with AI" on a slow function (#14464), over live PostgreSQL: what the
//! function panel offers (`/api/ai-investigation/profile-fix-suggestion`) and the click that
//! starts the fix (`create-profile-fix-task`) - checked by the Code task written, its
//! repository, its request and the profile it carries - and the refusals: a function not worth
//! a fix, a second fix while one is on its way, a repository to pick, a pick the person may not
//! use, a finding that already has its fix, and a project with AI off.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::profile_fix::{
    PROFILE_FIX_ALREADY_RUNNING_MESSAGE, PROFILE_FIX_INSIGHT_HAS_FIX_MESSAGE,
    PROFILE_FIX_PICK_REPOSITORY_MESSAGE, PROFILE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE,
    PROFILE_NOT_WORTH_FIXING_MESSAGE,
};
use ou_ai::code_fix::suggested_fixes::SuggestedFixes;
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::AI_DISABLED_MESSAGE;
use ou_ai::store::pg::PgAiStore;
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::usage::AiUsage;
use ou_ai::{
    build_app_pipelines_router, AIBillingService, AiState, AlwaysSucceedCharger, GitHubApp,
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LlmCompletionBackend, LlmError,
    LlmType,
};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_cache::LocalCacheBackend;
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

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

const PROJ: &str = "f2a00000-0000-4000-8000-000000000001";
const OWNER: &str = "f2a00000-0000-4000-8000-0000000000a1";
const REPO_CHECKOUT: &str = "f2a00000-0000-4000-8000-0000000000b1";
const REPO_BILLING: &str = "f2a00000-0000-4000-8000-0000000000b2";
const RUNNER: &str = "f2a00000-0000-4000-8000-0000000000e1";
const SERVICE: &str = "f2a00000-0000-4000-8000-0000000000e2";
const INSIGHT: &str = "f2a00000-0000-4000-8000-0000000000f1";
const SECRET: &str = "profile-fix-live-secret";
const ENCRYPTION_SECRET: &str = "profile-fix-live-encryption";
const RUNNER_KEY: &str = "profile-fix-runner-key-0123456789";
const START: &str = "2026-12-10T09:00:00.000Z";
const END: &str = "2026-12-10T10:00:00.000Z";

/// The profiles a person reads: `parse` is the application's own code and most of the window,
/// `idle` takes almost none of it.
#[derive(Debug, Default)]
struct Profiles {
    asked: parking_lot::Mutex<Vec<(Option<String>, String)>>,
}

#[async_trait::async_trait]
impl TelemetryReads for Profiles {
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
        props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        self.asked.lock().push((
            props.user_id.clone(),
            format!("types {}", body["serviceIds"]),
        ));
        Ok(json!({ "profileTypes": [
            { "profileType": "cpu", "unit": "nanoseconds", "sampleCount": "400", "profileCount": 4 },
        ] }))
    }

    async fn function_focus(
        &self,
        props: &InteractionProps,
        _project_id: Uuid,
        body: &Value,
    ) -> Result<Value, DbError> {
        self.asked.lock().push((
            props.user_id.clone(),
            format!("focus {} {}", body["functionName"], body["fileName"]),
        ));
        let (name, file) = (
            body["functionName"].as_str().unwrap_or_default(),
            body["fileName"].as_str().unwrap_or_default(),
        );
        let (self_value, total_value, samples) = match name {
            "parse" => (10_000_000, 100_000_000, 40),
            "idle" => (1_000_000, 1_000_000, 30),
            _ => (0, 0, 0),
        };
        Ok(json!({
            "functionName": name, "fileName": file, "lineNumber": 12,
            "selfValue": self_value, "totalValue": total_value, "sampleCount": samples,
            "windowTotal": 400_000_000, "windowSampleCount": 160, "truncated": false,
            "callees": {
                "functionName": name, "fileName": file, "selfValue": self_value, "totalValue": total_value,
                "children": [
                    { "functionName": "JSON.parse", "fileName": "node:internal/json", "selfValue": 60_000_000, "totalValue": 60_000_000, "children": [] },
                ],
            },
            "callers": { "children": [
                { "functionName": "handler", "fileName": "src/handler.ts", "selfValue": 0, "totalValue": total_value, "children": [] },
            ] },
        }))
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

/// GitHub's API, with the repositories acme/checkout (which holds `src/orders/parser.ts`) and
/// acme/billing, each with a service in a folder of its own.
pub(super) async fn serve_github() -> Result<GitHubApp, Failure> {
    async fn github(method: Method, uri: axum::http::Uri) -> (StatusCode, axum::Json<Value>) {
        let asked = uri.path_and_query().map_or("", |asked| asked.as_str());
        let found = match (method.as_str(), asked) {
            ("POST", "/app/installations/4242/access_tokens") => json!({ "token": "ghs-profile" }),
            ("GET", "/repos/acme/checkout/git/trees/main?recursive=1") => json!({
                "tree": [
                    { "type": "blob", "path": "src/orders/parser.ts" },
                    { "type": "blob", "path": "services/payments/src/pool.ts" },
                ],
            }),
            ("GET", "/repos/acme/billing/git/trees/main?recursive=1") => json!({
                "tree": [
                    { "type": "blob", "path": "src/invoice.ts" },
                    { "type": "blob", "path": "services/billing/src/pay.js" },
                    { "type": "blob", "path": "services/catalog/src/list.js" },
                ],
            }),
            _ => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(json!({ "message": "Not Found" })),
                )
            }
        };
        (StatusCode::OK, axum::Json(found))
    }

    let router = Router::new().fallback(github);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let key = aws_lc_rs::rsa::KeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048)
        .map_err(|_| "could not make an RSA key")?;
    let der: aws_lc_rs::encoding::Pkcs8V1Der<'static> =
        aws_lc_rs::encoding::AsDer::as_der(&key).map_err(|_| "could not encode the key")?;
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        base64::Engine::encode(&base64::engine::general_purpose::STANDARD, der.as_ref())
    );
    Ok(GitHubApp::new("10001", pem).with_api_base(format!("http://{address}")))
}

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    profiles: Arc<Profiles>,
}

async fn seed(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada-profile@example.com', 'ada-profile', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Profile Co', 'profile-co', '4242', true, 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Own model', 'own-model-profile', 'OpenAI', 'gpt-4o-mini', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-profile', '{runner_key}', false, false, true, true, now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_CHECKOUT}', '{PROJ}', 'checkout', 'checkout-profile', 'acme', 'checkout', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_BILLING}', '{PROJ}', 'billing', 'billing-profile', 'acme', 'billing', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now());
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{SERVICE}', 1, '{PROJ}', 'checkout', 'checkout-service-profile');
           INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt", "lastSeenAt")
           VALUES ('{INSIGHT}', 1, '{PROJ}', 'ProfileHotspot', 'ActionRequired', 'Medium', 'profile-hotspot:parse', 'parse is slow', 'parse takes 18% of CPU time', now(), now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn harness() -> Result<Option<Harness>, Failure> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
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
    auth.set_user_global_permissions(
        OWNER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJ.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    auth.set_user_tenant_permissions(
        OWNER,
        PROJ,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let owner = auth.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    let profiles = Arc::new(Profiles::default());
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
        .with_telemetry(Arc::clone(&profiles) as Arc<dyn TelemetryReads>)
        .with_github_app(Arc::new(serve_github().await?)),
    );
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
        profiles,
    }))
}

impl Harness {
    /// A route, as the owner calls it in the project, about `function` of its `file`.
    async fn post(&self, path: &str, more: Value) -> Result<(StatusCode, Value), Failure> {
        let mut body = json!({
            "serviceId": SERVICE, "functionName": "parse", "fileName": "/app/src/orders/parser.ts",
            "profileType": "cpu", "startTime": START, "endTime": END,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        let request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.owner))
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    async fn suggestion(&self, more: Value) -> Result<Value, Failure> {
        let (status, body) = self
            .post("/api/ai-investigation/profile-fix-suggestion", more)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    async fn fix(&self, more: Value) -> Result<(StatusCode, Value), Failure> {
        self.post("/api/ai-investigation/create-profile-fix-task", more)
            .await
    }

    /// The Code tasks started: their recipe, status, who asked, repository, title, request and
    /// the finding they were asked from.
    async fn tasks(&self) -> Result<Vec<sqlx::postgres::PgRow>, Failure> {
        Ok(sqlx::query(
            r#"SELECT "_id", "codeFixTaskType", "status", "userId", "codeRepositoryId", "title",
                      "taskContext", "triggeredByAiInsightId", "taskNumber"
                 FROM "AIRun" WHERE "projectId" = $1::uuid AND "runType" = 'CodeFix'
                ORDER BY "createdAt""#,
        )
        .bind(PROJ)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hot_function_offers_its_fix_and_a_click_starts_one_code_task() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let offered = h.suggestion(json!({})).await?;
    assert_eq!(
        offered,
        json!({
            "offer": "Act", "reason": "Hot", "blocker": null,
            "evidence": {
                "category": "cpu", "isOwnCode": true, "ownShare": 17.5,
                "functionSampleCount": 40, "windowSampleCount": 160,
            },
            "repository": { "id": REPO_CHECKOUT, "name": "checkout" },
            "repositories": [], "taskId": null,
        })
    );
    // Read as the person who asks.
    assert!(h
        .profiles
        .asked
        .lock()
        .iter()
        .all(|(who, _)| who.as_deref() == Some(OWNER)));

    let (status, started) = h.fix(json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task_id = started["taskId"].as_str().ok_or("no taskId")?.to_string();
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.try_get::<Uuid, _>("_id")?.to_string(), task_id);
    assert_eq!(
        task.try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("CodeRequest")
    );
    assert_eq!(
        task.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("Queued")
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("userId")?
            .map(|id| id.to_string()),
        Some(OWNER.to_string())
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    assert_eq!(
        task.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Make parse in /app/src/orders/parser.ts faster")
    );
    assert!(task.try_get::<Option<i32>, _>("taskNumber")?.is_some());
    let context: Value = task.try_get("taskContext")?;
    assert_eq!(
        context["request"]["message"],
        json!("Make parse in /app/src/orders/parser.ts faster\n\nIt takes 18% of checkout's CPU time (counting the library and runtime code it calls), in 160 samples between 09:00 and 10:00 UTC on 2026-12-10.\n\nThe profile attached shows who calls it, what it spends its time calling, and its hottest line. Find why it is costly, change the code so it does less work, keep its behaviour the same, and add or update tests that show it still works.")
    );
    let profile = &context["request"]["context"][0];
    assert_eq!(profile["type"], json!("Profile"));
    assert_eq!(profile["label"], json!("Profile: parse in checkout"));
    assert_eq!(profile["fileName"], json!("/app/src/orders/parser.ts"));
    assert_eq!(profile["profileType"], json!("cpu"));
    assert_eq!(profile["startTime"], json!(START));
    let snapshot = profile["snapshot"].as_str().unwrap_or_default();
    assert!(
        snapshot.starts_with("The continuous profile of checkout, for the function below:\nFunction: parse\nFile: /app/src/orders/parser.ts:12"),
        "{snapshot}"
    );

    // On its way: the panel links it, and a second click starts nothing.
    let in_progress = h.suggestion(json!({})).await?;
    assert_eq!(in_progress["offer"], json!("InProgress"), "{in_progress}");
    assert_eq!(in_progress["taskId"], json!(task_id));
    let (status, refused) = h.fix(json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        json!(PROFILE_FIX_ALREADY_RUNNING_MESSAGE)
    );
    // Once that fix is done, another can be asked - in the person's own words.
    sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1::uuid"#)
        .bind(&task_id)
        .execute(&h.pool)
        .await?;
    let (status, again) = h
        .fix(json!({ "message": "  Speed up the parser, please  " }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    let tasks = h.tasks().await?;
    let context: Value = tasks[1].try_get("taskContext")?;
    assert_eq!(
        context["request"]["message"],
        json!("Speed up the parser, please")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_function_not_worth_a_fix_offers_nothing_and_a_click_is_refused() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for function in ["idle", "missing"] {
        let offered = h.suggestion(json!({ "functionName": function })).await?;
        assert_eq!(offered["offer"], json!("None"), "{function}: {offered}");
        assert_eq!(offered["evidence"], json!(null));
        let (status, refused) = h.fix(json!({ "functionName": function })).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(refused["message"], json!(PROFILE_NOT_WORTH_FIXING_MESSAGE));
    }
    // A library's code is not the person's to change.
    let library = json!({ "fileName": "/app/node_modules/fast-json/index.js" });
    assert_eq!(h.suggestion(library.clone()).await?["offer"], json!("None"));
    // A window the Profiler never shows is refused before anything is read.
    let (status, refused) = h.fix(json!({ "startTime": END, "endTime": START })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("The profile's time range must start before it ends.")
    );
    assert!(h.tasks().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_function_no_repository_holds_for_certain_is_fixed_where_the_person_picks() -> TestResult
{
    let h = ou_testkit::or_skip!(harness().await?);
    let elsewhere = json!({ "fileName": "/build/lib/tokenizer.ts" });
    let offered = h.suggestion(elsewhere.clone()).await?;
    assert_eq!(offered["offer"], json!("Act"), "{offered}");
    assert_eq!(offered["repository"], json!(null));
    assert_eq!(
        offered["repositories"],
        json!([
            { "id": REPO_BILLING, "name": "billing" },
            { "id": REPO_CHECKOUT, "name": "checkout" },
        ])
    );
    let (status, refused) = h.fix(elsewhere.clone()).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!(PROFILE_FIX_PICK_REPOSITORY_MESSAGE)
    );
    let mut stranger = elsewhere.clone();
    stranger["repositoryId"] = json!("f2a00000-0000-4000-8000-0000000000b9");
    let (status, refused) = h.fix(stranger).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!(PROFILE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE)
    );
    let mut picked = elsewhere;
    picked["repositoryId"] = json!(REPO_BILLING);
    let (status, started) = h.fix(picked).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0]
            .try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_BILLING.to_string())
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fix_asked_from_a_finding_names_it_and_the_finding_links_it_once() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, started) = h.fix(json!({ "insightId": INSIGHT })).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task_id = started["taskId"].as_str().ok_or("no taskId")?.to_string();
    let tasks = h.tasks().await?;
    assert_eq!(
        tasks[0]
            .try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(INSIGHT.to_string())
    );
    let insight =
        sqlx::query(r#"SELECT "status", "fixAiRunId" FROM "AIInsight" WHERE "_id" = $1::uuid"#)
            .bind(INSIGHT)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(
        insight.try_get::<Option<String>, _>("status")?.as_deref(),
        Some("FixOpened")
    );
    assert_eq!(
        insight
            .try_get::<Option<Uuid>, _>("fixAiRunId")?
            .map(|id| id.to_string()),
        Some(task_id)
    );
    let (status, refused) = h.fix(json!({ "insightId": INSIGHT })).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!(PROFILE_FIX_INSIGHT_HAS_FIX_MESSAGE)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn with_ai_off_nothing_is_offered_and_nothing_starts() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    assert_eq!(h.suggestion(json!({})).await?["offer"], json!("None"));
    let (status, refused) = h.fix(json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["message"], json!(AI_DISABLED_MESSAGE));
    assert!(h.profiles.asked.lock().is_empty(), "no profile was read");
    assert!(h.tasks().await?.is_empty());
    Ok(())
}
