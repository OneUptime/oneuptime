//! "Test connection" of an AI provider account (`POST /llm-observability-connection/test`,
//! Node's `OpenAIConnector.testConnection` and `AnthropicConnector.testConnection`) against a
//! fake provider API: the requests each makes - key, version, window, grouping, pages - and the
//! answer the dashboard reads (`LlmConnectionTestResult`), first of the connectors, then of the
//! route over PostgreSQL with the bodies the Connect page sends (`LlmConnectApi.ts`).

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_ai::llm_connections::test_results::TestStatus;
use ou_ai::llm_connections::{merge_secrets, test_connection, validate_settings, TestedProvider};
use ou_ai::store::PgAiPipelinesStore;
use ou_ai::{
    build_app_pipelines_router, AIBillingService, AiState, AlwaysSucceedCharger,
    LLMCompletionRequest, LLMCompletionResponse, LLMProviderConfig, LlmCompletionBackend, LlmError,
    LlmType,
};
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_security_connectors::testing::{answer, path_of, query_of, FakeApi};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-18T05:00:00Z")
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

#[tokio::test]
async fn an_openai_admin_key_reads_a_week_of_usage_and_cost() -> Result<(), String> {
    let api = FakeApi::new(|request, before| {
        let page = query_of(request, "page").unwrap_or_default();
        Ok(match path_of(request).as_str() {
            "/v1/organization/usage/completions" if page.is_empty() => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_465_600, "results": [
                        { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1",
                          "user_id": "user_1", "input_tokens": 1000, "output_tokens": 200,
                          "num_model_requests": 3 }
                    ]}],
                    "has_more": true,
                    "next_page": "page_2"
                }),
            ),
            "/v1/organization/usage/completions" => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_552_000, "results": [
                        { "model": "gpt-4o-mini", "project_id": "proj_1", "api_key_id": "key_2",
                          "user_id": "user_2", "input_tokens": 10, "output_tokens": 5,
                          "num_model_requests": 1 }
                    ]}],
                    "has_more": false
                }),
            ),
            "/v1/organization/costs" => answer(
                200,
                &json!({
                    "data": [{ "start_time": 1_797_465_600, "results": [
                        { "project_id": "proj_1", "line_item": "gpt-4o, output",
                          "amount": { "value": 1.5, "currency": "usd" } }
                    ]}],
                    "has_more": false
                }),
            ),
            other => answer(404, &json!({ "error": format!("{other} after {before}") })),
        })
    });
    let settings = validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        object(json!({ "adminKey": "sk-admin-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Pass, "{result:?}");
    let counts = result.counts.clone().unwrap_or_default();
    assert_eq!(counts.days, 7);
    assert_eq!(counts.models, 2);
    assert_eq!(counts.people, 2);
    assert_eq!(counts.api_keys, 2);
    assert_eq!(counts.projects, 1);
    assert_eq!(counts.input_tokens, 1010.0);
    assert_eq!(counts.requests, 4.0);
    assert_eq!(counts.cost_usd, 1.5);

    let requests = api.requests();
    assert_eq!(requests.len(), 3);
    let first = &requests[0];
    assert_eq!(
        first.header_value("Authorization"),
        Some("Bearer sk-admin-0123456789abcdefghij")
    );
    // The last 7 UTC days, today included: start inclusive, end exclusive.
    assert_eq!(query_of(first, "start_time").as_deref(), Some("1797033600"));
    assert_eq!(query_of(first, "end_time").as_deref(), Some("1797638400"));
    assert_eq!(query_of(first, "bucket_width").as_deref(), Some("1d"));
    assert_eq!(query_of(&requests[1], "page").as_deref(), Some("page_2"));
    assert_eq!(path_of(&requests[2]), "/v1/organization/costs");
    Ok(())
}

#[tokio::test]
async fn an_anthropic_admin_key_with_no_usage_is_a_warning() -> Result<(), String> {
    let api = FakeApi::new(|_, _| Ok(answer(200, &json!({ "data": [], "has_more": false }))));
    let settings = validate_settings(
        TestedProvider::Anthropic,
        Map::new(),
        object(json!({ "adminKey": "sk-ant-admin01-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Warn);
    assert_eq!(
        result.message,
        "Connected, but there is no usage in the last 7 days. Usage will show up as soon as there is some."
    );
    let requests = api.requests();
    assert_eq!(
        requests.iter().map(path_of).collect::<Vec<_>>(),
        vec![
            "/v1/organizations/usage_report/messages".to_string(),
            "/v1/organizations/cost_report".to_string()
        ]
    );
    assert_eq!(
        requests[0].header_value("x-api-key"),
        Some("sk-ant-admin01-0123456789abcdefghij")
    );
    assert_eq!(
        requests[0].header_value("anthropic-version"),
        Some("2023-06-01")
    );
    assert_eq!(
        query_of(&requests[0], "starting_at").as_deref(),
        Some("2026-12-12T00:00:00.000Z")
    );
    Ok(())
}

#[tokio::test]
async fn a_refused_key_fails_and_never_says_the_key() -> Result<(), String> {
    let api = FakeApi::new(|_, _| {
        Ok(answer(
            401,
            &json!({ "error": { "message": "Incorrect API key provided: sk-admin-0123456789abcdefghij" } }),
        ))
    });
    let settings = validate_settings(
        TestedProvider::OpenAi,
        Map::new(),
        object(json!({ "adminKey": "sk-admin-0123456789abcdefghij" })),
        true,
    )?;
    let result = test_connection(&settings, api.as_ref(), now(), None).await;
    assert_eq!(result.status, TestStatus::Fail);
    let json = serde_json::to_value(&result).map_err(|error| error.to_string())?;
    assert_eq!(json["failureKind"], json!("authentication"));
    assert!(!json.to_string().contains("0123456789abcdefghij"), "{json}");
    Ok(())
}

#[test]
fn settings_are_checked_as_a_save_checks_them() {
    assert_eq!(
        validate_settings(
            TestedProvider::OpenAi,
            Map::new(),
            object(json!({ "adminKey": "sk-proj-abc" })),
            true
        )
        .err()
        .as_deref(),
        Some("This is a project API key. Reading usage and costs needs an OpenAI admin key, which starts with sk-admin-.")
    );
    assert!(validate_settings(TestedProvider::OpenAi, Map::new(), Map::new(), true).is_err());
    assert!(validate_settings(
        TestedProvider::Anthropic,
        object(json!({ "region": "eu" })),
        object(json!({ "adminKey": "sk-ant-admin01-abc" })),
        true
    )
    .is_err());
    // A credential left empty keeps the stored one; null takes it away.
    let stored = object(json!({ "adminKey": "sk-admin-stored" }));
    assert_eq!(
        merge_secrets(
            TestedProvider::OpenAi,
            &stored,
            &object(json!({ "adminKey": "" }))
        ),
        Ok(stored.clone())
    );
    assert_eq!(
        merge_secrets(
            TestedProvider::OpenAi,
            &stored,
            &object(json!({ "adminKey": null }))
        ),
        Ok(Map::new())
    );
    assert!(merge_secrets(
        TestedProvider::OpenAi,
        &stored,
        &object(json!({ "typo": null }))
    )
    .is_err());
}

// ---------------------------------------------------------------------------------------------
// The route, over PostgreSQL.
// ---------------------------------------------------------------------------------------------

type RouteResult = Result<(), Box<dyn std::error::Error>>;

const SECRET: &str = "llm-connection-test-secret";
const OPENAI_KEY: &str = "sk-admin-route0123456789abcdefghij";
const REFUSED_KEY: &str = "sk-admin-refused0123456789abcdefgh";
const STORED_KEY: &str = "sk-ant-admin01-stored0123456789abcdefghij";
const NEW_KEY: &str = "sk-ant-admin01-typed0123456789abcdefghij";

/// No model is asked by a connection test.
#[derive(Debug)]
struct NoModel;

#[async_trait]
impl LlmCompletionBackend for NoModel {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Err(LlmError::InvalidConfig(
            "a connection test asks no model".to_string(),
        ))
    }
}

struct Route {
    _db: ou_testkit::TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    app: axum::Router,
    api: Arc<FakeApi>,
    project_a: Uuid,
    project_b: Uuid,
    owner_a: String,
    owner_b: String,
}

/// A provider that answers each report with one day of usage and its cost, and refuses
/// [`REFUSED_KEY`] as OpenAI refuses a key.
fn provider_api() -> Arc<FakeApi> {
    FakeApi::new(|request, _| {
        if request.header_value("Authorization") == Some(format!("Bearer {REFUSED_KEY}").as_str()) {
            return Ok(answer(
                401,
                &json!({ "error": { "message": format!("Incorrect API key provided: {REFUSED_KEY}") } }),
            ));
        }
        Ok(match path_of(request).as_str() {
            "/v1/organization/usage/completions" => answer(
                200,
                &json!({ "data": [{ "start_time": 1_797_465_600, "results": [
                    { "model": "gpt-4o", "project_id": "proj_1", "api_key_id": "key_1",
                      "user_id": "user_1", "input_tokens": 1000, "output_tokens": 200,
                      "num_model_requests": 3 }
                ]}], "has_more": false }),
            ),
            "/v1/organization/costs" => answer(
                200,
                &json!({ "data": [{ "start_time": 1_797_465_600, "results": [
                    { "project_id": "proj_1", "line_item": "gpt-4o, output",
                      "amount": { "value": 0.75, "currency": "usd" } }
                ]}], "has_more": false }),
            ),
            "/v1/organizations/usage_report/messages" => answer(
                200,
                &json!({ "data": [{ "starting_at": "2026-12-15T00:00:00Z", "results": [
                    { "model": "claude-opus-5-5", "workspace_id": null, "api_key_id": "apikey_1",
                      "account_id": "user_1", "uncached_input_tokens": 400,
                      "output_tokens": 100 }
                ]}], "has_more": false }),
            ),
            "/v1/organizations/cost_report" => answer(
                200,
                &json!({ "data": [{ "starting_at": "2026-12-15T00:00:00Z", "results": [
                    { "workspace_id": null, "cost_type": "tokens", "token_type": "output_tokens",
                      "model": "claude-opus-5-5", "amount": "250", "currency": "USD" }
                ]}], "has_more": false }),
            ),
            other => answer(404, &json!({ "error": format!("no {other}") })),
        })
    })
}

fn member_of(resolver: &InMemoryAuthResolver, project: Uuid, permission: &str) -> String {
    let user_id = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        user_id.clone(),
        project.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow(permission)],
        },
        vec![],
    );
    resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id,
            session_id: Some(format!("sess-{project}-{permission}")),
            is_master_admin: false,
            exp: Some(Utc::now().timestamp() + 3600),
        })
        .unwrap_or_default()
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableAi")
           VALUES ($1, 1, 'Shop', $2, true)"#,
    )
    .bind(project_id)
    .bind(format!("llm-connection-{project_id}"))
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// The server's AI routes on a fresh database, LLM Observability on unless `server_products`
/// names what stays on (`SERVER_PRODUCTS`).
async fn route(server_products: Option<&str>) -> Result<Option<Route>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project_a = seed_project(&pool).await?;
    let project_b = seed_project(&pool).await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "llm-connection-encryption-secret".to_string(),
            hooks: PgHookRegistry::new(),
            ..PgServiceConfig::default()
        },
    ));
    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    for project in [project_a, project_b] {
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let owner_a = member_of(&resolver, project_a, "ProjectOwner");
    let owner_b = member_of(&resolver, project_b, "ProjectAdmin");
    let api = provider_api();
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let mut state = AiState::with_pipeline_store(
        LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("sk-model-key".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model_name: Some("gpt-4o-mini".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        billing,
        Arc::new(NoModel),
        Arc::new(PgAiPipelinesStore::with_service(
            pool.clone(),
            Arc::clone(&service),
        )),
    )
    .with_auth_resolver(resolver as Arc<dyn AuthResolver>)
    .with_llm_connector_transport(
        Arc::clone(&api) as Arc<dyn ou_security_connectors::ConnectorTransport>
    );
    if let Some(on) = server_products {
        state = state.with_server_products(ServerProducts::new(Arc::clone(&service), on, false));
    }
    Ok(Some(Route {
        _db: db,
        pool,
        service,
        app: build_app_pipelines_router(Arc::new(state)),
        api,
        project_a,
        project_b,
        owner_a,
        owner_b,
    }))
}

/// A connection saved as the API saves it: its credentials as JSON text, encrypted at rest.
async fn save_connection(
    route: &Route,
    provider: &str,
    secrets: Value,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table("LlmObservabilityConnection")
        .ok_or("no LlmObservabilityConnection table")?;
    let created = route
        .service
        .create(
            table,
            object(json!({
                "projectId": route.project_a.to_string(),
                "name": format!("{provider} connection"),
                "provider": provider,
                "config": {},
                "secrets": secrets.to_string(),
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the created connection has no id")?;
    Ok(Uuid::parse_str(id)?)
}

async fn post_test(
    route: &Route,
    project: Uuid,
    bearer: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/llm-observability-connection/test")
        .header("authorization", format!("Bearer {bearer}"))
        .header("projectid", project.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = route.app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

fn keys_sent(route: &Route, header_name: &str) -> Vec<String> {
    route
        .api
        .requests()
        .iter()
        .filter_map(|request| request.header_value(header_name).map(str::to_string))
        .collect()
}

#[tokio::test]
async fn the_connect_page_tests_unsaved_settings_and_saved_connections() -> RouteResult {
    let Some(route) = route(None).await? else {
        return Ok(());
    };

    // Settings never saved: the provider is asked with the key typed in.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": OPENAI_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["provider"], json!("openai"));
    assert_eq!(result["status"], json!("pass"), "{result}");
    assert_eq!(result["counts"]["days"], json!(7));
    assert_eq!(result["counts"]["inputTokens"], json!(1000.0));
    assert_eq!(result["counts"]["requests"], json!(3.0));
    assert_eq!(result["counts"]["costUsd"], json!(0.75));
    assert_eq!(
        route.api.requests().iter().map(path_of).collect::<Vec<_>>(),
        vec![
            "/v1/organization/usage/completions".to_string(),
            "/v1/organization/costs".to_string()
        ]
    );
    assert_eq!(
        keys_sent(&route, "Authorization"),
        vec![
            format!("Bearer {OPENAI_KEY}"),
            format!("Bearer {OPENAI_KEY}")
        ]
    );

    // A saved connection: its credentials are encrypted at rest and read back to test with.
    let saved = save_connection(&route, "anthropic", json!({ "adminKey": STORED_KEY })).await?;
    let at_rest: String = sqlx::query_scalar(
        r#"SELECT "secrets" FROM "LlmObservabilityConnection" WHERE "_id" = $1"#,
    )
    .bind(saved)
    .fetch_one(&route.pool)
    .await?;
    assert!(
        !at_rest.contains(STORED_KEY),
        "stored in plaintext: {at_rest}"
    );
    // A credential the edit form leaves empty keeps the stored one.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": saved.to_string(), "config": {}, "secrets": { "adminKey": "" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["provider"], json!("anthropic"));
    assert_eq!(result["status"], json!("pass"), "{result}");
    assert_eq!(result["counts"]["inputTokens"], json!(400.0));
    assert_eq!(result["counts"]["costUsd"], json!(2.5));
    assert_eq!(
        keys_sent(&route, "x-api-key"),
        vec![STORED_KEY.to_string(), STORED_KEY.to_string()]
    );

    // The edit form's unsaved key is tested over the stored one.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": saved.to_string(), "secrets": { "adminKey": NEW_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(
        keys_sent(&route, "x-api-key").last().map(String::as_str),
        Some(NEW_KEY)
    );

    // A refused key fails the test, says why, and never says the key.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": REFUSED_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], json!("fail"));
    assert_eq!(result["failureKind"], json!("authentication"));
    assert!(
        result["message"].as_str().is_some_and(|message| {
            message.starts_with("OpenAI completions usage request failed with HTTP 401")
        }),
        "{result}"
    );
    assert!(
        !result.to_string().contains("refused0123456789"),
        "{result}"
    );
    Ok(())
}

#[tokio::test]
async fn a_saved_connection_is_tested_only_in_its_project_and_by_a_ported_connector() -> RouteResult
{
    let Some(route) = route(None).await? else {
        return Ok(());
    };
    let anthropic = save_connection(&route, "anthropic", json!({ "adminKey": STORED_KEY })).await?;
    let cursor = save_connection(
        &route,
        "cursor",
        json!({ "apiKey": "crsr_0123456789abcdefghij" }),
    )
    .await?;

    // Another project's admin cannot test it, and is not told whether it exists.
    let (status, result) = post_test(
        &route,
        route.project_b,
        &route.owner_b,
        json!({ "connectionId": anthropic.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{result}");
    assert_eq!(
        result["message"],
        json!("You are not authorized to access this project's data.")
    );
    let (status, unknown) = post_test(
        &route,
        route.project_b,
        &route.owner_b,
        json!({ "connectionId": Uuid::new_v4().to_string() }),
    )
    .await?;
    assert_eq!(
        (status, &unknown["message"]),
        (StatusCode::FORBIDDEN, &result["message"])
    );

    // A provider whose connector is not ported here is not tested, and says so.
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "connectionId": cursor.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{result}");
    assert_eq!(
        result["message"],
        json!("Testing Cursor connections is not served by this OneUptime server yet. These settings were not checked.")
    );
    assert!(route.api.requests().is_empty(), "nobody is asked");
    Ok(())
}

#[tokio::test]
async fn no_connection_is_tested_while_llm_observability_is_switched_off() -> RouteResult {
    let Some(route) = route(Some("incidents")).await? else {
        return Ok(());
    };
    let (status, result) = post_test(
        &route,
        route.project_a,
        &route.owner_a,
        json!({ "provider": "openai", "config": {}, "secrets": { "adminKey": OPENAI_KEY } }),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{result}");
    assert!(
        result["message"].as_str().is_some_and(
            |message| message.starts_with("LLM Observability is switched off on this server.")
        ),
        "{result}"
    );
    assert!(route.api.requests().is_empty(), "nobody is asked");
    Ok(())
}
