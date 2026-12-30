//! The OneUptime AI buttons of an exception's page and of the Exceptions page over live
//! PostgreSQL and ClickHouse, as the Dashboard calls them (`Components/Exceptions/
//! ExceptionSimilar.tsx`, `ExceptionAIAssistance.tsx`, `ExceptionAIExplanation.tsx` and
//! `ExceptionAIDigest.tsx`):
//! the body it sends, the keys it reads, and what an answer is made of - the exception's own
//! data in the prompt, no model asked where Node asks none, an AI Log row naming the
//! feature, another project's exception not found.
//!
//! The calls go through the real `AiService` over the project's rows, to a model that answers
//! as each test says and records what it was sent.
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

use crate::common::send_json_with_headers;
use async_trait::async_trait;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::Router;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::exception_fix::{
    ExceptionFixes, EXCEPTION_ARCHIVED_MESSAGE, EXCEPTION_FIX_NOT_ALLOWED_MESSAGE,
    EXCEPTION_HAS_OPEN_PULL_REQUEST_MESSAGE, EXCEPTION_RESOLVED_MESSAGE,
};
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_task::readiness::{CodeFixReadiness, REPOSITORY_FILES_NOT_READ_DETAIL};
use ou_ai::code_task::RepositoryReaders;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::service::NO_LLM_PROVIDER_MESSAGE;
use ou_ai::store::pg::PgAiStore;
use ou_ai::telemetry_ai::digest::EXCEPTION_DIGEST_FEATURE;
use ou_ai::telemetry_ai::explanation::EXCEPTION_EXPLANATION_FEATURE;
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
    AI_NO_EXPLANATION_MESSAGE, AI_NO_SUMMARY_MESSAGE,
};
use ou_analytics_api::AnalyticsApiState;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_code_host::hosts::http::{
    CodeHostHttpError, CodeHostHttpRequest, CodeHostHttpResponse, CodeHostTransport,
};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
    ServerProductsSource,
};
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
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
const CONNECTION: &str = "e1a10000-0000-4000-8000-0000000000f1";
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
    _clickhouse: Option<ou_testkit::TestClickHouseDatabase>,
    ch: ClickHouseClient,
    pool: PgPool,
    app: Router,
    model: Arc<Model>,
    bearer: String,
    resolver: Arc<InMemoryAuthResolver>,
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
                   $1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, 'OpenTelemetry', $1, $4, $5, $6,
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

/// The trace the exception's latest occurrence happened in.
const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
/// The trace of an older occurrence.
const OLD_TRACE: &str = "0af7651916cd43dd8448eb211c80319c";
/// An exception merged into the target: its group holds its fingerprint
/// ([`the_explanation_reads_the_latest_occurrence_of_an_exception_merged_into_it`]).
const MERGED: &str = "e1a10000-0000-4000-8000-0000000000c5";
const MERGED_FINGERPRINT: &str = "fingerprint-of-the-merged-exception";
/// The trace of the merged exception's occurrence, the newest of all.
const MERGED_TRACE: &str = "5b8efff798038103d269b633813fc60c";

/// What ClickHouse holds about the exception: its latest occurrence and an older one, the
/// spans and a log of the latest one's trace, a log of the older one's, its service's deploy
/// before it started, and another service's.
async fn seed_telemetry(clickhouse: &ClickHouseClient) -> TestResult {
    let now = Utc::now();
    let at = |seconds: i64| {
        (now - Duration::seconds(seconds))
            .format("%Y-%m-%d %H:%M:%S%.9f")
            .to_string()
    };
    let nanos = |seconds: i64| {
        (now - Duration::seconds(seconds))
            .timestamp_nanos_opt()
            .unwrap_or_default()
    };
    let created = now.format("%Y-%m-%d %H:%M:%S").to_string();
    let ndjson = |rows: Vec<Value>| {
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    let occurrence = |id: &str, seconds: i64, trace: &str, span: &str, release: &str| {
        json!({
            "_id": id,
            "projectId": PROJECT,
            "primaryEntityId": SVC_CHECKOUT,
            "primaryEntityType": "OpenTelemetry",
            "time": at(seconds),
            "timeUnixNano": nanos(seconds),
            "exceptionType": "TypeError",
            "message": "Cannot read properties of undefined (reading 'total')",
            "stackTrace": "TypeError: Cannot read properties of undefined (reading 'total')\n    at calcTotal (/app/src/checkout/cart.ts:42:11)",
            "fingerprint": TARGET,
            "traceId": trace,
            "spanId": span,
            "spanName": "POST /checkout",
            "release": release,
            "environment": "production",
            "duplicateOf": "",
            "attributes": {},
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": created,
        })
    };
    // The newest occurrence of all is of another fingerprint: the target's only once the
    // exception it is the fingerprint of is merged into it.
    let mut merged_occurrence = occurrence(
        "occurrence-merged",
        60,
        MERGED_TRACE,
        "53995c3f42cd8ad8",
        "v1.4.3",
    );
    merged_occurrence["fingerprint"] = json!(MERGED_FINGERPRINT);
    merged_occurrence["spanName"] = json!("POST /checkout/retry");
    clickhouse
        .insert_json_each_row_bytes(
            "ExceptionItemV3",
            ndjson(vec![
                occurrence(
                    "occurrence-latest",
                    600,
                    TRACE,
                    "b7ad6b7169203331",
                    "v1.4.2",
                ),
                occurrence(
                    "occurrence-older",
                    36_000,
                    OLD_TRACE,
                    "00f067aa0ba902b7",
                    "v1.4.1",
                ),
                merged_occurrence,
            ])
            .as_bytes(),
        )
        .await?;
    let span = |id: &str, span_id: &str, name: &str, status: i32, seconds: i64, duration: i64| {
        json!({
            "_id": id,
            "projectId": PROJECT,
            "primaryEntityId": SVC_CHECKOUT,
            "primaryEntityType": "OpenTelemetry",
            "startTime": at(seconds),
            "endTime": at(seconds),
            "startTimeUnixNano": nanos(seconds),
            "endTimeUnixNano": nanos(seconds),
            "durationUnixNano": duration,
            "traceId": TRACE,
            "spanId": span_id,
            "statusCode": status,
            "name": name,
            "kind": "SPAN_KIND_SERVER",
            "attributes": {
                "http.route": "/checkout",
                "http.request.method": "POST",
                "session.secret": "hunter2",
            },
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": created,
        })
    };
    clickhouse
        .insert_json_each_row_bytes(
            "SpanItemV3",
            ndjson(vec![
                span(
                    "span-checkout",
                    "b7ad6b7169203331",
                    "POST /checkout",
                    2,
                    601,
                    250_000_000,
                ),
                span(
                    "span-carts",
                    "5fb397be34d26b51",
                    "SELECT carts",
                    1,
                    600,
                    12_000_000,
                ),
            ])
            .as_bytes(),
        )
        .await?;
    let log = |id: &str, trace: &str, body: &str, seconds: i64| {
        json!({
            "_id": id,
            "projectId": PROJECT,
            "primaryEntityId": SVC_CHECKOUT,
            "primaryEntityType": "OpenTelemetry",
            "time": at(seconds),
            "timeUnixNano": nanos(seconds),
            "severityText": "ERROR",
            "severityNumber": 17,
            "body": body,
            "traceId": trace,
            "attributes": {},
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": created,
        })
    };
    clickhouse
        .insert_json_each_row_bytes(
            "LogItemV3",
            ndjson(vec![
                log(
                    "log-latest",
                    TRACE,
                    "cart lookup found no cart for the session",
                    600,
                ),
                log("log-older", OLD_TRACE, "a log of the older trace", 36_000),
                log(
                    "log-merged",
                    MERGED_TRACE,
                    "the retry found the cart gone",
                    60,
                ),
            ])
            .as_bytes(),
        )
        .await?;
    let change = |id: &str, service: &str, title: &str| {
        json!({
            "_id": id,
            "projectId": PROJECT,
            "primaryEntityId": service,
            "primaryEntityType": "OpenTelemetry",
            "time": at(4_200),
            "eventType": "deployment",
            "title": title,
            "attributes": {
                "service.version": "v1.4.2",
                "vcs.ref.head.revision": "abc1234def567890",
            },
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": created,
        })
    };
    clickhouse
        .insert_json_each_row_bytes(
            "ChangeEventV1",
            ndjson(vec![
                change("change-checkout", SVC_CHECKOUT, "Deploy checkout-api"),
                change("change-payments", SVC_PAYMENTS, "Deploy payments-api"),
            ])
            .as_bytes(),
        )
        .await?;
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

/// GitLab, where the checkout's code is in one repository with its code owners.
#[derive(Debug)]
struct GitLab;

#[async_trait]
impl CodeHostTransport for GitLab {
    async fn send(
        &self,
        request: CodeHostHttpRequest,
    ) -> Result<CodeHostHttpResponse, CodeHostHttpError> {
        let of_project = request
            .url
            .split("/projects/42/")
            .nth(1)
            .unwrap_or_default();
        let (status, body) = match of_project.split('?').next() {
            Some("repository/tree") => (
                200,
                json!([{ "path": "services/api/src/checkout/cart.ts", "type": "blob" }]),
            ),
            Some("repository/files/CODEOWNERS") => {
                let owners = "* @acme/shop\n/services/api/ @acme/payments @alice ops@example.com\n";
                let content = base64::engine::general_purpose::STANDARD.encode(owners);
                (200, json!({ "encoding": "base64", "content": content }))
            }
            _ => (404, json!({ "message": "404 Not Found" })),
        };
        Ok(CodeHostHttpResponse::new(
            status,
            body.to_string(),
            BTreeMap::new(),
        ))
    }
}

/// Connects `acme/services` on GitLab to the project.
async fn connect_gitlab(pool: &PgPool) -> TestResult {
    let connection = json!({
        "_id": CONNECTION,
        "projectId": PROJECT,
        "provider": "GitLab",
        "hostUrl": "https://gitlab.example.com",
        "credentials": json!({ "token": "a-token" }).to_string(),
        "isReachableFromServer": true,
    });
    // Its token is kept encrypted, as the service keeps it.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    service
        .create(
            find_table("CodeRepositoryConnection").ok_or("CodeRepositoryConnection")?,
            connection.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CodeRepository" (version, "projectId", name, slug, "organizationName",
                  "repositoryName", "repositoryHostedAt", "mainBranchName", "gitLabProjectId",
                  "codeRepositoryConnectionId")
           VALUES (1, $1::uuid, 'Services', 'services', 'acme', 'services', 'GitLab', 'main',
                   '42', $2::uuid)"#,
    )
    .bind(PROJECT)
    .bind(CONNECTION)
    .execute(pool)
    .await?;
    Ok(())
}

/// The routes over a database of their own, Exceptions switched on unless
/// `telemetry_ingestion_stopped`, the model answering `answers`.
async fn harness(
    answers: &[&str],
    telemetry_ingestion_stopped: bool,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    harness_reading(answers, telemetry_ingestion_stopped, None).await
}

/// [`harness`], with Exceptions on and a ClickHouse of its own holding the exception's
/// telemetry ([`seed_telemetry`]).
async fn telemetry_harness(
    answers: &[&str],
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((clickhouse_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(None);
    };
    seed_telemetry(&clickhouse).await?;
    harness_reading(answers, false, Some((clickhouse_db, clickhouse))).await
}

async fn harness_reading(
    answers: &[&str],
    telemetry_ingestion_stopped: bool,
    telemetry: Option<(ou_testkit::TestClickHouseDatabase, ClickHouseClient)>,
) -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    // The server's hooks of AIRun, as a fix's run is written through them: its task number,
    // and one fix of a problem at a time, under the project's fixes' lock.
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
    let mut readiness = CodeFixReadiness::new(
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        billing,
        false,
    );
    // What reads telemetry reads the project's code too: here what is on GitLab.
    if telemetry.is_some() {
        let hosts = CodeHosts::new(Arc::clone(&service), Arc::new(GitLab));
        let readers = RepositoryReaders::new(Arc::clone(&service)).with_code_hosts(hosts);
        readiness = readiness.with_readers(readers);
    }
    let readiness = Arc::new(readiness);
    let (resolver, bearer) = owner_resolver()?;
    let callers = Arc::new(AuthenticatedCallers::new(
        Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>,
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    let (clickhouse_db, clickhouse) = match telemetry {
        Some((clickhouse_db, clickhouse)) => (Some(clickhouse_db), clickhouse),
        // Nothing reads ClickHouse but an explanation.
        None => (
            None,
            ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?,
        ),
    };
    let analytics =
        Arc::new(AnalyticsApiState::new(clickhouse.clone(), callers).with_pg_pool(pool.clone()));
    let products = ServerProducts::new(Arc::clone(&service), "", telemetry_ingestion_stopped);
    let fixes = ExceptionFixes::new(
        Arc::clone(&service),
        pool.clone(),
        ai.clone(),
        Arc::clone(&readiness),
    );
    let state = TelemetryExceptionAiState::new(analytics, service, ai, products, readiness)
        .with_fixes(fixes);
    Ok(Some(Harness {
        _db: db,
        _clickhouse: clickhouse_db,
        ch: clickhouse,
        pool,
        app: build_telemetry_exception_ai_router(state),
        model,
        bearer,
        resolver,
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

    /// A request with a body: its status and its answer.
    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let headers = [
            ("authorization", self.bearer.as_str()),
            ("tenantid", PROJECT),
        ];
        let (status, _, answer) =
            send_json_with_headers(&self.app, Method::POST, path, &headers, Some(body)).await?;
        Ok((status, serde_json::from_str(&answer)?))
    }

    async fn json(
        &self,
        method: Method,
        path: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let (status, _, body) = self.call(method, path, None).await?;
        Ok((status, serde_json::from_str(&body)?))
    }

    /// The last line of `path`'s stream, as the Dashboard asks for it.
    async fn streamed(&self, path: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let (status, _, body) = self
            .call(
                Method::POST,
                path,
                Some("application/x-ndjson, application/json"),
            )
            .await?;
        if status != StatusCode::OK {
            return Err(format!("{path}: {status} {body}").into());
        }
        Ok(serde_json::from_str(
            body.lines().last().ok_or("no lines")?,
        )?)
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

/// Python writes the frame that threw last, so its traceback is compared, and told to the model,
/// by its end.
#[tokio::test]
async fn two_python_errors_of_one_function_are_similar_however_deep_it_was_called() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    for (id, message, caller) in [
        (TARGET, "the card was declined", "checkout"),
        (TWIN, "no rate for this currency", "renewal"),
    ] {
        let layers: String = (0..80)
            .map(|layer| {
                format!("  File \"/app/{caller}/layer_{layer}.py\", line {layer}, in call\n")
            })
            .collect();
        let traceback = format!(
            "Traceback (most recent call last):\n  File \"/app/main.py\", line 7, in <module>\n{layers}  File \"/app/orders/pay.py\", line 42, in charge\nPaymentError: {message}"
        );
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "message" = $2, "stackTrace" = $3
               WHERE "_id" = $1::uuid"#,
        )
        .bind(id)
        .bind(message)
        .bind(traceback)
        .execute(&h.pool)
        .await?;
    }
    let path = format!("/telemetry-exception/similar-ai-check/{TARGET}");
    let (status, answer) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let similar = answer["similar"].as_array().ok_or("similar")?;
    assert_eq!(similar.len(), 1, "{answer}");
    assert_eq!(similar[0]["telemetryExceptionId"], TWIN);
    assert_eq!(similar[0]["reason"], "same-code-location");
    let sent = h.model.sent();
    let prompt = sent[0].messages[1].content.as_str();
    let threw = "Top frames:\n- charge (/app/orders/pay.py:42)";
    assert_eq!(prompt.matches(threw).count(), 2, "{prompt}");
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
    let (status, answer) = h
        .json(
            Method::POST,
            &format!("/telemetry-exception/ai-explanation/{FOREIGN}"),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    assert_eq!(answer["error"], "Exception not found");
    assert!(h.model.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_ai_buttons_are_refused_with_ai_off() -> TestResult {
    let Some(h) = harness(&[DUPLICATE_ANSWER], false).await? else {
        return Ok(());
    };
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(PROJECT)
        .execute(&h.pool)
        .await?;
    for path in [
        format!("/telemetry-exception/similar-ai-check/{TARGET}"),
        format!("/telemetry-exception/ai-explanation/{TARGET}"),
        "/telemetry-exception/ai-digest".to_string(),
    ] {
        let (status, answer) = h.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
        assert_eq!(answer["error"], AI_DISABLED_MESSAGE, "{path}");
    }
    assert!(h.model.sent().is_empty());
    assert!(h.logged_features().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_ai_buttons_are_refused_with_exceptions_off() -> TestResult {
    let Some(off) = harness(&[DUPLICATE_ANSWER], true).await? else {
        return Ok(());
    };
    for path in [
        format!("/telemetry-exception/similar-ai-check/{TARGET}"),
        format!("/telemetry-exception/ai-explanation/{TARGET}"),
        "/telemetry-exception/ai-digest".to_string(),
        format!("/telemetry-exception/create-ai-agent-task/{TARGET}"),
    ] {
        let (status, answer) = off.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {answer}");
        assert_eq!(
            answer["error"],
            product_off_message(OffProduct {
                product: ProductKey::Exceptions,
                reason: ServerProductOffReason::TelemetryIngestionStopped,
            }),
            "{path}"
        );
    }
    assert!(off.model.sent().is_empty());
    let tasks: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "AIRun""#)
        .fetch_one(&off.pool)
        .await?;
    assert_eq!(tasks, 0);
    Ok(())
}

/// What the model explains the exception with: a frame of its stack trace, and one made up.
const EXPLANATION_ANSWER: &str = r#"{"summary": "calcTotal reads total of a cart that is not there.", "rootCause": "The cart lookup finds no cart for an expired session, and calcTotal reads total from it.", "suggestedFix": "Return early from calcTotal when the cart is missing.", "confidence": "high", "category": "code", "suspectFrames": [{"file": "/app/src/checkout/cart.ts", "line": 42, "function": "calcTotal"}, {"file": "/app/src/made/up.ts", "line": 7}], "nextSteps": ["Add a guard for a missing cart."]}"#;

#[tokio::test]
async fn the_explanation_is_written_from_the_exception_its_trace_its_logs_and_its_deploys(
) -> TestResult {
    let Some(h) = telemetry_harness(&[EXPLANATION_ANSWER, EXPLANATION_ANSWER]).await? else {
        return Ok(());
    };
    let path = format!("/telemetry-exception/ai-explanation/{TARGET}");
    let (status, answer) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // What the page reads (`readExceptionAIExplanation`): the frame the stack trace holds,
    // not the one made up.
    let explanation = &answer["explanation"];
    assert_eq!(
        explanation["summary"],
        "calcTotal reads total of a cart that is not there."
    );
    assert_eq!(explanation["confidence"], "high");
    assert_eq!(explanation["category"], "code");
    assert_eq!(
        explanation["suspectFrames"],
        json!([{"file": "/app/src/checkout/cart.ts", "line": 42, "function": "calcTotal"}])
    );
    assert_eq!(
        explanation["nextSteps"],
        json!(["Add a guard for a missing cart."])
    );
    let generated_at = answer["generatedAt"].as_str().ok_or("generatedAt")?;
    assert!(
        chrono::DateTime::parse_from_rfc3339(generated_at).is_ok(),
        "{generated_at}"
    );

    // The model read the exception, its service, the trace and the log of its latest
    // occurrence and its service's deploy - not the older trace, another service's deploy or
    // a span attribute it is not told.
    let sent = h.model.sent();
    assert_eq!(sent.len(), 1);
    let system = sent[0].messages[0].content.as_str();
    let prompt = sent[0].messages[1].content.as_str();
    assert!(system.contains(AI_CONTEXT), "{system}");
    for expected in [
        "TypeError",
        "calcTotal",
        "checkout-api",
        "POST /checkout",
        "SELECT carts",
        "http.route",
        "cart lookup found no cart for the session",
        "Deploy checkout-api",
        "abc1234def56",
    ] {
        assert!(
            prompt.contains(expected),
            "{expected} missing from {prompt}"
        );
    }
    for unexpected in [
        "hunter2",
        "Deploy payments-api",
        "a log of the older trace",
        // An occurrence of a fingerprint that is not the exception's.
        "v1.4.3",
        "the retry found the cart gone",
    ] {
        assert!(!prompt.contains(unexpected), "{unexpected} in {prompt}");
    }

    // The call is the project's, logged under the feature's name. Because trace, log, and deploy
    // evidence contributed to the explanation, it is not persisted to the shared row readable
    // by narrower ReadTelemetryException viewers.
    assert_eq!(
        h.logged_features().await?,
        vec![Some(EXCEPTION_EXPLANATION_FEATURE.to_string())]
    );
    let (kept, kept_at): (Option<String>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "aiExplanation"::text, "aiExplanationGeneratedAt"
           FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .fetch_one(&h.pool)
    .await?;
    assert!(
        kept.is_none() && kept_at.is_none(),
        "cross-signal explanation must not persist into shared TelemetryException.aiExplanation"
    );

    // Asked again as the Dashboard streams it: each step, then the result with the steps.
    let (status, _, body) = h
        .call(
            Method::POST,
            &path,
            Some("application/x-ndjson, application/json"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let last: Value = serde_json::from_str(body.lines().last().ok_or("no lines")?)?;
    assert_eq!(last["type"], "result", "{body}");
    assert_eq!(
        last["data"]["explanation"]["summary"],
        explanation["summary"]
    );
    assert_eq!(
        last["data"]["steps"],
        json!([
            {"id": "read_exception", "status": "done"},
            {"id": "read_latest_occurrence", "status": "done", "detail": {
                "serviceName": "checkout-api", "release": "v1.4.2", "hasTrace": true,
            }},
            {"id": "read_deploys", "status": "done", "detail": {"count": 1}},
            {"id": "read_trace", "status": "done", "detail": {"count": 2, "errorSpanCount": 1}},
            {"id": "read_logs", "status": "done", "detail": {"count": 1}},
            {"id": "write_explanation", "status": "done"},
        ])
    );
    assert_eq!(h.model.sent().len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_explanation_names_who_owns_the_files_by_the_repositories_its_reader_may_read(
) -> TestResult {
    let Some(h) = telemetry_harness(&[EXPLANATION_ANSWER, EXPLANATION_ANSWER]).await? else {
        return Ok(());
    };
    connect_gitlab(&h.pool).await?;
    let path = format!("/telemetry-exception/ai-explanation/{TARGET}");
    let reads = |permissions| {
        let access = UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        };
        h.resolver
            .set_user_tenant_permissions(OWNER, PROJECT, access, Vec::new());
    };
    let editor = [
        UserPermission::allow("ProjectMember"),
        UserPermission::allow("EditTelemetryException"),
    ];
    let owners = json!({
        "repositoryFullName": "acme/services",
        "codeOwnersPath": "CODEOWNERS",
        "owners": ["@acme/payments", "@alice", "ops@example.com"],
        "userHandles": ["@alice"],
        "teamHandles": ["@acme/payments"],
        "emails": ["ops@example.com"],
        "matchedFiles": [{
            "filePath": "services/api/src/checkout/cart.ts",
            "owners": ["@acme/payments", "@alice", "ops@example.com"],
        }],
    });
    for (permissions, named) in [
        (editor.to_vec(), Some(&owners)),
        (
            vec![
                editor[0].clone(),
                editor[1].clone(),
                UserPermission::block("ReadCodeRepository"),
            ],
            None,
        ),
    ] {
        reads(permissions);
        let (status, answer) = h.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["explanation"].get("codeOwners"), named, "{answer}");
        // Cross-signal / CODEOWNERS explanations are returned to the caller but never persisted
        // into the shared TelemetryException.aiExplanation column readable by narrower viewers.
        let kept: Option<Value> = sqlx::query_scalar(
            r#"SELECT "aiExplanation" FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
        )
        .bind(TARGET)
        .fetch_one(&h.pool)
        .await?;
        assert_eq!(kept, None);

        // The model is told the teams and the people, and no address.
        let sent = h.model.sent();
        let prompt = &sent.last().ok_or("no question")?.messages[1].content;
        let told = "\n\n## Code owners (from CODEOWNERS)\nRepository: acme/services (CODEOWNERS)\nOwning teams: @acme/payments\nOwning individuals: @alice\nMatched files:\n- services/api/src/checkout/cart.ts: @acme/payments, @alice";
        assert_eq!(prompt.contains(told), named.is_some(), "{prompt}");
        assert_eq!(prompt.contains("CODEOWNERS"), named.is_some(), "{prompt}");
        assert!(!prompt.contains("ops@example.com"), "{prompt}");
    }
    Ok(())
}

/// What the model sums the day up with: the two it was told of first, and one it was not.
const DIGEST_ANSWER: &str = r#"{"headline": "Checkout breaks on a missing cart total again.", "items": [{"ref": "E1", "summary": "The cart total error came back in checkout.", "priority": "high"}, {"ref": "E2", "summary": "Checkout reads total of a missing cart.", "priority": "high"}, {"ref": "E9", "summary": "Not one of them.", "priority": "low"}]}"#;

#[tokio::test]
async fn the_digest_sums_up_what_is_new_and_what_came_back_today() -> TestResult {
    let Some(h) = harness(&[DIGEST_ANSWER], false).await? else {
        return Ok(());
    };
    // The twin was resolved and came back two hours ago; the target and the loner are new.
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "firstSeenAt" = NOW() - INTERVAL '10 days', "regressedAt" = NOW() - INTERVAL '2 hours',
               "lastSeenInRelease" = 'v1.4.2'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(TWIN)
    .execute(&h.pool)
    .await?;
    let (status, answer) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // What the page reads: the digest, how many exceptions it covers, and when.
    assert_eq!(answer["exceptionCount"], 3, "{answer}");
    assert_eq!(answer["windowHours"], 24);
    let digest = &answer["digest"];
    assert_eq!(
        digest["headline"],
        "Checkout breaks on a missing cart total again."
    );
    let items = digest["items"].as_array().ok_or("items")?;
    let listed: Vec<(&str, &str, &str)> = items
        .iter()
        .filter_map(|item| {
            Some((
                item["telemetryExceptionId"].as_str()?,
                item["kind"].as_str()?,
                item["priority"].as_str()?,
            ))
        })
        .collect();
    assert_eq!(
        listed,
        vec![
            (TWIN, "regressed", "high"),
            (TARGET, "new", "high"),
            (LONER, "new", "medium"),
        ]
    );
    // The one the model left out keeps its message.
    assert_eq!(items[2]["summary"], "Card network refused the capture");

    // The model read the project's exceptions, where they happened, and the project's AI
    // context - nothing of the other project's.
    let sent = h.model.sent();
    assert_eq!(sent.len(), 1);
    let system = sent[0].messages[0].content.as_str();
    let prompt = sent[0].messages[1].content.as_str();
    assert!(system.contains(AI_CONTEXT), "{system}");
    for expected in [
        "## E1 (regressed",
        "## E2 (new)",
        "CaptureRefusedError",
        "Where: checkout-api",
        "Where: payments-api",
        "calcTotal",
    ] {
        assert!(
            prompt.contains(expected),
            "{expected} missing from {prompt}"
        );
    }
    assert_eq!(
        h.logged_features().await?,
        vec![Some(EXCEPTION_DIGEST_FEATURE.to_string())]
    );

    // Asked again with nothing changed: the same digest, and the model is not asked.
    let (status, again) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["digest"], answer["digest"]);
    assert_eq!(again["generatedAt"], answer["generatedAt"]);
    assert_eq!(h.model.sent().len(), 1);

    // As the Dashboard streams it: each step, then the result with the steps - the kept
    // digest, said to be kept.
    let streamed = h.streamed("/telemetry-exception/ai-digest").await?;
    assert_eq!(streamed["type"], "result", "{streamed}");
    let data = &streamed["data"];
    assert_eq!(data["digest"], answer["digest"]);
    assert_eq!(data["exceptionCount"], 3);
    assert_eq!(data["windowHours"], 24);
    assert_eq!(
        data["steps"],
        json!([
            {"id": "read_recent_exceptions", "status": "done", "detail": {
                "count": 3, "regressedCount": 1, "newCount": 2,
            }},
            {"id": "write_digest", "status": "done", "detail": {"fromCache": true}},
        ])
    );
    assert_eq!(h.model.sent().len(), 1);

    // Nothing new or back: no digest, and no model asked.
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "isResolved" = TRUE WHERE "projectId" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&h.pool)
    .await?;
    let (status, quiet) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::OK, "{quiet}");
    assert_eq!(quiet["digest"], Value::Null);
    assert_eq!(quiet["exceptionCount"], 0);
    let streamed = h.streamed("/telemetry-exception/ai-digest").await?;
    assert_eq!(streamed["data"]["digest"], Value::Null, "{streamed}");
    assert_eq!(
        streamed["data"]["steps"],
        json!([
            {"id": "read_recent_exceptions", "status": "done", "detail": {
                "count": 0, "regressedCount": 0, "newCount": 0,
            }},
            {"id": "write_digest", "status": "skipped"},
        ])
    );
    assert_eq!(h.model.sent().len(), 1);
    assert_eq!(h.logged_features().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_explanation_reads_the_latest_occurrence_of_an_exception_merged_into_it() -> TestResult
{
    let Some(h) = telemetry_harness(&[EXPLANATION_ANSWER]).await? else {
        return Ok(());
    };
    // Merged into the target: its occurrences count on the target.
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "primaryEntityId",
               "primaryEntityType", "fingerprint", "message", "exceptionType", "stackTrace",
               "occuranceCount", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived",
               "unhandled", "createdByActorType", "mergedIntoTelemetryExceptionId"
           ) VALUES (
               $1::uuid, NOW(), NOW(), 1, $2::uuid, $3::uuid, 'OpenTelemetry', $4,
               'Cannot read properties of undefined on retry', 'TypeError',
               'TypeError: Cannot read properties of undefined', 2, NOW(), NOW(),
               FALSE, FALSE, TRUE, 'System', $5::uuid
           )"#,
    )
    .bind(MERGED)
    .bind(PROJECT)
    .bind(SVC_CHECKOUT)
    .bind(MERGED_FINGERPRINT)
    .bind(TARGET)
    .execute(&h.pool)
    .await?;

    let streamed = h
        .streamed(&format!("/telemetry-exception/ai-explanation/{TARGET}"))
        .await?;
    assert_eq!(streamed["type"], "result", "{streamed}");
    // The latest occurrence is the merged exception's: its release, and its trace, which
    // holds one log and no span.
    assert_eq!(
        streamed["data"]["steps"],
        json!([
            {"id": "read_exception", "status": "done"},
            {"id": "read_latest_occurrence", "status": "done", "detail": {
                "serviceName": "checkout-api", "release": "v1.4.3", "hasTrace": true,
            }},
            {"id": "read_deploys", "status": "done", "detail": {"count": 1}},
            {"id": "read_trace", "status": "done", "detail": {"count": 0}},
            {"id": "read_logs", "status": "done", "detail": {"count": 1}},
            {"id": "write_explanation", "status": "done"},
        ])
    );
    let sent = h.model.sent();
    assert_eq!(sent.len(), 1);
    let prompt = sent[0].messages[1].content.as_str();
    for expected in [
        "Release: v1.4.3",
        "In span: POST /checkout/retry",
        "the retry found the cart gone",
    ] {
        assert!(
            prompt.contains(expected),
            "{expected} missing from {prompt}"
        );
    }
    assert!(
        !prompt.contains("cart lookup found no cart for the session"),
        "{prompt}"
    );
    Ok(())
}

/// What the model explains a minified error with: the line of source, and the line of the bundle.
const MINIFIED_ANSWER: &str = r#"{"summary": "onSelect reads owner of an item that is not there.", "rootCause": "Nothing was selected.", "suggestedFix": "Return early when there is no item.", "confidence": "high", "category": "code", "suspectFrames": [{"file": "src/latest.ts", "line": 6}, {"file": "https://shop.example.com/assets/main.abc123.js", "line": 1}], "nextSteps": []}"#;

/// An error of a web app: its page shows each frame as the source maps of its release name it,
/// and so does the explanation, whose "Where to look" names files that are there to open.
#[tokio::test]
async fn the_explanation_of_a_minified_error_names_the_files_of_its_source_maps() -> TestResult {
    let Some(h) = telemetry_harness(&[MINIFIED_ANSWER; 4]).await? else {
        return Ok(());
    };
    const BUNDLE: &str = "https://shop.example.com/assets/main.abc123.js";
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "stackTrace" = $2, "lastSeenInRelease" = 'v1.4.1', "firstSeenInRelease" = 'v1.4.0'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .bind(format!(
        "TypeError: item is undefined\n    at t.n ({BUNDLE}:1:46)"
    ))
    .execute(&h.pool)
    .await?;
    // A map of the same bundle for each release, naming a file of its own. The latest occurrence
    // was in v1.4.2.
    let releases = [
        ("v1.4.2", "latest"),
        ("v1.4.1", "last"),
        ("v1.4.0", "first"),
    ];
    for (release, file) in releases {
        let map = json!({
            "version": 3,
            "names": ["greet", "name", "onSelect"],
            "sources": [format!("webpack://my-app/./src/{file}.ts")],
            "mappings": "AAAgBA,oBACRC,yBAIQC,eACPF",
        })
        .to_string();
        sqlx::query(
            r#"INSERT INTO "TelemetrySourceMap" ("_id", "version", "projectId", "serviceId",
                "serviceVersion", "bundlePath", "content", "sizeInBytes")
            VALUES ($1, 1, $2::uuid, $3::uuid, $4, 'assets/main.abc123.js', $5, $6)"#,
        )
        .bind(uuid::Uuid::new_v4())
        .bind(PROJECT)
        .bind(SVC_CHECKOUT)
        .bind(release)
        .bind(&map)
        .bind(i32::try_from(map.len())?)
        .execute(&h.pool)
        .await?;
    }

    // Each release's map is used while no map of a release before it in the order is there, and
    // without any the trace is told as it was sent.
    let told_by = [
        (
            Some("src/latest.ts:6"),
            json!([{ "file": "src/latest.ts", "line": 6 }]),
        ),
        (Some("src/last.ts:6"), json!([])),
        (Some("src/first.ts:6"), json!([])),
        (None, json!([{ "file": BUNDLE, "line": 1 }])),
    ];
    for (at, (line, suspect_frames)) in told_by.into_iter().enumerate() {
        if let Some((before, _)) = at.checked_sub(1).and_then(|before| releases.get(before)) {
            sqlx::query(r#"DELETE FROM "TelemetrySourceMap" WHERE "serviceVersion" = $1"#)
                .bind(before)
                .execute(&h.pool)
                .await?;
        }
        let path = format!("/telemetry-exception/ai-explanation/{TARGET}");
        let (status, answer) = h.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let sent = h.model.sent();
        let prompt = sent.last().ok_or("no model was asked")?.messages[1]
            .content
            .as_str();
        match line {
            Some(line) => {
                assert!(prompt.contains(line), "{line} missing from {prompt}");
                assert!(!prompt.contains(BUNDLE), "the bundle is in {prompt}");
            }
            None => assert!(prompt.contains(BUNDLE), "no stack trace in {prompt}"),
        }
        assert_eq!(
            answer["explanation"]["suspectFrames"], suspect_frames,
            "{line:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn without_a_provider_the_ai_buttons_are_refused_before_a_model_is_asked() -> TestResult {
    let Some(h) = telemetry_harness(&[EXPLANATION_ANSWER, DIGEST_ANSWER]).await? else {
        return Ok(());
    };
    sqlx::query(r#"DELETE FROM "LlmProvider""#)
        .execute(&h.pool)
        .await?;
    for path in [
        format!("/telemetry-exception/ai-explanation/{TARGET}"),
        "/telemetry-exception/ai-digest".to_string(),
    ] {
        let (status, answer) = h.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
        assert_eq!(answer["error"], NO_LLM_PROVIDER_MESSAGE, "{path}");
    }
    assert!(h.model.sent().is_empty());
    assert!(h.logged_features().await?.is_empty());
    // Nothing is kept on the exception.
    let kept: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiExplanation"::text FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(kept, None);
    Ok(())
}

#[tokio::test]
async fn an_answer_that_holds_no_explanation_or_no_summary_is_refused_and_not_kept() -> TestResult {
    let Some(h) = telemetry_harness(&["I could not work it out.", "{\"items\": []}"]).await? else {
        return Ok(());
    };
    let (status, answer) = h
        .json(
            Method::POST,
            &format!("/telemetry-exception/ai-explanation/{TARGET}"),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], AI_NO_EXPLANATION_MESSAGE);
    let (status, answer) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], AI_NO_SUMMARY_MESSAGE);
    // Each was asked, and is logged as the call it was; nothing is kept.
    assert_eq!(h.model.sent().len(), 2);
    assert_eq!(
        h.logged_features().await?,
        vec![
            Some(EXCEPTION_EXPLANATION_FEATURE.to_string()),
            Some(EXCEPTION_DIGEST_FEATURE.to_string()),
        ]
    );
    let kept: Option<String> = sqlx::query_scalar(
        r#"SELECT "aiExplanation"::text FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(kept, None);
    Ok(())
}

#[tokio::test]
async fn someone_with_no_session_is_refused() -> TestResult {
    let Some(h) = harness(&[EXPLANATION_ANSWER, DIGEST_ANSWER], false).await? else {
        return Ok(());
    };
    for path in [
        format!("/telemetry-exception/ai-explanation/{TARGET}"),
        "/telemetry-exception/ai-digest".to_string(),
    ] {
        let (status, _, body) = send_json_with_headers(
            &h.app,
            Method::POST,
            &path,
            &[("tenantid", PROJECT)],
            Some(json!({})),
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}: {body}");
    }
    assert!(h.model.sent().is_empty());
    assert!(h.logged_features().await?.is_empty());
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

/// The run `id`, as its row has it.
async fn run_row(pool: &PgPool, id: &Value) -> Result<Value, Box<dyn std::error::Error>> {
    Ok(
        sqlx::query_scalar(r#"SELECT to_jsonb(run) FROM "AIRun" run WHERE "_id" = $1::uuid"#)
            .bind(id.as_str().ok_or("no run id")?)
            .fetch_one(pool)
            .await?,
    )
}

#[tokio::test]
async fn ai_is_put_to_work_on_an_exception_in_its_repository_once() -> TestResult {
    let Some(h) = harness(&[], false).await? else {
        return Ok(());
    };
    let task_of = |id: &str| format!("/telemetry-exception/create-ai-agent-task/{id}");
    sqlx::query(r#"UPDATE "TelemetryException" SET "aiFixDeclinedAt" = now()"#)
        .execute(&h.pool)
        .await?;

    // The kind of work that was picked, queued on the repository the exception's code is in.
    let regression_test = json!({ "taskType": "WriteRegressionTest" });
    let (status, test) = h.post(&task_of(TARGET), regression_test.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{test}");
    assert_eq!(test["aiAgentTaskId"], test["aiRunId"]);
    assert_eq!(test["taskType"], "WriteRegressionTest");
    let row = run_row(&h.pool, &test["aiRunId"]).await?;
    for (column, value) in [
        ("status", "Queued"),
        ("runType", "CodeFix"),
        ("codeFixTaskType", "WriteRegressionTest"),
        ("codeRepositoryId", REPO_CHECKOUT),
        ("triggeredByTelemetryExceptionId", TARGET),
        ("userId", OWNER),
        ("projectId", PROJECT),
    ] {
        assert_eq!(row[column], value, "{column}: {row}");
    }
    // Written through the hooks of AIRun, which number a code task, without waiting on the
    // lock the exception's own checks hold.
    assert!(row["taskNumber"].is_number(), "{row}");
    let (status, refusal) = h.post(&task_of(TARGET), regression_test).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refusal["error"],
        "OneUptime AI is already writing a regression test for this exception. Follow it in Code."
    );

    // A fix beside it is other work; asked by a person, it lets automatic fixes go on again.
    let (status, fix) = h.post(&task_of(TARGET), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{fix}");
    assert_eq!(fix["taskType"], "FixException");
    let is_declined: bool = sqlx::query_scalar(
        r#"SELECT "aiFixDeclinedAt" IS NOT NULL FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .fetch_one(&h.pool)
    .await?;
    assert!(!is_declined);

    // The same bug with another value in its message is the same work.
    let (status, refusal) = h.post(&task_of(TWIN), json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let similar = format!("A similar exception (same type and normalized message, exception {TARGET}) already has an AI agent task in progress or an open AI pull request. Review that pull request instead of opening another one for the same root cause.");
    assert_eq!(refusal["error"], similar);

    // Its page shows both, newest first, as they stand.
    let tasks = format!("/telemetry-exception/get-ai-agent-task/{TARGET}");
    let (status, shown) = h.json(Method::GET, &tasks).await?;
    assert_eq!(status, StatusCode::OK, "{shown}");
    assert_eq!(shown["hasActiveTask"], true);
    assert_eq!(shown["aiAgentTask"]["_id"], fix["aiRunId"]);
    assert_eq!(shown["aiAgentTasks"][1]["_id"], test["aiRunId"]);
    assert_eq!(shown["aiAgentTasks"][1]["taskType"], "WriteRegressionTest");
    assert_eq!(shown["aiAgentTasks"][1]["statusTitle"], "Queued");

    // Done, with its pull request open: still the same work, until it is merged or closed.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "AIRun" SET "status" = 'Completed';
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "aiRunId", "title", "pullRequestState")
           VALUES (gen_random_uuid(), 1, '{PROJECT}', '{}', 'Guard the cart', 'open');"#,
        fix["aiRunId"].as_str().unwrap_or_default()
    )))
    .execute(&h.pool)
    .await?;
    let (_, refusal) = h.post(&task_of(TARGET), json!({})).await?;
    assert_eq!(refusal["error"], EXCEPTION_HAS_OPEN_PULL_REQUEST_MESSAGE);
    let (_, refusal) = h.post(&task_of(TWIN), json!({})).await?;
    assert_eq!(refusal["error"], similar);
    let (_, shown) = h.json(Method::GET, &tasks).await?;
    assert_eq!(shown["hasActiveTask"], false);
    assert_eq!(shown["aiAgentTask"]["statusTitle"], "Completed");
    sqlx::query(r#"UPDATE "AIAgentTaskPullRequest" SET "pullRequestState" = 'closed'"#)
        .execute(&h.pool)
        .await?;
    let (status, twin) = h.post(&task_of(TWIN), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{twin}");
    Ok(())
}

#[tokio::test]
async fn ai_is_not_put_to_work_where_it_could_not_or_may_not() -> TestResult {
    let Some(h) = harness(&[], false).await? else {
        return Ok(());
    };
    let task_of = |id: &str| format!("/telemetry-exception/create-ai-agent-task/{id}");
    for (id, body, said) in [
        (FOREIGN, json!({}), "Telemetry Exception not found"),
        (TARGET, json!({ "taskType": "Anything" }), "Invalid taskType."),
        (
            TARGET,
            json!({ "taskType": "FixPerformance" }),
            "Task type \"FixPerformance\" is not user-triggerable yet. Supported task types: FixException, WriteRegressionTest, ImproveExceptionHandling.",
        ),
        // No repository is named as its service, and there are two.
        (
            LONER,
            json!({}),
            "Cannot start the AI fix — missing prerequisites: Repository resolved.",
        ),
    ] {
        let (status, refusal) = h.post(&task_of(id), body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{refusal}");
        assert_eq!(refusal["error"], said);
    }
    for (column, said) in [
        ("isResolved", EXCEPTION_RESOLVED_MESSAGE),
        ("isArchived", EXCEPTION_ARCHIVED_MESSAGE),
    ] {
        let set = |value: bool| {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "TelemetryException" SET "{column}" = {value}"#
            )))
            .execute(&h.pool)
        };
        set(true).await?;
        let (_, refusal) = h.post(&task_of(TARGET), json!({})).await?;
        assert_eq!(refusal["error"], said);
        set(false).await?;
    }
    // Someone who reads the exception and may not edit its repository.
    h.resolver.set_user_tenant_permissions(
        OWNER,
        PROJECT,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("Viewer")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let (status, refusal) = h.post(&task_of(TARGET), json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    assert_eq!(refusal["error"], EXCEPTION_FIX_NOT_ALLOWED_MESSAGE);
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = false"#)
        .execute(&h.pool)
        .await?;
    let (_, refusal) = h.post(&task_of(TARGET), json!({})).await?;
    assert_eq!(refusal["error"], AI_DISABLED_MESSAGE);
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(runs, 0);
    Ok(())
}

#[tokio::test]
async fn an_exception_with_no_trace_skips_reading_its_trace_and_logs() -> TestResult {
    let Some(h) = telemetry_harness(&[EXPLANATION_ANSWER]).await? else {
        return Ok(());
    };
    let path = format!("/telemetry-exception/ai-explanation/{LONER}");
    let (status, _, body) = h
        .call(
            Method::POST,
            &path,
            Some("application/x-ndjson, application/json"),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let last: Value = serde_json::from_str(body.lines().last().ok_or("no lines")?)?;
    assert_eq!(last["type"], "result", "{body}");
    assert_eq!(
        last["data"]["steps"],
        json!([
            {"id": "read_exception", "status": "done"},
            {"id": "read_latest_occurrence", "status": "done", "detail": {
                "serviceName": "payments-api", "hasTrace": false,
            }},
            {"id": "read_deploys", "status": "done", "detail": {"count": 1}},
            {"id": "read_trace", "status": "skipped", "detail": {"hasTrace": false}},
            {"id": "read_logs", "status": "skipped", "detail": {"hasTrace": false}},
            {"id": "write_explanation", "status": "done"},
        ])
    );
    Ok(())
}

#[tokio::test]
async fn ai_explanation_requires_edit_permission_scopes_trace_to_service_and_isolates_digest_cache(
) -> TestResult {
    let Some(h) = telemetry_harness(&[
        EXPLANATION_ANSWER,
        EXPLANATION_ANSWER,
        DIGEST_ANSWER,
        DIGEST_ANSWER,
    ])
    .await?
    else {
        return Ok(());
    };
    let path = format!("/telemetry-exception/ai-explanation/{TARGET}");
    let set_perms = |permissions: Vec<UserPermission>| {
        h.resolver.set_user_tenant_permissions(
            OWNER,
            PROJECT,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
    };

    // 1. Read-only roles (Viewer, ProjectMember without EditTelemetryException, ReadTelemetryException)
    //    are refused 403 before spending LLM calls or mutating the row.
    for perms in [
        vec![UserPermission::allow("Viewer")],
        vec![UserPermission::allow("ProjectMember")],
        vec![UserPermission::allow("ReadTelemetryException")],
    ] {
        set_perms(perms);
        let (status, answer) = h.json(Method::POST, &path).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    }
    assert!(h.model.sent().is_empty());

    // 2. Spans and logs from ANOTHER service sharing the same traceId are excluded from the prompt.
    set_perms(vec![UserPermission::allow("ProjectOwner")]);
    let now = Utc::now().format("%Y-%m-%d %H:%M:%S%.9f").to_string();
    let created = Utc::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let other_span = json!({
        "_id": "span-other-svc",
        "createdAt": created,
        "projectId": PROJECT,
        "primaryEntityId": SVC_PAYMENTS,
        "primaryEntityType": "Service",
        "traceId": "trace-latest",
        "spanId": "span-foreign-svc",
        "name": "SECRET_PAYMENTS_SPAN_OP",
        "kind": "SPAN_KIND_INTERNAL",
        "statusCode": 1,
        "startTime": now,
        "durationUnixNano": 1_000_000,
        "attributes": {},
        "attributeKeys": [],
        "retentionDate": "2099-01-01 00:00:00",
    });
    h.ch.insert_json_each_row_bytes("SpanItemV3", format!("{other_span}\n").as_bytes())
        .await?;
    let other_log = json!({
        "_id": "log-other-svc",
        "createdAt": created,
        "projectId": PROJECT,
        "primaryEntityId": SVC_PAYMENTS,
        "primaryEntityType": "Service",
        "traceId": "trace-latest",
        "time": now,
        "timeUnixNano": Utc::now().timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
        "severityText": "ERROR",
        "severityNumber": 17,
        "body": "SECRET_PAYMENTS_TRACE_LOG",
        "attributes": {},
        "attributeKeys": [],
        "retentionDate": "2099-01-01 00:00:00",
    });
    h.ch.insert_json_each_row_bytes("LogItemV3", format!("{other_log}\n").as_bytes())
        .await?;

    let (status, answer) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let prompt = &h.model.sent()[0].messages[1].content;
    assert!(!prompt.contains("SECRET_PAYMENTS_SPAN_OP"), "{prompt}");
    assert!(!prompt.contains("SECRET_PAYMENTS_TRACE_LOG"), "{prompt}");

    // 3. When an editor only has exception-scoped access (no spans, logs, deploys, or CODEOWNERS),
    //    the explanation IS safely persisted to TelemetryException.aiExplanation.
    set_perms(vec![
        UserPermission::allow("ReadTelemetryException"),
        UserPermission::allow("EditTelemetryException"),
    ]);
    let (status, exc_only) = h.json(Method::POST, &path).await?;
    assert_eq!(status, StatusCode::OK, "{exc_only}");
    let kept: Option<Value> = sqlx::query_scalar(
        r#"SELECT "aiExplanation" FROM "TelemetryException" WHERE "_id" = $1::uuid"#,
    )
    .bind(TARGET)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(kept, Some(exc_only["explanation"].clone()));

    // 4. ai-digest cache key isolates callers who can read service names from those who cannot.
    set_perms(vec![UserPermission::allow("ProjectOwner")]);
    let (status, with_svc) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::OK, "{with_svc}");
    assert_eq!(h.model.sent().len(), 3);

    set_perms(vec![UserPermission::allow("ReadTelemetryException")]);
    let (status, without_svc) = h
        .json(Method::POST, "/telemetry-exception/ai-digest")
        .await?;
    assert_eq!(status, StatusCode::OK, "{without_svc}");
    assert_eq!(
        h.model.sent().len(),
        4,
        "caller without ReadTelemetryService must not hit cached digest containing service names"
    );
    let no_svc_prompt = &h.model.sent()[3].messages[1].content;
    assert!(
        !no_svc_prompt.contains("Where: checkout-api"),
        "{no_svc_prompt}"
    );
    Ok(())
}
