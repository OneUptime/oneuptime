//! OpenTelemetry GenAI semantic-convention span attributes and metrics for OneUptime's own
//! LLM calls (`Common/Server/Utils/LLM/LLMCallTelemetry.ts` + `AIService.recordGenAiMetrics`,
//! `#14282`).
//!
//! Every call through [`crate::AiService::execute_with_logging`] emits `gen_ai.*` request,
//! response, and failure attributes plus operation count, operation duration, and token usage
//! metrics (by outcome: `success`, `error`, `budget_exceeded`, `insufficient_balance`).
//!
//! Prompt and response content (`gen_ai.system_instructions`, `gen_ai.input.messages`,
//! `gen_ai.output.messages`) is recorded ONLY when the operator opts in via
//! `OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT` (and the request did not set
//! `record_content_in_telemetry = Some(false)`), and is bounded to ~450 KB total by binary-search
//! trimming of the longest text parts first and dropping oldest messages only if needed.

use std::collections::BTreeMap;
use std::fmt;

use ou_config::settings_list::is_switch_on;
use ou_runtime::app_metrics::automation;
use ou_runtime::own_telemetry::{note_all_in_span, own_telemetry_collector};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::Span;

use crate::llm::{
    LLMCompletionResponse, LLMMessage, LLMToolCall, LLMUsage, LlmError, LlmType, MessageRole,
    StopReason,
};
use crate::service::CallFailure;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;

/// Environment variable that opts into recording prompt/answer content on GenAI spans
/// (`CAPTURE_MESSAGE_CONTENT_ENV_VAR`).
pub const CAPTURE_MESSAGE_CONTENT_ENV_VAR: &str =
    "OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT";

/// Bounds on recorded GenAI content JSON lengths (`LLM_CALL_CONTENT_LIMITS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LlmCallContentLimits {
    /// Maximum serialized UTF-16 length of `gen_ai.system_instructions` (64 KiB).
    pub system_instructions_json_length: usize,
    /// Maximum serialized UTF-16 length of `gen_ai.input.messages` (256 KiB).
    pub input_messages_json_length: usize,
    /// Maximum serialized UTF-16 length of `gen_ai.output.messages` (128 KiB).
    pub output_messages_json_length: usize,
    /// Minimum text length before dropping oldest messages instead of trimming shorter (256).
    pub shortest_cut_text_length: usize,
}

/// Node's `LLM_CALL_CONTENT_LIMITS`.
pub const LLM_CALL_CONTENT_LIMITS: LlmCallContentLimits = LlmCallContentLimits {
    system_instructions_json_length: 64 * 1024,
    input_messages_json_length: 256 * 1024,
    output_messages_json_length: 128 * 1024,
    shortest_cut_text_length: 256,
};

/// Maximum length of the `gen_ai.request.model` metric label (`AIService.recordGenAiMetrics`).
pub const MAX_GEN_AI_METRIC_MODEL_LENGTH: usize = 64;

/// A scalar or string-array OpenTelemetry span attribute value.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TelemetryAttributeValue {
    /// String value.
    String(String),
    /// Signed 64-bit integer value.
    Int(i64),
    /// Floating-point value.
    Float(f64),
    /// Boolean value.
    Bool(bool),
    /// String array value (e.g. `gen_ai.response.finish_reasons`).
    StringArray(Vec<String>),
}

/// Ordered attribute map set on a GenAI call span.
pub type GenAiAttributes = BTreeMap<String, TelemetryAttributeValue>;

/// Text content part in OpenTelemetry GenAI message payloads (`GenAiTextPart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenAiTextPart {
    /// Always `"text"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Text body.
    pub content: String,
}

/// Tool-call part in assistant messages (`GenAiToolCallPart`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenAiToolCallPart {
    /// Always `"tool_call"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Tool call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// JSON object of arguments, or a truncated JSON string if it had to be cut.
    pub arguments: Value,
}

/// Tool-response part in tool messages (`GenAiToolCallResponsePart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenAiToolCallResponsePart {
    /// Always `"tool_call_response"`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Tool call identifier being answered.
    pub id: String,
    /// Tool output body.
    pub response: String,
}

/// One content part in a GenAI message (`GenAiPart`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GenAiPart {
    /// Plain text part.
    Text(GenAiTextPart),
    /// Tool invocation part.
    ToolCall(GenAiToolCallPart),
    /// Tool result part.
    ToolCallResponse(GenAiToolCallResponsePart),
}

/// One GenAI message in `gen_ai.input.messages` or `gen_ai.output.messages` (`GenAiMessage`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenAiMessage {
    /// Message role (`"user"`, `"assistant"`, `"tool"`, `"system"`).
    pub role: String,
    /// Ordered parts of this message.
    pub parts: Vec<GenAiPart>,
    /// Output messages only: normalized GenAI finish reason (`"stop"`, `"tool_call"`, `"length"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
}

/// Inputs for [`LlmCallTelemetry::get_request_attributes`].
#[derive(Debug, Clone)]
pub struct GenAiRequestAttributesInput<'a> {
    /// Provider type (`LlmType`).
    pub llm_type: LlmType,
    /// Requested model identifier, if known.
    pub model_name: Option<&'a str>,
    /// Stable `LlmLog.feature` label (set as `gen_ai.agent.name`).
    pub feature: Option<&'a str>,
    /// Conversation / AI run correlation identifier (`gen_ai.conversation.id`).
    pub conversation_id: Option<&'a str>,
    /// Requested output token cap.
    pub max_tokens: Option<u32>,
    /// Requested sampling temperature.
    pub temperature: Option<f64>,
    /// Messages sent to the model.
    pub messages: &'a [LLMMessage],
    /// Whether to record prompt content attributes.
    pub record_content: bool,
}

/// Inputs for [`LlmCallTelemetry::get_response_attributes`].
#[derive(Debug, Clone)]
pub struct GenAiResponseAttributesInput<'a> {
    /// Effective model identifier that answered.
    pub model_name: Option<&'a str>,
    /// Completion answer.
    pub response: &'a LLMCompletionResponse,
    /// Reported token usage.
    pub usage: Option<&'a LLMUsage>,
    /// Billed cost in USD cents, if non-zero.
    pub cost_in_usd_cents: Option<i64>,
    /// Whether to record output content attributes.
    pub record_content: bool,
}

/// Outcome recorded on `gen_ai` metrics (`AIService.recordGenAiMetrics`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GenAiMetricOutcome {
    /// Call completed successfully.
    Success,
    /// Call failed with a provider, transport, or persistence error.
    Error,
    /// Call was refused due to a daily token/spend limit or autonomous lane budget.
    BudgetExceeded,
    /// Call was refused because project AI credits were exhausted.
    InsufficientBalance,
}

impl GenAiMetricOutcome {
    /// Exact OpenTelemetry metric attribute value (`outcome`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::BudgetExceeded => "budget_exceeded",
            Self::InsufficientBalance => "insufficient_balance",
        }
    }
}

/// Metrics payload recorded for one `AiService::execute_with_logging` call.
#[derive(Debug, Clone, PartialEq)]
pub struct GenAiMetricRecord {
    /// Provider name (`gen_ai.provider.name`, e.g. `"OpenAI"`, `"Anthropic"`).
    pub provider: String,
    /// Model name (trimmed, truncated to 64 chars, `"unknown"` when empty).
    pub model: String,
    /// Operation name (always `"chat"`).
    pub operation_name: &'static str,
    /// Outcome label.
    pub outcome: GenAiMetricOutcome,
    /// Duration in milliseconds (clamped >= 0; histogram recorded only for `Success` / `Error`).
    pub duration_ms: u64,
    /// Token usage, present on successful calls that returned usage.
    pub usage: Option<LLMUsage>,
}

/// Pluggable sink receiving GenAI span attributes and metrics from [`crate::AiService`].
pub trait GenAiTelemetrySink: Send + Sync + fmt::Debug {
    /// Records `gen_ai.*` request/response/failure attributes for a call (`setLlmSpanAttributes`).
    fn record_span_attributes(&self, call_id: &str, attributes: GenAiAttributes);
    /// Records `gen_ai` operation count, duration, and token usage metrics (`recordGenAiMetrics`).
    fn record_metrics(&self, record: GenAiMetricRecord);
}

/// Default production sink: says the `gen_ai.*` attributes in the call's span of OneUptime's own
/// traces ([`span_of_call`]), and records the call in its own metrics
/// (`gen_ai.client.operation.count`, `.duration` and `gen_ai.client.token.usage` of the Monitor
/// OneUptime page). Never fails an AI call.
#[derive(Debug, Default, Clone, Copy)]
pub struct TracingGenAiTelemetrySink;

/// The span of a call to `model`. It is sent whatever share of the traces is, with what the call
/// makes in turn: what it cost is looked up there. No span at all while no traces are sent.
pub(crate) fn span_of_call(model: Option<&str>) -> Span {
    if !own_telemetry_collector().traces_enabled() {
        return Span::none();
    }
    let name = format!("chat {}", model.unwrap_or_default());
    tracing::info_span!(
        "chat",
        "otel.name" = name.trim_end(),
        "otel.span_kind" = "client",
        "otel.always_kept" = true,
    )
}

/// Records one call in OneUptime's own metrics, as `AIService.recordGenAiMetrics` did: counted by
/// provider, model, operation and outcome, timed when it reached the model (`success` or
/// `error`), and its tokens by type.
fn record_gen_ai_app_metrics(record: &GenAiMetricRecord) {
    let operation = [
        ("gen_ai.provider.name", record.provider.as_str()),
        ("gen_ai.request.model", record.model.as_str()),
        ("gen_ai.operation.name", record.operation_name),
        ("outcome", record.outcome.as_str()),
    ];
    automation::GEN_AI_OPERATION_COUNT.add(1.0, &operation);
    if matches!(
        record.outcome,
        GenAiMetricOutcome::Success | GenAiMetricOutcome::Error
    ) {
        automation::GEN_AI_OPERATION_DURATION.record(record.duration_ms as f64, &operation);
    }
    if let Some(usage) = &record.usage {
        let (input, output, cache_read, cache_creation) = normalize_metric_token_counts(usage);
        for (token_type, tokens) in [
            ("input", input),
            ("output", output),
            ("cache_read", cache_read),
            ("cache_creation", cache_creation),
        ] {
            if tokens > 0 {
                automation::GEN_AI_TOKEN_USAGE.add(
                    tokens as f64,
                    &[
                        ("gen_ai.provider.name", record.provider.as_str()),
                        ("gen_ai.request.model", record.model.as_str()),
                        ("gen_ai.token.type", token_type),
                    ],
                );
            }
        }
    }
}

impl GenAiTelemetrySink for TracingGenAiTelemetrySink {
    fn record_span_attributes(&self, _call_id: &str, attributes: GenAiAttributes) {
        let said = |value| serde_json::to_value(value).unwrap_or_default();
        note_all_in_span(
            attributes
                .into_iter()
                .map(|(key, value)| (key, said(value))),
        );
    }

    fn record_metrics(&self, record: GenAiMetricRecord) {
        record_gen_ai_app_metrics(&record);
        let (input_tokens, output_tokens, cache_read_tokens, cache_creation_tokens) = record
            .usage
            .as_ref()
            .map(normalize_metric_token_counts)
            .unwrap_or((0, 0, 0, 0));
        let record_duration = matches!(
            record.outcome,
            GenAiMetricOutcome::Success | GenAiMetricOutcome::Error
        );
        tracing::debug!(
            target: "ou_ai::gen_ai::metrics",
            gen_ai_provider_name = %record.provider,
            gen_ai_request_model = %record.model,
            gen_ai_operation_name = %record.operation_name,
            outcome = %record.outcome.as_str(),
            duration_ms = record.duration_ms,
            duration_recorded = record_duration,
            input_tokens,
            output_tokens,
            cached_tokens = cache_read_tokens,
            cache_writes = cache_creation_tokens,
            "gen_ai metrics recorded"
        );
    }
}

/// One aggregated token counter entry recorded by [`InMemoryGenAiTelemetrySink`].
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedTokenUsage {
    /// `gen_ai.provider.name`
    pub provider: String,
    /// `gen_ai.request.model`
    pub model: String,
    /// `gen_ai.token.type`: `"input"`, `"output"`, `"cache_read"`, or `"cache_creation"`.
    pub token_type: &'static str,
    /// Token count added.
    pub tokens: u64,
}

/// One recorded duration histogram observation in [`InMemoryGenAiTelemetrySink`].
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedOperationDuration {
    /// `gen_ai.provider.name`
    pub provider: String,
    /// `gen_ai.request.model`
    pub model: String,
    /// `gen_ai.operation.name` (`"chat"`)
    pub operation_name: &'static str,
    /// `outcome`
    pub outcome: GenAiMetricOutcome,
    /// Duration in ms.
    pub duration_ms: u64,
}

/// In-memory GenAI telemetry sink for unit and integration tests (merges span attributes per
/// call and records exact operation counters, durations, and token usage).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryGenAiTelemetrySink {
    spans: Mutex<BTreeMap<String, GenAiAttributes>>,
    span_order: Mutex<Vec<String>>,
    metrics: Mutex<Vec<GenAiMetricRecord>>,
    durations: Mutex<Vec<RecordedOperationDuration>>,
    token_usage: Mutex<Vec<RecordedTokenUsage>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryGenAiTelemetrySink {
    /// Creates an empty recording sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns merged `gen_ai.*` attributes per call, in call order.
    pub fn spans(&self) -> Vec<GenAiAttributes> {
        let order = self.span_order.lock();
        let spans = self.spans.lock();
        order
            .iter()
            .filter_map(|id| spans.get(id).cloned())
            .collect()
    }

    /// Returns every raw metric record emitted.
    pub fn metrics(&self) -> Vec<GenAiMetricRecord> {
        self.metrics.lock().clone()
    }

    /// Returns every duration observation recorded (only `success` and `error` outcomes).
    pub fn durations(&self) -> Vec<RecordedOperationDuration> {
        self.durations.lock().clone()
    }

    /// Returns every token usage counter increment recorded (`input`, `output`, `cache_read`,
    /// `cache_creation`).
    pub fn token_usage(&self) -> Vec<RecordedTokenUsage> {
        self.token_usage.lock().clone()
    }
}

#[cfg(any(test, feature = "testkit"))]
impl GenAiTelemetrySink for InMemoryGenAiTelemetrySink {
    fn record_span_attributes(&self, call_id: &str, attributes: GenAiAttributes) {
        let mut spans = self.spans.lock();
        if !spans.contains_key(call_id) {
            self.span_order.lock().push(call_id.to_string());
        }
        spans
            .entry(call_id.to_string())
            .or_default()
            .extend(attributes);
    }

    fn record_metrics(&self, record: GenAiMetricRecord) {
        if matches!(
            record.outcome,
            GenAiMetricOutcome::Success | GenAiMetricOutcome::Error
        ) {
            self.durations.lock().push(RecordedOperationDuration {
                provider: record.provider.clone(),
                model: record.model.clone(),
                operation_name: record.operation_name,
                outcome: record.outcome,
                duration_ms: record.duration_ms,
            });
        }
        if let Some(usage) = &record.usage {
            let (input, output, cache_read, cache_creation) = normalize_metric_token_counts(usage);
            let mut token_usage = self.token_usage.lock();
            for (token_type, tokens) in [
                ("input", input),
                ("output", output),
                ("cache_read", cache_read),
                ("cache_creation", cache_creation),
            ] {
                if tokens > 0 {
                    token_usage.push(RecordedTokenUsage {
                        provider: record.provider.clone(),
                        model: record.model.clone(),
                        token_type,
                        tokens,
                    });
                }
            }
        }
        self.metrics.lock().push(record);
    }
}

/// Computes `(input, output, cache_read, cache_creation)` matching `AIService.recordGenAiMetrics`.
pub fn normalize_metric_token_counts(usage: &LLMUsage) -> (u64, u64, u64, u64) {
    let input = if usage.prompt_tokens > 0 {
        usage.prompt_tokens
    } else {
        usage.total_tokens.saturating_sub(usage.completion_tokens)
    };
    let output = usage.completion_tokens;
    let cache_read = usage.cached_input_tokens.unwrap_or(0);
    let cache_creation = usage.cache_creation_tokens.unwrap_or(0);
    (input, output, cache_read, cache_creation)
}

/// Normalizes a metric's model label matching `AIService.recordGenAiMetrics`
/// (trimmed, `"unknown"` when empty, truncated to 64 chars).
pub fn normalize_metric_model(model: Option<&str>) -> String {
    let trimmed = model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or("unknown");
    if trimmed.chars().count() > MAX_GEN_AI_METRIC_MODEL_LENGTH {
        trimmed
            .chars()
            .take(MAX_GEN_AI_METRIC_MODEL_LENGTH)
            .collect()
    } else {
        trimmed.to_string()
    }
}

/// Builds a [`GenAiMetricRecord`] matching `AIService.recordGenAiMetrics`.
pub fn build_gen_ai_metric_record(
    provider: &str,
    model: Option<&str>,
    outcome: GenAiMetricOutcome,
    duration_ms: i64,
    usage: Option<LLMUsage>,
) -> GenAiMetricRecord {
    let provider = if provider.trim().is_empty() {
        "unknown".to_string()
    } else {
        provider.to_string()
    };
    GenAiMetricRecord {
        provider,
        model: normalize_metric_model(model),
        operation_name: "chat",
        outcome,
        duration_ms: u64::try_from(duration_ms.max(0)).unwrap_or(0),
        usage,
    }
}

/// Pure telemetry attribute builder ported from `Common/Server/Utils/LLM/LLMCallTelemetry.ts`.
#[derive(Debug, Clone, Copy)]
pub struct LlmCallTelemetry;

impl LlmCallTelemetry {
    /// Whether `value` turns GenAI prompt/answer content recording on: `true`,
    /// or a word the list of settings reads as it, such as OpenTelemetry's
    /// own `span_only` (`LLMCallTelemetry.isContentRecordingOn`).
    pub fn is_content_recording_on(value: Option<&str>) -> bool {
        is_switch_on(CAPTURE_MESSAGE_CONTENT_ENV_VAR, value)
    }

    /// Reads [`CAPTURE_MESSAGE_CONTENT_ENV_VAR`] from the process environment.
    pub fn is_content_recording_on_env() -> bool {
        let value = std::env::var(CAPTURE_MESSAGE_CONTENT_ENV_VAR).ok();
        Self::is_content_recording_on(value.as_deref())
    }

    /// Builds `gen_ai.*` span attributes known before sending the model request
    /// (`LLMCallTelemetry.getRequestAttributes`).
    pub fn get_request_attributes(input: &GenAiRequestAttributesInput<'_>) -> GenAiAttributes {
        let mut attrs = GenAiAttributes::new();
        let system = format!("{:?}", input.llm_type);
        attrs.insert(
            "gen_ai.operation.name".to_string(),
            TelemetryAttributeValue::String("chat".to_string()),
        );
        attrs.insert(
            "gen_ai.system".to_string(),
            TelemetryAttributeValue::String(system.clone()),
        );
        attrs.insert(
            "gen_ai.provider.name".to_string(),
            TelemetryAttributeValue::String(system),
        );

        if let Some(model) = input.model_name.filter(|m| !m.is_empty()) {
            attrs.insert(
                "gen_ai.request.model".to_string(),
                TelemetryAttributeValue::String(model.to_string()),
            );
        }
        if let Some(feature) = input.feature.filter(|f| !f.is_empty()) {
            attrs.insert(
                "gen_ai.agent.name".to_string(),
                TelemetryAttributeValue::String(feature.to_string()),
            );
        }
        if let Some(conversation_id) = input.conversation_id.filter(|id| !id.is_empty()) {
            attrs.insert(
                "gen_ai.conversation.id".to_string(),
                TelemetryAttributeValue::String(conversation_id.to_string()),
            );
        }
        if let Some(max_tokens) = input.max_tokens {
            attrs.insert(
                "gen_ai.request.max_tokens".to_string(),
                TelemetryAttributeValue::Int(i64::from(max_tokens)),
            );
        }
        if let Some(temperature) = input.temperature.filter(|t| t.is_finite()) {
            attrs.insert(
                "gen_ai.request.temperature".to_string(),
                TelemetryAttributeValue::Float(temperature),
            );
        }

        if input.record_content {
            let (system_instructions, input_messages) = Self::to_input(input.messages);
            if !system_instructions.is_empty() {
                attrs.insert(
                    "gen_ai.system_instructions".to_string(),
                    TelemetryAttributeValue::String(Self::to_bounded_parts_json(
                        &system_instructions,
                        LLM_CALL_CONTENT_LIMITS.system_instructions_json_length,
                    )),
                );
            }
            attrs.insert(
                "gen_ai.input.messages".to_string(),
                TelemetryAttributeValue::String(Self::to_bounded_messages_json(
                    &input_messages,
                    LLM_CALL_CONTENT_LIMITS.input_messages_json_length,
                )),
            );
        }

        attrs
    }

    /// Builds `gen_ai.*` span attributes known once the model answers
    /// (`LLMCallTelemetry.getResponseAttributes`).
    pub fn get_response_attributes(input: &GenAiResponseAttributesInput<'_>) -> GenAiAttributes {
        let mut attrs = GenAiAttributes::new();
        if let Some(model) = input.model_name.filter(|m| !m.is_empty()) {
            attrs.insert(
                "gen_ai.response.model".to_string(),
                TelemetryAttributeValue::String(model.to_string()),
            );
        }
        if let Some(usage) = input.usage {
            attrs.insert(
                "gen_ai.usage.input_tokens".to_string(),
                TelemetryAttributeValue::Int(
                    i64::try_from(usage.prompt_tokens).unwrap_or(i64::MAX),
                ),
            );
            attrs.insert(
                "gen_ai.usage.output_tokens".to_string(),
                TelemetryAttributeValue::Int(
                    i64::try_from(usage.completion_tokens).unwrap_or(i64::MAX),
                ),
            );
            attrs.insert(
                "gen_ai.usage.total_tokens".to_string(),
                TelemetryAttributeValue::Int(i64::try_from(usage.total_tokens).unwrap_or(i64::MAX)),
            );
            if let Some(cache_read) = usage.cached_input_tokens.filter(|&n| n > 0) {
                attrs.insert(
                    "gen_ai.usage.cache_read.input_tokens".to_string(),
                    TelemetryAttributeValue::Int(i64::try_from(cache_read).unwrap_or(i64::MAX)),
                );
            }
            if let Some(cache_creation) = usage.cache_creation_tokens.filter(|&n| n > 0) {
                attrs.insert(
                    "gen_ai.usage.cache_creation.input_tokens".to_string(),
                    TelemetryAttributeValue::Int(i64::try_from(cache_creation).unwrap_or(i64::MAX)),
                );
            }
        }
        if let Some(cost_cents) = input.cost_in_usd_cents.filter(|&c| c != 0) {
            attrs.insert(
                "gen_ai.usage.cost_usd".to_string(),
                TelemetryAttributeValue::Float(cost_cents as f64 / 100.0),
            );
        }
        if let Some(finish_reason) = Self::to_finish_reason(input.response.stop_reason) {
            attrs.insert(
                "gen_ai.response.finish_reasons".to_string(),
                TelemetryAttributeValue::StringArray(vec![finish_reason.to_string()]),
            );
        }
        if input.record_content {
            let output_messages = Self::to_output_messages(input.response);
            attrs.insert(
                "gen_ai.output.messages".to_string(),
                TelemetryAttributeValue::String(Self::to_bounded_messages_json(
                    &output_messages,
                    LLM_CALL_CONTENT_LIMITS.output_messages_json_length,
                )),
            );
        }
        attrs
    }

    /// Builds `error.type` attribute for a failed call (`LLMCallTelemetry.getFailureAttributes`).
    pub fn get_failure_attributes(failure: &CallFailure) -> GenAiAttributes {
        let mut attrs = GenAiAttributes::new();
        attrs.insert(
            "error.type".to_string(),
            TelemetryAttributeValue::String(Self::get_error_type(failure)),
        );
        attrs
    }

    /// Short, fixed failure identifier (`LLMCallTelemetry.getErrorType`): HTTP status code
    /// string when the provider answered with one (`"429"`), else Node's exception class name,
    /// else `"_OTHER"`.
    pub fn get_error_type(failure: &CallFailure) -> String {
        match failure {
            CallFailure::Llm(LlmError::ProviderHttp { status, .. }) => status.to_string(),
            CallFailure::Llm(LlmError::SsrfBlocked(_)) => "EgressGuardException".to_string(),
            CallFailure::Llm(LlmError::AnswerTooLarge { .. }) => {
                "LLMProviderAnswerTooLargeException".to_string()
            }
            CallFailure::Llm(
                LlmError::InvalidConfig(_)
                | LlmError::Unanswered(_)
                | LlmError::UnusableAnswer { .. },
            ) => "BadDataException".to_string(),
            CallFailure::Llm(LlmError::Transport(_) | LlmError::RedirectRefused(_)) => {
                "APIException".to_string()
            }
            CallFailure::Db(err) => match err {
                ou_db_pg::DbError::BadData(_)
                | ou_db_pg::DbError::ReauthenticationRequired { .. }
                | ou_db_pg::DbError::NameTaken { .. }
                | ou_db_pg::DbError::ValueTaken { .. } => "BadDataException".to_string(),
                ou_db_pg::DbError::NotAuthenticated(_) => "NotAuthenticatedException".to_string(),
                ou_db_pg::DbError::NotAuthorized(_)
                | ou_db_pg::DbError::Forbidden(_)
                | ou_db_pg::DbError::SsoRequired(_) => "NotAuthorizedException".to_string(),
                ou_db_pg::DbError::PaymentRequired(_) => "PaymentRequiredException".to_string(),
                ou_db_pg::DbError::NotFound(_) | ou_db_pg::DbError::TenantNotFound(_) => {
                    "NotFoundException".to_string()
                }
                ou_db_pg::DbError::Conflict(_) => "ConflictException".to_string(),
                ou_db_pg::DbError::TooManyRequestsWithRetryAfter { .. } => {
                    "TooManyRequestsException".to_string()
                }
                ou_db_pg::DbError::TooManyRequests(_) => "TooManyRequestsException".to_string(),
                ou_db_pg::DbError::QueryTimeout(_) => "TimeoutException".to_string(),
                ou_db_pg::DbError::Database(_)
                | ou_db_pg::DbError::DatabaseRefusal(_)
                | ou_db_pg::DbError::Failed(_)
                | ou_db_pg::DbError::ServiceUnavailable(_) => "_OTHER".to_string(),
            },
        }
    }

    /// Maps `StopReason` to the GenAI conventions' finish reason (`LLMCallTelemetry.toFinishReason`).
    pub const fn to_finish_reason(stop_reason: Option<StopReason>) -> Option<&'static str> {
        match stop_reason {
            Some(StopReason::Stop) => Some("stop"),
            Some(StopReason::ToolUse) => Some("tool_call"),
            Some(StopReason::Length) => Some("length"),
            Some(StopReason::ContentFilter) => Some("content_filter"),
            None => None,
        }
    }

    /// Splits leading system messages into `system_instructions` and the rest into
    /// `input_messages` (`LLMCallTelemetry.toInput`).
    pub fn to_input(messages: &[LLMMessage]) -> (Vec<GenAiTextPart>, Vec<GenAiMessage>) {
        let mut system_instructions = Vec::new();
        let mut index = 0;
        while index < messages.len() && messages[index].role == MessageRole::System {
            if !messages[index].content.is_empty() {
                system_instructions.push(GenAiTextPart {
                    kind: "text".to_string(),
                    content: messages[index].content.clone(),
                });
            }
            index += 1;
        }
        let mut input_messages = Vec::new();
        for message in &messages[index..] {
            let converted = Self::to_message(message);
            if !converted.parts.is_empty() {
                input_messages.push(converted);
            }
        }
        (system_instructions, input_messages)
    }

    /// Converts an [`LLMCompletionResponse`] into the single output assistant message
    /// (`LLMCallTelemetry.toOutputMessages`).
    pub fn to_output_messages(response: &LLMCompletionResponse) -> Vec<GenAiMessage> {
        vec![GenAiMessage {
            role: "assistant".to_string(),
            parts: Self::to_assistant_parts(&response.content, response.tool_calls.as_deref()),
            finish_reason: Self::to_finish_reason(response.stop_reason).map(str::to_string),
        }]
    }

    /// Serializes `messages` to JSON bounded to `max_json_length` UTF-16 code units
    /// (`LLMCallTelemetry.toBoundedMessagesJson`).
    pub fn to_bounded_messages_json(messages: &[GenAiMessage], max_json_length: usize) -> String {
        to_bounded_json(messages, max_json_length, message_text_length, cut_message)
    }

    /// Serializes `parts` to JSON bounded to `max_json_length` UTF-16 code units
    /// (`LLMCallTelemetry.toBoundedPartsJson`).
    pub fn to_bounded_parts_json(parts: &[GenAiTextPart], max_json_length: usize) -> String {
        to_bounded_json(
            parts,
            max_json_length,
            |part| utf16_len(&part.content),
            |part, max_len| GenAiTextPart {
                kind: part.kind.clone(),
                content: cut_text(&part.content, max_len),
            },
        )
    }

    fn to_message(message: &LLMMessage) -> GenAiMessage {
        match message.role {
            MessageRole::Assistant => GenAiMessage {
                role: "assistant".to_string(),
                parts: Self::to_assistant_parts(&message.content, message.tool_calls.as_deref()),
                finish_reason: None,
            },
            MessageRole::Tool => GenAiMessage {
                role: "tool".to_string(),
                parts: vec![GenAiPart::ToolCallResponse(GenAiToolCallResponsePart {
                    kind: "tool_call_response".to_string(),
                    id: message.tool_call_id.clone().unwrap_or_default(),
                    response: message.content.clone(),
                })],
                finish_reason: None,
            },
            MessageRole::User => GenAiMessage {
                role: "user".to_string(),
                parts: if message.content.is_empty() {
                    Vec::new()
                } else {
                    vec![GenAiPart::Text(GenAiTextPart {
                        kind: "text".to_string(),
                        content: message.content.clone(),
                    })]
                },
                finish_reason: None,
            },
            MessageRole::System => GenAiMessage {
                role: "system".to_string(),
                parts: if message.content.is_empty() {
                    Vec::new()
                } else {
                    vec![GenAiPart::Text(GenAiTextPart {
                        kind: "text".to_string(),
                        content: message.content.clone(),
                    })]
                },
                finish_reason: None,
            },
        }
    }

    fn to_assistant_parts(content: &str, tool_calls: Option<&[LLMToolCall]>) -> Vec<GenAiPart> {
        let mut parts = Vec::new();
        if !content.is_empty() {
            parts.push(GenAiPart::Text(GenAiTextPart {
                kind: "text".to_string(),
                content: content.to_string(),
            }));
        }
        for tool_call in tool_calls.unwrap_or(&[]) {
            parts.push(GenAiPart::ToolCall(GenAiToolCallPart {
                kind: "tool_call".to_string(),
                id: tool_call.id.clone(),
                name: tool_call.name.clone(),
                arguments: Value::Object(tool_call.arguments.clone()),
            }));
        }
        parts
    }
}

/// UTF-16 code unit count (matching JavaScript `String.prototype.length`).
fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Cuts `text` to at most `max_length` UTF-16 code units without splitting a surrogate pair,
/// appending `… [<omitted> more characters not recorded]` (`LLMCallTelemetry.cutText`).
pub fn cut_text(text: &str, max_length: usize) -> String {
    let total_units = utf16_len(text);
    if total_units <= max_length {
        return text.to_string();
    }
    let mut kept_units = 0usize;
    let mut byte_end = 0usize;
    for (idx, ch) in text.char_indices() {
        let ch_units = ch.len_utf16();
        if kept_units + ch_units > max_length {
            break;
        }
        kept_units += ch_units;
        byte_end = idx + ch.len_utf8();
    }
    let omitted = total_units.saturating_sub(kept_units);
    format!(
        "{}… [{omitted} more characters not recorded]",
        &text[..byte_end]
    )
}

fn tool_call_arguments_json(part: &GenAiToolCallPart) -> String {
    match &part.arguments {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| "{}".to_string()),
    }
}

fn part_text_length(part: &GenAiPart) -> usize {
    match part {
        GenAiPart::Text(p) => utf16_len(&p.content),
        GenAiPart::ToolCallResponse(p) => utf16_len(&p.response),
        GenAiPart::ToolCall(p) => utf16_len(&tool_call_arguments_json(p)),
    }
}

fn message_text_length(message: &GenAiMessage) -> usize {
    message
        .parts
        .iter()
        .map(part_text_length)
        .max()
        .unwrap_or(0)
}

fn cut_part(part: &GenAiPart, max_text_length: usize) -> GenAiPart {
    match part {
        GenAiPart::Text(p) => GenAiPart::Text(GenAiTextPart {
            kind: p.kind.clone(),
            content: cut_text(&p.content, max_text_length),
        }),
        GenAiPart::ToolCallResponse(p) => GenAiPart::ToolCallResponse(GenAiToolCallResponsePart {
            kind: p.kind.clone(),
            id: p.id.clone(),
            response: cut_text(&p.response, max_text_length),
        }),
        GenAiPart::ToolCall(p) => {
            let args_json = tool_call_arguments_json(p);
            let arguments = if utf16_len(&args_json) <= max_text_length {
                p.arguments.clone()
            } else {
                Value::String(cut_text(&args_json, max_text_length))
            };
            GenAiPart::ToolCall(GenAiToolCallPart {
                kind: p.kind.clone(),
                id: p.id.clone(),
                name: p.name.clone(),
                arguments,
            })
        }
    }
}

fn cut_message(message: &GenAiMessage, max_text_length: usize) -> GenAiMessage {
    GenAiMessage {
        role: message.role.clone(),
        parts: message
            .parts
            .iter()
            .map(|part| cut_part(part, max_text_length))
            .collect(),
        finish_reason: message.finish_reason.clone(),
    }
}

/// Port of `LLMCallTelemetry.toBoundedJson`:
/// 1. If the full serialized array fits within `max_json_length` UTF-16 units, keep it whole.
/// 2. Otherwise binary-search the largest `max_text_length` in
///    `[shortest_cut_text_length, min(max_json_length, longest_text)]` that fits all items.
/// 3. If even `shortest_cut_text_length` exceeds the budget, keep the newest suffix of cut items
///    that fits within `max_json_length`.
fn to_bounded_json<T, FLen, FCut>(
    items: &[T],
    max_json_length: usize,
    text_length: FLen,
    cut_item: FCut,
) -> String
where
    T: Serialize,
    FLen: Fn(&T) -> usize,
    FCut: Fn(&T, usize) -> T,
{
    let full = serde_json::to_string(items).unwrap_or_else(|_| "[]".to_string());
    if utf16_len(&full) <= max_json_length {
        return full;
    }

    let cut_to = |max_text_length: usize| -> Vec<T> {
        items
            .iter()
            .map(|item| cut_item(item, max_text_length))
            .collect()
    };

    let fits = |max_text_length: usize| -> bool {
        let candidate = serde_json::to_string(&cut_to(max_text_length)).unwrap_or_default();
        utf16_len(&candidate) <= max_json_length
    };

    let mut shortest = LLM_CALL_CONTENT_LIMITS.shortest_cut_text_length;
    if fits(shortest) {
        let longest_text = items.iter().map(&text_length).max().unwrap_or(0);
        let mut longest = max_json_length.min(longest_text);
        while longest.saturating_sub(shortest) > 1 {
            let middle = shortest + (longest - shortest) / 2;
            if fits(middle) {
                shortest = middle;
            } else {
                longest = middle;
            }
        }
        return serde_json::to_string(&cut_to(shortest)).unwrap_or_else(|_| "[]".to_string());
    }

    let cut_items = cut_to(shortest);
    let mut length = 2usize; // "[" + "]"
    let mut first = cut_items.len();
    while first > 0 {
        let item_json = serde_json::to_string(&cut_items[first - 1]).unwrap_or_default();
        let item_length = utf16_len(&item_json) + usize::from(first < cut_items.len());
        if length + item_length > max_json_length {
            break;
        }
        length += item_length;
        first -= 1;
    }
    serde_json::to_string(&cut_items[first..]).unwrap_or_else(|_| "[]".to_string())
}

#[cfg(test)]
#[path = "telemetry_tests.rs"]
mod coverage_tests;
