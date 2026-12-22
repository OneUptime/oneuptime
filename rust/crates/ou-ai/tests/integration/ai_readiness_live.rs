//! `POST /api/ai-readiness/code-fix` over live PostgreSQL (Node's `AIReadinessAPI` and
//! `CodeFixReadiness.getProjectReadiness`): whether the project can have AI fix tasks - a
//! repository AI can push to, an LLM provider it may use, a Runner online for its
//! repositories - read from the project's rows, in Node's words, for a person in the project
//! and no one else.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::readiness::{build_ai_readiness_router, CodeFixReadiness};
use ou_ai::code_task::CODE_FIX_NO_LLM_PROVIDER_DETAIL;
use ou_ai::store::pg::PgAiStore;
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

const PROJ: &str = "ad1e0000-0000-4000-8000-000000000001";
const OWNER: &str = "ad1e0000-0000-4000-8000-0000000000a1";
const OUTSIDER: &str = "ad1e0000-0000-4000-8000-0000000000a2";
const REPO: &str = "ad1e0000-0000-4000-8000-0000000000b1";
const SECRET: &str = concat!("ai-readiness-", "live-", "secret");

struct Harness {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    owner: String,
    outsider: String,
}

async fn harness() -> Result<Option<Harness>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Ada Owner', 'ada@example.com', 'ada-readiness', 1, now(), now()),
                  ('{OUTSIDER}', 'Out Sider', 'out@example.com', 'out-readiness', 1, now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "gitHubAppInstallationId", "version", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Ready Co', 'ready-co', '4242', 1, now(), now());"#
    )))
    .execute(&pool)
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let readiness =
        CodeFixReadiness::new(service, pool.clone(), store.clone(), store, billing, false);
    let auth = Arc::new(InMemoryAuthResolver::new(SECRET));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    for (user, permission) in [(OWNER, Some("ProjectOwner")), (OUTSIDER, None)] {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: permission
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
                    permissions: vec![UserPermission::allow(permission)],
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
    let (owner, outsider) = (token(OWNER)?, token(OUTSIDER)?);
    Ok(Some(Harness {
        _db: db,
        pool,
        app: build_ai_readiness_router(auth, Arc::new(readiness)),
        owner,
        outsider,
    }))
}

impl Harness {
    /// The request as a page sends it: `{}`, its session and its project.
    async fn ask(
        &self,
        token: Option<&str>,
        project: Option<&str>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/ai-readiness/code-fix")
            .header("content-type", "application/json");
        if let Some(project) = project {
            request = request.header(HEADER_PROJECT_ID, project);
        }
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(Body::from(json!({}).to_string()))?)
            .await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn run(&self, sql: String) -> TestResult {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn check<'a>(readiness: &'a Value, id: &str) -> Result<&'a Value, String> {
    readiness["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["id"] == id))
        .ok_or_else(|| format!("no {id} check in {readiness}"))
}

#[tokio::test]
async fn a_project_with_nothing_set_up_is_not_ready_and_says_what_is_missing() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (status, readiness) = h.ask(Some(&h.owner), Some(PROJ)).await?;
    assert_eq!(status, StatusCode::OK, "{readiness}");
    assert_eq!(readiness["ready"], false);
    let ids: Vec<&str> = readiness["checks"]
        .as_array()
        .ok_or("checks")?
        .iter()
        .filter_map(|check| check["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        ["repositoryConnected", "llmProvider", "agentAvailable"]
    );
    let repository = check(&readiness, "repositoryConnected")?;
    assert_eq!(repository["ok"], false);
    assert_eq!(repository["title"], "Code repository");
    assert_eq!(
        repository["detail"],
        "AI pushes its fixes to a repository and opens them as pull requests, so it needs one. Connect one in Code: through the GitHub App, or from GitLab, Forgejo, Gitea or any Git server."
    );
    let llm = check(&readiness, "llmProvider")?;
    assert_eq!(llm["ok"], false);
    assert_eq!(llm["detail"], CODE_FIX_NO_LLM_PROVIDER_DETAIL);
    let agent = check(&readiness, "agentAvailable")?;
    assert_eq!(agent["ok"], false);
    assert_eq!(agent["title"], "Runner online");
    assert_eq!(
        agent["detail"],
        "No Runner is online to work in this project's repositories. Each repository works on the Runner it picks in its settings in Code; one that picks none works on the project's default Runner, or on a global Runner when the project has no default."
    );
    Ok(())
}

#[tokio::test]
async fn a_project_with_a_repository_a_shared_provider_and_its_default_runner_is_ready(
) -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.run(format!(
        r#"INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "gitHubAppInstallationId", "mainBranchName", "version", "createdAt", "updatedAt")
           VALUES ('{REPO}', '{PROJ}', 'web', 'web-ready', 'acme', 'web', 'GitHub', '4242', 'main', 1, now(), now());
           INSERT INTO "LlmProvider" ("_id", "projectId", "name", "slug", "llmType", "isGlobalLlm", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), NULL, 'OneUptime AI', 'oneuptime-ai', 'OpenAI', true, 1, now(), now());
           INSERT INTO "Runner" ("_id", "projectId", "name", "slug", "key", "lastAlive", "isProjectDefault", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', 'build-box', 'build-box', 'runner-key', now(), true, 1, now(), now());"#
    ))
    .await?;
    let (status, readiness) = h.ask(Some(&h.owner), Some(PROJ)).await?;
    assert_eq!(status, StatusCode::OK, "{readiness}");
    assert_eq!(readiness["ready"], true, "{readiness}");
    let repository = check(&readiness, "repositoryConnected")?;
    assert_eq!(
        repository["detail"],
        "Connected. The agent pushes its fixes there and opens a pull request where the repository's host has them."
    );
    let llm = check(&readiness, "llmProvider")?;
    assert_eq!(llm["title"], "LLM provider: OneUptime AI");
    assert_eq!(
        llm["detail"],
        "Using \"OneUptime AI\", a shared provider available to every project on this instance. No project provider is needed."
    );
    let agent = check(&readiness, "agentAvailable")?;
    assert_eq!(agent["detail"], "Connected and polling for tasks.");

    // The Runner goes quiet: nothing is online for the repository any more.
    h.run(r#"UPDATE "Runner" SET "lastAlive" = now() - interval '1 hour'"#.to_string())
        .await?;
    let (_, readiness) = h.ask(Some(&h.owner), Some(PROJ)).await?;
    assert_eq!(readiness["ready"], false, "{readiness}");
    assert_eq!(check(&readiness, "agentAvailable")?["ok"], false);
    Ok(())
}

#[tokio::test]
async fn only_a_person_in_the_project_may_ask() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    let (status, answer) = h.ask(None, Some(PROJ)).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
    assert_eq!(
        answer["error"],
        "Authentication required. Please sign in to access this resource."
    );
    let (status, answer) = h.ask(Some(&h.owner), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(answer["error"], "Project ID is required (tenantid header).");
    let (status, answer) = h.ask(Some(&h.outsider), Some(PROJ)).await?;
    assert_eq!(status.as_u16(), 422, "{answer}");
    assert_eq!(answer["error"], "You do not have access to this project.");
    Ok(())
}
