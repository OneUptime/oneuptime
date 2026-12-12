//! What each provider is sent, compared with Node's request builders in
//! packages/Common/Server/Utils/LLM/LLMService.ts.

use ou_ai::*;
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn provider(llm_type: LlmType) -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type,
        api_key: Some("key".to_string()),
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

fn request(llm_type: LlmType) -> LLMCompletionRequest {
    LLMCompletionRequest {
        messages: vec![LLMMessage::user("Why is checkout slow?")],
        temperature: None,
        max_tokens: None,
        additional_params: None,
        tools: None,
        request_timeout_in_ms: None,
        request_retries: None,
        protect_request_parameters: false,
        include_provider_error_details: true,
        prompt_cache_key: None,
        llm_provider_config: provider(llm_type),
    }
}

fn params(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn body(request: &LLMCompletionRequest, adaptation: &RequestAdaptation) -> Value {
    build_provider_request_body(request, "gpt-test", adaptation)
}

fn tool_call(id: &str) -> LLMToolCall {
    LLMToolCall {
        id: id.to_string(),
        name: "search_logs".to_string(),
        arguments: params(json!({"query": "error"})).unwrap_or_default(),
        arguments_parse_error: None,
    }
}

#[test]
fn an_openai_wire_body_is_built_as_node_builds_it() -> TestResult {
    let plain = RequestAdaptation::default();

    // Temperature 0.7 unless given; turns as toOpenAIMessages writes them.
    let mut req = request(LlmType::Groq);
    req.messages = vec![
        LLMMessage::system("Be brief."),
        LLMMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_calls: Some(vec![tool_call("call_1")]),
            tool_call_id: None,
        },
        LLMMessage {
            role: MessageRole::Tool,
            content: "3 errors".to_string(),
            tool_calls: None,
            tool_call_id: None,
        },
        LLMMessage {
            role: MessageRole::Assistant,
            content: "Done.".to_string(),
            tool_calls: Some(Vec::new()),
            tool_call_id: Some("stray".to_string()),
        },
    ];
    assert_eq!(
        body(&req, &plain),
        json!({
            "model": "gpt-test",
            "temperature": 0.7,
            "messages": [
                {"role": "system", "content": "Be brief."},
                {"role": "assistant", "content": null, "tool_calls": [{
                    "id": "call_1", "type": "function",
                    "function": {"name": "search_logs", "arguments": "{\"query\":\"error\"}"}
                }]},
                {"role": "tool", "tool_call_id": "", "content": "3 errors"},
                {"role": "assistant", "content": "Done."}
            ]
        })
    );

    // Unprotected, the operator's Additional Parameters win over everything.
    let mut req = request(LlmType::OpenAI);
    req.temperature = Some(0.2);
    req.max_tokens = Some(100);
    req.prompt_cache_key = Some("conv-1".to_string());
    req.tools = Some(vec![LLMToolDefinition {
        name: "search_logs".to_string(),
        description: "Search logs".to_string(),
        input_schema: json!({"type": "object"}),
    }]);
    req.additional_params = params(json!({"model": "override", "user": "ops", "stream": true}));
    let sent = body(&req, &plain);
    assert_eq!(sent["model"], "override");
    assert_eq!(sent["user"], "ops");
    assert_eq!(sent["temperature"], 0.2);
    assert_eq!(sent["max_tokens"], 100);
    assert_eq!(sent["prompt_cache_key"], "conv-1");
    assert_eq!(sent["stream_options"], json!({"include_usage": true}));
    assert_eq!(
        sent["tools"][0]["function"]["parameters"],
        json!({"type": "object"})
    );

    // Protected, only the allowlist; one answer, streamed only if asked.
    req.protect_request_parameters = true;
    req.additional_params = params(json!({
        "model": "override", "user": "ops", "n": 3, "stream": "yes",
        "seed": 7, "max_completion_tokens": 5, "prompt_cache_key": "mine"
    }));
    let sent = body(&req, &plain);
    assert_eq!(sent["model"], "gpt-test");
    assert_eq!(sent.get("user"), None);
    assert_eq!(sent["n"], 1);
    assert_eq!(sent["stream"], false);
    assert_eq!(sent.get("stream_options"), None);
    assert_eq!(sent["seed"], 7);
    // The caller's cap, under the name the operator chose.
    assert_eq!(sent["max_completion_tokens"], 100);
    assert_eq!(sent.get("max_tokens"), None);
    // prompt_cache_key is not on the allowlist, so the caller's is sent.
    assert_eq!(sent["prompt_cache_key"], "conv-1");

    // Only OpenAI is sent a prompt cache key.
    let mut req = request(LlmType::AzureOpenAI);
    req.prompt_cache_key = Some("conv-1".to_string());
    assert_eq!(body(&req, &plain).get("prompt_cache_key"), None);
    Ok(())
}

#[test]
fn thinking_room_and_adaptation_are_applied_as_node_applies_them() -> TestResult {
    let thinking = RequestAdaptation {
        reserves_thinking_room: true,
        ..RequestAdaptation::default()
    };
    let mut req = request(LlmType::OpenAICompatible);
    req.max_tokens = Some(1000);
    assert_eq!(body(&req, &thinking)["max_tokens"], 1000 + 8192);

    // Not when reasoning is turned off, nor when the operator set the limit.
    req.additional_params = params(json!({"reasoning_effort": "none"}));
    assert_eq!(body(&req, &thinking)["max_tokens"], 1000);
    req.additional_params = params(json!({"enable_thinking": false}));
    assert_eq!(body(&req, &thinking)["max_tokens"], 1000);
    req.additional_params = params(json!({"max_tokens": 50}));
    assert_eq!(body(&req, &thinking)["max_tokens"], 50);
    // A protected provider's max_completion_tokens gets the room.
    req.protect_request_parameters = true;
    req.additional_params = params(json!({"max_completion_tokens": 50}));
    let sent = body(&req, &thinking);
    assert_eq!(sent["max_completion_tokens"], 1000 + 8192);
    assert_eq!(sent.get("max_tokens"), None);

    // The token limit under the name the model takes, rejected ones left out.
    let completion = RequestAdaptation {
        token_limit_param: TokenLimitParam::MaxCompletionTokens,
        unsupported_params: ["temperature".to_string()].into_iter().collect(),
        ..RequestAdaptation::default()
    };
    let mut req = request(LlmType::OpenAI);
    req.max_tokens = Some(10);
    let sent = body(&req, &completion);
    assert_eq!(sent["max_completion_tokens"], 10);
    assert_eq!(sent.get("max_tokens"), None);
    assert_eq!(sent.get("temperature"), None);

    let tokens = RequestAdaptation {
        token_limit_param: TokenLimitParam::MaxTokens,
        ..RequestAdaptation::default()
    };
    req.additional_params = params(json!({"max_completion_tokens": 20}));
    let sent = body(&req, &tokens);
    assert_eq!(sent["max_tokens"], 20);
    assert_eq!(sent.get("max_completion_tokens"), None);
    // A null limit is passed over, as `??` passes over it.
    req.max_tokens = None;
    req.additional_params = params(json!({"max_completion_tokens": null}));
    let sent = body(&req, &tokens);
    assert_eq!(sent.get("max_completion_tokens"), None);
    assert_eq!(sent.get("max_tokens"), None);
    Ok(())
}
