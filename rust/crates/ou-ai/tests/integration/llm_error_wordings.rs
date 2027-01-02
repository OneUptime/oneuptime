//! Node `LLMService` failure wording parity (#14283):
//! - Answer too large (`LLMProviderAnswerTooLargeException` / `ResponseTooLarge.getMessage`)
//! - Refused egress address (`EGRESS_REFUSAL_DESCRIPTIONS`)
//! - Transport failure before the provider answered (`describeTransportFailure`)
//! - Context-window overflow guidance (`describeContextWindowOverflow`: `OLLAMA_CONTEXT_LENGTH`, `num_ctx`)
//! - Per-provider HTTP hints (`describeAzureOpenAIFailure`, `describeAnthropicFailure`, empty `Model Name` `/models` hint)

use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use ou_ai::{
    azure_endpoint_uses_v1_api, build_openai_compatible_models_url, describe_anthropic_failure,
    describe_azure_openai_failure, describe_context_window_overflow,
    describe_empty_model_name_models_list_hint, describe_provider_http_error_with_hint,
    describe_transport_failure, format_answer_too_large_error, format_egress_refusal,
    format_provider_transport_error, format_response_size, get_first_listed_model,
    response_too_large_message, DnsLookup, LLMClient, LLMCompletionRequest, LLMMessage,
    LLMProviderConfig, LlmError, LlmType, StaticDnsLookup, CONTEXT_WINDOW_OVERFLOW_ERROR,
    LLM_PROVIDER_MAX_ANSWER_BYTES, RECOMMENDED_OLLAMA_NUM_CTX,
};
use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
use ou_http_kit::{AllowlistEntry, SsrfError};
use serde_json::{json, Map};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn base_request(cfg: LLMProviderConfig, messages: Vec<LLMMessage>) -> LLMCompletionRequest {
    LLMCompletionRequest {
        project_id: None,
        messages,
        temperature: Some(0.2),
        max_tokens: Some(64),
        additional_params: None,
        tools: None,
        request_timeout_in_ms: Some(5_000),
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: cfg,
    }
}

#[test]
fn answer_too_large_matches_node_response_too_large_wording() {
    assert_eq!(format_response_size(16 * 1024 * 1024), "16\u{00A0}MB");
    assert_eq!(format_response_size(64 * 1024), "64\u{00A0}KB");
    assert_eq!(format_response_size(1_572_864), "1.5\u{00A0}MB");
    assert_eq!(format_response_size(10), "10 bytes");
    assert_eq!(format_response_size(1), "1 byte");

    assert_eq!(
        response_too_large_message(LLM_PROVIDER_MAX_ANSWER_BYTES, "the answer"),
        "the answer was larger than 16\u{00A0}MB, so it was not read."
    );
    assert_eq!(
        format_answer_too_large_error(LlmType::OpenAI, LLM_PROVIDER_MAX_ANSWER_BYTES),
        "OpenAI API request failed: the answer was larger than 16\u{00A0}MB, so it was not read."
    );
    assert_eq!(
        format_answer_too_large_error(LlmType::AzureOpenAI, LLM_PROVIDER_MAX_ANSWER_BYTES),
        "Azure OpenAI API request failed: the answer was larger than 16\u{00A0}MB, so it was not read."
    );

    let err = LlmError::AnswerTooLarge {
        provider: Some("Anthropic".to_string()),
        max_bytes: LLM_PROVIDER_MAX_ANSWER_BYTES,
    };
    assert_eq!(
        err.to_string(),
        "Anthropic API request failed: the answer was larger than 16\u{00A0}MB, so it was not read."
    );
}

#[test]
fn egress_refusal_matches_node_address_free_wording() {
    assert_eq!(
        format_egress_refusal(LlmType::OpenAI, &SsrfError::InvalidUrl("bad".to_string())),
        "OpenAI API request failed: the LLM provider base URL is not a valid http or https URL."
    );
    assert_eq!(
        format_egress_refusal(
            LlmType::AzureOpenAI,
            &SsrfError::DisallowedProtocol("ftp".to_string())
        ),
        "Azure OpenAI API request failed: the LLM provider base URL is not a valid http or https URL."
    );
    assert_eq!(
        format_egress_refusal(
            LlmType::Ollama,
            &SsrfError::Blocked("169.254.169.254".to_string())
        ),
        "Ollama API request failed: the LLM provider base URL points to an address OneUptime is not allowed to connect to."
    );
    assert_eq!(
        format_egress_refusal(
            LlmType::OpenAICompatible,
            &SsrfError::ResolutionFailed("nxdomain".to_string())
        ),
        "OpenAICompatible API request failed: the LLM provider's host name could not be resolved."
    );
    assert_eq!(
        format_egress_refusal(LlmType::Anthropic, &SsrfError::Unreachable),
        "Anthropic API request failed: the LLM provider could not be reached."
    );
}

/// A DNS that knows one name, of the server's own network.
#[derive(Debug)]
struct OneInternalName;

#[async_trait]
impl DnsLookup for OneInternalName {
    async fn resolve(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, LlmError> {
        match host {
            "vllm.internal.example.com" => Ok(vec![IpAddr::from([10, 0, 3, 7])]),
            _ => Err(LlmError::Transport("no such host".to_string())),
        }
    }
}

/// `#17279`: a project's member types a provider's address and reads why it failed. Where
/// private addresses are blocked for everyone, a name of the server's own network fails as one
/// that does not exist, also when the server is asked for its model first.
#[tokio::test]
async fn a_provider_in_the_servers_network_fails_as_one_that_does_not_exist() {
    let failure = |blocks_private: bool, host: &'static str, model: Option<&'static str>| async move {
        let client = LLMClient::new()
            .with_block_private_addresses(blocks_private)
            .with_dns(Arc::new(OneInternalName));
        let request = base_request(
            LLMProviderConfig {
                llm_type: LlmType::OpenAICompatible,
                api_key: None,
                base_url: Some(format!("http://{host}:8000/v1")),
                model_name: model.map(str::to_string),
                is_global_provider: false,
                azure_api_version: None,
                request_timeout_in_seconds: Some(1),
            },
            vec![LLMMessage::user("hi")],
        );
        client
            .complete(&request)
            .await
            .err()
            .map(|error| error.to_string())
    };
    let (internal, missing) = ("vllm.internal.example.com", "vllm.missing.example.com");
    for model in [Some("llama-3.1-8b"), None] {
        let hidden = failure(true, missing, model).await;
        assert!(
            hidden
                .as_deref()
                .is_some_and(|error| error.ends_with("the LLM provider could not be reached.")),
            "{hidden:?}"
        );
        assert_eq!(failure(true, internal, model).await, hidden, "{model:?}");
        // The network of whoever runs their own server is theirs: the reason is told.
        let explained = failure(false, missing, model).await;
        assert!(explained.is_some() && explained != hidden, "{explained:?}");
    }
}

/// `#17558`: a model on the machine that runs OneUptime's containers is asked at the address the
/// docs give for it, `http://host.docker.internal:11434`, where a private address may be.
#[tokio::test]
async fn a_provider_on_the_machine_that_runs_the_containers_is_asked() -> Result<(), TestError> {
    let failure = async |blocks_private: bool, address: [u8; 4]| {
        let dns = StaticDnsLookup::new();
        dns.insert("host.docker.internal", vec![IpAddr::from(address)]);
        let client = LLMClient::new()
            .with_block_private_addresses(blocks_private)
            .with_dns(Arc::new(dns));
        let request = base_request(
            LLMProviderConfig {
                llm_type: LlmType::Ollama,
                api_key: None,
                base_url: Some("http://host.docker.internal:11434".to_string()),
                model_name: Some("llama3.1".to_string()),
                is_global_provider: false,
                azure_api_version: None,
                request_timeout_in_seconds: Some(5),
            },
            vec![LLMMessage::user("hi")],
        );
        let answer = client.complete(&request).await;
        answer.err().map(|error| error.to_string())
    };
    if is_behind_a_proxy() {
        let refusal = Some(format_egress_refusal(
            LlmType::Ollama,
            &SsrfError::Blocked(String::new()),
        ));
        // Where Docker Desktop has it.
        let docker_desktop = [192, 168, 65, 254];
        // The test's proxy answers it, without a word of a model's.
        assert_ne!(failure(false, docker_desktop).await, refusal);
        assert_eq!(failure(true, docker_desktop).await, refusal);
        for never in [[127, 0, 0, 1], [169, 254, 169, 254]] {
            assert_eq!(failure(false, never).await, refusal, "{never:?}");
        }
        return Ok(());
    }
    let test = "llm_error_wordings::a_provider_on_the_machine_that_runs_the_containers_is_asked";
    assert_eq!(
        run_behind_a_proxy(test, "").await?,
        ["POST http://host.docker.internal:11434/api/chat"]
    );
    Ok(())
}

#[test]
fn transport_failure_matches_node_describe_transport_failure() {
    assert_eq!(
        format_provider_transport_error(
            LlmType::OpenAICompatible,
            "timeout of 120000ms exceeded",
            Some(Duration::from_secs(120))
        ),
        "OpenAICompatible API request failed: the LLM provider did not respond within 120 seconds."
    );
    assert_eq!(
        describe_transport_failure("operation timed out", Some(Duration::from_secs(1))),
        "the LLM provider did not respond within 1 second"
    );
    assert_eq!(
        describe_transport_failure("operation timed out", Some(Duration::from_millis(250))),
        "the LLM provider did not respond within 250 ms"
    );
    assert_eq!(
        describe_transport_failure("operation timed out", None),
        "the LLM provider did not respond in time"
    );
    assert_eq!(
        describe_transport_failure("ERR_CANCELED", Some(Duration::from_secs(30))),
        "the LLM provider did not finish answering within 30 seconds"
    );
    assert_eq!(
        describe_transport_failure("ETIMEDOUT", Some(Duration::from_secs(30))),
        "the connection to the LLM provider timed out"
    );
    assert_eq!(
        format_provider_transport_error(
            LlmType::Anthropic,
            "tcp connect error: Connection refused (os error 111)",
            Some(Duration::from_secs(120))
        ),
        "Anthropic API request failed: the LLM provider refused the connection."
    );
    assert_eq!(
        describe_transport_failure("connection reset by peer", None),
        "the LLM provider closed the connection before responding"
    );
    assert_eq!(
        describe_transport_failure(
            "failed to lookup address information: Name or service not known",
            None
        ),
        "the LLM provider's host name could not be resolved"
    );
    assert_eq!(
        describe_transport_failure("EHOSTUNREACH", None),
        "the LLM provider could not be reached over the network"
    );
    assert_eq!(
        describe_transport_failure("CERT_HAS_EXPIRED", None),
        "a secure connection to the LLM provider could not be established"
    );
    assert_eq!(
        describe_transport_failure("some unexpected io failure", None),
        "the LLM provider could not be reached"
    );
}

#[test]
fn context_window_overflow_matches_node_ollama_and_openai_compatible_guidance() {
    let conversation = vec![
        LLMMessage::system("You are OneUptime AI."),
        LLMMessage::user("Investigate checkout outage."),
    ];
    let ollama_no_user = br#"{"error":"no user query found in messages"}"#;
    let openai_no_user = br#"{"error":{"message":"no user query found in messages"}}"#;
    let prompt_too_long = br#"{"error":"the prompt is longer than the context length currently available to the model"}"#;

    // 1. Ollama without num_ctx
    let msg =
        describe_context_window_overflow(LlmType::Ollama, &conversation, None, ollama_no_user);
    assert_eq!(
        msg.as_deref(),
        Some(
            "Ollama API error: the request is larger than the model's context window, so Ollama dropped the oldest messages, the question among them, and the model rejected the rest (\"no user query found in messages\"). Raise the context window: set \"num_ctx\" under \"options\" in this LLM provider's Additional Parameters to 65536 or more, or set OLLAMA_CONTEXT_LENGTH on the Ollama server."
        )
    );
    assert!(msg
        .as_deref()
        .is_some_and(|m| m.contains(CONTEXT_WINDOW_OVERFLOW_ERROR)
            && m.contains(&RECOMMENDED_OLLAMA_NUM_CTX.to_string())));

    // 2. Ollama with num_ctx < 65536
    let mut low_ctx = Map::new();
    low_ctx.insert("options".to_string(), json!({"num_ctx": 8192}));
    let msg_low = describe_context_window_overflow(
        LlmType::Ollama,
        &conversation,
        Some(&low_ctx),
        prompt_too_long,
    );
    assert_eq!(
        msg_low.as_deref(),
        Some(
            "Ollama API error: the request is larger than the model's context window (\"the prompt is longer than the context length currently available to the model\"). Raise the context window: set \"num_ctx\" under \"options\" in this LLM provider's Additional Parameters to 65536 or more (it is 8192 now), or set OLLAMA_CONTEXT_LENGTH on the Ollama server."
        )
    );

    // 3. Ollama with num_ctx >= 65536
    let mut high_ctx = Map::new();
    high_ctx.insert("options".to_string(), json!({"num_ctx": 65536}));
    let msg_high = describe_context_window_overflow(
        LlmType::Ollama,
        &conversation,
        Some(&high_ctx),
        prompt_too_long,
    );
    assert_eq!(
        msg_high.as_deref(),
        Some(
            "Ollama API error: the request is larger than the model's context window (\"the prompt is longer than the context length currently available to the model\"). Raise the context window: set \"num_ctx\" under \"options\" in this LLM provider's Additional Parameters above 65536, or set OLLAMA_CONTEXT_LENGTH on the Ollama server."
        )
    );

    // 4. OpenAI-compatible Ollama endpoint
    let msg_compat = describe_context_window_overflow(
        LlmType::OpenAICompatible,
        &conversation,
        None,
        openai_no_user,
    );
    assert_eq!(
        msg_compat.as_deref(),
        Some(
            "OpenAICompatible API error: the request is larger than the model's context window, so the server dropped the oldest messages, the question among them, and the model rejected the rest (\"no user query found in messages\"). If Ollama serves this model, set OLLAMA_CONTEXT_LENGTH on the Ollama server (its OpenAI-compatible API ignores num_ctx), or switch this provider to Ollama and set num_ctx in its Additional Parameters."
        )
    );

    // 5. No user query in messages (only wrapped tool response) must NOT claim context overflow
    let only_tool_response = vec![
        LLMMessage::system("sys"),
        LLMMessage::user("<tool_response>{\"ok\":true}</tool_response>"),
    ];
    assert_eq!(
        describe_context_window_overflow(
            LlmType::Ollama,
            &only_tool_response,
            None,
            ollama_no_user
        ),
        None
    );
}

#[test]
fn azure_anthropic_and_empty_model_name_hints_match_node() {
    // Azure api-version too old
    let too_old = describe_azure_openai_failure(
        400,
        br#"{"error":{"message":"Model o3-mini is enabled only for api versions 2024-12-01-preview and later."}}"#,
        false,
        "o3-mini",
    );
    assert_eq!(
        too_old.as_deref(),
        Some("This model needs api-version 2024-12-01-preview or later. Use the resource's v1 API, which takes no api-version: set the Base URL to https://<resource>.openai.azure.com/openai/v1 and Model Name to the deployment's name. Or add ?api-version=2024-12-01-preview to the Base URL.")
    );

    // Azure unsupported api-version (v1 vs deployment)
    let unsup_v1 = describe_azure_openai_failure(
        400,
        br#"{"error":{"message":"API version not supported"}}"#,
        true,
        "gpt-5",
    );
    assert_eq!(
        unsup_v1.as_deref(),
        Some("Azure's v1 API takes no dated api-version: remove api-version from the Base URL.")
    );
    let unsup_dep = describe_azure_openai_failure(
        400,
        br#"{"error":{"message":"Unsupported api-version"}}"#,
        false,
        "gpt-5",
    );
    assert_eq!(
        unsup_dep.as_deref(),
        Some("Azure does not take the api-version this request asked for: remove api-version from the Base URL, or set the Base URL to the resource's v1 API (https://<resource>.openai.azure.com/openai/v1).")
    );

    // Azure 401
    assert_eq!(
        describe_azure_openai_failure(401, br#"{"error":{"code":"401"}}"#, true, "dep").as_deref(),
        Some("Azure did not accept the API key. Copy KEY 1 or KEY 2 from the Keys and Endpoint page of the same resource the Base URL points to.")
    );

    // Azure 403 disabled local auth vs network restriction
    assert_eq!(
        describe_azure_openai_failure(
            403,
            br#"{"error":{"code":"AuthenticationTypeDisabled","message":"Key based authentication is disabled for this resource."}}"#,
            true,
            "dep"
        )
        .as_deref(),
        Some("Key-based authentication is turned off for this resource, and OneUptime signs in with the resource's API key. Turn key access back on for the resource (disableLocalAuth set to false).")
    );
    assert_eq!(
        describe_azure_openai_failure(403, br#"{"error":{"message":"Forbidden by firewall"}}"#, true, "dep")
            .as_deref(),
        Some("Azure refused the request. If the resource's Networking settings allow only selected networks or private endpoints, OneUptime has to reach it from one of them.")
    );

    // Azure 404 deployment not found (v1 vs deployment URL) vs wrong endpoint
    assert_eq!(
        describe_azure_openai_failure(
            404,
            br#"{"error":{"code":"DeploymentNotFound","message":"The API deployment for this resource does not exist."}}"#,
            true,
            "gpt-5-prod"
        )
        .as_deref(),
        Some("This resource has no deployment named \"gpt-5-prod\". Set Model Name to the deployment's name exactly as the Foundry portal shows it. A deployment created in the last few minutes may not be ready yet.")
    );
    assert_eq!(
        describe_azure_openai_failure(
            404,
            br#"{"error":{"code":"DeploymentNotFound","message":"Not found"}}"#,
            false,
            "gpt-5-prod"
        )
        .as_deref(),
        Some("This resource has no deployment with the name in the Base URL (after /openai/deployments/). Check that name, or set the Base URL to the resource's v1 API (https://<resource>.openai.azure.com/openai/v1) and Model Name to the deployment's name.")
    );
    assert_eq!(
        describe_azure_openai_failure(404, br#"{"error":{"message":"Resource not found"}}"#, true, "dep")
            .as_deref(),
        Some("Azure found nothing at this address. Set the Base URL to the resource's endpoint, such as https://<resource>.openai.azure.com/openai/v1.")
    );

    assert!(azure_endpoint_uses_v1_api(
        "https://contoso.openai.azure.com/openai/v1/chat/completions"
    ));
    assert!(!azure_endpoint_uses_v1_api(
        "https://contoso.openai.azure.com/openai/deployments/gpt-5/chat/completions?api-version=2024-10-21"
    ));

    // Anthropic OAuth & Admin key hints (official host only)
    assert_eq!(
        describe_anthropic_failure(
            401,
            "sk-ant-oat01-secret",
            "https://api.anthropic.com/v1/messages"
        )
        .as_deref(),
        Some("Anthropic did not accept this token (HTTP 401). Claude subscription OAuth tokens (such as from claude setup-token) are restricted by Anthropic to Claude Code and native Claude apps. Create an API key at console.anthropic.com under API Keys instead.")
    );
    assert_eq!(
        describe_anthropic_failure(
            403,
            "sk-ant-admin01-secret",
            "https://api.anthropic.com/v1/messages"
        )
        .as_deref(),
        Some("Anthropic did not accept this key (HTTP 403). Anthropic Admin API keys cannot call the Messages API. Create an API key at console.anthropic.com under API Keys instead.")
    );
    // Custom gateway is untouched.
    assert_eq!(
        describe_anthropic_failure(
            401,
            "sk-ant-oat01-secret",
            "https://gateway.example.com/v1/messages"
        ),
        None
    );

    // Empty Model Name /models hint
    let hint = describe_empty_model_name_models_list_hint(401);
    assert_eq!(
        hint,
        "Model Name is empty, so the server was asked which models it serves, and it answered HTTP 401. Check the Base URL and the API Key, or type the name of a model it serves in Model Name."
    );
    assert_eq!(
        describe_provider_http_error_with_hint(
            LlmType::OpenAICompatible,
            br#"{"error":"unauthorized"}"#,
            true,
            Some(&hint)
        ),
        format!("OpenAICompatible API error: {hint} Details: {{\"error\":\"unauthorized\"}}")
    );
    assert_eq!(
        describe_provider_http_error_with_hint(
            LlmType::OpenAICompatible,
            br#"{"error":"unauthorized"}"#,
            false,
            Some(&hint)
        ),
        format!("OpenAICompatible API request failed. {hint}")
    );

    // Models URL builder and first non-embedding model selection
    assert_eq!(
        build_openai_compatible_models_url("http://host:8000"),
        "http://host:8000/v1/models"
    );
    assert_eq!(
        build_openai_compatible_models_url("http://host:8000/v1/chat/completions"),
        "http://host:8000/v1/models"
    );
    assert_eq!(
        get_first_listed_model(&json!({
            "object": "list",
            "data": [{"id": "nomic-embed-text"}, {"id": "Qwen/Qwen3-8B"}]
        }))
        .as_deref(),
        Some("Qwen/Qwen3-8B")
    );
}

/// #19364: vLLM and llama.cpp name a model that they loaded from disk by its path; one of more
/// than 200 characters counted as none.
#[test]
fn a_served_model_is_taken_by_a_long_path_and_by_the_first_name_that_can_be_one() {
    let path = |length: usize| format!("/{}", "é".repeat(length - 1));
    for length in [201, 512] {
        let listed = json!({ "data": [{ "id": path(length) }] });
        assert_eq!(get_first_listed_model(&listed), Some(path(length)));
    }
    assert_eq!(get_first_listed_model(&json!([path(513)])), None);
    let entry = json!({ "id": " ", "name": path(513), "model": "qwen3:8b" });
    assert_eq!(
        get_first_listed_model(&json!({ "models": [entry] })).as_deref(),
        Some("qwen3:8b")
    );
}

#[tokio::test]
async fn live_http_client_emits_node_wordings_for_overflow_azure_oversized_and_models_list(
) -> TestResult {
    let app = Router::new()
        .route(
            "/ollama/api/chat",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    r#"{"error":"no user query found in messages"}"#,
                )
            }),
        )
        .route(
            "/azure/openai/v1/chat/completions",
            post(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    r#"{"error":{"code":"401","message":"Access denied due to invalid subscription key."}}"#,
                )
            }),
        )
        .route(
            "/compat/v1/models",
            get(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    r#"{"error":{"message":"Invalid API key"}}"#,
                )
            }),
        )
        .route(
            "/big/v1/chat/completions",
            post(|| async { (StatusCode::OK, "x".repeat(4096)) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert("llm.wording.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    let allow = AllowlistEntry::parse("llm.wording.test").ok_or("allowlist")?;
    let client = LLMClient::new()
        .with_dns(dns)
        .with_extra_allowlist(vec![allow])
        .with_max_answer_bytes(1024);

    // 1. Ollama context window overflow via real HTTP
    let ollama_cfg = LLMProviderConfig {
        llm_type: LlmType::Ollama,
        api_key: None,
        base_url: Some(format!("http://llm.wording.test:{port}/ollama")),
        model_name: Some("qwen3.8".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let overflow_err = client
        .complete(&base_request(
            ollama_cfg,
            vec![LLMMessage::user("Investigate checkout")],
        ))
        .await
        .err()
        .ok_or("expected overflow")?;
    assert!(matches!(overflow_err, LlmError::Unanswered(_)));
    assert!(overflow_err
        .to_string()
        .contains(CONTEXT_WINDOW_OVERFLOW_ERROR));
    assert!(overflow_err.to_string().contains("OLLAMA_CONTEXT_LENGTH"));

    // 2. Azure OpenAI 401 hint via real HTTP
    let azure_cfg = LLMProviderConfig {
        llm_type: LlmType::AzureOpenAI,
        api_key: Some("bad-key".to_string()),
        base_url: Some(format!("http://llm.wording.test:{port}/azure/openai/v1")),
        model_name: Some("gpt-5".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let azure_err = client
        .complete(&base_request(azure_cfg, vec![LLMMessage::user("hi")]))
        .await
        .err()
        .ok_or("expected azure 401")?;
    match &azure_err {
        LlmError::ProviderHttp {
            status,
            message,
            hint,
            ..
        } => {
            assert_eq!(*status, 401);
            assert!(hint
                .as_deref()
                .is_some_and(|h| h.contains("KEY 1 or KEY 2")));
            assert!(
                message.starts_with("Azure OpenAI API error: Azure did not accept the API key.")
            );
        }
        other => return Err(format!("expected ProviderHttp, got {other:?}").into()),
    }

    // 3. Empty Model Name /models refusal hint via real HTTP
    let compat_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAICompatible,
        api_key: None,
        base_url: Some(format!("http://llm.wording.test:{port}/compat/v1")),
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let models_err = client
        .fetch_openai_compatible_served_model(&compat_cfg, true)
        .await
        .err()
        .ok_or("expected models 401")?;
    match &models_err {
        LlmError::ProviderHttp {
            status,
            message,
            hint,
            ..
        } => {
            assert_eq!(*status, 401);
            assert_eq!(
                hint.as_deref(),
                Some("Model Name is empty, so the server was asked which models it serves, and it answered HTTP 401. Check the Base URL and the API Key, or type the name of a model it serves in Model Name.")
            );
            assert!(message.contains("Model Name is empty, so the server was asked which models it serves, and it answered HTTP 401."));
        }
        other => return Err(format!("expected ProviderHttp, got {other:?}").into()),
    }

    // 4. Oversized response wording via real HTTP
    let big_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAICompatible,
        api_key: None,
        base_url: Some(format!("http://llm.wording.test:{port}/big/v1")),
        model_name: Some("m".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let big_err = client
        .complete(&base_request(big_cfg, vec![LLMMessage::user("hi")]))
        .await
        .err()
        .ok_or("expected oversized")?;
    assert_eq!(
        big_err.to_string(),
        "OpenAICompatible API request failed: the answer was larger than 1\u{00A0}KB, so it was not read."
    );

    // 5. SSRF refusal address-free wording via real client
    let ssrf_cfg = LLMProviderConfig {
        llm_type: LlmType::OpenAI,
        api_key: Some("sk-test".to_string()),
        base_url: Some("http://localhost:8080/v1".to_string()),
        model_name: Some("gpt-5".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    let ssrf_err = client
        .complete(&base_request(ssrf_cfg, vec![LLMMessage::user("hi")]))
        .await
        .err()
        .ok_or("expected ssrf")?;
    assert_eq!(
        ssrf_err.to_string(),
        "OpenAI API request failed: the LLM provider base URL points to an address OneUptime is not allowed to connect to."
    );
    assert!(!ssrf_err.to_string().contains("localhost"));

    handle.abort();
    Ok(())
}
