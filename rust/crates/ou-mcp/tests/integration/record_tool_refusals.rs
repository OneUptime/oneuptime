//! A record tool's and a workflow tool's refusals say their status code, the route's answer and
//! what the status means, as Node's did (#14640): Node's tools went through OneUptime's routes,
//! so a refused permission, a record that is not there, a value the model refuses and a plan
//! to pay for each came back as an `OneUptimeApiError` of that route's answer, and
//! `buildErrorResult` gave the agent its `statusCode`, `details` and suggestion. Asked through
//! `/mcp` with project API keys, on a PostgreSQL database of the test's own.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, PgAuthResolver, PgAuthSettings, ProjectAuthState,
    SubscriptionPlan,
};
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
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let backend = PgMcpBackend::with_auth_resolver(service, Arc::clone(&resolver));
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

/// Audit Round 5 (`A5-T1-04`): least-privilege MCP keys (`ProjectMember` / `MonitorViewer`)
/// calling `list_monitors`, `get_monitor`, and `get_project` succeed without 403 select refusals
/// because `PgMcpBackend` pre-filters columns via `RbacEngine::without_unreadable_columns`.
#[tokio::test]
async fn audit5_mcp_least_privilege_reads_strip_unreadable_columns_without_403() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = Uuid::parse_str(PROJECT)?;
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderCustomerId")
           VALUES ($1, 1, 'Alpha', 'alpha', 'cus_secret_123')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00cc66', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               _id, version, "projectId", name, slug, "monitorType",
               "currentMonitorStatusId", "incomingRequestSecretKey"
           ) VALUES ($1, 1, $2, 'Checkout API', 'checkout-api', 'API', $3, $4)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(status_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    let member_key = Uuid::new_v4();
    let monitor_viewer_key = Uuid::new_v4();
    let resolver = InMemoryAuthResolver::new("a5-t1-04-secret");
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.add_project_api_key(
        member_key,
        PROJECT,
        Uuid::new_v4().to_string(),
        "MemberAgent",
        grant("ProjectMember"),
        false,
    );
    resolver.add_project_api_key(
        monitor_viewer_key,
        PROJECT,
        Uuid::new_v4().to_string(),
        "MonitorViewerAgent",
        grant("MonitorViewer"),
        false,
    );

    let auth: Arc<dyn AuthResolver> = Arc::new(resolver);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig {
            encryption_secret: "a5-t1-04-enc-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let backend = Arc::new(PgMcpBackend::with_auth_resolver(service, Arc::clone(&auth)));
    let catalog = Arc::new(McpCatalog::build_from_schema_ir());
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::clone(&catalog),
        oauth,
        WritePolicy::default(),
        Arc::clone(&backend) as Arc<dyn McpToolBackend>,
        Arc::new(PgApiKeyVerifier::new(auth)),
    ));
    let app = build_router(state);

    // 1. MonitorViewer calling `list_monitors` succeeds and strips restricted columns.
    let (is_err, list_res) = call(
        &app,
        &monitor_viewer_key.to_string(),
        "list_monitors",
        json!({}),
    )
    .await?;
    assert!(
        !is_err,
        "list_monitors failed for MonitorViewer: {list_res}"
    );
    let monitors = list_res["data"].as_array().ok_or("monitors array")?;
    assert_eq!(monitors.len(), 1);
    assert_eq!(monitors[0]["name"], json!("Checkout API"));
    assert!(
        monitors[0].get("incomingRequestSecretKey").is_none(),
        "restricted Monitor column must be stripped for MonitorViewer"
    );

    // 2. MonitorViewer calling `get_monitor` succeeds and strips restricted columns.
    let (is_err, get_mon) = call(
        &app,
        &monitor_viewer_key.to_string(),
        "get_monitor",
        json!({ "id": monitor_id.to_string() }),
    )
    .await?;
    assert!(!is_err, "get_monitor failed for MonitorViewer: {get_mon}");
    assert_eq!(get_mon["data"]["name"], json!("Checkout API"));
    assert!(get_mon["data"].get("incomingRequestSecretKey").is_none());

    // 3. ProjectMember reading `Project` (60+ restricted columns — far more than
    //    MAX_SELECT_COLUMN_RETRIES) succeeds in a single pass via `PgMcpBackend` pre-filtering
    //    and strips unreadable columns.
    let project_table = ou_db_pg::find_table("Project").ok_or("Project table")?;
    let all_project_cols: Vec<String> = project_table
        .columns()
        .iter()
        .map(|c| c.name.to_owned())
        .collect();
    let project_tool = McpToolDescriptor {
        name: "get_project".to_owned(),
        description: "Get Project".to_owned(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations {
            title: "Get Project".to_owned(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        },
        access: McpToolAccess::Read,
        operation: McpOperation::Read,
        table_name: Some("Project".to_owned()),
        crud_api_path: Some("/api/project".to_owned()),
        required_permissions: vec!["ReadProject".to_owned()],
        readable_columns: all_project_cols,
        is_analytics: false,
    };
    let member_ctx = ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        api_key: Some(member_key.to_string()),
        permissions: vec![UserPermission::allow("ProjectMember")],
        can_write: false,
        ..ToolExecutionContext::default()
    };
    let mut args = serde_json::Map::new();
    args.insert("id".to_owned(), json!(PROJECT));
    let get_proj = backend
        .execute_tool(&catalog, &project_tool, &args, &member_ctx)
        .await
        .map_err(|e| format!("get_project failed for ProjectMember: {e}"))?;
    assert_eq!(get_proj["data"]["name"], json!("Alpha"));
    assert!(
        get_proj["data"].get("createdOwnerEmail").is_none(),
        "restricted Project column must be stripped for ProjectMember"
    );
    Ok(())
}
