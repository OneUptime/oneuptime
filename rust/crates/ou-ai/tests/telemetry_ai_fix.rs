//! Fix with AI on a finding of a telemetry product's AI section (#15135), over live PostgreSQL:
//! what a finding offers (`/api/telemetry-ai/fix-suggestion`, Node's
//! `TelemetryAiPersonFix.getSuggestion`) and the click that starts its fix
//! (`/api/telemetry-ai/fix`, `createFixTask`) - checked by the Code task written, its
//! repository, its request and the context it carries, and by the finding that links it - and
//! every refusal on the way: a fix linked or on its way, a closed finding, a finding with no
//! evidence, a repository to pick or one the person may not use, Code's gate, AI off. The
//! Traces, Logs and Metrics lanes' findings become Code requests; the Exceptions lane's become
//! the exception's own AI task, or a Code request for a service's missing stack traces.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::exception_fix::ExceptionFixes;
use ou_ai::code_fix::exception_insight_fix::{
    EXCEPTION_FIX_EXCEPTION_CLOSED_MESSAGE, EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE,
};
use ou_ai::code_fix::log_insight_fix::LOG_FIX_INSIGHT_NOT_FOUND_MESSAGE;
use ou_ai::code_fix::metric_insight_fix::METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE;
use ou_ai::code_fix::telemetry_ai_fix::TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE;
use ou_ai::code_fix::trace_insight_fix::{
    TRACE_FIX_ALREADY_RUNNING_MESSAGE, TRACE_FIX_INSIGHT_CLOSED_MESSAGE,
    TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE, TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE,
    TRACE_FIX_PICK_REPOSITORY_MESSAGE, TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE,
};
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::code_task::telemetry_ai::TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE;
use ou_ai::code_task::{build_code_task_router, CodeTaskApiState, CODE_FIX_NO_LLM_PROVIDER_DETAIL};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::governance::AI_DISABLED_MESSAGE;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::server_products::ServerProductsSource;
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

const PROJ: &str = "7f1e0000-0000-4000-8000-000000000001";
const OWNER: &str = "7f1e0000-0000-4000-8000-0000000000a1";
const READER: &str = "7f1e0000-0000-4000-8000-0000000000a2";
const REPO_CHECKOUT: &str = "7f1e0000-0000-4000-8000-0000000000b1";
const REPO_BILLING: &str = "7f1e0000-0000-4000-8000-0000000000b2";
const REPO_ELSEWHERE: &str = "7f1e0000-0000-4000-8000-0000000000b3";
const RUNNER: &str = "7f1e0000-0000-4000-8000-0000000000c1";
const SERVICE: &str = "7f1e0000-0000-4000-8000-0000000000d1";
const SLOW: &str = "7f1e0000-0000-4000-8000-0000000000e1";
const UNNAMED: &str = "7f1e0000-0000-4000-8000-0000000000e2";
const BARE: &str = "7f1e0000-0000-4000-8000-0000000000e3";
const EXCEPTION: &str = "7f1e0000-0000-4000-8000-0000000000e4";
const HOTSPOT: &str = "7f1e0000-0000-4000-8000-0000000000e5";
const LOGS: &str = "7f1e0000-0000-4000-8000-0000000000e6";
const METRICS: &str = "7f1e0000-0000-4000-8000-0000000000e9";
const ERROR_LOG: &str = "7f1e0000-0000-4000-8000-0000000000ea";
const HIGH_CARDINALITY: &str = "7f1e0000-0000-4000-8000-0000000000eb";
const RISING: &str = "7f1e0000-0000-4000-8000-0000000000e7";
const NO_STACK_TRACES: &str = "7f1e0000-0000-4000-8000-0000000000e8";
const EXCEPTION_NEW: &str = "7f1e0000-0000-4000-8000-0000000000f1";
const EXCEPTION_RISING: &str = "7f1e0000-0000-4000-8000-0000000000f2";
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const SECRET: &str = "telemetry-ai-fix-secret";
const ENCRYPTION_SECRET: &str = "telemetry-ai-fix-encryption";
const RUNNER_KEY: &str = "telemetry-ai-fix-runner-key-0123456";

/// The person's request for the slow operation's fix, as Node's `buildTraceFixRequestMessage`
/// writes it.
const SLOW_REQUEST: &str = "Make GET /orders in checkout faster\n\nOver the last hour its slowest requests took 2.4\u{a0}s (p99 of 1,234 requests). In the slowest one (2\u{a0}s), the same database query ran 40 times under GET /orders: 1.6\u{a0}s together, 80% of the request.\n\nThe trace attached shows every step of that request, and the note what OneUptime found in it. Change the code so it does this work in less time - one query or call for all of them, calls that run at the same time, or a faster call - keep its behaviour the same, and add or update tests that show it still works.";

/// The spans of the slow request, as the person may read them; any other trace has none.
#[derive(Debug, Default)]
struct Traces {
    asked: parking_lot::Mutex<Vec<(Option<String>, String)>>,
}

#[async_trait::async_trait]
impl TelemetryReads for Traces {
    async fn trace_spans(
        &self,
        props: &InteractionProps,
        _project_id: Uuid,
        trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        self.asked
            .lock()
            .push((props.user_id.clone(), trace_id.to_string()));
        if trace_id != TRACE_ID {
            return Ok(Vec::new());
        }
        Ok(vec![TraceSpan {
            span_id: "root".to_string(),
            name: "GET /orders".to_string(),
            duration_unix_nano: 2_000_000_000.0,
            ..TraceSpan::default()
        }])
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

/// The project's AI, on: nothing here calls a model.
#[derive(Debug)]
struct AiOn;

#[async_trait::async_trait]
impl ProjectLlm for AiOn {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData(
            "no model is asked in this test".to_string(),
        ))
    }
}

/// A slow operation's evidence, as the Traces lane keeps it: GET /orders runs the same query 40
/// times, its slowest request named by `trace_id`.
fn slow_evidence(trace_id: &str) -> Value {
    json!({ "trace": {
        "serviceId": SERVICE, "kind": "Slow", "operationName": "GET /orders",
        "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
        "spanCount": 1234, "p50Ms": 180, "p99Ms": 2400,
        "sampleTraceId": trace_id, "sampleSpanId": "root", "sampleDurationMs": 2000,
        "performanceFindings": [{
            "findingType": "NPlusOneQuery",
            "headline": "N+1 query: SELECT orders ran 40 times under GET /orders",
            "evidence": "40 near-identical SELECT orders spans under GET /orders took 1600 ms together.",
            "spanCount": 40, "combinedDurationMs": 1600, "traceDurationMs": 2000,
            "percentOfTrace": 80, "normalizedSpanName": "SELECT orders",
            "parentSpanName": "GET /orders",
            "normalizedDbStatement": "SELECT * FROM orders WHERE id = ?",
            "dbSystem": "postgresql", "implicatedSpans": []
        }]
    } })
}

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    reader: String,
    traces: Arc<Traces>,
}

async fn seed(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada-trace-fix@example.com', 'ada-trace-fix', 1, now(), now()),
                  ('{READER}', 'Rae Reader', 'rae-trace-fix@example.com', 'rae-trace-fix', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Trace Co', 'trace-co', '4242', true, 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Own model', 'own-model-trace-fix', 'OpenAI', 'gpt-4o-mini', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-trace-fix', '{runner_key}', false, false, true, true, now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_CHECKOUT}', '{PROJ}', 'checkout', 'checkout-trace-fix', 'acme', 'checkout', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_BILLING}', '{PROJ}', 'billing', 'billing-trace-fix', 'acme', 'billing', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_ELSEWHERE}', '{PROJ}', 'elsewhere', 'elsewhere-trace-fix', 'acme', 'elsewhere', 'GitHub', '999', 'main', '{RUNNER}', 1, now(), now());
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{SERVICE}', 1, '{PROJ}', 'checkout', 'checkout-service-trace-fix');"#
    )))
    .execute(pool)
    .await?;
    for (id, insight_type, service, evidence) in [
        (
            SLOW,
            "TraceSlowOperation",
            "checkout",
            slow_evidence(TRACE_ID),
        ),
        // No repository is named like this service, and the evidence names no code.
        (
            UNNAMED,
            "TraceSlowOperation",
            "storefront",
            slow_evidence("0af7651916cd43dd8448eb211c80319c"),
        ),
        // Filed before the lane kept its evidence.
        (BARE, "TraceFailingOperation", "checkout", json!({})),
        (EXCEPTION, "NewException", "checkout", json!({})),
        (HOTSPOT, "ProfileHotspot", "checkout", json!({})),
        (LOGS, "LogErrorPattern", "checkout", json!({})),
        (METRICS, "MetricHighCardinality", "checkout", json!({})),
        (
            ERROR_LOG,
            "LogErrorPattern",
            "checkout",
            json!({ "log": {
                "serviceId": SERVICE, "kind": "Error",
                "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
                "logCount": 1200, "errorLogCount": 400, "pattern": "payment <num> failed for order <uuid>",
                "patternCount": 340, "severities": ["Error"], "searchText": "failed for order",
                "traceCount": 12, "sampleTraceIds": [TRACE_ID],
                "codeLocations": [{ "filePath": "src/pay.ts", "functionName": "charge", "lineNumber": 42 }],
            } }),
        ),
        (
            HIGH_CARDINALITY,
            "MetricHighCardinality",
            "checkout",
            json!({ "metric": {
                "serviceId": SERVICE, "kind": "HighCardinality", "shape": "Attribute",
                "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
                "metricName": "http.client.duration", "unit": "ms", "dataPointCount": 50000,
                "attributeKey": "user.id", "attributeValueCount": 12000, "valueShape": "Number",
                "otherAttributes": [{ "key": "order.id", "valueCount": 4000 }],
            } }),
        ),
        (RISING, "ExceptionSpike", "checkout", json!({})),
        (
            NO_STACK_TRACES,
            "ExceptionMissingStackTrace",
            "checkout",
            json!({ "exceptionStackTrace": {
                "serviceId": SERVICE,
                "windowStartTime": "2026-12-17T09:00:00.000Z",
                "windowEndTime": "2026-12-18T09:00:00.000Z",
                "exceptions": [{
                    "telemetryExceptionId": EXCEPTION_NEW, "exceptionType": "NotFoundError",
                    "exceptionMessage": "order not found", "occurrenceCount": 900,
                    "lastSeenAt": "2026-12-18T08:55:00.000Z",
                }],
                "exceptionCount": 1, "occurrenceCount": 900, "withStackTraceCount": 0,
            } }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "serviceName",
                   "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
               VALUES ($1::uuid, 1, $2::uuid, $3, 'ActionRequired', 'Medium', $1, 'A finding',
                   'Its detail', $4, $5::uuid, $6, now(), now())"#,
        )
        .bind(id)
        .bind(PROJ)
        .bind(insight_type)
        .bind(service)
        .bind(SERVICE)
        .bind(evidence)
        .execute(pool)
        .await?;
    }
    // A new exception and a rising one, raised in the service's own code, and their findings;
    // the investigation found the rising one to be the users' bad input.
    for (exception, insight, insight_type, classification) in [
        (EXCEPTION_NEW, EXCEPTION, "NewException", None),
        (
            EXCEPTION_RISING,
            RISING,
            "ExceptionSpike",
            Some("user-error"),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                   "message", "exceptionType", "stackTrace", "fingerprint", "occuranceCount",
                   "firstSeenAt", "lastSeenAt", "isResolved")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'order not found', 'NotFoundError',
                   'NotFoundError: order not found
    at findOrder (/app/src/orders.ts:42:7)',
                   $1, 120, now() - interval '1 day', now(), false)"#,
        )
        .bind(exception)
        .bind(PROJ)
        .bind(SERVICE)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"UPDATE "AIInsight" SET "insightType" = $2, "telemetryExceptionId" = $3::uuid,
                   "classification" = $4
               WHERE "_id" = $1::uuid"#,
        )
        .bind(insight)
        .bind(insight_type)
        .bind(exception)
        .bind(classification)
        .execute(pool)
        .await?;
    }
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
    // The owner may do anything; the viewer may read the project, and ask AI in no repository.
    for (user, permission) in [(OWNER, "ProjectOwner"), (READER, "Viewer")] {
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
    let (owner, reader) = (token(OWNER)?, token(READER)?);
    let traces = Arc::new(Traces::default());
    let readiness = Arc::new(CodeFixReadiness::new(
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store.clone(),
        billing.clone(),
        false,
    ));
    let fixes = ExceptionFixes::new(
        Arc::clone(&service),
        pool.clone(),
        Arc::new(AiOn),
        readiness,
    );
    let state = CodeTaskApiState::new(
        auth.clone(),
        service,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    )
    .with_telemetry(Arc::clone(&traces) as Arc<dyn TelemetryReads>)
    .with_exception_fixes(fixes);
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_code_task_router(Arc::new(state)),
        owner,
        reader,
        traces,
    }))
}

impl Harness {
    async fn call(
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

    /// What the finding offers the owner.
    async fn suggestion(&self, insight: &str) -> Result<Value, Failure> {
        let (status, body) = self
            .call(
                "/telemetry-ai/fix-suggestion",
                &self.owner,
                json!({ "insightId": insight }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body)
    }

    /// The owner's click on Fix with AI, with what else they sent.
    async fn fix(&self, insight: &str, more: Value) -> Result<(StatusCode, Value), Failure> {
        let mut body = json!({ "insightId": insight });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        self.call("/telemetry-ai/fix", &self.owner, body).await
    }

    /// A refused click: its status and its words.
    async fn refused(&self, insight: &str, more: Value) -> Result<String, Failure> {
        let (status, body) = self.fix(insight, more).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        Ok(body["error"].as_str().unwrap_or_default().to_string())
    }

    async fn execute(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// The Code tasks started, oldest first.
    async fn tasks(&self) -> Result<Vec<sqlx::postgres::PgRow>, Failure> {
        Ok(sqlx::query(
            r#"SELECT "_id", "codeFixTaskType", "status", "userId", "codeRepositoryId", "title",
                      "taskContext", "triggeredByAiInsightId", "triggeredByTelemetryExceptionId"
                 FROM "AIRun" WHERE "projectId" = $1::uuid AND "runType" = 'CodeFix'
                ORDER BY "createdAt""#,
        )
        .bind(PROJ)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The finding's status and the fix it links.
    async fn finding(&self, insight: &str) -> Result<(String, Option<Uuid>), Failure> {
        let row =
            sqlx::query(r#"SELECT "status", "fixAiRunId" FROM "AIInsight" WHERE "_id" = $1::uuid"#)
                .bind(insight)
                .fetch_one(&self.pool)
                .await?;
        Ok((row.try_get("status")?, row.try_get("fixAiRunId")?))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_trace_finding_offers_its_fix_and_a_click_starts_one_code_task() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // The repository named like the service holds its code: the fix is asked there.
    assert_eq!(
        h.suggestion(SLOW).await?,
        json!({
            "offer": "Act", "blocker": null,
            "repository": { "id": REPO_CHECKOUT, "name": "checkout" },
            "repositories": [], "taskId": null,
        })
    );

    let (status, started) = h.fix(SLOW, json!({})).await?;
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
        task.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(SLOW.to_string())
    );
    assert_eq!(
        task.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Make GET /orders in checkout faster")
    );
    let context: Value = task.try_get("taskContext")?;
    assert_eq!(context["request"]["message"], json!(SLOW_REQUEST));
    // The request it was read from, read now as the person, and what OneUptime found in it.
    let items = context["request"]["context"]
        .as_array()
        .ok_or("no context")?;
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0]["type"], json!("Trace"));
    assert_eq!(items[0]["traceId"], json!(TRACE_ID));
    assert_eq!(items[1]["type"], json!("Note"));
    let note = items[1]["text"].as_str().unwrap_or_default();
    assert!(
        note.starts_with("Operation: GET /orders\nWindow: 2026-12-18T08:00:00.000Z to 2026-12-18T09:00:00.000Z\nSpans in the window: 1,234\np99: 2.4\u{a0}s\nSample trace: 4bf92f3577b34da6a3ce929d0e0e4736\n\nN+1 query: SELECT orders ran 40 times under GET /orders"),
        "{note}"
    );
    assert!(
        note.ends_with("Statement: SELECT * FROM orders WHERE id = ?"),
        "{note}"
    );
    assert!(h
        .traces
        .asked
        .lock()
        .iter()
        .all(|(who, trace)| who.as_deref() == Some(OWNER) && trace == TRACE_ID));

    // The finding links its fix, and offers nothing more.
    assert_eq!(
        h.finding(SLOW).await?,
        ("FixOpened".to_string(), Some(Uuid::parse_str(&task_id)?))
    );
    assert_eq!(h.suggestion(SLOW).await?["offer"], json!("None"));
    assert_eq!(
        h.refused(SLOW, json!({})).await?,
        TRACE_FIX_INSIGHT_HAS_FIX_MESSAGE
    );

    // Unlinked while the task still works (someone edited the finding): the task is its fix.
    h.execute(&format!(
        r#"UPDATE "AIInsight" SET "status" = 'ActionRequired', "fixAiRunId" = NULL WHERE "_id" = '{SLOW}'"#
    ))
    .await?;
    let in_progress = h.suggestion(SLOW).await?;
    assert_eq!(in_progress["offer"], json!("InProgress"), "{in_progress}");
    assert_eq!(in_progress["taskId"], json!(task_id));
    assert_eq!(
        h.refused(SLOW, json!({})).await?,
        TRACE_FIX_ALREADY_RUNNING_MESSAGE
    );
    assert_eq!(h.tasks().await?.len(), 1);

    // A finding the person closed.
    h.execute(&format!(
        r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = '{task_id}';
           UPDATE "AIInsight" SET "status" = 'Dismissed' WHERE "_id" = '{SLOW}'"#
    ))
    .await?;
    assert_eq!(h.suggestion(SLOW).await?["offer"], json!("None"));
    assert_eq!(
        h.refused(SLOW, json!({})).await?,
        TRACE_FIX_INSIGHT_CLOSED_MESSAGE
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finding_no_repository_holds_for_certain_asks_the_person_to_pick() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // The repositories the person may ask in, to pick from: not one OneUptime does not reach.
    let offered = h.suggestion(UNNAMED).await?;
    assert_eq!(
        offered,
        json!({
            "offer": "Act", "blocker": null, "repository": null,
            "repositories": [
                { "id": REPO_BILLING, "name": "billing" },
                { "id": REPO_CHECKOUT, "name": "checkout" },
            ],
            "taskId": null,
        })
    );
    assert_eq!(
        h.refused(UNNAMED, json!({})).await?,
        TRACE_FIX_PICK_REPOSITORY_MESSAGE
    );
    for picked in [REPO_ELSEWHERE.to_string(), Uuid::new_v4().to_string()] {
        assert_eq!(
            h.refused(UNNAMED, json!({ "repositoryId": picked }))
                .await?,
            TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE
        );
    }
    assert!(h.tasks().await?.is_empty());

    let (status, started) = h
        .fix(UNNAMED, json!({ "repositoryId": REPO_BILLING }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    assert_eq!(
        tasks[0]
            .try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_BILLING.to_string())
    );
    // Its trace's spans are gone: the note alone carries the evidence.
    let context: Value = tasks[0].try_get("taskContext")?;
    let items = context["request"]["context"]
        .as_array()
        .ok_or("no context")?;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["type"], json!("Note"));
    assert_eq!(h.finding(UNNAMED).await?.0, "FixOpened".to_string());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_stands_in_the_way_is_the_one_step_offered() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // Code's gate for the repository the fix would be asked in, in Code's words.
    h.execute(&format!(
        r#"DELETE FROM "LlmProvider" WHERE "projectId" = '{PROJ}'"#
    ))
    .await?;
    assert_eq!(
        h.suggestion(SLOW).await?,
        json!({
            "offer": "SetUp",
            "blocker": {
                "type": "NoLlmProvider", "message": CODE_FIX_NO_LLM_PROVIDER_DETAIL,
                "repositoryId": REPO_CHECKOUT,
            },
            "repository": null, "repositories": [], "taskId": null,
        })
    );
    assert_eq!(
        h.refused(SLOW, json!({})).await?,
        CODE_FIX_NO_LLM_PROVIDER_DETAIL
    );

    // No repository OneUptime reads: connecting one is the step.
    h.execute(&format!(
        r#"UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "projectId" = '{PROJ}'"#
    ))
    .await?;
    assert_eq!(
        h.suggestion(SLOW).await?,
        json!({
            "offer": "SetUp",
            "blocker": {
                "type": "RepositoryNotConnected",
                "message": TELEMETRY_AI_FIX_CONNECT_REPOSITORY_MESSAGE,
            },
            "repository": null, "repositories": [], "taskId": null,
        })
    );
    assert_eq!(
        h.refused(SLOW, json!({})).await?,
        TRACE_FIX_REPOSITORY_NOT_AVAILABLE_MESSAGE
    );

    // AI off: nothing is offered, and a click says why.
    h.execute(&format!(
        r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{PROJ}'"#
    ))
    .await?;
    assert_eq!(h.suggestion(SLOW).await?["offer"], json!("None"));
    assert_eq!(h.refused(SLOW, json!({})).await?, AI_DISABLED_MESSAGE);
    assert!(h.tasks().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finding_with_nothing_to_fix_by_offers_nothing_and_a_viewer_reads_no_finding(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let none = json!({
        "offer": "None", "blocker": null, "repository": null, "repositories": [], "taskId": null,
    });
    // No trace evidence to fix by.
    assert_eq!(h.suggestion(BARE).await?, none);
    assert_eq!(
        h.refused(BARE, json!({})).await?,
        TRACE_FIX_INSIGHT_NOT_FOUND_MESSAGE
    );
    // The Profiler's findings keep its own Fix with AI; a finding that is not there has none.
    for insight in [HOTSPOT.to_string(), Uuid::new_v4().to_string()] {
        assert_eq!(h.suggestion(&insight).await?, none);
        assert_eq!(
            h.refused(&insight, json!({})).await?,
            TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE
        );
    }
    // A metric finding filed with no evidence to fix by offers nothing.
    assert_eq!(h.suggestion(METRICS).await?, none);
    assert_eq!(
        h.refused(METRICS, json!({})).await?,
        METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE
    );
    // A log finding filed with no evidence to fix by offers nothing.
    assert_eq!(h.suggestion(LOGS).await?, none);
    assert_eq!(
        h.refused(LOGS, json!({})).await?,
        LOG_FIX_INSIGHT_NOT_FOUND_MESSAGE
    );

    // A viewer may not read the project's findings: both are refused, as Node's reads refused
    // them, and nothing is started.
    for path in ["/telemetry-ai/fix-suggestion", "/telemetry-ai/fix"] {
        let (status, refused) = h
            .call(path, &h.reader, json!({ "insightId": SLOW }))
            .await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{path}: {refused}"
        );
        assert!(
            refused["error"]
                .as_str()
                .is_some_and(|error| error.contains("permission to read AI insights")),
            "{path}: {refused}"
        );
    }
    assert!(h.tasks().await?.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_exception_finding_starts_the_exceptions_own_fix_and_links_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // The repository named like the service holds its code, as the exception page resolves
    // it: the fix is its own AI task, a fix while no verdict says otherwise.
    assert_eq!(
        h.suggestion(EXCEPTION).await?,
        json!({
            "offer": "Act", "blocker": null,
            "repository": { "id": REPO_CHECKOUT, "name": "acme/checkout" },
            "repositories": [], "taskId": null, "recipe": "FixException",
        })
    );
    // An expected error the users caused: better handling.
    assert_eq!(
        h.suggestion(RISING).await?["recipe"],
        json!("ImproveExceptionHandling")
    );

    let (status, started) = h.fix(EXCEPTION, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let task_id = started["taskId"].as_str().ok_or("no taskId")?.to_string();
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(task.try_get::<Uuid, _>("_id")?.to_string(), task_id);
    assert_eq!(
        task.try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("FixException")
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
        task.try_get::<Option<Uuid>, _>("triggeredByTelemetryExceptionId")?
            .map(|id| id.to_string()),
        Some(EXCEPTION_NEW.to_string())
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(EXCEPTION.to_string())
    );
    assert_eq!(
        h.finding(EXCEPTION).await?,
        ("FixOpened".to_string(), Some(Uuid::parse_str(&task_id)?))
    );

    // The rising exception's fix, in the repository the person picked: better handling.
    let (status, started) = h
        .fix(RISING, json!({ "repositoryId": REPO_BILLING }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 2);
    assert_eq!(
        tasks[1]
            .try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("ImproveExceptionHandling")
    );
    assert_eq!(
        tasks[1]
            .try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_BILLING.to_string())
    );

    // A fix of the exception asked on its own page is on its way: the finding links to it.
    h.execute(&format!(
        r#"UPDATE "AIInsight" SET "status" = 'ActionRequired', "fixAiRunId" = NULL WHERE "_id" = '{EXCEPTION}';
           UPDATE "AIRun" SET "triggeredByAiInsightId" = NULL WHERE "_id" = '{task_id}'"#
    ))
    .await?;
    let in_progress = h.suggestion(EXCEPTION).await?;
    assert_eq!(in_progress["offer"], json!("InProgress"), "{in_progress}");
    assert_eq!(in_progress["taskId"], json!(task_id));

    // A resolved exception has no fix to ask for.
    h.execute(&format!(
        r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = '{task_id}';
           UPDATE "TelemetryException" SET "isResolved" = true WHERE "_id" = '{EXCEPTION_NEW}'"#
    ))
    .await?;
    assert_eq!(h.suggestion(EXCEPTION).await?["offer"], json!("None"));
    assert_eq!(
        h.refused(EXCEPTION, json!({})).await?,
        EXCEPTION_FIX_EXCEPTION_CLOSED_MESSAGE
    );
    // A finding that names no exception is no exception finding to fix.
    h.execute(&format!(
        r#"UPDATE "AIInsight" SET "telemetryExceptionId" = NULL WHERE "_id" = '{EXCEPTION}'"#
    ))
    .await?;
    assert_eq!(h.suggestion(EXCEPTION).await?["offer"], json!("None"));
    assert_eq!(
        h.refused(EXCEPTION, json!({})).await?,
        EXCEPTION_FIX_INSIGHT_NOT_FOUND_MESSAGE
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_exception_whose_fix_cannot_run_yet_offers_the_step_in_the_way() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // The exception page's own checklist says what is missing.
    h.execute(&format!(
        r#"DELETE FROM "LlmProvider" WHERE "projectId" = '{PROJ}'"#
    ))
    .await?;
    assert_eq!(
        h.suggestion(EXCEPTION).await?,
        json!({
            "offer": "SetUp",
            "blocker": { "type": "NoLlmProvider", "message": CODE_FIX_NO_LLM_PROVIDER_DETAIL },
            "repository": null, "repositories": [], "taskId": null,
        })
    );
    let refused = h.refused(EXCEPTION, json!({})).await?;
    assert!(
        refused.starts_with("Cannot start the AI fix — missing prerequisites: LLM provider"),
        "{refused}"
    );
    assert!(h.tasks().await?.is_empty());
    // No repository connected: connecting one is the step.
    h.execute(&format!(
        r#"UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "projectId" = '{PROJ}'"#
    ))
    .await?;
    assert_eq!(
        h.suggestion(EXCEPTION).await?["blocker"]["type"],
        json!("RepositoryNotConnected")
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_services_missing_stack_traces_become_a_code_request_with_its_loudest_exception(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    assert_eq!(
        h.suggestion(NO_STACK_TRACES).await?,
        json!({
            "offer": "Act", "blocker": null,
            "repository": { "id": REPO_CHECKOUT, "name": "checkout" },
            "repositories": [], "taskId": null, "recipe": "CodeRequest",
        })
    );
    let (status, started) = h.fix(NO_STACK_TRACES, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(
        task.try_get::<Option<String>, _>("codeFixTaskType")?
            .as_deref(),
        Some("CodeRequest")
    );
    assert_eq!(
        task.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Record a stack trace with each exception in checkout")
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(NO_STACK_TRACES.to_string())
    );
    let context: Value = task.try_get("taskContext")?;
    let message = context["request"]["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("Record a stack trace with each exception in checkout\n\nIn the last day checkout recorded 1 exception, and it carried no stack trace. It has happened 900 times since it was first seen."),
        "{message}"
    );
    assert!(!message.contains("change nothing"), "{message}");
    // The loudest exception as OneUptime keeps it, and the note.
    let items = context["request"]["context"]
        .as_array()
        .ok_or("no context")?;
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0]["type"], json!("Exception"));
    assert_eq!(items[1]["type"], json!("Note"));
    assert!(items[1]["text"]
        .as_str()
        .unwrap_or_default()
        .starts_with("Window: 2026-12-17T09:00:00.000Z to 2026-12-18T09:00:00.000Z\n"));
    assert_eq!(h.finding(NO_STACK_TRACES).await?.0, "FixOpened".to_string());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_error_log_finding_becomes_a_code_request_with_its_pattern_never_a_line() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    assert_eq!(
        h.suggestion(ERROR_LOG).await?,
        json!({
            "offer": "Act", "blocker": null,
            "repository": { "id": REPO_CHECKOUT, "name": "checkout" },
            "repositories": [], "taskId": null,
        })
    );
    let (status, started) = h.fix(ERROR_LOG, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(
        task.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Fix why checkout logs \"payment <num> failed for order <uuid>\"")
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(ERROR_LOG.to_string())
    );
    let context: Value = task.try_get("taskContext")?;
    let message = context["request"]["message"].as_str().unwrap_or_default();
    assert!(
        message.starts_with("Fix why checkout logs \"payment <num> failed for order <uuid>\"\n\nOver the last hour it logged this error 340 times at Error: \"payment <num> failed for order <uuid>\". It was logged in 12 traces.\n\nFind the code that writes this log line"),
        "{message}"
    );
    assert!(!message.contains("change nothing"), "{message}");
    // A request that logged it, read now, and the pattern as a note - never a line.
    let items = context["request"]["context"]
        .as_array()
        .ok_or("no context")?;
    assert_eq!(items.len(), 2, "{items:?}");
    assert_eq!(items[0]["type"], json!("Trace"));
    assert_eq!(items[0]["traceId"], json!(TRACE_ID));
    let note = items[1]["text"].as_str().unwrap_or_default();
    assert!(
        note.starts_with("Message pattern: payment <num> failed for order <uuid>\nWords to search the code for: failed for order\n"),
        "{note}"
    );
    assert!(note.ends_with("Code: src/pay.ts:42 (charge)"), "{note}");
    assert_eq!(h.finding(ERROR_LOG).await?.0, "FixOpened".to_string());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_high_cardinality_metric_finding_becomes_a_code_request_in_the_service_s_repository(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // A metric names no code: the repository named like the service holds it.
    assert_eq!(
        h.suggestion(HIGH_CARDINALITY).await?,
        json!({
            "offer": "Act", "blocker": null,
            "repository": { "id": REPO_CHECKOUT, "name": "checkout" },
            "repositories": [], "taskId": null,
        })
    );
    let (status, started) = h.fix(HIGH_CARDINALITY, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let tasks = h.tasks().await?;
    assert_eq!(tasks.len(), 1);
    let task = &tasks[0];
    assert_eq!(
        task.try_get::<Option<String>, _>("title")?.as_deref(),
        Some("Stop recording user.id on http.client.duration in checkout")
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("codeRepositoryId")?
            .map(|id| id.to_string()),
        Some(REPO_CHECKOUT.to_string())
    );
    assert_eq!(
        task.try_get::<Option<Uuid>, _>("triggeredByAiInsightId")?
            .map(|id| id.to_string()),
        Some(HIGH_CARDINALITY.to_string())
    );
    let context: Value = task.try_get("taskContext")?;
    let message = context["request"]["message"].as_str().unwrap_or_default();
    assert_eq!(
        message,
        "Stop recording user.id on http.client.duration in checkout\n\nOver the last hour its attribute user.id took 12,000 different values, which look like numbers, such as IDs. Every value makes a series of its own, so the metric costs more to store and its charts and monitors slow down.\n\nFind where the code records this metric and stop putting user.id on it: drop it, or record a value with a few possible values in its place (a tier, a type or a region rather than an ID). If the value helps when debugging, put it on the span or the log line instead, where one value per request costs nothing. Keep the metric's name and its other attributes as they are, and update the tests that check its attributes."
    );
    // What OneUptime found, as a note: no trace to attach, no attribute's value.
    let items = context["request"]["context"]
        .as_array()
        .ok_or("no context")?;
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["type"], json!("Note"));
    assert_eq!(
        items[0]["text"],
        json!("Metric: http.client.duration\nUnit: ms\nWindow: 2026-12-18T08:00:00.000Z to 2026-12-18T09:00:00.000Z\nData points in the window: 50,000\nAttribute: user.id, 12,000 different values, which look like numbers, such as IDs\nAlso many values: order.id (4,000)")
    );
    assert_eq!(
        h.finding(HIGH_CARDINALITY).await?.0,
        "FixOpened".to_string()
    );
    // Asked for again: the finding has its fix.
    assert!(h
        .refused(HIGH_CARDINALITY, json!({}))
        .await?
        .contains("already"));
    Ok(())
}
