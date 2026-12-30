//! OneUptime's own metrics of its calls to AI models, as Node's `AIService.recordGenAiMetrics`
//! counted them: each call by provider, model, operation and outcome, timed when it reached the
//! model, and its tokens by type. The counters are this process's, and nextest runs each test in
//! a process of its own.

use ou_ai::{
    GenAiMetricOutcome, GenAiMetricRecord, GenAiTelemetrySink, LLMUsage, TracingGenAiTelemetrySink,
};
use ou_runtime::app_metrics::automation::{
    GEN_AI_OPERATION_COUNT, GEN_AI_OPERATION_DURATION, GEN_AI_TOKEN_USAGE,
};

fn record(outcome: GenAiMetricOutcome, usage: Option<LLMUsage>) -> GenAiMetricRecord {
    GenAiMetricRecord {
        provider: "Anthropic".to_string(),
        model: "claude-test".to_string(),
        operation_name: "chat",
        outcome,
        duration_ms: 1200,
        usage,
    }
}

fn operation(outcome: &'static str) -> [(&'static str, &'static str); 4] {
    [
        ("gen_ai.provider.name", "Anthropic"),
        ("gen_ai.request.model", "claude-test"),
        ("gen_ai.operation.name", "chat"),
        ("outcome", outcome),
    ]
}

fn tokens(token_type: &'static str) -> f64 {
    GEN_AI_TOKEN_USAGE.sum_of(&[
        ("gen_ai.provider.name", "Anthropic"),
        ("gen_ai.request.model", "claude-test"),
        ("gen_ai.token.type", token_type),
    ])
}

#[test]
fn each_call_to_a_model_is_counted_by_its_outcome_with_the_tokens_it_used() {
    let sink = TracingGenAiTelemetrySink;
    sink.record_metrics(record(
        GenAiMetricOutcome::Success,
        Some(LLMUsage {
            prompt_tokens: 0,
            completion_tokens: 40,
            total_tokens: 140,
            cached_input_tokens: Some(30),
            cache_creation_tokens: None,
        }),
    ));
    sink.record_metrics(record(GenAiMetricOutcome::Error, None));
    sink.record_metrics(record(GenAiMetricOutcome::BudgetExceeded, None));

    assert_eq!(GEN_AI_OPERATION_COUNT.sum_of(&operation("success")), 1.0);
    assert_eq!(GEN_AI_OPERATION_COUNT.sum_of(&operation("error")), 1.0);
    assert_eq!(
        GEN_AI_OPERATION_COUNT.sum_of(&operation("budget_exceeded")),
        1.0
    );
    // Timed only when the call reached the model.
    assert_eq!(GEN_AI_OPERATION_DURATION.count_of(&operation("success")), 1);
    assert_eq!(GEN_AI_OPERATION_DURATION.count_of(&operation("error")), 1);
    assert_eq!(
        GEN_AI_OPERATION_DURATION.count_of(&operation("budget_exceeded")),
        0
    );
    // Input is the total less the output when the prompt's count is not said.
    assert_eq!(tokens("input"), 100.0);
    assert_eq!(tokens("output"), 40.0);
    assert_eq!(tokens("cache_read"), 30.0);
    assert_eq!(tokens("cache_creation"), 0.0);
}
