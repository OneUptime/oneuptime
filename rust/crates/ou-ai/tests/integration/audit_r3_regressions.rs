//! Regression tests for Audit Round 3 Track 5 (#16577..#16584).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ou_ai::llm::{
    build_llm_ssrf_policy_for_deployment, DnsLookup, LLMClient, LLMCompletionRequest,
    LLMCompletionResponse, LLMMessage, LLMProviderConfig, LlmError, LlmType, StopReason,
};
use ou_ai::pipelines::{build_app_pipelines_router, AiState};
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::LlmProviderRecord;
use ou_ai::{
    AIBillingService, AlwaysSucceedCharger, InMemoryAiPipelinesStore, LlmCompletionBackend,
};
use ou_base_api::auth::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PlanType, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct FixedDns {
    ips: Vec<IpAddr>,
}

#[async_trait]
impl DnsLookup for FixedDns {
    async fn resolve(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, LlmError> {
        Ok(self.ips.clone())
    }
}

#[derive(Debug)]
struct CountingOkLlm {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LlmCompletionBackend for CountingOkLlm {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(LLMCompletionResponse {
            content: "OK".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: None,
            model_name: Some("llama3".to_string()),
            reasoning: None,
        })
    }
}

#[tokio::test]
async fn r3_t5_01_self_hosted_allows_private_project_llm_while_blocking_loopback_and_imds(
) -> TestResult {
    // 1. Policy matrix: allow_private_networks = is_global_provider || !block_private_addresses
    let self_hosted_project = build_llm_ssrf_policy_for_deployment(false, false, Vec::new());
    let saas_project = build_llm_ssrf_policy_for_deployment(false, true, Vec::new());
    let saas_global = build_llm_ssrf_policy_for_deployment(true, true, Vec::new());

    let rfc1918 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5));
    let rfc1918_192 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 25));
    assert!(self_hosted_project
        .validate_url_and_ips("http://ollama.internal:11434/api/chat", &[rfc1918])
        .is_ok());
    assert!(self_hosted_project
        .validate_url_and_ips("http://vllm.lan:8000/v1/chat/completions", &[rfc1918_192])
        .is_ok());
    assert!(saas_project
        .validate_url_and_ips("http://ollama.internal:11434/api/chat", &[rfc1918])
        .is_err());
    assert!(saas_global
        .validate_url_and_ips(
            "http://vllm.cluster.local:8000/v1/chat/completions",
            &[rfc1918]
        )
        .is_ok());

    // Loopback, link-local/IMDS, and forbidden metadata hostnames stay blocked everywhere.
    for forbidden in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        "fe80::1".parse()?,
        "fd00:ec2::254".parse()?,
    ] {
        assert!(self_hosted_project
            .validate_url_and_ips("http://ollama.example:11434/api/chat", &[forbidden])
            .is_err());
        assert!(saas_global
            .validate_url_and_ips("http://ollama.example:11434/api/chat", &[forbidden])
            .is_err());
    }
    assert!(self_hosted_project
        .validate_url_and_ips("http://metadata.google.internal/", &[rfc1918])
        .is_err());

    // 2. LLMClient::with_block_private_addresses(false) vs (true) on complete() and /models fetch
    let mk_ollama_req = |is_global: bool| LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::Ollama,
            api_key: None,
            base_url: Some("http://ollama.lan:11434".to_string()),
            model_name: Some("llama3".to_string()),
            is_global_provider: is_global,
            azure_api_version: None,
            request_timeout_in_seconds: Some(1),
        },
        request_timeout_in_ms: Some(150),
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
    };

    // Blocked on SaaS (block_private_addresses = true) for project provider -> SsrfBlocked
    let saas_client = LLMClient::new()
        .with_block_private_addresses(true)
        .with_dns(Arc::new(FixedDns { ips: vec![rfc1918] }));
    let saas_err = saas_client
        .complete(&mk_ollama_req(false))
        .await
        .err()
        .ok_or("expected SSRF refusal on SaaS for project private IP")?;
    assert!(
        matches!(saas_err, LlmError::SsrfBlocked(_)),
        "expected SsrfBlocked, got {saas_err:?}"
    );

    // Self-hosted (block_private_addresses = false) STILL blocks 127.0.0.1 and 169.254.169.254
    for blocked_ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    ] {
        let client = LLMClient::new()
            .with_block_private_addresses(false)
            .with_dns(Arc::new(FixedDns {
                ips: vec![blocked_ip],
            }));
        let err = client
            .complete(&mk_ollama_req(false))
            .await
            .err()
            .ok_or("expected SSRF refusal on loopback/IMDS")?;
        assert!(
            matches!(err, LlmError::SsrfBlocked(_)),
            "expected SsrfBlocked on {blocked_ip}, got {err:?}"
        );
    }

    // Blank-model OpenAI-compatible provider also checks SSRF on /v1/models fetch:
    let blank_model_req = LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: Some("sk-local".to_string()),
            base_url: Some("http://vllm.lan:8000/v1".to_string()),
            model_name: None,
            is_global_provider: false,
            azure_api_version: None,
            request_timeout_in_seconds: Some(1),
        },
        request_timeout_in_ms: Some(150),
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
    };
    let blank_saas_err = saas_client
        .complete(&blank_model_req)
        .await
        .err()
        .ok_or("expected SSRF refusal on SaaS /v1/models")?;
    assert!(matches!(blank_saas_err, LlmError::SsrfBlocked(_)));

    // 3. HTTP route POST /llm-provider/test: self-hosted vs SaaS private IP & loopback/IMDS
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let project_provider_id = Uuid::new_v4();
    let global_provider_id = Uuid::new_v4();

    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(project_id, InMemoryProject::default());
    store.put_provider(LlmProviderRecord {
        id: project_provider_id,
        project_id: Some(project_id),
        name: Some("Self-hosted Ollama".to_string()),
        description: None,
        llm_type: Some("Ollama".to_string()),
        api_key: None,
        base_url: Some("http://ollama.lan:11434".to_string()),
        model_name: Some("llama3".to_string()),
        fast_model_name: None,
        is_global_llm: false,
        is_default: true,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });
    store.put_provider(LlmProviderRecord {
        id: global_provider_id,
        project_id: None,
        name: Some("Global vLLM".to_string()),
        description: None,
        llm_type: Some("Ollama".to_string()),
        api_key: None,
        base_url: Some("http://vllm.cluster.local:8000".to_string()),
        model_name: Some("qwen2.5".to_string()),
        fast_model_name: None,
        is_global_llm: true,
        is_default: false,
        cost_per_million_tokens_in_usd_cents: None,
        fast_model_cost_per_million_tokens_in_usd_cents: None,
        request_timeout_in_seconds: None,
        additional_params: None,
    });

    let auth = Arc::new(InMemoryAuthResolver::new("r3-t5-01-secret"));
    auth.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    auth.set_user_tenant_permissions(
        user_id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let user_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let admin_token = auth.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: None,
    })?;

    let default_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("k".to_string()),
        base_url: None,
        model_name: Some("gpt-4o".to_string()),
        is_global_provider: true,
        azure_api_version: None,
        request_timeout_in_seconds: None,
    };

    let run_test_route = |block_private: bool,
                          resolved_ip: IpAddr,
                          provider_id: Uuid,
                          token: String,
                          with_tenant: bool| {
        let store = Arc::clone(&store);
        let auth = Arc::clone(&auth);
        let default_cfg = default_cfg.clone();
        async move {
            let calls = Arc::new(AtomicUsize::new(0));
            let billing = Arc::new(AIBillingService::new(
                Arc::new(LocalCacheBackend::new(64)),
                Arc::new(AlwaysSucceedCharger),
            ));
            let state = Arc::new(
                AiState::with_pipeline_store(
                    default_cfg.clone(),
                    billing,
                    Arc::new(CountingOkLlm {
                        calls: Arc::clone(&calls),
                    }),
                    Arc::new(InMemoryAiPipelinesStore::with_default_global_llm(
                        &default_cfg,
                    )),
                )
                .with_auth_resolver(auth as Arc<dyn AuthResolver>)
                .with_llm_provider_store(store)
                .with_dns_lookup(Arc::new(FixedDns {
                    ips: vec![resolved_ip],
                }))
                .with_block_private_addresses(block_private),
            );
            let router = build_app_pipelines_router(state);
            let mut req_builder = Request::builder()
                .method(Method::POST)
                .uri("/api/llm-provider/test")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"));
            if with_tenant {
                req_builder = req_builder.header("tenantid", project_id.to_string());
            }
            let req = req_builder.body(Body::from(
                json!({ "llmProviderId": provider_id.to_string() }).to_string(),
            ))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await?;
            let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value, usize), Box<dyn std::error::Error>>((
                status,
                parsed,
                calls.load(Ordering::SeqCst),
            ))
        }
    };

    // 3a. Self-hosted (block_private = false): project Ollama on 10.0.0.5 passes SSRF & invokes backend
    let (st, _body, calls) = run_test_route(
        false,
        rfc1918,
        project_provider_id,
        user_token.clone(),
        true,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        calls > 0,
        "self-hosted project provider on RFC1918 must pass SSRF guard"
    );

    // 3b. Self-hosted (block_private = false): loopback & IMDS still blocked before backend
    for bad_ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
    ] {
        let (_st, body, calls) =
            run_test_route(false, bad_ip, project_provider_id, user_token.clone(), true).await?;
        assert_eq!(
            calls, 0,
            "loopback/IMDS {bad_ip} must be blocked before LLM call"
        );
        assert!(
            body.get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| !m.is_empty()),
            "expected SSRF error body for {bad_ip}, got {body}"
        );
    }

    // 3c. SaaS (block_private = true): project Ollama on 10.0.0.5 is blocked before backend
    let (_st, _body, calls) =
        run_test_route(true, rfc1918, project_provider_id, user_token.clone(), true).await?;
    assert_eq!(calls, 0, "SaaS mode must block project provider on RFC1918");

    // 3d. SaaS (block_private = true): master-admin global provider on 10.0.0.5 is allowed
    let (st, _body, calls) =
        run_test_route(true, rfc1918, global_provider_id, admin_token, false).await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        calls > 0,
        "global provider on RFC1918 must remain allowed even when block_private=true"
    );

    Ok(())
}
