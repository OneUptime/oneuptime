//! `record_deployment` records a deployment or another change as Node's did (#14465): a change
//! event of the caller's project, written through the change events' route as the caller, of the
//! caller's own service or of none - on a Postgres and a ClickHouse database of the test's own,
//! through the MCP endpoint, as an API key and, for a client that signed in, as its delegation
//! token. A caller that may not record a change, or whose credential is read-only, blocked or no
//! one's, records nothing and is told why with the status code Node told it with.
//!
//! Each test makes a Postgres and a ClickHouse database of its own, which takes a while, so each
//! goes through several cases.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use http_body_util::BodyExt as _;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::code_task::CodeTaskApiState;
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::store::pg::PgAiStore;
use ou_ai::usage::AiUsage;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan,
    ResolvedApiKey, SsoCheckStatus, UserSessionClaims,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    DbError, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::closed_loop_tools::{
    CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME, LIST_AI_INSIGHTS_TOOL_NAME,
    LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME, LIST_CODE_TASKS_TOOL_NAME,
    READ_ONLY_CONNECTION_REFUSAL, RECORD_DEPLOYMENT_TOOL_NAME, START_CODE_TASK_TOOL_NAME,
};
use ou_mcp::telemetry_tools::suggestion_for_status;
use ou_mcp::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_A: &str = "a1111111-1111-4111-8111-111111111111";
const PROJECT_B: &str = "b2222222-2222-4222-8222-222222222222";
const BLOCKED_PROJECT: &str = "c4444444-4444-4444-8444-444444444444";
/// Project A's `checkout` service, which keeps its telemetry 30 days.
const CHECKOUT: &str = "d5555555-5555-4555-8555-555555555555";
/// Project B's `billing` service.
const BILLING: &str = "e6666666-6666-4666-8666-666666666666";
const USER: &str = "c3333333-3333-4333-8333-333333333333";
const BLOCKED_USER: &str = "f7777777-7777-4777-8777-777777777777";
const STRANGER: &str = "a8888888-8888-4888-8888-888888888888";
const WRITER_TOKEN: &str = "delegation-token-of-a-client-that-may-write";
const READ_ONLY_TOKEN: &str = "delegation-token-of-a-read-only-client";
const BLOCKED_TOKEN: &str = "delegation-token-of-a-blocked-user";
const STRANGER_TOKEN: &str = "delegation-token-of-someone-not-in-the-project";
const DASHBOARD: &str = "https://oneuptime.test/dashboard";
const DAY_SECONDS: i64 = 86_400;

/// The app's routes as the MCP server calls them in process (`AppRouterApiClient`).
#[derive(Debug, Clone)]
struct Routes(Router);

#[async_trait::async_trait]
impl McpApiClient for Routes {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json");
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let request = request
            .body(Body::from(body.to_string()))
            .map_err(|e| e.to_string())?;
        let response = match self.0.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let status = response.status().as_u16();
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?
            .to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Ok(McpApiResponse { status, body })
    }
}

/// What `PgAuthResolver` refuses a key of a project whose plan has no API keys with
/// (`PlanCutoffCredentialAccess`).
const PLAN_CUTOFF_REFUSAL: &str = "API keys need the Growth plan. This project's plan does not include them, so its API keys stopped working. The keys are kept: upgrade the project to Growth in Project Settings > Billing and Invoices > Billing and they work again.";

/// The in-memory resolver, but for one key, which it refuses as `PgAuthResolver` refuses a key of
/// a project whose plan has no API keys: with a 402, whoever asks.
#[derive(Debug)]
struct WithPlanCutoff {
    resolver: Arc<InMemoryAuthResolver>,
    refused_key: Uuid,
}

#[async_trait::async_trait]
impl AuthResolver for WithPlanCutoff {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.resolver.is_mcp_oauth_enabled().await
    }
    async fn is_enterprise_edition(&self) -> bool {
        self.resolver.is_enterprise_edition().await
    }
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        self.resolver.verify_mcp_delegation(raw_token).await
    }
    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        if key_uuid == self.refused_key {
            return Err(DbError::PaymentRequired(PLAN_CUTOFF_REFUSAL.to_owned()));
        }
        self.resolver.resolve_api_key(key_uuid).await
    }
    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        self.resolver.resolve_user_session(raw_token).await
    }
    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.resolver.is_user_blocked(user_id).await
    }
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.resolver.get_project(project_id).await
    }
    async fn get_current_plan(&self, project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        self.resolver.get_current_plan(project_id).await
    }
    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        self.resolver
            .check_project_sso(user_id, project_id, headers)
            .await
    }
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.resolver.get_user_global_permissions(user_id).await
    }
    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.resolver
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }
    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.resolver.get_user_team_ids(user_id, project_id).await
    }
}

fn grant(permission: &str) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![UserPermission {
            permission: permission.to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        }],
        is_sso_sign_in_awaited: false,
    }
}

/// The projects and their services.
async fn seed(pool: &PgPool) -> TestResult {
    for (project, name) in [(PROJECT_A, "Alpha"), (PROJECT_B, "Beta")] {
        sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(Uuid::parse_str(project)?)
            .bind(name)
            .bind(name.to_lowercase())
            .execute(pool)
            .await?;
    }
    for (service, project, name, days) in [
        (CHECKOUT, PROJECT_A, "checkout", Some(30)),
        (BILLING, PROJECT_B, "billing", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "retainTelemetryDataForDays")
               VALUES ($1, 1, $2, $3, $3, $4)"#,
        )
        .bind(Uuid::parse_str(service)?)
        .bind(Uuid::parse_str(project)?)
        .bind(name)
        .bind(days)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// The API keys the tests call with.
struct Keys {
    writer_a: String,
    writer_b: String,
    viewer_a: String,
    read_only_a: String,
    /// May read project A's incidents and nothing else.
    incidents_a: String,
    /// May read project A's repositories labelled `storefront`, and nothing else.
    storefront_code_a: String,
    /// May read project A's repositories of a label no repository has, and nothing else.
    nobodys_code_a: String,
    blocked_project: String,
    plan_cutoff: String,
    master: String,
}

/// The MCP endpoint and its backend, over the change events' route on `client`'s database.
struct Mcp {
    app: Router,
    backend: PgMcpBackend,
    keys: Keys,
}

fn mcp(pool: &PgPool, client: ClickHouseClient) -> Result<Mcp, Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("closed-loop-tools-signing-key"));
    for (project_id, is_blocked) in [
        (PROJECT_A, false),
        (PROJECT_B, false),
        (BLOCKED_PROJECT, true),
    ] {
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let keys = Keys {
        writer_a: Uuid::new_v4().to_string(),
        writer_b: Uuid::new_v4().to_string(),
        viewer_a: Uuid::new_v4().to_string(),
        read_only_a: Uuid::new_v4().to_string(),
        incidents_a: Uuid::new_v4().to_string(),
        storefront_code_a: Uuid::new_v4().to_string(),
        nobodys_code_a: Uuid::new_v4().to_string(),
        blocked_project: Uuid::new_v4().to_string(),
        plan_cutoff: Uuid::new_v4().to_string(),
        master: Uuid::new_v4().to_string(),
    };
    for (key, project, permission, is_read_only) in [
        (&keys.writer_a, PROJECT_A, "ProjectMember", false),
        (&keys.writer_b, PROJECT_B, "ProjectMember", false),
        (&keys.viewer_a, PROJECT_A, "Viewer", false),
        (&keys.read_only_a, PROJECT_A, "ProjectMember", true),
        (&keys.incidents_a, PROJECT_A, "ReadProjectIncident", false),
        (
            &keys.blocked_project,
            BLOCKED_PROJECT,
            "ProjectOwner",
            false,
        ),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project,
            Uuid::new_v4().to_string(),
            "Deploys",
            grant(permission),
            is_read_only,
        );
    }
    for (key, label) in [
        (&keys.storefront_code_a, STOREFRONT_LABEL),
        (&keys.nobodys_code_a, NOBODYS_LABEL),
    ] {
        let mut access = grant("ReadCodeRepository");
        for permission in &mut access.permissions {
            permission.label_ids = vec![label.to_string()];
        }
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            PROJECT_A,
            Uuid::new_v4().to_string(),
            "Code",
            access,
            false,
        );
    }
    resolver.set_master_api_key(Uuid::parse_str(&keys.master)?, Some(USER.to_string()));
    // Clients that signed in to project A: its member, read and write or read-only; a member
    // who is blocked; and someone who is not in the project.
    for user in [USER, BLOCKED_USER] {
        resolver.set_user_tenant_permissions(user, PROJECT_A, grant("ProjectMember"), Vec::new());
    }
    resolver.block_user(BLOCKED_USER);
    for (token, user_id, can_write) in [
        (WRITER_TOKEN, USER, true),
        (READ_ONLY_TOKEN, USER, false),
        (BLOCKED_TOKEN, BLOCKED_USER, true),
        (STRANGER_TOKEN, STRANGER, true),
    ] {
        resolver.add_mcp_token(
            token,
            McpDelegationClaims {
                grant_id: Uuid::new_v4().to_string(),
                client_id: "client-1".to_string(),
                client_name: "Claude".to_string(),
                user_id: user_id.to_string(),
                project_id: PROJECT_A.to_string(),
                can_write,
            },
        );
    }
    let auth: Arc<dyn AuthResolver> = Arc::new(WithPlanCutoff {
        resolver,
        refused_key: Uuid::parse_str(&keys.plan_cutoff)?,
    });

    let callers = Arc::new(AuthenticatedCallers::new(
        Arc::clone(&auth),
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    let routes = Router::new().nest(
        "/api",
        analytics_router(Arc::new(
            AnalyticsApiState::new(client, callers).with_pg_pool(pool.clone()),
        )),
    );
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "closed-loop-tools-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    // Code, as its own routes run it: start_code_task asks AI through it.
    let store = Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service)));
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        false,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
    let code_tasks = Arc::new(CodeTaskApiState::new(
        Arc::clone(&auth),
        Arc::clone(&service),
        pool.clone(),
        store.clone(),
        store,
        usage,
        billing,
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, Arc::clone(&auth))
        .with_api_client(Arc::new(Routes(routes)))
        .with_dashboard_base_url(DASHBOARD)
        .with_code_tasks(code_tasks);

    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(backend.clone()),
        Arc::new(PgApiKeyVerifier::new(auth)),
    ));
    Ok(Mcp {
        app: build_router(state),
        backend,
        keys,
    })
}

/// Calls `tool` with `arguments` over `/mcp` as `api_key`: whether it failed, and what it said.
async fn call_tool(
    app: &Router,
    api_key: &str,
    tool: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    let body = json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(HEADER_X_API_KEY, api_key)
        .body(Body::from(body.to_string()))?;
    let response = app.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = response.into_body().collect().await?.to_bytes();
    let answer: Value = serde_json::from_slice(&bytes)?;
    let result = &answer["result"];
    Ok((
        result["isError"].as_bool().unwrap_or(false),
        result["structuredContent"].clone(),
    ))
}

/// Calls `record_deployment` with `arguments` over `/mcp` as `api_key`.
async fn record(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(app, api_key, RECORD_DEPLOYMENT_TOOL_NAME, arguments).await
}

/// Calls `tool` with `arguments` as `user_id`, a client signed in to project A with `token`,
/// which may write when `can_write` says so.
async fn call_signed_in(
    backend: &PgMcpBackend,
    tool: &str,
    (token, can_write, user_id): (&str, bool, &str),
    arguments: Value,
) -> Result<Result<Value, McpToolFailure>, Box<dyn std::error::Error>> {
    let catalog = McpCatalog::build_from_schema_ir();
    let descriptor = catalog.find_tool(tool).ok_or(tool)?;
    let ctx = ToolExecutionContext {
        project_id: Some(PROJECT_A.to_string()),
        user_id: Some(user_id.to_string()),
        is_oauth: true,
        delegation_token: Some(token.to_string()),
        can_write,
        ..ToolExecutionContext::default()
    };
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    Ok(backend
        .execute_tool_reporting_status(&catalog, descriptor, &arguments, &ctx)
        .await)
}

/// The change events of `project`, oldest first: their fields, their time in milliseconds, and
/// how long after they were written they stop being kept, in seconds.
async fn change_events(
    client: &ClickHouseClient,
    project: &str,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let rows = client
        .execute(&format!(
            "SELECT _id, projectId, primaryEntityId, primaryEntityType, eventType, title, description, \
             attributes, attributeKeys, toString(toUnixTimestamp64Milli(time)) AS timeMs, \
             toString(toInt64(toUnixTimestamp(retentionDate)) - toInt64(toUnixTimestamp(createdAt))) AS keptSeconds \
             FROM ChangeEventV1 WHERE projectId = '{project}' ORDER BY time FORMAT JSONEachRow"
        ))
        .await?;
    rows.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}

fn number(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn millis_of(answer: &Value) -> Result<i64, Box<dyn std::error::Error>> {
    let time = answer["time"].as_str().ok_or("time")?;
    Ok(DateTime::parse_from_rfc3339(time)?.timestamp_millis())
}

/// A refusal as Node's `buildErrorResult` answered it: the status code, what was wrong, and what
/// the status code tells an agent that holds an API key to do.
fn refused(status: u16, error: &str) -> Value {
    json!({
        "success": false,
        "tool": RECORD_DEPLOYMENT_TOOL_NAME,
        "error": error,
        "statusCode": status,
        "suggestion": suggestion_for_status(status, false),
    })
}

#[tokio::test]
async fn a_change_is_recorded_of_the_callers_own_service_in_its_own_project() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let mcp = mcp(&pool, client.clone())?;

    // Another project's service is no service the caller has: nothing is recorded anywhere.
    let (failed, answer) = record(
        &mcp.app,
        &mcp.keys.writer_a,
        json!({ "serviceId": BILLING, "version": "v9" }),
    )
    .await?;
    assert!(failed);
    assert_eq!(
        answer,
        refused(404, "Service not found (or you do not have access to it).")
    );
    for project in [PROJECT_A, PROJECT_B] {
        assert!(change_events(&client, project).await?.is_empty());
    }

    // A deployment of the caller's own service, named by its ID in any letter case, as Node
    // matched it.
    let before = Utc::now().timestamp_millis();
    let (failed, answer) = record(
        &mcp.app,
        &mcp.keys.writer_a,
        json!({
            "serviceId": CHECKOUT.to_uppercase(),
            "version": " v1.4.2 ",
            "previousVersion": "v1.4.1",
            "commitSha": "abc1234",
            "branch": "main",
            "repositoryUrl": "https://github.com/acme/checkout",
            "pullRequest": "42",
            "environment": "production",
            "description": "  Faster checkout  ",
            "attributes": { "team": "payments", "build": 812, "oneuptime.change.source": "spoofed" },
        }),
    )
    .await?;
    let after = Utc::now().timestamp_millis();
    assert!(!failed, "{answer}");

    // The answer, in Node's shape.
    let id = answer["changeEventId"]
        .as_str()
        .ok_or("changeEventId")?
        .to_owned();
    assert_eq!(Uuid::parse_str(&id)?.get_version_num(), 7, "{answer}");
    let attributes = json!({
        "team": "payments",
        "build": "812",
        "oneuptime.change.source": "api",
        "service.version": "v1.4.2",
        "oneuptime.change.previous_version": "v1.4.1",
        "vcs.ref.head.revision": "abc1234",
        "vcs.ref.head.name": "main",
        "vcs.repository.url.full": "https://github.com/acme/checkout",
        "vcs.change.id": "42",
        "deployment.environment.name": "production",
    });
    let time = millis_of(&answer)?;
    assert!((before..=after).contains(&time), "{answer}");
    let mut expected = json!({
        "success": true,
        "tool": "record_deployment",
        "changeEventId": id,
        "eventType": "deployment",
        "title": "Deploy v1.4.2",
        "serviceId": CHECKOUT,
        "serviceName": "checkout",
        "serviceMatched": true,
        "attributes": attributes,
        "redactionCount": 0,
        "citation": {
            "label": "Recorded deployment: Deploy v1.4.2",
            "url": format!("{DASHBOARD}/{PROJECT_A}/service/{CHECKOUT}"),
        },
    });
    expected["time"] = answer["time"].clone();
    assert_eq!(answer, expected);

    // The change event: project A's, of its service, kept as long as the service keeps its
    // metrics.
    let rows = change_events(&client, PROJECT_A).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(row["_id"], json!(id));
    assert_eq!(row["projectId"], json!(PROJECT_A));
    assert_eq!(row["primaryEntityId"], json!(CHECKOUT));
    assert_eq!(row["primaryEntityType"], json!("OpenTelemetry"));
    assert_eq!(row["eventType"], json!("deployment"));
    assert_eq!(row["title"], json!("Deploy v1.4.2"));
    assert_eq!(row["description"], json!("Faster checkout"));
    assert_eq!(row["attributes"], attributes);
    let mut keys: Vec<&str> = attributes
        .as_object()
        .map(|attributes| attributes.keys().map(String::as_str).collect())
        .unwrap_or_default();
    keys.sort_unstable();
    assert_eq!(row["attributeKeys"], json!(keys));
    assert_eq!(number(&row["timeMs"]), Some(time));
    assert_eq!(number(&row["keptSeconds"]), Some(30 * DAY_SECONDS));
    assert!(change_events(&client, PROJECT_B).await?.is_empty());

    // `billing` is project B's: project A has no service of that name, so the change is
    // project A's own, and names the service in its attributes.
    let (failed, answer) = record(
        &mcp.app,
        &mcp.keys.writer_a,
        json!({
            "title": "  Turned on the new pricing page ",
            "eventType": " FEATURE-FLAG ",
            "serviceName": " billing ",
            "attributes": { "service.name": "" },
        }),
    )
    .await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["eventType"], json!("feature-flag"));
    assert_eq!(answer["title"], json!("Turned on the new pricing page"));
    assert_eq!(answer["serviceId"], Value::Null);
    assert_eq!(answer["serviceName"], json!("billing"));
    assert_eq!(answer["serviceMatched"], json!(false));
    assert_eq!(
        answer["attributes"],
        json!({ "service.name": "billing", "oneuptime.change.source": "api" })
    );
    assert_eq!(
        answer["citation"],
        json!({
            "label": "Recorded feature-flag: Turned on the new pricing page",
            "url": format!("{DASHBOARD}/{PROJECT_A}/metrics"),
        })
    );
    // A change of no resource is kept a year.
    let rows = change_events(&client, PROJECT_A).await?;
    let flag = rows
        .iter()
        .find(|row| row["_id"] == answer["changeEventId"])
        .ok_or("the feature flag's change event")?;
    assert_eq!(flag["primaryEntityId"], Value::Null);
    assert_eq!(flag["primaryEntityType"], Value::Null);
    assert_eq!(flag["description"], json!(""));
    assert_eq!(number(&flag["keptSeconds"]), Some(365 * DAY_SECONDS));
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(change_events(&client, PROJECT_B).await?.is_empty());

    // Project B's key records project B's change of its own service, which keeps no days of
    // its own: it is kept as long as its project keeps telemetry, 15 days when it says none.
    let (failed, theirs) = record(
        &mcp.app,
        &mcp.keys.writer_b,
        json!({ "serviceName": "billing", "version": "2026.12.1" }),
    )
    .await?;
    assert!(!failed, "{theirs}");
    assert_eq!(theirs["serviceId"], json!(BILLING));
    let rows = change_events(&client, PROJECT_B).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["primaryEntityId"], json!(BILLING));
    assert_eq!(rows[0]["title"], json!("Deploy 2026.12.1"));
    assert_eq!(number(&rows[0]["keptSeconds"]), Some(15 * DAY_SECONDS));
    assert_eq!(change_events(&client, PROJECT_A).await?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_caller_or_arguments_node_refused_record_nothing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let mcp = mcp(&pool, client.clone())?;
    let change = json!({ "title": "Rolled back checkout", "eventType": "rollback" });

    // A key whose permissions do not take creating change events is refused by the route.
    let (failed, viewer) = record(&mcp.app, &mcp.keys.viewer_a, change.clone()).await?;
    assert!(failed);
    assert_eq!(viewer["statusCode"], json!(403), "{viewer}");
    assert_eq!(
        viewer["suggestion"],
        json!(suggestion_for_status(403, false))
    );
    assert!(viewer.get("details").is_none(), "{viewer}");

    // A read-only key, a key of a blocked project, a key of a plan that has no API keys, a key no
    // project has, a value that is no key and the Master API Key record nothing, each told why
    // as Node told it.
    let unknown = Uuid::new_v4().to_string();
    for (key, status, error) in [
        (
            mcp.keys.read_only_a.as_str(),
            403,
            READ_ONLY_CONNECTION_REFUSAL,
        ),
        (
            mcp.keys.blocked_project.as_str(),
            403,
            "This project has been blocked.",
        ),
        (mcp.keys.plan_cutoff.as_str(), 402, PLAN_CUTOFF_REFUSAL),
        (unknown.as_str(), 401, "Invalid API Key."),
        ("not-a-key", 401, "Invalid API Key."),
        (mcp.keys.master.as_str(), 401, "Invalid API Key."),
    ] {
        let (failed, answer) = record(&mcp.app, key, change.clone()).await?;
        assert!(failed, "{answer}");
        assert_eq!(answer, refused(status, error));
    }

    // Arguments Node refused, refused as Node refused them - an unexpected one before the
    // caller is looked at.
    for (key, arguments, error) in [
        (
            &mcp.keys.writer_a,
            json!({ "title": "x", "url": "https://example.com", "commit": "abc" }),
            "Unexpected argument(s) for 'record_deployment': commit, url.",
        ),
        (
            &mcp.keys.viewer_a,
            json!({ "title": "x", "url": "https://example.com" }),
            "Unexpected argument(s) for 'record_deployment': url.",
        ),
        (
            &mcp.keys.writer_a,
            json!({}),
            "Provide a non-empty 'title' (or 'version' for a deployment event).",
        ),
        (
            &mcp.keys.writer_a,
            json!({ "eventType": "rollback", "version": "v2" }),
            "Provide a non-empty 'title' (or 'version' for a deployment event).",
        ),
        (
            &mcp.keys.writer_a,
            json!({ "title": "x", "eventType": "Deploy" }),
            "Invalid 'eventType': \"Deploy\". Expected one of: deployment, config-change, scaling, rollback, feature-flag, custom.",
        ),
        (
            &mcp.keys.writer_a,
            json!({ "title": "x", "serviceId": "checkout" }),
            "'serviceId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\".",
        ),
        (
            &mcp.keys.writer_a,
            json!({ "title": "x", "serviceName": 7 }),
            "'serviceName' must be a string.",
        ),
    ] {
        let (failed, answer) = record(&mcp.app, key, arguments).await?;
        assert!(failed, "{answer}");
        assert_eq!(answer, refused(400, error));
    }

    // A client that signed in: read-only, blocked, or no longer in the project.
    for (token, user, can_write, status, error) in [
        (
            READ_ONLY_TOKEN,
            USER,
            false,
            403,
            READ_ONLY_CONNECTION_REFUSAL,
        ),
        (
            BLOCKED_TOKEN,
            BLOCKED_USER,
            true,
            401,
            "Your user account has been blocked.",
        ),
        (
            STRANGER_TOKEN,
            STRANGER,
            true,
            401,
            "You are no longer a member of the project this MCP client is connected to.",
        ),
    ] {
        let failure = call_signed_in(
            &mcp.backend,
            RECORD_DEPLOYMENT_TOOL_NAME,
            (token, can_write, user),
            change.clone(),
        )
        .await?
        .err()
        .ok_or("a caller that may not record a change recorded one")?;
        assert_eq!(failure.status_code, Some(status), "{failure:?}");
        assert_eq!(failure.message, error);
        assert_eq!(failure.details, None);
    }
    assert!(change_events(&client, PROJECT_A).await?.is_empty());
    assert!(change_events(&client, BLOCKED_PROJECT).await?.is_empty());

    // Its member, signed in with read and write access, records it as itself.
    let recorded = call_signed_in(
        &mcp.backend,
        RECORD_DEPLOYMENT_TOOL_NAME,
        (WRITER_TOKEN, true, USER),
        change,
    )
    .await?
    .map_err(|failure| failure.message)?;
    assert_eq!(recorded["title"], json!("Rolled back checkout"));
    assert_eq!(recorded["eventType"], json!("rollback"));
    let rows = change_events(&client, PROJECT_A).await?;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["_id"], recorded["changeEventId"]);
    Ok(())
}

#[tokio::test]
async fn a_change_far_from_now_is_recorded_now_and_its_title_is_redacted_in_the_answer(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    let mcp = mcp(&pool, client.clone())?;
    let key = &mcp.keys.writer_a;

    // An hour ago, as an ISO time and as seconds since 1970: recorded when it was.
    let hour_ago = Utc::now() - ChronoDuration::hours(1);
    let (_, iso) = record(
        &mcp.app,
        key,
        json!({
            "title": "Scaled up",
            "eventType": "scaling",
            "time": hour_ago.to_rfc3339_opts(SecondsFormat::Millis, true),
        }),
    )
    .await?;
    assert_eq!(millis_of(&iso)?, hour_ago.timestamp_millis(), "{iso}");
    assert!(
        iso["attributes"].get("oneuptime.original_time").is_none(),
        "{iso}"
    );
    let (_, seconds) = record(
        &mcp.app,
        key,
        json!({ "title": "Scaled down", "eventType": "scaling", "time": hour_ago.timestamp() }),
    )
    .await?;
    assert_eq!(
        millis_of(&seconds)?,
        hour_ago.timestamp() * 1000,
        "{seconds}"
    );

    // More than a year ago, or more than an hour ahead: recorded now, with the time it was sent
    // as JavaScript writes a date.
    for (time, original) in [
        (
            json!("2020-01-01T00:00:00Z"),
            "Wed Jan 01 2020 00:00:00 GMT+0000 (Coordinated Universal Time)",
        ),
        (
            json!("2099-06-15T12:30:00.000Z"),
            "Mon Jun 15 2099 12:30:00 GMT+0000 (Coordinated Universal Time)",
        ),
    ] {
        let before = Utc::now().timestamp_millis();
        let (failed, answer) = record(
            &mcp.app,
            key,
            json!({ "title": "Backfilled", "time": time }),
        )
        .await?;
        assert!(!failed, "{answer}");
        assert!(millis_of(&answer)? >= before, "{answer}");
        assert_eq!(
            answer["attributes"]["oneuptime.original_time"],
            json!(original)
        );
    }
    // A time that is no date is no time: now.
    let before = Utc::now().timestamp_millis();
    let (_, unread) = record(
        &mcp.app,
        key,
        json!({ "title": "Sometime", "time": "last tuesday" }),
    )
    .await?;
    assert!(millis_of(&unread)? >= before, "{unread}");
    assert!(
        unread["attributes"]
            .get("oneuptime.original_time")
            .is_none(),
        "{unread}"
    );

    // What a title should not show is kept out of the answer, and counted; the change event
    // keeps the title it was given, as Node's did.
    let title = "Hotfix by jane@example.com with password=hunter2";
    let (failed, answer) = record(&mcp.app, key, json!({ "title": title })).await?;
    assert!(!failed, "{answer}");
    let shown = answer["title"].as_str().ok_or("title")?;
    assert!(
        !shown.contains("jane@example.com") && !shown.contains("hunter2"),
        "{answer}"
    );
    assert!(
        number(&answer["redactionCount"]).is_some_and(|count| count >= 2),
        "{answer}"
    );
    assert_eq!(
        answer["citation"]["label"],
        json!(format!("Recorded deployment: {shown}"))
    );

    let rows = change_events(&client, PROJECT_A).await?;
    assert_eq!(rows.len(), 6, "{rows:?}");
    assert_eq!(
        number(&rows[0]["timeMs"]),
        Some(hour_ago.timestamp() * 1000)
    );
    let hotfix = rows
        .iter()
        .find(|row| row["_id"] == answer["changeEventId"])
        .ok_or("the hotfix's change event")?;
    assert_eq!(hotfix["title"], json!(title));
    Ok(())
}

// ============================================================================
// `list_ai_insights`
// ============================================================================

/// Inserts `row`'s fields as a row of the Postgres table `table`; every other column is its
/// default.
async fn insert_row(pool: &PgPool, table: &str, row: Value) -> TestResult {
    let columns = row
        .as_object()
        .map(|row| {
            row.keys()
                .map(|key| format!("\"{key}\""))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"{table}\" ({columns}) SELECT {columns} FROM jsonb_populate_record(NULL::\"{table}\", $1)"
    )))
    .bind(&row)
    .execute(pool)
    .await
    .map_err(|error| format!("{table} {row}: {error}"))?;
    Ok(())
}

/// Makes an AI insight of `project`, last seen `days` ago, with `fields`: its ID.
async fn insight(
    pool: &PgPool,
    project: &str,
    title: &str,
    days: i64,
    fields: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    let seen =
        (Utc::now() - ChronoDuration::days(days)).to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut row = json!({
        "_id": id, "version": 1, "projectId": project, "title": title,
        "insightType": "ExceptionSpike", "status": "Detected", "severity": "High",
        "fingerprint": title, "detailMarkdown": format!("Evidence of {title}"),
        "firstSeenAt": seen, "lastSeenAt": seen, "occurrenceCount": 2,
    });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    insert_row(pool, "AIInsight", row).await?;
    Ok(id)
}

/// Makes `USER`, project A's member who signs in, a person OneUptime knows: what an AI run they
/// asked for, or an incident they are named on, names.
async fn member(pool: &PgPool) -> TestResult {
    insert_row(
        pool,
        "User",
        json!({
            "_id": USER, "version": 1, "email": "member@alpha.test", "name": "Member",
            "slug": "member",
        }),
    )
    .await
}

/// Makes an AI run of project A of `run_type`, asked for by `user` or by no one: its ID.
async fn ai_run(
    pool: &PgPool,
    run_type: &str,
    user: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    insert_row(
        pool,
        "AIRun",
        json!({ "_id": id, "version": 1, "projectId": PROJECT_A, "runType": run_type, "userId": user }),
    )
    .await?;
    Ok(id)
}

/// Calls `list_ai_insights` over `/mcp` as `api_key`.
async fn list_insights(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(app, api_key, LIST_AI_INSIGHTS_TOOL_NAME, arguments).await
}

/// The titles of the insights an answer lists, in order.
fn titles(answer: &Value) -> Vec<&str> {
    answer["insights"]
        .as_array()
        .map(|insights| {
            insights
                .iter()
                .filter_map(|insight| insight["title"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn insights_are_listed_as_far_as_the_caller_may_read_them_and_the_ai_runs_behind_them(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    member(&pool).await?;
    // OneUptime's own investigation, which the project reads, and a person's chat, which only
    // that person reads.
    let investigation = ai_run(&pool, "Investigation", None).await?;
    let chat = ai_run(&pool, "Chat", Some(USER)).await?;
    let long_triage = format!("The deploy broke the cart. {}", "x".repeat(700));
    let spike = insight(
        &pool,
        PROJECT_A,
        "Checkout exceptions spiked",
        1,
        json!({
            "telemetryServiceId": CHECKOUT, "serviceName": "checkout",
            "triageAiRunId": investigation, "triageSummaryMarkdown": long_triage,
            "evidence": { "count": 42, "service": "checkout" },
        }),
    )
    .await?;
    let latency = insight(
        &pool,
        PROJECT_A,
        "Cart latency regressed",
        2,
        json!({ "insightType": "TraceLatencyRegression", "severity": "Medium", "triageAiRunId": chat }),
    )
    .await?;
    insight(
        &pool,
        PROJECT_A,
        "Queue depth drifted",
        45,
        json!({ "insightType": "MetricDrift", "severity": "Low", "humanVerdict": "Dismissed" }),
    )
    .await?;
    insight(&pool, PROJECT_B, "Billing exceptions spiked", 1, json!({})).await?;
    let Mcp { app, backend, keys } = mcp(&pool, client)?;

    // An API key reads the month's insights, but not one a person's own AI run triaged.
    let (failed, listed) = list_insights(&app, &keys.writer_a, json!({})).await?;
    assert!(!failed, "{listed}");
    assert_eq!(titles(&listed), ["Checkout exceptions spiked"], "{listed}");
    assert_eq!(listed["success"], json!(true));
    assert_eq!(listed["tool"], json!(LIST_AI_INSIGHTS_TOOL_NAME));
    assert_eq!(
        (
            &listed["returnedCount"],
            &listed["totalCount"],
            &listed["skip"],
            &listed["limit"],
            &listed["hasMore"]
        ),
        (&json!(1), &json!(1), &json!(0), &json!(20), &json!(false))
    );
    let first = &listed["insights"][0];
    assert_eq!(first["id"], json!(spike));
    assert_eq!(first["serviceId"], json!(CHECKOUT));
    assert_eq!(first["serviceName"], json!("checkout"));
    assert_eq!(first["insightType"], json!("ExceptionSpike"));
    assert_eq!(first["severity"], json!("High"));
    assert_eq!(first["occurrenceCount"], json!(2));
    assert_eq!(first["triageAiRunId"], json!(investigation));
    assert_eq!(first["fixAiRunId"], Value::Null);
    assert_eq!(first["humanVerdict"], Value::Null);
    assert!(
        first["lastSeenAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z')),
        "{first}"
    );
    // A list holds a triage summary to 600 characters, and says it cut one.
    let triage = first["triageSummary"].as_str().unwrap_or_default();
    assert_eq!(triage.chars().count(), 600, "{triage}");
    assert!(triage.starts_with("The deploy broke the cart.") && triage.ends_with('\u{2026}'));
    assert_eq!(listed["isTruncated"], json!(true));
    assert!(first.get("detailMarkdown").is_none() && first.get("evidence").is_none());
    assert_eq!(
        first["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/ai/insights/{spike}"))
    );
    assert_eq!(
        listed["citation"],
        json!({ "label": "AI Insights (1 of 1)", "url": format!("{DASHBOARD}/{PROJECT_A}/ai/insights") })
    );
    // A read-only key reads them too.
    let (failed, read_only) = list_insights(&app, &keys.read_only_a, json!({})).await?;
    assert!(!failed, "{read_only}");
    assert_eq!(titles(&read_only), ["Checkout exceptions spiked"]);

    // The person whose chat triaged one reads it too, counted.
    let signed_in = (READ_ONLY_TOKEN, false, USER);
    let theirs = call_signed_in(&backend, LIST_AI_INSIGHTS_TOOL_NAME, signed_in, json!({}))
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    assert_eq!(
        titles(&theirs),
        ["Checkout exceptions spiked", "Cart latency regressed"],
        "{theirs}"
    );
    assert_eq!(theirs["totalCount"], json!(2));

    // Further back, by severity in any case, and by verdict.
    let (_, longer) = list_insights(&app, &keys.writer_a, json!({ "lookbackDays": 60 })).await?;
    assert_eq!(
        titles(&longer),
        ["Checkout exceptions spiked", "Queue depth drifted"]
    );
    let (_, low) = list_insights(
        &app,
        &keys.writer_a,
        json!({ "lookbackDays": 60, "severity": " low " }),
    )
    .await?;
    assert_eq!(titles(&low), ["Queue depth drifted"]);
    let (_, dismissed) = list_insights(
        &app,
        &keys.writer_a,
        json!({ "lookbackDays": 90, "humanVerdict": "Dismissed" }),
    )
    .await?;
    assert_eq!(titles(&dismissed), ["Queue depth drifted"]);

    // One by its id, with its evidence; not one a person's own AI run triaged.
    let (_, one) = list_insights(&app, &keys.writer_a, json!({ "insightId": spike })).await?;
    assert_eq!(titles(&one), ["Checkout exceptions spiked"]);
    assert_eq!(
        one["insights"][0]["detailMarkdown"],
        json!("Evidence of Checkout exceptions spiked")
    );
    assert_eq!(
        one["insights"][0]["evidence"],
        json!({ "count": 42, "service": "checkout" })
    );
    assert_eq!(
        one["citation"],
        json!({
            "label": format!("AI Insight {spike}"),
            "url": format!("{DASHBOARD}/{PROJECT_A}/ai/insights/{spike}"),
        })
    );
    let (_, hidden) = list_insights(&app, &keys.writer_a, json!({ "insightId": latency })).await?;
    assert_eq!(hidden["returnedCount"], json!(0), "{hidden}");
    assert_eq!(hidden["totalCount"], json!(0));

    // Another project's key reads its own.
    let (_, theirs) = list_insights(&app, &keys.writer_b, json!({})).await?;
    assert_eq!(titles(&theirs), ["Billing exceptions spiked"]);

    // What Node refused, refused in its words.
    for (arguments, status, error) in [
        (
            json!({ "since": "yesterday" }),
            400,
            "Unexpected argument(s) for 'list_ai_insights': since.",
        ),
        (
            json!({ "severity": "Urgent" }),
            400,
            "Invalid 'severity': \"Urgent\". Expected one of: High, Medium, Low.",
        ),
        (
            json!({ "insightId": "not-a-uuid" }),
            400,
            "'insightId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\".",
        ),
        (
            json!({ "lookbackDays": "seven" }),
            400,
            "Numeric pagination parameter is invalid.",
        ),
    ] {
        let (failed, answer) = list_insights(&app, &keys.writer_a, arguments.clone()).await?;
        assert!(failed, "{arguments}: {answer}");
        assert_eq!(answer["statusCode"], json!(status), "{arguments}: {answer}");
        assert_eq!(answer["error"], json!(error), "{arguments}: {answer}");
    }
    // Whoever may not read insights reads none; nor does the Master API Key or a blocked project.
    for key in [&keys.viewer_a, &keys.master, &keys.blocked_project] {
        let (failed, answer) = list_insights(&app, key, json!({})).await?;
        assert!(failed, "{answer}");
        assert!(answer.get("insights").is_none(), "{answer}");
    }
    Ok(())
}

// ============================================================================
// `list_auto_remediation_suggestions`
// ============================================================================

/// Calls `list_auto_remediation_suggestions` over `/mcp` as `api_key`.
async fn list_suggestions(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(
        app,
        api_key,
        LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
        arguments,
    )
    .await
}

/// The ids of the suggestions an answer lists, in order.
fn suggestion_ids(answer: &Value) -> Vec<&str> {
    answer["suggestions"]
        .as_array()
        .map(|suggestions| {
            suggestions
                .iter()
                .filter_map(|suggestion| suggestion["id"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

/// A row of one of project A's ordered lists (an incident's or alert's state or severity): its
/// ID.
async fn list_row(
    pool: &PgPool,
    table: &str,
    name: &str,
    flag: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    let mut row = json!({
        "_id": id, "version": 1, "projectId": PROJECT_A, "name": name, "color": "#dc2626",
        "order": 1, "slug": format!("{}-{id}", name.to_lowercase()),
    });
    if let Some(row) = row.as_object_mut() {
        if !flag.is_empty() {
            row.insert(flag.to_owned(), json!(true));
        }
        if !(table.ends_with("Severity") || table == "IncidentState") {
            row.remove("slug");
        }
    }
    insert_row(pool, table, row).await?;
    Ok(id)
}

/// A suggestion of `project`, made `minutes` ago, with `fields`: its ID.
async fn suggestion(
    pool: &PgPool,
    project: &str,
    minutes: i64,
    fields: Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    let made = (Utc::now() - ChronoDuration::minutes(minutes))
        .to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut row = json!({
        "_id": id, "version": 1, "projectId": project, "status": "Suggested",
        "executionMode": "Suggest", "suggestionType": "Runbook",
        "autoResolveOnRecovery": false, "createdAt": made, "updatedAt": made,
    });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    insert_row(pool, "AutoRemediationSuggestion", row).await?;
    Ok(id)
}

#[tokio::test]
async fn suggestions_are_listed_only_about_incidents_and_alerts_the_caller_sees() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    member(&pool).await?;
    let state = list_row(&pool, "IncidentState", "Identified", "isCreatedState").await?;
    let severity = list_row(&pool, "IncidentSeverity", "Critical", "").await?;
    let alert_state = list_row(&pool, "AlertState", "Created", "isCreatedState").await?;
    let alert_severity = list_row(&pool, "AlertSeverity", "High", "").await?;
    let incident = |title: &str, private: bool| {
        let id = Uuid::new_v4().to_string();
        let row = json!({
            "_id": id, "version": 1, "projectId": PROJECT_A, "title": title,
            "slug": format!("incident-{id}"), "isPrivate": private,
            "currentIncidentStateId": state, "incidentSeverityId": severity,
        });
        (id, row)
    };
    let (public_incident, row) = incident("Checkout is slow", false);
    insert_row(&pool, "Incident", row).await?;
    // A private incident only the person named on it sees.
    let (private_incident, row) = incident("Card data exposed", true);
    insert_row(&pool, "Incident", row).await?;
    insert_row(
        &pool,
        "IncidentOwnerUser",
        json!({
            "_id": Uuid::new_v4().to_string(), "version": 1, "projectId": PROJECT_A,
            "incidentId": private_incident, "userId": USER,
        }),
    )
    .await?;
    let alert = Uuid::new_v4().to_string();
    insert_row(
        &pool,
        "Alert",
        json!({
            "_id": alert, "version": 1, "projectId": PROJECT_A, "title": "Disk is full",
            "currentAlertStateId": alert_state, "alertSeverityId": alert_severity,
        }),
    )
    .await?;
    // A person's own chat, which only that person reads.
    let chat = ai_run(&pool, "Chat", Some(USER)).await?;

    let on_public = suggestion(
        &pool,
        PROJECT_A,
        40,
        json!({ "incidentId": public_incident, "runbookNameSnapshot": "Restart checkout" }),
    )
    .await?;
    let on_private = suggestion(
        &pool,
        PROJECT_A,
        30,
        json!({ "incidentId": private_incident, "rationaleMarkdown": "Rotate the leaked card keys" }),
    )
    .await?;
    let on_alert = suggestion(
        &pool,
        PROJECT_A,
        20,
        json!({
            "alertId": alert, "status": "AutoExecuted", "executionMode": "FullAuto",
            "suggestionType": "CommandPlan", "verificationStatus": "Verified",
            "verificationNote": "Disk usage fell to 40%", "ruleNameSnapshot": "Disk fills",
            "rationaleMarkdown": "Clear old logs. Authorization: Bearer abcdefghijklmnop0123",
            "commandPlan": { "steps": [{ "command": "rm -rf /var/log/old" }] },
        }),
    )
    .await?;
    let from_chat = suggestion(&pool, PROJECT_A, 10, json!({ "aiRunId": chat })).await?;
    let of_b = suggestion(&pool, PROJECT_B, 5, json!({})).await?;
    let Mcp { app, backend, keys } = mcp(&pool, client)?;

    // An API key sees no private incident, and no person's own AI run: the public incident's
    // and the alert's, the latest first.
    let (failed, listed) = list_suggestions(&app, &keys.writer_a, json!({})).await?;
    assert!(!failed, "{listed}");
    assert_eq!(
        suggestion_ids(&listed),
        [on_alert.as_str(), &on_public],
        "{listed}"
    );
    assert_eq!(listed["success"], json!(true));
    assert_eq!(
        listed["tool"],
        json!(LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME)
    );
    assert_eq!(
        (
            &listed["returnedCount"],
            &listed["totalCount"],
            &listed["skip"],
            &listed["limit"],
            &listed["hasMore"]
        ),
        (&json!(2), &json!(2), &json!(0), &json!(20), &json!(false))
    );
    let fixed = &listed["suggestions"][0];
    assert_eq!(fixed["status"], json!("AutoExecuted"));
    assert_eq!(fixed["executionMode"], json!("FullAuto"));
    assert_eq!(fixed["suggestionType"], json!("CommandPlan"));
    assert_eq!(fixed["verificationStatus"], json!("Verified"));
    assert_eq!(fixed["verificationNote"], json!("Disk usage fell to 40%"));
    assert_eq!(fixed["alertId"], json!(alert));
    assert_eq!(fixed["incidentId"], Value::Null);
    assert_eq!(fixed["ruleName"], json!("Disk fills"));
    assert_eq!(fixed["runbookName"], Value::Null);
    // Its rationale with the token taken out as `ToolResultSerializer` takes it out, counted,
    // and its plan as JSON.
    let rationale = "Clear old logs. Authorization: Bearer abcdefghijklmnop0123";
    let redacted = ou_ai::ToolResultSerializer::redact_and_omit_embedded_data(
        rationale,
        ou_ai::RedactionOptions::default(),
    );
    assert!(!redacted.text.contains("abcdefghijklmnop0123"));
    assert_eq!(fixed["rationaleMarkdown"], json!(redacted.text));
    assert_eq!(listed["redactionCount"], json!(redacted.redaction_count));
    assert!(
        !listed.to_string().contains("abcdefghijklmnop0123"),
        "{listed}"
    );
    assert_eq!(
        fixed["commandPlan"],
        json!({ "steps": [{ "command": "rm -rf /var/log/old" }] })
    );
    assert!(
        fixed["createdAt"]
            .as_str()
            .is_some_and(|at| at.ends_with('Z')),
        "{fixed}"
    );
    assert_eq!(
        fixed["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/alerts/{alert}"))
    );
    let proposed = &listed["suggestions"][1];
    assert_eq!(proposed["runbookName"], json!("Restart checkout"));
    assert!(proposed.get("rationaleMarkdown").is_none(), "{proposed}");
    assert_eq!(
        proposed["url"],
        json!(format!(
            "{DASHBOARD}/{PROJECT_A}/incidents/{public_incident}"
        ))
    );
    assert_eq!(
        listed["citation"],
        json!({
            "label": "Auto-Remediation Suggestions (2 of 2)",
            "url": format!("{DASHBOARD}/{PROJECT_A}/ai"),
        })
    );
    assert!(!listed.to_string().contains("leaked card keys"), "{listed}");

    // Asked about the private incident, it answers as for one that is not there.
    let (failed, unseen) = list_suggestions(
        &app,
        &keys.writer_a,
        json!({ "incidentId": private_incident }),
    )
    .await?;
    assert!(!failed, "{unseen}");
    assert_eq!(
        unseen,
        json!({
            "success": true, "tool": LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME,
            "returnedCount": 0, "totalCount": 0, "skip": 0, "limit": 20, "hasMore": false,
            "isTruncated": false, "redactionCount": 0, "suggestions": [],
            "citation": { "label": "Auto-Remediation Suggestions (0)" },
        })
    );

    // The person named on the private incident sees its suggestion, and their chat's.
    let signed_in = (READ_ONLY_TOKEN, false, USER);
    let tool = LIST_AUTO_REMEDIATION_SUGGESTIONS_TOOL_NAME;
    let theirs = call_signed_in(&backend, tool, signed_in, json!({}))
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    assert_eq!(
        suggestion_ids(&theirs),
        [from_chat.as_str(), &on_alert, &on_private, &on_public],
        "{theirs}"
    );
    let about_private = json!({ "incidentId": private_incident });
    let one = call_signed_in(&backend, tool, signed_in, about_private)
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    assert_eq!(suggestion_ids(&one), [on_private.as_str()], "{one}");
    assert_eq!(
        one["suggestions"][0]["rationaleMarkdown"],
        json!("Rotate the leaked card keys")
    );
    assert_eq!(
        one["citation"]["url"],
        json!(format!(
            "{DASHBOARD}/{PROJECT_A}/incidents/{private_incident}"
        ))
    );

    // By the alert, by status in any case, by verification, and a page of one.
    let (_, by_alert) = list_suggestions(&app, &keys.writer_a, json!({ "alertId": alert })).await?;
    assert_eq!(suggestion_ids(&by_alert), [on_alert.as_str()]);
    assert_eq!(
        by_alert["citation"]["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/alerts/{alert}"))
    );
    let (_, executed) =
        list_suggestions(&app, &keys.writer_a, json!({ "status": " autoexecuted " })).await?;
    assert_eq!(suggestion_ids(&executed), [on_alert.as_str()]);
    let (_, verified) = list_suggestions(
        &app,
        &keys.writer_a,
        json!({ "verificationStatus": "Verified" }),
    )
    .await?;
    assert_eq!(suggestion_ids(&verified), [on_alert.as_str()]);
    let (_, page) = list_suggestions(&app, &keys.writer_a, json!({ "limit": 1 })).await?;
    assert_eq!(suggestion_ids(&page), [on_alert.as_str()]);
    assert_eq!(
        (&page["totalCount"], &page["hasMore"]),
        (&json!(2), &json!(true))
    );
    // A read-only key reads them too; another project's key reads its own.
    let (failed, read_only) = list_suggestions(&app, &keys.read_only_a, json!({})).await?;
    assert!(!failed, "{read_only}");
    assert_eq!(suggestion_ids(&read_only), [on_alert.as_str(), &on_public]);
    let (_, of_theirs) = list_suggestions(&app, &keys.writer_b, json!({})).await?;
    assert_eq!(suggestion_ids(&of_theirs), [of_b.as_str()]);

    // What Node refused, refused in its words.
    for (arguments, error) in [
        (
            json!({ "since": "yesterday" }),
            "Unexpected argument(s) for 'list_auto_remediation_suggestions': since.",
        ),
        (
            json!({ "status": "Running" }),
            "Invalid 'status': \"Running\". Expected one of: Planning, Suggested, Approved, AutoExecuted, Dismissed, NoneApplicable.",
        ),
        (
            json!({ "alertId": "not-a-uuid" }),
            "'alertId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\".",
        ),
    ] {
        let (failed, answer) = list_suggestions(&app, &keys.writer_a, arguments.clone()).await?;
        assert!(failed, "{arguments}: {answer}");
        assert_eq!(answer["statusCode"], json!(400), "{arguments}: {answer}");
        assert_eq!(answer["error"], json!(error), "{arguments}: {answer}");
    }
    // A Viewer may not read suggestions; nor does the Master API Key or a blocked project.
    for key in [&keys.viewer_a, &keys.master, &keys.blocked_project] {
        let (failed, answer) = list_suggestions(&app, key, json!({})).await?;
        assert!(failed, "{answer}");
        assert!(answer.get("suggestions").is_none(), "{answer}");
    }
    Ok(())
}

// ============================================================================
// `confirm_or_dismiss_insight`
// ============================================================================

/// Calls `confirm_or_dismiss_insight` over `/mcp` as `api_key`.
async fn judge(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(
        app,
        api_key,
        CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME,
        arguments,
    )
    .await
}

/// An insight's verdict, whom it names, whether it is dated, and the insight's status, as
/// stored.
type StoredVerdict = (Option<String>, Option<Uuid>, bool, String);

async fn verdict_of(pool: &PgPool, id: &str) -> Result<StoredVerdict, Box<dyn std::error::Error>> {
    let (verdict, by, at, status): (Option<String>, Option<Uuid>, Option<DateTime<Utc>>, String) =
        sqlx::query_as(
            r#"SELECT "humanVerdict", "humanVerdictByUserId", "humanVerdictAt", "status"
               FROM "AIInsight" WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(id)?)
        .fetch_one(pool)
        .await?;
    Ok((verdict, by, at.is_some(), status))
}

#[tokio::test]
async fn a_verdict_is_given_on_an_insight_the_caller_may_read_and_on_no_other() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    member(&pool).await?;
    let chat = ai_run(&pool, "Chat", Some(USER)).await?;
    let spike = insight(&pool, PROJECT_A, "Checkout exceptions spiked", 1, json!({})).await?;
    let from_chat = insight(
        &pool,
        PROJECT_A,
        "Cart latency regressed",
        1,
        json!({ "triageAiRunId": chat }),
    )
    .await?;
    let billing = insight(&pool, PROJECT_B, "Billing exceptions spiked", 1, json!({})).await?;
    let Mcp { app, backend, keys } = mcp(&pool, client)?;

    // An API key confirms one: the verdict is kept and dated, names no person, and the insight
    // stays open.
    let (failed, confirmed) = judge(
        &app,
        &keys.writer_a,
        json!({ "insightId": spike, "verdict": " confirmed " }),
    )
    .await?;
    assert!(!failed, "{confirmed}");
    assert_eq!(
        confirmed,
        json!({
            "success": true, "tool": CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME, "insightId": spike,
            "verdict": "Confirmed", "status": "Detected",
            "citation": {
                "label": format!("AI Insight Confirmed: {spike}"),
                "url": format!("{DASHBOARD}/{PROJECT_A}/ai/insights/{spike}"),
            },
        })
    );
    assert_eq!(
        verdict_of(&pool, &spike).await?,
        (
            Some("Confirmed".to_owned()),
            None,
            true,
            "Detected".to_owned()
        )
    );
    // Dismissing closes it; confirming it again reopens it, where an insight with no AI fix
    // opens.
    let (_, dismissed) = judge(
        &app,
        &keys.writer_a,
        json!({ "insightId": spike, "verdict": "Dismissed" }),
    )
    .await?;
    assert_eq!(dismissed["status"], json!("Dismissed"));
    assert_eq!(verdict_of(&pool, &spike).await?.3, "Dismissed");
    let (_, reopened) = judge(
        &app,
        &keys.writer_a,
        json!({ "insightId": spike, "verdict": "Confirmed" }),
    )
    .await?;
    assert_eq!(reopened["status"], json!("ActionRequired"));
    assert_eq!(verdict_of(&pool, &spike).await?.3, "ActionRequired");

    // A person signed in with write access is named on the verdict they give, on the insight
    // their own chat triaged; a read-only connection gives none.
    let tool = CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME;
    let dismiss_theirs = json!({ "insightId": from_chat, "verdict": "Dismissed" });
    let read_only = (READ_ONLY_TOKEN, false, USER);
    let refused = call_signed_in(&backend, tool, read_only, dismiss_theirs.clone())
        .await?
        .err()
        .ok_or("a read-only connection gave a verdict")?;
    assert_eq!(refused.status_code, Some(403), "{refused:?}");
    assert_eq!(refused.message, READ_ONLY_CONNECTION_REFUSAL);
    assert_eq!(verdict_of(&pool, &from_chat).await?.0, None);
    let writer = (WRITER_TOKEN, true, USER);
    let answer = call_signed_in(&backend, tool, writer, dismiss_theirs)
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
    assert_eq!(answer["status"], json!("Dismissed"), "{answer}");
    assert_eq!(
        verdict_of(&pool, &from_chat).await?,
        (
            Some("Dismissed".to_owned()),
            Some(Uuid::parse_str(USER)?),
            true,
            "Dismissed".to_owned()
        )
    );

    // The insight a person's chat triaged is not the API key's to judge, nor is another
    // project's: neither is found, and each is left as it was.
    let theirs_before = verdict_of(&pool, &from_chat).await?;
    let billing_before = verdict_of(&pool, &billing).await?;
    for id in [&from_chat, &billing] {
        let (failed, answer) = judge(
            &app,
            &keys.writer_a,
            json!({ "insightId": id, "verdict": "Confirmed" }),
        )
        .await?;
        assert!(failed, "{answer}");
        assert_eq!(answer["statusCode"], json!(404), "{answer}");
        assert_eq!(
            answer["error"],
            json!("AI Insight not found (or you do not have access to it).")
        );
    }
    assert_eq!(verdict_of(&pool, &from_chat).await?, theirs_before);
    assert_eq!(verdict_of(&pool, &billing).await?, billing_before);

    // What Node refused, refused in its words.
    for (arguments, error) in [
        (
            json!({ "insightId": spike }),
            "verdict is required and must be \"Confirmed\" or \"Dismissed\".",
        ),
        (
            json!({ "insightId": spike, "verdict": "Maybe" }),
            "Invalid 'verdict': \"Maybe\". Expected one of: Confirmed, Dismissed.",
        ),
        (
            json!({ "verdict": "Confirmed" }),
            "'insightId' is required.",
        ),
        (
            json!({ "insightId": spike, "verdict": "Confirmed", "note": "real" }),
            "Unexpected argument(s) for 'confirm_or_dismiss_insight': note.",
        ),
    ] {
        let (failed, answer) = judge(&app, &keys.writer_a, arguments.clone()).await?;
        assert!(failed, "{arguments}: {answer}");
        assert_eq!(answer["statusCode"], json!(400), "{arguments}: {answer}");
        assert_eq!(answer["error"], json!(error), "{arguments}: {answer}");
    }
    // A read-only key, a key of a blocked project and the Master API Key give no verdict, each
    // told why as Node told it; nor does a Viewer, whose permissions do not read insights.
    let stored = verdict_of(&pool, &spike).await?;
    let dismiss = json!({ "insightId": spike, "verdict": "Dismissed" });
    for (key, status, error) in [
        (&keys.read_only_a, 403, READ_ONLY_CONNECTION_REFUSAL),
        (&keys.blocked_project, 403, "This project has been blocked."),
        (&keys.master, 401, "Invalid API Key."),
    ] {
        let (failed, answer) = judge(&app, key, dismiss.clone()).await?;
        assert!(failed, "{answer}");
        assert_eq!(
            answer,
            json!({
                "success": false, "tool": CONFIRM_OR_DISMISS_INSIGHT_TOOL_NAME, "error": error,
                "statusCode": status, "suggestion": suggestion_for_status(status, false),
            })
        );
    }
    let (failed, viewer) = judge(&app, &keys.viewer_a, dismiss.clone()).await?;
    assert!(failed, "{viewer}");
    assert_eq!(viewer["statusCode"], json!(403), "{viewer}");
    assert_eq!(verdict_of(&pool, &spike).await?, stored);

    // While AI Insights is off on this server, nobody gives one.
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let off =
        backend
            .clone()
            .with_server_products(ServerProducts::new(service, "Incidents", false));
    let refused = call_signed_in(&off, tool, writer, dismiss)
        .await?
        .err()
        .ok_or("a verdict was given while AI Insights is off")?;
    assert_eq!(refused.status_code, Some(403), "{refused:?}");
    assert!(
        refused
            .message
            .starts_with("AI Insights is switched off on this server."),
        "{}",
        refused.message
    );
    assert_eq!(verdict_of(&pool, &spike).await?, stored);
    Ok(())
}

// ============================================================================
// `list_code_tasks`
// ============================================================================

const REPO_WEB: &str = "c0de0000-0000-4000-8000-0000000000b1";
const REPO_API: &str = "c0de0000-0000-4000-8000-0000000000b2";
const REPO_THEIRS: &str = "c0de0000-0000-4000-8000-0000000000b3";
const TASK_LOGIN: &str = "c0de0000-0000-4000-8000-0000000000c1";
const REPLY_LOGIN: &str = "c0de0000-0000-4000-8000-0000000000c2";
const TASK_CRASH: &str = "c0de0000-0000-4000-8000-0000000000c3";
const TASK_LOOSE: &str = "c0de0000-0000-4000-8000-0000000000c4";
const REVIEW: &str = "c0de0000-0000-4000-8000-0000000000c5";
const TASK_THEIRS: &str = "c0de0000-0000-4000-8000-0000000000c6";
/// A label of `api`'s, and one of no repository's.
const STOREFRONT_LABEL: &str = "c0de0000-0000-4000-8000-0000000000e1";
const NOBODYS_LABEL: &str = "c0de0000-0000-4000-8000-0000000000e2";

/// Project A's repositories `web` and `api`, project B's own, and their tasks: in `web`, a
/// request `USER` made and replied to, with its pull request, and a production review; in
/// `api`, labelled `storefront`, a fix of an exception that failed; one asked in no repository;
/// and project B's.
async fn seed_code_tasks(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{STOREFRONT_LABEL}', 1, '{PROJECT_A}', 'storefront', 'storefront', '#000000'),
                  ('{NOBODYS_LABEL}', 1, '{PROJECT_A}', 'nobody', 'nobody', '#000000');
           INSERT INTO "CodeRepository" ("_id", "projectId", "name", "slug", "organizationName", "repositoryName", "repositoryHostedAt", "mainBranchName", "version", "createdAt", "updatedAt")
           VALUES ('{REPO_WEB}', '{PROJECT_A}', 'web', 'web', 'acme', 'web', 'GitHub', 'main', 1, now(), now()),
                  ('{REPO_API}', '{PROJECT_A}', 'api', 'api', 'acme', 'api', 'GitHub', 'main', 1, now(), now()),
                  ('{REPO_THEIRS}', '{PROJECT_B}', 'theirs', 'theirs', 'beta', 'theirs', 'GitHub', 'main', 1, now(), now());
           INSERT INTO "AIRun" ("_id", "projectId", "runType", "codeFixTaskType", "status", "needsUserInput", "userId", "codeRepositoryId", "codeTaskId", "title", "taskNumber", "taskContext", "taskOutcome", "errorMessage", "createdAt", "updatedAt", "version")
           VALUES ('{TASK_LOGIN}', '{PROJECT_A}', 'CodeFix', 'CodeRequest', 'Completed', true, '{USER}', '{REPO_WEB}', NULL, 'Fix the login ops@alpha.test reported', 12,
                   '{{"request": {{"message": "Fix the login bug", "context": []}}}}', NULL,
                   NULL, now() - interval '2 hours', now(), 1),
                  ('{REPLY_LOGIN}', '{PROJECT_A}', 'CodeFix', 'CodeRequest', 'Completed', true, '{USER}', '{REPO_WEB}', '{TASK_LOGIN}', NULL, NULL,
                   '{{"request": {{"message": "The admin one", "context": []}}}}',
                   '{{"summary": "Which admin page? Ask ops@alpha.test."}}',
                   NULL, now() - interval '30 minutes', now(), 1),
                  ('{TASK_CRASH}', '{PROJECT_A}', 'CodeFix', 'FixException', 'Error', false, NULL, '{REPO_API}', NULL, 'Null pointer in checkout', 13,
                   NULL, NULL, 'The Runner stopped answering', now() - interval '3 hours', now(), 1),
                  ('{TASK_LOOSE}', '{PROJECT_A}', 'CodeFix', 'CodeRequest', 'Completed', false, '{USER}', NULL, NULL, 'Explain the retry policy', 14,
                   '{{"request": {{"message": "Anything", "context": []}}}}', NULL,
                   NULL, now() - interval '4 hours', now(), 1),
                  ('{REVIEW}', '{PROJECT_A}', 'CodeFix', 'GitHubPullRequestProductionReview', 'Completed', false, NULL, '{REPO_WEB}', NULL, 'Review of #8', 15,
                   NULL, NULL, NULL, now() - interval '5 hours', now(), 1),
                  ('{TASK_THEIRS}', '{PROJECT_B}', 'CodeFix', 'CodeRequest', 'Completed', false, NULL, '{REPO_THEIRS}', NULL, 'Their task', 1,
                   NULL, NULL, NULL, now() - interval '1 hour', now(), 1);
           INSERT INTO "CodeRepositoryLabel" ("codeRepositoryId", "labelId") VALUES ('{REPO_API}', '{STOREFRONT_LABEL}');
           INSERT INTO "AIAgentTaskPullRequest" ("_id", "projectId", "aiRunId", "codeRepositoryId", "title", "pullRequestNumber", "pullRequestUrl", "pullRequestState", "headRefName", "createdAt", "updatedAt", "version")
           VALUES (gen_random_uuid(), '{PROJECT_A}', '{TASK_LOGIN}', '{REPO_WEB}', 'Fix login', 7, 'https://github.com/acme/web/pull/7', 'open', 'oneuptime/fix-login', now(), now(), 1);"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// Calls `list_code_tasks` over `/mcp` as `api_key`.
async fn list_code_tasks(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(app, api_key, LIST_CODE_TASKS_TOOL_NAME, arguments).await
}

/// The ids of the tasks an answer lists, in order.
fn task_ids(answer: &Value) -> Vec<&str> {
    answer["tasks"]
        .as_array()
        .map(|tasks| {
            tasks
                .iter()
                .filter_map(|task| task["id"].as_str())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn code_tasks_are_listed_of_the_repositories_the_caller_may_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    member(&pool).await?;
    seed_code_tasks(&pool).await?;
    let Mcp { app, keys, backend } = mcp(&pool, client)?;

    // A member reads project A's tasks, the latest first: each request once, its reply counted
    // as a turn and not as a task of its own; neither the production review nor project B's.
    let (failed, answer) = list_code_tasks(&app, &keys.writer_a, json!({})).await?;
    assert!(!failed, "{answer}");
    assert_eq!(task_ids(&answer), [TASK_LOGIN, TASK_CRASH, TASK_LOOSE]);
    assert_eq!(answer["success"], json!(true));
    assert_eq!(answer["tool"], json!(LIST_CODE_TASKS_TOOL_NAME));
    assert_eq!(answer["returnedCount"], json!(3));
    assert_eq!(answer["totalCount"], json!(3));
    assert_eq!(answer["skip"], json!(0));
    assert_eq!(answer["limit"], json!(20));
    assert_eq!(answer["hasMore"], json!(false));
    assert_eq!(
        answer["citation"],
        json!({ "label": "Code Tasks (3 of 3)", "url": format!("{DASHBOARD}/{PROJECT_A}/code") })
    );
    // What Code shows of the request, its words redacted: its title and latest reply, its turns,
    // its pull request, and a link to it.
    let login = &answer["tasks"][0];
    assert_eq!(login["taskNumber"], json!(12));
    assert_eq!(login["recipe"], json!("CodeRequest"));
    assert_eq!(login["state"], json!("WaitingForYou"));
    assert_eq!(login["isQueued"], json!(false));
    assert_eq!(login["codeRepositoryId"], json!(REPO_WEB));
    assert_eq!(login["turnCount"], json!(2));
    let title = login["title"].as_str().unwrap_or_default();
    assert!(title.starts_with("Fix the login "), "{login}");
    assert!(!title.contains("ops@alpha.test"), "{login}");
    let reply = login["latestReply"].as_str().unwrap_or_default();
    assert!(reply.starts_with("Which admin page?"), "{login}");
    assert!(!reply.contains("ops@alpha.test"), "{login}");
    assert!(
        answer["redactionCount"].as_u64().unwrap_or_default() >= 2,
        "{answer}"
    );
    assert_eq!(
        login["pullRequest"],
        json!({
            "number": 7, "title": "Fix login", "url": "https://github.com/acme/web/pull/7",
            "branch": "oneuptime/fix-login", "state": "open",
        })
    );
    assert_eq!(login["origin"]["type"], json!("Request"));
    assert_eq!(
        login["url"],
        json!(format!("{DASHBOARD}/{PROJECT_A}/code/task/{TASK_LOGIN}"))
    );
    assert!(login.get("requestedBy").is_none(), "{login}");
    // A failed fix says why; a request asked in no repository names none.
    let crash = &answer["tasks"][1];
    assert_eq!(crash["state"], json!("Failed"));
    assert_eq!(crash["recipe"], json!("FixException"));
    assert_eq!(crash["errorMessage"], json!("The Runner stopped answering"));
    assert_eq!(answer["tasks"][2]["codeRepositoryId"], Value::Null);

    // One repository's tasks, linked to its page; a page of them; a state, a number; and the
    // pull requests' production reviews.
    let (_, answer) =
        list_code_tasks(&app, &keys.writer_a, json!({ "repositoryId": REPO_API })).await?;
    assert_eq!(task_ids(&answer), [TASK_CRASH]);
    assert_eq!(
        answer["citation"],
        json!({
            "label": "Code Tasks (1 of 1)",
            "url": format!("{DASHBOARD}/{PROJECT_A}/code/repository/{REPO_API}"),
        })
    );
    let (_, answer) =
        list_code_tasks(&app, &keys.writer_a, json!({ "limit": 1, "skip": 1 })).await?;
    assert_eq!(task_ids(&answer), [TASK_CRASH]);
    assert_eq!(answer["totalCount"], json!(3));
    assert_eq!(answer["hasMore"], json!(true));
    for (arguments, expected) in [
        (json!({ "filter": "failed" }), vec![TASK_CRASH]),
        (json!({ "filter": "WaitingForYou" }), vec![TASK_LOGIN]),
        (json!({ "search": " #14 " }), vec![TASK_LOOSE]),
        (json!({ "search": "checkout" }), vec![TASK_CRASH]),
        (json!({ "includeProductionReviews": true }), vec![REVIEW]),
    ] {
        let (failed, answer) = list_code_tasks(&app, &keys.writer_a, arguments.clone()).await?;
        assert!(!failed, "{arguments}: {answer}");
        assert_eq!(task_ids(&answer), expected, "{arguments}: {answer}");
        assert_eq!(
            answer["totalCount"],
            json!(expected.len()),
            "{arguments}: {answer}"
        );
    }

    // A Viewer reads them too, as does a client signed in to the project, read-only or not;
    // project B's member reads project B's alone.
    let (_, answer) = list_code_tasks(&app, &keys.viewer_a, json!({})).await?;
    assert_eq!(task_ids(&answer), [TASK_LOGIN, TASK_CRASH, TASK_LOOSE]);
    for (token, can_write) in [(WRITER_TOKEN, true), (READ_ONLY_TOKEN, false)] {
        let answer = call_signed_in(
            &backend,
            LIST_CODE_TASKS_TOOL_NAME,
            (token, can_write, USER),
            json!({}),
        )
        .await?
        .map_err(|failure| format!("{failure:?}"))?;
        assert_eq!(task_ids(&answer), [TASK_LOGIN, TASK_CRASH, TASK_LOOSE]);
    }
    let (_, answer) = list_code_tasks(&app, &keys.writer_b, json!({})).await?;
    assert_eq!(task_ids(&answer), [TASK_THEIRS]);

    // A key that reads repositories labelled `storefront` alone reads their tasks, but neither
    // the other repository's nor the one asked in none, which only who reads AI runs reads.
    let (_, answer) = list_code_tasks(&app, &keys.storefront_code_a, json!({})).await?;
    assert_eq!(task_ids(&answer), [TASK_CRASH], "{answer}");
    let (failed, answer) = list_code_tasks(
        &app,
        &keys.storefront_code_a,
        json!({ "repositoryId": REPO_WEB }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_eq!(answer["statusCode"], json!(404), "{answer}");
    // One held to a label no repository has reads nothing, and is told so before a task is read.
    let (failed, answer) = list_code_tasks(&app, &keys.nobodys_code_a, json!({})).await?;
    assert!(!failed, "{answer}");
    assert_eq!(
        answer,
        json!({
            "success": true, "tool": LIST_CODE_TASKS_TOOL_NAME, "returnedCount": 0,
            "totalCount": 0, "skip": 0, "limit": 20, "hasMore": false, "redactionCount": 0,
            "tasks": [],
            "citation": { "label": "Code Tasks (0)", "url": format!("{DASHBOARD}/{PROJECT_A}/code") },
        })
    );

    // Another project's repository is not found; arguments Node refused are refused in its words.
    for (arguments, status, error) in [
        (
            json!({ "repositoryId": REPO_THEIRS }),
            404,
            "Repository not found, or you do not have access to it.",
        ),
        (
            json!({ "repository": REPO_WEB }),
            400,
            "Unexpected argument(s) for 'list_code_tasks': repository.",
        ),
        (
            json!({ "filter": "open" }),
            400,
            "Invalid 'filter': \"open\". Expected one of: all, inProgress, waitingForYou, pullRequestOpen, failed, done.",
        ),
        (
            json!({ "repositoryId": "web" }),
            400,
            "'repositoryId' must be a valid UUID like \"550e8400-e29b-41d4-a716-446655440000\".",
        ),
        (
            json!({ "limit": "all" }),
            400,
            "Numeric pagination parameter is invalid.",
        ),
    ] {
        let (failed, answer) = list_code_tasks(&app, &keys.writer_a, arguments.clone()).await?;
        assert!(failed, "{arguments}: {answer}");
        assert_eq!(answer["statusCode"], json!(status), "{arguments}: {answer}");
        assert_eq!(answer["error"], json!(error), "{arguments}: {answer}");
    }
    // A key that may not read repositories is refused, as the repositories' service refused
    // it; nor do the Master API Key and a blocked project read a task.
    let (failed, answer) = list_code_tasks(&app, &keys.incidents_a, json!({})).await?;
    assert!(failed, "{answer}");
    assert_eq!(answer["statusCode"], json!(403), "{answer}");
    for key in [&keys.master, &keys.blocked_project] {
        let (failed, answer) = list_code_tasks(&app, key, json!({})).await?;
        assert!(failed, "{answer}");
        assert!(answer.get("tasks").is_none(), "{answer}");
    }
    Ok(())
}

// ============================================================================
// `start_code_task`
// ============================================================================

const RUNNER: &str = "c0de0000-0000-4000-8000-0000000000f9";
const CHECKOUT_INCIDENT: &str = "c0de0000-0000-4000-8000-0000000000a5";

/// Makes AI able to work in `web` for project A, as Code's gate asks: AI switched on, the
/// GitHub App installed for the project and the repository, an LLM provider, and a Runner online
/// that the repository picks. And an incident of project A, #12, for a task's context.
async fn seed_code_gate(pool: &PgPool) -> TestResult {
    let runner_key = ou_crypto::encrypt("closed-loop-runner-key-0123456789", "runner-key-secret");
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"UPDATE "Project" SET "gitHubAppInstallationId" = '4242', "enableAi" = true WHERE "_id" = '{PROJECT_A}';
           INSERT INTO "LlmProvider" ("_id", "version", "projectId", "name", "slug", "llmType", "modelName", "isDefault")
           VALUES (gen_random_uuid(), 1, '{PROJECT_A}', 'Own model', 'own-model', 'OpenAI', 'gpt-4o-mini', true);
           INSERT INTO "Runner" ("_id", "version", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault", "canRunCodeFixes", "takesCodeFixes", "lastAlive")
           VALUES ('{RUNNER}', 1, '{PROJECT_A}', 'CI Runner', 'ci-runner', '{runner_key}', false, false, true, true, now());
           UPDATE "CodeRepository" SET "gitHubAppInstallationId" = '4242', "runnerId" = '{RUNNER}' WHERE "_id" = '{REPO_WEB}';
           INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ('c0de0000-0000-4000-8000-0000000000a6', 1, '{PROJECT_A}', 'Created', 'created', '#ef4444', 1, true, false);
           INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ('c0de0000-0000-4000-8000-0000000000a7', 1, '{PROJECT_A}', 'Sev1', 'sev1', '#ef4444', 1);
           INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "incidentNumber")
           VALUES ('{CHECKOUT_INCIDENT}', 1, '{PROJECT_A}', 'Checkout is down', 'checkout-down', 'c0de0000-0000-4000-8000-0000000000a6', 'c0de0000-0000-4000-8000-0000000000a7', 12);"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// Calls `start_code_task` over `/mcp` as `api_key`.
async fn start_code_task(
    app: &Router,
    api_key: &str,
    arguments: Value,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    call_tool(app, api_key, START_CODE_TASK_TOOL_NAME, arguments).await
}

/// The task `id` as it was written: what it asks and how, in which repository, and what it
/// carries.
async fn task_row(pool: &PgPool, id: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let row: Value = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'runType', "runType", 'codeFixTaskType', "codeFixTaskType", 'status', "status",
               'userId', "userId", 'codeRepositoryId', "codeRepositoryId", 'title', "title",
               'request', "taskContext"->'request', 'carriedIncidentIds', "carriedIncidentIds",
               'triggeredByAiInsightId', "triggeredByAiInsightId", 'hasNumber', "taskNumber" IS NOT NULL)
           FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(id)?)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// How many code tasks project A has.
async fn code_task_count(pool: &PgPool) -> Result<i64, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AIRun" WHERE "projectId" = $1 AND "runType" = 'CodeFix'"#,
    )
    .bind(Uuid::parse_str(PROJECT_A)?)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_code_task_is_started_where_the_caller_may_ask_ai_and_ai_can_work() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    seed(&pool).await?;
    member(&pool).await?;
    seed_code_tasks(&pool).await?;
    seed_code_gate(&pool).await?;
    let Mcp { app, keys, backend } = mcp(&pool, client)?;

    // A member's key asks AI in `web`, about incident #12, from a branch of its own: a queued
    // request, its title its first line, the incident read into its context and carried.
    let (failed, answer) = start_code_task(
        &app,
        &keys.writer_a,
        json!({
            "repositoryId": REPO_WEB,
            "message": "Fix the checkout timeout\nIt started after the 14:02 release.",
            "incidentId": CHECKOUT_INCIDENT,
            "baseBranch": "release/2",
        }),
    )
    .await?;
    assert!(!failed, "{answer}");
    let task = answer["taskId"].as_str().unwrap_or_default().to_owned();
    assert_eq!(
        answer,
        json!({
            "success": true, "tool": START_CODE_TASK_TOOL_NAME, "taskId": task,
            "repositoryId": REPO_WEB, "repositoryName": "web", "status": "Queued",
            "title": "Fix the checkout timeout", "baseBranch": "release/2", "redactionCount": 0,
            "citation": {
                "label": "Code Task started: Fix the checkout timeout",
                "url": format!("{DASHBOARD}/{PROJECT_A}/code/task/{task}"),
            },
        })
    );
    let row = task_row(&pool, &task).await?;
    assert_eq!(row["runType"], json!("CodeFix"));
    assert_eq!(row["codeFixTaskType"], json!("CodeRequest"));
    assert_eq!(row["status"], json!("Queued"));
    assert_eq!(row["codeRepositoryId"], json!(REPO_WEB));
    assert_eq!(row["title"], json!("Fix the checkout timeout"));
    // An API key names no one.
    assert_eq!(row["userId"], Value::Null);
    assert_eq!(row["hasNumber"], json!(true));
    assert_eq!(
        row["request"]["message"],
        json!("Fix the checkout timeout\nIt started after the 14:02 release.")
    );
    assert_eq!(row["request"]["baseBranch"], json!("release/2"));
    assert_eq!(row["request"]["context"][0]["type"], json!("Incident"));
    assert_eq!(
        row["request"]["context"][0]["recordId"],
        json!(CHECKOUT_INCIDENT)
    );
    assert_eq!(row["carriedIncidentIds"], json!([CHECKOUT_INCIDENT]));
    assert_eq!(row["triggeredByAiInsightId"], Value::Null);

    // The main branch is no branch of the task's own; a person signed in is named on theirs;
    // an insight the caller may read is what the task was asked from.
    let insight_id = insight(&pool, PROJECT_A, "Checkout exceptions spiked", 1, json!({})).await?;
    let (failed, answer) = start_code_task(
        &app,
        &keys.writer_a,
        json!({ "repositoryId": REPO_WEB, "message": "Fix it", "baseBranch": "main", "aiInsightId": insight_id }),
    )
    .await?;
    assert!(!failed, "{answer}");
    assert!(answer.get("baseBranch").is_none(), "{answer}");
    assert_eq!(answer["aiInsightId"], json!(insight_id));
    let row = task_row(&pool, answer["taskId"].as_str().unwrap_or_default()).await?;
    assert!(row["request"].get("baseBranch").is_none(), "{row}");
    assert_eq!(row["triggeredByAiInsightId"], json!(insight_id));
    let signed_in = call_signed_in(
        &backend,
        START_CODE_TASK_TOOL_NAME,
        (WRITER_TOKEN, true, USER),
        json!({ "repositoryId": REPO_WEB, "message": "Explain the retry policy" }),
    )
    .await?
    .map_err(|failure| format!("{failure:?}"))?;
    let row = task_row(&pool, signed_in["taskId"].as_str().unwrap_or_default()).await?;
    assert_eq!(row["userId"], json!(USER));

    // Nothing is started for what Node refused: each says why, in Node's words where it gave
    // them, and no task is written.
    let started = code_task_count(&pool).await?;
    let theirs = insight(&pool, PROJECT_B, "Their spike", 1, json!({})).await?;
    for (key, arguments, status, error) in [
        (
            &keys.writer_a,
            json!({ "repositoryId": REPO_WEB, "message": "Fix it", "aiInsightId": theirs }),
            404,
            "AI Insight not found (or you do not have access to it).",
        ),
        (
            &keys.writer_a,
            json!({ "repositoryId": REPO_THEIRS, "message": "Fix it" }),
            404,
            "Repository not found, or you do not have access to it.",
        ),
        (
            &keys.viewer_a,
            json!({ "repositoryId": REPO_WEB, "message": "Fix it" }),
            403,
            "You can read this repository's tasks. Asking AI to work in it takes permission to edit the repository - ask a Project Admin for it.",
        ),
        (
            &keys.writer_a,
            json!({ "repositoryId": REPO_WEB, "message": "   " }),
            400,
            "Write what you want AI to do.",
        ),
        (
            &keys.writer_a,
            json!({ "repositoryId": REPO_WEB }),
            400,
            "Write what you want AI to do.",
        ),
        (
            &keys.writer_a,
            json!({ "repositoryId": REPO_WEB, "message": "Fix it", "branch": "main" }),
            400,
            "Unexpected argument(s) for 'start_code_task': branch.",
        ),
    ] {
        let (failed, answer) = start_code_task(&app, key, arguments.clone()).await?;
        assert!(failed, "{arguments}: {answer}");
        assert_eq!(answer["statusCode"], json!(status), "{arguments}: {answer}");
        assert_eq!(answer["error"], json!(error), "{arguments}: {answer}");
    }
    // A repository AI cannot reach is refused as Code refuses it; so are a read-only key, the
    // Master API Key and a blocked project.
    for (key, repository) in [
        (&keys.writer_a, REPO_API),
        (&keys.read_only_a, REPO_WEB),
        (&keys.master, REPO_WEB),
        (&keys.blocked_project, REPO_WEB),
    ] {
        let (failed, answer) = start_code_task(
            &app,
            key,
            json!({ "repositoryId": repository, "message": "Fix it" }),
        )
        .await?;
        assert!(failed, "{repository}: {answer}");
        assert!(answer.get("taskId").is_none(), "{answer}");
    }
    // While Code is switched off on this server, nobody starts one.
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let off =
        backend
            .clone()
            .with_server_products(ServerProducts::new(service, "Incidents", false));
    let refused = call_signed_in(
        &off,
        START_CODE_TASK_TOOL_NAME,
        (WRITER_TOKEN, true, USER),
        json!({ "repositoryId": REPO_WEB, "message": "Fix it" }),
    )
    .await?
    .err()
    .ok_or("a task was started while Code is off")?;
    assert_eq!(refused.status_code, Some(403), "{refused:?}");
    assert!(
        refused
            .message
            .starts_with("Code is switched off on this server."),
        "{}",
        refused.message
    );
    assert_eq!(code_task_count(&pool).await?, started);
    Ok(())
}
