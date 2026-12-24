//! A record tool's and a workflow tool's refusals say their status code, the route's answer and
//! what the status means, as Node's did (#14640): Node's tools went through OneUptime's routes,
//! so a refused permission, a record that is not there, a value the model refuses and a plan
//! to pay for each came back as an `OneUptimeApiError` of that route's answer, and
//! `buildErrorResult` gave the agent its `statusCode`, `details` and suggestion. Asked through
//! `/mcp` with project API keys, on a PostgreSQL database of the test's own.

use crate::pg_stores::backend_on;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, PgAuthResolver,
    PgAuthSettings, ProjectAuthState, SubscriptionPlan,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    find_table, parent_access_rule, parent_list_rule, InMemoryPgExecutor, PgService,
    PgServiceConfig, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::api_calls::suggestion_for_status;
use ou_mcp::*;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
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
/// May read what the project holds, and change nothing.
const VIEWER_KEY: &str = "f6666666-6666-4666-8666-666666666666";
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
        (VIEWER_KEY, PROJECT, "Viewer"),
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
    let backend = backend_on(pool, PgServiceConfig::default(), &auth);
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
    let message = answer["details"]["error"].as_str().unwrap_or_default();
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

/// Live PostgreSQL regression test for `#16404` (`R2-T5-05`), porting Node's
/// `McpApiKeyPlanCutoff.test.ts:294-338`:
/// - `oneuptime_whoami` rejects invalid, revoked, blocked-project, and Free-plan API keys instead
///   of swallowing `build_interaction_props` errors and returning `"Authenticated with OneUptime."`.
/// - `PgApiKeyVerifier` preserves `402 PaymentRequired` plan-cutoff errors (with `SUGGESTION_402`)
///   across `POST /mcp` CRUD tools, `oneuptime_whoami`, `GET /mcp/events`, and `POST /mcp/webhooks`.
#[tokio::test]
async fn pg_api_key_plan_cutoff_and_whoami_reject_invalid_blocked_and_free_keys() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let seed_project_key = |name: &'static str, plan_id: &'static str, is_blocked: bool| {
        let pool = pool.clone();
        async move {
            let project_id = Uuid::new_v4();
            let api_key_id = Uuid::new_v4();
            let raw_key = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" (
                           "_id", version, name, slug, "isBlocked",
                           "paymentProviderPlanId", "paymentProviderSubscriptionStatus"
                       ) VALUES ($1, 1, $2, $3, $4, $5, 'active')"#,
            )
            .bind(project_id)
            .bind(name)
            .bind(format!("p-{}", project_id.simple()))
            .bind(is_blocked)
            .bind(plan_id)
            .execute(&pool)
            .await?;
            sqlx::query(
                    r#"INSERT INTO "ApiKey" ("_id", version, "projectId", name, slug, "apiKey", "expiresAt")
                       VALUES ($1, 1, $2, 'MCP Key', $3, $4, $5)"#,
                )
                .bind(api_key_id)
                .bind(project_id)
                .bind(format!("k-{}", api_key_id.simple()))
                .bind(raw_key)
                .bind(Utc::now() + ChronoDuration::days(7))
                .execute(&pool)
                .await?;
            sqlx::query(
                    r#"INSERT INTO "ApiKeyPermission" ("_id", version, "projectId", "apiKeyId", permission, "isBlockPermission")
                       VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(api_key_id)
                .execute(&pool)
                .await?;
            Ok::<(Uuid, String), sqlx::Error>((project_id, raw_key.to_string()))
        }
    };

    let (_free_pid, free_key) = seed_project_key("Free Co", "price_free_m", false).await?;
    let (_growth_pid, growth_key) = seed_project_key("Growth Co", "price_growth_m", false).await?;
    let (_blocked_pid, blocked_key) =
        seed_project_key("Blocked Co", "price_growth_m", true).await?;
    let unknown_key = Uuid::new_v4().to_string();

    let settings = PgAuthSettings {
        billing_enabled: true,
        subscription_plans: vec![
            SubscriptionPlan {
                name: "Free".to_owned(),
                monthly_plan_id: "price_free_m".to_owned(),
                yearly_plan_id: "price_free_y".to_owned(),
            },
            SubscriptionPlan {
                name: "Growth".to_owned(),
                monthly_plan_id: "price_growth_m".to_owned(),
                yearly_plan_id: "price_growth_y".to_owned(),
            },
        ],
        mcp_oauth_enabled: true,
        ..PgAuthSettings::default()
    };
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        settings,
        "plan-cutoff-test-signing-key".to_owned(),
    ));
    let backend = backend_on(&pool, PgServiceConfig::default(), &resolver);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new(
            "https",
            "mcp.oneuptime.test",
            "plan-cutoff-test-signing-key",
        ),
        Arc::new(CimdResolver::new()),
        Arc::new(PgLiveAccessChecker::new(
            pool.clone(),
            Arc::clone(&resolver),
        )),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            WritePolicy::default(),
            Arc::new(backend),
            Arc::new(PgApiKeyVerifier::new(Arc::clone(&resolver))),
        )
        .with_project_event_guard(Arc::new(PgProjectEventAccessGuard::new(Arc::clone(
            &resolver,
        )))),
    );
    let app = build_router(state);

    // 1. Free-plan API key gets 402 PaymentRequired + SUGGESTION_402 across CRUD tools AND whoami.
    let fake_id = Uuid::new_v4().to_string();
    for (tool, args) in [
        ("list_incidents", json!({})),
        ("get_incident", json!({ "id": fake_id })),
        ("create_incident", json!({ "data": { "title": "Outage" } })),
        (
            "update_incident",
            json!({ "id": fake_id, "data": { "title": "Slow" } }),
        ),
        ("delete_incident", json!({ "id": fake_id })),
        ("oneuptime_whoami", json!({})),
    ] {
        let (failed, answer) = call(&app, &free_key, tool, args).await?;
        assert!(failed, "{tool}: {answer}");
        assert_refused(&answer, tool, 402);
        assert!(
            answer["error"]
                .as_str()
                .is_some_and(|e| e.contains("API request failed: 402 -")),
            "{tool}: {answer}"
        );
    }

    // 2. Invalid, malformed, and blocked-project keys fail closed on oneuptime_whoami.
    for (key, expected_status) in [
        (unknown_key.as_str(), 401),
        ("not-a-uuid", 401),
        (blocked_key.as_str(), 403),
    ] {
        let (failed, answer) = call(&app, key, "oneuptime_whoami", json!({})).await?;
        assert!(failed, "key={key}: {answer}");
        assert_eq!(answer["statusCode"], json!(expected_status), "{answer}");
        assert_eq!(answer["success"], json!(false), "{answer}");
    }

    // 3. Valid Growth-plan key succeeds on oneuptime_whoami and list_incidents.
    let (failed, whoami_ok) = call(&app, &growth_key, "oneuptime_whoami", json!({})).await?;
    assert!(!failed, "{whoami_ok}");
    assert_eq!(whoami_ok["success"], json!(true));
    assert_eq!(whoami_ok["projects"][0]["projectName"], json!("Growth Co"));
    let (failed, list_ok) = call(&app, &growth_key, "list_incidents", json!({})).await?;
    assert!(!failed, "{list_ok}");

    // 4. /mcp/events and /mcp/webhooks preserve 402 for Free-plan key, 403 for blocked, 401 for unknown.
    for (method, uri, body) in [
        (Method::GET, "/mcp/events", Body::empty()),
        (
            Method::POST,
            "/mcp/webhooks",
            Body::from(r#"{"url":"https://hooks.example.com/e"}"#),
        ),
    ] {
        let free_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method.clone())
                    .uri(uri)
                    .header(HEADER_X_API_KEY, &free_key)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body)?,
            )
            .await?;
        assert_eq!(
            free_resp.status(),
            StatusCode::PAYMENT_REQUIRED,
            "{uri} must return 402 for Free-plan API key"
        );
        let parsed: Value =
            serde_json::from_slice(&free_resp.into_body().collect().await?.to_bytes())?;
        assert_eq!(parsed["error"], json!("payment_required"));
    }

    let blocked_events = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp/events")
                .header(HEADER_X_API_KEY, &blocked_key)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(blocked_events.status(), StatusCode::FORBIDDEN);
    let invalid_events = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp/events")
                .header(HEADER_X_API_KEY, &unknown_key)
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(invalid_events.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

/// A tool reads a record without the columns its caller may not read, where the whole read was
/// refused for the first of them (`readableColumnsOnly`, #12183): a key that only views the project
/// has its monitors, without the part of an address only those who run them read.
#[tokio::test]
async fn a_key_that_only_views_the_project_reads_its_monitors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let app = mcp(&pool).await?;
    let [status, monitor] = [Uuid::new_v4(), Uuid::new_v4()];
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2::uuid, 'Operational', 'operational', '#00cc66', 1)"#,
    )
    .bind(status)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType",
               "currentMonitorStatusId", "incomingEmailCustomLocalPart")
           VALUES ($1, 1, $2::uuid, 'Checkout', 'checkout', 'Incoming Email', $3, 'checkout-mail')"#,
    )
    .bind(monitor)
    .bind(PROJECT)
    .bind(status)
    .execute(&pool)
    .await?;

    for (tool, arguments) in [
        ("list_monitors", json!({})),
        ("get_monitor", json!({ "id": monitor })),
    ] {
        for (key, address) in [(ADMIN_KEY, Some("checkout-mail")), (VIEWER_KEY, None)] {
            let (failed, answer) = call(&app, key, tool, arguments.clone()).await?;
            assert!(!failed, "{tool}: {answer}");
            let read = match &answer["data"] {
                Value::Array(monitors) => &monitors[0],
                one => one,
            };
            assert_eq!(read["name"], json!("Checkout"), "{tool}: {answer}");
            assert_eq!(
                read.get("incomingEmailCustomLocalPart"),
                address.map(|address| json!(address)).as_ref(),
                "{tool}: {answer}"
            );
        }
    }

    // Asked for nothing but what it may not read, the record is its ID, not all of the record.
    let arguments = json!({ "id": monitor, "select": { "incomingEmailCustomLocalPart": true } });
    let (failed, answer) = call(&app, VIEWER_KEY, "get_monitor", arguments).await?;
    assert!(!failed, "{answer}");
    assert_eq!(answer["data"], json!({ "_id": monitor }), "{answer}");
    Ok(())
}

/// The permission to read the records those of `table` are read through, as a note is through its
/// incident. `None` for a table read by itself.
fn read_of_its_parent(table: &str) -> Option<&'static str> {
    let table = find_table(table)?;
    let parent = parent_access_rule(table)
        .map(|rule| rule.parent_table)
        .or_else(|| parent_list_rule(table).map(|rule| rule.parent_table))?;
    let reads = find_table(&parent)?.read_permissions();
    let mut own = reads.iter().filter(|name| name.starts_with("Read"));
    own.next().copied()
}

/// Whoever reads a table has an answer from the tool that lists it, whichever of its columns their
/// role reads.
#[tokio::test]
async fn a_list_tool_answers_every_role_that_reads_its_table() -> TestResult {
    let resolver = Arc::new(InMemoryAuthResolver::new("every-role-reads-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let executor = Arc::new(InMemoryPgExecutor::new());
    let service = PgService::new(Arc::clone(&executor) as _, PgServiceConfig::default());
    let routes = BaseApiRouter::build(BaseApiConfig {
        executor,
        auth_resolver: Arc::clone(&resolver) as _,
        service_config: PgServiceConfig::default(),
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_owned(),
    });
    let backend = PgMcpBackend::new(Arc::new(service))
        .with_api_client(Arc::new(RouterApiClient::over(routes)));
    let catalog = McpCatalog::build_from_schema_ir();
    let mut refused = Vec::new();
    let mut asked = 0;
    for tool in catalog.list_tools(Some(&["all"]), WritePolicy::default()) {
        if tool.operation != McpOperation::List || tool.is_analytics {
            continue;
        }
        let Some(table) = tool.table_name.as_deref() else {
            continue;
        };
        let parent = read_of_its_parent(table);
        for role in &tool.required_permissions {
            let held = [Some(role.as_str()), parent].into_iter().flatten();
            let access = UserTenantAccessPermission {
                permissions: held.map(UserPermission::allow).collect(),
                is_sso_sign_in_awaited: false,
            };
            let (key, id) = (Uuid::new_v4(), Uuid::new_v4().to_string());
            resolver.add_project_api_key(key, PROJECT, id, "Agent", access, false);
            let caller = ToolExecutionContext {
                project_id: Some(PROJECT.to_owned()),
                api_key: Some(key.to_string()),
                ..ToolExecutionContext::default()
            };
            asked += 1;
            if let Err(refusal) = backend
                .execute_tool(&catalog, tool, &serde_json::Map::new(), &caller)
                .await
            {
                refused.push(format!("{} as {role}: {refusal}", tool.name));
            }
        }
    }
    assert!(asked > 300, "{asked} reads asked");
    assert!(refused.is_empty(), "{refused:#?}");
    Ok(())
}
