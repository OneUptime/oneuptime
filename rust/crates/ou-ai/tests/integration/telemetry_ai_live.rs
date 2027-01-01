//! The AI section of a telemetry product's menu (`/api/telemetry-ai/*`, Node's `TelemetryAiAPI`)
//! over live PostgreSQL: the bodies the Dashboard sends and the keys it reads
//! (`Types/AI/TelemetryAiActivity.ts`, `Utils/Suggestions/TelemetryAiFixSuggestion.ts`) - the
//! readiness its Settings page reads, the logs its Logs page lists, and Fix with AI on a finding.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_fix::metric_insight_fix::METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE;
use ou_ai::code_task::telemetry_ai::TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE;
use ou_ai::code_task::{build_code_task_router, CodeTaskApiState, CODE_FIX_NO_LLM_PROVIDER_DETAIL};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "7e1e0000-0000-4000-8000-000000000001";
const OWNER: &str = "7e1e0000-0000-4000-8000-0000000000a1";
const OUTSIDER: &str = "7e1e0000-0000-4000-8000-0000000000a4";
/// Reads only what carries `LABEL`.
const LABELLED: &str = "7e1e0000-0000-4000-8000-0000000000a5";
const LABEL: &str = "7e1e0000-0000-4000-8000-0000000000f1";
const REPO_WEB: &str = "7e1e0000-0000-4000-8000-0000000000b1";
const REPO_API: &str = "7e1e0000-0000-4000-8000-0000000000b2";
const INSIGHT_SLOW: &str = "7e1e0000-0000-4000-8000-0000000000e1";
const INSIGHT_FAILING: &str = "7e1e0000-0000-4000-8000-0000000000e2";
const INSIGHT_LOGS: &str = "7e1e0000-0000-4000-8000-0000000000e3";
const INSIGHT_HOTSPOT: &str = "7e1e0000-0000-4000-8000-0000000000e4";
const INSIGHT_METRIC: &str = "7e1e0000-0000-4000-8000-0000000000e5";
const TASK: &str = "7e1e0000-0000-4000-8000-0000000000c1";
const REPLY: &str = "7e1e0000-0000-4000-8000-0000000000c2";
const TRIAGE: &str = "7e1e0000-0000-4000-8000-0000000000c3";
const AUTOMATIC_FIX: &str = "7e1e0000-0000-4000-8000-0000000000c4";
const YESTERDAYS_FIX: &str = "7e1e0000-0000-4000-8000-0000000000c5";
const LOG_TRIAGE: &str = "7e1e0000-0000-4000-8000-0000000000c6";
const PULL_REQUEST: &str = "7e1e0000-0000-4000-8000-0000000000d1";
const RUNNER: &str = "7e1e0000-0000-4000-8000-0000000000d2";
const SECRET: &str = "telemetry-ai-live-secret";

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    outsider: String,
    labelled: String,
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-telemetry-ai', 1, now(), now()),
                  ('{OUTSIDER}', 'Out Sider', 'out@example.com', 'out-telemetry-ai', 1, now(), now()),
                  ('{LABELLED}', 'Lee Labels', 'lee@example.com', 'lee-telemetry-ai', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "enableAi",
                  "enableTraceInsights", "enableAutomaticTraceRemediation", "enableProfileInsights",
                  "enableAutomaticProfileRemediation", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Shop', 'shop-telemetry-ai', '4242', true, true, false, false, true, 1,
                  now(), now());
           INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt",
                  "updatedAt")
           VALUES ('{LABEL}', '{PROJ}', 'Payments', 'payments-telemetry-ai', '#111111', 1, now(),
                  now());
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName",
                  "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName",
                  "version", "createdAt", "updatedAt")
           VALUES ('{REPO_WEB}', '{PROJ}', 'web', 'web-telemetry-ai', 'acme', 'web', 'GitHub',
                   '4242', 'main', 1, now(), now()),
                  ('{REPO_API}', '{PROJ}', 'api', 'api-telemetry-ai', 'acme', 'api', 'GitHub',
                   '999', 'main', 1, now(), now());
           INSERT INTO "AIInsight" ("_id", "projectId", "fingerprint", "title", "detailMarkdown",
                  "insightType", "severity", "status", "occurrenceCount", "firstSeenAt",
                  "lastSeenAt", "serviceName", "classification", "version", "createdAt", "updatedAt")
           VALUES ('{INSIGHT_SLOW}', '{PROJ}', 'fp-slow', 'GET /checkout is slow', 'p95 4s',
                   'TraceSlowOperation', 'High', 'ActionRequired', 3, now() - interval '1 day',
                   now(), 'checkout', NULL, 1, now(), now()),
                  ('{INSIGHT_FAILING}', '{PROJ}', 'fp-failing', 'POST /pay fails', '12% errors',
                   'TraceFailingOperation', 'High', 'ActionRequired', 9, now() - interval '1 day',
                   now() - interval '1 hour', 'payments', 'CodeFault', 1, now(), now()),
                  ('{INSIGHT_LOGS}', '{PROJ}', 'fp-logs', 'Timeouts in the logs', 'x',
                   'LogErrorPattern', 'Medium', 'ActionRequired', 4, now(), now(), NULL, NULL, 1,
                   now(), now()),
                  ('{INSIGHT_HOTSPOT}', '{PROJ}', 'fp-hotspot', 'parseCart is hot', 'x',
                   'ProfileHotspot', 'Medium', 'ActionRequired', 4, now(), now(), NULL, NULL, 1,
                   now(), now()),
                  ('{INSIGHT_METRIC}', '{PROJ}', 'fp-metric', 'user_id on http.server.duration', 'x',
                   'MetricHighCardinality', 'Medium', 'ActionRequired', 4, now(), now(), NULL, NULL,
                   1, now(), now());
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status",
                  "needsUserInput", "userId", "codeRepositoryId", "codeTaskId",
                  "triggeredByAiInsightId", "title", "createdAt", "updatedAt", "version")
           VALUES ('{TRIAGE}', '{PROJ}', 'Investigation', NULL, 'Completed', false, NULL, NULL,
                   NULL, '{INSIGHT_FAILING}', NULL, now() - interval '3 hours', now(), 1),
                  ('{TASK}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Error', false, '{OWNER}',
                   '{REPO_WEB}', NULL, '{INSIGHT_SLOW}', 'Speed up checkout',
                   now() - interval '2 hours', now(), 1),
                  ('{REPLY}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Running', false, '{OWNER}',
                   '{REPO_WEB}', '{TASK}', NULL, NULL, now() - interval '1 hour', now(), 1),
                  ('{AUTOMATIC_FIX}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Queued', false, NULL,
                   '{REPO_WEB}', NULL, '{INSIGHT_LOGS}', 'Fix timeouts', now(), now(), 1),
                  ('{YESTERDAYS_FIX}', '{PROJ}', 'CodeFix', 'CodeRequest', 'Completed', false, NULL,
                   '{REPO_WEB}', NULL, '{INSIGHT_LOGS}', 'Fix timeouts',
                   date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC' - interval '1 hour',
                   now(), 1),
                  ('{LOG_TRIAGE}', '{PROJ}', 'Investigation', NULL, 'Running', false, NULL, NULL,
                   NULL, '{INSIGHT_LOGS}', NULL, now(), now(), 1);
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "codeRepositoryId",
                  "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "headRefName",
                  "createdAt", "updatedAt", "version")
           VALUES ('{PULL_REQUEST}', '{PROJ}', '{REPLY}', '{REPO_WEB}', 'Speed up checkout', 9,
                   'https://github.com/acme/web/pull/9', '', 'oneuptime/checkout', now(), now(), 1);"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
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
    for (user, permission) in [
        (OWNER, Some(UserPermission::allow("ProjectOwner"))),
        (OUTSIDER, None),
        (
            LABELLED,
            Some(UserPermission::allow("Viewer").with_labels([LABEL])),
        ),
    ] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: permission
                    .as_ref()
                    .map(|_| vec![PROJ.to_string()])
                    .unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(permission) = permission {
            auth.set_user_tenant_permissions(
                user,
                PROJ,
                UserTenantAccessPermission {
                    permissions: vec![permission],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: &str| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner, outsider, labelled) = (token(OWNER)?, token(OUTSIDER)?, token(LABELLED)?);
    let state = CodeTaskApiState::new(
        auth.clone(),
        service,
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    );
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_code_task_router(Arc::new(state)),
        owner,
        outsider,
        labelled,
    }))
}

impl Harness {
    async fn call(
        &self,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(HEADER_PROJECT_ID, PROJ)
            .header("content-type", "application/json");
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(body.to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.call(path, Some(&self.owner), body).await
    }

    async fn execute(&self, sql: &str) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

#[tokio::test]
async fn the_readiness_says_the_lanes_switches_its_first_repository_and_what_code_says(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .post("/telemetry-ai/readiness", json!({ "lane": "Trace" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // "api" comes first by name, but OneUptime does not reach it: "web" is the first it reads.
    // Code's gate names what stops a fix there: no LLM provider. Today's automatic fix counts;
    // yesterday's and a person's do not.
    assert_eq!(
        body,
        json!({
            "lane": "Trace",
            "isAiEnabled": true,
            "isInsightsOn": true,
            "isFixOn": false,
            "connectedRepositoryCount": 1,
            "blocker": {
                "type": "NoLlmProvider",
                "message": CODE_FIX_NO_LLM_PROVIDER_DETAIL,
                "repositoryId": REPO_WEB
            },
            "automaticFixesToday": 1,
            "maxAutomaticFixesPerDay": 5
        })
    );

    // Each lane reads its own switches.
    let (_, profile) = h
        .post("/telemetry-ai/readiness", json!({ "lane": "Profile" }))
        .await?;
    assert_eq!(profile["lane"], json!("Profile"));
    assert_eq!(profile["isInsightsOn"], json!(false));
    assert_eq!(profile["isFixOn"], json!(true));

    // Enable AI is the page's own notice: the blocker does not say it again.
    h.execute(&format!(
        r#"UPDATE "Project" SET "enableAi" = false WHERE "_id" = '{PROJ}'"#
    ))
    .await?;
    let (_, off) = h
        .post("/telemetry-ai/readiness", json!({ "lane": "Trace" }))
        .await?;
    assert_eq!(off["isAiEnabled"], json!(false));
    assert_eq!(off["connectedRepositoryCount"], json!(1));
    assert_eq!(off["blocker"], Value::Null);

    // No repository OneUptime reads: connecting one is the step, and Code has nothing to say.
    h.execute(&format!(
        r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{PROJ}';
           UPDATE "CodeRepository" SET "deletedAt" = now() WHERE "_id" = '{REPO_WEB}'"#
    ))
    .await?;
    let (_, none) = h
        .post("/telemetry-ai/readiness", json!({ "lane": "Trace" }))
        .await?;
    assert_eq!(none["isAiEnabled"], json!(true));
    assert_eq!(none["connectedRepositoryCount"], json!(0));
    assert_eq!(none["blocker"], Value::Null);
    Ok(())
}

/// Every member is told what stops a fix in the project, and which repository it is about only
/// when they may read it.
#[tokio::test]
async fn the_readiness_names_no_repository_its_reader_may_not_read() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let blocker = async || -> Result<Value, Box<dyn std::error::Error>> {
        let trace = json!({ "lane": "Trace" });
        let (status, body) = h
            .call("/telemetry-ai/readiness", Some(&h.labelled), trace)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["connectedRepositoryCount"], json!(1));
        Ok(body["blocker"].clone())
    };
    assert_eq!(
        blocker().await?,
        json!({ "type": "NoLlmProvider", "message": CODE_FIX_NO_LLM_PROVIDER_DETAIL })
    );
    h.execute(&format!(
        r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId")
           VALUES ('{REPO_WEB}', '{LABEL}')"#
    ))
    .await?;
    assert_eq!(blocker().await?["repositoryId"], json!(REPO_WEB));
    Ok(())
}

/// The Runner a repository works on is named to who may read the repository, as its settings name
/// it there. Anybody else is told what to do, without the name.
#[tokio::test]
async fn the_readiness_names_the_runner_of_a_repository_to_its_readers_alone() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    h.execute(&format!(
        r#"INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJ}', 'Ours', 'ours-telemetry-ai', 'OpenAI', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner",
                  "isProjectDefault", "canRunCodeFixes", "takesCodeFixes")
           VALUES ('{RUNNER}', 1, '{PROJ}', 'payments-prod', 'payments-prod', 'runner-key', false,
                   false, true, true);
           UPDATE "CodeRepository" SET "runnerId" = '{RUNNER}' WHERE "_id" = '{REPO_WEB}'"#
    ))
    .await?;
    let blocker = async |reader: &str| -> Result<Value, Box<dyn std::error::Error>> {
        let trace = json!({ "lane": "Trace" });
        let (status, body) = h
            .call("/telemetry-ai/readiness", Some(reader), trace)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        Ok(body["blocker"].clone())
    };
    let named = json!({
        "type": "RunnerNotOnline",
        "message": "The Runner \"payments-prod\" this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.",
        "runnerName": "payments-prod",
        "repositoryId": REPO_WEB,
    });
    assert_eq!(blocker(&h.owner).await?, named);
    assert_eq!(
        blocker(&h.labelled).await?,
        json!({
            "type": "RunnerNotOnline",
            "message": "The Runner this repository picks is not online. Check that its container is running, or pick another Runner in the repository's settings in Code.",
        })
    );
    h.execute(&format!(
        r#"INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId")
           VALUES ('{REPO_WEB}', '{LABEL}')"#
    ))
    .await?;
    assert_eq!(blocker(&h.labelled).await?, named);
    Ok(())
}

#[tokio::test]
async fn a_lane_must_be_named_and_the_caller_a_signed_in_member() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for path in ["/telemetry-ai/readiness", "/telemetry-ai/logs"] {
        let (status, body) = h.post(path, json!({ "lane": "Traces" })).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            body["error"],
            json!("lane must be one of: Profile, Trace, Exception, Log, Metric.")
        );
    }
    let (status, body) = h
        .post(
            "/telemetry-ai/logs",
            json!({ "lane": "Trace", "skip": 10_001 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        json!("skip must be a whole number from 0 to 10000.")
    );
    let (status, body) = h
        .call(
            "/telemetry-ai/readiness",
            Some(&h.outsider),
            json!({ "lane": "Trace" }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body["error"].is_string(), "{body}");
    let (status, body) = h
        .call("/telemetry-ai/logs", None, json!({ "lane": "Trace" }))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    Ok(())
}

#[tokio::test]
async fn the_logs_list_what_oneuptime_ai_did_with_the_lanes_problems() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, body) = h
        .post("/telemetry-ai/logs", json!({ "lane": "Trace" }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Newest first: the pull request, which stands as its newest turn (a reply, running) with
    // the pull request that reply opened; then the failing operation's investigation, with its
    // verdict. The reply is no row of its own, and the Logs lane's runs are not here.
    assert_eq!(
        body,
        json!({
            "entries": [
                {
                    "runId": TASK,
                    "kind": "PullRequest",
                    "at": body["entries"][0]["at"],
                    "state": "Working",
                    "insight": {
                        "id": INSIGHT_SLOW,
                        "title": "GET /checkout is slow",
                        "serviceName": "checkout",
                        "type": "TraceSlowOperation"
                    },
                    "requestedBy": "Ada Owner",
                    "taskId": TASK,
                    "repositoryName": "web",
                    "repositoryHostedAt": "GitHub",
                    "pullRequest": {
                        "state": "open",
                        "number": 9,
                        "url": "https://github.com/acme/web/pull/9"
                    }
                },
                {
                    "runId": TRIAGE,
                    "kind": "Investigation",
                    "at": body["entries"][1]["at"],
                    "state": "Done",
                    "insight": {
                        "id": INSIGHT_FAILING,
                        "title": "POST /pay fails",
                        "serviceName": "payments",
                        "type": "TraceFailingOperation"
                    },
                    "classification": "CodeFault"
                }
            ],
            "totalCount": 2
        })
    );
    assert!(body["entries"][0]["at"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z') && at.len() == 24));

    // A page further on.
    let (_, page) = h
        .post("/telemetry-ai/logs", json!({ "lane": "Trace", "skip": 1 }))
        .await?;
    assert_eq!(page["totalCount"], json!(2));
    assert_eq!(page["entries"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["entries"][0]["runId"], json!(TRIAGE));

    // Each lane lists its own: the Logs lane's automatic fixes and its triage, still waiting.
    let (_, logs) = h
        .post("/telemetry-ai/logs", json!({ "lane": "Log" }))
        .await?;
    assert_eq!(logs["totalCount"], json!(3));
    let states: Vec<&str> = logs["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["state"].as_str())
        .collect();
    assert_eq!(states.len(), 3);
    assert!(states.contains(&"Waiting") && states.contains(&"Working"));
    assert!(logs["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|entry| entry.get("requestedBy").is_none()));

    // A lane with no problems has nothing to list.
    let (_, metrics) = h
        .post("/telemetry-ai/logs", json!({ "lane": "Metric" }))
        .await?;
    assert_eq!(metrics, json!({ "entries": [], "totalCount": 0 }));
    Ok(())
}

#[tokio::test]
async fn fix_with_ai_on_a_finding_of_a_lane_not_ported_offers_nothing_and_is_refused_as_not_served(
) -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let none = json!({
        "offer": "None",
        "blocker": null,
        "repository": null,
        "repositories": [],
        "taskId": null
    });
    // A trace, log or metric finding filed with no evidence to fix by offers nothing either.
    for insight in [INSIGHT_METRIC, INSIGHT_HOTSPOT, INSIGHT_SLOW, INSIGHT_LOGS] {
        let (status, body) = h
            .post(
                "/telemetry-ai/fix-suggestion",
                json!({ "insightId": insight }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, none);
    }

    // A metric finding with no evidence to fix by: refused in its lane's words, and nothing is
    // started.
    let (status, body) = h
        .post(
            "/telemetry-ai/fix",
            json!({ "insightId": INSIGHT_METRIC, "repositoryId": REPO_WEB }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!(METRIC_FIX_INSIGHT_NOT_FOUND_MESSAGE));
    let runs: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&h.pool)
        .await?;
    assert_eq!(runs, 6);

    // The Profiler's findings keep the Profiler's own Fix with AI, and a finding that is not
    // there has none: in Node's words.
    for insight in [
        INSIGHT_HOTSPOT.to_string(),
        uuid::Uuid::new_v4().to_string(),
    ] {
        let (status, body) = h
            .post("/telemetry-ai/fix", json!({ "insightId": insight }))
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["error"], json!(TELEMETRY_AI_FIX_NOT_OFFERED_MESSAGE));
    }
    let (status, body) = h
        .post("/telemetry-ai/fix", json!({ "insightId": "checkout" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], json!("insightId must be an insight's ID."));
    let (status, body) = h
        .post(
            "/telemetry-ai/fix",
            json!({ "insightId": INSIGHT_SLOW, "repositoryId": 7 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        json!("repositoryId must be a repository's ID.")
    );
    Ok(())
}
