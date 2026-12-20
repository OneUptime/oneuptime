use async_trait::async_trait;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use ou_ai::*;
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_http_kit::AllowlistEntry;
use serde_json::{json, Map, Value};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use tokio::net::TcpListener;

#[derive(Debug)]
struct FailingCharger {
    fail: std::sync::atomic::AtomicBool,
    calls: AtomicU32,
}

#[async_trait]
impl AutoRechargeCharger for FailingCharger {
    async fn charge(&self, _project_id: &str, _amount_cents: i64) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            Err("card declined".to_string())
        } else {
            Ok(())
        }
    }
}

async fn start_mock_llm_server(
) -> Result<(u16, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let adapt_hits = Arc::new(AtomicU32::new(0));
    let adapt_hits_c = Arc::clone(&adapt_hits);
    let anthropic_hits = Arc::new(AtomicU32::new(0));
    let anthropic_hits_c = Arc::clone(&anthropic_hits);

    let app = Router::new()
        // 1. OpenAI (normal + malformed tool call JSON + prompt_cache_key)
        .route(
            "/openai/chat/completions",
            post(|headers: HeaderMap, Json(body): Json<Value>| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if !auth.starts_with("Bearer ") {
                    return (StatusCode::UNAUTHORIZED, "missing bearer").into_response();
                }
                let has_cache_key = body.get("prompt_cache_key").is_some();
                Json(json!({
                    "model": body.get("model").and_then(Value::as_str).unwrap_or("gpt-4o-mini"),
                    "choices": [{
                        "index": 0,
                        "finish_reason": "tool_calls",
                        "message": {
                            "role": "assistant",
                            "content": format!("<think>checking cache={has_cache_key}</think>Calling tool."),
                            "tool_calls": [
                                {
                                    "id": "call_good",
                                    "type": "function",
                                    "function": { "name": "search_logs", "arguments": "{\"query\":\"error\"}" }
                                },
                                {
                                    "id": "call_bad_json",
                                    "type": "function",
                                    "function": { "name": "search_logs", "arguments": "{broken json" }
                                }
                            ]
                        }
                    }],
                    "usage": {
                        "prompt_tokens": 120,
                        "completion_tokens": 30,
                        "total_tokens": 150,
                        "prompt_tokens_details": { "cached_tokens": 40, "cache_write_tokens": 10 }
                    }
                }))
                .into_response()
            }),
        )
        // 2. Azure OpenAI (400 adaptation: max_tokens -> max_completion_tokens & strip temperature)
        .route(
            "/azure/openai/deployments/{deployment}/chat/completions",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let c = Arc::clone(&adapt_hits_c);
                async move {
                    if headers.get("api-key").is_none() {
                        return (StatusCode::UNAUTHORIZED, "missing api-key").into_response();
                    }
                    let attempt = c.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 && body.get("max_tokens").is_some() {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {
                                "message": "Unsupported parameter: 'max_tokens' is not supported with this model. Use 'max_completion_tokens' instead.",
                                "type": "invalid_request_error",
                                "param": "max_tokens",
                                "code": "unsupported_parameter"
                            }})),
                        )
                            .into_response();
                    }
                    if body.get("temperature").is_some() {
                        return (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"error": {
                                "message": "Unsupported value: 'temperature' does not support 0.5 with this model. Only the default (1) value is supported.",
                                "type": "invalid_request_error",
                                "param": "temperature",
                                "code": "unsupported_value"
                            }})),
                        )
                            .into_response();
                    }
                    Json(json!({
                        "model": "azure-gpt",
                        "choices": [{
                            "index": 0,
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": "azure-ok" }
                        }],
                        "usage": { "prompt_tokens": 20, "completion_tokens": 5, "total_tokens": 25 }
                    }))
                    .into_response()
                }
            }),
        )
        // 3. Anthropic (a refused cache_control steps down to ToolsAndSystem; a thinking block teaches the thinking room; cached usage)
        .route(
            "/anthropic/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let c = Arc::clone(&anthropic_hits_c);
                async move {
                    if headers.get("x-api-key").is_none() || headers.get("anthropic-version").is_none() {
                        return (StatusCode::UNAUTHORIZED, "missing anthropic headers").into_response();
                    }
                    let hit = c.fetch_add(1, Ordering::SeqCst);
                    if hit == 0 {
                        return (
                            StatusCode::BAD_REQUEST,
                            "messages.0.content.0.cache_control: Extra inputs are not permitted",
                        )
                            .into_response();
                    }
                    let max_tok = body.get("max_tokens").and_then(Value::as_u64).unwrap_or(0);
                    Json(json!({
                        "model": "claude-3-7-sonnet",
                        "stop_reason": "max_tokens",
                        "content": [
                            { "type": "thinking", "thinking": "step by step" },
                            { "type": "text", "text": format!("anthropic-max={max_tok}") },
                            { "type": "tool_use", "id": "tu_1", "name": "query_metrics", "input": { "metric": "cpu" } }
                        ],
                        "usage": {
                            "input_tokens": 50,
                            "cache_read_input_tokens": 100,
                            "cache_creation_input_tokens": 25,
                            "output_tokens": 40
                        }
                    }))
                    .into_response()
                }
            }),
        )
        // 4. Groq
        .route(
            "/groq/chat/completions",
            post(|| async {
                Json(json!({
                    "model": "llama-3.3-70b",
                    "choices": [{
                        "index": 0,
                        "finish_reason": "stop",
                        "message": { "role": "assistant", "content": "reasoning first</think>groq-final" }
                    }],
                    "usage": { "prompt_tokens": 10, "completion_tokens": 4, "total_tokens": 14 }
                }))
            }),
        )
        // 5. Mistral (array thinking parts)
        .route(
            "/mistral/chat/completions",
            post(|| async {
                Json(json!({
                    "model": "magistral-medium",
                    "choices": [{
                        "index": 0,
                        "finish_reason": "stop",
                        "message": {
                            "role": "assistant",
                            "content": [
                                { "type": "thinking", "thinking": [{ "type": "text", "text": "mistral-thought" }] },
                                { "type": "text", "text": "mistral-answer" }
                            ]
                        }
                    }],
                    "usage": { "prompt_tokens": 15, "completion_tokens": 5, "total_tokens": 20 }
                }))
            }),
        )
        // 6. Ollama (/api/chat)
        .route(
            "/ollama/api/chat",
            post(|| async {
                Json(json!({
                    "model": "qwen3:8b",
                    "done_reason": "length",
                    "message": {
                        "role": "assistant",
                        "thinking": "ollama-internal-thought",
                        "content": "ollama-answer"
                    },
                    "prompt_eval_count": 30,
                    "eval_count": 12
                }))
            }),
        )
        // 7. OpenAI-Compatible SSE Streaming-Only Gateway
        .route(
            "/compat/chat/completions",
            post(|| async {
                let sse = concat!(
                    ": keepalive comment\n\n",
                    "data: {\"model\":\"qwen3-32b\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"stream-thought\"}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"</th\"}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ink>stream-answer\"}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"tc_0\",\"function\":{\"name\":\"search_logs\",\"arguments\":\"{\\\"q\\\":\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"err\\\"}\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":130,\"id\":\"tc_over\",\"function\":{\"name\":\"ignored\",\"arguments\":\"{}\"}}]}}]}\n\n",
                    "data: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                    "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":11,\"completion_tokens\":7,\"total_tokens\":18}}\n\n",
                    "data: [DONE]\n\n"
                );
                (StatusCode::OK, [(header::CONTENT_TYPE, "text/event-stream")], sse)
            }),
        )
        // Error scrubbing, redirect refusal, and oversized answer tests
        .route(
            "/redirect/chat/completions",
            post(|| async { (StatusCode::FOUND, [(header::LOCATION, "/openai/chat/completions")], "") }),
        )
        .route(
            "/error500/chat/completions",
            post(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "upstream failed connecting to 10.42.0.15:8000 at vllm.ai.svc.cluster.local with secret prompt",
                )
            }),
        )
        .route(
            "/oversized/chat/completions",
            post(|| async { "X".repeat(4096) }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((port, handle))
}

#[tokio::test]
async fn all_seven_llm_providers_streaming_adaptation_and_ssrf_guards(
) -> Result<(), Box<dyn std::error::Error>> {
    let (port, handle) = start_mock_llm_server().await?;
    let dns = Arc::new(StaticDnsLookup::new());
    dns.insert("mock-llm.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    dns.insert(
        "cluster-vllm.local",
        vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 42))],
    );
    dns.insert(
        "imds.evil",
        vec![IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))],
    );
    dns.insert("loopback.evil", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
    dns.insert(
        "public.ok",
        vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
    );

    let client = LLMClient::new()
        .with_dns(dns.clone())
        .with_extra_allowlist(vec![AllowlistEntry::ExactHost("mock-llm.test".to_string())])
        .with_max_answer_bytes(2048);

    // 1. OpenAI (preserves arguments_parse_error on malformed JSON)
    let openai_req = LLMCompletionRequest {
        messages: vec![LLMMessage::system("sys"), LLMMessage::user("hi")],
        temperature: Some(0.3),
        max_tokens: Some(256),
        additional_params: Some(Map::from_iter([("seed".to_string(), json!(42))])),
        tools: Some(vec![LLMToolDefinition {
            name: "search_logs".to_string(),
            description: "search".to_string(),
            input_schema: json!({"type": "object"}),
        }]),
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: true,
        include_provider_error_details: true,
        prompt_cache_key: Some("cache-key-1".to_string()),
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("sk-test-123".to_string()),
            base_url: Some(format!("http://mock-llm.test:{port}/openai")),
            model_name: Some("gpt-4o".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
    };
    let openai_resp = client.complete(&openai_req).await?;
    assert_eq!(openai_resp.content, "Calling tool.");
    assert_eq!(openai_resp.stop_reason, Some(StopReason::ToolUse));
    let calls = openai_resp.tool_calls.ok_or("expected tool calls")?;
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].arguments.get("query"), Some(&json!("error")));
    assert!(calls[0].arguments_parse_error.is_none());
    assert!(calls[1].arguments_parse_error.is_some());
    assert!(calls[1].arguments.is_empty());
    let usage = openai_resp.usage.ok_or("expected usage")?;
    assert_eq!(usage.prompt_tokens, 120);
    assert_eq!(usage.cached_input_tokens, Some(40));
    assert_eq!(usage.cache_creation_tokens, Some(10));

    // 2. AzureOpenAI (400 RequestAdaptation switches max_tokens -> max_completion_tokens & strips temperature)
    let azure_req = LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: Some(0.5),
        max_tokens: Some(500),
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::AzureOpenAI,
            api_key: Some("az-key".to_string()),
            base_url: Some(format!(
                "http://mock-llm.test:{port}/azure/openai/deployments/gpt-deploy"
            )),
            model_name: Some("gpt-deploy".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: Some("2024-10-21".to_string()),
        },
    };
    let azure_resp = client.complete(&azure_req).await?;
    assert_eq!(azure_resp.content, "azure-ok");
    let az_base = azure_req
        .llm_provider_config
        .base_url
        .clone()
        .unwrap_or_default();
    let learned = client
        .adaptations()
        .get_or_init(LlmType::AzureOpenAI, &az_base, "gpt-deploy");
    assert_eq!(
        learned.token_limit_param,
        TokenLimitParam::MaxCompletionTokens
    );
    assert!(learned.unsupported_params.contains("temperature"));

    // 3. Anthropic (cache_control step-down + thinking token reserve + cached input token accounting)
    let anth_req = LLMCompletionRequest {
        messages: vec![
            LLMMessage::system("be concise"),
            LLMMessage::user("check metrics"),
            LLMMessage::assistant(
                "calling",
                Some(vec![LLMToolCall {
                    id: "tu_0".to_string(),
                    name: "query_metrics".to_string(),
                    arguments: Map::new(),
                    arguments_parse_error: None,
                }]),
            ),
            LLMMessage::tool("tu_0", "cpu=95%"),
        ],
        temperature: Some(0.2),
        max_tokens: Some(1000),
        additional_params: None,
        tools: Some(vec![LLMToolDefinition {
            name: "query_metrics".to_string(),
            description: "metrics".to_string(),
            input_schema: json!({"type": "object"}),
        }]),
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::Anthropic,
            api_key: Some("anth-key".to_string()),
            base_url: Some(format!("http://mock-llm.test:{port}/anthropic")),
            model_name: Some("claude-3-7-sonnet".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
    };
    let anth_resp = client.complete(&anth_req).await?;
    assert_eq!(anth_resp.content, "anthropic-max=1000");
    // The answer had a thinking block in it: the model is given room to think from now on.
    let again = client.complete(&anth_req).await?;
    assert_eq!(
        again.content,
        format!("anthropic-max={}", 1000 + THINKING_ROOM_TOKENS)
    );
    assert_eq!(anth_resp.stop_reason, Some(StopReason::Length));
    assert_eq!(
        anth_resp.reasoning.as_ref().map(|r| r.text.as_str()),
        Some("step by step")
    );
    let anth_usage = anth_resp.usage.ok_or("anthropic usage")?;
    assert_eq!(anth_usage.prompt_tokens, 50 + 100 + 25);
    assert_eq!(anth_usage.cached_input_tokens, Some(100));
    assert_eq!(anth_usage.cache_creation_tokens, Some(25));
    assert_eq!(anth_usage.total_tokens, 215);

    // 4. Groq (template-opened </think> stripped)
    let groq_req = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::Groq,
            api_key: Some("gsk-123".to_string()),
            base_url: Some(format!("http://mock-llm.test:{port}/groq")),
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    let groq_resp = client.complete(&groq_req).await?;
    assert_eq!(groq_resp.content, "groq-final");
    assert_eq!(
        groq_resp
            .reasoning
            .as_ref()
            .map(|r| r.started_inside_reasoning),
        Some(true)
    );

    // 5. Mistral (array thinking parts)
    let mistral_req = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::Mistral,
            api_key: Some("mst-123".to_string()),
            base_url: Some(format!("http://mock-llm.test:{port}/mistral")),
            model_name: Some("magistral-medium".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    let mistral_resp = client.complete(&mistral_req).await?;
    assert_eq!(mistral_resp.content, "mistral-answer");
    assert_eq!(
        mistral_resp.reasoning.as_ref().map(|r| r.text.as_str()),
        Some("mistral-thought")
    );

    // 6. Ollama (native thinking field + length stop + 300s default timeout)
    let ollama_cfg = LLMProviderConfig {
        llm_type: LlmType::Ollama,
        api_key: None,
        base_url: Some(format!("http://mock-llm.test:{port}/ollama")),
        model_name: Some("qwen3:8b".to_string()),
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    };
    assert_eq!(
        ollama_cfg.effective_timeout(None).as_secs(),
        OLLAMA_DEFAULT_TIMEOUT_SECS
    );
    let ollama_req = LLMCompletionRequest {
        llm_provider_config: ollama_cfg,
        ..azure_req.clone()
    };
    let ollama_resp = client.complete(&ollama_req).await?;
    assert_eq!(ollama_resp.content, "ollama-answer");
    assert_eq!(ollama_resp.stop_reason, Some(StopReason::Length));
    assert_eq!(
        ollama_resp.reasoning.as_ref().map(|r| r.text.as_str()),
        Some("ollama-internal-thought")
    );

    // 7. OpenAI-Compatible SSE streaming-only gateway (split </think>, 128-tool cap, usage, [DONE])
    let compat_req = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some(format!("http://mock-llm.test:{port}/compat")),
            model_name: Some("qwen3-32b".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: Some(9999), // clamped to 3600
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    assert_eq!(
        compat_req
            .llm_provider_config
            .effective_timeout(None)
            .as_secs(),
        MAX_PROVIDER_TIMEOUT_SECS
    );
    // A request's own timeout wins as it is (Node's buildRequestPolicy).
    assert_eq!(
        compat_req
            .llm_provider_config
            .effective_timeout(Some(100))
            .as_millis(),
        100
    );
    let compat_resp = client.complete(&compat_req).await?;
    assert_eq!(compat_resp.content, "stream-answer");
    assert_eq!(compat_resp.tool_calls.as_ref().map(Vec::len), Some(1));
    assert_eq!(compat_resp.usage.as_ref().map(|u| u.total_tokens), Some(18));

    // Redirect refused, oversized answer refused, error scrubbing & include_provider_error_details=false
    let redir_req = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some(format!("http://mock-llm.test:{port}/redirect")),
            // Named: a blank Model Name would ask the server for its list first.
            model_name: Some("qwen3-32b".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    assert!(matches!(
        client.complete(&redir_req).await,
        Err(LlmError::RedirectRefused(302))
    ));

    let big_req = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some(format!("http://mock-llm.test:{port}/oversized")),
            // Named: a blank Model Name would ask the server for its list first.
            model_name: Some("qwen3-32b".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    assert!(matches!(
        client.complete(&big_req).await,
        Err(LlmError::AnswerTooLarge { .. })
    ));

    let mut err_req = LLMCompletionRequest {
        include_provider_error_details: true,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some(format!("http://mock-llm.test:{port}/error500")),
            // Named: a blank Model Name would ask the server for its list first.
            model_name: Some("qwen3-32b".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    let scrubbed = client
        .complete(&err_req)
        .await
        .err()
        .ok_or("expected 500")?;
    assert!(!scrubbed.to_string().contains("10.42.0.15"));
    assert!(!scrubbed.to_string().contains("svc.cluster.local"));
    assert!(scrubbed.to_string().contains("[redacted-address]"));
    let provider_message = |error: &LlmError| match error {
        LlmError::ProviderHttp {
            provider_message, ..
        } => Some(provider_message.clone()),
        _ => None,
    };
    assert_eq!(
        provider_message(&scrubbed).as_deref(),
        Some("upstream failed connecting to [redacted-address] at [redacted-address] with secret prompt")
    );

    err_req.include_provider_error_details = false;
    let withheld = client
        .complete(&err_req)
        .await
        .err()
        .ok_or("expected 500")?;
    assert!(!withheld.to_string().contains("secret prompt"));
    assert!(withheld.to_string().ends_with(
        ": OpenAICompatible API request failed. Review the provider configuration and try again."
    ));
    assert_eq!(provider_message(&withheld).as_deref(), Some(""));

    // SSRF Policy: isGlobalProvider=true allows RFC1918 ClusterIP while STILL blocking loopback/link-local/IMDS
    let global_policy = build_llm_ssrf_policy(true, Vec::new());
    let project_policy = build_llm_ssrf_policy(false, Vec::new());
    assert!(global_policy
        .validate_url_and_ips(
            "http://vllm.local/v1",
            &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 12))]
        )
        .is_ok());
    assert!(project_policy
        .validate_url_and_ips(
            "http://vllm.local/v1",
            &[IpAddr::V4(Ipv4Addr::new(10, 0, 0, 12))]
        )
        .is_err());
    for forbidden in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        "fe80::1".parse()?,
        "fd00:ec2::254".parse()?,
        "fd20:ce::254".parse()?,
    ] {
        assert!(global_policy
            .validate_url_and_ips("http://evil.example/v1", &[forbidden])
            .is_err());
        assert!(project_policy
            .validate_url_and_ips("http://evil.example/v1", &[forbidden])
            .is_err());
    }
    assert!(global_policy
        .validate_url_and_ips("http://localhost/v1", &[IpAddr::V4(Ipv4Addr::LOCALHOST)])
        .is_err());
    assert!(global_policy
        .validate_url_and_ips(
            "http://metadata.google.internal/",
            &[IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254))]
        )
        .is_err());

    // Live client SSRF refusal for project provider hitting RFC1918 & global provider hitting IMDS
    let proj_rfc1918 = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some("http://cluster-vllm.local/v1".to_string()),
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req.clone()
    };
    assert!(matches!(
        client.complete(&proj_rfc1918).await,
        Err(LlmError::SsrfBlocked(_))
    ));
    let global_imds = LLMCompletionRequest {
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAICompatible,
            api_key: None,
            base_url: Some("http://imds.evil/v1".to_string()),
            model_name: None,
            is_global_provider: true,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
        ..azure_req
    };
    assert!(matches!(
        client.complete(&global_imds).await,
        Err(LlmError::SsrfBlocked(_))
    ));

    handle.abort();
    Ok(())
}

#[test]
fn model_reasoning_sse_stream_and_adaptation_edge_cases() -> Result<(), Box<dyn std::error::Error>>
{
    // ModelReasoning: all wrappers, code fences, inline backticks, escaped tags, unclosed blocks
    assert_eq!(ModelReasoning::remove_from(""), "");
    assert_eq!(
        ModelReasoning::remove_from("Plain answer."),
        "Plain answer."
    );
    assert_eq!(
        ModelReasoning::remove_from("<THINK>a</THINK><thought>b</thought>Final"),
        "Final"
    );
    assert_eq!(
        ModelReasoning::remove_from("[THINK]magistral[/THINK]Done"),
        "Done"
    );
    assert_eq!(
        ModelReasoning::remove_from("[Think](https://example.com) link"),
        "[Think](https://example.com) link"
    );
    let unclosed = ModelReasoning::read("<think>cut off mid thought");
    assert!(unclosed.ended_inside_reasoning);
    assert_eq!(unclosed.answer, "");
    assert_eq!(unclosed.reasoning, "cut off mid thought");

    // Tags inside code fence, indented code, inline backticks, or escaped are NOT stripped
    let in_code = "Here is an example:\n```\n</think>\n```\nStill text.";
    assert_eq!(ModelReasoning::remove_from(in_code), in_code);
    let inline = "Mentioning `</think>` in inline code.";
    assert_eq!(ModelReasoning::remove_from(inline), inline);
    let escaped = r"Literal \</think> escaped.";
    assert_eq!(ModelReasoning::remove_from(escaped), escaped);
    let indented = "    <think>indented example</think>";
    assert_eq!(ModelReasoning::remove_from(indented), indented);
    let mid_block = "Answer mentions <think>tag</think> in middle.";
    assert_eq!(ModelReasoning::remove_from(mid_block), mid_block);

    // LLMStreamedAnswer error chunk, Mistral array delta, unindexed tool calls, non-SSE
    assert!(LLMStreamedAnswer::read("not a stream").is_none());
    let err_sse = "data: {\"error\":{\"message\":\"rate limited\"}}\n\n";
    let err_read = LLMStreamedAnswer::read(err_sse).ok_or("expected stream error")?;
    assert_eq!(err_read.error_message.as_deref(), Some("rate limited"));

    let mistral_sse = concat!(
        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":[{\"type\":\"thinking\",\"thinking\":\"hmm\"},{\"type\":\"text\",\"text\":\"ok\"}],\"tool_calls\":[{\"id\":\"u1\",\"function\":{\"name\":\"fn1\",\"arguments\":{\"k\":1}}}]}}]}\n\n",
        "data: [DONE]\n"
    );
    let m_read = LLMStreamedAnswer::read(mistral_sse).ok_or("mistral sse")?;
    assert_eq!(m_read.body["choices"][0]["message"]["content"], json!("ok"));
    assert_eq!(
        m_read.body["choices"][0]["message"]["reasoning_content"],
        json!("hmm")
    );

    // RequestAdaptation heuristics & step-downs
    let adapt = RequestAdaptation::for_model(LlmType::OpenAI, "o3-mini");
    assert_eq!(
        adapt.token_limit_param,
        TokenLimitParam::MaxCompletionTokens
    );
    assert!(adapt.unsupported_params.is_empty());
    let refused = br#"{"error":{"message":"Unrecognized request argument supplied: max_completion_tokens","param":null,"code":null}}"#;
    let mut attempted = AttemptedTokenLimitParams::default();
    attempted.record(&json!({"max_completion_tokens": 1}));
    let adapt = request_adaptation_for_error(400, refused, &adapt, attempted, &json!({}))
        .ok_or("max_tokens again")?;
    assert_eq!(adapt.token_limit_param, TokenLimitParam::MaxTokens);

    let anth = RequestAdaptation::for_model(LlmType::Anthropic, "claude-sonnet-5-5");
    assert!(anth.reserves_thinking_room);
    assert_eq!(
        anth.anthropic_prompt_cache,
        AnthropicPromptCache::Conversation
    );
    let marked = json!({
        "system": [{"type": "text", "text": "s", "cache_control": {"type": "ephemeral"}}],
        "messages": [{"role": "user", "content": [{"type": "text", "text": "q", "cache_control": {"type": "ephemeral"}}]}]
    });
    let refused = br#"{"type":"error","error":{"type":"invalid_request_error","message":"messages.0.content.0.cache_control: Extra inputs are not permitted"}}"#;
    let anth = anthropic_adaptation_for_error(400, refused, &anth, &marked).ok_or("step down")?;
    assert_eq!(
        anth.anthropic_prompt_cache,
        AnthropicPromptCache::ToolsAndSystem
    );
    let anth = anthropic_adaptation_for_error(422, refused, &anth, &marked).ok_or("none")?;
    assert_eq!(anth.anthropic_prompt_cache, AnthropicPromptCache::Off);
    assert_eq!(
        anthropic_adaptation_for_error(400, refused, &anth, &marked),
        None
    );

    // Interactive helper & parse_tool_arguments edge cases
    let req = LLMCompletionRequest {
        messages: vec![LLMMessage::user("hi")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: Some(3),
        protect_request_parameters: false,
        include_provider_error_details: false,
        prompt_cache_key: None,
        llm_provider_config: LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("k".to_string()),
            base_url: None,
            model_name: None,
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        },
    }
    .into_interactive();
    assert_eq!(
        req.request_timeout_in_ms,
        Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS)
    );
    assert_eq!(req.request_retries, Some(0));

    let (m_empty, e_empty) = parse_tool_arguments(Some(&json!("")));
    assert!(m_empty.is_empty() && e_empty.is_none());
    let (_, e_arr) = parse_tool_arguments(Some(&json!("[1,2]")));
    assert!(e_arr.is_some());
    let (_, e_num) = parse_tool_arguments(Some(&json!(42)));
    assert!(e_num.is_some());

    Ok(())
}

#[tokio::test]
async fn governance_billing_limits_loop_pager_redaction_and_privacy(
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Kill switch, atomic balance deduction, locked auto-recharge & 1h backoff
    let cache = Arc::new(LocalCacheBackend::new(100));
    let lock: Arc<dyn DistributedLock> = cache;
    let charger = Arc::new(FailingCharger {
        fail: std::sync::atomic::AtomicBool::new(true),
        calls: AtomicU32::new(0),
    });
    let billing = AIBillingService::new(lock, charger.clone());
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("t0")?;

    let mut disabled_proj = ProjectBillingState::enabled("p-off", 1000);
    disabled_proj.enable_ai = false;
    billing.upsert_project(disabled_proj);
    let err = billing
        .ensure_can_run("p-off", 10, t0)
        .await
        .err()
        .ok_or("expected err")?;
    assert_eq!(err.to_string(), AI_DISABLED_MESSAGE);
    assert_eq!(
        billing.deduct_balance_atomic("p-off", 5),
        Err(GovernanceError::AiDisabled)
    );

    let mut p_auto = ProjectBillingState::enabled("p-auto", 100);
    p_auto.auto_recharge_enabled = true;
    p_auto.auto_recharge_when_below_cents = 200;
    p_auto.auto_recharge_amount_cents = 1000;
    billing.upsert_project(p_auto);

    // Fails payment and sets 1h backoff
    let fail_err = billing
        .ensure_can_run("p-auto", 500, t0)
        .await
        .err()
        .ok_or("expected err")?;
    assert_eq!(fail_err.to_string(), AI_AUTO_RECHARGE_FAILED_MESSAGE);
    assert_eq!(charger.calls.load(Ordering::SeqCst), 1);

    // Within 1h backoff: does NOT call charger again
    let _ = billing
        .ensure_can_run("p-auto", 500, t0 + ChronoDuration::minutes(30))
        .await;
    assert_eq!(charger.calls.load(Ordering::SeqCst), 1);

    // After 1h backoff with working card: recharges automatically!
    charger.fail.store(false, Ordering::SeqCst);
    let ok_state = billing
        .ensure_can_run(
            "p-auto",
            500,
            t0 + ChronoDuration::seconds(AUTO_RECHARGE_FAILURE_BACKOFF_SECS + 1),
        )
        .await?;
    assert_eq!(ok_state.balance_usd_cents, 1100);
    assert_eq!(billing.deduct_balance_atomic("p-auto", 300)?, 800);
    let recharged = billing.manual_recharge("p-auto", 200)?;
    assert_eq!(recharged.balance_usd_cents, 1000);

    // Project with auto-recharge off
    billing.upsert_project(ProjectBillingState::enabled("p-no-auto", 0));
    let no_auto = billing
        .ensure_can_run("p-no-auto", 10, t0)
        .await
        .err()
        .ok_or("expected insufficient")?;
    assert_eq!(no_auto.to_string(), AI_BALANCE_INSUFFICIENT_MESSAGE);

    // 2. Stable feature ledger + legacy 6 Sentinel names + UTC-midnight AiDailyUsageCounter
    assert_eq!(LEGACY_AUTONOMOUS_AI_FEATURES.len(), 6);
    for legacy in LEGACY_AUTONOMOUS_AI_FEATURES {
        assert!(is_autonomous_ai_feature(legacy));
    }
    assert!(!is_autonomous_ai_feature("Ask AI Chat"));
    assert_eq!(
        get_daily_usage_lanes(AI_INCIDENT_INVESTIGATION_FEATURE, Some("inc-1"), None),
        vec![AiDailyUsageLane::Incident]
    );
    assert_eq!(
        get_daily_usage_lanes("Sentinel Alert Investigation", None, None),
        vec![AiDailyUsageLane::Alert]
    );
    assert!(
        get_daily_usage_lanes(AI_INCIDENT_INVESTIGATION_FEATURE, Some("i"), Some("a")).is_empty()
    );

    let counter = AiDailyUsageCounter::new();
    counter.set_limits(
        "p-1",
        DailyUsageLimits {
            incident_daily_token_limit: Some(100),
            alert_daily_token_limit: Some(50),
            project_daily_token_limit: Some(200),
        },
    );
    let day1 = Utc
        .with_ymd_and_hms(2026, 6, 1, 23, 59, 0)
        .single()
        .ok_or("d1")?;
    let day2 = Utc
        .with_ymd_and_hms(2026, 6, 2, 0, 1, 0)
        .single()
        .ok_or("d2")?;
    counter.record("p-1", &[AiDailyUsageLane::Incident], 100, day1);
    assert!(matches!(
        counter.check_budget("p-1", &[AiDailyUsageLane::Incident], day1),
        Err(GovernanceError::DailyLimitExceeded {
            lane: AiDailyUsageLane::Incident,
            ..
        })
    ));
    // Resets automatically at UTC midnight!
    assert!(counter
        .check_budget("p-1", &[AiDailyUsageLane::Incident], day2)
        .is_ok());
    assert_eq!(counter.snapshot("p-1", day2).incident_tokens, 0);

    // 4. ToolOutputPager (40,000 default + negative offsets + LRU eviction + truncation marker)
    assert!(has_agent_truncation_marker(
        "logs... [output truncated: stdout cut at 50KB]"
    ));
    assert!(!has_agent_truncation_marker("complete output"));
    let pager = ToolOutputPager::with_bounds(10, 25);
    assert!(!pager.paginate("small", "hello", None).is_paged);
    let p1 = pager.paginate("big1", "0123456789abcdefghij", Some("stderr at end"));
    assert!(p1.is_paged);
    let id1 = p1.output_id.ok_or("out-1")?;
    let tail = pager.read(&id1, Some(-5), Some(5))?;
    assert_eq!(tail.text, "fghij");
    assert!(!tail.has_more);
    let exec_page = pager.execute_read(&Map::from_iter([
        ("outputId".to_string(), json!(id1)),
        ("offset".to_string(), json!(10)),
        ("length".to_string(), json!(5)),
    ]))?;
    assert!(exec_page.contains("abcde") && exec_page.contains("offset=15"));
    // Trigger LRU eviction of out-1
    let p2 = pager.paginate("big2", "zzzzzzzzzzzzzzzzzzzz", None);
    assert!(p2.is_paged);
    assert!(pager.read("out-1", None, None).is_err());

    // 5. AgentLoopDetector (cyrb53 + 3 identical fail stop + 3 nudge + 5 stop + forget_results)
    assert_eq!(
        canonical_arguments(&json!({"b": 1, "a": 2})),
        canonical_arguments(&json!("{ \"a\": 2, \"b\": 1 }"))
    );
    assert_eq!(canonical_arguments(&json!("raw text")), "raw text");
    assert_eq!(fingerprint_text("hello"), fingerprint_text("hello"));

    let mut det_fail = AgentLoopDetector::new();
    let failing = AgentLoopToolCall {
        name: "search_logs".to_string(),
        arguments: json!({"q": "x"}),
        output: "timeout".to_string(),
        is_error: true,
    };
    assert_eq!(
        det_fail.record_round(std::slice::from_ref(&failing)),
        AgentLoopVerdict::Continue
    );
    assert_eq!(
        det_fail.record_round(std::slice::from_ref(&failing)),
        AgentLoopVerdict::Continue
    );
    assert_eq!(det_fail.record_round(&[failing]), AgentLoopVerdict::Stop);
    assert!(det_fail
        .describe_stop()
        .contains("failed the same way 3 times"));

    let mut det_np = AgentLoopDetector::new();
    let same_ok = AgentLoopToolCall {
        name: "query_monitors".to_string(),
        arguments: json!({}),
        output: "[]".to_string(),
        is_error: false,
    };
    let key = agent_loop_result_key(&same_ok);
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Continue
    ); // progress
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Continue
    ); // np 1
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Continue
    ); // np 2
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Nudge
    ); // np 3 -> nudge
    assert!(det_np.get_nudge_instruction().contains("3 rounds"));
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Continue
    ); // np 4
    assert_eq!(
        det_np.record_round(std::slice::from_ref(&same_ok)),
        AgentLoopVerdict::Stop
    ); // np 5 -> stop
    assert_eq!(det_np.rounds_without_progress(), 5);
    assert!(det_np.describe_stop().contains("5 rounds"));

    det_np.forget_results([key.as_str()]);
    assert_eq!(det_np.record_round(&[same_ok]), AgentLoopVerdict::Continue);
    assert_eq!(det_np.rounds_without_progress(), 0);

    // 6. UntrustedText + ToolResultSerializer::redact_and_omit_embedded_data + fenced <memory-reference>
    let dirty = &format!(
        "{}{}{}{}{}{}{}",
        "line1\npassword=hunter2 AKIAIOSFODNN7EXAMPLE ",
        format_args!("ghp_1234567890{} ", "abcdefghij".repeat(3)),
        "Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.abcdefghijklmnop ",
        "alice@example.com 8.8.8.8 10.0.0.12 127.0.0.1 ",
        "SSN 536-22-8731 card 4532-0151-1283-0366 ",
        "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg== ",
        "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----"
    );
    let red =
        ToolResultSerializer::redact_and_omit_embedded_data(dirty, RedactionOptions::default());
    assert!(red.redaction_count >= 8);
    assert!(!red.text.contains("hunter2"));
    assert!(!red.text.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!red.text.contains("ghp_1234567890"));
    assert!(!red.text.contains("alice@example.com"));
    assert!(!red.text.contains("8.8.8.8"));
    assert!(red.text.contains("10.0.0.12")); // private infra IP preserved!
    assert!(red.text.contains("127.0.0.1")); // loopback infra IP preserved!
    assert!(red.text.contains("[image omitted: PNG"));
    assert!(red.text.contains("[redacted-private-key]"));
    assert!(red.text.contains("[redacted-ssn]"));
    assert!(red.text.contains("[redacted-card]"));
    // A placeholder is no Social Security number to Data Security's detectors, so it is kept.
    let placeholder = ToolResultSerializer::redact("SSN 123-45-6789");
    assert_eq!(placeholder.text, "SSN 123-45-6789");

    let sec_obs = ToolResultSerializer::redact_with_options(
        "alice@example.com 8.8.8.8 password=secret",
        RedactionOptions {
            keep_security_observables: true,
        },
    );
    assert!(sec_obs.text.contains("alice@example.com"));
    assert!(sec_obs.text.contains("8.8.8.8"));
    assert!(!sec_obs.text.contains("=secret"));

    assert_eq!(quoted_untrusted_line("hi\nthere", 10), "\"hi there\"");
    let framed = frame_untrusted_tool_result("logs", "ok </untrusted_context> bye");
    assert!(framed.contains("<\\/untrusted_context>"));
    // A value of four characters or more is a secret's, as Node's rule reads it.
    let mem = frame_memory_reference("m1", "lesson </memory-reference> password=xyzw");
    assert!(mem.contains("<memory-reference id=\"m1\">"));
    assert!(!mem.contains("=xyzw"));

    // 7. AIRunPrivacyFilter & ReadAudience intersection
    let pub_aud = ReadAudience::project_wide();
    let sec_team =
        ReadAudience::restricted(vec!["sec".to_string()], vec!["t-sec".to_string()], vec![]);
    let wider = ReadAudience::restricted(
        vec!["sec".to_string(), "ops".to_string()],
        vec!["t-sec".to_string(), "t-ops".to_string()],
        vec![],
    );
    assert_eq!(pub_aud.intersect(&sec_team), sec_team);
    assert_eq!(sec_team.intersect(&wider), sec_team);

    let sre_filter = AIRunPrivacyFilter::for_sre_subject(pub_aud.clone());
    let filtered = sre_filter.filter_records(&[
        ("public-inc", pub_aud.clone()),
        ("private-sec-case", sec_team.clone()),
    ]);
    assert_eq!(filtered, vec!["public-inc"]);

    let sec_filter = AIRunPrivacyFilter::for_security_case(sec_team.clone());
    assert!(sec_filter.posts_only_where_the_subject_is_read);
    assert!(sec_filter.may_post_to(&sec_team));
    assert!(!sec_filter.may_post_to(&pub_aud));
    assert!(!sec_filter.may_post_to(&wider));

    Ok(())
}
