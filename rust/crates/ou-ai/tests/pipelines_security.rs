//! Security regression tests for CRITICAL #1 (`ou-ai` HTTP pipeline routes):
//! - Fail-closed authentication (`401 Unauthorized`) across all user-facing and
//!   `/api/ai-agent*` routes, including spoofed-header rejection.
//! - Tenant isolation & RBAC (`403 Forbidden`) for cross-tenant requests and
//!   read-only/viewer callers.
//! - Server-administrator-only tests of a global provider on
//!   `POST /api/llm-provider/test`, which names a saved provider (`llmProviderId`).
//! - Real DNS + SSRF protection blocking loopback, RFC 1918, link-local,
//!   metadata, and DNS-rebinding targets on `/api/external-mcp-server/{test,discover}`
//!   and on the provider `/api/llm-provider/test` asks.
//! - Constant-time AI agent key verification (plaintext and SHA-256 hash) and
//!   project scoping on `/api/ai-agent/*`, `/api/ai-agent-task/*`, `/api/ai-agent-data/*`.
//! - Real billing charger (`LiveAiBillingCharger`) failing closed when billing
//!   is enabled without a payment provider.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{DbError, UserPermission, UserTenantAccessPermission};
use ou_telemetry::exception::sha256_hex;
use serde_json::{json, Value};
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

struct SecurityFixture {
    app: axum::Router,
    full_app: axum::Router,
    store: Arc<InMemoryAiPipelinesStore>,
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
    let project_a = Uuid::new_v4().to_string();
    let project_b = Uuid::new_v4().to_string();

    let resolver = Arc::new(InMemoryAuthResolver::new("ai-security-jwt-secret"));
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

    let cache = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let billing = Arc::new(AIBillingService::new(cache, Arc::new(AlwaysSucceedCharger)));
    let state = Arc::new(
        AiState::with_pipeline_store(
            default_provider(),
            billing,
            Arc::new(EchoLlm),
            Arc::clone(&store) as Arc<dyn AiPipelineStore>,
        )
        .with_auth_resolver(resolver as Arc<dyn AuthResolver>)
        .with_dns_lookup(dns)
        .with_llm_provider_store(Arc::clone(&providers) as Arc<dyn ou_ai::store::LlmProviderStore>),
    );
    state.register_project(project_a.clone(), 10_000);
    state.register_project(project_b.clone(), 10_000);

    let app = build_app_pipelines_router(Arc::clone(&state));
    let full_app = pipelines::build_pipelines_router(state);
    SecurityFixture {
        app,
        full_app,
        store,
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
            "/api/telemetry-exception/ai-explanation/ex1",
            Some(json!({"projectId": f.project_a})),
        ),
        (
            Method::GET,
            "/api/telemetry-exception/get-ai-agent-task/ex1",
            None,
        ),
        (
            Method::GET,
            "/api/telemetry-exception/ai-fix-readiness/ex1",
            None,
        ),
        (
            Method::POST,
            "/api/auto-remediation/approve",
            Some(json!({"projectId": f.project_a})),
        ),
        (Method::POST, "/api/ai-readiness/code-fix", Some(json!({}))),
        (
            Method::POST,
            "/api/llm-provider/test",
            Some(json!({"llmType": "OpenAI", "baseUrl": "https://public-llm.example/v1"})),
        ),
        (
            Method::POST,
            "/api/external-mcp-server/test",
            Some(json!({"url": "https://public-mcp.example/mcp"})),
        ),
        (
            Method::POST,
            "/api/external-mcp-server/discover",
            Some(json!({"url": "https://public-mcp.example/mcp"})),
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
async fn cross_tenant_and_rbac_violations_return_403() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let viewer_a = [("apikey", f.viewer_a_key.as_str())];
    let readonly_a = [("apikey", f.readonly_a_key.as_str())];
    let owner_b = [("apikey", f.owner_b_key.as_str())];

    // 1. Project A owner creates a chat conversation, run, and investigation in Project A.
    let (st, chat) = send(
        &f.app,
        Method::POST,
        "/api/ai-chat/send-message",
        &owner_a,
        Some(json!({"projectId": f.project_a, "message": "Check latency"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{chat}");
    let conv_id = chat["conversationId"].as_str().ok_or("conv_id")?;
    let run_id = chat["runId"].as_str().ok_or("run_id")?;
    let msg_id = chat["messageId"].as_str().ok_or("msg_id")?;

    // The investigation card is read and its buttons pressed by a signed-in person, as in
    // Node (`getLoggedInProps`): an API key is told so (`tests/investigation_card.rs` covers
    // people of another project and private incidents).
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
    let cross_tenant_calls = [
        (
            "/api/ai-chat/send-message",
            json!({"projectId": f.project_a, "message": "hijack"}),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({"conversationId": conv_id, "title": "pwned"}),
        ),
        ("/api/ai-chat/cancel-run", json!({"runId": run_id})),
        (
            "/api/ai-chat/message-feedback",
            json!({"messageId": msg_id, "rating": "down"}),
        ),
        (
            "/api/auto-remediation/approve",
            json!({"projectId": f.project_a}),
        ),
        (
            "/api/telemetry-exception/ai-explanation/ex1",
            json!({"projectId": f.project_a}),
        ),
        (
            "/api/external-mcp-server/discover",
            json!({"projectId": f.project_a, "url": "https://public-mcp.example/mcp"}),
        ),
    ];
    for (uri, body) in cross_tenant_calls {
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_b, Some(body)).await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "Project B must get 403 on Project A resource {uri}: {resp}"
        );
    }

    // 3. Viewer in Project A CANNOT mutate/execute writes.
    for (uri, body) in [
        (
            "/api/ai-chat/send-message",
            json!({"projectId": f.project_a, "message": "viewer write"}),
        ),
        (
            "/api/auto-remediation/approve",
            json!({"projectId": f.project_a}),
        ),
        (
            "/api/external-mcp-server/test",
            json!({"projectId": f.project_a, "url": "https://public-mcp.example/mcp"}),
        ),
    ] {
        let (st, _) = send(&f.app, Method::POST, uri, &viewer_a, Some(body.clone())).await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "Viewer must get 403 on {uri}");

        let (st_ro, _) = send(&f.app, Method::POST, uri, &readonly_a, Some(body)).await?;
        assert_eq!(
            st_ro,
            StatusCode::FORBIDDEN,
            "Read-only API key must get 403 on {uri}"
        );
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
            StatusCode::FORBIDDEN,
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

    // 5. External MCP server test & discover MUST block loopback, RFC1918, metadata, and DNS-rebind targets!
    for endpoint in [
        "/api/external-mcp-server/test",
        "/api/external-mcp-server/discover",
    ] {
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
            let (st, resp) = send(
                &f.app,
                Method::POST,
                endpoint,
                &owner_a,
                Some(json!({"projectId": f.project_a, "url": blocked})),
            )
            .await?;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "{endpoint} must block SSRF URL {blocked}: {resp}"
            );
        }

        // Public DNS-resolved MCP server succeeds for Project A admin.
        let (st_ok, resp_ok) = send(
            &f.app,
            Method::POST,
            endpoint,
            &owner_a,
            Some(json!({"projectId": f.project_a, "url": "https://public-mcp.example/mcp"})),
        )
        .await?;
        assert_eq!(
            st_ok,
            StatusCode::OK,
            "{endpoint} public URL failed: {resp_ok}"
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

    // 1. Wrong key -> 401 Unauthorized.
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent/alive",
        &[],
        Some(json!({"aiAgentId": f.agent_a_id, "aiAgentKey": "wrong-key"})),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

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

    // 3. Valid SHA-256 hashed key (via headers) -> 200 OK.
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-agent-data/get-telemetry-tools",
        &[
            ("x-ai-agent-id", f.agent_hashed_id.as_str()),
            ("x-ai-agent-key", f.agent_hashed_key.as_str()),
        ],
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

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

    let (st, _) = send(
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
    assert_eq!(st, StatusCode::FORBIDDEN);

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
async fn live_ai_billing_charger_refuses_charges_without_payment_provider() -> TestResult {
    let store = Arc::new(InMemoryAiStore::new());
    let pid = Uuid::new_v4();
    store.put_project(pid, ou_ai::store::memory::InMemoryProject::default());
    let billing = AiBilling::new(
        store,
        RechargeGuard::without_valkey(),
        true, // billing enabled
        None, // no payment provider wired
    );
    let charger = LiveAiBillingCharger::new(billing);
    let result = charger.charge(&pid.to_string(), 2_000).await;
    assert!(
        result.is_err(),
        "LiveAiBillingCharger must never silently succeed when billing is enabled with no payment provider"
    );
    Ok(())
}

#[tokio::test]
async fn external_mcp_server_discover_blocks_cross_tenant_idor_and_requires_project_id(
) -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let owner_b = [("apikey", f.owner_b_key.as_str())];
    let owner_a_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let owner_a_jwt = [("authorization", owner_a_bearer.as_str())];

    // 1. Project B owner discovers and creates an ExternalMcpServer in Project B.
    let (st, created) = send(
        &f.app,
        Method::POST,
        "/api/external-mcp-server/discover",
        &owner_b,
        Some(json!({
            "projectId": f.project_b,
            "name": "Project B MCP",
            "url": "https://public-mcp.example/project-b",
            "tools": ["b_read_metrics"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{created}");
    let server_b_id = created["server"]["id"]
        .as_str()
        .ok_or("server_b_id")?
        .to_string();

    // 2. Project A owner CANNOT overwrite Project B's server via `serverId` or `id`
    //    (whether supplying project_a, omitting projectId on API key, or passing project_b).
    for body in [
        json!({
            "projectId": f.project_a,
            "serverId": server_b_id,
            "name": "Hijacked by A",
            "url": "https://public-mcp.example/evil",
            "tools": ["evil_tool"]
        }),
        json!({
            "projectId": f.project_a,
            "id": server_b_id,
            "name": "Hijacked by A via id",
            "url": "https://public-mcp.example/evil",
            "tools": ["evil_tool"]
        }),
        json!({
            "serverId": server_b_id,
            "name": "Hijacked by A no body pid",
            "url": "https://public-mcp.example/evil",
            "tools": ["evil_tool"]
        }),
        json!({
            "projectId": f.project_b,
            "serverId": server_b_id,
            "name": "Hijacked with B pid",
            "url": "https://public-mcp.example/evil",
            "tools": ["evil_tool"]
        }),
    ] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/external-mcp-server/discover",
            &owner_a,
            Some(body),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "Project A must get 403 trying to overwrite Project B MCP server: {resp}"
        );
    }

    // 3. Signed-in JWT user omitting projectId is rejected with 400 Bad Request.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/external-mcp-server/discover",
        &owner_a_jwt,
        Some(json!({
            "serverId": server_b_id,
            "name": "Hijacked no pid",
            "url": "https://public-mcp.example/evil"
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::BAD_REQUEST,
        "omitting projectId on discover must fail with 400: {resp}"
    );

    // 4. Verify Project B's server row was NEVER overwritten!
    let intact = f
        .store
        .get_external_mcp_server(&server_b_id)
        .await?
        .ok_or("missing project B server")?;
    assert_eq!(intact.name, "Project B MCP");
    assert_eq!(intact.url, "https://public-mcp.example/project-b");
    assert_eq!(intact.discovered_tools, vec!["b_read_metrics"]);

    // 5. Project B owner CAN update its own server via `serverId`.
    let (st, updated) = send(
        &f.app,
        Method::POST,
        "/api/external-mcp-server/discover",
        &owner_b,
        Some(json!({
            "projectId": f.project_b,
            "serverId": server_b_id,
            "name": "Project B MCP v2",
            "url": "https://public-mcp.example/project-b-v2",
            "tools": ["b_read_metrics", "b_read_logs"]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["server"]["name"], json!("Project B MCP v2"));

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
            json!({"url": "https://public-mcp.example/mcp"}),
        ),
        (
            "/api/external-mcp-server/discover",
            json!({"url": "https://public-mcp.example/mcp"}),
        ),
        (
            "/api/ai-first-responder/page-now",
            json!({"incidentId": "inc-1"}),
        ),
        (
            "/api/ai-chat/respond-to-approval",
            json!({"approvalId": "ap-none", "decision": "approve"}),
        ),
        (
            "/api/ai-chat/respond-to-approval",
            json!({
                "approvalId": "ap-none",
                "decision": "approve",
                "runId": "missing-run",
                "messageId": "missing-msg"
            }),
        ),
        (
            "/api/ai-chat/cancel-run",
            json!({"runId": "nonexistent-run-unpriv"}),
        ),
        (
            "/api/ai-chat/message-feedback",
            json!({"messageId": "nonexistent-msg-unpriv", "rating": "up"}),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({"conversationId": "nonexistent-conv-unpriv", "title": "Tampered"}),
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

        // Viewer project API key & read-only project API key omitting projectId -> 403 Forbidden!
        for (label, headers) in [
            ("viewer_a_api", &viewer_a_api),
            ("readonly_a_api", &readonly_a_api),
        ] {
            let (st, resp) = send(&f.app, Method::POST, uri, headers, Some(body.clone())).await?;
            assert_eq!(
                st,
                StatusCode::FORBIDDEN,
                "{label} omitting projectId on {uri} must get 403: {resp}"
            );
        }
    }

    // Even when passing projectId explicitly, Viewer JWT and zero-project JWT get 403 Forbidden!
    for (uri, body) in [
        (
            "/api/llm-provider/test",
            json!({ "projectId": f.project_a, "llmProviderId": f.provider_a_id }),
        ),
        (
            "/api/external-mcp-server/test",
            json!({"projectId": f.project_a, "url": "https://public-mcp.example/mcp"}),
        ),
        (
            "/api/external-mcp-server/discover",
            json!({"projectId": f.project_a, "url": "https://public-mcp.example/mcp"}),
        ),
        (
            "/api/ai-first-responder/page-now",
            json!({"projectId": f.project_a, "incidentId": "inc-1"}),
        ),
        (
            "/api/ai-chat/cancel-run",
            json!({"projectId": f.project_a, "runId": "nonexistent-run-unpriv"}),
        ),
        (
            "/api/ai-chat/message-feedback",
            json!({"projectId": f.project_a, "messageId": "nonexistent-msg-unpriv", "rating": "up"}),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({"projectId": f.project_a, "conversationId": "nonexistent-conv-unpriv", "title": "Tampered"}),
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
                StatusCode::FORBIDDEN,
                "{label} with projectId on {uri} must get 403: {resp}"
            );
        }
    }

    // Viewer & zero-project JWTs also cannot test a global provider -> 403 Forbidden.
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
            StatusCode::FORBIDDEN,
            "a member who may not change providers may not test a global one: {resp}"
        );
    }

    // Confirm unprivileged attempts on missing resource IDs NEVER mutated in-memory state.
    assert!(!f.store.is_run_cancelled("nonexistent-run-unpriv").await?);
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

    for (uri, body) in [
        (
            "/api/ai-chat/cancel-run",
            json!({"projectId": f.project_a, "runId": "missing-run-owner"}),
        ),
        (
            "/api/ai-chat/message-feedback",
            json!({"projectId": f.project_a, "messageId": "missing-msg-owner", "rating": "up"}),
        ),
        (
            "/api/ai-chat/rename-conversation",
            json!({"projectId": f.project_a, "conversationId": "missing-conv-owner", "title": "x"}),
        ),
    ] {
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_a, Some(body)).await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "owner on missing resource at {uri} must get 404: {resp}"
        );
    }
    // A missing insight is refused as Node refuses it (`InsightNotFoundOrNoAccess`, 400), the
    // same answer an insight of another project gets.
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
    ] {
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_a, Some(body)).await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "owner on missing insight at {uri} must get 400: {resp}"
        );
        assert_eq!(
            resp["message"],
            json!(ou_ai::insights_api::INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE),
            "{uri}"
        );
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
async fn chat_respond_to_approval_blocks_cross_tenant_message_id_idor() -> TestResult {
    let f = build_fixture();
    let owner_a = [("apikey", f.owner_a_key.as_str())];
    let owner_b = [("apikey", f.owner_b_key.as_str())];
    let owner_a_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let owner_a_jwt = [("authorization", owner_a_bearer.as_str())];
    let viewer_bearer = format!("Bearer {}", f.viewer_user_jwt);
    let viewer_jwt = [("authorization", viewer_bearer.as_str())];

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

    // Also seed a legitimate run in Project A so we can test cross-project runId + messageId.
    let run_a = Uuid::new_v4().to_string();
    f.store
        .create_run(AiRunRecord::new(
            run_a.clone(),
            f.project_a.clone(),
            "Chat",
            "WaitingForApproval",
        ))
        .await?;
    let msg_a = f
        .store
        .create_conversation_message(CreateConversationMessageInput {
            id: None,
            project_id: f.project_a.clone(),
            conversation_id: Uuid::new_v4().to_string(),
            user_id: None,
            role: "Assistant".to_string(),
            content_in_markdown: Some("Project A action".to_string()),
            status: "WaitingForApproval".to_string(),
            ai_run_id: Some(run_a.clone()),
            tool_actions: Some(json!([
                {"id": "ap-a-1", "toolName": "restart_api", "status": "pending"}
            ])),
            ..CreateConversationMessageInput::default()
        })
        .await?;

    // 2. Project A owner (API key & JWT) CANNOT approve/reject Project B's messageId,
    //    whether omitting runId, pairing with Project A's runId, or passing/omitting projectId.
    let attack_bodies = [
        json!({
            "projectId": f.project_a,
            "approvalId": "ap-b-1",
            "decision": "approve",
            "messageId": msg_b.id
        }),
        json!({
            "projectId": f.project_a,
            "approvalId": "ap-b-1",
            "decision": "approve",
            "runId": run_a,
            "messageId": msg_b.id
        }),
        json!({
            "approvalId": "ap-b-1",
            "decision": "approve",
            "messageId": msg_b.id
        }),
        json!({
            "projectId": f.project_b,
            "approvalId": "ap-b-1",
            "decision": "approve",
            "messageId": msg_b.id
        }),
    ];
    for (label, headers) in [("owner_a_api", &owner_a), ("owner_a_jwt", &owner_a_jwt)] {
        for body in &attack_bodies {
            for endpoint in [
                "/api/ai-chat/respond-to-approval",
                "/api/ai-investigation/conversation/respond-to-approval",
            ] {
                let (st, resp) =
                    send(&f.app, Method::POST, endpoint, headers, Some(body.clone())).await?;
                if endpoint == "/api/ai-chat/respond-to-approval" {
                    assert_eq!(
                        st,
                        StatusCode::FORBIDDEN,
                        "{label} cross-tenant messageId IDOR on {endpoint} with {body} must get 403: {resp}"
                    );
                } else {
                    // An investigation's thread is answered by no one here: refused before any
                    // message is read.
                    assert!(
                        st.is_client_error(),
                        "{label} on {endpoint} with {body} must be refused: {resp}"
                    );
                }
            }
        }
    }

    // Viewer JWT passing Project A's messageId without projectId must also get 403 Forbidden.
    let (st_viewer, resp_viewer) = send(
        &f.app,
        Method::POST,
        "/api/ai-chat/respond-to-approval",
        &viewer_jwt,
        Some(json!({
            "approvalId": "ap-a-1",
            "decision": "approve",
            "messageId": msg_a.id
        })),
    )
    .await?;
    assert_eq!(
        st_viewer,
        StatusCode::FORBIDDEN,
        "viewer JWT passing Project A messageId must get 403: {resp_viewer}"
    );

    // 3. Defense-in-depth at store layer: direct cross-tenant record_approval_decision returns Forbidden.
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

    // 4. Verify Project B's message toolActions and run events remain completely unmodified!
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

    // 5. Project B owner CAN legitimately approve Project B's messageId (even without runId).
    let (st_ok, resp_ok) = send(
        &f.app,
        Method::POST,
        "/api/ai-chat/respond-to-approval",
        &owner_b,
        Some(json!({
            "projectId": f.project_b,
            "approvalId": "ap-b-1",
            "decision": "approve",
            "messageId": msg_b.id
        })),
    )
    .await?;
    assert_eq!(st_ok, StatusCode::OK, "{resp_ok}");
    assert_eq!(resp_ok["eventType"], json!("ActionExecuted"));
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
    let viewer_bearer = format!("Bearer {}", f.viewer_user_jwt);
    let viewer_jwt = [("authorization", viewer_bearer.as_str())];
    let zero_bearer = format!("Bearer {}", f.zero_project_user_jwt);
    let zero_jwt = [("authorization", zero_bearer.as_str())];

    // Seed an existing SecurityCase owned by Project B.
    let case_b_id = Uuid::new_v4().to_string();
    f.store
        .record_security_case_triage(&case_b_id, &f.project_b, "Project B original triage", None)
        .await?;

    // Project A owner CANNOT overwrite Project B's security case via triage or response routes.
    for uri in [
        format!("/security-case/{case_b_id}/ai-triage"),
        format!("/security-case/{case_b_id}/ai-triage/start"),
        format!("/security-case/{case_b_id}/ai-response"),
        format!("/security-case/{case_b_id}/ai-response/start"),
    ] {
        let (st, resp) = send(
            &f.full_app,
            Method::POST,
            &uri,
            &owner_a,
            Some(json!({"projectId": f.project_a})),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "Project A must get 403 on Project B security case {uri}: {resp}"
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

    // Viewer & zero-project JWTs calling missing security-case write actions are rejected.
    for uri in [
        "/security-case/missing-case/ai-response/take-over",
        "/security-case/missing-case/ai-response/page-now",
        "/security-case/missing-case/ai-response/actions/act-1/approve",
    ] {
        for headers in [&viewer_jwt, &zero_jwt] {
            let (st, resp) = send(&f.full_app, Method::POST, uri, headers, None).await?;
            assert_eq!(
                st,
                StatusCode::BAD_REQUEST,
                "unprivileged JWT without project header on {uri} must get 400: {resp}"
            );
        }
        let (st_forbidden, resp_forbidden) = send(
            &f.full_app,
            Method::POST,
            uri,
            &[
                ("authorization", viewer_bearer.as_str()),
                ("projectid", f.project_a.as_str()),
            ],
            None,
        )
        .await?;
        assert_eq!(
            st_forbidden,
            StatusCode::FORBIDDEN,
            "viewer JWT with project header on {uri} must get 403: {resp_forbidden}"
        );
    }

    Ok(())
}

/// The AI connection test and read-now routes check the caller as Node does (a signed-in
/// member, Project Owner or Admin), then refuse: no AI provider connector runs on this server,
/// so nothing is tested, read or queued.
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
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}: {resp}");
        assert_eq!(
            resp["message"],
            json!(ou_ai::insights_api::LLM_CONNECTION_OPERATE_FORBIDDEN_MESSAGE)
        );

        // An API key is not a signed-in member.
        let (st, resp) = send(&f.app, Method::POST, uri, &owner_api_key, Some(json!({}))).await?;
        assert_eq!(st, StatusCode::FORBIDDEN, "{uri}: {resp}");
    }

    // A Project Owner is told the truth: the test is not available here.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-observability-connection/test",
        &owner_jwt,
        Some(json!({"provider": "openai", "config": {}, "secrets": {"apiKey": "sk-test"}})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("Testing OpenAI connections is not available on this server yet, so these settings were not checked.")
    );
    assert!(
        resp.get("status").is_none(),
        "no test result is claimed: {resp}"
    );

    let (st, resp) = send(
        &f.app,
        Method::POST,
        connection,
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!(ou_ai::insights_api::LLM_CONNECTION_READ_NOT_AVAILABLE_MESSAGE)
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
    assert_eq!(st, StatusCode::FORBIDDEN, "{resp}");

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
        hooks: std::collections::HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    let merged = crud.merge(f.app.clone());
    let owner_bearer = format!("Bearer {}", f.owner_a_user_jwt);
    let owner_jwt = [
        ("authorization", owner_bearer.as_str()),
        ("projectid", f.project_a.as_str()),
    ];

    let (st, resp) = send(
        &merged,
        Method::POST,
        "/api/llm-observability-connection/test",
        &owner_jwt,
        Some(json!({"provider": "anthropic"})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!("Testing Anthropic connections is not available on this server yet, so these settings were not checked.")
    );

    let (st, resp) = send(
        &merged,
        Method::POST,
        "/api/llm-observability-connection/00000000-0000-4000-8000-000000000001/read-now",
        &owner_jwt,
        Some(json!({})),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{resp}");
    assert_eq!(
        resp["message"],
        json!(ou_ai::insights_api::LLM_CONNECTION_READ_NOT_AVAILABLE_MESSAGE)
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
