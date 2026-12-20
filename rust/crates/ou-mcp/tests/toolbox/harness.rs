//! The MCP endpoint on the app's analytics routes and records, the projects the tests read, and
//! the callers they read them as.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, SecondsFormat, Utc};
use http_body_util::BodyExt as _;
use ou_ai::code_fix::pull_request_opener::CodeHosts;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::code_task::RepositoryReaders;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_code_host::hosts::http::UnguardedTransportForTests;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

pub const PROJECT_A: &str = "a1111111-1111-4111-8111-111111111111";
pub const PROJECT_B: &str = "b2222222-2222-4222-8222-222222222222";
pub const BLOCKED_PROJECT: &str = "c4444444-4444-4444-8444-444444444444";
/// Project A's `checkout` and `payments` services, and project B's `billing`.
pub const CHECKOUT: &str = "d5555555-5555-4555-8555-555555555555";
pub const PAYMENTS: &str = "d6666666-6666-4666-8666-666666666666";
pub const BILLING: &str = "e6666666-6666-4666-8666-666666666666";
/// Project A's label on `checkout`.
pub const STOREFRONT_LABEL: &str = "f1111111-1111-4111-8111-111111111111";
pub const USER: &str = "c3333333-3333-4333-8333-333333333333";
/// The delegation token of a client signed in to project A as `USER`, a member.
pub const MEMBER_TOKEN: &str = "delegation-token-of-a-member";
/// The delegation token of a client signed in to project A as `USER`, limited to reading
/// `OnCallDutyPolicyExecutionLog` without `OnCallDutyPolicyExecutionLogTimeline` (`#14936`).
pub const ON_CALL_LOGS_ONLY_TOKEN: &str = "delegation-token-of-on-call-logs-only";
pub const DASHBOARD: &str = "https://oneuptime.test/dashboard";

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

/// The API keys the tests call with, by what they may do.
pub struct Keys {
    /// An owner of project A, who reads its security events too.
    pub owner_a: String,
    /// Members of project A and of project B.
    pub member_a: String,
    pub member_b: String,
    /// May read telemetry of project A's resources labelled `storefront` alone.
    pub storefront_a: String,
    /// A member of project A for what is labelled `storefront` alone.
    pub storefront_member_a: String,
    /// May read project A's incidents and nothing else.
    pub incidents_a: String,
    /// May read project A's `OnCallDutyPolicyExecutionLog` without its timeline (`#14936`).
    pub on_call_logs_only_a: String,
    /// A member of project A whose team blocks them from its logs.
    pub blocked_from_logs_a: String,
    /// The key of a project that is blocked.
    pub blocked_project: String,
    /// The server's Master API Key.
    pub master: String,
}

/// The MCP endpoint and its backend.
pub struct Mcp {
    pub app: Router,
    pub backend: PgMcpBackend,
    pub keys: Keys,
}

fn allow(permission: &str, labels: &[&str]) -> UserPermission {
    UserPermission {
        label_ids: labels.iter().map(|label| (*label).to_owned()).collect(),
        scope: None,
        ..UserPermission::allow(permission)
    }
}

fn access(permissions: Vec<UserPermission>) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions,
        is_sso_sign_in_awaited: false,
    }
}

/// The MCP endpoint over `client`'s telemetry and `pool`'s records, on a server that keeps the
/// products `server_products` names on (`SERVER_PRODUCTS`): all of them when it names none.
pub fn mcp(
    pool: &PgPool,
    client: ClickHouseClient,
    server_products: &str,
) -> Result<Mcp, Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("toolbox-signing-key"));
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
    let key = || Uuid::new_v4().to_string();
    let keys = Keys {
        owner_a: key(),
        member_a: key(),
        member_b: key(),
        storefront_a: key(),
        storefront_member_a: key(),
        incidents_a: key(),
        on_call_logs_only_a: key(),
        blocked_from_logs_a: key(),
        blocked_project: key(),
        master: key(),
    };
    for (key, project, permissions) in [
        (&keys.owner_a, PROJECT_A, vec![allow("ProjectOwner", &[])]),
        (&keys.member_a, PROJECT_A, vec![allow("ProjectMember", &[])]),
        (&keys.member_b, PROJECT_B, vec![allow("ProjectMember", &[])]),
        (
            &keys.storefront_a,
            PROJECT_A,
            vec![allow("TelemetryViewer", &[STOREFRONT_LABEL])],
        ),
        (
            &keys.storefront_member_a,
            PROJECT_A,
            vec![allow("ProjectMember", &[STOREFRONT_LABEL])],
        ),
        (
            &keys.incidents_a,
            PROJECT_A,
            vec![allow("ReadProjectIncident", &[])],
        ),
        (
            &keys.on_call_logs_only_a,
            PROJECT_A,
            vec![
                allow("ReadProjectOnCallDutyPolicy", &[]),
                allow("ReadProjectOnCallDutyPolicyExecutionLog", &[]),
            ],
        ),
        (
            &keys.blocked_from_logs_a,
            PROJECT_A,
            vec![
                allow("ProjectMember", &[]),
                UserPermission::block("ReadTelemetryServiceLog"),
            ],
        ),
        (
            &keys.blocked_project,
            BLOCKED_PROJECT,
            vec![allow("ProjectOwner", &[])],
        ),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project,
            Uuid::new_v4().to_string(),
            "Agent",
            access(permissions),
            false,
        );
    }
    resolver.set_master_api_key(Uuid::parse_str(&keys.master)?, Some(USER.to_string()));
    resolver.set_user_tenant_permissions(
        USER,
        PROJECT_A,
        access(vec![allow("ProjectMember", &[])]),
        Vec::new(),
    );
    resolver.add_mcp_token(
        MEMBER_TOKEN,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "Claude".to_string(),
            user_id: USER.to_string(),
            project_id: PROJECT_A.to_string(),
            can_write: false,
        },
    );
    let logs_only_user = "c4444444-4444-4444-8444-444444444444";
    resolver.set_user_tenant_permissions(
        logs_only_user,
        PROJECT_A,
        access(vec![
            allow("ReadProjectOnCallDutyPolicy", &[]),
            allow("ReadProjectOnCallDutyPolicyExecutionLog", &[]),
        ]),
        Vec::new(),
    );
    resolver.add_mcp_token(
        ON_CALL_LOGS_ONLY_TOKEN,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-2".to_string(),
            client_name: "Claude".to_string(),
            user_id: logs_only_user.to_string(),
            project_id: PROJECT_A.to_string(),
            can_write: false,
        },
    );
    let auth: Arc<dyn AuthResolver> = resolver;

    let callers = Arc::new(AuthenticatedCallers::new(
        Arc::clone(&auth),
        Arc::new(PgResourceScopeStore::new(pool.clone())),
    ));
    let analytics = Arc::new(AnalyticsApiState::new(client, callers).with_pg_pool(pool.clone()));
    let routes = Router::new().nest("/api", analytics_router(Arc::clone(&analytics)));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "toolbox-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    // A repository's history is read from its host: GitLab's of a test's own, on 127.0.0.1.
    let code_commits = CodeHostCommits::new(Arc::clone(&service)).with_code_hosts(CodeHosts::new(
        Arc::clone(&service),
        Arc::new(UnguardedTransportForTests),
    ));
    // Its files too, through the same connections.
    let code_readers = RepositoryReaders::new(Arc::clone(&service)).with_code_hosts(
        CodeHosts::new(Arc::clone(&service), Arc::new(UnguardedTransportForTests)),
    );
    let backend = PgMcpBackend::with_auth_resolver(Arc::clone(&service), Arc::clone(&auth))
        .with_api_client(Arc::new(Routes(routes)))
        .with_dashboard_base_url(DASHBOARD)
        .with_server_products(ServerProducts::new(service, server_products, false))
        .with_analytics(analytics)
        .with_code_commits(Arc::new(code_commits))
        .with_code_readers(Arc::new(code_readers));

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

impl Mcp {
    /// Calls `tool` with `arguments` over `/mcp` as `api_key`: whether it failed, and what it
    /// said.
    pub async fn call(
        &self,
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
        let response = self.app.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&bytes)?;
        let result = &answer["result"];
        Ok((
            result["isError"].as_bool().unwrap_or(false),
            result["structuredContent"].clone(),
        ))
    }

    /// What `tool` answers `api_key`; an error when it failed.
    pub async fn read(
        &self,
        api_key: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let (failed, answer) = self.call(api_key, tool, arguments).await?;
        if failed {
            return Err(format!("{tool} failed: {answer}").into());
        }
        Ok(answer)
    }

    /// What `tool` tells `api_key` it is refused with: the status code and the words.
    pub async fn refusal(
        &self,
        api_key: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<(u64, String), Box<dyn std::error::Error>> {
        let (failed, answer) = self.call(api_key, tool, arguments).await?;
        if !failed {
            return Err(format!("{tool} was not refused: {answer}").into());
        }
        Ok((
            answer["statusCode"].as_u64().unwrap_or_default(),
            answer["error"].as_str().unwrap_or_default().to_owned(),
        ))
    }

    /// Calls `tool` as a client signed in to project A with `token`.
    pub async fn call_signed_in(
        &self,
        token: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<Result<Value, McpToolFailure>, Box<dyn std::error::Error>> {
        let catalog = McpCatalog::build_from_schema_ir();
        let descriptor = catalog.find_tool(tool).ok_or(tool)?;
        let ctx = ToolExecutionContext {
            project_id: Some(PROJECT_A.to_string()),
            user_id: Some(USER.to_string()),
            is_oauth: true,
            delegation_token: Some(token.to_string()),
            ..ToolExecutionContext::default()
        };
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
        Ok(self
            .backend
            .execute_tool_reporting_status(&catalog, descriptor, &arguments, &ctx)
            .await)
    }
}

/// An answer's rows, a line each, without their `- `.
pub fn lines(answer: &Value) -> Vec<String> {
    answer["data"]
        .as_str()
        .unwrap_or_default()
        .lines()
        .map(|line| line.strip_prefix("- ").unwrap_or(line).to_owned())
        .collect()
}

/// The two projects, their services, and the label on `checkout`.
pub async fn seed(pool: &PgPool) -> TestResult {
    for (project, name) in [(PROJECT_A, "Alpha"), (PROJECT_B, "Beta")] {
        sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(Uuid::parse_str(project)?)
            .bind(name)
            .bind(name.to_lowercase())
            .execute(pool)
            .await?;
    }
    for (service, project, name) in [
        (CHECKOUT, PROJECT_A, "checkout"),
        (PAYMENTS, PROJECT_A, "payments"),
        (BILLING, PROJECT_B, "billing"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Service" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, $3, $3)"#,
        )
        .bind(Uuid::parse_str(service)?)
        .bind(Uuid::parse_str(project)?)
        .bind(name)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color) VALUES ($1, 1, $2, 'storefront', 'storefront', '#000000')"#,
    )
    .bind(Uuid::parse_str(STOREFRONT_LABEL)?)
    .bind(Uuid::parse_str(PROJECT_A)?)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
        .bind(Uuid::parse_str(CHECKOUT)?)
        .bind(Uuid::parse_str(STOREFRONT_LABEL)?)
        .execute(pool)
        .await?;
    Ok(())
}

/// A moment as ClickHouse's inserts take one.
pub fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

/// A data point of `metric` from `service`, taken `at`.
pub fn metric_point(
    project: &str,
    service: &str,
    metric: &str,
    at: DateTime<Utc>,
    value: f64,
    attributes: Value,
) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "OpenTelemetry",
        "name": metric,
        "metricPointType": "Gauge",
        "time": ch_time(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "value": value,
        "attributes": attributes,
        "attributeKeys": attributes.as_object().map(|a| a.keys().cloned().collect::<Vec<_>>()),
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": ch_time(at),
    })
}

/// A moment as an argument and an answer write one.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A record of `project` with `fields`, and an ID of its own.
pub fn record(project: &str, fields: Value) -> Value {
    let mut row = json!({ "_id": Uuid::new_v4(), "version": 1, "projectId": project });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    row
}

/// Inserts `rows` into the telemetry table `table`.
pub async fn insert(client: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let lines: String = rows.iter().map(|row| format!("{row}\n")).collect();
    client
        .insert_json_each_row_bytes(table, lines.as_bytes())
        .await?;
    Ok(())
}

/// Inserts `row`'s fields as a row of the Postgres table `table`, with a slug where it has one;
/// every other column is its default.
pub async fn insert_row(pool: &PgPool, table: &str, mut row: Value) -> TestResult {
    let has_slug: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_name = $1 AND column_name = 'slug')",
    )
    .bind(table)
    .fetch_one(pool)
    .await?;
    if has_slug {
        row["slug"] = row["_id"].clone();
    }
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
