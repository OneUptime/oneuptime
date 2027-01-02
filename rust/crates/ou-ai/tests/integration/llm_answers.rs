//! A provider's answer, read as Node's LLMService reads it
//! (parseOpenAIResponse, parseAnthropicResponse, the Ollama branch and
//! toAnswer in packages/Common/Server/Utils/LLM/LLMService.ts).

use ou_ai::*;
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn read(llm_type: LlmType, body: &Value) -> Result<LLMCompletionResponse, LlmError> {
    parse_provider_response(
        llm_type,
        "requested-model",
        body.to_string().as_bytes(),
        true,
    )
}

fn call(id: &str, name: &str, arguments: Value, error: Option<&str>) -> LLMToolCall {
    LLMToolCall {
        id: id.to_string(),
        name: name.to_string(),
        arguments: match arguments {
            Value::Object(map) => map,
            _ => Map::new(),
        },
        arguments_parse_error: error.map(ToString::to_string),
    }
}

const MALFORMED: &str = "Tool arguments were malformed JSON and could not be parsed.";
const NOT_AN_OBJECT: &str = "Tool arguments were not a JSON object.";

#[test]
fn an_openai_wire_answer_is_read_as_node_reads_it() -> TestResult {
    // Tool calls make it tool use whatever the finish reason, unless the
    // answer was cut off; "tool_calls" without any is a stop.
    let with_calls = |finish: &str| {
        json!({"choices": [{"finish_reason": finish, "message": {"content": "x", "tool_calls": [
            {"id": "a", "type": "function", "function": {"name": "search_logs", "arguments": "{}"}}
        ]}}]})
    };
    assert_eq!(
        read(LlmType::OpenAI, &with_calls("stop"))?.stop_reason,
        Some(StopReason::ToolUse)
    );
    assert_eq!(
        read(LlmType::OpenAI, &with_calls("length"))?.stop_reason,
        Some(StopReason::Length)
    );
    let no_calls =
        json!({"choices": [{"finish_reason": "tool_calls", "message": {"content": "done"}}]});
    assert_eq!(
        read(LlmType::OpenAI, &no_calls)?.stop_reason,
        Some(StopReason::Stop)
    );

    // Every call is kept; one without an id is named by its place. Arguments
    // that are no JSON object are refused (Node passes a JSON array or number
    // through as the "object"; the port cannot), arguments sent as an object
    // are read as they are (Node's OpenAI branch would call them malformed;
    // its Ollama branch reads them), and missing ones are an empty object.
    let answer = read(
        LlmType::Groq,
        &json!({"choices": [{"message": {"content": "", "tool_calls": [
            {"function": {"name": "query_metrics", "arguments": "{\"metric\":\"cpu\"}"}},
            "not a call",
            {"id": "c"},
            {"id": "", "function": {"name": "bad", "arguments": "{oops"}},
            {"id": "e", "function": {"name": "list", "arguments": "[1]"}},
            {"id": "f", "function": {"name": "num", "arguments": 5}},
            {"id": "g", "function": {"name": "obj", "arguments": {"a": 1}}},
            {"id": "h", "function": {"name": "blank", "arguments": "  "}}
        ]}}]}),
    )?;
    assert_eq!(
        answer.tool_calls,
        Some(vec![
            call(
                "tool_call_0",
                "query_metrics",
                json!({"metric": "cpu"}),
                None
            ),
            call("tool_call_1", "", json!({}), None),
            call("c", "", json!({}), None),
            call("tool_call_3", "bad", json!({}), Some(MALFORMED)),
            call("e", "list", json!({}), Some(NOT_AN_OBJECT)),
            call("f", "num", json!({}), Some(NOT_AN_OBJECT)),
            call("g", "obj", json!({"a": 1}), None),
            call("h", "blank", json!({}), Some(MALFORMED)),
        ])
    );
    assert_eq!(answer.stop_reason, Some(StopReason::ToolUse));

    // Cached and cache-write tokens from prompt_tokens_details, a count of 0
    // being none.
    let answer = read(
        LlmType::OpenAI,
        &json!({"choices": [{"message": {"content": "ok"}}], "usage": {
            "prompt_tokens": 10, "completion_tokens": 2, "total_tokens": 12,
            "prompt_tokens_details": {"cached_tokens": 0, "cache_write_tokens": 3}
        }}),
    )?;
    let usage = answer.usage.ok_or("no usage")?;
    assert_eq!(usage.cached_input_tokens, None);
    assert_eq!(usage.cache_creation_tokens, Some(3));
    assert_eq!(usage.total_tokens, 12);

    // A content part that is a string is text; reasoning parts are not.
    let answer = read(
        LlmType::Mistral,
        &json!({"choices": [{"message": {"content": [
            "The deploy",
            {"type": "thinking", "thinking": "plan"},
            {"type": "text", "text": " is the cause."},
            7
        ]}}]}),
    )?;
    assert_eq!(answer.content, "The deploy is the cause.");
    Ok(())
}

#[test]
fn an_ollama_answer_is_read_as_node_reads_it() -> TestResult {
    // "length" and "limit" are cut off; counts of 0 are no usage; blank
    // thinking is no reasoning.
    let answer = read(
        LlmType::Ollama,
        &json!({"done_reason": "limit", "message": {"content": "partial", "thinking": " \n"},
                "prompt_eval_count": 0, "eval_count": 0}),
    )?;
    assert_eq!(answer.stop_reason, Some(StopReason::Length));
    assert_eq!(answer.usage, None);
    assert_eq!(answer.reasoning, None);
    assert_eq!(answer.content, "partial");

    // Calls are named by their place, whatever id Ollama gave; arguments as
    // an object or as JSON text, anything else an empty object.
    let answer = read(
        LlmType::Ollama,
        &json!({"model": "qwen3:8b", "message": {"content": "", "tool_calls": [
            {"id": "ollama-id", "function": {"name": "a", "arguments": {"x": 1}}},
            {"function": {"name": "b", "arguments": "{\"y\":2}"}},
            {"function": {"name": "c", "arguments": 5}},
            "junk"
        ]}, "eval_count": 3}),
    )?;
    assert_eq!(
        answer.tool_calls,
        Some(vec![
            call("tool_call_0", "a", json!({"x": 1}), None),
            call("tool_call_1", "b", json!({"y": 2}), None),
            call("tool_call_2", "c", json!({}), None),
            call("tool_call_3", "", json!({}), None),
        ])
    );
    assert_eq!(answer.stop_reason, Some(StopReason::ToolUse));
    let usage = answer.usage.ok_or("no usage")?;
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.total_tokens
        ),
        (0, 3, 3)
    );
    assert_eq!(answer.model_name.as_deref(), Some("requested-model"));
    Ok(())
}

fn refusal(llm_type: LlmType, body: &Value) -> Option<String> {
    read(llm_type, body).err().map(|e| e.to_string())
}

#[test]
fn an_anthropic_answer_is_read_as_node_reads_it() -> TestResult {
    // A refusal is refused, naming its category when it looks like one.
    let declined = |category: Value| {
        refusal(
            LlmType::Anthropic,
            &json!({"stop_reason": "refusal", "stop_details": {"category": category}, "content": []}),
        )
    };
    assert_eq!(
        declined(json!("cyber")).as_deref(),
        Some("Anthropic declined this request: the model's safety classifiers stopped it (cyber). Rephrase the request, or choose a different Claude model for this provider.")
    );
    assert_eq!(
        declined(json!("Not A Category!")).as_deref(),
        Some("Anthropic declined this request: the model's safety classifiers stopped it. Rephrase the request, or choose a different Claude model for this provider.")
    );

    // Nothing to read, unless it was cut off.
    assert_eq!(
        refusal(
            LlmType::Anthropic,
            &json!({"stop_reason": "end_turn", "content": [7, "x"]})
        )
        .as_deref(),
        Some("No response from Anthropic")
    );
    assert_eq!(
        refusal(
            LlmType::Anthropic,
            &json!({"stop_reason": "end_turn", "content": [{"type": "text", "text": ""}, ["block"]]})
        )
        .as_deref(),
        Some("No text content in Anthropic response")
    );
    let cut_off = read(
        LlmType::Anthropic,
        &json!({"stop_reason": "model_context_window_exceeded", "content": [],
                "usage": {"input_tokens": 5, "cache_read_input_tokens": 0, "output_tokens": 0}}),
    )?;
    assert_eq!(cut_off.stop_reason, Some(StopReason::Length));
    assert_eq!(cut_off.content, "");
    let usage = cut_off.usage.ok_or("no usage")?;
    assert_eq!(usage.cached_input_tokens, None);
    assert_eq!(usage.cache_creation_tokens, None);
    assert_eq!(usage.prompt_tokens, 5);

    // Redacted thinking is reasoning too; a tool call keeps an empty id and
    // input when Anthropic sent none.
    let answer = read(
        LlmType::Anthropic,
        &json!({"stop_reason": "tool_use", "content": [
            {"type": "redacted_thinking", "data": "opaque"},
            {"type": "tool_use", "name": "query_logs"},
            {"type": "image"}
        ]}),
    )?;
    assert!(answer.reasoning.is_some());
    assert_eq!(
        answer.tool_calls,
        Some(vec![call("", "query_logs", json!({}), None)])
    );
    assert_eq!(answer.stop_reason, Some(StopReason::ToolUse));
    Ok(())
}

#[test]
fn an_answer_names_the_model_that_was_asked_for() -> TestResult {
    let answers = [
        (
            LlmType::OpenAI,
            json!({"model": "gpt-4o-2024-08-06", "choices": [{"message": {"content": "ok"}}]}),
        ),
        (
            LlmType::Anthropic,
            json!({"model": "claude-x-20260101", "content": [{"type": "text", "text": "ok"}]}),
        ),
        (
            LlmType::Ollama,
            json!({"model": "llama3.1:latest", "message": {"content": "ok"}}),
        ),
    ];
    for (llm_type, body) in answers {
        assert_eq!(
            read(llm_type, &body)?.model_name.as_deref(),
            Some("requested-model")
        );
    }
    Ok(())
}

const ONLY_REASONING: &str = "The model stopped without an answer: its reply was only its reasoning. Try again, or choose another model for this LLM provider.";

#[test]
fn a_stop_with_only_reasoning_is_refused_as_node_refuses_it() -> TestResult {
    let only_reasoning = [
        (
            LlmType::OpenAI,
            json!({"choices": [{"finish_reason": "stop", "message": {"content": "<think>plan</think>  "}}]}),
        ),
        (
            LlmType::Groq,
            json!({"choices": [{"message": {"content": "", "reasoning": "plan"}}]}),
        ),
        (
            LlmType::Anthropic,
            json!({"stop_reason": "end_turn", "content": [
                {"type": "thinking", "thinking": "plan"}, {"type": "text", "text": " \n"}
            ]}),
        ),
        (
            LlmType::Ollama,
            json!({"message": {"content": "", "thinking": "plan"}}),
        ),
    ];
    for (llm_type, body) in only_reasoning {
        assert_eq!(
            refusal(llm_type, &body).as_deref(),
            Some(ONLY_REASONING),
            "{llm_type:?}"
        );
    }

    // Cut off, or calling a tool, it is an answer.
    let cut_off =
        json!({"choices": [{"finish_reason": "length", "message": {"content": "<think>plan"}}]});
    assert_eq!(
        read(LlmType::OpenAI, &cut_off)?.stop_reason,
        Some(StopReason::Length)
    );
    let calling = json!({"message": {"content": "", "thinking": "plan",
                                      "tool_calls": [{"function": {"name": "a", "arguments": {}}}]}});
    assert_eq!(
        read(LlmType::Ollama, &calling)?.stop_reason,
        Some(StopReason::ToolUse)
    );
    Ok(())
}

#[test]
fn reasoning_tokens_or_a_reasoning_part_with_no_text_are_reasoning() -> TestResult {
    let answer = read(
        LlmType::OpenAI,
        &json!({"choices": [{"message": {"content": "The answer."}}], "usage": {
            "prompt_tokens": 1, "completion_tokens": 9,
            "completion_tokens_details": {"reasoning_tokens": 8}
        }}),
    )?;
    assert_eq!(answer.content, "The answer.");
    assert_eq!(answer.reasoning.map(|r| r.text), Some(String::new()));

    let answer = read(
        LlmType::Mistral,
        &json!({"choices": [{"message": {"content": [{"type": "reasoning"}, {"type": "text", "text": "Done."}]}}]}),
    )?;
    assert_eq!(answer.reasoning.map(|r| r.text), Some(String::new()));
    Ok(())
}

#[test]
fn an_answer_with_nothing_to_read_is_no_response_from_its_provider() -> TestResult {
    let nothing = [
        (
            LlmType::OpenAI,
            json!({"choices": []}),
            "No response from OpenAI",
        ),
        (
            LlmType::AzureOpenAI,
            json!({"error": "none"}),
            "No response from Azure OpenAI",
        ),
        (
            LlmType::OpenAICompatible,
            json!([1]),
            "No response from OpenAICompatible",
        ),
        (
            LlmType::Ollama,
            json!({"done": true}),
            "No response from Ollama",
        ),
    ];
    for (llm_type, body, expected) in nothing {
        assert_eq!(refusal(llm_type, &body).as_deref(), Some(expected));
    }
    // A body that is neither JSON nor a streamed answer.
    for (llm_type, expected) in [
        (LlmType::Groq, "No response from Groq"),
        (LlmType::Anthropic, "No response from Anthropic"),
        (LlmType::Ollama, "No response from Ollama"),
    ] {
        let read = parse_provider_response(llm_type, "m", b"<html>Bad Gateway</html>", true);
        assert_eq!(read.err().map(|e| e.to_string()).as_deref(), Some(expected));
    }
    // Ollama's message must be truthy to JavaScript; one that is no object
    // reads as an empty one.
    for message in [json!(null), json!(false), json!(0), json!(""), json!(0.0)] {
        assert_eq!(
            refusal(LlmType::Ollama, &json!({"message": message})).as_deref(),
            Some("No response from Ollama")
        );
    }
    for message in [json!(true), json!(2), json!("text"), json!([])] {
        assert_eq!(
            read(LlmType::Ollama, &json!({"message": message}))?.content,
            ""
        );
    }
    // An OpenAI-wire choice or message that is no object reads as an empty one.
    assert_eq!(
        read(LlmType::Mistral, &json!({"choices": [7]}))?.content,
        ""
    );
    assert_eq!(
        read(LlmType::Mistral, &json!({"choices": [{"message": "x"}]}))?.content,
        ""
    );

    // A bad byte is read as U+FFFD, as Node's client reads it.
    let mut body = br#"{"choices":[{"message":{"content":"caf"#.to_vec();
    body.extend_from_slice(&[0xff]);
    body.extend_from_slice(br#""}}]}"#);
    assert_eq!(
        parse_provider_response(LlmType::OpenAI, "m", &body, true)?.content,
        "caf\u{fffd}"
    );
    Ok(())
}

/// JSON of `lists` lists, whose nearly empty values take about 75 KB of memory each and 500 letters
/// of text.
fn nearly_empty_values(lists: usize) -> String {
    let list = format!("{}0{}", "{\"\":".repeat(100), "}".repeat(100));
    format!("[{}]", vec![list; lists].join(","))
}

/// JSON of nearly empty values takes a hundred times its length in memory. What a provider streams,
/// and the arguments of a tool call, which are a text, are read where they fit in it.
#[test]
fn an_answers_values_are_read_where_they_fit_in_memory() -> TestResult {
    // An event of the stream, of which OneUptime reads some fields.
    let streamed = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":\"Hi\"}}}}],\"pad\":{}}}\n\ndata: [DONE]\n\n",
        nearly_empty_values(5_000)
    );
    let refused = parse_provider_response(LlmType::Groq, "m", streamed.as_bytes(), true);
    assert_eq!(
        refused.err().map(|error| error.to_string()).as_deref(),
        Some("Groq API request failed: the values of the answer take more than 256\u{a0}MB of memory, so it was not read.")
    );

    // Each call's arguments would fit, and all of them together do not.
    let arguments = format!("{{\"lists\":{}}}", nearly_empty_values(1_300));
    let calls = vec![json!({ "function": { "name": "f", "arguments": arguments } }); 4];
    let openai = json!({ "choices": [{ "message": { "tool_calls": calls } }] });
    let ollama = json!({ "message": { "tool_calls": calls } });
    for (llm_type, body) in [(LlmType::OpenAI, openai), (LlmType::Ollama, ollama)] {
        let calls = read(llm_type, &body)?.tool_calls.ok_or("no tool calls")?;
        let is_read: Vec<bool> = calls
            .iter()
            .map(|call| !call.arguments.is_empty())
            .collect();
        assert_eq!(is_read, [true, true, false, false]);
        let error = Some("Tool arguments take more than 256\u{a0}MB of memory and were not read.");
        let errors = calls
            .iter()
            .map(|call| call.arguments_parse_error.as_deref());
        assert_eq!(errors.collect::<Vec<_>>(), [None, None, error, error]);
    }
    Ok(())
}

#[test]
fn a_provider_error_is_reported_in_node_words() -> TestResult {
    // A streamed answer with an error in it; the words only where the
    // provider's errors may be shown, and no more than 500 of them.
    let stream = |message: &str| {
        format!(
            "data: {}\n\ndata: [DONE]\n\n",
            json!({"error": {"message": message}})
        )
    };
    let streamed = |llm_type, message: &str, details| {
        parse_provider_response(llm_type, "m", stream(message).as_bytes(), details)
            .err()
            .map(|e| e.to_string())
    };
    assert_eq!(
        streamed(LlmType::Mistral, "model overloaded ", true).as_deref(),
        Some("Mistral sent an error in its streamed answer. model overloaded")
    );
    assert_eq!(
        streamed(LlmType::AzureOpenAI, "model overloaded", false).as_deref(),
        Some("Azure OpenAI sent an error in its streamed answer.")
    );
    let long = streamed(LlmType::OpenAI, &"x".repeat(600), true).ok_or("no error")?;
    assert_eq!(
        long,
        format!(
            "OpenAI sent an error in its streamed answer. {}",
            "x".repeat(500)
        )
    );
    // 500 UTF-16 code units (`substring(0, 500)`): 250 emoji, or 249 and half of one.
    let emoji = "\u{1f600}";
    let wide = streamed(LlmType::OpenAI, &emoji.repeat(300), true).ok_or("no error")?;
    assert_eq!(
        wide,
        format!(
            "OpenAI sent an error in its streamed answer. {}",
            emoji.repeat(250)
        )
    );
    let odd =
        streamed(LlmType::OpenAI, &format!("x{}", emoji.repeat(300)), true).ok_or("no error")?;
    assert_eq!(
        odd,
        format!(
            "OpenAI sent an error in its streamed answer. x{}\u{fffd}",
            emoji.repeat(249)
        )
    );

    // An HTTP error: the provider's answer as compact JSON, its keys in
    // order, or a text body under "data"; withheld, a fixed sentence.
    assert_eq!(
        describe_provider_http_error(
            LlmType::OpenAICompatible,
            br#"{ "error": { "message": "bad \"key\" here", "code": 401 } }"#,
            true
        ),
        r#"OpenAICompatible API error: {"error":{"message":"bad \"key\" here","code":401}}"#
    );
    assert_eq!(
        describe_provider_http_error(LlmType::Ollama, b"model not found", true),
        r#"Ollama API error: {"data":"model not found"}"#
    );
    assert_eq!(
        describe_provider_http_error(LlmType::Anthropic, b"{}", false),
        "Anthropic API request failed. Review the provider configuration and try again."
    );
    let long = describe_provider_http_error(LlmType::Groq, "y".repeat(600).as_bytes(), true);
    assert_eq!(
        long,
        format!("Groq API error: {{\"data\":\"{}...", "y".repeat(503))
    );
    Ok(())
}

#[test]
fn parts_and_blocks_with_nothing_to_read_are_passed_over() -> TestResult {
    // An OpenAI-wire part that is neither reasoning nor text, and tool
    // calls that are no list (Node would throw on them; the port reads no
    // calls).
    let answer = read(
        LlmType::OpenAI,
        &json!({"choices": [{"message": {"content": [{"type": "image_url"}, {"type": "text", "text": "ok"}],
                                          "tool_calls": {"id": "x"}}}]}),
    )?;
    assert_eq!((answer.content.as_str(), answer.tool_calls), ("ok", None));
    let answer = read(
        LlmType::Ollama,
        &json!({"message": {"content": "ok", "tool_calls": "x"}}),
    )?;
    assert_eq!(answer.tool_calls, None);

    // Anthropic text and thinking blocks without their text.
    let answer = read(
        LlmType::Anthropic,
        &json!({"stop_reason": "end_turn", "content": [
            {"type": "thinking"}, {"type": "text"}, {"type": "text", "text": "ok"}
        ]}),
    )?;
    assert_eq!(answer.content, "ok");
    assert_eq!(answer.reasoning.map(|r| r.text), Some(String::new()));
    Ok(())
}

#[test]
fn openai_refusal_and_content_filter_are_surfaced_instead_of_blank_answers() -> TestResult {
    // 1. message.refusal with content: null -> LlmError::Unanswered naming the refusal.
    let refusal_body = serde_json::to_vec(&json!({
        "choices": [{
            "message": {"content": null, "refusal": "I cannot help with that request."},
            "finish_reason": "stop"
        }]
    }))?;
    let err = parse_provider_response(LlmType::OpenAI, "gpt-4o", &refusal_body, true)
        .err()
        .ok_or("expected refusal error")?;
    assert_eq!(
        err.to_string(),
        "OpenAI declined this request: I cannot help with that request."
    );
    // With provider details withheld, still refuses without quoting provider words.
    let hidden = parse_provider_response(LlmType::AzureOpenAI, "gpt-4o", &refusal_body, false)
        .err()
        .ok_or("expected refusal error when details hidden")?;
    assert_eq!(hidden.to_string(), "Azure OpenAI declined this request.");

    // 2. Refusal delivered in content array or SSE delta.refusal.
    let array_refusal = serde_json::to_vec(&json!({
        "choices": [{
            "message": {"content": [{"type": "refusal", "refusal": "Policy declined."}]},
            "finish_reason": "stop"
        }]
    }))?;
    let array_err = parse_provider_response(LlmType::OpenAI, "gpt-4o", &array_refusal, true)
        .err()
        .ok_or("expected array refusal error")?;
    assert!(array_err.to_string().contains("Policy declined."));

    let sse_refusal = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({"choices": [{"index": 0, "delta": {"refusal": "Cannot "}}]}),
        json!({"choices": [{"index": 0, "delta": {"refusal": "comply."}, "finish_reason": "stop"}]})
    );
    let sse_err = parse_provider_response(LlmType::OpenAI, "gpt-4o", sse_refusal.as_bytes(), true)
        .err()
        .ok_or("expected streamed refusal error")?;
    assert_eq!(
        sse_err.to_string(),
        "OpenAI declined this request: Cannot comply."
    );

    // 3. finish_reason == "content_filter" with no text -> LlmError::Unanswered.
    let empty_filtered = serde_json::to_vec(&json!({
        "choices": [{"message": {"content": ""}, "finish_reason": "content_filter"}]
    }))?;
    let filter_err = parse_provider_response(LlmType::AzureOpenAI, "gpt-4o", &empty_filtered, true)
        .err()
        .ok_or("expected content filter error")?;
    assert_eq!(
        filter_err.to_string(),
        "Azure OpenAI's content filter stopped this response."
    );

    // 4. finish_reason == "content_filter" with partial text -> StopReason::ContentFilter.
    let partial = read(
        LlmType::AzureOpenAI,
        &json!({
            "choices": [{
                "message": {"content": "To stop the attack, first"},
                "finish_reason": "content_filter"
            }]
        }),
    )?;
    assert_eq!(partial.content, "To stop the attack, first");
    assert_eq!(partial.stop_reason, Some(StopReason::ContentFilter));
    Ok(())
}
