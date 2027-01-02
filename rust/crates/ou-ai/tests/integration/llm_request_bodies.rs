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
        project_id: None,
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

// What a call used counts toward the project's daily limits and its AI credits, and a streamed answer
// only says it when it is asked to.
#[test]
fn a_streamed_answer_is_always_asked_what_it_used() {
    let asked = json!({"include_usage": true});
    for (additional, stream_options) in [
        (json!({"stream": true}), Some(&asked)),
        (
            json!({"stream": true, "stream_options": {"include_usage": false}}),
            Some(&asked),
        ),
        (json!({"stream": true, "stream_options": {}}), Some(&asked)),
        (
            json!({"stream": true, "stream_options": null}),
            Some(&asked),
        ),
        (
            json!({"stream": true, "stream_options": {"include_obfuscation": false}}),
            Some(&asked),
        ),
        // A server written in Python reads these as true.
        (json!({"stream": "True"}), Some(&asked)),
        (
            json!({"stream": 1, "stream_options": {"include_usage": false}}),
            Some(&asked),
        ),
        // One written in Go knows a field in any letter case.
        (
            json!({"Stream": true, "STREAM_OPTIONS": {"include_usage": false}}),
            Some(&asked),
        ),
        // No stream: nothing to ask for, and such a server refuses the options.
        (json!({"stream": false}), None),
        (
            json!({"stream": false, "stream_options": {"include_usage": true}}),
            None,
        ),
        (json!({"stream": "false"}), None),
        (json!({"stream": null}), None),
        (json!({"seed": 7}), None),
    ] {
        for protected in [false, true] {
            let mut req = request(LlmType::OpenAICompatible);
            req.additional_params = params(additional.clone());
            req.protect_request_parameters = protected;
            let sent = body(&req, &RequestAdaptation::default());
            // A protected request is streamed for `true` alone.
            let streams = !protected || sent["stream"] == true;
            assert_eq!(
                sent.get("stream_options"),
                stream_options.filter(|_| streams),
                "{additional}, protected: {protected}"
            );
            assert_eq!(
                (sent.get("Stream"), sent.get("STREAM_OPTIONS")),
                (None, None)
            );
        }
    }

    // An endpoint that refuses them is asked without them from then on, and may tell nothing.
    let mut req = request(LlmType::OpenAICompatible);
    req.additional_params = params(json!({"stream": true}));
    let refused = RequestAdaptation {
        unsupported_params: ["stream_options".to_string()].into(),
        ..RequestAdaptation::default()
    };
    let sent = body(&req, &refused);
    assert_eq!(sent["stream"], true);
    assert_eq!(sent.get("stream_options"), None);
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

fn turn(role: MessageRole, content: &str) -> LLMMessage {
    LLMMessage {
        role,
        content: content.to_string(),
        tool_calls: None,
        tool_call_id: None,
    }
}

fn search_tool() -> LLMToolDefinition {
    LLMToolDefinition {
        name: "search_logs".to_string(),
        description: "Search logs".to_string(),
        input_schema: json!({"type": "object"}),
    }
}

#[test]
fn an_anthropic_body_is_built_as_node_builds_it() -> TestResult {
    let plain = RequestAdaptation::default();
    let mut req = request(LlmType::Anthropic);
    req.messages = vec![
        turn(MessageRole::System, "Old prompt."),
        turn(MessageRole::System, "Be brief."),
        turn(MessageRole::User, "Why?"),
        turn(MessageRole::User, "Checkout is slow."),
        LLMMessage {
            role: MessageRole::Assistant,
            content: "Looking.".to_string(),
            tool_calls: Some(vec![tool_call("toolu_1"), tool_call("toolu_2")]),
            tool_call_id: None,
        },
        LLMMessage::tool("toolu_1", "3 errors"),
        turn(MessageRole::Tool, "   "),
        turn(MessageRole::User, "And now?"),
        turn(MessageRole::Assistant, "  "),
        turn(MessageRole::Assistant, "The deploy."),
        turn(MessageRole::Assistant, "Roll back."),
    ];
    // No tools: the system prompt is cached, the conversation is not.
    assert_eq!(
        body(&req, &plain),
        json!({
            "model": "gpt-test",
            "temperature": 0.7,
            "max_tokens": 4096,
            "system": [{"type": "text", "text": "Be brief.", "cache_control": {"type": "ephemeral"}}],
            "messages": [
                {"role": "user", "content": "Why?\n\nCheckout is slow."},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "Looking."},
                    {"type": "tool_use", "id": "toolu_1", "name": "search_logs", "input": {"query": "error"}},
                    {"type": "tool_use", "id": "toolu_2", "name": "search_logs", "input": {"query": "error"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": "3 errors"},
                    {"type": "tool_result", "tool_use_id": "", "content": "   "},
                    {"type": "text", "text": "And now?"}
                ]},
                {"role": "assistant", "content": "The deploy.\n\nRoll back."}
            ]
        })
    );

    // With tools, the last tool and two conversation turns are cached: the
    // last turn, and the user turn before the last assistant turn (its last
    // block that can carry a marker).
    req.tools = Some(vec![search_tool(), search_tool()]);
    let sent = body(&req, &plain);
    assert_eq!(sent["tools"][0].get("cache_control"), None);
    assert_eq!(
        sent["tools"][1]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(
        sent["messages"][3]["content"],
        json!([{"type": "text", "text": "The deploy.\n\nRoll back.", "cache_control": {"type": "ephemeral"}}])
    );
    assert_eq!(
        sent["messages"][2]["content"][2]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(sent["messages"][2]["content"][1].get("cache_control"), None);

    // The marker skips blocks with nothing in them; a blank last turn and an
    // empty conversation are left alone.
    req.messages = vec![
        LLMMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_calls: Some(vec![tool_call("toolu_1")]),
            tool_call_id: None,
        },
        LLMMessage::tool("toolu_1", "rows"),
        turn(MessageRole::Tool, ""),
    ];
    let sent = body(&req, &plain);
    assert_eq!(
        sent["messages"][1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(sent["messages"][1]["content"][1].get("cache_control"), None);
    assert_eq!(sent["messages"][0]["content"][0]["type"], "tool_use");
    // A tool call carries the marker; a turn with nothing that can is left.
    req.messages = vec![
        LLMMessage::user("hi"),
        LLMMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_calls: Some(vec![tool_call("toolu_9")]),
            tool_call_id: None,
        },
    ];
    let sent = body(&req, &plain);
    assert_eq!(
        sent["messages"][1]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    req.messages = vec![turn(MessageRole::Tool, "")];
    assert_eq!(
        body(&req, &plain)["messages"][0]["content"],
        json!([{"type": "tool_result", "tool_use_id": "", "content": ""}])
    );
    req.messages = vec![turn(MessageRole::User, " ")];
    assert_eq!(body(&req, &plain)["messages"][0]["content"], " ");
    req.messages = vec![LLMMessage::system("Only a prompt.")];
    assert_eq!(body(&req, &plain)["messages"], json!([]));

    // Prompt caching off: no markers, and the operator's cache_control goes.
    let off = RequestAdaptation {
        anthropic_prompt_cache: AnthropicPromptCache::Off,
        ..RequestAdaptation::default()
    };
    req.messages = vec![LLMMessage::system("Be brief."), LLMMessage::user("Hi")];
    req.additional_params = params(json!({"cache_control": {"type": "ephemeral"}}));
    let sent = body(&req, &off);
    assert_eq!(sent.get("cache_control"), None);
    assert_eq!(sent["system"][0].get("cache_control"), None);
    assert_eq!(sent["tools"][1].get("cache_control"), None);
    // An operator's own cache_control means the conversation is not marked.
    let sent = body(&req, &plain);
    assert_eq!(sent["cache_control"], json!({"type": "ephemeral"}));
    assert_eq!(sent["messages"][0]["content"], "Hi");
    Ok(())
}

#[test]
fn anthropic_parameters_and_token_cap_are_set_as_node_sets_them() -> TestResult {
    let plain = RequestAdaptation::default();
    let mut req = request(LlmType::Anthropic);

    // Reserved keys never pass; unprotected, the rest do, and the operator's
    // max_tokens is kept as it is.
    req.additional_params = params(json!({
        "model": "x", "messages": [], "system": "x", "tools": [], "tool_choice": {}, "stream": true,
        "metadata": {"user_id": "u"}, "max_tokens": 64
    }));
    let sent = body(&req, &plain);
    assert_eq!(sent["model"], "gpt-test");
    assert_eq!(sent.get("stream"), None);
    assert_eq!(sent.get("tool_choice"), None);
    assert_eq!(sent["metadata"], json!({"user_id": "u"}));
    assert_eq!(sent["max_tokens"], 64);

    // Protected, only the allowlist, and the cap is the caller's.
    req.protect_request_parameters = true;
    req.max_tokens = Some(500);
    let sent = body(&req, &plain);
    assert_eq!(sent.get("metadata"), None);
    assert_eq!(sent["max_tokens"], 500);

    // temperature and top_p together: protected drops top_p; unprotected
    // drops temperature unless the operator set it.
    req.additional_params = params(json!({"top_p": 0.9}));
    let sent = body(&req, &plain);
    assert_eq!(
        (sent.get("temperature").is_some(), sent.get("top_p")),
        (true, None)
    );
    req.protect_request_parameters = false;
    let sent = body(&req, &plain);
    assert_eq!(
        (sent.get("temperature"), sent["top_p"].as_f64()),
        (None, Some(0.9))
    );
    req.additional_params = params(json!({"top_p": 0.9, "temperature": 0.1}));
    let sent = body(&req, &plain);
    assert_eq!(
        (sent["temperature"].as_f64(), sent["top_p"].as_f64()),
        (Some(0.1), Some(0.9))
    );
    // A rejected parameter is left out.
    let no_temperature = RequestAdaptation {
        unsupported_params: ["temperature".to_string()].into_iter().collect(),
        ..RequestAdaptation::default()
    };
    req.additional_params = None;
    assert_eq!(body(&req, &no_temperature).get("temperature"), None);

    // Thinking room: for a model known to think or a request asking to, the
    // operator's larger budget, none when thinking is off.
    let thinking = RequestAdaptation {
        reserves_thinking_room: true,
        ..RequestAdaptation::default()
    };
    req.max_tokens = Some(1000);
    let cap = |req: &LLMCompletionRequest, adaptation: &RequestAdaptation| {
        body(req, adaptation)["max_tokens"].clone()
    };
    assert_eq!(cap(&req, &thinking), 1000 + 8192);
    assert_eq!(cap(&req, &plain), 1000);
    for (thinking_param, expected) in [
        (json!({"type": "adaptive"}), 1000 + 8192),
        (
            json!({"type": "enabled", "budget_tokens": 20000}),
            1000 + 20000,
        ),
        (
            json!({"type": "enabled", "budget_tokens": 1024}),
            1000 + 8192,
        ),
        (json!({"type": "disabled"}), 1000),
        (json!({"type": "between_tools"}), 1000),
        (json!("enabled"), 1000),
    ] {
        req.additional_params = params(json!({ "thinking": thinking_param }));
        assert_eq!(cap(&req, &plain), expected, "{thinking_param}");
    }
    req.additional_params = params(json!({"thinking": {"type": "disabled"}}));
    assert_eq!(cap(&req, &thinking), 1000);
    Ok(())
}

#[test]
fn an_ollama_body_is_built_as_node_builds_it() -> TestResult {
    let plain = RequestAdaptation::default();
    let mut req = request(LlmType::Ollama);
    req.messages = vec![
        LLMMessage::system("Be brief."),
        LLMMessage {
            role: MessageRole::Assistant,
            content: String::new(),
            tool_calls: Some(vec![tool_call("ignored-id")]),
            tool_call_id: None,
        },
        LLMMessage::tool("ignored-id", "3 errors"),
    ];
    req.tools = Some(vec![search_tool()]);
    assert_eq!(
        body(&req, &plain),
        json!({
            "model": "gpt-test",
            "stream": false,
            "options": {"temperature": 0.7},
            "messages": [
                {"role": "system", "content": "Be brief."},
                {"role": "assistant", "content": "", "tool_calls": [
                    {"function": {"name": "search_logs", "arguments": {"query": "error"}}}
                ]},
                {"role": "tool", "content": "3 errors"}
            ],
            "tools": [{"type": "function", "function": {
                "name": "search_logs", "description": "Search logs", "parameters": {"type": "object"}
            }}]
        })
    );

    // Unprotected: every parameter but the reserved ones, the operator's
    // options merged in whole, their num_predict kept as it is.
    req.max_tokens = Some(300);
    req.temperature = Some(0.1);
    req.additional_params = params(json!({
        "model": "x", "stream": true, "keep_alive": "5m", "think": true,
        "options": {"num_ctx": 8192, "num_predict": 50, "temperature": 0.9}
    }));
    let thinking = RequestAdaptation {
        reserves_thinking_room: true,
        // Node takes nothing out for Ollama.
        unsupported_params: ["temperature".to_string()].into_iter().collect(),
        ..RequestAdaptation::default()
    };
    let sent = body(&req, &thinking);
    assert_eq!(sent["model"], "gpt-test");
    assert_eq!(sent["stream"], false);
    assert_eq!(sent["keep_alive"], "5m");
    assert_eq!(
        sent["options"],
        json!({"num_ctx": 8192, "num_predict": 50, "temperature": 0.9})
    );

    // Protected: only the allowlist, all options merged but temperature and
    // the cap the caller's, with room for thinking.
    req.protect_request_parameters = true;
    let sent = body(&req, &thinking);
    assert_eq!(sent.get("keep_alive"), None);
    assert_eq!(sent.get("think"), None);
    assert_eq!(
        sent["options"],
        json!({"num_ctx": 8192, "num_predict": 300 + 8192, "temperature": 0.1})
    );
    let sent = body(&req, &plain);
    assert_eq!(sent["options"]["num_predict"], 300);
    // With no cap of the caller's, the operator's num_predict stays.
    req.max_tokens = None;
    assert_eq!(body(&req, &plain)["options"]["num_predict"], 50);
    req.max_tokens = Some(300);

    // No room when the operator turns thinking off, and options that are no
    // object are not merged.
    req.protect_request_parameters = false;
    req.additional_params = params(json!({"think": false, "options": [1]}));
    let sent = body(&req, &thinking);
    assert_eq!(
        sent["options"],
        json!({"num_predict": 300, "temperature": 0.1})
    );
    Ok(())
}
