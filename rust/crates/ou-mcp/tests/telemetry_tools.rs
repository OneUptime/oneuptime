//! The telemetry tools read what the analytics routes serve their caller (#14465): live, on a
//! ClickHouse database of the test's own, through the MCP endpoint, as an API key - and, for a
//! client that signed in, as its delegation token. A caller reads its own project's rows and no
//! other's, pages through them, counts them, and is refused what its permissions do not reach.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::telemetry_tools::FILTER_PROBLEM_SUGGESTION;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT_A: &str = "a1111111-1111-4111-8111-111111111111";
const PROJECT_B: &str = "b2222222-2222-4222-8222-222222222222";
const USER: &str = "c3333333-3333-4333-8333-333333333333";
const DELEGATION_TOKEN: &str = "delegation-token-of-a-signed-in-client";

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

/// A pool that never connects: neither the routes nor the tools here read Postgres.
fn no_database() -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")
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

fn log(id: &str, project: &str, minute: u32, severity: &str, body: &str) -> Value {
    json!({
        "_id": id,
        "projectId": project,
        "primaryEntityId": "eeeeeeee-0000-4000-8000-000000000001",
        "primaryEntityType": "Service",
        "time": format!("2026-05-14 10:{minute:02}:00.000000000"),
        "timeUnixNano": 1_778_752_800_000_000_000_i64 + i64::from(minute) * 60_000_000_000,
        "severityText": severity,
        "severityNumber": if severity == "ERROR" { 17 } else { 9 },
        "body": body,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": format!("2026-05-14 10:{minute:02}:00")
    })
}

/// The keys the tests call with.
struct Keys {
    project_a: String,
    project_b: String,
    cannot_read_logs: String,
}

/// The MCP endpoint and its backend, over the analytics routes on `client`'s database.
fn mcp(
    client: ou_db_ch::ClickHouseClient,
) -> Result<(Router, PgMcpBackend, Keys), Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("telemetry-tools-signing-key"));
    for project_id in [PROJECT_A, PROJECT_B] {
        resolver.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let keys = Keys {
        project_a: Uuid::new_v4().to_string(),
        project_b: Uuid::new_v4().to_string(),
        cannot_read_logs: Uuid::new_v4().to_string(),
    };
    for (key, project, permission) in [
        (&keys.project_a, PROJECT_A, "ProjectMember"),
        (&keys.project_b, PROJECT_B, "ProjectMember"),
        (&keys.cannot_read_logs, PROJECT_A, "ReadProjectMonitor"),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project,
            Uuid::new_v4().to_string(),
            "Agent",
            grant(permission),
            true,
        );
    }
    // A client that signed in as a member of project A.
    resolver.set_user_tenant_permissions(USER, PROJECT_A, grant("ProjectMember"), Vec::new());
    resolver.add_mcp_token(
        DELEGATION_TOKEN,
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client-1".to_string(),
            client_name: "Claude".to_string(),
            user_id: USER.to_string(),
            project_id: PROJECT_A.to_string(),
            can_write: false,
        },
    );
    let auth: Arc<dyn AuthResolver> = resolver;

    let callers = Arc::new(AuthenticatedCallers::new(
        Arc::clone(&auth),
        Arc::new(PgResourceScopeStore::new(no_database()?)),
    ));
    let routes = Router::new().nest(
        "/api",
        analytics_router(Arc::new(AnalyticsApiState::new(client, callers))),
    );
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(no_database()?, None)),
        PgServiceConfig::default(),
    ));
    let backend =
        PgMcpBackend::new(Arc::clone(&service)).with_api_client(Arc::new(Routes(routes.clone())));
    let endpoint_backend = PgMcpBackend::new(service).with_api_client(Arc::new(Routes(routes)));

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
        Arc::new(endpoint_backend),
        Arc::new(PgApiKeyVerifier::new(auth)),
    ));
    Ok((build_router(state), backend, keys))
}

/// Calls `tool` with `arguments` over `/mcp` as `api_key`: whether it failed, and what it said.
async fn call(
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

fn bodies(answer: &Value) -> Vec<String> {
    answer["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["body"].as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_caller_lists_and_counts_its_own_projects_telemetry_and_no_other() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let rows: String = [
        log("log-a-1", PROJECT_A, 0, "ERROR", "checkout failed"),
        log("log-a-2", PROJECT_A, 1, "INFO", "checkout ok"),
        log("log-a-3", PROJECT_A, 2, "ERROR", "payment failed"),
        log("log-b-1", PROJECT_B, 3, "ERROR", "another project's error"),
    ]
    .iter()
    .map(|row| format!("{row}\n"))
    .collect();
    client
        .insert_json_each_row_bytes("LogItemV3", rows.as_bytes())
        .await?;
    let (app, backend, keys) = mcp(client)?;

    // Counted: the caller's project's rows, all of them or those a filter matches.
    let (failed, counted) = call(&app, &keys.project_a, "count_logs", json!({})).await?;
    assert!(!failed, "{counted}");
    assert_eq!(counted["count"], json!(3), "{counted}");
    assert_eq!(counted["message"], json!("Total count of Logs: 3"));
    let (_, errors) = call(
        &app,
        &keys.project_a,
        "count_logs",
        json!({ "query": { "severityText": "ERROR" } }),
    )
    .await?;
    assert_eq!(errors["count"], json!(2), "{errors}");

    // Listed a page at a time, newest first, as the call asks.
    let (failed, page) = call(
        &app,
        &keys.project_a,
        "list_logs",
        json!({ "query": { "severityText": "ERROR" }, "sort": { "time": "DESC" }, "limit": 1 }),
    )
    .await?;
    assert!(!failed, "{page}");
    assert_eq!(bodies(&page), ["payment failed"], "{page}");
    assert_eq!(page["resourceType"], json!("Logs"));
    assert_eq!(page["limit"], json!(1));
    assert_eq!(page["hasMore"], json!(true), "{page}");
    assert_eq!(
        page["note"],
        json!("More results available. Repeat the call with skip=1 to get the next page.")
    );
    let (_, next) = call(
        &app,
        &keys.project_a,
        "list_logs",
        json!({ "query": { "severityText": "ERROR" }, "sort": { "time": "DESC" }, "limit": 1, "skip": 1 }),
    )
    .await?;
    assert_eq!(bodies(&next), ["checkout failed"], "{next}");
    assert_eq!(next["hasMore"], json!(false), "{next}");
    // A row comes with the fields the caller may read, and only those asked for when it asks.
    let (_, selected) = call(
        &app,
        &keys.project_a,
        "list_logs",
        json!({ "select": ["body"], "sort": { "time": "ASC" } }),
    )
    .await?;
    assert_eq!(
        bodies(&selected),
        ["checkout failed", "checkout ok", "payment failed"],
        "{selected}"
    );
    assert!(
        selected["data"][0].get("severityText").is_none(),
        "{selected}"
    );
    assert!(page["data"][0].get("severityText").is_some(), "{page}");
    assert!(page["data"][0].get("retentionDate").is_none(), "{page}");

    // Another project's key reads that project's rows alone.
    let (_, theirs) = call(&app, &keys.project_b, "list_logs", json!({})).await?;
    assert_eq!(bodies(&theirs), ["another project's error"], "{theirs}");
    let (_, their_count) = call(&app, &keys.project_b, "count_logs", json!({})).await?;
    assert_eq!(their_count["count"], json!(1));

    // Through oneuptime_call_read_tool, as directly.
    let (_, through) = call(
        &app,
        &keys.project_a,
        "oneuptime_call_read_tool",
        json!({ "tool": "count_logs", "arguments": { "query": { "severityText": "INFO" } } }),
    )
    .await?;
    assert_eq!(through["count"], json!(1), "{through}");

    // A client that signed in reads as its user, by the delegation token it was given.
    let catalog = McpCatalog::build_from_schema_ir();
    let count_logs = catalog.find_tool("count_logs").ok_or("count_logs")?;
    let signed_in = ToolExecutionContext {
        project_id: Some(PROJECT_A.to_string()),
        user_id: Some(USER.to_string()),
        is_oauth: true,
        delegation_token: Some(DELEGATION_TOKEN.to_string()),
        ..ToolExecutionContext::default()
    };
    let read = backend
        .execute_tool(&catalog, count_logs, &Map::new(), &signed_in)
        .await?;
    assert_eq!(read["count"], json!(3), "{read}");
    // A token the API does not know reads nothing.
    let stale = ToolExecutionContext {
        delegation_token: Some("not-a-token".to_string()),
        ..signed_in
    };
    let refused = backend
        .execute_tool(&catalog, count_logs, &Map::new(), &stale)
        .await
        .err()
        .ok_or("a token the API does not know read telemetry")?;
    assert!(refused.starts_with("API request failed: 401"), "{refused}");
    Ok(())
}

#[tokio::test]
async fn a_read_the_caller_may_not_make_or_the_api_would_not_read_is_refused() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let row = format!(
        "{}\n",
        log("log-a-1", PROJECT_A, 0, "ERROR", "checkout failed")
    );
    client
        .insert_json_each_row_bytes("LogItemV3", row.as_bytes())
        .await?;
    let (app, _, keys) = mcp(client)?;

    // A key whose permissions do not reach logs is refused by the route, in its words.
    let (failed, refused) = call(&app, &keys.cannot_read_logs, "list_logs", json!({})).await?;
    assert!(failed, "{refused}");
    let error = refused["error"].as_str().ok_or("error")?;
    assert!(
        error.starts_with("API request failed: 422 - You do not have permission to read logs."),
        "{error}"
    );
    assert_eq!(
        refused["suggestion"],
        json!("Use 'oneuptime_help' for guidance on available tools and workflows.")
    );
    // As Node's OneUptimeApiError: the status the route refused the read with, and its answer.
    assert_eq!(refused["statusCode"], json!(422));
    let details = refused["details"]["error"]
        .as_str()
        .ok_or_else(|| format!("the route's answer, in details: {refused}"))?;
    assert!(
        details.starts_with("You do not have permission to read logs."),
        "{details}"
    );
    assert!(refused.get("data").is_none());
    // Monitor logs are what it may read.
    let (failed, monitor_logs) = call(
        &app,
        &keys.cannot_read_logs,
        "count_monitor_logs",
        json!({}),
    )
    .await?;
    assert!(!failed, "{monitor_logs}");
    assert_eq!(monitor_logs["count"], json!(0));

    // A key this server does not know is sent on, and the route refuses it as Node's API did,
    // rather than the tool saying no key was sent.
    let unknown = Uuid::new_v4().to_string();
    let (failed, unknown_key) = call(&app, &unknown, "count_logs", json!({})).await?;
    assert!(failed, "{unknown_key}");
    assert_eq!(unknown_key["statusCode"], json!(400), "{unknown_key}");
    assert!(
        unknown_key["error"]
            .as_str()
            .is_some_and(|e| e.starts_with("API request failed: 400 - Invalid API Key")),
        "{unknown_key}"
    );

    // A filter the API would not read as one is refused before it is sent.
    let (failed, unread) = call(
        &app,
        &keys.project_a,
        "count_logs",
        json!({ "query": { "time": { "$gt": "2026-01-01T00:00:00Z" } } }),
    )
    .await?;
    assert!(failed, "{unread}");
    assert!(unread["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("Not a value or an operator OneUptime reads: time")));
    assert_eq!(unread["suggestion"], json!(FILTER_PROBLEM_SUGGESTION));
    // Nothing was sent, so no route answered: no status code, no details.
    assert!(unread.get("statusCode").is_none() && unread.get("details").is_none());

    // A date that is no date is refused rather than read as some other date.
    let (failed, no_date) = call(
        &app,
        &keys.project_a,
        "count_logs",
        json!({ "query": { "createdAt": "yesterday" } }),
    )
    .await?;
    assert!(failed, "{no_date}");
    assert!(no_date["error"]
        .as_str()
        .is_some_and(|e| e.starts_with("Invalid date for 'createdAt'")));
    Ok(())
}
