use ou_db_pg::DbError;

use super::{
    build_gen_ai_metric_record, normalize_metric_model, normalize_metric_token_counts, CallFailure,
    GenAiMetricOutcome, GenAiRequestAttributesInput, GenAiResponseAttributesInput,
    GenAiTelemetrySink, InMemoryGenAiTelemetrySink, LlmCallTelemetry, TracingGenAiTelemetrySink,
};
use crate::llm::{
    LLMCompletionResponse, LLMMessage, LLMUsage, LlmError, LlmType, MessageRole, StopReason,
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
