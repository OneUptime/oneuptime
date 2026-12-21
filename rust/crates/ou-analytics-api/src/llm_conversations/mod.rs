//! AI / LLM conversations list, conversation transcript view, and AI monitor
//! answer-stats preview (`LlmConversationService.ts`, `LlmMessageParser.ts`,
//! `LlmConversationTranscript.ts`, `LlmLogEvents.ts`, `LlmLogEventReader.ts`,
//! `LlmCallCounting.ts`, `LlmCountedCallsSql.ts`, `LlmCallIdentity.ts`,
//! `LlmCallIdentitySql.ts`, `TelemetryAPI.ts`).
//!
//! Routes:
//! - `POST /telemetry/llm/conversations`
//! - `POST /telemetry/llm/conversation`
//! - `POST /telemetry/llm/answer-stats`

mod parser;
mod queries_handlers;
mod transcript;

pub use parser::*;
pub use queries_handlers::*;
pub use transcript::*;

pub(super) use crate::caller::RequestCaller;
pub(super) use crate::scope::{TelemetryReadScope, TelemetryServiceFilter};
pub(super) use crate::telemetry_api::authorize_guarded_read;
pub(super) use crate::{AnalyticsApiError, AnalyticsApiState};
pub(super) use axum::extract::State;
pub(super) use axum::http::StatusCode;
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::Json;
pub(super) use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
pub(super) use ou_db_ch::{
    escape_ilike_pattern, format_clickhouse_datetime64, holds_scrub_hash_token,
    parse_datetime_value, ChParamType, ParamOptions, QuerySettings, Statement,
};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

// ============================================================================
// Constants (matching Common/Types/Telemetry/LlmConversationApi.ts & peers)
// ============================================================================

/// Default page size for `POST /telemetry/llm/conversations`.
pub const LLM_CONVERSATION_PAGE_SIZE: usize = 25;
/// Maximum page size for `POST /telemetry/llm/conversations`.
pub const LLM_CONVERSATION_MAX_PAGE_SIZE: usize = 100;
/// Maximum skip offset for `POST /telemetry/llm/conversations`.
pub const LLM_CONVERSATION_MAX_SKIP: usize = 100_000;
/// Maximum filter text length (`search`, `model`, `person`).
pub const LLM_CONVERSATION_MAX_FILTER_LENGTH: usize = 200;
/// Maximum calls read for a single conversation view.
pub const LLM_CONVERSATION_MAX_CALLS: usize = 500;
/// Padding around `startTime`/`endTime` hints on `POST /telemetry/llm/conversation` (24h).
pub const LLM_CONVERSATION_HINT_PADDING_MS: i64 = 24 * 60 * 60 * 1000;
/// Default lookback on `POST /telemetry/llm/conversation` when no hint is provided (30d).
pub const LLM_CONVERSATION_DEFAULT_LOOKBACK_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Maximum length of a decoded conversation key.
pub const LLM_CONVERSATION_KEY_MAX_LENGTH: usize = 1024;
/// Title line length for `LlmTranscript.title`.
pub const LLM_TRANSCRIPT_TITLE_LENGTH: usize = 140;
/// Preview length for `LlmSpan.toPreview` (used for log-event titles).
pub const LLM_USER_MESSAGE_PREVIEW_LENGTH: usize = 300;
/// Longest JSON string parsed by the message parser (4 MiB).
pub const LLM_MESSAGE_MAX_JSON_LENGTH: usize = 4 * 1024 * 1024;
/// How much of a message text deduplication fingerprints compare.
pub(super) const FINGERPRINT_TEXT_LENGTH: usize = 2000;

/// Carrier window before the query range for counted-calls SQL (10 min).
pub(super) const LLM_CARRIER_WINDOW_BEFORE_MS: i64 = 10 * 60 * 1000;
/// Carrier window after the query range for counted-calls SQL (6 hours).
pub(super) const LLM_CARRIER_WINDOW_AFTER_MS: i64 = 6 * 60 * 60 * 1000;

/// Log event read window padding before/after a call (1 min).
pub(super) const LLM_LOG_EVENT_BEFORE_CALL_MS: i64 = 60 * 1000;
pub(super) const LLM_LOG_EVENT_AFTER_CALL_MS: i64 = 60 * 1000;
/// Title read window after conversation start (9 min, +1 min padding = 10 min).
pub(super) const LLM_LOG_EVENT_TITLE_CALLS_MS: i64 = 9 * 60 * 1000;
/// Maximum log event records returned per read.
pub(super) const LLM_LOG_EVENT_MAX_RECORDS: usize = 20_000;
/// Maximum time windows per log event read.
pub(super) const LLM_LOG_EVENT_MAX_WINDOWS: usize = 100;
/// Maximum title log records read per trace.
pub(super) const LLM_LOG_EVENT_TITLE_RECORDS_PER_TRACE: usize = 50;
/// Timeout in seconds for secondary GenAI log event queries.
pub(super) const LLM_LOG_EVENT_TIMEOUT_SECS: u32 = 12;

/// AI / LLM monitor default window (15 min) and caps.
pub(super) const LLM_MONITOR_DEFAULT_WINDOW_SECONDS: i64 = 900;
pub(super) const LLM_MONITOR_MAX_WINDOW_SECONDS: i64 = 7 * 24 * 60 * 60;
pub(super) const LLM_MONITOR_MAX_SLOW_ANSWER_SECONDS: f64 = (24 * 60 * 60) as f64;
pub(super) const LLM_MONITOR_MAX_MODEL_LENGTH: usize = 200;

/// Hidden person/team group sentinel (`LLM_USAGE_HIDDEN_GROUP_KEY`).
pub const LLM_USAGE_HIDDEN_GROUP_KEY: &str = "[REDACTED]";
pub(super) const SCRUB_REDACTED_PLACEHOLDER: &str = "[REDACTED]";
pub(super) const SCRUB_MASK_MARK: &str = "***";
pub(super) const SCRUB_HASH_TOKEN_SQL_PATTERN: &str = r"\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\]";

pub(super) const CONVERSATION_PREFIX: &str = "c:";
pub(super) const REQUEST_PREFIX: &str = "t:";
pub(super) const NANOS_PER_MILLI: u64 = 1_000_000;

pub(super) const LLM_LOG_EVENT_NAME_ATTR: &str = "event.name";
pub(super) const LLM_INFERENCE_DETAILS_EVENT_NAME: &str =
    "gen_ai.client.inference.operation.details";
pub(super) const LLM_EVALUATION_RESULT_EVENT_NAME: &str = "gen_ai.evaluation.result";
pub(super) const LLM_EVENT_CONTENT_ATTR: &str = "gen_ai.event.content";

pub(super) const LLM_PROMPT_EVENT_NAMES: &[&str] = &[
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
];
pub(super) const LLM_COMPLETION_EVENT_NAMES: &[&str] = &["gen_ai.choice"];
pub(super) const LLM_CONTENT_EVENT_NAMES: &[&str] = &[
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
    "gen_ai.choice",
    LLM_INFERENCE_DETAILS_EVENT_NAME,
];
pub(super) const LLM_TITLE_EVENT_NAMES: &[&str] =
    &["gen_ai.user.message", LLM_INFERENCE_DETAILS_EVENT_NAME];
pub(super) const LLM_INFERENCE_DETAILS_CONTENT_ATTRS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.output.messages",
    "gen_ai.system_instructions",
];

pub(super) const LLM_PROMPT_JSON_KEYS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.prompt",
    "ai.prompt.messages",
    "input.value",
];
pub(super) const LLM_COMPLETION_JSON_KEYS: &[&str] = &[
    "gen_ai.output.messages",
    "gen_ai.completion",
    "ai.response.text",
    "output.value",
];
pub(super) const LLM_SYSTEM_INSTRUCTIONS_KEYS: &[&str] = &["gen_ai.system_instructions"];
pub(super) const LLM_FINISH_REASON_KEYS: &[&str] = &[
    "gen_ai.response.finish_reasons",
    "gen_ai.response.finish_reason",
    "llm.response.finish_reason",
    "ai.response.finishReason",
];
pub(super) const LLM_ERROR_TYPE_KEYS: &[&str] = &["error.type"];
pub(super) const LLM_RESPONSE_TOOL_CALLS_KEYS: &[&str] = &["ai.response.toolCalls"];
pub(super) const LLM_TOOL_NAME_KEYS: &[&str] =
    &["gen_ai.tool.name", "tool.name", "ai.toolCall.name"];
pub(super) const LLM_TOOL_CALL_ID_KEYS: &[&str] = &["gen_ai.tool.call.id", "ai.toolCall.id"];
pub(super) const LLM_TOOL_CALL_ARGS_KEYS: &[&str] = &[
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];
pub(super) const LLM_TOOL_CALL_RESULT_KEYS: &[&str] = &[
    "gen_ai.tool.call.result",
    "ai.toolCall.result",
    "output.value",
];

// ============================================================================
// Wire Contract Types
// ============================================================================

/// Kind of conversation key (`conversation` vs `request`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmConversationKeyKind {
    /// Calls sharing a `llmConversationId` (`"c:<id>"`).
    Conversation,
    /// Calls of one trace reporting no conversation id (`"t:<32-hex>"`).
    Request,
}

/// Decoded conversation key (`LlmConversationKeyUtil`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmConversationKey {
    /// Whether grouped by conversation id or trace id.
    pub kind: LlmConversationKeyKind,
    /// Conversation id or lowercased 32-hex trace id.
    pub value: String,
}

impl LlmConversationKey {
    /// Encodes as `"c:<value>"` or `"t:<value>"`.
    pub fn encode(&self) -> String {
        match self.kind {
            LlmConversationKeyKind::Conversation => format!("{CONVERSATION_PREFIX}{}", self.value),
            LlmConversationKeyKind::Request => format!("{REQUEST_PREFIX}{}", self.value),
        }
    }

    /// Decodes a wire key, rejecting invalid prefixes, empty values, non-32-hex
    /// trace ids, or values exceeding `LLM_CONVERSATION_KEY_MAX_LENGTH`.
    pub fn decode(raw: Option<&str>) -> Option<Self> {
        let raw = raw?;
        if raw.len() > LLM_CONVERSATION_KEY_MAX_LENGTH {
            return None;
        }
        if let Some(val) = raw.strip_prefix(CONVERSATION_PREFIX) {
            if !val.is_empty() {
                return Some(Self {
                    kind: LlmConversationKeyKind::Conversation,
                    value: val.to_string(),
                });
            }
            return None;
        }
        if let Some(val) = raw.strip_prefix(REQUEST_PREFIX) {
            let lower = val.to_ascii_lowercase();
            if is_trace_id(&lower) {
                return Some(Self {
                    kind: LlmConversationKeyKind::Request,
                    value: lower,
                });
            }
            return None;
        }
        None
    }
}

pub(super) fn is_trace_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Known AI answer issues (`LlmAnswerIssue` in display order).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LlmAnswerIssue {
    /// Call ended in error.
    #[serde(rename = "failed")]
    Failed,
    /// Model refused or safety filter blocked.
    #[serde(rename = "refused")]
    Refused,
    /// Hit token limit.
    #[serde(rename = "cut_off")]
    CutOff,
    /// Successful answer with no text, tool call, or media.
    #[serde(rename = "empty")]
    Empty,
    /// Evaluation marked answer bad.
    #[serde(rename = "flagged")]
    Flagged,
}

pub(super) const ALL_ISSUES: [LlmAnswerIssue; 5] = [
    LlmAnswerIssue::Failed,
    LlmAnswerIssue::Refused,
    LlmAnswerIssue::CutOff,
    LlmAnswerIssue::Empty,
    LlmAnswerIssue::Flagged,
];

impl LlmAnswerIssue {
    /// Stored ClickHouse / wire string value.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Failed => "failed",
            Self::Refused => "refused",
            Self::CutOff => "cut_off",
            Self::Empty => "empty",
            Self::Flagged => "flagged",
        }
    }

    /// ClickHouse SELECT alias base (`failedCount`, `refusedCount`, ...).
    pub(super) const fn count_alias(self) -> &'static str {
        match self {
            Self::Failed => "failedCount",
            Self::Refused => "refusedCount",
            Self::CutOff => "cutOffCount",
            Self::Empty => "emptyCount",
            Self::Flagged => "flaggedCount",
        }
    }

    /// Parses one wire value.
    pub fn from_str_opt(raw: &str) -> Option<Self> {
        match raw.trim() {
            "failed" => Some(Self::Failed),
            "refused" => Some(Self::Refused),
            "cut_off" => Some(Self::CutOff),
            "empty" => Some(Self::Empty),
            "flagged" => Some(Self::Flagged),
            _ => None,
        }
    }

    /// Deduplicates and orders raw issue strings in canonical display order.
    pub fn from_values(raw: Option<&Value>) -> Vec<Self> {
        let Some(arr) = raw.and_then(Value::as_array) else {
            return Vec::new();
        };
        let present: HashSet<Self> = arr
            .iter()
            .filter_map(Value::as_str)
            .filter_map(Self::from_str_opt)
            .collect();
        ALL_ISSUES
            .iter()
            .copied()
            .filter(|i| present.contains(i))
            .collect()
    }
}

/// Issue filter on the conversation list (`"any"` or one specific issue).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LlmIssueFilter {
    Any,
    One(LlmAnswerIssue),
}

/// Sort order for `POST /telemetry/llm/conversations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LlmConversationSort {
    Newest,
    Oldest,
    MostExpensive,
    Slowest,
    MostCalls,
}

impl LlmConversationSort {
    pub(super) fn from_value(v: Option<&Value>) -> Self {
        match v.and_then(Value::as_str) {
            Some("oldest") => Self::Oldest,
            Some("most_expensive") => Self::MostExpensive,
            Some("slowest") => Self::Slowest,
            Some("most_calls") => Self::MostCalls,
            _ => Self::Newest,
        }
    }

    pub(super) const fn order_by_sql(self) -> &'static str {
        match self {
            Self::Oldest => "startedAtMs ASC, conversationKey ASC",
            Self::MostExpensive => "costUsd DESC, startedAtMs DESC, conversationKey ASC",
            Self::Slowest => "slowestAnswerNano DESC, startedAtMs DESC, conversationKey ASC",
            Self::MostCalls => "callCount DESC, startedAtMs DESC, conversationKey ASC",
            Self::Newest => "startedAtMs DESC, conversationKey ASC",
        }
    }
}

/// Classification of one AI span (`LlmCallKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmCallKind {
    /// Model response generation.
    Answer,
    /// Agent/chain/workflow wrapper.
    Agent,
    /// Tool execution.
    Tool,
    /// Embeddings.
    Embedding,
    /// Retrieval / rerank / vector search.
    Retrieval,
    /// Other GenAI span.
    Other,
}

impl LlmCallKind {
    /// Parses a stored `llmCallKind` column value.
    pub fn from_stored(raw: &str) -> Option<Self> {
        match raw.trim() {
            "answer" => Some(Self::Answer),
            "agent" => Some(Self::Agent),
            "tool" => Some(Self::Tool),
            "embedding" => Some(Self::Embedding),
            "retrieval" => Some(Self::Retrieval),
            "other" => Some(Self::Other),
            _ => None,
        }
    }

    /// Infers kind for pre-column rows (`LlmCallKindUtil.getKind`).
    pub fn infer(operation: &str, model: &str, tool_name: &str, agent_name: &str) -> Self {
        let op = operation.trim().to_ascii_lowercase();
        match op.as_str() {
            "chat" | "text_completion" | "generate_content" | "completion" | "llm"
            | "completions" | "chat_completion" | "chat.completions" | "generate"
            | "generation" | "responses" | "response" => return Self::Answer,
            "execute_tool" | "tool" | "tool_call" | "function" | "function_call" => {
                return Self::Tool
            }
            "invoke_agent" | "create_agent" | "invoke_workflow" | "plan" | "agent" | "chain"
            | "workflow" | "task" => return Self::Agent,
            "embeddings" | "embedding" | "embed" => return Self::Embedding,
            "retrieval" | "search_memory" | "retriever" | "reranker" | "rerank" | "retrieve"
            | "vector_search" => return Self::Retrieval,
            _ => {}
        }
        if !op.is_empty() {
            return if !tool_name.trim().is_empty() {
                Self::Tool
            } else {
                Self::Other
            };
        }
        if !tool_name.trim().is_empty() {
            return Self::Tool;
        }
        if !model.trim().is_empty() {
            return Self::Answer;
        }
        if !agent_name.trim().is_empty() {
            return Self::Agent;
        }
        Self::Other
    }
}

/// Whether GenAI log events were read for a conversation view (`LlmLogEventsRead`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmLogEventsRead {
    /// No answer lacked prompt/answer on its span.
    #[serde(rename = "notNeeded")]
    NotNeeded,
    /// Log events were read and merged.
    #[serde(rename = "read")]
    Read,
    /// Caller could not read logs for at least one service.
    #[serde(rename = "notAllowed")]
    NotAllowed,
    /// Log read query failed / timed out.
    #[serde(rename = "failed")]
    Failed,
}

/// One evaluation result attached to an answer span (`LlmEvaluationResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmEvaluationResult {
    /// Evaluation name.
    pub name: String,
    /// Score label.
    pub label: String,
    /// Numeric score, when finite.
    pub score: Option<f64>,
    /// Optional explanation.
    pub explanation: String,
}

/// Part kind in a normalized message (`LlmMessagePartType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmMessagePartType {
    /// Plain text.
    #[serde(rename = "text")]
    Text,
    /// Model reasoning / thinking.
    #[serde(rename = "reasoning")]
    Reasoning,
    /// Tool invocation requested by model.
    #[serde(rename = "tool_call")]
    ToolCall,
    /// Tool execution output returned to model.
    #[serde(rename = "tool_result")]
    ToolResult,
    /// Media attachment (image/audio/video/file).
    #[serde(rename = "media")]
    Media,
    /// Provider refusal content.
    #[serde(rename = "refusal")]
    Refusal,
    /// Unrecognized structured part rendered as JSON.
    #[serde(rename = "other")]
    Other,
}

/// One normalized message part (`LlmMessagePart`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmMessagePart {
    /// Part type discriminator.
    #[serde(rename = "type")]
    pub part_type: LlmMessagePartType,
    /// Text, reasoning, refusal, tool result, or description.
    pub text: String,
    /// Tool call identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Tool name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    /// Tool call arguments (pretty JSON when structured).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments: Option<String>,
    /// Media modality (`image`, `audio`, `video`, `file`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modality: Option<String>,
    /// Media MIME type.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// External URI or provider file id (inline `data:` URIs stripped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uri: Option<String>,
}

impl LlmMessagePart {
    pub(super) fn text(text: impl Into<String>) -> Self {
        Self {
            part_type: LlmMessagePartType::Text,
            text: text.into(),
            tool_call_id: None,
            tool_name: None,
            arguments: None,
            modality: None,
            mime_type: None,
            uri: None,
        }
    }

    pub(super) fn reasoning(text: impl Into<String>) -> Self {
        Self {
            part_type: LlmMessagePartType::Reasoning,
            text: text.into(),
            tool_call_id: None,
            tool_name: None,
            arguments: None,
            modality: None,
            mime_type: None,
            uri: None,
        }
    }

    pub(super) fn refusal(text: impl Into<String>) -> Self {
        Self {
            part_type: LlmMessagePartType::Refusal,
            text: text.into(),
            tool_call_id: None,
            tool_name: None,
            arguments: None,
            modality: None,
            mime_type: None,
            uri: None,
        }
    }

    pub(super) fn other(text: impl Into<String>) -> Self {
        Self {
            part_type: LlmMessagePartType::Other,
            text: text.into(),
            tool_call_id: None,
            tool_name: None,
            arguments: None,
            modality: None,
            mime_type: None,
            uri: None,
        }
    }
}

/// One normalized prompt/completion message (`LlmMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmMessage {
    /// Normalized role (`system`, `user`, `assistant`, `tool`, ...).
    pub role: String,
    /// Optional participant name.
    pub name: String,
    /// Ordered parts of this message.
    pub parts: Vec<LlmMessagePart>,
    /// Lowercased finish reason, when present.
    pub finish_reason: String,
}

/// Structured tool run info on an `execute_tool` span (`LlmToolRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmToolRun {
    /// Tool call ID.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Tool input arguments.
    pub arguments: String,
    /// Tool output result.
    pub result: String,
}

/// Parsed prompt, answer, tool, and evaluation content of one LLM call (`LlmCallContent`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlmCallContent {
    /// System prompt sent outside chat history.
    pub system_instructions: String,
    /// Input messages sent to the model.
    pub input: Vec<LlmMessage>,
    /// Output choices returned by the model.
    pub output: Vec<LlmMessage>,
    /// Lowercased deduplicated finish reasons.
    pub finish_reasons: Vec<String>,
    /// Tool invocation details for `execute_tool` spans.
    pub tool: Option<LlmToolRun>,
    /// Evaluation results attached as span events.
    pub evaluations: Vec<LlmEvaluationResult>,
    /// `error.type` attribute value.
    pub error_type: String,
}

/// Normalized call passed into the transcript builder (`LlmConversationCall`).
#[derive(Debug, Clone, PartialEq)]
pub struct LlmConversationCall {
    /// Span ID.
    pub span_id: String,
    /// Trace ID.
    pub trace_id: String,
    /// Parent span ID (`""` when root).
    pub parent_span_id: String,
    /// Span operation name.
    pub name: String,
    /// Start epoch ms.
    pub start_ms: i64,
    /// End epoch ms.
    pub end_ms: i64,
    /// Whether span status is `Error` (`statusCode == 2`).
    pub status_is_error: bool,
    /// Span status message.
    pub status_message: String,
    /// Call kind.
    pub kind: LlmCallKind,
    /// Model name (response model falling back to request model).
    pub model: String,
    /// Provider / system name.
    pub provider: String,
    /// Agent name.
    pub agent_name: String,
    /// Tool name.
    pub tool_name: String,
    /// Input token count.
    pub input_tokens: i64,
    /// Output token count.
    pub output_tokens: i64,
    /// Total cost in USD.
    pub cost_usd: f64,
    /// Answer issues.
    pub issues: Vec<LlmAnswerIssue>,
    /// Person label (`read_llm_call_person`).
    pub user_label: String,
    /// Primary service ID.
    pub service_id: String,
    /// Parsed call content.
    pub content: LlmCallContent,
}

/// Step kind in a transcript (`LlmTranscriptStepType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LlmTranscriptStepType {
    /// Mid-conversation system prompt change.
    #[serde(rename = "instructions")]
    Instructions,
    /// User message.
    #[serde(rename = "user")]
    UserMessage,
    /// Assistant message.
    #[serde(rename = "assistant")]
    AssistantMessage,
    /// Tool invocation card.
    #[serde(rename = "tool_call")]
    ToolCall,
    /// Tool result card.
    #[serde(rename = "tool_result")]
    ToolResult,
    /// Quiet activity line (embedding / retrieval).
    #[serde(rename = "activity")]
    Activity,
    /// Failed call / tool error.
    #[serde(rename = "failure")]
    Failure,
    /// Model call whose content was not recorded.
    #[serde(rename = "silent_answer")]
    SilentAnswer,
}

/// Per-call metadata attached to every transcript step (`LlmTranscriptCallMeta`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTranscriptCallMeta {
    /// Span ID.
    pub span_id: String,
    /// Trace ID.
    pub trace_id: String,
    /// Call kind.
    pub kind: LlmCallKind,
    /// Span name.
    pub name: String,
    /// Model name.
    pub model: String,
    /// Provider name.
    pub provider: String,
    /// Agent name.
    pub agent_name: String,
    /// Start epoch ms.
    pub start_ms: i64,
    /// End epoch ms (`>= start_ms`).
    pub end_ms: i64,
    /// Duration in ms (`>= 0`).
    pub duration_ms: i64,
    /// Input tokens.
    pub input_tokens: i64,
    /// Output tokens.
    pub output_tokens: i64,
    /// Cost in USD.
    pub cost_usd: f64,
    /// Finish reasons.
    pub finish_reasons: Vec<String>,
    /// Issues on this call.
    pub issues: Vec<LlmAnswerIssue>,
    /// Evaluation results on this call.
    pub evaluations: Vec<LlmEvaluationResult>,
    /// Error message (`statusMessage` or `error.type`).
    pub error_message: String,
}

/// One step in a conversation transcript (`LlmTranscriptStep`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTranscriptStep {
    /// Stable ID within the transcript: `"{spanId}:{n}"`.
    pub id: String,
    /// Step kind.
    #[serde(rename = "type")]
    pub step_type: LlmTranscriptStepType,
    /// Epoch ms when this step occurred.
    pub at_ms: i64,
    /// Metadata of the call that carried/produced this step.
    pub call: LlmTranscriptCallMeta,
    /// Text body.
    pub text: String,
    /// Extracted reasoning text.
    pub reasoning: String,
    /// Media attachments.
    pub media: Vec<LlmMessagePart>,
    /// Tool call identifier.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Tool call arguments.
    pub tool_arguments: String,
    /// True when reconstructed only from history in a later call.
    pub from_history: bool,
}

/// Full conversation transcript (`LlmTranscript`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmTranscript {
    /// Ordered transcript steps.
    pub steps: Vec<LlmTranscriptStep>,
    /// Initial system prompt (`""` if none).
    pub instructions: String,
    /// One-line title (first user question, max 140 chars).
    pub title: String,
    /// Conversation start epoch ms.
    pub start_ms: i64,
    /// Conversation end epoch ms.
    pub end_ms: i64,
    /// Total calls in transcript.
    pub call_count: usize,
    /// Number of `Answer` calls.
    pub answer_count: usize,
    /// Number of `UserMessage` steps.
    pub user_message_count: usize,
    /// Deduplicated total cost in USD.
    pub cost_usd: f64,
    /// Deduplicated total input tokens.
    pub input_tokens: i64,
    /// Deduplicated total output tokens.
    pub output_tokens: i64,
    /// Per-issue call counts (all 5 `LlmAnswerIssue` keys).
    pub issue_counts: Map<String, Value>,
    /// Distinct model names.
    pub models: Vec<String>,
    /// Distinct people labels.
    pub users: Vec<String>,
    /// Distinct service IDs.
    pub service_ids: Vec<String>,
    /// True if any call recorded prompt/answer/tool content.
    pub content_recorded: bool,
}

/// Conversation list item (`LlmConversationListItem`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmConversationListItem {
    /// Encoded key (`"c:<id>"` or `"t:<traceId>"`).
    pub key: String,
    /// `"conversation"` or `"request"`.
    pub kind: LlmConversationKeyKind,
    /// Conversation ID (`""` for trace-grouped requests).
    pub conversation_id: String,
    /// First trace ID of the conversation.
    pub trace_id: String,
    /// First user prompt preview (`""` if not recorded).
    pub title: String,
    /// Start timestamp (ISO 8601).
    pub started_at: String,
    /// End timestamp (ISO 8601).
    pub ended_at: String,
    /// Duration in ms.
    pub duration_ms: i64,
    /// Total AI calls.
    pub call_count: i64,
    /// Total answer calls.
    pub answer_count: i64,
    /// Deduplicated cost in USD.
    pub cost_usd: f64,
    /// Deduplicated input tokens.
    pub input_tokens: i64,
    /// Deduplicated output tokens.
    pub output_tokens: i64,
    /// Per-issue call counts (all 5 keys).
    pub issue_counts: Map<String, Value>,
    /// Slowest answer duration in ms.
    pub slowest_answer_ms: i64,
    /// Up to 5 distinct models.
    pub models: Vec<String>,
    /// Up to 5 distinct people labels.
    pub people: Vec<String>,
    /// Up to 5 distinct service IDs.
    pub service_ids: Vec<String>,
    /// Up to 5 distinct agent names.
    pub agents: Vec<String>,
}

/// Summary above the conversation list (`LlmConversationSummary`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmConversationSummary {
    /// Total matching conversations.
    pub conversation_count: i64,
    /// Total calls across matching conversations.
    pub call_count: i64,
    /// Total answers across matching conversations.
    pub answer_count: i64,
    /// Calls with at least one issue.
    pub problem_call_count: i64,
    /// Conversations with at least one problem call.
    pub problem_conversation_count: i64,
    /// Per-issue conversation counts (all 5 keys).
    pub issue_conversation_counts: Map<String, Value>,
    /// Deduplicated total cost in USD.
    pub cost_usd: f64,
    /// Deduplicated total input tokens.
    pub input_tokens: i64,
    /// Deduplicated total output tokens.
    pub output_tokens: i64,
    /// Median answer latency in ms (`None` when `answer_count == 0`).
    pub median_answer_ms: Option<i64>,
    /// P95 answer latency in ms (`None` when `answer_count == 0`).
    pub p95_answer_ms: Option<i64>,
}

/// Response body of `POST /telemetry/llm/conversations`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmConversationListResponse {
    /// Summary when `includeSummary: true`, else `null`.
    pub summary: Option<LlmConversationSummary>,
    /// Page of conversations.
    pub conversations: Vec<LlmConversationListItem>,
    /// True when more pages follow.
    pub has_more: bool,
}

/// Response body of `POST /telemetry/llm/conversation`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmConversationDetailResponse {
    /// Encoded key.
    pub key: String,
    /// Key kind (`"conversation"` or `"request"`).
    pub kind: LlmConversationKeyKind,
    /// Conversation id (`""` for request keys).
    pub conversation_id: String,
    /// Built transcript.
    pub transcript: LlmTranscript,
    /// True when more than `LLM_CONVERSATION_MAX_CALLS` calls exist.
    pub truncated: bool,
    /// Whether GenAI log events were read.
    pub log_events: LlmLogEventsRead,
}

/// Response body of `POST /telemetry/llm/answer-stats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmAnswerStatsResponse {
    /// Total answers in window.
    pub answer_count: i64,
    /// Bad answers in window.
    pub bad_answer_count: i64,
    /// 0..100 rounded to 2 decimal places.
    pub bad_answer_percent: f64,
    /// Window start (ISO 8601).
    pub start_time: String,
    /// Window end (ISO 8601).
    pub end_time: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn conversation_key_and_answer_issue_round_trip_and_reject_invalid() {
        let conv = LlmConversationKey {
            kind: LlmConversationKeyKind::Conversation,
            value: "conv-123".into(),
        };
        assert_eq!(conv.encode(), "c:conv-123");
        assert_eq!(LlmConversationKey::decode(Some("c:conv-123")), Some(conv));

        let tid = "0123456789abcdef0123456789abcdef";
        let req = LlmConversationKey::decode(Some(&format!("t:{}", tid.to_uppercase())));
        assert_eq!(
            req,
            Some(LlmConversationKey {
                kind: LlmConversationKeyKind::Request,
                value: tid.into(),
            })
        );
        if let Some(r) = req {
            assert_eq!(r.encode(), format!("t:{tid}"));
        }

        assert!(LlmConversationKey::decode(None).is_none());
        assert!(LlmConversationKey::decode(Some("c:")).is_none());
        assert!(LlmConversationKey::decode(Some("t:short")).is_none());
        assert!(LlmConversationKey::decode(Some("x:other")).is_none());
        let too_long = format!("c:{}", "a".repeat(LLM_CONVERSATION_KEY_MAX_LENGTH + 5));
        assert!(LlmConversationKey::decode(Some(&too_long)).is_none());

        for (raw, issue) in [
            ("failed", LlmAnswerIssue::Failed),
            ("refused", LlmAnswerIssue::Refused),
            ("cut_off", LlmAnswerIssue::CutOff),
            ("empty", LlmAnswerIssue::Empty),
            ("flagged", LlmAnswerIssue::Flagged),
        ] {
            assert_eq!(LlmAnswerIssue::from_str_opt(raw), Some(issue));
            assert_eq!(issue.as_str(), raw);
        }
        assert!(LlmAnswerIssue::from_str_opt("unknown").is_none());
        let ordered = LlmAnswerIssue::from_values(Some(&json!([
            "flagged", "failed", "failed", "bad", "empty", "refused", "cut_off"
        ])));
        assert_eq!(ordered.len(), 5);
        assert!(LlmAnswerIssue::from_values(None).is_empty());
    }
}
