use ou_db_pg::DbError;
use serde_json::json;

use super::{
    build_gen_ai_metric_record, normalize_metric_model, normalize_metric_token_counts, CallFailure,
    GenAiMessage, GenAiMetricOutcome, GenAiPart, GenAiRequestAttributesInput,
    GenAiResponseAttributesInput, GenAiTelemetrySink, GenAiTextPart, GenAiToolCallPart,
    GenAiToolCallResponsePart, InMemoryGenAiTelemetrySink, LlmCallTelemetry,
    TracingGenAiTelemetrySink,
};
use crate::llm::{
    LLMCompletionResponse, LLMMessage, LLMToolCall, LLMUsage, LlmError, LlmType, MessageRole,
    StopReason,
};

#[test]
fn telemetry_sinks_metrics_attributes_and_all_error_types_are_covered() {
    // TracingGenAiTelemetrySink & InMemoryGenAiTelemetrySink
    let tracing_sink = TracingGenAiTelemetrySink;
    let mem_sink = InMemoryGenAiTelemetrySink::new();

    let usage = LLMUsage {
        prompt_tokens: 0,
        completion_tokens: 40,
        total_tokens: 100,
        cached_input_tokens: Some(20),
        cache_creation_tokens: Some(10),
    };
    assert_eq!(normalize_metric_token_counts(&usage), (60, 40, 20, 10));

    let long_model = "m".repeat(80);
    assert_eq!(
        normalize_metric_model(Some(&long_model)).chars().count(),
        64
    );
    assert_eq!(normalize_metric_model(Some("   ")), "unknown");

    let rec = build_gen_ai_metric_record(
        "",
        Some("gpt-4o"),
        GenAiMetricOutcome::Success,
        -5,
        Some(usage.clone()),
    );
    assert_eq!(rec.provider, "unknown");
    assert_eq!(rec.duration_ms, 0);

    tracing_sink.record_span_attributes("c1", Default::default());
    tracing_sink.record_metrics(rec.clone());
    mem_sink.record_span_attributes("c1", Default::default());
    mem_sink.record_metrics(rec);
    assert_eq!(mem_sink.spans().len(), 1);
    assert_eq!(mem_sink.metrics().len(), 1);
    assert_eq!(mem_sink.durations().len(), 1);
    assert_eq!(mem_sink.token_usage().len(), 4);

    // Content recording env + request/response attributes
    let _ = LlmCallTelemetry::is_content_recording_on_env();
    assert!(!LlmCallTelemetry::is_content_recording_on(None));
    assert!(LlmCallTelemetry::is_content_recording_on(Some("true")));

    let msgs = vec![
        LLMMessage {
            role: MessageRole::System,
            content: "Be helpful.".to_string(),
            tool_call_id: None,
            tool_calls: None,
        },
        LLMMessage {
            role: MessageRole::User,
            content: "Hi".to_string(),
            tool_call_id: None,
            tool_calls: None,
        },
    ];
    let req_attrs = LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
        llm_type: LlmType::OpenAI,
        model_name: Some("gpt-4o"),
        feature: Some("ask-ai"),
        conversation_id: Some("conv-1"),
        max_tokens: Some(512),
        temperature: Some(0.2),
        messages: &msgs,
        record_content: true,
    });
    assert!(req_attrs.contains_key("gen_ai.system_instructions"));
    assert!(req_attrs.contains_key("gen_ai.input.messages"));
    assert!(req_attrs.contains_key("gen_ai.request.max_tokens"));

    // Oversized message array forces binary-search truncation AND suffix-dropping in to_bounded_json
    let many_long_msgs: Vec<LLMMessage> = (0..220)
        .map(|idx| LLMMessage {
            role: MessageRole::User,
            content: format!("msg-{idx}: {}", "x".repeat(400)),
            tool_call_id: None,
            tool_calls: None,
        })
        .collect();
    let bounded_attrs = LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
        llm_type: LlmType::OpenAI,
        model_name: Some("gpt-4o"),
        feature: Some("ask-ai"),
        conversation_id: None,
        max_tokens: None,
        temperature: None,
        messages: &many_long_msgs,
        record_content: true,
    });
    assert!(bounded_attrs.contains_key("gen_ai.input.messages"));
    // Also exercise binary search (fits shortest, exceeds max) with moderate count of very long messages
    let medium_long_msgs: Vec<LLMMessage> = (0..4)
        .map(|idx| LLMMessage {
            role: MessageRole::User,
            content: format!("med-{idx}: {}", "y".repeat(20_000)),
            tool_call_id: None,
            tool_calls: None,
        })
        .collect();
    let binsearch_attrs = LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
        llm_type: LlmType::OpenAI,
        model_name: Some("gpt-4o"),
        feature: Some("ask-ai"),
        conversation_id: None,
        max_tokens: None,
        temperature: None,
        messages: &medium_long_msgs,
        record_content: true,
    });
    assert!(binsearch_attrs.contains_key("gen_ai.input.messages"));

    let resp = LLMCompletionResponse {
        content: "Hello!".to_string(),
        usage: Some(usage.clone()),
        tool_calls: None,
        stop_reason: Some(StopReason::Length),
        model_name: Some("gpt-4o".to_string()),
        reasoning: None,
    };
    let resp_attrs = LlmCallTelemetry::get_response_attributes(&GenAiResponseAttributesInput {
        model_name: Some("gpt-4o"),
        usage: Some(&usage),
        cost_in_usd_cents: Some(25),
        response: &resp,
        record_content: true,
    });
    assert!(resp_attrs.contains_key("gen_ai.usage.cost_usd"));
    assert!(resp_attrs.contains_key("gen_ai.usage.cache_read.input_tokens"));
    assert!(resp_attrs.contains_key("gen_ai.usage.cache_creation.input_tokens"));
    assert!(resp_attrs.contains_key("gen_ai.output.messages"));

    assert_eq!(
        LlmCallTelemetry::to_finish_reason(Some(StopReason::Stop)),
        Some("stop")
    );
    assert_eq!(
        LlmCallTelemetry::to_finish_reason(Some(StopReason::ToolUse)),
        Some("tool_call")
    );
    assert_eq!(
        LlmCallTelemetry::to_finish_reason(Some(StopReason::Length)),
        Some("length")
    );
    assert_eq!(LlmCallTelemetry::to_finish_reason(None), None);

    // Every single get_error_type variant (LLM + DB)
    let cases = [
        (
            CallFailure::Llm(LlmError::ProviderHttp {
                status: 429,
                message: "rate".to_string(),
                provider_message: "too many".to_string(),
                hint: None,
            }),
            "429",
        ),
        (
            CallFailure::Llm(LlmError::SsrfBlocked("private".to_string())),
            "EgressGuardException",
        ),
        (
            CallFailure::Llm(LlmError::AnswerTooLarge {
                provider: Some("OpenAI".to_string()),
                max_bytes: 100,
            }),
            "LLMProviderAnswerTooLargeException",
        ),
        (
            CallFailure::Llm(LlmError::InvalidConfig("bad".to_string())),
            "BadDataException",
        ),
        (
            CallFailure::Llm(LlmError::Unanswered("none".to_string())),
            "BadDataException",
        ),
        (
            CallFailure::Llm(LlmError::Transport("io".to_string())),
            "APIException",
        ),
        (
            CallFailure::Llm(LlmError::RedirectRefused(302)),
            "APIException",
        ),
        (
            CallFailure::Db(DbError::BadData("b".to_string())),
            "BadDataException",
        ),
        (
            CallFailure::Db(DbError::NotAuthenticated("a".to_string())),
            "NotAuthenticatedException",
        ),
        (
            CallFailure::Db(DbError::NotAuthorized("z".to_string())),
            "NotAuthorizedException",
        ),
        (
            CallFailure::Db(DbError::Forbidden("f".to_string())),
            "NotAuthorizedException",
        ),
        (
            CallFailure::Db(DbError::SsoRequired("s".to_string())),
            "NotAuthorizedException",
        ),
        (
            CallFailure::Db(DbError::PaymentRequired("p".to_string())),
            "PaymentRequiredException",
        ),
        (
            CallFailure::Db(DbError::NotFound("n".to_string())),
            "NotFoundException",
        ),
        (
            CallFailure::Db(DbError::TenantNotFound("t".to_string())),
            "NotFoundException",
        ),
        (
            CallFailure::Db(DbError::Conflict("c".to_string())),
            "ConflictException",
        ),
        (
            CallFailure::Db(DbError::TooManyRequests("r".to_string())),
            "TooManyRequestsException",
        ),
        (
            CallFailure::Db(DbError::QueryTimeout("q".to_string())),
            "TimeoutException",
        ),
        (
            CallFailure::Db(DbError::Database("d".to_string())),
            "_OTHER",
        ),
        (
            CallFailure::Db(DbError::ServiceUnavailable("u".to_string())),
            "_OTHER",
        ),
    ];
    for (failure, expected) in cases {
        let attrs = LlmCallTelemetry::get_failure_attributes(&failure);
        assert_eq!(LlmCallTelemetry::get_error_type(&failure), expected);
        assert!(attrs.contains_key("error.type"));
    }
}

#[test]
fn telemetry_message_conversion_and_bounded_json_cover_system_tool_calls_and_tail_drop() {
    // Exercise MessageRole::System (empty and non-empty), Tool, Assistant with tool calls
    let msgs = vec![
        LLMMessage::system(""),
        LLMMessage::system("You are helpful"),
        LLMMessage::user("Hello"),
        LLMMessage {
            role: MessageRole::Assistant,
            content: "Checking logs".to_string(),
            tool_calls: Some(vec![LLMToolCall {
                id: "tc-1".to_string(),
                name: "query_logs".to_string(),
                arguments: serde_json::Map::from_iter([(
                    "query".to_string(),
                    json!("x".repeat(400)),
                )]),
                arguments_parse_error: None,
            }]),
            tool_call_id: None,
        },
        LLMMessage {
            role: MessageRole::Tool,
            content: "result ".repeat(100),
            tool_calls: None,
            tool_call_id: Some("tc-1".to_string()),
        },
    ];
    let gen_msgs: Vec<GenAiMessage> = msgs.iter().map(LlmCallTelemetry::to_message).collect();
    assert_eq!(gen_msgs[0].role, "system");
    assert!(gen_msgs[0].parts.is_empty());
    assert_eq!(gen_msgs[1].parts.len(), 1);

    // Trigger binary search truncation AND tail-drop when max_json_length is very tight!
    let tight = LlmCallTelemetry::to_bounded_messages_json(&gen_msgs, 220);
    assert!(tight.len() <= 220);

    let very_tight = LlmCallTelemetry::to_bounded_messages_json(&gen_msgs, 80);
    assert!(very_tight.starts_with('['));

    // Also test string-typed arguments in GenAiToolCallPart + to_bounded_parts_json
    let str_arg_msg = GenAiMessage {
        role: "assistant".to_string(),
        parts: vec![
            GenAiPart::ToolCall(GenAiToolCallPart {
                kind: "tool_call".to_string(),
                id: "tc-2".to_string(),
                name: "run".to_string(),
                arguments: json!("raw-string-arguments"),
            }),
            GenAiPart::ToolCallResponse(GenAiToolCallResponsePart {
                kind: "tool_call_response".to_string(),
                id: "tc-2".to_string(),
                response: "long ".repeat(50),
            }),
        ],
        finish_reason: None,
    };
    let bounded_one = LlmCallTelemetry::to_bounded_messages_json(&[str_arg_msg], 450);
    assert!(bounded_one.contains("tool_call"));

    let parts = vec![
        GenAiTextPart {
            kind: "text".to_string(),
            content: "first ".repeat(40),
        },
        GenAiTextPart {
            kind: "text".to_string(),
            content: "second ".repeat(40),
        },
    ];
    let bounded_parts = LlmCallTelemetry::to_bounded_parts_json(&parts, 120);
    assert!(bounded_parts.len() <= 120);
}
