//! The Data Security MCP tools (Node's `DataSecurityTools.ts`, #10378, #10889):
//! - all ten are listed in the catalog and in the `data-security` toolset;
//! - `MCP_READ_ONLY` leaves the two reads and strips the eight actions;
//! - `MCP_ALLOW_DESTRUCTIVE=false` keeps every tool in `tools/list` and refuses only removing
//!   a store's owners;
//! - a project API key may run the two reads and is refused all eight actions before any API
//!   request;
//! - an OAuth call posts `{ action, arguments }` to `POST /api/data-security-actions/run` and
//!   answers with `{ success, operation, done?, details, changes, stopsWorking, costs, message,
//!   record? }`;
//! - an always-ask 403 refusal from the API gets `ASKS_IN_EVERY_MODE_SUGGESTION` (never the
//!   generic 403 retry suggestion) on `POST /mcp`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor, UserPermission};
use ou_mcp::catalog::McpToolFailure;
use ou_mcp::*;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt as _;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "b0000000-0000-4000-8000-000000000001";
const USER: &str = "c3333333-3333-4333-8333-333333333333";
const DELEGATION_TOKEN: &str = "delegation-token-of-a-signed-in-client";
const API_KEY: &str = "data-security-tools-api-key";
const STORE_ID: &str = "10378000-0000-4000-8000-0000000000b1";

type Sent = (String, Value, Vec<(String, String)>);

#[derive(Debug)]
struct Api {
    answer: McpApiResponse,
    sent: Mutex<Vec<Sent>>,
}

impl Api {
    fn answering(status: u16, body: Value) -> Arc<Self> {
        Arc::new(Self {
            answer: McpApiResponse { status, body },
            sent: Mutex::new(Vec::new()),
        })
    }

    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

#[async_trait::async_trait]
impl McpApiClient for Api {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        if let Ok(mut sent) = self.sent.lock() {
            sent.push((path.to_owned(), body, headers.to_vec()));
        }
        Ok(self.answer.clone())
    }
}

fn pg_backend(api: Arc<Api>) -> TestResult<Arc<PgMcpBackend>> {
    let pool = PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(500))
        .connect_lazy("postgres://127.0.0.1:1/none")?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    Ok(Arc::new(
        PgMcpBackend::new(service).with_api_client(api as Arc<dyn McpApiClient>),
    ))
}

async fn call_backend(
    api: &Arc<Api>,
    ctx: &ToolExecutionContext,
    tool: &str,
    arguments: Value,
) -> TestResult<Result<Value, McpToolFailure>> {
    let backend = pg_backend(Arc::clone(api))?;
    let catalog = McpCatalog::build_from_schema_ir();
    let descriptor = catalog
        .find_tool(tool)
        .ok_or_else(|| format!("the catalog has no {tool}"))?;
    let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
    Ok(backend
        .execute_tool_reporting_status(&catalog, descriptor, &arguments, ctx)
        .await)
}

fn signed_in() -> ToolExecutionContext {
    ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        user_id: Some(USER.to_owned()),
        is_oauth: true,
        delegation_token: Some(DELEGATION_TOKEN.to_owned()),
        ..ToolExecutionContext::default()
    }
}

fn api_key_ctx() -> ToolExecutionContext {
    ToolExecutionContext {
        project_id: Some(PROJECT.to_owned()),
        api_key: Some(API_KEY.to_owned()),
        ..ToolExecutionContext::default()
    }
}

async fn mcp_router(api: Arc<Api>, policy: WritePolicy) -> TestResult<(axum::Router, String)> {
    let backend = pg_backend(api)?;
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        API_KEY,
        ApiKeyIdentity {
            project_id: Some(PROJECT.to_owned()),
            key_id: None,
            key_name: "Test Key".to_owned(),
            permissions: vec![UserPermission::allow("ProjectOwner")],
            can_write: true,
            is_master_admin: false,
        },
    );
    let live_access = Arc::new(InMemoryLiveAccessChecker::new());
    live_access.upsert(
        PROJECT,
        LiveUserAccess {
            user_id: USER.to_owned(),
            user_email: "jane@example.com".to_owned(),
            user_name: "Jane Doe".to_owned(),
            user_active: true,
            is_project_member: true,
            project_active: true,
            has_authorize_mcp_permission: true,
            sso_fresh: true,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
    );
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        cfg,
        Arc::new(CimdResolver::new()),
        live_access,
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        policy,
        backend,
        api_keys,
    ));

    let now = Utc::now();
    let reg = state
        .oauth
        .register_client(
            ClientMetadata::parse_registration_request(&json!({
                "client_name": "Claude Code",
                "redirect_uris": ["http://127.0.0.1:9000/cb"],
                "token_endpoint_auth_method": "none",
            }))?,
            now,
        )
        .await?;
    let verifier = "v".repeat(50);
    let challenge = Pkce::compute_challenge(&verifier);
    let req = state
        .oauth
        .check_authorization(AuthorizeParams {
            response_type: "code".to_owned(),
            client_id: reg.client_id.clone(),
            redirect_uri: "http://127.0.0.1:9000/cb".to_owned(),
            code_challenge: challenge,
            code_challenge_method: "S256".to_owned(),
            scope: ParamValue::Text("mcp:read mcp:write".to_owned()),
            state: ParamValue::Absent,
            resource: Some(state.oauth.config.resource()),
        })
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    let code = state
        .oauth
        .grant_consent(&req, USER, PROJECT, req.scopes.clone(), None, now)
        .await?;
    let tokens = state
        .oauth
        .exchange_token(
            TokenEndpointParams {
                grant_type: "authorization_code".to_owned(),
                code: Some(code),
                redirect_uri: Some("http://127.0.0.1:9000/cb".to_owned()),
                code_verifier: Some(verifier),
                refresh_token: None,
                client_id: Some(reg.client_id),
                client_secret: None,
                resource: None,
                scope: ParamValue::Absent,
            },
            None,
            now,
        )
        .await?;

    Ok((build_router(state), tokens.access_token))
}

async fn post_mcp_tool_call(
    router: &axum::Router,
    uri: &str,
    auth_header: (&str, &str),
    tool: &str,
    arguments: Value,
) -> TestResult<Value> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments },
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json")
        .header(auth_header.0, auth_header.1)
        .body(Body::from(body.to_string()))?;
    let res = router.clone().oneshot(req).await?;
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await?.to_bytes();
    let rpc: Value = serde_json::from_slice(&bytes)?;
    Ok(rpc)
}

#[test]
fn all_ten_tools_are_in_data_security_toolset_and_respect_write_policy() {
    let catalog = McpCatalog::build_from_schema_ir();

    // Listed in the catalog and in the `data-security` toolset, never in RETIRED_LEGACY_TOOL_ALIASES.
    let ds_tools: Vec<String> = catalog
        .list_tools(Some(&["data-security"]), WritePolicy::default())
        .into_iter()
        .map(|t| t.name.clone())
        .collect();
    for name in DATA_SECURITY_TOOL_NAMES {
        assert!(catalog.find_tool(name).is_some(), "missing {name}");
        assert!(
            ds_tools.iter().any(|listed| listed == name),
            "{name} not in data-security toolset"
        );
        assert!(
            !RETIRED_LEGACY_TOOL_ALIASES.contains(&name),
            "{name} still in RETIRED_LEGACY_TOOL_ALIASES"
        );
    }

    // MCP_READ_ONLY keeps only the 2 reads and removes all 8 writes.
    let read_only: Vec<String> = catalog
        .list_tools(
            Some(&["data-security"]),
            WritePolicy {
                read_only: true,
                allow_destructive: true,
            },
        )
        .into_iter()
        .map(|t| t.name.clone())
        .collect();
    for name in DATA_SECURITY_READ_TOOL_NAMES {
        assert!(
            read_only.iter().any(|listed| listed == name),
            "read-only dropped {name}"
        );
    }
    for name in DATA_SECURITY_WRITE_TOOL_NAMES {
        assert!(
            !read_only.iter().any(|listed| listed == name),
            "read-only kept write {name}"
        );
    }

    // MCP_ALLOW_DESTRUCTIVE=false keeps all 10 tools in tools/list.
    let no_delete: Vec<String> = catalog
        .list_tools(
            Some(&["data-security"]),
            WritePolicy {
                read_only: false,
                allow_destructive: false,
            },
        )
        .into_iter()
        .map(|t| t.name.clone())
        .collect();
    for name in DATA_SECURITY_TOOL_NAMES {
        assert!(
            no_delete.iter().any(|listed| listed == name),
            "allow_destructive=false dropped {name}"
        );
    }
}

#[tokio::test]
async fn oauth_call_forwards_to_route_and_maps_result() -> TestResult {
    let route_answer = json!({
        "action": "change_data_security_issue",
        "title": "Reopen \"Public S3 bucket\" on \"billing\"",
        "details": ["Issue status changes from Accepted to Open."],
        "changes": ["The issue is Open again and counts in Data Security."],
        "stopsWorking": [],
        "costs": [],
        "message": "Reopened the issue.",
        "record": {
            "type": "DataSecurityIssueView",
            "params": { "dataSecurityIssueId": "11111111-1111-4111-8111-111111111111" },
        },
    });
    let api = Api::answering(200, route_answer.clone());
    let answer = call_backend(
        &api,
        &signed_in(),
        "change_data_security_issue",
        json!({
            "dataSecurityIssueId": "11111111-1111-4111-8111-111111111111",
            "change": "reopen",
        }),
    )
    .await?
    .map_err(|f| f.message)?;

    assert_eq!(
        api.sent(),
        vec![(
            DATA_SECURITY_ACTION_RUN_PATH.to_owned(),
            json!({
                "action": "change_data_security_issue",
                "arguments": {
                    "dataSecurityIssueId": "11111111-1111-4111-8111-111111111111",
                    "change": "reopen",
                },
            }),
            vec![(
                "x-oneuptime-mcp-delegation".to_owned(),
                DELEGATION_TOKEN.to_owned(),
            )],
        )]
    );
    assert_eq!(
        answer,
        json!({
            "success": true,
            "operation": "change_data_security_issue",
            "done": route_answer["title"],
            "details": route_answer["details"],
            "changes": route_answer["changes"],
            "stopsWorking": [],
            "costs": [],
            "message": "Reopened the issue.",
            "record": route_answer["record"],
        })
    );
    Ok(())
}

#[tokio::test]
async fn api_key_can_run_reads_and_is_refused_writes_before_request() -> TestResult {
    let api = Api::answering(
        200,
        json!({
            "action": "query_data_security_proposals",
            "details": [],
            "changes": [],
            "stopsWorking": [],
            "costs": [],
            "message": "No proposals are waiting for review.",
        }),
    );

    // Both read tools answer an API key and forward x-api-key.
    for read_tool in DATA_SECURITY_READ_TOOL_NAMES {
        let answer = call_backend(&api, &api_key_ctx(), read_tool, json!({}))
            .await?
            .map_err(|f| f.message)?;
        assert_eq!(answer["success"], json!(true));
        assert_eq!(answer["operation"], json!(read_tool));
    }
    let sent_reads = api.sent();
    assert_eq!(sent_reads.len(), 2);
    assert!(sent_reads[0]
        .2
        .contains(&("apikey".to_owned(), API_KEY.to_owned())));

    // All 8 write tools refuse an API key before any request is sent.
    let write_api = Api::answering(200, json!({}));
    for write_tool in DATA_SECURITY_WRITE_TOOL_NAMES {
        let err = call_backend(&write_api, &api_key_ctx(), write_tool, json!({}))
            .await?
            .err()
            .ok_or_else(|| format!("{write_tool} answered an API key"))?;
        assert_eq!(err.message, data_security_api_key_refusal(write_tool));
    }
    assert!(write_api.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn mcp_allow_destructive_false_refuses_owner_removal_but_allows_add() -> TestResult {
    let api = Api::answering(
        200,
        json!({
            "action": "set_data_store_owners",
            "title": "Set owners on store",
            "details": [],
            "changes": [],
            "stopsWorking": [],
            "costs": [],
            "message": "Done.",
        }),
    );
    let policy = WritePolicy {
        read_only: false,
        allow_destructive: false,
    };
    let (router, token) = mcp_router(Arc::clone(&api), policy).await?;
    let auth = format!("Bearer {token}");

    // Removing owners is refused locally without hitting the API.
    let refused_rpc = post_mcp_tool_call(
        &router,
        "/mcp?toolsets=data-security",
        ("authorization", &auth),
        "set_data_store_owners",
        json!({ "dataStoreId": STORE_ID, "remove": ["Jane Doe"] }),
    )
    .await?;
    assert_eq!(refused_rpc["result"]["isError"], json!(true));
    let refused_text = refused_rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        refused_text.contains("MCP_ALLOW_DESTRUCTIVE"),
        "expected write policy refusal, got: {refused_text}"
    );
    assert!(api.sent().is_empty());

    // Adding owners (with empty remove) is forwarded to the API.
    let ok_rpc = post_mcp_tool_call(
        &router,
        "/mcp?toolsets=data-security",
        ("authorization", &auth),
        "set_data_store_owners",
        json!({ "dataStoreId": STORE_ID, "add": ["Jane Doe"], "remove": [] }),
    )
    .await?;
    assert_ne!(ok_rpc["result"]["isError"], json!(true));
    assert_eq!(api.sent().len(), 1);
    Ok(())
}

#[tokio::test]
async fn always_ask_refusal_from_api_attaches_asks_in_every_mode_suggestion() -> TestResult {
    let refusal = format!(
        "{ASKS_IN_EVERY_MODE_REFUSAL_PREFIX} Saving a rule changes what Data Security enforces. An MCP client shows no card OneUptime can wait on, so save_data_security_rule is not run here. Do it in OneUptime, on https://oneuptime.com/dashboard/{PROJECT}/data-security/settings/residency, with the page's own button or with Ask AI there, which shows the change on a card for the person to approve."
    );
    let api = Api::answering(403, json!({ "error": refusal }));
    let (router, token) = mcp_router(Arc::clone(&api), WritePolicy::default()).await?;
    let auth = format!("Bearer {token}");

    let rpc = post_mcp_tool_call(
        &router,
        "/mcp?toolsets=data-security",
        ("authorization", &auth),
        "save_data_security_rule",
        json!({ "kind": "residency", "name": "EU rule" }),
    )
    .await?;
    assert_eq!(rpc["result"]["isError"], json!(true));
    let payload_text = rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    let payload: Value = serde_json::from_str(payload_text)?;
    assert_eq!(payload["suggestion"], json!(ASKS_IN_EVERY_MODE_SUGGESTION));
    assert!(
        payload["error"]
            .as_str()
            .is_some_and(|e| e.contains(ASKS_IN_EVERY_MODE_REFUSAL_PREFIX)),
        "expected always-ask refusal text in error, got: {payload}"
    );
    Ok(())
}

#[tokio::test]
async fn call_read_tool_allows_data_security_reads_and_refuses_writes() -> TestResult {
    let api = Api::answering(
        200,
        json!({
            "action": "query_data_security_proposals",
            "details": [],
            "changes": [],
            "stopsWorking": [],
            "costs": [],
            "message": "No proposals waiting.",
        }),
    );
    let (router, _token) = mcp_router(Arc::clone(&api), WritePolicy::default()).await?;

    // Mutating Data Security tool through `oneuptime_call_read_tool` is refused as modifying data.
    let refused_rpc = post_mcp_tool_call(
        &router,
        "/mcp",
        ("x-api-key", API_KEY),
        CALL_READ_TOOL_NAME,
        json!({
            "tool": "change_data_security_issue",
            "arguments": { "dataSecurityIssueId": STORE_ID, "change": "reopen" },
        }),
    )
    .await?;
    assert_eq!(refused_rpc["result"]["isError"], json!(true));
    let text = refused_rpc["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default();
    assert!(
        text.contains("modifies data"),
        "expected modifies-data refusal, got: {text}"
    );
    assert!(api.sent().is_empty());

    // Read-only Data Security tool through `oneuptime_call_read_tool` runs on default `/mcp`.
    let ok_rpc = post_mcp_tool_call(
        &router,
        "/mcp",
        ("x-api-key", API_KEY),
        CALL_READ_TOOL_NAME,
        json!({
            "tool": "query_data_security_proposals",
            "arguments": { "which": "waiting" },
        }),
    )
    .await?;
    assert!(ok_rpc.get("error").is_none(), "rpc error: {ok_rpc}");
    assert_ne!(ok_rpc["result"]["isError"], json!(true), "rpc={ok_rpc}");
    assert_eq!(api.sent().len(), 1);
    Ok(())
}
