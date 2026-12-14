//! Security regression tests for CRITICAL #1 (`ou-ai` HTTP pipeline routes):
//! - Fail-closed authentication (`401 Unauthorized`) across all user-facing and
//!   `/api/ai-agent*` routes, including spoofed-header rejection.
//! - Tenant isolation & RBAC (`403 Forbidden`) for cross-tenant requests and
//!   read-only/viewer callers.
//! - Master-admin-only enforcement for `isGlobalProvider: true` on
//!   `POST /api/llm-provider/test`.
//! - Real DNS + SSRF protection blocking loopback, RFC 1918, link-local,
//!   metadata, and DNS-rebinding targets on `/api/external-mcp-server/{test,discover}`
//!   and non-global `/api/llm-provider/test`.
//! - Constant-time AI agent key verification (plaintext and SHA-256 hash) and
//!   project scoping on `/api/ai-agent/*`, `/api/ai-agent-task/*`, `/api/ai-agent-data/*`.
//! - Real billing charger (`LiveAiBillingCharger`) failing closed when billing
//!   is enabled without a payment provider.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::store::memory::InMemoryAiStore;
use ou_ai::*;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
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
    store: Arc<InMemoryAiPipelinesStore>,
    project_a: String,
    project_b: String,
    owner_a_key: String,
    viewer_a_key: String,
    readonly_a_key: String,
    owner_b_key: String,
    master_key: String,
    agent_a_id: String,
    agent_a_key: String,
    agent_hashed_id: String,
    agent_hashed_key: String,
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

    let store = Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
        &default_provider(),
    ));
    let agent_a_id = Uuid::new_v4().to_string();
    let agent_a_key = "plain-agent-secret-token-a".to_string();
    store.register_ai_agent(AiAgentRecord {
        id: agent_a_id.clone(),
        project_id: Some(project_a.clone()),
        is_global_ai_agent: false,
        key: agent_a_key.clone(),
    });
    let agent_hashed_id = Uuid::new_v4().to_string();
    let agent_hashed_key = "hashed-agent-secret-token-a".to_string();
    store.register_ai_agent(AiAgentRecord {
        id: agent_hashed_id.clone(),
        project_id: Some(project_a.clone()),
        is_global_ai_agent: false,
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
        .with_dns_lookup(dns),
    );
    state.register_project(project_a.clone(), 10_000);
    state.register_project(project_b.clone(), 10_000);

    let app = build_app_pipelines_router(state);
    SecurityFixture {
        app,
        store,
        project_a,
        project_b,
        owner_a_key: owner_a.to_string(),
        viewer_a_key: viewer_a.to_string(),
        readonly_a_key: readonly_a.to_string(),
        owner_b_key: owner_b.to_string(),
        master_key: master.to_string(),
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

    let (st, inv) = send(
        &f.app,
        Method::POST,
        "/api/ai-investigation/investigate-now",
        &owner_a,
        Some(json!({"projectId": f.project_a, "incidentId": "inc-a-1"})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK, "{inv}");
    let inv_id = inv["investigation"]["id"].as_str().ok_or("inv_id")?;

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
            "/api/ai-investigation/conversation",
            json!({"conversationId": conv_id}),
        ),
        (
            "/api/ai-investigation/incident",
            json!({"incidentId": "inc-a-1"}),
        ),
        (
            "/api/ai-investigation/evidence",
            json!({"investigationId": inv_id}),
        ),
        (
            "/api/ai-investigation/verdict",
            json!({"investigationId": inv_id, "verdict": "not_helpful"}),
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

    // 3. Viewer in Project A can read investigation evidence, but CANNOT mutate/execute writes.
    let (st, _) = send(
        &f.app,
        Method::POST,
        "/api/ai-investigation/evidence",
        &viewer_a,
        Some(json!({"investigationId": inv_id})),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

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

    // 1. Non-master-admin sending `isGlobalProvider: true` MUST be rejected with 403 Forbidden!
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &owner_a,
        Some(json!({
            "llmType": "OpenAICompatible",
            "baseUrl": "http://10.0.0.5:8000/v1",
            "isGlobalProvider": true
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::FORBIDDEN,
        "non-master-admin isGlobalProvider must be 403: {resp}"
    );

    // 2. Non-global LLM provider test blocks loopback, RFC1918, metadata, and DNS-rebind targets!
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
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            &owner_a,
            Some(json!({
                "llmType": "OpenAICompatible",
                "baseUrl": blocked,
                "isGlobalProvider": false
            })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "non-global llm-provider/test must block SSRF URL {blocked}: {resp}"
        );
    }

    // 3. Even a Master Admin with `isGlobalProvider: true` is STILL blocked from loopback/IMDS!
    for forbidden in [
        "http://127.0.0.1:8000/v1",
        "http://169.254.169.254/latest/meta-data/",
        "http://rebind-imds.example/v1",
    ] {
        let (st, resp) = send(
            &f.app,
            Method::POST,
            "/api/llm-provider/test",
            &master,
            Some(json!({
                "llmType": "OpenAICompatible",
                "baseUrl": forbidden,
                "isGlobalProvider": true
            })),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "master admin global provider must still block {forbidden}: {resp}"
        );
    }

    // 4. Master Admin IS allowed to test an in-cluster RFC1918 global provider.
    let (st, resp) = send(
        &f.app,
        Method::POST,
        "/api/llm-provider/test",
        &master,
        Some(json!({
            "llmType": "OpenAICompatible",
            "baseUrl": "http://10.0.0.5:8000/v1",
            "isGlobalProvider": true
        })),
    )
    .await?;
    assert_eq!(
        st,
        StatusCode::OK,
        "master admin global RFC1918 should pass: {resp}"
    );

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
            status: "Scheduled".to_string(),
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
