//! Security regression tests for CRITICAL #1 (`ou-ai` HTTP pipeline routes):
//! - Fail-closed authentication (`401 Unauthorized`) across all user-facing and
//!   `/api/ai-agent*` routes, including spoofed-header rejection.
//! - Tenant isolation & RBAC (`422`) for cross-tenant requests and read-only/viewer callers,
//!   and `406` where a project's single sign-on is awaited.
//! - Server-administrator-only tests of a global provider on
//!   `POST /api/llm-provider/test`, which names a saved provider (`llmProviderId`).
//! - Real DNS + SSRF protection blocking loopback, RFC 1918, link-local,
//!   metadata, and DNS-rebinding targets on `/api/external-mcp-server/test` (a saved
//!   server's address, never one in the body) and on the provider `/api/llm-provider/test`
//!   asks.
//! - Constant-time AI agent key verification (plaintext and SHA-256 hash) and
//!   project scoping on `/api/ai-agent/*`, `/api/ai-agent-task/*`, `/api/ai-agent-data/*`.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::external_mcp::check::ExternalMcpSettings;
use ou_ai::external_mcp::store::{
    ExternalMcpServerStore, McpProxyJob, McpProxyRunner, RunnerJobState, StoredMcpServer,
};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::unified_approval::{build_unified_approval_router, UnifiedApprovalState};
use ou_ai::*;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate, TrialHeldBackFeature};
use ou_db_pg::{
    plan_required_message, DbError, InteractionProps, PlanType, UserPermission,
    UserTenantAccessPermission, SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_telemetry::exception::sha256_hex;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct EchoLlm;

#[async_trait]
impl LlmCompletionBackend for EchoLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        Ok(LLMCompletionResponse {
            content: "ok".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: Some(LLMUsage {
                prompt_tokens: 10,
                completion_tokens: 5,
                total_tokens: 15,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("gpt-4o-mini".to_string()),
            reasoning: None,
        })
    }
}

fn default_provider() -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-secret-key-should-not-leak".to_string()),
        base_url: Some("https://api.openai.com/v1".to_string()),
        model_name: Some("gpt-4o-mini".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

/// The projects' saved MCP servers, as Test connection reads them: a server only by its own
/// project's callers (the PostgreSQL store's update rule), and what each test recorded.
#[derive(Debug, Default)]
struct SavedMcpServers {
    servers: Mutex<HashMap<Uuid, StoredMcpServer>>,
    recorded: Mutex<HashMap<Uuid, Map<String, Value>>>,
}

impl SavedMcpServers {
    /// A server of `project` at `url`, signed in to with nothing; its id.
    fn save(&self, project: &str, url: &str) -> String {
        let id = Uuid::new_v4();
        self.servers.lock().insert(
            id,
            StoredMcpServer {
                id,
                project_id: Uuid::parse_str(project).ok(),
                name: Some("Saved".to_string()),
                url: Some(url.to_string()),
                auth_type: Some(json!("None")),
                bearer_token: None,
                headers: None,
                oauth_token_url: None,
                oauth_client_id: None,
                oauth_client_secret: None,
                oauth_scope: None,
                oauth_audience: None,
                tool_call_timeout_in_seconds: None,
                is_enabled: Some(true),
            },
        );
        id.to_string()
    }

    /// What the last test of the server `id` recorded.
    fn recorded(&self, id: &str) -> Option<Map<String, Value>> {
        let id = Uuid::parse_str(id).ok()?;
        self.recorded.lock().get(&id).cloned()
    }
}

#[async_trait]
impl ExternalMcpServerStore for SavedMcpServers {
    async fn server_to_test(
        &self,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        let tenant = props
            .normalized_tenant_id()
            .and_then(|tenant| Uuid::parse_str(&tenant).ok());
        Ok(self
            .servers
            .lock()
            .get(&id)
            .filter(|server| props.is_master_admin || server.project_id == tenant)
            .cloned())
    }

    async fn record_connection(&self, id: Uuid, data: Map<String, Value>) -> Result<(), DbError> {
        self.recorded.lock().insert(id, data);
        Ok(())
    }

    async fn find_runner(&self, _id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        Ok(None)
    }

    async fn insert_mcp_proxy_job(&self, _job: &McpProxyJob) -> Result<(), String> {
        Err("These servers are reached directly.".to_string())
    }

    async fn read_runner_job(&self, _id: Uuid) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }

    async fn time_out_runner_job(
        &self,
        _id: Uuid,
        _reason: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        Ok(None)
    }
}

struct SecurityFixture {
    app: axum::Router,
    /// Who may sign in, and with what.
    auth: Arc<InMemoryAuthResolver>,
    state: Arc<AiState>,
    store: Arc<InMemoryAiPipelinesStore>,
    /// The saved MCP servers Test connection names.
    mcp_servers: Arc<SavedMcpServers>,
    /// Project A's MCP server, on an address OneUptime never reaches.
    mcp_server_a: String,
    /// The saved LLM providers the Test button names.
    providers: Arc<InMemoryAiStore>,
    /// Project A's provider, on a public address.
    provider_a_id: String,
    /// Project B's provider, on a public address.
    provider_b_id: String,
    project_a: String,
    project_b: String,
    owner_a_key: String,
    viewer_a_key: String,
    readonly_a_key: String,
    owner_b_key: String,
    master_key: String,
    viewer_user_jwt: String,
    zero_project_user_jwt: String,
    owner_a_user_jwt: String,
    agent_a_id: String,
    agent_a_key: String,
    agent_hashed_id: String,
    agent_hashed_key: String,
    /// Who may sign in, and with what.
    people: Arc<InMemoryAuthResolver>,
}

/// Saves an OpenAI-compatible provider at `base_url`: `project`'s, or a global one no project
/// owns; its id.
fn save_provider(store: &InMemoryAiStore, project: Option<&str>, base_url: &str) -> String {
    let id = Uuid::new_v4();
    let project_id = project.and_then(|project| Uuid::parse_str(project).ok());
    store.put_provider(ou_ai::store::LlmProviderRecord {
        id,
        project_id,
        name: Some("Test provider".to_string()),
        llm_type: Some("OpenAICompatible".to_string()),
        api_key: Some("sk-saved-provider-key".to_string()),
        base_url: Some(base_url.to_string()),
        model_name: Some("served-model".to_string()),
        is_global_llm: project_id.is_none(),
        ..ou_ai::store::LlmProviderRecord::default()
    });
    id.to_string()
}

fn build_fixture() -> SecurityFixture {
    fixture_with_gate(Arc::new(NothingHeldBack))
}

/// The fixture on a server that holds a trial without a card back as `trial_gate` says.
fn fixture_with_gate(trial_gate: Arc<dyn TrialFeatureGate>) -> SecurityFixture {
    let project_a = Uuid::new_v4().to_string();
    let project_b = Uuid::new_v4().to_string();

    let resolver = Arc::new(InMemoryAuthResolver::new("ai-security-jwt-secret"));
    let people = Arc::clone(&resolver);
    for pid in [&project_a, &project_b] {
        resolver.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }

    let owner_a = Uuid::new_v4();
    resolver.add_project_api_key(
        owner_a,
        project_a.clone(),
        Uuid::new_v4().to_string(),
        "owner-a",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        false,
    );

    let viewer_a = Uuid::new_v4();
    resolver.add_project_api_key(
        viewer_a,
        project_a.clone(),
        Uuid::new_v4().to_string(),
        "viewer-a",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("Viewer")],
        },
        false,
    );

    let readonly_a = Uuid::new_v4();
    resolver.add_project_api_key(
        readonly_a,
        project_a.clone(),
        Uuid::new_v4().to_string(),
        "readonly-a",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        true,
    );

    let owner_b = Uuid::new_v4();
    resolver.add_project_api_key(
        owner_b,
        project_b.clone(),
        Uuid::new_v4().to_string(),
        "owner-b",
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        false,
    );

    let master = Uuid::new_v4();
    resolver.set_master_api_key(master, Some(Uuid::new_v4().to_string()));

    // Signed-in users authenticating via Bearer JWT (no implicit projectid header):
    // 1) viewer_user: Viewer in Project A only
    // 2) zero_project_user: zero project memberships
    // 3) owner_a_user: ProjectOwner in Project A
    let exp = Some(Utc::now().timestamp() + 3600);
    let viewer_user_id = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        viewer_user_id.clone(),
        project_a.clone(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("Viewer")],
        },
        vec![],
    );
    let viewer_user_jwt = resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: viewer_user_id,
            session_id: Some("sess-viewer".to_string()),
            is_master_admin: false,
            exp,
        })
        .unwrap_or_default();

    let zero_project_user_id = Uuid::new_v4().to_string();
    let zero_project_user_jwt = resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: zero_project_user_id,
            session_id: Some("sess-zero".to_string()),
            is_master_admin: false,
            exp,
        })
        .unwrap_or_default();

    let owner_a_user_id = Uuid::new_v4().to_string();
    resolver.set_user_tenant_permissions(
        owner_a_user_id.clone(),
        project_a.clone(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        vec![],
    );
    let owner_a_user_jwt = resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: owner_a_user_id,
            session_id: Some("sess-owner-a".to_string()),
            is_master_admin: false,
            exp,
        })
        .unwrap_or_default();

    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let agent_a_id = Uuid::new_v4().to_string();
    let agent_a_key = "plain-agent-secret-token-a".to_string();
    store.register_ai_agent(AiAgentRecord {
        id: agent_a_id.clone(),
        project_id: Some(project_a.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: agent_a_key.clone(),
    });
    let agent_hashed_id = Uuid::new_v4().to_string();
    let agent_hashed_key = "hashed-agent-secret-token-a".to_string();
    store.register_ai_agent(AiAgentRecord {
        id: agent_hashed_id.clone(),
        project_id: Some(project_a.clone()),
        is_global_ai_agent: false,
        source: CodeFixAgentSource::AIAgent,
        key: sha256_hex(&agent_hashed_key),
    });

    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert(
        "public-mcp.example",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    );
    dns.insert(
        "public-llm.example",
        vec![IpAddr::V4(Ipv4Addr::new(104, 18, 7, 192))],
    );
    dns.insert(
        "rebind-loopback.example",
        vec![IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))],
    );
    dns.insert(
        "rebind-private.example",
        vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
    );
    dns.insert(
        "rebind-imds.example",
        vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
    );

    let providers = Arc::new(InMemoryAiStore::new());
    let provider_a_id = save_provider(
        &providers,
        Some(&project_a),
        "https://public-llm.example/v1",
    );
    let provider_b_id = save_provider(
        &providers,
        Some(&project_b),
        "https://public-llm.example/v1",
    );

    // A deployment that blocks private addresses (OneUptime Cloud's), so no test here sends a
    // request anywhere.
    let mcp_servers = Arc::new(SavedMcpServers::default());
    let mcp_server_a = mcp_servers.save(&project_a, "http://10.0.0.5/mcp");
    let mut mcp_settings = ExternalMcpSettings::default();
    mcp_settings.egress.block_private = true;

    let state = Arc::new(
        AiState::over_store(
            default_provider(),
            Arc::new(EchoLlm),
            Arc::clone(&store) as Arc<dyn AiPipelineStore>,
        )
        .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>)
        .with_dns_lookup(dns)
        .with_trial_gate(trial_gate)
        .with_llm_provider_store(Arc::clone(&providers) as Arc<dyn ou_ai::store::LlmProviderStore>)
        .with_external_mcp_servers(
            Arc::clone(&mcp_servers) as Arc<dyn ExternalMcpServerStore>,
            mcp_settings,
        ),
    );

    let app = build_app_pipelines_router(Arc::clone(&state));
    SecurityFixture {
        app,
        auth: resolver,
        state,
        store,
        mcp_servers,
        mcp_server_a,
        providers,
        provider_a_id,
        provider_b_id,
        project_a,
        project_b,
        owner_a_key: owner_a.to_string(),
        viewer_a_key: viewer_a.to_string(),
        readonly_a_key: readonly_a.to_string(),
        owner_b_key: owner_b.to_string(),
        master_key: master.to_string(),
        viewer_user_jwt,
        zero_project_user_jwt,
        owner_a_user_jwt,
        agent_a_id,
        agent_a_key,
        agent_hashed_id,
        agent_hashed_key,
        people,
    }
}

async fn send(
    app: &axum::Router,
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = if let Some(b) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&b)?))?
    } else {
        builder.body(Body::empty())?
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let parsed = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, parsed))
}

#[tokio::test]
async fn unauthenticated_and_spoofed_header_calls_to_ai_pipelines_return_401() -> TestResult {
    let f = build_fixture();
    let forged_headers = [
        ("x-user-id", "11111111-1111-1111-1111-111111111111"),
        ("x-project-id", f.project_a.as_str()),
        ("x-permissions", "ProjectOwner,MasterAdmin"),
        ("x-ou-is-master-admin", "true"),
        ("x-ou-is-root", "1"),
    ];

    let routes: Vec<(Method, &str, Option<Value>)> = vec![
        (
            Method::POST,
            "/api/ai-chat/send-message",
            Some(json!({"projectId": f.project_a, "message": "hello"})),
        ),
        (
            Method::POST,
            "/api/ai-chat/respond-to-approval",
            Some(json!({"projectId": f.project_a, "approvalId": "a1", "decision": "approve"})),
        ),
        (
            Method::POST,
            "/api/ai-chat/cancel-run",
            Some(json!({"runId": "r1"})),
        ),
        (
            Method::POST,
            "/api/ai-chat/message-feedback",
            Some(json!({"messageId": "m1", "rating": "up"})),
        ),
        (
            Method::POST,
            "/api/ai-chat/message-test-page",
            Some(json!({"path": "/"})),
        ),
        (
            Method::POST,
            "/api/ai-chat/rename-conversation",
            Some(json!({"conversationId": "c1", "title": "x"})),
        ),
        (
            Method::POST,
            "/api/setup-actions/run",
            Some(
                json!({"action": "set_up_website_monitoring", "arguments": {"address": "example.com"}}),
            ),
        ),
        (
            Method::POST,
            "/api/ai-investigation/incident",
            Some(json!({"incidentId": "i1"})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/alert",
            Some(json!({"alertId": "a1"})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/investigate-now",
            Some(json!({"projectId": f.project_a, "incidentId": "i1"})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/evidence",
            Some(json!({"investigationId": "inv1"})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/verdict",
            Some(json!({"investigationId": "inv1", "verdict": "helpful"})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/create-fix-task",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::POST,
            "/api/ai-investigation/conversation",
            Some(json!({"conversationId": "c1"})),
        ),
        (
            Method::POST,
            "/api/ai-first-responder/page-now",
            Some(json!({"incidentId": "i1"})),
        ),
        (
            Method::POST,
            "/api/ai-insight/verdict",
            Some(json!({"insightId": "ins1"})),
        ),
        (
            Method::POST,
            "/api/ai-insight/resolve",
            Some(json!({"insightId": "ins1"})),
        ),
        (
            Method::POST,
            "/api/ai-insight/reopen",
            Some(json!({"insightId": "ins1"})),
        ),
        (
            Method::POST,
            "/api/ai-insight/triage-run",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::POST,
            "/api/ai-insight/highlights",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::POST,
            "/api/ai-insight/deploy-regression-revert",
            Some(json!({"insightId": "ins1"})),
        ),
        (
            Method::POST,
            "/api/llm-observability-connection/test",
            Some(json!({"provider": "openai"})),
        ),
        (
            Method::POST,
            "/api/llm-observability-connection/00000000-0000-4000-8000-000000000001/read-now",
            Some(json!({})),
        ),
        (
            Method::POST,
            "/api/auto-remediation/approve",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::POST,
            "/api/llm-provider/test",
            Some(json!({"llmType": "OpenAI", "baseUrl": "https://public-llm.example/v1"})),
        ),
        (
            Method::POST,
            "/api/external-mcp-server/test",
            Some(json!({"externalMcpServerId": Uuid::new_v4().to_string()})),
        ),
        (
            Method::POST,
            "/api/ai-agent/alive",
            Some(json!({"aiAgentId": f.agent_a_id})),
        ),
        (
            Method::POST,
            "/api/ai-agent-task/get-pending-task",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::POST,
            "/api/ai-agent-data/get-telemetry-tools",
            Some(json!({})),
        ),
    ];

    for (method, uri, body) in routes {
        let (st_anon, _) = send(&f.app, method.clone(), uri, &[], body.clone()).await?;
        assert_eq!(
            st_anon,
            StatusCode::UNAUTHORIZED,
            "anon must get 401 on {uri}"
        );

        let (st_forged, _) = send(&f.app, method, uri, &forged_headers, body).await?;
        assert_eq!(
            st_forged,
            StatusCode::UNAUTHORIZED,
            "forged headers must get 401 on {uri}"
        );
    }

    // Even if someone calls build_app_pipelines_router WITHOUT setting auth_resolver,
    // it MUST fail closed with 401 Unauthorized.
    let unconfigured = build_app_pipelines_router(Arc::new(AiState::new(default_provider())));
    let (st, _) = send(
        &unconfigured,
        Method::POST,
        "/api/ai-chat/send-message",
        &[],
        Some(json!({"projectId": f.project_a, "message": "hi"})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    Ok(())
}

#[tokio::test]
async fn cross_tenant_and_rbac_violations_are_refused() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let viewer_a = [("apikey", f.viewer_a_key.as_str())];
    let readonly_a = [("apikey", f.readonly_a_key.as_str())];
    let owner_b = [("apikey", f.owner_b_key.as_str())];

    // 1. The investigation card is read and its buttons pressed by a signed-in person, as in
    //    Node (`getLoggedInProps`): an API key is told so (`tests/investigation_card.rs` covers
    //    people of another project and private incidents, and tests/ask_ai.rs Ask AI's routes).
    for (uri, body) in [
        (
            "/api/ai-investigation/investigate-now",
            json!({"subjectType": "incident", "subjectId": "inc-a-1"}),
        ),
        (
            "/api/ai-investigation/conversation",
            json!({"subjectType": "incident", "subjectId": "inc-a-1"}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": "inc-a-1"}),
        ),
        (
            "/api/ai-investigation/evidence",
            json!({"subjectType": "incident", "subjectId": "inc-a-1", "investigationRunId": "r", "citationId": "C1"}),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({"subjectType": "incident", "subjectId": "inc-a-1", "investigationRunId": "r", "verdict": "Rejected"}),
        ),
    ] {
        for caller in [&owner_a, &owner_b] {
            let (st, resp) = send(&f.app, Method::POST, uri, caller, Some(body.clone())).await?;
            assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {resp}");
            assert_eq!(
                resp["message"],
                json!("A logged-in user session is required."),
                "{uri}"
            );
        }
    }

    // 2. Project B owner CANNOT call Project A routes directly or access Project A resources by ID!
    let cross_tenant_calls = [(
        "/api/auto-remediation/approve",
        json!({"projectId": f.project_a}),
    )];
    for (uri, body) in cross_tenant_calls {
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_b, Some(body)).await?;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Project B must get 422 on Project A resource {uri}: {resp}"
        );
    }

    // 3. Viewer in Project A CANNOT mutate/execute writes.
    for (uri, body) in [
        (
            "/api/auto-remediation/approve",
            json!({"projectId": f.project_a}),
        ),
        (
            "/api/external-mcp-server/test",
            json!({"projectId": f.project_a, "externalMcpServerId": f.mcp_server_a}),
        ),
    ] {
        let (st, _) = send(&f.app, Method::POST, uri, &viewer_a, Some(body.clone())).await?;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Viewer must get 422 on {uri}"
        );

        let (st_ro, _) = send(&f.app, Method::POST, uri, &readonly_a, Some(body)).await?;
        assert_eq!(
            st_ro,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Read-only API key must get 422 on {uri}"
        );
    }

    Ok(())
}

/// Whichever group of AI routes refuses, the status says what it is about: 422 to somebody who
/// is not of the project and to a connection that may only read, 406 to somebody who has yet to
/// sign in with their project's single sign-on. The Dashboard shows the reason where the person
/// is; on a 403 it leaves the page.
#[tokio::test]
async fn every_group_of_ai_routes_refuses_with_the_status_of_its_reason() -> TestResult {
    let f = build_fixture();
    let person = Uuid::new_v4().to_string();
    let owns = || UserTenantAccessPermission {
        permissions: vec![UserPermission::allow("ProjectOwner")],
        is_sso_sign_in_awaited: false,
    };
    // An owner of project A who connected an assistant to read.
    f.auth
        .set_user_tenant_permissions(&person, &f.project_a, owns(), Vec::new());
    f.auth.add_mcp_token(
        "only-reads",
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client".to_string(),
            client_name: "Assistant".to_string(),
            user_id: person.clone(),
            project_id: f.project_a.clone(),
            can_write: false,
        },
    );
    // They own another project too, which asks for single sign-on, and signed in with a password.
    let asks_for_sso = Uuid::new_v4().to_string();
    f.auth.add_project(ProjectAuthState {
        project_id: asks_for_sso.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: true,
    });
    f.auth
        .set_user_tenant_permissions(&person, &asks_for_sso, owns(), Vec::new());
    let session = f.auth.sign_user_jwt(&UserSessionClaims {
        user_id: person,
        session_id: Some("sess-person".to_string()),
        is_master_admin: false,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    let signed_in = format!("Bearer {session}");
    let outsider = format!("Bearer {}", f.zero_project_user_jwt);

    let inbox = Arc::new(UnifiedApprovalState::new(Arc::clone(&f.state)));
    let app = f.app.clone().merge(build_unified_approval_router(inbox));
    let record = Uuid::new_v4().to_string();
    let routes = [
        ("/api/ai-insight/reopen", json!({ "insightId": record })),
        (
            "/api/ai-investigation/conversation/send-message",
            json!({ "subjectType": "incident", "subjectId": record, "content": "Why?" }),
        ),
        (
            "/api/unified-approval/decide",
            json!({ "engine": "AutoRemediation", "sourceRecordId": record, "action": "Dismiss" }),
        ),
        (
            "/api/auto-remediation/approve",
            json!({ "suggestionId": record }),
        ),
        (
            "/api/ai-chat/send-message",
            json!({ "content": "Is checkout healthy?" }),
        ),
        (
            "/api/llm-provider/test",
            json!({ "llmProviderId": f.provider_a_id }),
        ),
        (
            "/api/external-mcp-server/test",
            json!({ "externalMcpServerId": f.mcp_server_a }),
        ),
        (
            "/api/llm-observability-connection/test",
            json!({ "provider": "openai" }),
        ),
    ];
    for (uri, body) in routes {
        for (who, project, status, told) in [
            (
                ("authorization", outsider.as_str()),
                &f.project_a,
                StatusCode::UNPROCESSABLE_ENTITY,
                None,
            ),
            (
                ("x-oneuptime-mcp-delegation", "only-reads"),
                &f.project_a,
                StatusCode::UNPROCESSABLE_ENTITY,
                Some(ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE),
            ),
            (
                ("authorization", signed_in.as_str()),
                &asks_for_sso,
                StatusCode::NOT_ACCEPTABLE,
                Some(ou_db_pg::SSO_REQUIRED_MESSAGE),
            ),
        ] {
            let caller = [who, ("tenantid", project.as_str())];
            let (st, resp) = send(&app, Method::POST, uri, &caller, Some(body.clone())).await?;
            assert_eq!(st, status, "{uri} to {}: {resp}", who.1);
            // The chat's routes give a reason in `error`, the others in `message`.
            let said = resp["message"].as_str().or_else(|| resp["error"].as_str());
            assert!(said.is_some_and(|said| !said.is_empty()), "{uri}: {resp}");
            if told.is_some() {
                assert_eq!(said, told, "{uri}");
            }
        }
    }
    Ok(())
}

/// OneUptime Cloud's gate for a project on a trial with no card on file.
#[derive(Debug)]
struct NoCardOnFile;

#[async_trait]
impl TrialFeatureGate for NoCardOnFile {
    fn holds_back(&self) -> bool {
        true
    }

    async fn may_use(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }
}

/// OneUptime calls the host a project chose for its own provider, which waits for a card on a
/// trial. OneUptime's own provider waits for none.
#[tokio::test]
async fn a_projects_own_provider_is_not_tested_on_a_trial_without_a_card() -> TestResult {
    let f = fixture_with_gate(Arc::new(NoCardOnFile));
    let uri = "/api/llm-provider/test";
    let named = |provider: &str| Some(json!({ "llmProviderId": provider }));

    let owner = [("apikey", f.owner_a_key.as_str())];
    let (st, resp) = send(&f.app, Method::POST, uri, &owner, named(&f.provider_a_id)).await?;
    let add_a_card = TrialHeldBackFeature::LlmProviders.held_back_message();
    assert_eq!(
        (st, resp["message"].as_str()),
        (StatusCode::PAYMENT_REQUIRED, Some(add_a_card.as_str()))
    );

    let global = save_provider(&f.providers, None, "https://public-llm.example/v1");
    let master = [("apikey", f.master_key.as_str())];
    let (st, resp) = send(&f.app, Method::POST, uri, &master, named(&global)).await?;
    assert_eq!(
        (st, &resp["success"]),
        (StatusCode::OK, &json!(true)),
        "{resp}"
    );
    Ok(())
}

/// Whoever may change a provider may test it: on OneUptime Cloud that takes a plan with LLM
/// providers, and its invoices paid.
#[tokio::test]
async fn a_provider_is_tested_on_the_plan_that_changes_it() -> TestResult {
    let f = build_fixture();
    let owner = [("apikey", f.owner_a_key.as_str())];
    let upgrade = plan_required_message(PlanType::Growth);
    for (current_plan, is_subscription_unpaid, refusal) in [
        (Some(PlanType::Growth), false, None),
        (
            Some(PlanType::Growth),
            true,
            Some(SUBSCRIPTION_UNPAID_MESSAGE),
        ),
        (Some(PlanType::Free), false, Some(upgrade.as_str())),
        // A server of one's own has no plans.
        (None, false, None),
    ] {
        f.auth.add_project(ProjectAuthState {
            project_id: f.project_a.clone(),
            is_blocked: false,
            current_plan,
            is_subscription_unpaid,
            requires_sso: false,
        });
        let (status, answer) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            &owner,
            Some(json!({ "llmProviderId": f.provider_a_id })),
        )
        .await?;
        let told = answer["message"]
            .as_str()
            .filter(|_| status != StatusCode::OK);
        let expected = match refusal {
            Some(_) => StatusCode::PAYMENT_REQUIRED,
            None => StatusCode::OK,
        };
        assert_eq!((status, told), (expected, refusal), "{answer}");
    }
    Ok(())
}

#[tokio::test]
async fn global_llm_provider_test_requires_master_admin_and_blocks_ssrf() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let master = [("apikey", f.master_key.as_str())];
    let test_body = |provider_id: &str| json!({ "llmProviderId": provider_id });

    // 1. A global provider (OneUptime's own, which may reach a private address) is tested by
    //    server administrators only.
    let global_private = save_provider(&f.providers, None, "http://10.0.0.5:8000/v1");
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &owner_a,
        Some(test_body(&global_private)),
    )
    .await?;
    assert_eq!(
        (st, resp["message"].as_str()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Some("Only server administrators can test a global LLM provider, from the Admin Dashboard.")
        ),
        "a project owner may not test a global provider: {resp}"
    );

    // 2. A project's provider may not reach loopback, RFC1918, metadata, or DNS-rebind targets.
    for blocked in [
        "http://127.0.0.1:8000/v1",
        "http://[::1]:8000/v1",
        "http://localhost:8000/v1",
        "http://10.0.0.5:8000/v1",
        "http://172.16.0.1:8000/v1",
        "http://192.168.1.10:8000/v1",
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/v1",
        "http://rebind-loopback.example/v1",
        "http://rebind-private.example/v1",
        "http://rebind-imds.example/v1",
        "file:///etc/passwd",
    ] {
        let provider = save_provider(&f.providers, Some(&f.project_a), blocked);
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            &owner_a,
            Some(test_body(&provider)),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "a project's provider must not reach {blocked}: {resp}"
        );
        assert_ne!(resp["success"], json!(true), "{blocked}: {resp}");
    }

    // 3. Even OneUptime's own provider may not reach loopback or the metadata service.
    for forbidden in [
        "http://127.0.0.1:8000/v1",
        "http://169.254.169.254/latest/meta-data/",
        "http://rebind-imds.example/v1",
    ] {
        let provider = save_provider(&f.providers, None, forbidden);
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            &master,
            Some(test_body(&provider)),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "a global provider must still not reach {forbidden}: {resp}"
        );
    }

    // 4. A server administrator may test an in-cluster RFC1918 global provider.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &master,
        Some(test_body(&global_private)),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "master admin global RFC1918 should pass: {resp}"
    );
    assert_eq!(resp["success"], json!(true));

    // 5. Another project's provider is not there for this project.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &owner_a,
        Some(test_body(&f.provider_b_id)),
    )
    .await?;
    assert_eq!(
        (st, resp["message"].as_str()),
        (
            StatusCode::BAD_REQUEST,
            Some("LLM Provider not found, or you do not have access to it.")
        ),
        "{resp}"
    );
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &owner_a,
        Some(test_body(&f.provider_a_id)),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["success"], json!(true));

    // 5. Test connection of a saved MCP server never reaches loopback, RFC1918, metadata or
    // DNS-rebind targets: the check says why, as Node's does (HTTP 200, not connected), and
    // nothing is sent. This deployment blocks private addresses, as OneUptime Cloud does.
    for blocked in [
        "http://127.0.0.1:8080/mcp",
        "http://[::1]:8080/mcp",
        "http://localhost:8080/mcp",
        "http://10.0.0.5/mcp",
        "http://172.16.0.1/mcp",
        "http://192.168.1.1/mcp",
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/",
        "http://rebind-loopback.example/mcp",
        "http://rebind-private.example/mcp",
        "http://rebind-imds.example/mcp",
        "file:///etc/passwd",
    ] {
        let server = f.mcp_servers.save(&f.project_a, blocked);
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/external-mcp-server/test",
            &owner_a,
            Some(json!({"externalMcpServerId": server})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{blocked}: {resp}");
        assert_eq!(
            (&resp["isConnected"], &resp["tools"]),
            (&json!(false), &json!([])),
            "{blocked}: {resp}"
        );
        assert!(
            matches!(
                resp["failureKind"].as_str(),
                Some("AddressNotAllowed" | "Unreachable" | "NotAnMcpServer")
            ),
            "{blocked}: {resp}"
        );
        // What the test found is recorded, and only that it failed.
        let recorded = f.mcp_servers.recorded(&server);
        assert_eq!(
            recorded
                .as_ref()
                .map(|data| (data.contains_key("lastError"), data.contains_key("tools"))),
            Some((true, false)),
            "{blocked}"
        );
    }

    Ok(())
}

#[tokio::test]
async fn ai_agent_routes_enforce_constant_time_key_auth_and_project_scope() -> TestResult {
    let f = build_fixture();

    // Seed a task in Project B.
    let task_b = f
        .store
        .create_code_fix_task(CodeFixTaskRecord {
            id: Uuid::new_v4().to_string(),
            project_id: f.project_b.clone(),
            task_type: "FixException".to_string(),
            status: "Queued".to_string(),
            source_id: Some("ex-b-1".to_string()),
            pull_request_url: None,
        })
        .await?;

    // 1. Wrong key -> 400, as agents and Runners know it.
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent/alive",
        &[],
        Some(json!({"aiAgentId": f.agent_a_id, "aiAgentKey": "wrong-key"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 2. Valid plaintext key (in body) -> 200 OK.
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent/alive",
        &[],
        Some(json!({"aiAgentId": f.agent_a_id, "aiAgentKey": f.agent_a_key})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. Valid SHA-256 hashed key (via headers) -> 200 OK on a claimed running CodeFix task,
    //    and 400 "Task not found" when asking about Project B's task (cannot probe other projects).
    let mut run_a = ou_ai::AiRunRecord::new(
        Uuid::new_v4().to_string(),
        f.project_a.clone(),
        "CodeFix",
        "Running",
    );
    run_a.ai_agent_id = Some(f.agent_hashed_id.clone());
    run_a.code_fix_task_type = Some("FixException".to_string());
    let run_a_id = f.store.create_run(run_a).await?.id;

    let (st, list_body) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-data/get-telemetry-tools",
        &[
            ("x-ai-agent-id", f.agent_hashed_id.as_str()),
            ("x-ai-agent-key", f.agent_hashed_key.as_str()),
        ],
        Some(json!({ "taskId": run_a_id })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{list_body}");
    assert!(list_body["limits"].is_object(), "{list_body}");
    assert!(list_body["budget"].is_object(), "{list_body}");

    let (st, cross_project) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-data/get-telemetry-tools",
        &[
            ("x-ai-agent-id", f.agent_hashed_id.as_str()),
            ("x-ai-agent-key", f.agent_hashed_key.as_str()),
        ],
        Some(json!({ "taskId": task_b.id })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{cross_project}");
    assert_eq!(cross_project["message"], json!("Task not found"));

    // 4. Project A agent CANNOT access or mutate Project B's task -> 403 Forbidden!
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-task/get-pending-task",
        &[],
        Some(json!({
            "aiAgentId": f.agent_a_id,
            "aiAgentKey": f.agent_a_key,
            "projectId": f.project_b
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, refused) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-task/update-task-status",
        &[],
        Some(json!({
            "aiAgentId": f.agent_a_id,
            "aiAgentKey": f.agent_a_key,
            "taskId": task_b.id,
            "status": "Completed"
        })),
    )
    .await?;
    // Said as for a run that is not there, so a key that probes cannot tell them apart.
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(refused["message"], json!("Task not found"));

    // 5. Project A agent calling get-pending-task without projectId is pinned to Project A
    //    and MUST NOT receive Project B's task!
    let (st, body) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-task/get-pending-task",
        &[],
        Some(json!({
            "aiAgentId": f.agent_a_id,
            "aiAgentKey": f.agent_a_key
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        body["task"],
        Value::Null,
        "Project A agent must not claim Project B task"
    );

    Ok(())
}

#[tokio::test]
async fn viewer_readonly_and_zero_project_users_omitting_project_id_are_rejected() -> TestResult {
    let f = build_fixture();
    let viewer_a_api = [("apikey", f.viewer_a_key.as_str())];
    let readonly_a_api = [("apikey", f.readonly_a_key.as_str())];
    let viewer_bearer = format!("Bearer {}", f.viewer_user_jwt);
    let viewer_jwt = [("authorization", viewer_bearer.as_str())];
    let zero_bearer = format!("Bearer {}", f.zero_project_user_jwt);
    let zero_jwt = [("authorization", zero_bearer.as_str())];

    let payloads_without_project_id = [
        (
            "/api/llm-provider/test",
            json!({ "llmProviderId": f.provider_a_id }),
        ),
        (
            "/api/external-mcp-server/test",
            json!({"externalMcpServerId": f.mcp_server_a}),
        ),
        (
            "/api/ai-first-responder/page-now",
            json!({"incidentId": "inc-1"}),
        ),
        (
            "/api/ai-insight/verdict",
            json!({"insightId": "nonexistent-insight-unpriv", "verdict": "Confirmed"}),
        ),
        (
            "/api/ai-insight/resolve",
            json!({"insightId": "nonexistent-insight-resolve"}),
        ),
        (
            "/api/ai-insight/reopen",
            json!({"insightId": "nonexistent-insight-reopen"}),
        ),
        (
            "/api/ai-insight/deploy-regression-revert",
            json!({"insightId": "nonexistent-insight-revert"}),
        ),
    ];

    for (uri, body) in &payloads_without_project_id {
        // Signed-in Viewer JWT & zero-project JWT omitting projectId -> 400 Bad Request!
        for (label, headers) in [("viewer_jwt", &viewer_jwt), ("zero_jwt", &zero_jwt)] {
            let (st, resp) = send(&f.app, Method::POST, uri, headers, Some(body.clone())).await?;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "{label} omitting projectId on {uri} must get 400: {resp}"
            );
        }

        // Viewer project API key & read-only project API key omitting projectId -> 422!
        for (label, headers) in [
            ("viewer_a_api", &viewer_a_api),
            ("readonly_a_api", &readonly_a_api),
        ] {
            let (st, resp) = send(&f.app, Method::POST, uri, headers, Some(body.clone())).await?;
            assert_eq!(
                st,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label} omitting projectId on {uri} must get 422: {resp}"
            );
        }
    }

    // Even when passing projectId explicitly, Viewer JWT and zero-project JWT get 422!
    for (uri, body) in [
        (
            "/api/llm-provider/test",
            json!({ "projectId": f.project_a, "llmProviderId": f.provider_a_id }),
        ),
        (
            "/api/external-mcp-server/test",
            json!({"projectId": f.project_a, "externalMcpServerId": f.mcp_server_a}),
        ),
        (
            "/api/ai-first-responder/page-now",
            json!({"projectId": f.project_a, "incidentId": "inc-1"}),
        ),
        (
            "/api/ai-insight/verdict",
            json!({"projectId": f.project_a, "insightId": "nonexistent-insight-unpriv", "verdict": "Confirmed"}),
        ),
        (
            "/api/ai-insight/resolve",
            json!({"projectId": f.project_a, "insightId": "nonexistent-insight-resolve"}),
        ),
        (
            "/api/ai-insight/reopen",
            json!({"projectId": f.project_a, "insightId": "nonexistent-insight-reopen"}),
        ),
        (
            "/api/ai-insight/deploy-regression-revert",
            json!({"projectId": f.project_a, "insightId": "nonexistent-insight-revert"}),
        ),
    ] {
        for (label, headers) in [("viewer_jwt", &viewer_jwt), ("zero_jwt", &zero_jwt)] {
            let (st, resp) = send(&f.app, Method::POST, uri, headers, Some(body.clone())).await?;
            assert_eq!(
                st,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label} with projectId on {uri} must get 422: {resp}"
            );
        }
    }

    // Viewer & zero-project JWTs also cannot test a global provider -> 422.
    let global_provider = save_provider(&f.providers, None, "http://10.0.0.5:8000/v1");
    for headers in [&viewer_jwt, &zero_jwt] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            headers,
            Some(json!({ "projectId": f.project_a, "llmProviderId": global_provider })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::UNPROCESSABLE_ENTITY,
            "a member who may not change providers may not test a global one: {resp}"
        );
    }

    // Confirm unprivileged attempts on missing resource IDs NEVER mutated in-memory state.
    assert!(f
        .store
        .get_insight("nonexistent-insight-unpriv")
        .await?
        .is_none());
    assert!(f
        .store
        .get_insight("nonexistent-insight-resolve")
        .await?
        .is_none());
    assert!(f
        .store
        .get_insight("nonexistent-insight-reopen")
        .await?
        .is_none());
    assert!(f
        .store
        .get_insight("nonexistent-insight-revert")
        .await?
        .is_none());

    // Authorized Project A owner gets 404 (not state creation) on missing IDs, and 200 on page-now.
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let (st_page, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-first-responder/page-now",
        &owner_a,
        Some(json!({"projectId": f.project_a, "incidentId": "inc-1"})),
    )
    .await?;
    assert_eq!(st_page, StatusCode::OK);

    // Every route refuses a missing insight as one of another project (400), with the code the
    // Dashboard words the refusal by.
    for (uri, body) in [
        (
            "/api/ai-insight/verdict",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner", "verdict": "Confirmed"}),
        ),
        (
            "/api/ai-insight/resolve",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner"}),
        ),
        (
            "/api/ai-insight/reopen",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner"}),
        ),
        (
            "/api/ai-insight/deploy-regression-revert",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner"}),
        ),
        (
            "/api/ai-insight/triage-run",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner"}),
        ),
        (
            "/api/ai-insight/triage-try-again",
            json!({"projectId": f.project_a, "insightId": "missing-ins-owner"}),
        ),
    ] {
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_a, Some(body)).await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "owner on missing insight at {uri} must get 400: {resp}"
        );
        let refusal = ou_ai::insights_api::INSIGHT_NOT_FOUND_OR_NO_ACCESS;
        assert_eq!(resp["message"], json!(refusal.message), "{uri}");
        assert_eq!(resp["refusalCode"], json!(refusal.code), "{uri}");
    }
    assert!(!f.store.is_run_cancelled("missing-run-owner").await?);
    assert!(f.store.get_insight("missing-ins-owner").await?.is_none());

    Ok(())
}

#[tokio::test]
async fn investigation_start_cannot_settle_other_projects_remediation_decision() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let owner_b = [("apikey", f.owner_b_key.as_str())];

    // 1. Seed a pending AutoRemediationDecision owned by Project B.
    let decision_b_id = Uuid::new_v4().to_string();
    let now = Utc::now();
    f.store
        .create_remediation_decision(AutoRemediationDecisionRecord {
            id: decision_b_id.clone(),
            project_id: f.project_b.clone(),
            incident_id: Some("inc-b-secret".to_string()),
            alert_id: None,
            stage: "WaitingForInvestigation".to_string(),
            entries: Some(json!([{"origin": "project-b"}])),
            created_at: now,
            updated_at: now,
        })
        .await?;

    // 2. Investigate now takes no decision: a run settles its own subject's hand-off when the
    // queue has run it (Node's `RemediationHandoff.runForSettledInvestigation`), so a body's
    // decisionId settles nothing, whoever sends it.
    for (caller, project) in [(&owner_a, &f.project_a), (&owner_b, &f.project_b)] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/ai-investigation/investigate-now",
            caller,
            Some(json!({
                "projectId": project,
                "subjectType": "incident",
                "subjectId": Uuid::new_v4().to_string(),
                "decisionId": decision_b_id
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{resp}");
    }

    // Project B's decision MUST remain untouched in WaitingForInvestigation!
    let dec_after_attack = f
        .store
        .get_remediation_decision(&decision_b_id)
        .await?
        .ok_or("missing decision B")?;
    assert_eq!(
        dec_after_attack.stage, "WaitingForInvestigation",
        "Project A must NOT settle Project B's AutoRemediationDecision"
    );
    assert_eq!(
        dec_after_attack.entries,
        Some(json!([{"origin": "project-b"}]))
    );

    // Direct store call scoped to Project A must also refuse to settle Project B's decision.
    assert!(
        !f.store
            .try_settle_remediation_decision(&decision_b_id, &f.project_a, None)
            .await?
    );

    // 3. Project B CAN legitimately settle its own decision.
    assert!(
        f.store
            .try_settle_remediation_decision(&decision_b_id, &f.project_b, None)
            .await?
    );
    let dec_after_legit = f
        .store
        .get_remediation_decision(&decision_b_id)
        .await?
        .ok_or("missing decision B")?;
    assert_eq!(dec_after_legit.stage, "Evaluated");

    Ok(())
}

#[tokio::test]
async fn an_approval_is_recorded_only_on_its_own_projects_message() -> TestResult {
    let f = build_fixture();

    // 1. Seed a conversation, run, and pending-approval message in Project B.
    let conv_b = Uuid::new_v4().to_string();
    let run_b = Uuid::new_v4().to_string();
    f.store
        .upsert_conversation(UpsertConversationInput {
            conversation_id: conv_b.clone(),
            project_id: f.project_b.clone(),
            title: Some("Project B incident chat".to_string()),
            ..UpsertConversationInput::default()
        })
        .await?;
    f.store
        .create_run(AiRunRecord::new(
            run_b.clone(),
            f.project_b.clone(),
            "Chat",
            "WaitingForApproval",
        ))
        .await?;
    let initial_tool_actions = json!([
        {"id": "ap-b-1", "toolName": "restart_prod_db", "status": "pending"}
    ]);
    let msg_b = f
        .store
        .create_conversation_message(CreateConversationMessageInput {
            id: None,
            project_id: f.project_b.clone(),
            conversation_id: conv_b,
            user_id: None,
            role: "Assistant".to_string(),
            content_in_markdown: Some("Approve restarting prod DB?".to_string()),
            status: "WaitingForApproval".to_string(),
            ai_run_id: Some(run_b.clone()),
            tool_actions: Some(initial_tool_actions.clone()),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    // A run of Project A, to pair with Project B's message.
    let run_a = Uuid::new_v4().to_string();
    f.store
        .create_run(AiRunRecord::new(
            run_a.clone(),
            f.project_a.clone(),
            "Chat",
            "WaitingForApproval",
        ))
        .await?;

    // 2. Project A cannot decide on Project B's message, with or without a run of its own
    //    (the routes over it are covered by tests/ask_ai.rs).
    assert!(matches!(
        f.store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "ap-b-1".to_string(),
                decision: "approve".to_string(),
                project_id: Some(f.project_a.clone()),
                ai_run_id: None,
                message_id: Some(msg_b.id.clone()),
                tool_name: Some("restart_prod_db".to_string()),
                user_id: None,
            })
            .await,
        Err(DbError::Forbidden(_))
    ));
    assert!(matches!(
        f.store
            .record_approval_decision(ApprovalDecisionInput {
                approval_id: "ap-b-1".to_string(),
                decision: "approve".to_string(),
                project_id: Some(f.project_a.clone()),
                ai_run_id: Some(run_a.clone()),
                message_id: Some(msg_b.id.clone()),
                tool_name: Some("restart_prod_db".to_string()),
                user_id: None,
            })
            .await,
        Err(DbError::Forbidden(_))
    ));

    // 3. Project B's message and run are untouched.
    let intact_msg_b = f
        .store
        .get_conversation_message(&msg_b.id)
        .await?
        .ok_or("missing msg_b")?;
    assert_eq!(intact_msg_b.tool_actions, Some(initial_tool_actions));
    assert!(
        f.store.list_run_events(&run_b).await?.is_empty(),
        "Project B run events must remain untouched after cross-tenant attack"
    );

    // 4. Project B decides on its own message, even without naming the run.
    let approved = f
        .store
        .record_approval_decision(ApprovalDecisionInput {
            approval_id: "ap-b-1".to_string(),
            decision: "approve".to_string(),
            project_id: Some(f.project_b.clone()),
            ai_run_id: None,
            message_id: Some(msg_b.id.clone()),
            tool_name: Some("restart_prod_db".to_string()),
            user_id: None,
        })
        .await?;
    assert_eq!(approved.event_type, "ActionExecuted");
    let updated_msg_b = f
        .store
        .get_conversation_message(&msg_b.id)
        .await?
        .ok_or("missing msg_b")?;
    assert_eq!(
        updated_msg_b
            .tool_actions
            .as_ref()
            .and_then(|v| v[0]["status"].as_str()),
        Some("approved")
    );
    assert_eq!(f.store.list_run_events(&run_b).await?.len(), 1);

    Ok(())
}

#[tokio::test]
async fn security_case_triage_and_response_enforce_tenant_isolation() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];

    // Seed an existing SecurityCase owned by Project B.
    let case_b_id = Uuid::new_v4().to_string();
    f.store
        .record_security_case_triage(&case_b_id, &f.project_b, "Project B original triage", None)
        .await?;

    // Security-case AI routes are owned by `ou-domain-platform`, never by `ou-ai`'s pipeline router.
    for uri in [
        format!("/api/security-case/{case_b_id}/ai-triage"),
        format!("/api/security-case/{case_b_id}/ai-triage/start"),
        format!("/api/security-case/{case_b_id}/ai-response"),
        format!("/api/security-case/{case_b_id}/ai-response/start"),
    ] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            &uri,
            &owner_a,
            Some(json!({"projectId": f.project_a})),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "ou-ai pipeline router must not serve legacy stub {uri}: {resp}"
        );
    }

    // Store defense-in-depth: cross-project record_security_case_triage returns None without mutating.
    assert!(f
        .store
        .record_security_case_triage(&case_b_id, &f.project_a, "Tampered by A", None)
        .await?
        .is_none());
    let intact = f
        .store
        .get_security_case_ai(&case_b_id)
        .await?
        .ok_or("missing case_b")?;
    assert_eq!(intact.triage_summary, "Project B original triage");

    Ok(())
}

/// Whoever may change an AI connection tests it and reads it now (#18827): the Admin of LLM
/// Observability as a Project Owner or Admin does, but no lower level and no other product's.
#[tokio::test]
async fn an_llm_observability_admin_tests_and_reads_ai_connections() -> TestResult {
    let f = build_fixture();
    let connection =
        "/api/llm-observability-connection/00000000-0000-4000-8000-000000000001/read-now";
    for (role, may) in [
        ("ProjectAdmin", true),
        ("LlmObservabilityAdmin", true),
        ("LlmObservabilityViewer", false),
        ("ProjectMember", false),
        ("TelemetryAdmin", false),
        ("NetworkAdmin", false),
    ] {
        let user_id = Uuid::new_v4().to_string();
        f.people.set_user_tenant_permissions(
            user_id.clone(),
            f.project_a.clone(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow(role)],
            },
            vec![],
        );
        let bearer = format!(
            "Bearer {}",
            f.people.sign_user_jwt(&UserSessionClaims {
                user_id,
                session_id: None,
                is_master_admin: false,
                exp: Some(Utc::now().timestamp() + 3600),
            })?
        );
        let person = [
            ("authorization", bearer.as_str()),
            ("projectid", f.project_a.as_str()),
        ];
        // The key is of the wrong kind: the answer says so, and nobody is asked.
        let body =
            json!({"provider": "openai", "config": {}, "secrets": {"adminKey": "sk-proj-abc"}});
        for uri in ["/api/llm-observability-connection/test", connection] {
            let (_, resp) = send(&f.app, Method::POST, uri, &person, Some(body.clone())).await?;
            let is_refused = resp["message"] == "Project Owners, Project Admins and LLM Observability Admins can test and read AI connections.";
            assert_eq!(is_refused, !may, "{uri} as {role}: {resp}");
        }
    }
    Ok(())
}

/// The AI connection test and read-now routes check the caller, a signed-in member who may
/// change AI connections, before anything is tested, read or queued; settings the form can fix
/// are the test's answer, and a store that holds no connection says so.
#[tokio::test]
async fn ai_connection_test_and_read_now_refuse_after_checking_the_caller() -> TestResult {
    let f = build_fixture();
    let owner_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let viewer_bearer = format!("Bearer {}", f.viewer_user_jwt);
    let owner_jwt = [
        ("authorization", owner_bearer.as_str()),
        ("projectid", f.project_a.as_str()),
    ];
    let viewer_jwt = [
        ("authorization", viewer_bearer.as_str()),
        ("projectid", f.project_a.as_str()),
    ];
    let owner_api_key = [("apikey", f.owner_a_key.as_str())];
    let connection =
        "/api/llm-observability-connection/00000000-0000-4000-8000-000000000001/read-now";

    // A Viewer may not test or read AI connections.
    for uri in ["/api/llm-observability-connection/test", connection] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            uri,
            &viewer_jwt,
            Some(json!({"provider": "openai"})),
        )
        .await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {resp}");
        assert_eq!(
            resp["message"],
            json!(ou_ai::insights_api::LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE)
        );

        // An API key is not a signed-in member.
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_api_key, Some(json!({}))).await?;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{uri}: {resp}");
    }

    // Settings the form can still fix are the test's answer, not a failed request: a provider
    // OneUptime does not connect to, and a key of the wrong kind. Nobody is asked.
    for (body, message) in [
        (
            json!({"provider": "cursor", "config": {}, "secrets": {"apiKey": "crsr_ test"}}),
            "The Admin API key has a space or a line break in it. Paste the key alone.",
        ),
        (
            json!({"provider": "OpenAI ", "config": {}, "secrets": {"adminKey": "sk-admin-x"}}),
            ou_ai::insights_api::LLM_CONNECTION_PROVIDER_REFUSED_MESSAGE,
        ),
        (
            json!({"provider": "openai", "config": {}, "secrets": {"adminKey": "sk-proj-abc"}}),
            "This is a project API key. Reading usage and costs needs an OpenAI admin key, which starts with sk-admin-.",
        ),
        (
            json!({"provider": "anthropic", "config": {}, "secrets": {"apiKey": "sk-ant-admin01-x"}}),
            "Credentials contains an unknown setting \"apiKey\" for Anthropic.",
        ),
        (
            json!({"connectionId": "not-a-uuid"}),
            ou_ai::insights_api::LLM_CONNECTION_INVALID_ID_MESSAGE,
        ),
    ] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-observability-connection/test",
            &owner_jwt,
            Some(body.clone()),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}: {resp}");
        assert_eq!(resp["status"], json!("fail"), "{body}: {resp}");
        assert_eq!(resp["failureKind"], json!("settings"), "{body}: {resp}");
        assert_eq!(resp["message"], json!(message), "{body}: {resp}");
        assert!(resp.get("counts").is_none(), "{resp}");
    }

    // A store without PostgreSQL holds no connection to read, and says so: no read is claimed.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        connection,
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{resp}");
    assert_eq!(
        resp["message"],
        json!("This server cannot read AI connections.")
    );
    assert!(resp.get("queued").is_none(), "no read is claimed: {resp}");

    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-observability-connection/not-a-uuid/read-now",
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(resp["message"], json!("A valid connection ID is required."));

    Ok(())
}

/// The highlights are read for the caller's project only, by a signed-in user.
#[tokio::test]
async fn insight_highlights_read_only_the_callers_project() -> TestResult {
    let f = build_fixture();
    let owner_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let owner_jwt = [
        ("authorization", owner_bearer.as_str()),
        ("projectid", f.project_a.as_str()),
    ];
    let now = Utc::now();
    for (id, project, severity) in [
        ("ins-a-high", f.project_a.clone(), "High"),
        ("ins-a-low", f.project_a.clone(), "Low"),
        ("ins-b-high", f.project_b.clone(), "High"),
    ] {
        f.store
            .create_insight(AiInsightRecord {
                id: id.to_string(),
                project_id: project,
                insight_type: "ExceptionSpike".to_string(),
                status: "ActionRequired".to_string(),
                severity: severity.to_string(),
                fingerprint: format!("exception-spike:{id}"),
                title: format!("Exception spike {id}"),
                detail_markdown: "Spike.".to_string(),
                service_name: None,
                evidence: None,
                first_seen_at: now,
                last_seen_at: now,
                occurrence_count: 1,
                triage_ai_run_id: None,
                fix_ai_run_id: None,
                triage_summary_markdown: None,
                triage_completed_at: None,
                human_verdict: None,
                human_verdict_at: None,
                human_verdict_by_user_id: None,
                classification: None,
            })
            .await?;
    }
    let (st, highlights) = send(
        &f.app,
        Method::POST,
        "/api/ai-insight/highlights",
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{highlights}");
    assert_eq!(highlights["openCount"], json!(2));
    assert_eq!(highlights["topFinding"]["id"], json!("ins-a-high"));
    assert_eq!(highlights["newCount"], json!(2));
    assert_eq!(highlights["newest"]["id"], json!("ins-a-low"));

    // Another project's caller cannot ask for project A's highlights.
    let owner_b = [("apikey", f.owner_b_key.as_str())];
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/ai-insight/highlights",
        &owner_b,
        Some(json!({"projectId": f.project_a})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{resp}");

    Ok(())
}

/// The AI connection routes sit beside the generic `/llm-observability-connection` CRUD routes
/// in the one router ou-app merges them into: merging does not clash, and each request reaches
/// its own handler.
#[tokio::test]
async fn ai_connection_routes_merge_with_the_generic_crud_routes() -> TestResult {
    let f = build_fixture();
    let crud = ou_base_api::BaseApiRouter::build(ou_base_api::BaseApiConfig {
        executor: Arc::new(ou_db_pg::InMemoryPgExecutor::new()),
        auth_resolver: Arc::new(InMemoryAuthResolver::new("crud-jwt-secret")),
        service_config: ou_db_pg::PgServiceConfig::default(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let merged = crud.merge(f.app.clone());
    let owner_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let owner_jwt = [
        ("authorization", owner_bearer.as_str()),
        ("projectid", f.project_a.as_str()),
    ];

    // The test's own answer, not the CRUD router's: an Anthropic connection needs its admin key.
    let (st, resp) = send(
        &merged,
        Method::POST,
        "/api/llm-observability-connection/test",
        &owner_jwt,
        Some(json!({"provider": "anthropic"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["status"], json!("fail"), "{resp}");
    assert_eq!(
        resp["message"],
        json!("Admin key is required for Anthropic.")
    );

    let (st, resp) = send(
        &merged,
        Method::POST,
        "/api/llm-observability-connection/00000000-0000-4000-8000-000000000001/read-now",
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    // The read-now handler's own answer, not the CRUD router's.
    assert_eq!(st, StatusCode::INTERNAL_SERVER_ERROR, "{resp}");
    assert_eq!(
        resp["message"],
        json!("This server cannot read AI connections.")
    );

    let (st, resp) = send(
        &merged,
        Method::POST,
        "/api/ai-insight/highlights",
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{resp}");
    assert_eq!(resp["openCount"], json!(0));

    // The generic list route is still the CRUD router's.
    let (st, _) = send(
        &merged,
        Method::POST,
        "/api/llm-observability-connection/get-list",
        &[],
        Some(json!({})),
    )
    .await?;
    assert_ne!(st, StatusCode::NOT_FOUND);
    assert_ne!(st, StatusCode::METHOD_NOT_ALLOWED);

    Ok(())
}
