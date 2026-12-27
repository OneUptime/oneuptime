//! The pull requests OneUptime AI opens on its own for what a telemetry product's AI found
//! (#14466 finding 6, Node's `TelemetryAiRouting` and each lane's `start`), over live
//! PostgreSQL: with a product's "Open pull requests automatically" on, its open findings get
//! the fix its AI rules let open without asking - a request in Code for a slow operation, a
//! service's missing stack traces and slow code in a profile, the exception's own AI task for a
//! new or rising exception once its investigation's verdict is in - as OneUptime's own task, in
//! a repository the rules allow, with the rules' LLM provider, linked to the finding. Checked by
//! the runs written and the findings that link them; and by what opens nothing: a product whose
//! switch is off, a rule that asks first, a fix that waits for its verdict, and the day's five.
//! And AI Insights' own (`InsightFixRouting`): a code fault's exception fix and a latency
//! regression's performance fix, while "Open a fix pull request when an insight points at your
//! code" is on and the product the finding belongs to does not fix its own.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{Duration, Utc};
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::exception_fix::ExceptionFixes;
use ou_ai::code_fix::insight_fix_routing::{route_new_latency_fix, start_waiting_code_fault_fixes};
use ou_ai::code_fix::telemetry_ai_routing::{start_waiting_fixes, FixSweep};
use ou_ai::code_task::readiness::CodeFixReadiness;
use ou_ai::code_task::telemetry::{LogLine, LogSearch, TelemetryReads, TraceSpan};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::insight_scan::turns::{turn_of, PastGate, StillFound, Turns};
use ou_ai::store::pg::PgAiStore;
use ou_ai::telemetry_ai::lanes::TelemetryAiLane;
use ou_ai::usage::AiUsage;
use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState};
use ou_cache::LocalCacheBackend;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::held_level::{free, hold, take_away};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Failure = Box<dyn std::error::Error>;

const PROJ: &str = "7f1f0000-0000-4000-8000-000000000001";
const REPO_CHECKOUT: &str = "7f1f0000-0000-4000-8000-0000000000b1";
const REPO_BILLING: &str = "7f1f0000-0000-4000-8000-0000000000b2";
const RUNNER: &str = "7f1f0000-0000-4000-8000-0000000000c1";
const SERVICE: &str = "7f1f0000-0000-4000-8000-0000000000d1";
const RULES_MODEL: &str = "7f1f0000-0000-4000-8000-0000000000d2";
const PROFILES_RULE: &str = "7f1f0000-0000-4000-8000-0000000000a2";
const SLOW: &str = "7f1f0000-0000-4000-8000-0000000000e1";
const FAILING: &str = "7f1f0000-0000-4000-8000-0000000000e2";
const ERROR_LOG: &str = "7f1f0000-0000-4000-8000-0000000000e3";
const HIGH_CARDINALITY: &str = "7f1f0000-0000-4000-8000-0000000000e4";
const NEW_EXCEPTION: &str = "7f1f0000-0000-4000-8000-0000000000e5";
const RISING: &str = "7f1f0000-0000-4000-8000-0000000000e6";
const NO_STACK_TRACES: &str = "7f1f0000-0000-4000-8000-0000000000e7";
const HOTSPOT: &str = "7f1f0000-0000-4000-8000-0000000000e8";
const SLOWER: &str = "7f1f0000-0000-4000-8000-0000000000e9";
const EXCEPTION_NEW: &str = "7f1f0000-0000-4000-8000-0000000000f1";
const EXCEPTION_RISING: &str = "7f1f0000-0000-4000-8000-0000000000f2";
const TRACE_ID: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const ENCRYPTION_SECRET: &str = "automatic-fix-encryption";
const RUNNER_KEY: &str = "automatic-fix-runner-key-0123456789";
const PROFILE_START: &str = "2026-12-18T08:00:00.000Z";
const PROFILE_END: &str = "2026-12-18T09:00:00.000Z";

/// What a task reads as OneUptime: the slow request's spans, and the profile of `parse`.
#[derive(Debug, Default)]
struct Telemetry {
    asked: parking_lot::Mutex<Vec<(bool, String)>>,
}

#[async_trait::async_trait]
impl TelemetryReads for Telemetry {
    async fn trace_spans(
        &self,
        props: &InteractionProps,
        _project_id: Uuid,
        trace_id: &str,
        _limit: u32,
    ) -> Result<Vec<TraceSpan>, DbError> {
        self.asked
            .lock()
            .push((props.is_root, format!("trace {trace_id}")));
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

    async fn profile_types(
        &self,
        _props: &InteractionProps,
        _project_id: Uuid,
        _body: &Value,
    ) -> Result<Value, DbError> {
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
        self.asked
            .lock()
            .push((props.is_root, format!("profile {}", body["functionName"])));
        Ok(json!({
            "functionName": "parse", "fileName": "", "lineNumber": 12,
            "selfValue": 10_000_000, "totalValue": 100_000_000, "sampleCount": 40,
            "windowTotal": 400_000_000, "windowSampleCount": 160, "truncated": false,
            "callees": { "functionName": "parse", "fileName": "", "selfValue": 10_000_000, "totalValue": 100_000_000, "children": [] },
            "callers": { "children": [] },
        }))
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

/// A slow operation's evidence, as the Traces lane keeps it.
fn slow_evidence(operation: &str) -> Value {
    json!({ "trace": {
        "serviceId": SERVICE, "kind": "Slow", "operationName": operation,
        "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
        "spanCount": 1234, "p50Ms": 180, "p99Ms": 2400,
        "sampleTraceId": TRACE_ID, "sampleSpanId": "root", "sampleDurationMs": 2000,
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
    code: Arc<CodeTaskApiState>,
}

async fn seed(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt(RUNNER_KEY, ENCRYPTION_SECRET);
    // Every product's problems are looked for; all but Logs open their pull requests on their
    // own.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi",
               "enableProfileInsights", "enableTraceInsights", "enableExceptionInsights",
               "enableLogInsights", "enableMetricInsights",
               "enableAutomaticProfileRemediation", "enableAutomaticTraceRemediation",
               "enableAutomaticExceptionRemediation", "enableAutomaticLogRemediation",
               "enableAutomaticMetricRemediation", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Auto Co', 'auto-co', '4242', true, true, true, true, true, true,
               true, true, true, false, true, 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Own model', 'own-model-auto-fix', 'OpenAI', 'gpt-4o-mini', true),
                  ('{RULES_MODEL}', 1, '{PROJ}', 'Rules model', 'rules-model-auto-fix', 'OpenAI', 'gpt-4o', false);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'CI Runner', 'ci-runner-auto-fix', '{runner_key}', false, false, true, true, now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "runnerId", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_CHECKOUT}', '{PROJ}', 'checkout', 'checkout-auto-fix', 'acme', 'checkout', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now()),
                  ('{REPO_BILLING}', '{PROJ}', 'billing', 'billing-auto-fix', 'acme', 'billing', 'GitHub', '4242', 'main', '{RUNNER}', 1, now(), now());
           INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ('{SERVICE}', 1, '{PROJ}', 'checkout', 'checkout-service-auto-fix');"#
    )))
    .execute(pool)
    .await?;
    // Metrics' rule asks before fixing; Profiles' fixes without asking, in billing alone, with
    // its own model.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", investigates, fixes, "executionMode")
           VALUES ('7f1f0000-0000-4000-8000-0000000000a1', 1, '{PROJ}', 'Metrics ask', 'Metric', TRUE, TRUE, 'Suggest');
           INSERT INTO "AutoRemediationRule" ("_id", version, "projectId", name, "triggerEntityType", investigates, fixes, "executionMode", "llmProviderId")
           VALUES ('{PROFILES_RULE}', 1, '{PROJ}', 'Profiles fix', 'Profile', FALSE, TRUE, 'FullAuto', '{RULES_MODEL}');
           INSERT INTO "AutoRemediationRuleCodeRepository" ("autoRemediationRuleId", "codeRepositoryId")
           VALUES ('{PROFILES_RULE}', '{REPO_BILLING}');"#
    )))
    .execute(pool)
    .await?;
    for (id, insight_type, severity, evidence) in [
        (
            SLOW,
            "TraceSlowOperation",
            "High",
            slow_evidence("GET /orders"),
        ),
        // A failing operation's pull request waits for the investigation's verdict.
        (
            FAILING,
            "TraceFailingOperation",
            "High",
            slow_evidence("POST /pay"),
        ),
        (
            ERROR_LOG,
            "LogErrorPattern",
            "Medium",
            json!({ "log": {
                "serviceId": SERVICE, "kind": "Error",
                "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
                "logCount": 1200, "errorLogCount": 400, "pattern": "payment <num> failed",
                "patternCount": 340, "severities": ["Error"], "searchText": "failed",
                "traceCount": 12, "sampleTraceIds": [TRACE_ID], "codeLocations": [],
            } }),
        ),
        (
            HIGH_CARDINALITY,
            "MetricHighCardinality",
            "Low",
            json!({ "metric": {
                "serviceId": SERVICE, "kind": "HighCardinality", "shape": "Attribute",
                "windowStartTime": "2026-12-18T08:00:00.000Z", "windowEndTime": "2026-12-18T09:00:00.000Z",
                "metricName": "http.client.duration", "unit": "ms", "dataPointCount": 50000,
                "attributeKey": "user.id", "attributeValueCount": 12000, "valueShape": "Number",
                "otherAttributes": [],
            } }),
        ),
        (NEW_EXCEPTION, "NewException", "High", json!({})),
        (RISING, "ExceptionSpike", "Medium", json!({})),
        (
            NO_STACK_TRACES,
            "ExceptionMissingStackTrace",
            "Low",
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
        (
            HOTSPOT,
            "ProfileHotspot",
            "Low",
            json!({ "profile": {
                "serviceId": SERVICE, "functionName": "parse", "fileName": "", "lineNumber": 12,
                "profileType": "cpu", "category": "cpu", "reason": "Hot", "ownShare": 50,
                "functionSampleCount": 40, "windowSampleCount": 160,
                "windowStartTime": PROFILE_START, "windowEndTime": PROFILE_END,
                "callers": [], "callees": [],
            } }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "serviceName",
                   "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
               VALUES ($1::uuid, 1, $2::uuid, $3,
                   CASE WHEN $4 = 'Low' THEN 'Detected' ELSE 'ActionRequired' END, $4, $1,
                   'A finding', 'Its detail', 'checkout', $5::uuid, $6,
                   now() - interval '10 minutes', now())"#,
        )
        .bind(id)
        .bind(PROJ)
        .bind(insight_type)
        .bind(severity)
        .bind(SERVICE)
        .bind(evidence)
        .execute(pool)
        .await?;
    }
    // A new exception the investigation found the code at fault for, and a rising one it found
    // to be the users' bad input: both raised in the service's own code.
    for (exception, insight, message, classification) in [
        (
            EXCEPTION_NEW,
            NEW_EXCEPTION,
            "order not found",
            "code-fault",
        ),
        (EXCEPTION_RISING, RISING, "coupon expired", "user-error"),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId",
                   "message", "exceptionType", "stackTrace", "fingerprint", "occuranceCount",
                   "firstSeenAt", "lastSeenAt", "isResolved")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, 'NotFoundError',
                   'NotFoundError: ' || $4 || '
    at findOrder (/app/src/orders.ts:42:7)',
                   $1, 120, now() - interval '1 day', now(), false)"#,
        )
        .bind(exception)
        .bind(PROJ)
        .bind(SERVICE)
        .bind(message)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"UPDATE "AIInsight" SET "telemetryExceptionId" = $2::uuid, "classification" = $3,
                   "triageCompletedAt" = now()
               WHERE "_id" = $1::uuid"#,
        )
        .bind(insight)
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
    let auth = Arc::new(InMemoryAuthResolver::new("automatic-fix-secret"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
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
    let code = CodeTaskApiState::new(
        auth,
        service,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    )
    .with_telemetry(Arc::new(Telemetry::default()) as Arc<dyn TelemetryReads>)
    .with_exception_fixes(fixes);
    Ok(Some(Harness {
        _db: db,
        pool,
        code: Arc::new(code),
    }))
}

/// The run that is a finding's fix, as Code and the finding read it.
#[derive(Debug, PartialEq, Eq)]
struct Fix {
    task_type: String,
    repository: String,
    is_oneuptimes: bool,
    llm_provider: Option<String>,
    title: Option<String>,
    status: String,
    linked: bool,
}

impl Harness {
    async fn fix_of(&self, insight: &str) -> Result<Option<Fix>, Failure> {
        let row = sqlx::query(
            r#"SELECT r."codeFixTaskType", r."codeRepositoryId"::text AS repository,
                      r."userId" IS NULL AS "isOneUptimes", r."llmProviderId"::text AS provider,
                      r.title, i.status::text AS status, i."fixAiRunId" = r."_id" AS linked
                 FROM "AIRun" r JOIN "AIInsight" i ON i."_id" = r."triggeredByAiInsightId"
                WHERE r."triggeredByAiInsightId" = $1::uuid AND r."runType" = 'CodeFix'"#,
        )
        .bind(insight)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(Fix {
            task_type: row.try_get("codeFixTaskType")?,
            repository: row.try_get("repository")?,
            is_oneuptimes: row.try_get("isOneUptimes")?,
            llm_provider: row.try_get("provider")?,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            linked: row.try_get::<Option<bool>, _>("linked")?.unwrap_or(false),
        }))
    }

    async fn status_of(&self, insight: &str) -> Result<String, Failure> {
        Ok(
            sqlx::query_scalar(r#"SELECT status::text FROM "AIInsight" WHERE "_id" = $1::uuid"#)
                .bind(insight)
                .fetch_one(&self.pool)
                .await?,
        )
    }

    async fn sweep(&self) -> Result<FixSweep, Failure> {
        self.sweep_with_time(true).await
    }

    /// A look that is stopped at once, unless it `has_time`.
    async fn sweep_with_time(&self, has_time: bool) -> Result<FixSweep, Failure> {
        self.sweep_after(&StillFound::default(), has_time).await
    }

    /// After looks that left `still_found`.
    async fn sweep_after(
        &self,
        still_found: &StillFound,
        has_time: bool,
    ) -> Result<FixSweep, Failure> {
        let project = Uuid::parse_str(PROJ)?;
        // Every product's look is due.
        Ok(start_waiting_fixes(&self.code, project, still_found, &|_| true, &|| !has_time).await?)
    }

    /// `count` failing operations more, worse than all the seed has, that wait for their verdict.
    async fn many_waiting_for_their_verdict(&self, count: i32) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "AIInsight" ("version", "projectId", "insightType", "status",
                   "severity", "fingerprint", "title", "detailMarkdown", "serviceName",
                   "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
               SELECT 1, $1::uuid, 'TraceFailingOperation', 'ActionRequired', 'Critical',
                      'waiting-' || n, 'A finding', 'Its detail', 'checkout', $2::uuid, $3,
                      now() - interval '10 minutes', now()
                 FROM generate_series(1, $4) AS n"#,
        )
        .bind(PROJ)
        .bind(SERVICE)
        .bind(slow_evidence("POST /pay"))
        .bind(count)
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

#[tokio::test]
async fn a_problem_that_gets_no_pull_request_now_stands_in_front_of_no_other() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // More than one statement reads.
    h.many_waiting_for_their_verdict(120).await?;

    // A look without time opens nothing and leaves everything to the next one.
    let stopped = h.sweep_with_time(false).await?;
    assert_eq!(stopped, FixSweep::default());
    assert_eq!(h.status_of(SLOW).await?, "ActionRequired");

    // The next one comes to the slow operation behind them, and to the other products.
    let sweep = h.sweep().await?;
    assert_eq!(sweep.waiting_for_verdict, 121, "{sweep:?}");
    assert_eq!(sweep.fixes_started, 5, "{sweep:?}");
    assert!(h.fix_of(SLOW).await?.is_some_and(|fix| fix.linked));
    Ok(())
}

/// What is still found after five hourly looks, of which only the first read what takes `turn`.
async fn left_waiting(lane: TelemetryAiLane, turn: &str) -> Result<StillFound, Failure> {
    let gates = [PastGate {
        services: vec![turn.to_string(), "another".to_string()],
        reads: 1,
    }];
    let mut turns = Turns::new(lane);
    let mut read = HashMap::from([(turn.to_string(), true)]);
    for hours_ago in (1..=5).rev() {
        turns.note(
            Utc::now() - Duration::hours(hours_ago),
            &gates,
            &read,
            false,
        );
        read = HashMap::from([("another".to_string(), true)]);
    }
    let cache = LocalCacheBackend::new(10);
    let project = Uuid::parse_str(PROJ)?;
    turns.keep(&cache, project).await;
    Ok(StillFound::load(&cache, project).await)
}

/// What was found five hours ago is taken for gone, but not where the looks since then left the
/// service waiting for its turn.
#[tokio::test]
async fn a_problem_in_a_service_that_waits_for_its_turn_gets_its_pull_request() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "AIInsight" SET "lastSeenAt" = now() - interval '5 hours'"#)
        .execute(&h.pool)
        .await?;
    let sweep = h.sweep().await?;
    assert_eq!(sweep, FixSweep::default());

    let still_found = left_waiting(TelemetryAiLane::Trace, SERVICE).await?;
    // Of the traces' problems: the slow operation has its pull request, and the failing one
    // waits for its verdict.
    let sweep = h.sweep_after(&still_found, true).await?;
    assert_eq!(sweep.fixes_started, 1, "{sweep:?}");
    assert_eq!(sweep.waiting_for_verdict, 1, "{sweep:?}");
    assert!(h.fix_of(SLOW).await?.is_some_and(|fix| fix.linked));
    Ok(())
}

/// Of a service's metrics each takes its own turn: what waits is the metric, whatever ID its name
/// has now. The names of all metrics are read on every look: a finding about them waits for none.
#[tokio::test]
async fn a_problem_of_a_metric_that_waits_for_its_turn_gets_its_pull_request() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "AIInsight" SET "lastSeenAt" = now() - interval '5 hours'"#)
        .execute(&h.pool)
        .await?;
    sqlx::query(
        r#"UPDATE "AutoRemediationRule" SET "executionMode" = 'FullAuto'
            WHERE "triggerEntityType" = 'Metric'"#,
    )
    .execute(&h.pool)
    .await?;
    for (metric, waits, fixes) in [
        (None, None, 0),
        (Some("Shop.1041.duration"), None, 0),
        (Some("Shop.1041.duration"), Some("shop.duration"), 0),
        (Some("Shop.1041.duration"), Some("shop.2077.duration"), 1),
    ] {
        sqlx::query(r#"UPDATE "AIInsight" SET "metricName" = $2 WHERE "_id" = $1::uuid"#)
            .bind(HIGH_CARDINALITY)
            .bind(metric)
            .execute(&h.pool)
            .await?;
        let turn = turn_of(SERVICE, waits);
        let still_found = left_waiting(TelemetryAiLane::Metric, &turn).await?;
        let sweep = h.sweep_after(&still_found, true).await?;
        assert_eq!(
            sweep.fixes_started, fixes,
            "{metric:?} {waits:?}: {sweep:?}"
        );
    }
    let fix = h.fix_of(HIGH_CARDINALITY).await?;
    assert!(fix.is_some_and(|fix| fix.linked));
    Ok(())
}

#[tokio::test]
async fn each_product_opens_the_pull_requests_its_ai_rules_let_open_on_their_own() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 5, "{sweep:?}");
    // The failing operation waits for its verdict.
    assert_eq!(sweep.waiting_for_verdict, 1, "{sweep:?}");

    // A slow operation: a request in Code, in the repository named like its service.
    let slow = h
        .fix_of(SLOW)
        .await?
        .ok_or("no fix of the slow operation")?;
    assert_eq!(
        slow,
        Fix {
            task_type: "CodeRequest".to_string(),
            repository: REPO_CHECKOUT.to_string(),
            is_oneuptimes: true,
            llm_provider: None,
            title: Some("Make GET /orders in checkout faster".to_string()),
            status: "FixOpened".to_string(),
            linked: true,
        }
    );
    let request: Value = sqlx::query_scalar(
        r#"SELECT "taskContext"->'request' FROM "AIRun" WHERE "triggeredByAiInsightId" = $1::uuid"#,
    )
    .bind(SLOW)
    .fetch_one(&h.pool)
    .await?;
    let message = request["message"].as_str().unwrap_or_default();
    assert!(message.contains("OneUptime found this"), "{message}");
    let context = request["context"].as_array().ok_or("no context")?;
    assert_eq!(context[0]["type"], "Trace", "{context:?}");
    assert_eq!(context[1]["type"], "Note", "{context:?}");

    // A new exception the investigation found the code at fault for: its own fix; a rising one
    // it found to be bad input: better handling. Both the exception's own tasks.
    let fixed = h
        .fix_of(NEW_EXCEPTION)
        .await?
        .ok_or("no fix of the new exception")?;
    assert_eq!(
        (
            fixed.task_type.as_str(),
            fixed.repository.as_str(),
            fixed.is_oneuptimes,
            fixed.linked
        ),
        ("FixException", REPO_CHECKOUT, true, true)
    );
    let handled = h
        .fix_of(RISING)
        .await?
        .ok_or("no fix of the rising exception")?;
    assert_eq!(handled.task_type, "ImproveExceptionHandling");
    assert_eq!(handled.status, "FixOpened");

    // A service's missing stack traces: a request in Code.
    let traces = h
        .fix_of(NO_STACK_TRACES)
        .await?
        .ok_or("no fix of the missing stack traces")?;
    assert_eq!(
        (traces.task_type.as_str(), traces.repository.as_str()),
        ("CodeRequest", REPO_CHECKOUT)
    );

    // Slow code: in the one repository its rule allows, with the rule's own model.
    let profile = h.fix_of(HOTSPOT).await?.ok_or("no fix of the slow code")?;
    assert_eq!(
        (
            profile.repository.as_str(),
            profile.llm_provider.as_deref(),
            profile.title.as_deref()
        ),
        (REPO_BILLING, Some(RULES_MODEL), Some("Make parse faster"))
    );
    // Its run names the rule, whose notes its agent reads. No rule started the others.
    let named: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT "triggeredByAiInsightId"::text, "taskContext"->'aiRuleIds' FROM "AIRun"
            WHERE "taskContext"->'aiRuleIds' IS NOT NULL"#,
    )
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(named, [(HOTSPOT.to_string(), json!([PROFILES_RULE]))]);

    // Nothing opens for the error log (Logs opens none on its own), the metric (its rule asks
    // first) or the failing operation (no verdict yet).
    for (waiting, status) in [
        (ERROR_LOG, "ActionRequired"),
        (HIGH_CARDINALITY, "Detected"),
        (FAILING, "ActionRequired"),
    ] {
        assert_eq!(h.fix_of(waiting).await?, None, "{waiting}");
        assert_eq!(h.status_of(waiting).await?, status, "{waiting}");
    }

    // Once the investigation finds the code at fault, the failing operation's opens - but the
    // day's five are open: it waits for tomorrow, and so does another slow operation.
    sqlx::query(
        r#"UPDATE "AIInsight" SET classification = 'code-fault', "triageCompletedAt" = now()
            WHERE "_id" = $1::uuid"#,
    )
    .bind(FAILING)
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
               "severity", "fingerprint", "title", "detailMarkdown", "serviceName",
               "telemetryServiceId", "evidence", "firstSeenAt", "lastSeenAt")
           VALUES ($1::uuid, 1, $2::uuid, 'TraceSlowOperation', 'ActionRequired', 'Medium', $1,
               'Another', 'Its detail', 'checkout', $3::uuid, $4, now(), now())"#,
    )
    .bind(SLOWER)
    .bind(PROJ)
    .bind(SERVICE)
    .bind(slow_evidence("GET /cart"))
    .execute(&h.pool)
    .await?;
    let again = h.sweep().await?;
    assert_eq!(again.fixes_started, 0, "{again:?}");
    assert_eq!(h.fix_of(FAILING).await?, None);
    assert_eq!(h.fix_of(SLOWER).await?, None);

    // The day before, they were not counted: the failing operation's pull request opens.
    sqlx::query(r#"UPDATE "AIRun" SET "createdAt" = now() - interval '2 days'"#)
        .execute(&h.pool)
        .await?;
    let next_day = h.sweep().await?;
    assert_eq!(next_day.fixes_started, 2, "{next_day:?}");
    assert_eq!(
        h.fix_of(FAILING).await?.map(|fix| fix.task_type),
        Some("CodeRequest".to_string())
    );
    assert!(h.fix_of(SLOWER).await?.is_some());
    // Every finding has one fix, ever: nothing opens twice.
    assert_eq!(h.sweep().await?.fixes_started, 0);
    let runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "runType" = 'CodeFix'"#)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(runs, 7);
    Ok(())
}

/// Of what is only noted, a suggestion about a product gets its pull request, and an expected error
/// the one that handles it better. A problem that did not last yet gets none.
#[tokio::test]
async fn a_noted_suggestion_gets_its_pull_request_and_a_problem_that_did_not_last_none(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    sqlx::query(r#"UPDATE "AIInsight" SET status = 'Detected'"#)
        .execute(&h.pool)
        .await?;
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 3, "{sweep:?}");
    assert_eq!(sweep.waiting_for_verdict, 0, "{sweep:?}");
    for (noted, task_type) in [
        (NO_STACK_TRACES, "CodeRequest"),
        (HOTSPOT, "CodeRequest"),
        (RISING, "ImproveExceptionHandling"),
    ] {
        let fix = h.fix_of(noted).await?.ok_or(noted)?;
        assert_eq!(fix.task_type, task_type, "{noted}");
        assert!(fix.linked, "{noted}");
        assert_eq!(fix.status, "FixOpened", "{noted}");
    }
    for noted in [SLOW, FAILING, NEW_EXCEPTION, ERROR_LOG] {
        assert_eq!(h.fix_of(noted).await?, None, "{noted}");
        assert_eq!(h.status_of(noted).await?, "Detected", "{noted}");
    }
    Ok(())
}

/// What people hold at Level 0 under AI Insights > Autonomy waits for them, and the other kinds
/// of fix go on. Raised again, or with the hold gone, the next look opens what waited.
#[tokio::test]
async fn a_kind_held_at_level_0_gets_no_pull_request_on_its_own() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for kind in ["CodeRequest", "FixException"] {
        hold(&h.pool, PROJ, None, kind, 0).await?;
    }
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 1, "{sweep:?}");
    assert!(h.fix_of(RISING).await?.is_some_and(|fix| fix.linked));
    for (held, status) in [
        (SLOW, "ActionRequired"),
        (NO_STACK_TRACES, "Detected"),
        (HOTSPOT, "Detected"),
        (NEW_EXCEPTION, "ActionRequired"),
    ] {
        assert_eq!(h.fix_of(held).await?, None, "{held}");
        assert_eq!(h.status_of(held).await?, status, "{held}");
    }

    hold(&h.pool, PROJ, None, "CodeRequest", 1).await?;
    free(&h.pool, PROJ, None, "FixException").await?;
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 4, "{sweep:?}");
    Ok(())
}

/// The hold of one repository is about its pull requests alone, and while nobody can say what is
/// held, nothing opens that may be.
#[tokio::test]
async fn a_hold_is_kept_in_its_repository_and_while_it_cannot_be_read() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    hold(&h.pool, PROJ, Some(REPO_BILLING), "CodeRequest", 0).await?;
    take_away(&h.pool, true).await?;
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 0, "{sweep:?}");

    take_away(&h.pool, false).await?;
    let sweep = h.sweep().await?;
    assert_eq!(sweep.fixes_started, 4, "{sweep:?}");
    assert_eq!(h.fix_of(HOTSPOT).await?, None);
    assert!(h.fix_of(SLOW).await?.is_some_and(|fix| fix.linked));
    Ok(())
}

#[tokio::test]
async fn nothing_opens_on_its_own_with_ai_off_or_a_fix_on_its_way() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // A person's request about the slow operation, on its way: it is the finding's fix.
    let task: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "AIRun" ("version", "projectId", "runType", "codeFixTaskType", "status",
               "codeRepositoryId", "triggeredByAiInsightId", "title", "createdAt", "updatedAt")
           VALUES (1, $1::uuid, 'CodeFix', 'CodeRequest', 'Running', $2::uuid, $3::uuid,
               'A person asked', now(), now())
           RETURNING "_id""#,
    )
    .bind(PROJ)
    .bind(REPO_CHECKOUT)
    .bind(SLOW)
    .fetch_one(&h.pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "enableAi" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    assert_eq!(h.sweep().await?, FixSweep::default());
    assert_eq!(h.status_of(SLOW).await?, "ActionRequired");

    sqlx::query(r#"UPDATE "Project" SET "enableAi" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    h.sweep().await?;
    let linked: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "fixAiRunId" FROM "AIInsight" WHERE "_id" = $1::uuid"#)
            .bind(SLOW)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(linked, Some(task));
    let started: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "triggeredByAiInsightId" = $1::uuid"#,
    )
    .bind(SLOW)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(started, 1);
    Ok(())
}

/// A latency regression AI Insights filed, with the findings of its slowest request's spans.
async fn seed_latency_regression(pool: &PgPool) -> Result<Uuid, Failure> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "AIInsight" ("version", "projectId", "insightType", "status", "severity",
               "fingerprint", "title", "detailMarkdown", "serviceName", "telemetryServiceId",
               "traceId", "evidence", "firstSeenAt", "lastSeenAt")
           VALUES (1, $1::uuid, 'TraceLatencyRegression', 'ActionRequired', 'High',
               gen_random_uuid()::text, 'GET /orders got slower', 'Its detail', 'checkout',
               $2::uuid, $3, $4, now(), now())
           RETURNING "_id""#,
    )
    .bind(PROJ)
    .bind(SERVICE)
    .bind(TRACE_ID)
    .bind(json!({ "latency": {
        "sampleTraceId": TRACE_ID,
        "performanceFindings": [{
            "findingType": "NPlusOneQuery",
            "headline": "N+1 query: SELECT orders ran 40 times under GET /orders",
            "evidence": "40 near-identical SELECT orders spans under GET /orders took 1600 ms together.",
            "spanCount": 40, "combinedDurationMs": 1600, "traceDurationMs": 2000,
            "percentOfTrace": 80, "normalizedSpanName": "SELECT orders",
            "parentSpanName": "GET /orders", "implicatedSpans": [],
        }],
        "codeLocations": [{ "filePath": "src/orders.ts", "functionName": "findOrders", "lineNumber": 42 }],
    } }))
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn ai_insights_opens_the_fix_of_a_code_fault_and_of_a_latency_regression() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let project = Uuid::parse_str(PROJ)?;
    // AI Insights opens its own fixes; Exceptions and Traces open none on their own.
    sqlx::query(
        r#"UPDATE "Project" SET "enableInsightFixTasks" = TRUE,
               "enableAutomaticExceptionRemediation" = FALSE, "enableAutomaticTraceRemediation" = FALSE
            WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJ)
    .execute(&h.pool)
    .await?;

    // The new exception its investigation found at fault gets the exception's own fix; the
    // rising one, found to be bad input, gets none from AI Insights.
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 1);
    let fixed = h
        .fix_of(NEW_EXCEPTION)
        .await?
        .ok_or("no fix of the code fault")?;
    assert_eq!(
        (
            fixed.task_type.as_str(),
            fixed.is_oneuptimes,
            fixed.status.as_str(),
            fixed.linked
        ),
        ("FixException", true, "FixOpened", true)
    );
    assert_eq!(h.fix_of(RISING).await?, None);
    // Once: the next scan opens nothing more.
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 0);

    // A latency regression, as it is filed: the performance fix of its slowest request.
    let latency = seed_latency_regression(&h.pool).await?;
    let run = route_new_latency_fix(&h.code, project, latency)
        .await?
        .ok_or("no fix of the latency regression")?;
    let row = sqlx::query(
        r#"SELECT r."codeFixTaskType", r."userId" IS NULL AS "isOneUptimes",
                  r."taskContext"->>'traceId' AS "traceId",
                  r."taskContext"->>'serviceName' AS "serviceName",
                  jsonb_array_length(r."taskContext"->'performanceFindings') AS "findings",
                  i.status::text AS status, i."fixAiRunId" = r."_id" AS linked
             FROM "AIRun" r JOIN "AIInsight" i ON i."_id" = r."triggeredByAiInsightId"
            WHERE r."_id" = $1"#,
    )
    .bind(run)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!(
        row.try_get::<String, _>("codeFixTaskType")?,
        "FixPerformance"
    );
    assert!(row.try_get::<bool, _>("isOneUptimes")?);
    assert_eq!(row.try_get::<String, _>("traceId")?, TRACE_ID);
    assert_eq!(row.try_get::<String, _>("serviceName")?, "checkout");
    assert_eq!(row.try_get::<i32, _>("findings")?, 1);
    assert_eq!(row.try_get::<String, _>("status")?, "FixOpened");
    assert!(row.try_get::<bool, _>("linked")?);
    // A second regression on the same request waits for the fix on its way.
    let again = seed_latency_regression(&h.pool).await?;
    assert_eq!(route_new_latency_fix(&h.code, project, again).await?, None);
    Ok(())
}

/// The requests of a function that is called like the checkout service got slower: its fix is not
/// looked for in the service's repository.
#[tokio::test]
async fn the_fix_of_a_function_that_is_called_like_a_service_names_no_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let project = Uuid::parse_str(PROJ)?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableInsightFixTasks" = TRUE,
               "enableAutomaticTraceRemediation" = FALSE WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJ)
    .execute(&h.pool)
    .await?;
    let latency = seed_latency_regression(&h.pool).await?;
    sqlx::query(
        r#"UPDATE "AIInsight" SET "telemetryServiceId" = NULL, "resourceId" = $2,
               "resourceType" = 'ServerlessFunction' WHERE "_id" = $1"#,
    )
    .bind(latency)
    .bind(Uuid::new_v4())
    .execute(&h.pool)
    .await?;
    let run = route_new_latency_fix(&h.code, project, latency)
        .await?
        .ok_or("no fix of the latency regression")?;
    let service_name: Option<String> =
        sqlx::query_scalar(r#"SELECT "taskContext"->>'serviceName' FROM "AIRun" WHERE "_id" = $1"#)
            .bind(run)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(service_name, None);
    Ok(())
}

/// Neither opens while people hold its kind at Level 0, and a code fault gets its fix once they
/// raise it.
#[tokio::test]
async fn ai_insights_opens_none_of_a_kind_held_at_level_0() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let project = Uuid::parse_str(PROJ)?;
    sqlx::query(
        r#"UPDATE "Project" SET "enableInsightFixTasks" = TRUE,
               "enableAutomaticExceptionRemediation" = FALSE, "enableAutomaticTraceRemediation" = FALSE
            WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJ)
    .execute(&h.pool)
    .await?;
    hold(&h.pool, PROJ, Some(REPO_CHECKOUT), "FixException", 0).await?;
    hold(&h.pool, PROJ, None, "FixPerformance", 0).await?;
    let latency = seed_latency_regression(&h.pool).await?;
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 0);
    assert_eq!(h.fix_of(NEW_EXCEPTION).await?, None);
    assert_eq!(
        route_new_latency_fix(&h.code, project, latency).await?,
        None
    );

    free(&h.pool, PROJ, Some(REPO_CHECKOUT), "FixException").await?;
    free(&h.pool, PROJ, None, "FixPerformance").await?;
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 1);
    let latency = route_new_latency_fix(&h.code, project, latency).await?;
    assert!(latency.is_some());
    Ok(())
}

#[tokio::test]
async fn ai_insights_opens_none_with_its_fixes_off_or_a_product_fixing_its_own() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let project = Uuid::parse_str(PROJ)?;
    let latency = seed_latency_regression(&h.pool).await?;
    // AI Insights' fixes off: nothing, whatever the products say.
    sqlx::query(r#"UPDATE "Project" SET "enableInsightFixTasks" = FALSE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 0);
    assert_eq!(
        route_new_latency_fix(&h.code, project, latency).await?,
        None
    );
    // On, with Exceptions and Traces opening their own: the products' alone.
    sqlx::query(r#"UPDATE "Project" SET "enableInsightFixTasks" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(PROJ)
        .execute(&h.pool)
        .await?;
    assert_eq!(start_waiting_code_fault_fixes(&h.code, project).await?, 0);
    assert_eq!(
        route_new_latency_fix(&h.code, project, latency).await?,
        None
    );
    let runs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun" WHERE "runType" = 'CodeFix'"#)
            .fetch_one(&h.pool)
            .await?;
    assert_eq!(runs, 0);
    Ok(())
}
