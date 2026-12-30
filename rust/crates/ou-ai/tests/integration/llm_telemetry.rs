//! OpenTelemetry GenAI semantic-convention span attributes and metrics tests (#14282).

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::daily_usage::AiDailyUsageCounter;
use ou_ai::service::CallFailure;
use ou_ai::store::memory::{InMemoryAiStore, InMemoryProject};
use ou_ai::store::{LlmProviderRecord, ProjectAiRow};
use ou_ai::usage::AiUsage;
use ou_ai::{
    cut_text, normalize_metric_model, AiLogRequest, AiService, GenAiMetricOutcome,
    GenAiRequestAttributesInput, GenAiResponseAttributesInput, InMemoryGenAiTelemetrySink,
    LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMToolCall, LLMUsage,
    LlmCallTelemetry, LlmCompletionBackend, LlmError, LlmType, ProjectLlm, RecordedTokenUsage,
    StopReason, TelemetryAttributeValue, LLM_CALL_CONTENT_LIMITS,
};
use ou_db_pg::DbError;
use ou_runtime::own_telemetry::{
    own_telemetry_collector, OtlpAttributeValue, OtlpSpanRecord, OtlpSpanStatus,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tracing::Instrument;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0xAAAA_BBBB_CCCC_4DDD_8EEE_FFFF_0000_1111);

#[derive(Debug, Default)]
struct ScriptedModel {
    replies: Mutex<VecDeque<Result<LLMCompletionResponse, LlmError>>>,
}

impl ScriptedModel {
    fn push(&self, reply: Result<LLMCompletionResponse, LlmError>) {
        self.replies.lock().push_back(reply);
    }
}

#[async_trait]
impl LlmCompletionBackend for ScriptedModel {
    async fn complete(
        &self,
        _request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        self.replies
            .lock()
            .pop_front()
            .unwrap_or_else(|| Err(LlmError::Transport("script exhausted".to_string())))
    }
}

#[test]
fn content_recording_switch_and_cut_text_match_node() {
    for on in [
        "true",
        " TRUE ",
        "span_only",
        "span_and_event",
        "event_only",
    ] {
        assert!(LlmCallTelemetry::is_content_recording_on(Some(on)), "{on}");
    }
    for off in [
        None,
        Some(""),
        Some("false"),
        Some("NO_CONTENT"),
        // No value of a switch.
        Some("1"),
        Some("yes"),
        Some("typo"),
    ] {
        assert!(!LlmCallTelemetry::is_content_recording_on(off), "{off:?}");
    }

    assert_eq!(cut_text("hello", 5), "hello");
    assert_eq!(
        cut_text("abcdef", 3),
        "abc… [3 more characters not recorded]"
    );
    // Emoji is 2 UTF-16 code units: cutting at max_length=2 after "a" must not split the emoji.
    let with_emoji = "a😀b"; // UTF-16 length = 1 + 2 + 1 = 4
    assert_eq!(
        cut_text(with_emoji, 2),
        "a… [3 more characters not recorded]"
    );
    assert_eq!(
        cut_text(with_emoji, 3),
        "a😀… [1 more characters not recorded]"
    );

    // Metric model normalization truncates to 64 chars and defaults empty to "unknown".
    assert_eq!(normalize_metric_model(None), "unknown");
    assert_eq!(normalize_metric_model(Some("   ")), "unknown");
    let long_model = "m".repeat(80);
    assert_eq!(normalize_metric_model(Some(&long_model)).len(), 64);
}

#[test]
fn request_response_failure_attributes_and_bounded_json_match_node() -> TestResult {
    let tool_call = LLMToolCall {
        id: "call_1".to_string(),
        name: "query_logs".to_string(),
        arguments: json!({"service": "checkout", "severity": "error"})
            .as_object()
            .cloned()
            .unwrap_or_default(),
        arguments_parse_error: None,
    };
    let messages = vec![
        LLMMessage::system("You are OneUptime AI."),
        LLMMessage::user("Why is checkout 500?"),
        LLMMessage::assistant(String::new(), Some(vec![tool_call.clone()])),
        LLMMessage::tool("call_1", "3 errors: connection refused"),
    ];

    // Content off: omits system_instructions and input.messages.
    let no_content = LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
        llm_type: LlmType::OpenAI,
        model_name: Some("gpt-5"),
        feature: Some("AI Incident Investigation"),
        conversation_id: Some("run-1"),
        max_tokens: Some(4096),
        temperature: Some(0.2),
        messages: &messages,
        record_content: false,
    });
    assert_eq!(
        no_content.get("gen_ai.operation.name"),
        Some(&TelemetryAttributeValue::String("chat".to_string()))
    );
    assert_eq!(
        no_content.get("gen_ai.system"),
        Some(&TelemetryAttributeValue::String("OpenAI".to_string()))
    );
    assert_eq!(
        no_content.get("gen_ai.provider.name"),
        Some(&TelemetryAttributeValue::String("OpenAI".to_string()))
    );
    assert_eq!(
        no_content.get("gen_ai.request.model"),
        Some(&TelemetryAttributeValue::String("gpt-5".to_string()))
    );
    assert_eq!(
        no_content.get("gen_ai.agent.name"),
        Some(&TelemetryAttributeValue::String(
            "AI Incident Investigation".to_string()
        ))
    );
    assert_eq!(
        no_content.get("gen_ai.conversation.id"),
        Some(&TelemetryAttributeValue::String("run-1".to_string()))
    );
    assert_eq!(
        no_content.get("gen_ai.request.max_tokens"),
        Some(&TelemetryAttributeValue::Int(4096))
    );
    assert_eq!(
        no_content.get("gen_ai.request.temperature"),
        Some(&TelemetryAttributeValue::Float(0.2))
    );
    assert!(!no_content.contains_key("gen_ai.system_instructions"));
    assert!(!no_content.contains_key("gen_ai.input.messages"));

    // Content on: includes system_instructions and structured input.messages.
    let with_content = LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
        llm_type: LlmType::OpenAI,
        model_name: Some("gpt-5"),
        feature: Some("AI Incident Investigation"),
        conversation_id: Some("run-1"),
        max_tokens: Some(4096),
        temperature: Some(0.2),
        messages: &messages,
        record_content: true,
    });
    let sys_json = match with_content.get("gen_ai.system_instructions") {
        Some(TelemetryAttributeValue::String(s)) => serde_json::from_str::<Value>(s)?,
        other => return Err(format!("expected system_instructions, got {other:?}").into()),
    };
    assert_eq!(
        sys_json,
        json!([{"type": "text", "content": "You are OneUptime AI."}])
    );
    let input_json = match with_content.get("gen_ai.input.messages") {
        Some(TelemetryAttributeValue::String(s)) => serde_json::from_str::<Value>(s)?,
        other => return Err(format!("expected input.messages, got {other:?}").into()),
    };
    assert_eq!(input_json.as_array().map(Vec::len), Some(3));
    assert_eq!(input_json[1]["parts"][0]["type"], "tool_call");
    assert_eq!(input_json[2]["parts"][0]["type"], "tool_call_response");
    assert_eq!(input_json[2]["parts"][0]["id"], "call_1");

    // Response attributes (including cached tokens, cost USD, finish_reasons, output messages)
    let response = LLMCompletionResponse {
        content: "Payments DB refused connections.".to_string(),
        tool_calls: None,
        stop_reason: Some(StopReason::ToolUse),
        usage: Some(LLMUsage {
            prompt_tokens: 1_000,
            completion_tokens: 120,
            total_tokens: 1_120,
            cached_input_tokens: Some(400),
            cache_creation_tokens: Some(50),
        }),
        model_name: Some("gpt-5-2026".to_string()),
        reasoning: None,
    };
    let resp_attrs = LlmCallTelemetry::get_response_attributes(&GenAiResponseAttributesInput {
        model_name: response.model_name.as_deref(),
        response: &response,
        usage: response.usage.as_ref(),
        cost_in_usd_cents: Some(25),
        record_content: true,
    });
    assert_eq!(
        resp_attrs.get("gen_ai.response.model"),
        Some(&TelemetryAttributeValue::String("gpt-5-2026".to_string()))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.input_tokens"),
        Some(&TelemetryAttributeValue::Int(1_000))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.output_tokens"),
        Some(&TelemetryAttributeValue::Int(120))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.total_tokens"),
        Some(&TelemetryAttributeValue::Int(1_120))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.cache_read.input_tokens"),
        Some(&TelemetryAttributeValue::Int(400))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.cache_creation.input_tokens"),
        Some(&TelemetryAttributeValue::Int(50))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.usage.cost_usd"),
        Some(&TelemetryAttributeValue::Float(0.25))
    );
    assert_eq!(
        resp_attrs.get("gen_ai.response.finish_reasons"),
        Some(&TelemetryAttributeValue::StringArray(vec![
            "tool_call".to_string()
        ]))
    );
    let out_json = match resp_attrs.get("gen_ai.output.messages") {
        Some(TelemetryAttributeValue::String(s)) => serde_json::from_str::<Value>(s)?,
        other => return Err(format!("expected output.messages, got {other:?}").into()),
    };
    assert_eq!(out_json[0]["finish_reason"], "tool_call");
    assert_eq!(
        out_json[0]["parts"][0]["content"],
        "Payments DB refused connections."
    );

    // Failure attributes: HTTP status code vs error class names
    assert_eq!(
        LlmCallTelemetry::get_failure_attributes(&CallFailure::Llm(LlmError::ProviderHttp {
            status: 429,
            message: "OpenAI API error: rate limited".to_string(),
            provider_message: "rate limited".to_string(),
            hint: None,
        }))
        .get("error.type"),
        Some(&TelemetryAttributeValue::String("429".to_string()))
    );
    assert_eq!(
        LlmCallTelemetry::get_failure_attributes(&CallFailure::Llm(LlmError::SsrfBlocked(
            "blocked".to_string()
        )))
        .get("error.type"),
        Some(&TelemetryAttributeValue::String(
            "EgressGuardException".to_string()
        ))
    );
    assert_eq!(
        LlmCallTelemetry::get_failure_attributes(&CallFailure::Db(DbError::QueryTimeout(
            "timed out".to_string()
        )))
        .get("error.type"),
        Some(&TelemetryAttributeValue::String(
            "TimeoutException".to_string()
        ))
    );

    // Oversized messages are binary-search trimmed under the budget while keeping short messages whole.
    let huge_tool_output = "L".repeat(LLM_CALL_CONTENT_LIMITS.input_messages_json_length + 50_000);
    let oversized = vec![
        LLMMessage::user("Short question"),
        LLMMessage::tool("call_huge", huge_tool_output),
    ];
    let (_, input_msgs) = LlmCallTelemetry::to_input(&oversized);
    let bounded = LlmCallTelemetry::to_bounded_messages_json(
        &input_msgs,
        LLM_CALL_CONTENT_LIMITS.input_messages_json_length,
    );
    assert!(bounded.encode_utf16().count() <= LLM_CALL_CONTENT_LIMITS.input_messages_json_length);
    let parsed_bounded: Value = serde_json::from_str(&bounded)?;
    assert_eq!(parsed_bounded[0]["parts"][0]["content"], "Short question");
    assert!(parsed_bounded[1]["parts"][0]["response"]
        .as_str()
        .is_some_and(|s| s.contains("more characters not recorded]")));

    Ok(())
}

/// What the calls cost is read from their spans, so each is sent, whatever share of the traces is.
/// It holds what was said only where that is asked for.
#[tokio::test]
async fn a_call_to_a_model_is_a_span_that_is_always_sent() -> TestResult {
    let collector = own_telemetry_collector();
    collector.configure(false, true, false, 0.0);
    let tee = collector.tee_subscriber(tracing::Dispatch::none());
    let _traces = tracing::subscriber::set_default(tee);

    let store = Arc::new(InMemoryAiStore::new());
    let ai = ProjectAiRow {
        enable_ai: true,
        ..ProjectAiRow::default()
    };
    let project = InMemoryProject {
        ai,
        ..InMemoryProject::default()
    };
    store.put_project(PROJECT, project);
    store.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        name: Some("Global OpenAI".to_string()),
        llm_type: Some("OpenAI".to_string()),
        model_name: Some("gpt-5".to_string()),
        is_global_llm: true,
        ..LlmProviderRecord::default()
    });
    let model = Arc::new(ScriptedModel::default());
    let ask = |records_content: bool| {
        let usage = AiUsage::new(
            store.clone(),
            store.clone(),
            store.clone(),
            AiDailyUsageCounter::without_valkey(),
            false,
        );
        let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), false, None);
        let (projects, providers, logs) = (store.clone(), store.clone(), store.clone());
        let service = AiService::new(projects, providers, logs, usage, billing, model.clone())
            .with_capture_message_content(records_content);
        let question = vec![LLMMessage::user("What broke?")];
        let asked = AiLogRequest::new(PROJECT, "Ask AI", question);
        // In a request whose own trace is not sent.
        let request = tracing::info_span!("request");
        async move { service.execute_with_logging(asked).await }.instrument(request)
    };
    let says = |span: &OtlpSpanRecord, key: &str, value: OtlpAttributeValue| {
        span.attributes.contains(&(key.to_string(), value))
    };
    for records_content in [true, false] {
        model.push(Ok(LLMCompletionResponse {
            content: "The disk was full.".to_string(),
            tool_calls: None,
            stop_reason: Some(StopReason::Stop),
            usage: Some(LLMUsage {
                prompt_tokens: 1_000,
                completion_tokens: 200,
                total_tokens: 1_200,
                cached_input_tokens: None,
                cache_creation_tokens: None,
            }),
            model_name: Some("gpt-5".to_string()),
            reasoning: None,
        }));
        ask(records_content).await?;
        let spans = collector.drain_spans(100);
        let [call] = spans.as_slice() else {
            return Err(format!("not the call alone: {spans:?}").into());
        };
        assert_eq!((call.name.as_str(), call.kind), ("chat gpt-5", 3));
        assert_eq!(call.status, OtlpSpanStatus::Ok);
        assert!(says(call, "gen_ai.request.model", "gpt-5".into()));
        assert!(says(call, "gen_ai.usage.input_tokens", 1_000.into()));
        let reasons = OtlpAttributeValue::Array(vec!["stop".into()]);
        assert!(says(call, "gen_ai.response.finish_reasons", reasons));
        for key in ["gen_ai.input.messages", "gen_ai.output.messages"] {
            let is_there = call.attributes.iter().any(|(name, _)| name == key);
            assert_eq!(is_there, records_content, "{key}");
        }
    }

    model.push(Err(LlmError::ProviderHttp {
        status: 429,
        message: "OpenAI API error: rate limit".to_string(),
        provider_message: "rate limit".to_string(),
        hint: None,
    }));
    assert!(ask(false).await.is_err());
    let spans = collector.drain_spans(100);
    assert_eq!(spans.len(), 1);
    assert!(says(&spans[0], "error.type", "429".into()));
    assert!(matches!(spans[0].status, OtlpSpanStatus::Error(_)));
    assert_eq!(spans[0].events[0].name, "exception");
    Ok(())
}

#[tokio::test]
async fn ai_service_emits_gen_ai_spans_and_metrics_for_all_four_outcomes() -> TestResult {
    let store = Arc::new(InMemoryAiStore::new());
    store.put_project(
        PROJECT,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 500,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    store.put_provider(LlmProviderRecord {
        id: Uuid::new_v4(),
        project_id: None,
        name: Some("Global OpenAI".to_string()),
        llm_type: Some("OpenAI".to_string()),
        model_name: Some("gpt-5".to_string()),
        is_global_llm: true,
        cost_per_million_tokens_in_usd_cents: Some(1_000),
        ..LlmProviderRecord::default()
    });

    let model = Arc::new(ScriptedModel::default());
    let sink = Arc::new(InMemoryGenAiTelemetrySink::new());
    let usage = AiUsage::new(
        store.clone(),
        store.clone(),
        store.clone(),
        AiDailyUsageCounter::without_valkey(),
        true,
    );
    let billing = AiBilling::new(store.clone(), RechargeGuard::without_valkey(), true, None);
    let service = AiService::new(
        store.clone(),
        store.clone(),
        store.clone(),
        usage,
        billing,
        model.clone(),
    )
    .with_telemetry_sink(sink.clone())
    .with_capture_message_content(true);

    // 1. Success with conversation_id and recorded content
    model.push(Ok(LLMCompletionResponse {
        content: "Fixed root cause.".to_string(),
        tool_calls: None,
        stop_reason: Some(StopReason::Stop),
        usage: Some(LLMUsage {
            prompt_tokens: 1_000,
            completion_tokens: 200,
            total_tokens: 1_200,
            cached_input_tokens: Some(300),
            cache_creation_tokens: Some(100),
        }),
        model_name: Some("gpt-5".to_string()),
        reasoning: None,
    }));
    let mut req = AiLogRequest::new(
        PROJECT,
        "Ask AI",
        vec![
            LLMMessage::system("System prompt."),
            LLMMessage::user("What broke?"),
        ],
    );
    req.conversation_id = Some("conv-42".to_string());
    req.ai_run_id = Some(Uuid::new_v4());
    req.max_tokens = Some(1024);
    req.temperature = Some(0.3);
    service.execute_with_logging(req).await?;

    // 2. Provider error with record_content_in_telemetry = Some(false) and ai_run_id fallback
    model.push(Err(LlmError::ProviderHttp {
        status: 429,
        message: "OpenAI API error: rate limit".to_string(),
        provider_message: "rate limit".to_string(),
        hint: None,
    }));
    let run_id = Uuid::new_v4();
    let mut err_req = AiLogRequest::new(
        PROJECT,
        "Incident Postmortem",
        vec![LLMMessage::user("secret")],
    );
    err_req.ai_run_id = Some(run_id);
    err_req.record_content_in_telemetry = Some(false);
    assert!(service.execute_with_logging(err_req).await.is_err());

    // 3. Insufficient balance refusal
    store.put_project(
        PROJECT,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 0,
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    assert!(service
        .execute_with_logging(AiLogRequest::new(
            PROJECT,
            "Ask AI",
            vec![LLMMessage::user("hi")]
        ))
        .await
        .is_err());

    // 4. Budget exceeded refusal (daily token limit reached)
    store.put_project(
        PROJECT,
        InMemoryProject {
            ai: ProjectAiRow {
                enable_ai: true,
                ai_current_balance_in_usd_cents: 500,
                ai_daily_token_limit: Some(100),
                ..ProjectAiRow::default()
            },
            ..InMemoryProject::default()
        },
    );
    assert!(service
        .execute_with_logging(AiLogRequest::new(
            PROJECT,
            "Ask AI",
            vec![LLMMessage::user("hi")]
        ))
        .await
        .is_err());

    // Verify spans (only calls that reached provider open request/response/failure attributes)
    let spans = sink.spans();
    assert_eq!(spans.len(), 2);
    // Span 0: success
    assert_eq!(
        spans[0].get("gen_ai.conversation.id"),
        Some(&TelemetryAttributeValue::String("conv-42".to_string()))
    );
    assert_eq!(
        spans[0].get("gen_ai.agent.name"),
        Some(&TelemetryAttributeValue::String("Ask AI".to_string()))
    );
    assert!(spans[0].contains_key("gen_ai.system_instructions"));
    assert!(spans[0].contains_key("gen_ai.input.messages"));
    assert!(spans[0].contains_key("gen_ai.output.messages"));
    assert_eq!(
        spans[0].get("gen_ai.usage.total_tokens"),
        Some(&TelemetryAttributeValue::Int(1_200))
    );
    assert!(spans[0].contains_key("gen_ai.usage.cost_usd"));

    // Span 1: error with content suppressed and ai_run_id as conversation id
    assert_eq!(
        spans[1].get("gen_ai.conversation.id"),
        Some(&TelemetryAttributeValue::String(run_id.to_string()))
    );
    assert_eq!(
        spans[1].get("error.type"),
        Some(&TelemetryAttributeValue::String("429".to_string()))
    );
    assert!(!spans[1].contains_key("gen_ai.input.messages"));
    assert!(!spans[1].contains_key("gen_ai.output.messages"));

    // Verify all 4 metric outcomes
    let outcomes: Vec<GenAiMetricOutcome> = sink.metrics().into_iter().map(|m| m.outcome).collect();
    assert_eq!(
        outcomes,
        vec![
            GenAiMetricOutcome::Success,
            GenAiMetricOutcome::Error,
            GenAiMetricOutcome::InsufficientBalance,
            GenAiMetricOutcome::BudgetExceeded,
        ]
    );
    // Duration histogram recorded ONLY for Success and Error (matching Node).
    assert_eq!(sink.durations().len(), 2);
    assert_eq!(sink.durations()[0].outcome, GenAiMetricOutcome::Success);
    assert_eq!(sink.durations()[1].outcome, GenAiMetricOutcome::Error);

    // Token usage counters recorded for input, output, cache_read, cache_creation.
    assert_eq!(
        sink.token_usage(),
        vec![
            RecordedTokenUsage {
                provider: "OpenAI".to_string(),
                model: "gpt-5".to_string(),
                token_type: "input",
                tokens: 1_000,
            },
            RecordedTokenUsage {
                provider: "OpenAI".to_string(),
                model: "gpt-5".to_string(),
                token_type: "output",
                tokens: 200,
            },
            RecordedTokenUsage {
                provider: "OpenAI".to_string(),
                model: "gpt-5".to_string(),
                token_type: "cache_read",
                tokens: 300,
            },
            RecordedTokenUsage {
                provider: "OpenAI".to_string(),
                model: "gpt-5".to_string(),
                token_type: "cache_creation",
                tokens: 100,
            },
        ]
    );

    Ok(())
}
