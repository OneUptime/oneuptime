//! A record tool's and a workflow tool's refusals say their status code, the route's answer and
//! what the status means, as Node's did (#14640): Node's tools went through OneUptime's routes,
//! so a refused permission, a record that is not there, a value the model refuses and a plan
//! to pay for each came back as an `OneUptimeApiError` of that route's answer, and
//! `buildErrorResult` gave the agent its `statusCode`, `details` and suggestion. Asked through
//! `/mcp` with project API keys, on a PostgreSQL database of the test's own.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::telemetry_tools::suggestion_for_status;
use ou_mcp::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";
const UNPAID_PROJECT: &str = "b2222222-2222-4222-8222-222222222222";
/// May do anything in the project.
const ADMIN_KEY: &str = "c3333333-3333-4333-8333-333333333333";
/// May read the project's incidents, and nothing else.
const READER_KEY: &str = "d4444444-4444-4444-8444-444444444444";
/// May do anything in a project whose subscription is unpaid.
const UNPAID_KEY: &str = "e5555555-5555-4555-8555-555555555555";

fn grant(permission: &str) -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![UserPermission::allow(permission)],
        is_sso_sign_in_awaited: false,
    }
}

/// The MCP endpoint over `pool`, its record tools run by `PgMcpBackend` as each key's project.
async fn mcp(pool: &PgPool) -> Result<Router, Box<dyn std::error::Error>> {
    for (project, name) in [(PROJECT, "Alpha"), (UNPAID_PROJECT, "Unpaid")] {
        sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(Uuid::parse_str(project)?)
            .bind(name)
            .bind(name.to_lowercase())
            .execute(pool)
            .await?;
    }
    let resolver = InMemoryAuthResolver::new("record-tool-refusals-secret");
    for (project, is_unpaid) in [(PROJECT, false), (UNPAID_PROJECT, true)] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: is_unpaid,
            requires_sso: false,
        });
    }
    for (key, project, permission) in [
        (ADMIN_KEY, PROJECT, "ProjectAdmin"),
        (READER_KEY, PROJECT, "ReadProjectIncident"),
        (UNPAID_KEY, UNPAID_PROJECT, "ProjectAdmin"),
    ] {
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            project,
            Uuid::new_v4().to_string(),
            "Agent",
            grant(permission),
            false,
        );
    }
    let auth: Arc<dyn AuthResolver> = Arc::new(resolver);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "record-tool-refusals-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, Arc::clone(&auth));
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
        Arc::new(backend),
        Arc::new(PgApiKeyVerifier::new(auth)),
    ));
    Ok(build_router(state))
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

/// That `answer` is a refusal of `tool` with `status` and its route's answer, told what the
/// status means to an agent that holds an API key.
fn assert_refused(answer: &Value, tool: &str, status: u16) {
    assert_eq!(answer["success"], json!(false), "{answer}");
    assert_eq!(answer["tool"], json!(tool), "{answer}");
    assert_eq!(answer["statusCode"], json!(status), "{answer}");
    assert_eq!(
        answer["suggestion"],
        json!(suggestion_for_status(status, false)),
        "{answer}"
    );
    let error = answer["error"].as_str().unwrap_or_default();
    let message = answer["details"]["message"].as_str().unwrap_or_default();
    assert!(!message.is_empty(), "the route's answer says why: {answer}");
    assert_eq!(error, format!("API request failed: {status} - {message}"));
}

#[tokio::test]
async fn a_record_tools_refusal_says_its_status_code_and_what_it_means() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let app = mcp(&pool).await?;

    // A record that is not there.
    let missing = Uuid::new_v4();
    let (failed, answer) = call(&app, ADMIN_KEY, "get_incident", json!({ "id": missing })).await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "get_incident", 404);
    let (failed, answer) = call(
        &app,
        ADMIN_KEY,
        "update_incident",
        json!({ "id": missing, "data": { "title": "Checkout is down" } }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "update_incident", 404);

    // A permission the key does not hold: OneUptime's NotAuthorizedException.
    let (failed, answer) = call(
        &app,
        READER_KEY,
        "create_incident",
        json!({ "data": { "title": "Checkout is down" } }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "create_incident", 422);
    assert!(
        answer["error"]
            .as_str()
            .is_some_and(|error| error.contains("permission")),
        "{answer}"
    );

    // A value the model refuses.
    let (failed, answer) = call(
        &app,
        ADMIN_KEY,
        "list_incidents",
        json!({ "query": { "noSuchColumn": "x" } }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "list_incidents", 400);

    // A plan to pay for: the project's subscription is unpaid.
    let (failed, answer) = call(&app, UNPAID_KEY, "list_incidents", json!({})).await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "list_incidents", 402);

    // An input the tool itself refuses never reached a route: no status, the default
    // suggestion.
    let (failed, answer) = call(&app, ADMIN_KEY, "get_incident", json!({ "id": "INC-1" })).await?;
    assert!(failed, "{answer}");
    assert_eq!(answer["statusCode"], Value::Null, "{answer}");
    Ok(())
}

#[tokio::test]
async fn a_workflow_tools_refusal_says_its_status_code_and_what_it_means() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let app = mcp(&pool).await?;

    // A note may not be added by who may only read incidents.
    let (failed, answer) = call(
        &app,
        READER_KEY,
        "add_incident_note",
        json!({ "incidentId": Uuid::new_v4(), "note": "Rolled back the deploy." }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "add_incident_note", 422);

    // Nor in a project whose subscription is unpaid.
    let (failed, answer) = call(
        &app,
        UNPAID_KEY,
        "add_alert_note",
        json!({ "alertId": Uuid::new_v4(), "note": "Rolled back the deploy." }),
    )
    .await?;
    assert!(failed, "{answer}");
    assert_refused(&answer, "add_alert_note", 402);
    Ok(())
}
