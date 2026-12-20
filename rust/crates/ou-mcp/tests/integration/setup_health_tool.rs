//! `get_setup_health` reads the project's Setup Health from its route, as the caller (#14465):
//! live, on a PostgreSQL database of the test's own, through the Setup Health routes the app
//! serves. A client that signed in reads its person's findings, the same answer the Setup health
//! page reads, and can have them worked out again. An API key is refused by the route, as in
//! Node, with the route's status code and words.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState,
    HEADER_MCP_DELEGATION,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::setup_health::SetupHealthSettings;
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, IncidentsStore, ManualClock, OnCallStore,
    ReferenceAiDraftProvider, ReferenceTranscriptProvider, UndeliveredNotificationDispatcher,
};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = "setup-health-tool-secret";
const DELEGATION_TOKEN: &str = "delegation-token-of-a-signed-in-client";

/// The app's routes as the MCP server calls them in process (`AppRouterApiClient`).
#[derive(Debug, Clone)]
struct Routes(Router);

impl Routes {
    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ACCEPT, "application/json");
        if body.is_some() {
            request = request.header(header::CONTENT_TYPE, "application/json");
        }
        for (name, value) in headers {
            request = request.header(name.as_str(), value.as_str());
        }
        let request = request
            .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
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

#[async_trait::async_trait]
impl McpApiClient for Routes {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        self.send(Method::POST, path, Some(body), headers).await
    }

    async fn get_json(
        &self,
        path: &str,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        self.send(Method::GET, path, None, headers).await
    }
}

/// A project with a status page that shows no monitor, a member who signed in to an MCP client,
/// and an API key of the project.
struct Fixture {
    pool: PgPool,
    project: Uuid,
    member: Uuid,
    status_page: Uuid,
    api_key: String,
    /// The Setup Health routes, under `/api`, as the app serves them.
    routes: Router,
    /// The MCP endpoint, over those routes.
    mcp: Router,
    /// Its backend, for a client that signed in.
    backend: PgMcpBackend,
}

async fn add_status_page(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let page = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, $4, 1, NOW(), NOW())"#,
    )
    .bind(page)
    .bind(project)
    .bind(name)
    .bind(format!("page-{}", page.simple()))
    .execute(pool)
    .await?;
    Ok(page)
}

fn grant(permission: &str) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![UserPermission::allow(permission)],
        is_sso_sign_in_awaited: false,
    }
}

async fn fixture(pool: PgPool) -> TestResult<Fixture> {
    let project = Uuid::new_v4();
    let member = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', 'acme-' || $1::text, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ana Member', $3, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(member)
    .bind(format!("{}@acme.test", member.simple()))
    .bind(format!("user-{}", member.simple()))
    .execute(&pool)
    .await?;
    let status_page = add_status_page(&pool, project, "Public").await?;

    let resolver = Arc::new(InMemoryAuthResolver::new("setup-health-tool-signing-key"));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    // The member, as the MCP client they signed in to acts for them.
    resolver.set_user_global_permissions(
        member.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        member.to_string(),
        project.to_string(),
        grant("ProjectOwner"),
        Vec::new(),
    );
    resolver.add_mcp_token(
        DELEGATION_TOKEN,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "Claude".to_string(),
            user_id: member.to_string(),
            project_id: project.to_string(),
            can_write: false,
        },
    );
    // An API key that may do anything in the project.
    let api_key = Uuid::new_v4();
    resolver.add_project_api_key(
        api_key,
        project.to_string(),
        Uuid::new_v4().to_string(),
        "Agent",
        grant("ProjectOwner"),
        true,
    );
    let auth: Arc<dyn AuthResolver> = resolver.clone();

    let incidents: Arc<dyn IncidentsStore> = Arc::new(PgIncidentsStore::new(pool.clone()));
    let oncall: Arc<dyn OnCallStore> = Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None));
    let state = IncidentsDomainState::new(
        resolver,
        incidents,
        oncall,
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        Arc::new(ManualClock::new(Utc::now())),
        IncidentsSharedParts::in_process(),
    );
    // OneUptime Cloud: the server's email is not part of a project's Setup Health there.
    state.setup_health.configure(SetupHealthSettings {
        is_billing_enabled: true,
        ..SetupHealthSettings::default()
    });
    let routes = Router::new().nest("/api", ou_domain_incidents::build_router(state));

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let backend =
        PgMcpBackend::new(Arc::clone(&service)).with_api_client(Arc::new(Routes(routes.clone())));
    let endpoint_backend =
        PgMcpBackend::new(service).with_api_client(Arc::new(Routes(routes.clone())));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let mcp = build_router(Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(endpoint_backend),
        Arc::new(PgApiKeyVerifier::new(auth)),
    )));
    Ok(Fixture {
        pool,
        project,
        member,
        status_page,
        api_key: api_key.to_string(),
        routes,
        mcp,
        backend,
    })
}

impl Fixture {
    /// The context of the MCP client the member signed in to.
    fn signed_in(&self) -> ToolExecutionContext {
        ToolExecutionContext {
            project_id: Some(self.project.to_string()),
            user_id: Some(self.member.to_string()),
            is_oauth: true,
            delegation_token: Some(DELEGATION_TOKEN.to_string()),
            ..ToolExecutionContext::default()
        }
    }

    /// Calls `get_setup_health` with `arguments` as the member's MCP client.
    async fn call_signed_in(&self, arguments: Value) -> TestResult<Value> {
        let catalog = McpCatalog::build_from_schema_ir();
        let tool = catalog
            .find_tool(GET_SETUP_HEALTH_TOOL_NAME)
            .ok_or("the catalog has no get_setup_health")?;
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
        self.backend
            .execute_tool_reporting_status(&catalog, tool, &arguments, &self.signed_in())
            .await
            .map_err(|failure: McpToolFailure| {
                format!("get_setup_health failed: {failure:?}").into()
            })
    }

    /// What the Setup Health route itself answers the member, as the Setup health page reads it.
    async fn route_answer(&self) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::GET)
            .uri("/api/setup-health")
            .header(HEADER_MCP_DELEGATION, DELEGATION_TOKEN)
            .body(Body::empty())?;
        let response = self.routes.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    /// Calls `tool` with `arguments` over `/mcp` as the project's API key: whether it failed,
    /// and what it said.
    async fn call_as_api_key(&self, tool: &str, arguments: Value) -> TestResult<(bool, Value)> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments }
        });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json")
            .header(HEADER_X_API_KEY, self.api_key.as_str())
            .body(Body::from(body.to_string()))?;
        let response = self.mcp.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&bytes)?;
        let result = &answer["result"];
        Ok((
            result["isError"].as_bool().unwrap_or(false),
            result["structuredContent"].clone(),
        ))
    }
}

/// The `check` and the record of each finding an answer holds.
fn findings(answer: &Value) -> Vec<(String, String)> {
    answer["findings"]
        .as_array()
        .map(|findings| {
            findings
                .iter()
                .map(|finding| {
                    (
                        finding["check"].as_str().unwrap_or_default().to_owned(),
                        finding["record"]["id"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_signed_in_client_reads_its_members_setup_health_as_the_setup_health_page_does(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fixture = fixture(pool).await?;

    let answer = fixture.call_signed_in(json!({})).await?;
    assert_eq!(answer["success"], json!(true), "{answer}");
    assert_eq!(answer["operation"], json!("get_setup_health"));
    // What the project's records hold: its status page shows no monitor.
    let page = fixture.status_page.to_string();
    assert_eq!(
        findings(&answer["data"]),
        [("status_page_shows_no_monitor".to_owned(), page.clone())],
        "{answer}"
    );
    let finding = &answer["data"]["findings"][0];
    assert_eq!(
        finding["sentence"],
        json!("Status page Public shows no monitors yet.")
    );
    assert_eq!(finding["fix"], json!("StatusPageResources"));
    // The answer is the route's, as the Setup health page reads it, whole.
    let (status, route) = fixture.route_answer().await?;
    assert_eq!(status, StatusCode::OK, "{route}");
    assert_eq!(answer["data"], route);

    // The findings are kept a minute: a second status page is not seen until they are worked
    // out again, which `refresh` asks for.
    let second = add_status_page(&fixture.pool, fixture.project, "Internal").await?;
    let kept = fixture.call_signed_in(json!({ "refresh": false })).await?;
    assert_eq!(
        findings(&kept["data"]),
        [("status_page_shows_no_monitor".to_owned(), page.clone())],
        "{kept}"
    );
    // Only the boolean true asks, as in Node.
    let kept = fixture.call_signed_in(json!({ "refresh": "true" })).await?;
    assert_eq!(findings(&kept["data"]).len(), 1, "{kept}");
    let refreshed = fixture.call_signed_in(json!({ "refresh": true })).await?;
    let mut found = findings(&refreshed["data"]);
    found.sort();
    let mut expected = vec![
        ("status_page_shows_no_monitor".to_owned(), page),
        (
            "status_page_shows_no_monitor".to_owned(),
            second.to_string(),
        ),
    ];
    expected.sort();
    assert_eq!(found, expected, "{refreshed}");
    Ok(())
}

#[tokio::test]
async fn an_api_key_is_refused_by_the_route_with_its_status_and_words() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fixture = fixture(pool).await?;

    // Setup Health is a person's: the route answers a signed-in member, as Node's did.
    let (failed, refused) = fixture
        .call_as_api_key("get_setup_health", json!({}))
        .await?;
    assert!(failed, "{refused}");
    assert_eq!(
        refused["error"],
        json!("API request failed: 422 - You are not authorized to access this project's data."),
        "{refused}"
    );
    // As Node's OneUptimeApiError: the status the route refused it with, and its answer.
    assert_eq!(refused["statusCode"], json!(422));
    assert_eq!(
        refused["details"],
        json!({ "message": "You are not authorized to access this project's data." })
    );
    assert!(refused.get("data").is_none(), "{refused}");

    // The same through oneuptime_call_read_tool, which may call it: it changes nothing.
    let (failed, through) = fixture
        .call_as_api_key(
            "oneuptime_call_read_tool",
            json!({ "tool": "get_setup_health" }),
        )
        .await?;
    assert!(failed, "{through}");
    assert_eq!(through["statusCode"], json!(422), "{through}");
    Ok(())
}

#[tokio::test]
async fn without_an_api_to_read_through_nothing_is_read_and_the_call_says_so() -> TestResult {
    let catalog = McpCatalog::build_from_schema_ir();
    let tool = catalog
        .find_tool(GET_SETUP_HEALTH_TOOL_NAME)
        .ok_or("the catalog has no get_setup_health")?;
    // A pool that never connects: nothing here reads Postgres.
    let pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")?;
    let backend = PgMcpBackend::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    )));
    let signed_in = ToolExecutionContext {
        is_oauth: true,
        delegation_token: Some(DELEGATION_TOKEN.to_string()),
        ..ToolExecutionContext::default()
    };
    let failure = backend
        .execute_tool_reporting_status(&catalog, tool, &Map::new(), &signed_in)
        .await
        .err()
        .ok_or("a backend without an API answered get_setup_health")?;
    assert_eq!(
        failure.message,
        "The 'get_setup_health' tool cannot run on this server: it has no API to read Setup Health through. Nothing was read."
    );
    assert!(failure.status_code.is_none(), "{failure:?}");

    // Nor without a credential to read as, which is checked first (`validateCredential`).
    let anonymous = ToolExecutionContext::default();
    let failure = backend
        .execute_tool_reporting_status(&catalog, tool, &Map::new(), &anonymous)
        .await
        .err()
        .ok_or("get_setup_health answered without a credential")?;
    assert_eq!(
        failure.message,
        "API key is required. Please provide x-api-key header in your request."
    );
    Ok(())
}
