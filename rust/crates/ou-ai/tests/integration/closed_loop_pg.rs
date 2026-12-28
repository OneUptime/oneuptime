//! The closed loop's overview on PostgreSQL (#14411): `POST /api/closed-loop-overview/summary`
//! and `POST /api/closed-loop-overview/autonomy`, as AI Insights > Overview reads them
//! (`parseClosedLoopOverviewData`, `parseClosedLoopAutonomyAdjustmentResponse`).
//!
//! The summary counts the project's AI Insights in the window, how AI's pull requests fared,
//! the lessons kept for its repositories, its AI switch, SLO freezes, AI rules and Runners, and
//! lists the approvals waiting on the caller; another project's records are never counted. The
//! autonomy route keeps a lane's cap where Node kept it, and never lets a lane run above what
//! it earned.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::closed_loop::held_levels::held_at_manual;
use ou_ai::closed_loop::{
    build_closed_loop_router, ClosedLoopState, ANOTHER_PROJECT_MESSAGE,
    CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::unified_approval::{AutoRemediationApprovals, UnifiedApprovalState};
use ou_ai::usage::AiUsage;
use ou_ai::{AiState, LLMProviderConfig, LlmType};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::CacheBackend;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::kept_values::PgKeptValues;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "closed-loop-overview-secret";

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    cache: Arc<PgKeptValues>,
    project: Uuid,
    other_project: Uuid,
    repository: Uuid,
    owner: String,
    viewer: String,
    outsider: String,
}

impl Harness {
    async fn post(
        &self,
        path: &str,
        token: Option<&str>,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header("tenantid", self.project.to_string())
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
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, value))
    }

    async fn summary(
        &self,
        token: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post("/api/closed-loop-overview/summary", Some(token), json!({}))
            .await
    }

    async fn autonomy(
        &self,
        token: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.post("/api/closed-loop-overview/autonomy", Some(token), body)
            .await
    }
}

async fn seed_project(pool: &PgPool, name: &str) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{project}"))
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_user(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let user = Uuid::new_v4();
    let email = format!("loop-{user}@example.test");
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(user)
        .bind(&email)
        .execute(pool)
        .await?;
    Ok(user)
}

async fn seed_repository(pool: &PgPool, project: Uuid) -> Result<Uuid, Box<dyn std::error::Error>> {
    let repository = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName",
               "isProductionReviewEnabled")
           VALUES ($1, 1, $2, 'web', $3, 'acme', 'web', 'GitHub', 'main', true)"#,
    )
    .bind(repository)
    .bind(project)
    .bind(format!("web-{repository}"))
    .execute(pool)
    .await?;
    Ok(repository)
}

async fn seed_insight(
    pool: &PgPool,
    project: Uuid,
    days_ago: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    let at = Utc::now() - Duration::days(days_ago);
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIInsight" ("_id", "projectId", "fingerprint", "title", "detailMarkdown",
               "insightType", "severity", "status", "occurrenceCount", "firstSeenAt", "lastSeenAt",
               "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Latency drift', 'p99 rose', 'LatencyRegression', 'High', 'Open', 1,
               $4, $4, 1, $4, $4)"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("fp-{id}"))
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A code-fix run and the pull request it opened.
struct Fix<'a> {
    task_type: &'a str,
    number: i64,
    state: &'a str,
    ci: &'a str,
    production: Option<&'a str>,
}

impl<'a> Fix<'a> {
    /// A pull request of `task_type` merged green and settled in production as `production`.
    const fn merged(task_type: &'a str, number: i64, production: &'a str) -> Self {
        Self {
            task_type,
            number,
            state: "merged",
            ci: "Green",
            production: Some(production),
        }
    }
}

/// `fix`'s run and pull request, in `repository` of `project`.
async fn seed_fix(
    pool: &PgPool,
    project: Uuid,
    repository: Uuid,
    fix: Fix<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let Fix {
        task_type,
        number,
        state,
        ci,
        production,
    } = fix;
    let run = Uuid::new_v4();
    let at = Utc::now() - Duration::days(3) + Duration::minutes(number);
    sqlx::query(
        r#"INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status",
               "codeRepositoryId", "title", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'CodeFix', $3, 'Completed', $4, 'A fix', $5, $5, 1)"#,
    )
    .bind(run)
    .bind(project)
    .bind(task_type)
    .bind(repository)
    .bind(at)
    .execute(pool)
    .await?;
    let merged = state == "merged";
    sqlx::query(
        r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "codeRepositoryId",
               "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "headRefName",
               "ciStatus", "productionStatus", "productionStatusAt", "mergedAt", "createdAt",
               "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'A fix', $5, $6, $7, 'oneuptime/fix', $8, $9, $10, $11, $12, $12, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(run)
    .bind(repository)
    .bind(number)
    .bind(format!("https://github.com/acme/web/pull/{number}"))
    .bind(state)
    .bind(ci)
    .bind(production)
    .bind(production.map(|_| at + Duration::hours(2)))
    .bind(merged.then_some(at + Duration::hours(1)))
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool, "loop").await?;
    let other_project = seed_project(&pool, "elsewhere").await?;
    let repository = seed_repository(&pool, project).await?;
    let (owner, viewer, outsider) = (
        seed_user(&pool).await?,
        seed_user(&pool).await?,
        seed_user(&pool).await?,
    );
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    for id in [project, other_project] {
        auth.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    for (user, role) in [
        (owner, Some("ProjectOwner")),
        (viewer, Some("Viewer")),
        (outsider, None),
    ] {
        auth.set_user_global_permissions(
            user.to_string(),
            UserGlobalAccessPermission {
                project_ids: role.map(|_| vec![project.to_string()]).unwrap_or_default(),
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        if let Some(role) = role {
            auth.set_user_tenant_permissions(
                user.to_string(),
                project.to_string(),
                UserTenantAccessPermission {
                    permissions: vec![UserPermission::allow(role)],
                    is_sso_sign_in_awaited: false,
                },
                Vec::new(),
            );
        }
    }
    let token = |user: Uuid| {
        auth.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            session_id: None,
            is_master_admin: false,
            exp: Some((Utc::now() + Duration::hours(1)).timestamp()),
        })
    };
    let (owner_token, viewer_token, outsider_token) =
        (token(owner)?, token(viewer)?, token(outsider)?);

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
    let code = Arc::new(CodeTaskApiState::new(
        auth.clone(),
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    ));
    let ai = Arc::new(
        AiState::new(LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: None,
            base_url: None,
            model_name: None,
            is_global_provider: true,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        })
        .with_auth_resolver(auth.clone()),
    );
    let approvals = Arc::new(
        UnifiedApprovalState::new(Arc::clone(&ai)).with_source(Arc::new(
            AutoRemediationApprovals::new(pool.clone(), Arc::clone(&service)),
        )),
    );
    // Where the server keeps what people choose there.
    let cache = Arc::new(PgKeptValues::new(pool.clone()));
    let state = ClosedLoopState::new(
        ai,
        approvals,
        code,
        service,
        cache.clone() as Arc<dyn CacheBackend>,
    );
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_closed_loop_router(Arc::new(state)),
        cache,
        project,
        other_project,
        repository,
        owner: owner_token,
        viewer: viewer_token,
        outsider: outsider_token,
    }))
}

fn lane<'a>(summary: &'a Value, task_type: &str) -> Option<&'a Value> {
    summary["autonomyLanes"]
        .as_array()?
        .iter()
        .find(|lane| lane["taskType"] == json!(task_type))
}

#[tokio::test]
async fn the_overview_sums_up_the_projects_closed_loop() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    seed_insight(&h.pool, h.project, 2).await?;
    seed_insight(&h.pool, h.project, 10).await?;
    seed_insight(&h.pool, h.project, 200).await?;
    seed_insight(&h.pool, h.other_project, 1).await?;
    for number in 1..=3 {
        let fix = Fix::merged("ImproveLogging", number, "Verified");
        seed_fix(&h.pool, h.project, h.repository, fix).await?;
    }
    let regressed = Fix::merged("FixException", 4, "Regressed");
    seed_fix(&h.pool, h.project, h.repository, regressed).await?;
    let open = Fix {
        task_type: "FixException",
        number: 5,
        state: "open",
        ci: "Pending",
        production: None,
    };
    seed_fix(&h.pool, h.project, h.repository, open).await?;
    // Another project's fixes are never counted.
    let elsewhere = seed_repository(&h.pool, h.other_project).await?;
    let theirs = Fix::merged("ImproveLogging", 6, "Verified");
    seed_fix(&h.pool, h.other_project, elsewhere, theirs).await?;
    sqlx::query(
        r#"INSERT INTO "AutoRemediationRule" (version, "projectId", name, "isEnabled",
               "triggerEntityType", fixes, "executionMode", "remediationAction",
               "verificationWindowMinutes")
           VALUES (1, $1, 'Restart on 503', TRUE, 'Incident', TRUE, 'Suggest', 'Runbooks', 15),
                  (1, $1, 'Off', FALSE, 'Incident', TRUE, 'Suggest', 'Runbooks', 15),
                  (1, $2, 'Theirs', TRUE, 'Incident', TRUE, 'Suggest', 'Runbooks', 15)"#,
    )
    .bind(h.project)
    .bind(h.other_project)
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug",
               "sliType", "targetPercentage", "windowType", "windowDays", "isEnabled",
               "atRiskThresholdPercentage", "createdByActorType", "deploymentsAllowed")
           VALUES ($1, 1, $3, 'Checkout availability', $4, 'Monitor Uptime', 99.0, 'Rolling', 30,
                   true, 25, 'System', false),
                  ($2, 1, $3, 'Search latency', $5, 'Monitor Uptime', 99.0, 'Rolling', 30,
                   true, 25, 'System', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(h.project)
    .bind(format!("checkout-{}", Uuid::new_v4()))
    .bind(format!("search-{}", Uuid::new_v4()))
    .execute(&h.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug",
               "agentVersion", "lastAlive", "isGlobalRunner", "connectionStatus", "hostInfo",
               "projectId")
           VALUES ($1, NOW(), NOW(), 1, $2, 'builder', $3, '18.8.0', NOW(), false, 'connected',
                   $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(format!("key-{}", Uuid::new_v4()))
    .bind(format!("builder-{}", Uuid::new_v4()))
    .bind(json!({ "codeAgentSandbox": { "mode": "docker" } }))
    .bind(h.project)
    .execute(&h.pool)
    .await?;
    let lesson = |summary: &str, expires_at: &str| {
        json!({
            "id": Uuid::new_v4().to_string(), "fingerprint": summary,
            "projectId": h.project.to_string(), "codeRepositoryId": h.repository.to_string(),
            "source": "ReviewComment", "category": "CodingConvention", "summary": summary,
            "guidance": "Use the shared logger.", "createdAt": "2026-01-01T00:00:00.000Z",
            "updatedAt": "2026-01-01T00:00:00.000Z", "lastReinforcedAt": "2026-01-01T00:00:00.000Z",
            "expiresAt": expires_at,
        })
    };
    let far = (Utc::now() + Duration::days(30)).to_rfc3339();
    let past = (Utc::now() - Duration::days(1)).to_rfc3339();
    h.cache
        .set(
            &format!("code-repository-lessons-{}:{}", h.project, h.repository),
            json!([
                lesson("Log through the shared logger.", &far),
                lesson("Stale.", &past)
            ])
            .to_string(),
            StdDuration::from_secs(600),
        )
        .await?;
    h.cache
        .set(
            &format!("ai-autonomy-project-opt-in-{}", h.project),
            json!({ "projectId": h.project.to_string(), "enabled": true,
                    "allowedTaskTypes": ["ImproveLogging", "CodeRequest"] })
            .to_string(),
            StdDuration::from_secs(600),
        )
        .await?;

    let (status, summary) = h.summary(&h.owner).await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["projectId"], json!(h.project.to_string()));
    assert_eq!(summary["windowDays"], json!(90));
    assert_eq!(summary["canManageAutonomy"], json!(true));
    assert_eq!(summary["degradedSources"], json!([]));
    assert_eq!(summary["pendingApprovals"], json!([]));
    assert_eq!(summary["pendingApprovalsTotalCount"], json!(0));
    let funnel = &summary["funnel"];
    assert_eq!(funnel["detected"], json!(2), "{funnel}");
    assert_eq!(funnel["fixed"], json!(4));
    assert_eq!(funnel["openFixes"], json!(1));
    assert_eq!(funnel["verifiedInProduction"], json!(3));
    assert_eq!(funnel["regressedInProduction"], json!(1));
    assert_eq!(funnel["verificationRatePercent"], json!(75));
    assert_eq!(funnel["lessonsLearned"], json!(1));
    let settings = &summary["advancedSettings"];
    assert_eq!(settings["projectAiEnabled"], json!(true));
    assert_eq!(settings["projectAutoMergeOptIn"], json!(true));
    assert_eq!(settings["optedInTaskTypes"], json!(["ImproveLogging"]));
    assert_eq!(settings["sloDeploymentsAllowed"], json!(false));
    assert_eq!(settings["frozenSloCount"], json!(1));
    assert_eq!(settings["evaluatedSloCount"], json!(2));
    assert_eq!(settings["autoRemediationRuleCount"], json!(1));
    assert_eq!(settings["activePolicyRuleCount"], json!(1));
    assert_eq!(settings["connectedRepositoryCount"], json!(1));
    assert_eq!(settings["productionReviewEnabledRepositoryCount"], json!(1));
    assert_eq!(settings["sandboxMode"], json!("isolated-container"));
    assert_eq!(settings["sandboxRuntimeLabel"], json!("Docker"));
    let lanes: Vec<&str> = summary["autonomyLanes"]
        .as_array()
        .map(|lanes| {
            lanes
                .iter()
                .filter_map(|lane| lane["taskType"].as_str())
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(
        lanes,
        vec![
            "ImproveInstrumentation",
            "ImproveLogging",
            "ImproveTracing",
            "FixSensitiveDataInTelemetry",
            "ImproveExceptionHandling",
            "FixException",
        ]
    );
    let logging = lane(&summary, "ImproveLogging").ok_or("no logging lane")?;
    assert_eq!(logging["earnedLevel"], json!(1), "{logging}");
    assert_eq!(logging["activeLevel"], json!(1));
    assert_eq!(logging["sampleCount"], json!(3));
    assert_eq!(logging["verifiedCount"], json!(3));
    assert_eq!(logging["acceptanceRatePercent"], json!(100));
    assert_eq!(logging["label"], json!("Logging Hygiene"));
    assert_eq!(
        logging["nextLevelSummary"],
        json!("Need at least 10 decided pull requests for Level 2 (currently 3/10).")
    );
    let exceptions = lane(&summary, "FixException").ok_or("no exception lane")?;
    assert_eq!(exceptions["earnedLevel"], json!(0));
    assert_eq!(exceptions["regressedCount"], json!(1));
    Ok(())
}

#[tokio::test]
async fn only_a_member_of_the_project_reads_it_and_only_for_their_project() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let (status, _) = h
        .post("/api/closed-loop-overview/summary", None, json!({}))
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, refused) = h.summary(&h.outsider).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        refused["message"],
        json!("You are not authorized to access this project's data.")
    );
    let (status, refused) = h
        .post(
            "/api/closed-loop-overview/summary",
            Some(&h.owner),
            json!({ "projectId": h.other_project.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(refused["message"], json!(ANOTHER_PROJECT_MESSAGE));
    let (status, refused) = h
        .post(
            "/api/closed-loop-overview/summary",
            Some(&h.owner),
            json!({ "windowDays": 3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("Window days must be between 7 and 365.")
    );
    let (status, refused) = h
        .post(
            "/api/closed-loop-overview/summary",
            Some(&h.owner),
            json!({ "codeRepositoryId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        refused["message"],
        json!("Repository not found, or you do not have access to it.")
    );
    // A viewer reads the overview but may not change a lane.
    let (status, summary) = h.summary(&h.viewer).await?;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["canManageAutonomy"], json!(false));
    let (status, refused) = h
        .autonomy(
            &h.viewer,
            json!({ "taskType": "ImproveLogging", "targetLevel": 0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        refused["message"],
        json!(CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE)
    );
    Ok(())
}

#[tokio::test]
async fn a_lane_is_capped_and_freed_within_what_it_earned() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for number in 1..=3 {
        let fix = Fix::merged("ImproveLogging", number, "Verified");
        seed_fix(&h.pool, h.project, h.repository, fix).await?;
    }
    let cap_key = format!("ai-autonomy-lane-cap-{}:project:ImproveLogging", h.project);

    let (status, adjusted) = h
        .autonomy(
            &h.owner,
            json!({ "taskType": "ImproveLogging", "targetLevel": 0 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{adjusted}");
    assert_eq!(adjusted["lane"]["taskType"], json!("ImproveLogging"));
    assert_eq!(adjusted["lane"]["earnedLevel"], json!(1));
    assert_eq!(adjusted["lane"]["activeLevel"], json!(0));
    assert_eq!(adjusted["lane"]["canLoosen"], json!(true));
    assert_eq!(adjusted["projectAutoMergeOptIn"], json!(false));
    assert_eq!(adjusted["optedInTaskTypes"], json!([]));
    let kept: Value = serde_json::from_str(&h.cache.get(&cap_key).await?.ok_or("no cap kept")?)?;
    assert_eq!(kept["maxLevel"], json!(0));
    assert_eq!(kept["projectId"], json!(h.project.to_string()));
    let (_, summary) = h.summary(&h.owner).await?;
    assert_eq!(
        lane(&summary, "ImproveLogging").map(|lane| lane["activeLevel"].clone()),
        Some(json!(0))
    );

    let (status, adjusted) = h
        .autonomy(
            &h.owner,
            json!({ "taskType": "ImproveLogging", "targetLevel": 1 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{adjusted}");
    assert_eq!(adjusted["lane"]["activeLevel"], json!(1));
    assert!(h.cache.get(&cap_key).await?.is_none());

    let (status, refused) = h
        .autonomy(
            &h.owner,
            json!({ "taskType": "ImproveLogging", "targetLevel": 2 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("Cannot set Logging Hygiene to Level 2: Auto-PR + CI Self-Repair because its current earned trust level is Level 1: Auto-PR.")
    );
    let (status, refused) = h
        .autonomy(
            &h.owner,
            json!({ "taskType": "CodeRequest", "targetLevel": 3 }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("Code Requests is not allowlisted for Level 3 policy-gated auto-merge.")
    );
    let (status, refused) = h
        .autonomy(&h.owner, json!({ "taskType": "Nope", "targetLevel": 1 }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["message"],
        json!("A valid code-fix task type is required to adjust autonomy.")
    );
    Ok(())
}

/// What a person holds at Level 0 there is what OneUptime AI starts no pull request of on its
/// own: in one repository or in the whole project, of which the lower level counts.
#[tokio::test]
async fn the_level_a_person_holds_a_lane_at_is_the_one_oneuptime_ai_is_held_to() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for number in 1..=3 {
        let fix = Fix::merged("ImproveLogging", number, "Verified");
        seed_fix(&h.pool, h.project, h.repository, fix).await?;
    }
    let held_in = |kind: CodeFixTaskType, repository: Option<Uuid>| {
        held_at_manual(&h.pool, h.project, kind, repository)
    };
    let choose = |repository: Option<Uuid>, level: i64| {
        h.autonomy(
            &h.owner,
            json!({
                "taskType": "ImproveLogging", "targetLevel": level, "codeRepositoryId": repository,
            }),
        )
    };
    let (logging, here) = (CodeFixTaskType::ImproveLogging, Some(h.repository));
    let held = Some("\"Logging Hygiene\" is held at \"Level 0: Manual\" under AI Insights > Autonomy, so OneUptime AI opens no pull request for it on its own.".to_string());
    assert_eq!(held_in(logging, here).await?, None);

    // In one repository: there alone.
    assert_eq!(choose(here, 0).await?.0, StatusCode::OK);
    assert_eq!(held_in(logging, here).await?, held);
    assert_eq!(held_in(logging, None).await?, None);
    assert_eq!(held_in(logging, Some(Uuid::new_v4())).await?, None);

    // In the whole project: in each repository, and none is raised above it.
    assert_eq!(choose(None, 0).await?.0, StatusCode::OK);
    assert_eq!(held_in(logging, None).await?, held);
    assert_eq!(held_in(logging, Some(Uuid::new_v4())).await?, held);
    assert_eq!(held_in(CodeFixTaskType::ImproveTracing, None).await?, None);
    let (status, refused) = choose(here, 1).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        json!("Cannot set Logging Hygiene to Level 1: Auto-PR in one repository because it is held at Level 0: Manual for the whole project.")
    );

    // Raised for the project, the repository is still held, until it is raised too.
    assert_eq!(choose(None, 1).await?.0, StatusCode::OK);
    assert_eq!(held_in(logging, None).await?, None);
    assert_eq!(held_in(logging, here).await?, held);
    assert_eq!(choose(here, 1).await?.0, StatusCode::OK);
    assert_eq!(held_in(logging, here).await?, None);
    Ok(())
}

/// A kind of fix can be held before it earned a level. While people hold it, it stays on the
/// overview, and they let go of it there, also when it has earned none since.
#[tokio::test]
async fn a_held_lane_stays_on_the_overview_until_people_let_go_of_it() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let kind = CodeFixTaskType::FixPerformance;
    let choose = |level: i64| {
        h.autonomy(
            &h.owner,
            json!({ "taskType": "FixPerformance", "targetLevel": level }),
        )
    };
    let (_, summary) = h.summary(&h.owner).await?;
    assert!(lane(&summary, "FixPerformance").is_none());

    let (status, adjusted) = choose(0).await?;
    assert_eq!(status, StatusCode::OK, "{adjusted}");
    assert_eq!(adjusted["lane"]["heldLevel"], json!(0));
    assert!(held_at_manual(&h.pool, h.project, kind, None)
        .await?
        .is_some());
    let (_, summary) = h.summary(&h.owner).await?;
    let held = lane(&summary, "FixPerformance").ok_or("the held lane is not on the overview")?;
    assert_eq!(held["earnedLevel"], json!(0));
    assert_eq!(held["heldLevel"], json!(0));
    assert_eq!(held["canTighten"], json!(false));
    assert_eq!(held["canLoosen"], json!(true));

    let (status, adjusted) = choose(1).await?;
    assert_eq!(status, StatusCode::OK, "{adjusted}");
    assert_eq!(adjusted["lane"]["activeLevel"], json!(0));
    assert_eq!(adjusted["lane"]["heldLevel"], Value::Null);
    assert_eq!(held_at_manual(&h.pool, h.project, kind, None).await?, None);
    let (_, summary) = h.summary(&h.owner).await?;
    assert!(lane(&summary, "FixPerformance").is_none());

    // Nobody holds it any more, so a higher level is one it has to earn.
    let (status, refused) = choose(1).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(
        refused["message"],
        json!("Cannot set Performance Fixes to Level 1: Auto-PR because its current earned trust level is Level 0: Manual.")
    );

    // Level 3 is one to earn also for a lane that is held.
    for (level, expected) in [(0, StatusCode::OK), (3, StatusCode::BAD_REQUEST)] {
        let request = json!({ "taskType": "ImproveLogging", "targetLevel": level });
        let (status, answer) = h.autonomy(&h.owner, request).await?;
        assert_eq!(status, expected, "{answer}");
    }
    Ok(())
}
