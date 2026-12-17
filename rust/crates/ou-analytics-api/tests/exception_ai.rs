//! The OneUptime AI buttons of an exception's page over live PostgreSQL, as the Dashboard
//! calls them (`Components/Exceptions/ExceptionSimilar.tsx` and `ExceptionAIAssistance.tsx`):
//! the body it sends, the keys it reads, and what an answer is made of - the exception's own
//! data in the prompt, no model asked where Node asks none, an AI Log row naming the
//! feature, another project's exception not found.
//!
//! The calls go through the real `AiService` over the project's rows, to a model that answers
//! as each test says and records what it was sent.

mod common;

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use common::send_json_with_headers;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::readiness::{CodeFixReadiness, REPOSITORY_FILES_NOT_READ_DETAIL};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::telemetry_ai::EXCEPTION_DUPLICATE_CHECK_FEATURE;
use ou_ai::usage::AiUsage;
use ou_ai::{
    AiService, LLMCompletionRequest, LLMCompletionResponse, LlmCompletionBackend, LlmError,
    StopReason, AI_DISABLED_MESSAGE,
};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::telemetry_exception_ai::{
    build_telemetry_exception_ai_router, TelemetryExceptionAiState, AI_NO_ANSWER_MESSAGE,
};
use ou_analytics_api::AnalyticsApiState;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
};
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "e1a10000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "e1a10000-0000-4000-8000-000000000002";
const OWNER: &str = "e1a10000-0000-4000-8000-0000000000a1";
const SVC_CHECKOUT: &str = "e1a10000-0000-4000-8000-0000000000b1";
const SVC_PAYMENTS: &str = "e1a10000-0000-4000-8000-0000000000b2";
const SVC_ELSEWHERE: &str = "e1a10000-0000-4000-8000-0000000000b3";
/// The exception the page is about.
const TARGET: &str = "e1a10000-0000-4000-8000-0000000000c1";
/// The same bug, another value in its message.
const TWIN: &str = "e1a10000-0000-4000-8000-0000000000c2";
/// Nothing like the others, alone in its service.
const LONER: &str = "e1a10000-0000-4000-8000-0000000000c3";
/// Another project's.
const FOREIGN: &str = "e1a10000-0000-4000-8000-0000000000c4";
const REPO_CHECKOUT: &str = "e1a10000-0000-4000-8000-0000000000d1";
const REPO_WEB: &str = "e1a10000-0000-4000-8000-0000000000d2";
const RUNNER: &str = "e1a10000-0000-4000-8000-0000000000e1";
const SECRET: &str = concat!("exception-ai-", "jwt-", "signing");
/// What the project tells OneUptime AI about itself.
const AI_CONTEXT: &str = "The checkout team owns cart.ts; totals are computed in calcTotal.";

/// The model: what it is sent, and what it answers, in order.
#[derive(Debug, Default)]
struct Model {
    sent: Mutex<Vec<LLMCompletionRequest>>,
    answers: Mutex<VecDeque<String>>,
}

impl Model {
    fn answering(answers: &[&str]) -> Arc<Self> {
        Arc::new(Self {
            sent: Mutex::new(Vec::new()),
            answers: Mutex::new(answers.iter().map(|answer| answer.to_string()).collect()),
        })
    }

    fn sent(&self) -> Vec<LLMCompletionRequest> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl LlmCompletionBackend for Model {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.sent.lock().push(request.clone());
        let content = self.answers.lock().pop_front().unwrap_or_default();
        Ok(LLMCompletionResponse {
            content,
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: None,
            reasoning: None,
        })
    }
}

/// The two exceptions the duplicate check is asked about are the same bug.
const DUPLICATE_ANSWER: &str = r#"{"items": [{"ref": "C1", "verdict": "duplicate", "reason": "Both read total of a missing cart in calcTotal."}]}"#;

struct Harness {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    app: Router,
    model: Arc<Model>,
    bearer: String,
}

async fn seed(pool: &PgPool) -> TestResult {
    let now = Utc::now();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"SET session_replication_role = replica;
           INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-exception-ai', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "aiContext", "version", "createdAt", "updatedAt")
           VALUES ('{PROJECT}', 'Exception AI', 'exception-ai', '4242', '{AI_CONTEXT}', 1, now(), now()),
                  ('{OTHER_PROJECT}', 'Someone Else', 'someone-else', NULL, NULL, 1, now(), now());
           INSERT INTO "Service" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "slug", "telemetryServiceName", "serviceColor")
           VALUES ('{SVC_CHECKOUT}', now(), now(), 1, '{PROJECT}', 'checkout-api', 'checkout-api', 'checkout-api', '#6366f1'),
                  ('{SVC_PAYMENTS}', now(), now(), 1, '{PROJECT}', 'payments-api', 'payments-api', 'payments-api', '#6366f1'),
                  ('{SVC_ELSEWHERE}', now(), now(), 1, '{OTHER_PROJECT}', 'checkout-api', 'checkout-api-2', 'checkout-api', '#6366f1');
           INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "apiKey", "modelName", "isDefault", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJECT}', 'Team GPT', 'team-gpt', 'OpenAI', 'sk-test', 'gpt-test', true, 1, now(), now());
           INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "version", "createdAt", "updatedAt")
           VALUES ('{RUNNER}', '{PROJECT}', 'build-box', 'build-box', 'runner-key', now(), 1, now(), now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_CHECKOUT}', '{PROJECT}', 'Checkout API', 'checkout-api-repo', 'acme', 'checkout-api', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_WEB}', '{PROJECT}', 'Web', 'web-repo', 'acme', 'web', 'GitHub', '4242', 'main', NULL, 1, now(), now());
           RESET session_replication_role;"#
    )))
    .execute(pool)
    .await?;
    for (id, project, service, message, exception_type, stack, count, last_seen) in [
        (
            TARGET,
            PROJECT,
            SVC_CHECKOUT,
            "Cannot read properties of undefined (reading 'total') for cart 8f14e45f",
            "TypeError",
            "TypeError: Cannot read properties of undefined (reading 'total')\n    at calcTotal (/app/src/checkout/cart.ts:42:11)\n    at handleCheckout (/app/src/checkout/handler.ts:18:5)",
            12,
            now - Duration::minutes(10),
        ),
        (
            TWIN,
            PROJECT,
            SVC_CHECKOUT,
            "Cannot read properties of undefined (reading 'total') for cart c9f0f895",
            "TypeError",
            "TypeError: Cannot read properties of undefined (reading 'total')\n    at calcTotal (/app/src/checkout/cart.ts:42:11)\n    at retryCheckout (/app/src/checkout/retry.ts:7:3)",
            5,
            now - Duration::minutes(5),
        ),
        (
            LONER,
            PROJECT,
            SVC_PAYMENTS,
            "Card network refused the capture",
            "CaptureRefusedError",
            "CaptureRefusedError: Card network refused the capture\n    at capture (/app/src/payments/capture.ts:9:1)",
            1,
            now - Duration::hours(1),
        ),
        (
            FOREIGN,
            OTHER_PROJECT,
            SVC_ELSEWHERE,
            "Cannot read properties of undefined (reading 'total') for cart 45c48cce",
            "TypeError",
            "TypeError: Cannot read properties of undefined (reading 'total')\n    at calcTotal (/app/src/checkout/cart.ts:42:11)",
            3,
            now - Duration::minutes(1),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
                   "primaryEntityType", "fingerprint", "message", "exceptionType", "stackTrace",
                   "occuranceCount", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived",
                   "unhandled", "createdByActorType"
               ) VALUES (
                   $1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, 'Service', $1, $4, $5, $6,
                   $7, $8, $8, FALSE, FALSE, TRUE, 'System'
               )"#,
        )
        .bind(id)
        .bind(project)
        .bind(service)
        .bind(message)
        .bind(exception_type)
        .bind(stack)
        .bind(count)
        .bind(last_seen)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn owner_resolver() -> Result<(Arc<InMemoryAuthResolver>, String), Box<dyn std::error::Error>> {
    let resolver = InMemoryAuthResolver::new(SECRET);
    for project in [PROJECT, OTHER_PROJECT] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    resolver.set_user_global_permissions(
        OWNER,
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: OWNER.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
    })?;
    Ok((Arc::new(resolver), format!("Bearer {token}")))
}

/// The routes over a database of their own, Exceptions switched on unless
/// `telemetry_ingestion_stopped`, the model answering `answers`.
async fn harness(
    answers: &[&str],
    telemetry_ingestion_stopped: bool,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let model = Model::answering(answers);
    let ai = Arc::new(AiService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        usage,
        billing.clone(),
        Arc::clone(&model) as Arc<dyn LlmCompletionBackend>,
    ));
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        false,
    ));
    let (resolver, bearer) = owner_resolver()?;
    let callers = Arc::new(AuthenticatedCallers::new(
        resolver,
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    // Nothing here reads ClickHouse.
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let analytics =
        Arc::new(AnalyticsApiState::new(clickhouse, callers).with_pg_pool(pool.clone()));
    let products = ServerProducts::new(service, "", telemetry_ingestion_stopped);
    let state = TelemetryExceptionAiState::new(analytics, ai, products, readiness);
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_telemetry_exception_ai_router(state),
        model,
        bearer,
    }))
}

impl Harness {
    /// The Dashboard's request: its session, its project, `body`, and `accept` when it
    /// streams.
    async fn call(
        &self,
        method: Method,
        path: &str,
        accept: Option<&str>,
    ) -> Result<(StatusCode, HeaderMap, String), Box<dyn std::error::Error>> {
        let mut headers = vec![
            ("authorization", self.bearer.as_str()),
            ("tenantid", PROJECT),
        ];
        if let Some(accept) = accept {
            headers.push(("accept", accept));
        }
        let body = (method == Method::POST).then(|| json!({}));
        send_json_with_headers(&self.app, method, path, &headers, body).await
    }

    async fn json(
        &self,
        method: Method,
        path: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let (status, _, body) = self.call(method, path, None).await?;
        Ok((status, serde_json::from_str(&body)?))
    }

    /// The features of the project's AI Log rows, oldest first.
    async fn logged_features(&self) -> Result<Vec<Option<String>>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "feature" FROM "LlmLog" WHERE "projectId" = $1::uuid ORDER BY "createdAt""#,
        )
        .bind(PROJECT)
        .fetch_all(&self.pool)
        .await
    }
}

fn check<'a>(readiness: &'a Value, id: &str) -> Result<&'a Value, String> {
    readiness["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["id"] == id))
        .ok_or_else(|| format!("no {id} check in {readiness}"))
}

#[tokio::test]
async fn the_duplicate_check_asks_the_projects_model_about_the_similar_exceptions_once(
) -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER, "I could not decide."], false).await? else {
        return Ok(());
    };
    let path = format!("/telemetry-exception/similar-ai-check/{TARGET}");
    let (status, answer) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // What the Dashboard reads: the similar exceptions, a verdict on each, and when.
    let similar = answer["similar"].as_array().ok_or("similar")?;
    assert_eq!(similar.len(), 1, "{answer}");
    assert_eq!(similar[0]["telemetryExceptionId"], TWIN);
    assert_eq!(similar[0]["exceptionType"], "TypeError");
    assert_eq!(similar[0]["occurrenceCount"], 5);
    assert_eq!(similar[0]["isSameService"], true);
    assert_eq!(
        answer["verdicts"],
        json!([{
            "telemetryExceptionId": TWIN,
            "verdict": "duplicate",
            "reason": "Both read total of a missing cart in calcTotal.",
        }])
    );
    let generated_at = answer["generatedAt"].as_str().ok_or("generatedAt")?;
    assert!(
        chrono::DateTime::parse_from_rfc3339(generated_at).is_ok(),
        "{generated_at}"
    );
    assert!(
        answer.get("steps").is_none(),
        "only a stream carries steps: {answer}"
    );

    // The model read the two exceptions themselves, the project's AI context and the
    // check's instructions - and nothing of the other project's look-alike.
    let sent = h.model.sent();
    assert_eq!(sent.len(), 1);
    let system = sent[0].messages[0].content.as_str();
    let prompt = sent[0].messages[1].content.as_str();
    assert!(system.contains(AI_CONTEXT), "{system}");
    assert!(system.contains("the same bug"), "{system}");
    for expected in ["TypeError", "calcTotal", "cart.ts", "C1"] {
        assert!(
            prompt.contains(expected),
            "{expected} missing from {prompt}"
        );
    }
    assert!(!prompt.contains("45c48cce"), "{prompt}");

    // The call is the project's, logged under the feature's name.
    assert_eq!(
        h.logged_features().await?,
        vec![Some(EXCEPTION_DUPLICATE_CHECK_FEATURE.to_string())]
    );

    // Asked again about the same exceptions with the same counts: the same verdicts, and the
    // model is not asked.
    let (status, again) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["verdicts"], answer["verdicts"]);
    assert_eq!(again["generatedAt"], answer["generatedAt"]);
    assert_eq!(h.model.sent().len(), 1);
    assert_eq!(h.logged_features().await?.len(), 1);

    // A new occurrence is a new question.
    sqlx::query(r#"UPDATE "TelemetryException" SET "occuranceCount" = 6 WHERE "_id" = $1::uuid"#)
        .bind(TWIN)
        .execute(&h.pool)
        .await?;
    let (status, answer) = h.json(Method::POST, &path).await?;
    // The model answers nothing it can read this time.
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], AI_NO_ANSWER_MESSAGE);
    assert_eq!(h.model.sent().len(), 2);
    Ok(())
}

#[tokio::test]
async fn with_no_similar_exception_no_model_is_asked() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    let (status, answer) = h
        .json(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{LONER}"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["similar"], json!([]));
    assert_eq!(answer["verdicts"], json!([]));
    assert!(answer["generatedAt"].is_string());
    assert!(h.model.sent().is_empty());
    assert!(h.logged_features().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_duplicate_check_streams_its_steps_to_a_reader_that_asks() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    // As the Dashboard's postTelemetryAiStream asks.
    let (status, headers, body) = h
        .call(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{TARGET}"),
            Some("application/x-ndjson, application/json"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/x-ndjson; charset=utf-8")
    );
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-cache, no-store, no-transform")
    );
    assert_eq!(
        headers
            .get("x-accel-buffering")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    let lines = body
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let steps: Vec<Value> = lines
        .iter()
        .filter(|line| line["type"] == "step")
        .map(|line| line["step"].clone())
        .collect();
    assert_eq!(
        steps,
        vec![
            json!({"id": "read_similar_exceptions", "status": "running"}),
            json!({"id": "read_similar_exceptions", "status": "done", "detail": {"count": 1}}),
            json!({"id": "compare_exceptions", "status": "running", "detail": {"count": 1}}),
            json!({"id": "compare_exceptions", "status": "done", "detail": {"count": 1}}),
        ]
    );
    let last = lines.last().ok_or("no lines")?;
    assert_eq!(last["type"], "result", "{body}");
    assert_eq!(last["data"]["verdicts"][0]["verdict"], "duplicate");
    assert_eq!(last["data"]["similar"][0]["telemetryExceptionId"], TWIN);
    assert_eq!(
        last["data"]["steps"],
        json!([
            {"id": "read_similar_exceptions", "status": "done", "detail": {"count": 1}},
            {"id": "compare_exceptions", "status": "done", "detail": {"count": 1}},
        ])
    );

    // A refusal met on the way is the stream's last line, with its status.
    let (status, _, body) = h
        .call(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{FOREIGN}?stream=true"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let last: Value = serde_json::from_str(body.lines().last().ok_or("no lines")?)?;
    assert_eq!(
        last,
        json!({"type": "error", "message": "Exception not found", "statusCode": 404})
    );
    Ok(())
}

#[tokio::test]
async fn another_projects_exception_is_not_found() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    let (status, answer) = h
        .json(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{FOREIGN}"),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(answer["error"], "Exception not found");
    let (status, answer) = h
        .json(
            Method::GET,
            &format!("/telemetry-exception/ai-fix-readiness/{FOREIGN}"),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], "Telemetry Exception not found");
    assert!(h.model.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_duplicate_check_is_refused_with_ai_off() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(PROJECT)
        .execute(&h.pool)
        .await?;
    let (status, answer) = h
        .json(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{TARGET}"),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], AI_DISABLED_MESSAGE);
    assert!(h.model.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_duplicate_check_is_refused_with_exceptions_off() -> TestResult {
    let Some(off) = harness(&[DUPLICATE_ANSWER], true).await? else {
        return Ok(());
    };
    let (status, answer) = off
        .json(
            Method::POST,
            &format!("/telemetry-exception/similar-ai-check/{TARGET}"),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    assert_eq!(
        answer["error"],
        product_off_message(OffProduct {
            product: ProductKey::Exceptions,
            reason: ServerProductOffReason::TelemetryIngestionStopped,
        })
    );
    assert!(off.model.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn fix_readiness_reads_the_provider_the_repository_and_its_runner() -> TestResult {
    let Some(h) = harness(&[], false).await? else {
        return Ok(());
    };
    let path = format!("/telemetry-exception/ai-fix-readiness/{TARGET}");
    let (status, readiness) = h.json(Method::GET, &path).await?;
    assert_eq!(status, StatusCode::OK, "{readiness}");
    assert_eq!(readiness["ready"], true, "{readiness}");
    let ids: Vec<&str> = readiness["checks"]
        .as_array()
        .ok_or("checks")?
        .iter()
        .filter_map(|check| check["id"].as_str())
        .collect();
    assert_eq!(ids, ["llmProvider", "repositoryResolved", "agentAvailable"]);
    let llm = check(&readiness, "llmProvider")?;
    assert_eq!(llm["title"], "LLM provider: Team GPT");
    assert_eq!(
        llm["detail"],
        "Using \"Team GPT\", this project's own provider. Tasks run on your API key and consume no AI credits."
    );
    // The service's name is the repository's.
    let repository = check(&readiness, "repositoryResolved")?;
    assert_eq!(repository["ok"], true);
    assert_eq!(
        repository["title"],
        "Repository resolved: acme/checkout-api"
    );
    let agent = check(&readiness, "agentAvailable")?;
    assert_eq!(agent["title"], "Runner online: build-box");
    assert_eq!(agent["detail"], "Connected and polling for tasks.");

    // The Runner the repository picks goes quiet.
    sqlx::query(
        r#"UPDATE "Runner" SET "lastAlive" = now() - interval '1 hour' WHERE "_id" = $1::uuid"#,
    )
    .bind(RUNNER)
    .execute(&h.pool)
    .await?;
    let (_, readiness) = h.json(Method::GET, &path).await?;
    assert_eq!(readiness["ready"], false, "{readiness}");
    let agent = check(&readiness, "agentAvailable")?;
    assert_eq!(agent["ok"], false);
    assert_eq!(agent["title"], "Runner online");
    assert_eq!(
        agent["detail"],
        "The Runner \"build-box\" this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code."
    );

    // No repository is named as the payments service, and there are two: none resolves, and
    // the answer says why.
    let (_, readiness) = h
        .json(
            Method::GET,
            &format!("/telemetry-exception/ai-fix-readiness/{LONER}"),
        )
        .await?;
    let repository = check(&readiness, "repositoryResolved")?;
    assert_eq!(repository["ok"], false);
    assert_eq!(repository["detail"], REPOSITORY_FILES_NOT_READ_DETAIL);

    // Without a provider, the first check says so.
    sqlx::query(r#"DELETE FROM "LlmProvider""#)
        .execute(&h.pool)
        .await?;
    let (_, readiness) = h.json(Method::GET, &path).await?;
    assert_eq!(check(&readiness, "llmProvider")?["ok"], false);
    assert_eq!(
        check(&readiness, "llmProvider")?["detail"],
        ou_ai::code_task::CODE_FIX_NO_LLM_PROVIDER_DETAIL
    );
    Ok(())
}
