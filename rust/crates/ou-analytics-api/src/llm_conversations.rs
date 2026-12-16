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

use crate::caller::RequestCaller;
use crate::scope::{TelemetryReadScope, TelemetryServiceFilter};
use crate::telemetry_api::authorize_guarded_read;
use crate::{AnalyticsApiError, AnalyticsApiState};
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, TimeZone, Utc};
use ou_db_ch::{
    escape_ilike_pattern, format_clickhouse_datetime64, holds_scrub_hash_token,
    parse_datetime_value, ChParamType, ParamOptions, QuerySettings, Statement,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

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
const FINGERPRINT_TEXT_LENGTH: usize = 2000;

/// Carrier window before the query range for counted-calls SQL (10 min).
const LLM_CARRIER_WINDOW_BEFORE_MS: i64 = 10 * 60 * 1000;
/// Carrier window after the query range for counted-calls SQL (6 hours).
const LLM_CARRIER_WINDOW_AFTER_MS: i64 = 6 * 60 * 60 * 1000;

/// Log event read window padding before/after a call (1 min).
const LLM_LOG_EVENT_BEFORE_CALL_MS: i64 = 60 * 1000;
const LLM_LOG_EVENT_AFTER_CALL_MS: i64 = 60 * 1000;
/// Title read window after conversation start (9 min, +1 min padding = 10 min).
const LLM_LOG_EVENT_TITLE_CALLS_MS: i64 = 9 * 60 * 1000;
/// Maximum log event records returned per read.
const LLM_LOG_EVENT_MAX_RECORDS: usize = 20_000;
/// Maximum time windows per log event read.
const LLM_LOG_EVENT_MAX_WINDOWS: usize = 100;
/// Maximum title log records read per trace.
const LLM_LOG_EVENT_TITLE_RECORDS_PER_TRACE: usize = 50;
/// Timeout in seconds for secondary GenAI log event queries.
const LLM_LOG_EVENT_TIMEOUT_SECS: u32 = 12;

/// AI / LLM monitor default window (15 min) and caps.
const LLM_MONITOR_DEFAULT_WINDOW_SECONDS: i64 = 900;
const LLM_MONITOR_MAX_WINDOW_SECONDS: i64 = 7 * 24 * 60 * 60;
const LLM_MONITOR_MAX_SLOW_ANSWER_SECONDS: f64 = (24 * 60 * 60) as f64;
const LLM_MONITOR_MAX_MODEL_LENGTH: usize = 200;

/// Hidden person/team group sentinel (`LLM_USAGE_HIDDEN_GROUP_KEY`).
pub const LLM_USAGE_HIDDEN_GROUP_KEY: &str = "[REDACTED]";
const SCRUB_REDACTED_PLACEHOLDER: &str = "[REDACTED]";
const SCRUB_MASK_MARK: &str = "***";
const SCRUB_HASH_TOKEN_SQL_PATTERN: &str = r"\[HASHED:(?:[0-9a-f]{16}|[0-9a-f]{8})\]";

const CONVERSATION_PREFIX: &str = "c:";
const REQUEST_PREFIX: &str = "t:";
const NANOS_PER_MILLI: u64 = 1_000_000;

const LLM_LOG_EVENT_NAME_ATTR: &str = "event.name";
const LLM_INFERENCE_DETAILS_EVENT_NAME: &str = "gen_ai.client.inference.operation.details";
const LLM_EVALUATION_RESULT_EVENT_NAME: &str = "gen_ai.evaluation.result";
const LLM_EVENT_CONTENT_ATTR: &str = "gen_ai.event.content";

const LLM_PROMPT_EVENT_NAMES: &[&str] = &[
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
];
const LLM_COMPLETION_EVENT_NAMES: &[&str] = &["gen_ai.choice"];
const LLM_CONTENT_EVENT_NAMES: &[&str] = &[
    "gen_ai.system.message",
    "gen_ai.user.message",
    "gen_ai.assistant.message",
    "gen_ai.tool.message",
    "gen_ai.choice",
    LLM_INFERENCE_DETAILS_EVENT_NAME,
];
const LLM_TITLE_EVENT_NAMES: &[&str] = &["gen_ai.user.message", LLM_INFERENCE_DETAILS_EVENT_NAME];
const LLM_INFERENCE_DETAILS_CONTENT_ATTRS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.output.messages",
    "gen_ai.system_instructions",
];

const LLM_PROMPT_JSON_KEYS: &[&str] = &[
    "gen_ai.input.messages",
    "gen_ai.prompt",
    "ai.prompt.messages",
    "input.value",
];
const LLM_COMPLETION_JSON_KEYS: &[&str] = &[
    "gen_ai.output.messages",
    "gen_ai.completion",
    "ai.response.text",
    "output.value",
];
const LLM_SYSTEM_INSTRUCTIONS_KEYS: &[&str] = &["gen_ai.system_instructions"];
const LLM_FINISH_REASON_KEYS: &[&str] = &[
    "gen_ai.response.finish_reasons",
    "gen_ai.response.finish_reason",
    "llm.response.finish_reason",
    "ai.response.finishReason",
];
const LLM_ERROR_TYPE_KEYS: &[&str] = &["error.type"];
const LLM_RESPONSE_TOOL_CALLS_KEYS: &[&str] = &["ai.response.toolCalls"];
const LLM_TOOL_NAME_KEYS: &[&str] = &["gen_ai.tool.name", "tool.name", "ai.toolCall.name"];
const LLM_TOOL_CALL_ID_KEYS: &[&str] = &["gen_ai.tool.call.id", "ai.toolCall.id"];
const LLM_TOOL_CALL_ARGS_KEYS: &[&str] = &[
    "gen_ai.tool.call.arguments",
    "ai.toolCall.args",
    "input.value",
];
const LLM_TOOL_CALL_RESULT_KEYS: &[&str] = &[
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

fn is_trace_id(value: &str) -> bool {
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

const ALL_ISSUES: [LlmAnswerIssue; 5] = [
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
    const fn count_alias(self) -> &'static str {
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
enum LlmIssueFilter {
    Any,
    One(LlmAnswerIssue),
}

/// Sort order for `POST /telemetry/llm/conversations`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LlmConversationSort {
    Newest,
    Oldest,
    MostExpensive,
    Slowest,
    MostCalls,
}

impl LlmConversationSort {
    fn from_value(v: Option<&Value>) -> Self {
        match v.and_then(Value::as_str) {
            Some("oldest") => Self::Oldest,
            Some("most_expensive") => Self::MostExpensive,
            Some("slowest") => Self::Slowest,
            Some("most_calls") => Self::MostCalls,
            _ => Self::Newest,
        }
    }

    const fn order_by_sql(self) -> &'static str {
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
    fn text(text: impl Into<String>) -> Self {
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

    fn reasoning(text: impl Into<String>) -> Self {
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

    fn refusal(text: impl Into<String>) -> Self {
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

    fn other(text: impl Into<String>) -> Self {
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

// ============================================================================
// Identity & Scrub Placeholder Helpers (LlmCallIdentity.ts + ScrubPlaceholderSql.ts)
// ============================================================================

/// Returns `true` when `value` carries a Redact placeholder, Mask stars, or Hash token.
pub fn is_scrub_placeholder(value: &str) -> bool {
    value.contains(SCRUB_REDACTED_PLACEHOLDER)
        || value.contains(SCRUB_MASK_MARK)
        || holds_scrub_hash_token(value)
}

/// Reads an AI call's person label identically to `LlmCallIdentity.readLlmCallPerson`:
/// email (when un-scrubbed), else id (when un-scrubbed), else `[REDACTED]` when either
/// held a scrub placeholder, else `""`.
pub fn read_llm_call_person(email: Option<&str>, id: Option<&str>) -> String {
    let email = email.map(str::trim).unwrap_or("");
    let id = id.map(str::trim).unwrap_or("");
    if !email.is_empty() && !is_scrub_placeholder(email) {
        return email.to_string();
    }
    if !id.is_empty() && !is_scrub_placeholder(id) {
        return id.to_string();
    }
    if !email.is_empty() || !id.is_empty() {
        return LLM_USAGE_HIDDEN_GROUP_KEY.to_string();
    }
    String::new()
}

fn append_holds_scrub_placeholder_sql(stmt: &mut Statement, expr: &str) {
    stmt.push_sql("((position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_REDACTED_PLACEHOLDER, ParamOptions::plain());
    stmt.push_sql(") > 0 OR position(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_MASK_MARK, ParamOptions::plain());
    stmt.push_sql(") > 0) OR match(");
    stmt.push_sql(expr);
    stmt.push_sql(", ");
    stmt.push_text_param(SCRUB_HASH_TOKEN_SQL_PATTERN, ParamOptions::plain());
    stmt.push_sql("))");
}

fn append_llm_person_sql(stmt: &mut Statement) {
    const EMAIL_SQL: &str = "ifNull(llmUserEmail, '')";
    const ID_SQL: &str = "ifNull(llmUserId, '')";
    stmt.push_sql("multiIf(");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(EMAIL_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(" != '' AND NOT ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_sql(ID_SQL);
    stmt.push_sql(", ");
    append_holds_scrub_placeholder_sql(stmt, EMAIL_SQL);
    stmt.push_sql(" OR ");
    append_holds_scrub_placeholder_sql(stmt, ID_SQL);
    stmt.push_sql(", ");
    stmt.push_text_param(LLM_USAGE_HIDDEN_GROUP_KEY, ParamOptions::plain());
    stmt.push_sql(", '')");
}

// ============================================================================
// ModelReasoning (Common/Utils/LLM/ModelReasoning.ts)
// ============================================================================

struct ReasoningTagSpec {
    open: &'static str,
    close: &'static str,
    case_sensitive: bool,
    closes_template_block: bool,
}

const REASONING_TAGS: &[ReasoningTagSpec] = &[
    ReasoningTagSpec {
        open: "<think>",
        close: "</think>",
        case_sensitive: false,
        closes_template_block: true,
    },
    ReasoningTagSpec {
        open: "<thinking>",
        close: "</thinking>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<thought>",
        close: "</thought>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<reasoning>",
        close: "</reasoning>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<reason>",
        close: "</reason>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<seed:think>",
        close: "</seed:think>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "<|begin_of_thought|>",
        close: "<|end_of_thought|>",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "◁think▷",
        close: "◁/think▷",
        case_sensitive: false,
        closes_template_block: false,
    },
    ReasoningTagSpec {
        open: "[THINK]",
        close: "[/THINK]",
        case_sensitive: true,
        closes_template_block: false,
    },
];

struct ReasoningReading {
    answer: String,
    reasoning: String,
    had_reasoning: bool,
}

fn split_model_reasoning(text: &str) -> ReasoningReading {
    let lower = text.to_ascii_lowercase();
    let trimmed_start_idx = text.len() - text.trim_start().len();

    // 1. Opening tag at the start of the answer (possibly consecutive blocks).
    let mut cursor = trimmed_start_idx;
    let mut reasoning_blocks: Vec<String> = Vec::new();
    loop {
        let mut matched = false;
        let rem = &text[cursor..];
        let rem_lower = &lower[cursor..];
        for spec in REASONING_TAGS {
            let haystack = if spec.case_sensitive { rem } else { rem_lower };
            if haystack.starts_with(spec.open) {
                let inner_start = cursor + spec.open.len();
                let search_hay = if spec.case_sensitive {
                    &text[inner_start..]
                } else {
                    &lower[inner_start..]
                };
                if let Some(rel_close) = search_hay.find(spec.close) {
                    let block = text[inner_start..inner_start + rel_close].trim();
                    if !block.is_empty() {
                        reasoning_blocks.push(block.to_string());
                    }
                    let after_close = inner_start + rel_close + spec.close.len();
                    let ws_len = text[after_close..].len() - text[after_close..].trim_start().len();
                    cursor = after_close + ws_len;
                    matched = true;
                    break;
                } else {
                    // Unclosed opening block: whole remainder is reasoning.
                    let block = text[inner_start..].trim();
                    if !block.is_empty() {
                        reasoning_blocks.push(block.to_string());
                    }
                    return ReasoningReading {
                        answer: String::new(),
                        reasoning: reasoning_blocks.join("\n\n"),
                        had_reasoning: true,
                    };
                }
            }
        }
        if !matched {
            break;
        }
    }

    if !reasoning_blocks.is_empty() {
        return ReasoningReading {
            answer: text[cursor..].to_string(),
            reasoning: reasoning_blocks.join("\n\n"),
            had_reasoning: true,
        };
    }

    // 2. Closing `</think>` whose opening tag was injected by the chat template.
    for spec in REASONING_TAGS.iter().filter(|s| s.closes_template_block) {
        let hay = if spec.case_sensitive { text } else { &lower };
        if let Some(pos) = hay.find(spec.close) {
            // Skip if escaped by backslash or wrapped in inline backticks.
            let prev_byte = pos.checked_sub(1).and_then(|i| text.as_bytes().get(i));
            if matches!(prev_byte, Some(b'\\') | Some(b'`')) {
                continue;
            }
            let before = text[..pos].trim();
            let after = text[pos + spec.close.len()..].trim_start();
            return ReasoningReading {
                answer: after.to_string(),
                reasoning: before.to_string(),
                had_reasoning: true,
            };
        }
    }

    ReasoningReading {
        answer: text.to_string(),
        reasoning: String::new(),
        had_reasoning: false,
    }
}

// ============================================================================
// Message Parser (Common/Utils/Telemetry/LlmMessageParser.ts)
// ============================================================================

struct AttributeReader {
    flat: BTreeMap<String, Value>,
}

impl AttributeReader {
    fn from_value(value: Option<&Value>) -> Self {
        let mut flat = BTreeMap::new();
        if let Some(Value::Object(map)) = value {
            flatten_map(map, "", &mut flat);
        }
        Self { flat }
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.flat.get(key)
    }

    fn first<'a>(&'a self, keys: &[&'a str]) -> Option<(&'a str, &'a Value)> {
        for &key in keys {
            if let Some(val) = self.flat.get(key) {
                if !is_blank_value(val) {
                    return Some((key, val));
                }
            }
        }
        None
    }

    fn first_structured(&self, keys: &[&str]) -> Option<Value> {
        for &key in keys {
            if let Some(val) = self.flat.get(key) {
                if !is_blank_value(val) {
                    return Some(val.clone());
                }
            }
            let prefix = format!("{key}.");
            let mut rebuilt = Map::new();
            let mut found = false;
            for (k, v) in &self.flat {
                if let Some(rest) = k.strip_prefix(&prefix) {
                    found = true;
                    let segments: Vec<&str> = rest.split('.').collect();
                    insert_nested_path(&mut rebuilt, &segments, v.clone());
                }
            }
            if found {
                return Some(Value::Object(rebuilt));
            }
        }
        None
    }

    fn first_string(&self, keys: &[&str]) -> String {
        self.first(keys)
            .map(|(_, v)| scalar_to_string(v).trim().to_string())
            .unwrap_or_default()
    }

    fn keys_with_prefix(&self, prefix: &str) -> Vec<&str> {
        self.flat
            .keys()
            .filter(|k| k.starts_with(prefix))
            .map(String::as_str)
            .collect()
    }
}

fn flatten_map(map: &Map<String, Value>, prefix: &str, out: &mut BTreeMap<String, Value>) {
    for (k, v) in map {
        let full_key = if prefix.is_empty() {
            k.clone()
        } else {
            format!("{prefix}.{k}")
        };
        if let Value::Object(nested) = v {
            if prefix.len() < 512 {
                flatten_map(nested, &full_key, out);
                continue;
            }
        }
        out.insert(full_key, v.clone());
    }
}

fn insert_nested_path(root: &mut Map<String, Value>, path: &[&str], value: Value) {
    let Some((first, rest)) = path.split_first() else {
        return;
    };
    if rest.is_empty() {
        root.insert((*first).to_string(), value);
        return;
    }
    let entry = root
        .entry((*first).to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Value::Object(child) = entry {
        insert_nested_path(child, rest, value);
    }
}

fn is_blank_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn scalar_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn value_to_text(v: Option<&Value>) -> String {
    let Some(v) = v else {
        return String::new();
    };
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => serde_json::to_string_pretty(v).unwrap_or_default(),
    }
}

fn read_str_fields(obj: &Map<String, Value>, fields: &[&str]) -> String {
    for &field in fields {
        if let Some(v) = obj.get(field) {
            let s = scalar_to_string(v);
            if !s.is_empty() {
                return s;
            }
        }
    }
    String::new()
}

fn unprefix_value(value: Value, prefix: &str, depth: usize) -> Value {
    if depth > 32 {
        return value;
    }
    match value {
        Value::Array(arr) => Value::Array(
            arr.into_iter()
                .map(|el| unprefix_value(el, prefix, depth + 1))
                .collect(),
        ),
        Value::Object(obj) => {
            let dotted = format!("{prefix}.");
            let mut rebuilt = Map::new();
            for (k, v) in obj {
                let (was_prefixed, field) = match k.strip_prefix(&dotted) {
                    Some(stripped) => (true, stripped),
                    None => (false, k.as_str()),
                };
                if field.is_empty() {
                    continue;
                }
                let child_prefix = format!("{prefix}.{field}");
                let child = unprefix_value(v, &child_prefix, depth + 1);
                if was_prefixed {
                    let segments: Vec<&str> = field.split('.').collect();
                    insert_nested_path(&mut rebuilt, &segments, child);
                } else {
                    rebuilt.insert(field.to_string(), child);
                }
            }
            Value::Object(rebuilt)
        }
        other => other,
    }
}

fn to_structured(value: &Value, attr_key: &str, max_json_len: usize) -> Value {
    match value {
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.len() <= max_json_len
                && (trimmed.starts_with('[') || trimmed.starts_with('{'))
            {
                if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
                    return unprefix_value(parsed, attr_key, 0);
                }
            }
            value.clone()
        }
        Value::Array(_) | Value::Object(_) => unprefix_value(value.clone(), attr_key, 0),
        _ => value.clone(),
    }
}

fn normalize_role(role: &str) -> String {
    match role.trim().to_ascii_lowercase().as_str() {
        "model" | "ai" | "bot" | "chatbot" | "assistant" => "assistant".to_string(),
        "human" | "user" => "user".to_string(),
        "developer" | "system" => "system".to_string(),
        "function" | "tool" | "ipython" => "tool".to_string(),
        other => other.to_string(),
    }
}

fn is_media_part_type(ty: &str) -> bool {
    matches!(
        ty,
        "blob"
            | "file"
            | "uri"
            | "image"
            | "image_url"
            | "input_image"
            | "output_image"
            | "audio"
            | "input_audio"
            | "output_audio"
            | "video"
            | "document"
            | "input_file"
    )
}

fn media_part(ty: &str, obj: &Map<String, Value>, modality_hint: &str) -> LlmMessagePart {
    let raw_uri = {
        let direct = read_str_fields(obj, &["uri", "url", "file_id", "fileUri", "file_uri"]);
        if !direct.is_empty() {
            direct
        } else if let Some(Value::Object(img)) = obj.get("image_url") {
            read_str_fields(img, &["url"])
        } else if let Some(Value::String(s)) = obj.get("image_url") {
            s.clone()
        } else {
            String::new()
        }
    };
    let uri = if raw_uri.starts_with("data:") || raw_uri.is_empty() {
        None
    } else {
        Some(raw_uri)
    };
    let mime_type = read_str_fields(obj, &["mime_type", "mimeType", "media_type"]);
    let mut modality = read_str_fields(obj, &["modality"]);
    if modality.is_empty() {
        modality = modality_hint.to_string();
    }
    if modality.is_empty() {
        modality = if mime_type.starts_with("image/") || ty.contains("image") {
            "image".to_string()
        } else if mime_type.starts_with("audio/") || ty.contains("audio") {
            "audio".to_string()
        } else if mime_type.starts_with("video/") {
            "video".to_string()
        } else {
            "file".to_string()
        };
    }
    LlmMessagePart {
        part_type: LlmMessagePartType::Media,
        text: String::new(),
        tool_call_id: None,
        tool_name: None,
        arguments: None,
        modality: Some(modality),
        mime_type: (!mime_type.is_empty()).then_some(mime_type),
        uri,
    }
}

fn parts_from_element(element: &Value) -> Vec<LlmMessagePart> {
    if let Value::String(s) = element {
        return if s.is_empty() {
            Vec::new()
        } else {
            vec![LlmMessagePart::text(s.clone())]
        };
    }
    let Some(obj) = element.as_object() else {
        return Vec::new();
    };
    let ty = read_str_fields(obj, &["type"]).to_ascii_lowercase();

    if ty.is_empty() {
        if let Some(Value::String(text)) = obj.get("text") {
            let is_thought = obj.get("thought").and_then(Value::as_bool) == Some(true);
            return vec![if is_thought {
                LlmMessagePart::reasoning(text.clone())
            } else {
                LlmMessagePart::text(text.clone())
            }];
        }
        if let Some(Value::Object(fc)) =
            obj.get("functionCall").or_else(|| obj.get("function_call"))
        {
            let id = read_str_fields(fc, &["id"]);
            let name = read_str_fields(fc, &["name"]);
            let args = value_to_text(fc.get("args").or_else(|| fc.get("arguments")));
            return vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolCall,
                text: String::new(),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: Some(name),
                arguments: Some(args),
                modality: None,
                mime_type: None,
                uri: None,
            }];
        }
        if let Some(Value::Object(fr)) = obj
            .get("functionResponse")
            .or_else(|| obj.get("function_response"))
        {
            let id = read_str_fields(fr, &["id"]);
            let name = read_str_fields(fr, &["name"]);
            return vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolResult,
                text: value_to_text(fr.get("response")),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: (!name.is_empty()).then_some(name),
                arguments: None,
                modality: None,
                mime_type: None,
                uri: None,
            }];
        }
        if let Some(data) = obj
            .get("inlineData")
            .or_else(|| obj.get("inline_data"))
            .or_else(|| obj.get("fileData"))
        {
            let empty = Map::new();
            let d = data.as_object().unwrap_or(&empty);
            return vec![media_part("blob", d, "")];
        }
        if let Some(Value::String(content)) = obj.get("content") {
            return vec![LlmMessagePart::text(content.clone())];
        }
        return Vec::new();
    }

    match ty.as_str() {
        "text" | "input_text" | "output_text" => {
            vec![LlmMessagePart::text(read_str_fields(
                obj,
                &["content", "text"],
            ))]
        }
        "reasoning" | "thinking" => vec![LlmMessagePart::reasoning(read_str_fields(
            obj,
            &["content", "thinking", "text"],
        ))],
        "redacted_thinking" => vec![LlmMessagePart::reasoning("")],
        "refusal" => vec![LlmMessagePart::refusal(read_str_fields(
            obj,
            &["refusal", "content", "text"],
        ))],
        "tool_call" | "tool_use" | "function_call" | "server_tool_call" | "tool-call" => {
            let fn_obj = obj.get("function").and_then(Value::as_object);
            let args_val = obj
                .get("arguments")
                .or_else(|| obj.get("input"))
                .or_else(|| obj.get("args"))
                .or_else(|| obj.get("server_tool_call"))
                .or_else(|| fn_obj.and_then(|f| f.get("arguments")));
            let id = read_str_fields(obj, &["id", "call_id", "toolCallId"]);
            let mut name = read_str_fields(obj, &["name", "toolName"]);
            if name.is_empty() {
                if let Some(f) = fn_obj {
                    name = read_str_fields(f, &["name"]);
                }
            }
            vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolCall,
                text: String::new(),
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: Some(name),
                arguments: Some(value_to_text(args_val)),
                modality: None,
                mime_type: None,
                uri: None,
            }]
        }
        "tool_call_response"
        | "tool_result"
        | "function_call_output"
        | "server_tool_call_response"
        | "tool-result" => {
            let resp = obj
                .get("response")
                .or_else(|| obj.get("content"))
                .or_else(|| obj.get("output"))
                .or_else(|| obj.get("result"))
                .or_else(|| obj.get("server_tool_call_response"));
            let text = match resp {
                Some(Value::Array(arr)) => content_to_text(arr),
                other => value_to_text(other),
            };
            let id = read_str_fields(obj, &["id", "tool_use_id", "call_id", "toolCallId"]);
            let name = read_str_fields(obj, &["name", "toolName"]);
            vec![LlmMessagePart {
                part_type: LlmMessagePartType::ToolResult,
                text,
                tool_call_id: (!id.is_empty()).then_some(id),
                tool_name: (!name.is_empty()).then_some(name),
                arguments: None,
                modality: None,
                mime_type: None,
                uri: None,
            }]
        }
        "compaction" => vec![LlmMessagePart::other(read_str_fields(obj, &["content"]))],
        other => {
            if is_media_part_type(other) {
                vec![media_part(other, obj, "")]
            } else {
                vec![LlmMessagePart::other(value_to_text(Some(element)))]
            }
        }
    }
}

fn content_to_text(elements: &[Value]) -> String {
    elements
        .iter()
        .flat_map(parts_from_element)
        .filter(|p| p.part_type == LlmMessagePartType::Text)
        .map(|p| p.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn parts_from_content(content: &Value, max_json_len: usize) -> Vec<LlmMessagePart> {
    match content {
        Value::Null => Vec::new(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('[') && trimmed.len() <= max_json_len {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
                    if !arr.is_empty()
                        && arr.iter().all(|el| {
                            el.as_object()
                                .and_then(|o| o.get("type"))
                                .and_then(Value::as_str)
                                .is_some()
                        })
                    {
                        return arr.iter().flat_map(parts_from_element).collect();
                    }
                }
            }
            if s.is_empty() {
                Vec::new()
            } else {
                vec![LlmMessagePart::text(s.clone())]
            }
        }
        Value::Array(arr) => arr.iter().flat_map(parts_from_element).collect(),
        Value::Object(_) => {
            let parts = parts_from_element(content);
            if !parts.is_empty() {
                parts
            } else {
                vec![LlmMessagePart::text(value_to_text(Some(content)))]
            }
        }
        other => {
            let s = scalar_to_string(other);
            if s.is_empty() {
                Vec::new()
            } else {
                vec![LlmMessagePart::text(s)]
            }
        }
    }
}

fn tool_calls_from_list(list: Option<&Value>) -> Vec<LlmMessagePart> {
    let Some(Value::Array(arr)) = list else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for el in arr {
        let Some(obj) = el.as_object() else {
            continue;
        };
        let fn_obj = obj.get("function").and_then(Value::as_object);
        let id = read_str_fields(obj, &["id", "toolCallId", "tool_call_id"]);
        let mut name = fn_obj
            .map(|f| read_str_fields(f, &["name"]))
            .unwrap_or_default();
        if name.is_empty() {
            name = read_str_fields(obj, &["name", "toolName"]);
        }
        let args_val = fn_obj
            .and_then(|f| f.get("arguments"))
            .or_else(|| obj.get("arguments"))
            .or_else(|| obj.get("args"))
            .or_else(|| obj.get("input"));
        parts.push(LlmMessagePart {
            part_type: LlmMessagePartType::ToolCall,
            text: String::new(),
            tool_call_id: (!id.is_empty()).then_some(id),
            tool_name: Some(name),
            arguments: Some(value_to_text(args_val)),
            modality: None,
            mime_type: None,
            uri: None,
        });
    }
    parts
}

fn normalize_message(raw: &Value, max_json_len: usize) -> Option<LlmMessage> {
    if let Value::String(s) = raw {
        return (!s.is_empty()).then(|| LlmMessage {
            role: String::new(),
            name: String::new(),
            parts: vec![LlmMessagePart::text(s.clone())],
            finish_reason: String::new(),
        });
    }
    let obj = raw.as_object()?;
    let role = normalize_role(&read_str_fields(obj, &["role", "author", "speaker"]));
    let mut parts: Vec<LlmMessagePart> = Vec::new();

    if let Some(Value::Array(raw_parts)) = obj.get("parts") {
        parts.extend(raw_parts.iter().flat_map(parts_from_element));
    }
    if let Some(content) = obj.get("content").filter(|v| !v.is_null()) {
        parts.extend(parts_from_content(content, max_json_len));
    } else if parts.is_empty() {
        if let Some(Value::String(text)) = obj.get("text") {
            parts.push(LlmMessagePart::text(text.clone()));
        }
    }

    parts.extend(tool_calls_from_list(obj.get("tool_calls")));
    parts.extend(tool_calls_from_list(obj.get("toolCalls")));

    if let Some(fc) = obj.get("function_call").filter(|v| v.is_object()) {
        let wrapped = Value::Array(vec![json!({ "function": fc })]);
        parts.extend(tool_calls_from_list(Some(&wrapped)));
    }
    if let Some(Value::String(refusal)) = obj.get("refusal") {
        if !refusal.is_empty() {
            parts.push(LlmMessagePart::refusal(refusal.clone()));
        }
    }

    let tool_call_id = read_str_fields(obj, &["tool_call_id", "toolCallId", "id"]);
    if role == "tool" {
        let tool_name = read_str_fields(obj, &["name"]);
        parts = parts
            .into_iter()
            .map(|p| {
                if p.part_type != LlmMessagePartType::Text {
                    p
                } else {
                    LlmMessagePart {
                        part_type: LlmMessagePartType::ToolResult,
                        text: p.text,
                        tool_call_id: (!tool_call_id.is_empty()).then(|| tool_call_id.clone()),
                        tool_name: (!tool_name.is_empty()).then(|| tool_name.clone()),
                        arguments: None,
                        modality: None,
                        mime_type: None,
                        uri: None,
                    }
                }
            })
            .collect();
    }

    parts.retain(|p| p.part_type != LlmMessagePartType::Text || !p.text.trim().is_empty());

    let finish_reason = read_str_fields(obj, &["finish_reason", "finishReason", "stop_reason"])
        .to_ascii_lowercase();

    if parts.is_empty() && role.is_empty() && finish_reason.is_empty() {
        return None;
    }

    Some(LlmMessage {
        name: if role == "tool" {
            String::new()
        } else {
            read_str_fields(obj, &["name"])
        },
        role,
        parts,
        finish_reason,
    })
}

fn normalize_messages(raw: &Value, default_role: &str, max_json_len: usize) -> Vec<LlmMessage> {
    match raw {
        Value::Null => Vec::new(),
        Value::String(s) => {
            if s.trim().is_empty() {
                Vec::new()
            } else {
                vec![LlmMessage {
                    role: default_role.to_string(),
                    name: String::new(),
                    parts: vec![LlmMessagePart::text(s.clone())],
                    finish_reason: String::new(),
                }]
            }
        }
        Value::Array(arr) => {
            let mut out = Vec::new();
            for el in arr {
                if let Some(mut msg) = normalize_message(el, max_json_len) {
                    if msg.role.is_empty() {
                        msg.role = default_role.to_string();
                    }
                    out.push(msg);
                }
            }
            out
        }
        Value::Object(obj) => {
            if let Some(msgs) = obj.get("messages").filter(|v| v.is_array()) {
                return normalize_messages(msgs, default_role, max_json_len);
            }
            if let Some(Value::Array(choices)) = obj.get("choices") {
                let mut out = Vec::new();
                for choice in choices {
                    let Some(co) = choice.as_object() else {
                        continue;
                    };
                    let candidate = co
                        .get("message")
                        .or_else(|| co.get("delta"))
                        .cloned()
                        .or_else(|| {
                            co.get("text")
                                .and_then(Value::as_str)
                                .map(|t| json!({ "role": "assistant", "content": t }))
                        });
                    if let Some(cand) = candidate {
                        if let Some(mut msg) = normalize_message(&cand, max_json_len) {
                            if msg.role.is_empty() {
                                msg.role = default_role.to_string();
                            }
                            if msg.finish_reason.is_empty() {
                                msg.finish_reason =
                                    read_str_fields(co, &["finish_reason"]).to_ascii_lowercase();
                            }
                            out.push(msg);
                        }
                    }
                }
                return out;
            }
            if let Some(Value::Array(candidates)) = obj.get("candidates") {
                let mut out = Vec::new();
                for cand in candidates {
                    let Some(co) = cand.as_object() else {
                        continue;
                    };
                    if let Some(content) = co.get("content") {
                        if let Some(mut msg) = normalize_message(content, max_json_len) {
                            if msg.role.is_empty() {
                                msg.role = default_role.to_string();
                            }
                            if msg.finish_reason.is_empty() {
                                msg.finish_reason =
                                    read_str_fields(co, &["finishReason"]).to_ascii_lowercase();
                            }
                            out.push(msg);
                        }
                    }
                }
                return out;
            }
            if let Some(Value::Array(output)) = obj.get("output") {
                let mut parts = Vec::new();
                for item in output {
                    if let Some(io) = item.as_object() {
                        if io.get("role").and_then(Value::as_str).is_some() {
                            if let Some(msg) = normalize_message(item, max_json_len) {
                                parts.extend(msg.parts);
                            }
                            continue;
                        }
                        if read_str_fields(io, &["type"]) == "reasoning" {
                            let summary_text = match io.get("summary") {
                                Some(Value::Array(arr)) => content_to_text(arr),
                                other => value_to_text(other),
                            };
                            parts.push(LlmMessagePart::reasoning(summary_text));
                            continue;
                        }
                    }
                    parts.extend(parts_from_element(item));
                }
                return if parts.is_empty() {
                    Vec::new()
                } else {
                    vec![LlmMessage {
                        role: default_role.to_string(),
                        name: String::new(),
                        parts,
                        finish_reason: String::new(),
                    }]
                };
            }
            if obj.contains_key("role")
                || obj.contains_key("content")
                || obj.contains_key("parts")
                || obj.contains_key("tool_calls")
            {
                return normalize_message(raw, max_json_len)
                    .map(|mut msg| {
                        if msg.role.is_empty() {
                            msg.role = default_role.to_string();
                        }
                        vec![msg]
                    })
                    .unwrap_or_default();
            }
            for &field in &[
                "output", "answer", "response", "result", "text", "input", "question", "query",
                "prompt",
            ] {
                if let Some(Value::String(s)) = obj.get(field) {
                    if !s.trim().is_empty() {
                        return vec![LlmMessage {
                            role: default_role.to_string(),
                            name: String::new(),
                            parts: vec![LlmMessagePart::text(s.clone())],
                            finish_reason: String::new(),
                        }];
                    }
                }
            }
            let text = value_to_text(Some(raw));
            if !text.is_empty() && text != "{}" {
                vec![LlmMessage {
                    role: default_role.to_string(),
                    name: String::new(),
                    parts: vec![LlmMessagePart::text(text)],
                    finish_reason: String::new(),
                }]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

#[derive(Clone, Copy)]
enum IndexedStyle {
    OpenLlmetry,
    OpenInference,
}

struct IndexedConvention {
    prefix: &'static str,
    content_suffix: &'static str,
    role_suffix: &'static str,
    style: IndexedStyle,
}

const PROMPT_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.prompt",
        content_suffix: "content",
        role_suffix: "role",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.input_messages",
        content_suffix: "message.content",
        role_suffix: "message.role",
        style: IndexedStyle::OpenInference,
    },
];

const COMPLETION_INDEXED_CONVENTIONS: &[IndexedConvention] = &[
    IndexedConvention {
        prefix: "gen_ai.completion",
        content_suffix: "content",
        role_suffix: "role",
        style: IndexedStyle::OpenLlmetry,
    },
    IndexedConvention {
        prefix: "llm.output_messages",
        content_suffix: "message.content",
        role_suffix: "message.role",
        style: IndexedStyle::OpenInference,
    },
];

fn sub_indexed<'a>(
    bag: &'a BTreeMap<String, Value>,
    prefix: &str,
) -> BTreeMap<usize, BTreeMap<String, &'a Value>> {
    let mut result: BTreeMap<usize, BTreeMap<String, &'a Value>> = BTreeMap::new();
    for (k, v) in bag {
        let Some(rest) = k.strip_prefix(prefix) else {
            continue;
        };
        let Some((idx_str, tail)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx_str != idx.to_string() {
            continue;
        }
        result.entry(idx).or_default().insert(tail.to_string(), v);
    }
    result
}

fn read_indexed_messages(
    reader: &AttributeReader,
    conv: &IndexedConvention,
    max_json_len: usize,
) -> Option<Vec<LlmMessage>> {
    let prefix = format!("{}.", conv.prefix);
    let mut bags: BTreeMap<usize, BTreeMap<String, Value>> = BTreeMap::new();
    for key in reader.keys_with_prefix(&prefix) {
        let Some(rest) = key.strip_prefix(&prefix) else {
            continue;
        };
        let Some((idx_str, tail)) = rest.split_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<usize>() else {
            continue;
        };
        if idx_str != idx.to_string() {
            continue;
        }
        if let Some(val) = reader.get(key) {
            bags.entry(idx)
                .or_default()
                .insert(tail.to_string(), val.clone());
        }
    }
    if bags.is_empty() {
        return None;
    }
    let mut messages = Vec::new();
    for bag in bags.values() {
        let msg = match conv.style {
            IndexedStyle::OpenLlmetry => {
                let mut tool_calls = Vec::new();
                for call_bag in sub_indexed(bag, "tool_calls.").values() {
                    let mut m = Map::new();
                    m.insert(
                        "id".into(),
                        Value::String(
                            call_bag
                                .get("id")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    m.insert(
                        "name".into(),
                        Value::String(
                            call_bag
                                .get("name")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    if let Some(a) = call_bag.get("arguments") {
                        m.insert("arguments".into(), (*a).clone());
                    }
                    tool_calls.push(Value::Object(m));
                }
                let mut obj = Map::new();
                obj.insert(
                    "role".into(),
                    Value::String(
                        bag.get(conv.role_suffix)
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if let Some(c) = bag.get(conv.content_suffix) {
                    obj.insert("content".into(), c.clone());
                }
                obj.insert("tool_calls".into(), Value::Array(tool_calls));
                obj.insert(
                    "tool_call_id".into(),
                    Value::String(
                        bag.get("tool_call_id")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if let Some(r) = bag.get("refusal") {
                    obj.insert("refusal".into(), r.clone());
                }
                obj.insert(
                    "finish_reason".into(),
                    Value::String(
                        bag.get("finish_reason")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                normalize_message(&Value::Object(obj), max_json_len)
            }
            IndexedStyle::OpenInference => {
                let mut content_arr: Vec<Value> = Vec::new();
                if let Some(t) = bag.get(conv.content_suffix) {
                    content_arr.push(t.clone());
                }
                for part_bag in sub_indexed(bag, "message.contents.").values() {
                    let part_type = part_bag
                        .get("message_content.type")
                        .map(|v| scalar_to_string(v).to_ascii_lowercase())
                        .unwrap_or_default();
                    if part_type == "image" {
                        let url = part_bag
                            .get("message_content.image.image.url")
                            .map(|v| scalar_to_string(v))
                            .unwrap_or_default();
                        content_arr.push(json!({ "type": "image", "url": url }));
                    } else {
                        let txt = part_bag
                            .get("message_content.text")
                            .map(|v| scalar_to_string(v))
                            .unwrap_or_default();
                        content_arr.push(json!({ "type": "text", "text": txt }));
                    }
                }
                let mut tool_calls = Vec::new();
                for call_bag in sub_indexed(bag, "message.tool_calls.").values() {
                    let mut m = Map::new();
                    m.insert(
                        "id".into(),
                        Value::String(
                            call_bag
                                .get("tool_call.id")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    m.insert(
                        "name".into(),
                        Value::String(
                            call_bag
                                .get("tool_call.function.name")
                                .map(|v| scalar_to_string(v))
                                .unwrap_or_default(),
                        ),
                    );
                    if let Some(a) = call_bag.get("tool_call.function.arguments") {
                        m.insert("arguments".into(), (*a).clone());
                    }
                    tool_calls.push(Value::Object(m));
                }
                let mut obj = Map::new();
                obj.insert(
                    "role".into(),
                    Value::String(
                        bag.get(conv.role_suffix)
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                obj.insert(
                    "name".into(),
                    Value::String(
                        bag.get("message.name")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                if content_arr.len() == 1 && content_arr[0].is_string() {
                    obj.insert("content".into(), content_arr.remove(0));
                } else if !content_arr.is_empty() {
                    obj.insert("content".into(), Value::Array(content_arr));
                }
                obj.insert("tool_calls".into(), Value::Array(tool_calls));
                obj.insert(
                    "tool_call_id".into(),
                    Value::String(
                        bag.get("message.tool_call_id")
                            .map(scalar_to_string)
                            .unwrap_or_default(),
                    ),
                );
                normalize_message(&Value::Object(obj), max_json_len)
            }
        };
        if let Some(m) = msg {
            messages.push(m);
        }
    }
    Some(messages)
}

fn message_from_event(
    attrs: &AttributeReader,
    default_role: &str,
    max_json_len: usize,
) -> Option<LlmMessage> {
    let mut nested = Map::new();
    for key in attrs.keys_with_prefix("message.") {
        if let (Some(rest), Some(v)) = (key.strip_prefix("message."), attrs.get(key)) {
            nested.insert(rest.to_string(), v.clone());
        }
    }
    let mut source = if !nested.is_empty() {
        match unprefix_value(Value::Object(nested), "message", 0) {
            Value::Object(m) => m,
            _ => Map::new(),
        }
    } else {
        Map::new()
    };

    for &field in &[
        "content",
        "role",
        "tool_calls",
        "id",
        "tool_call_id",
        "name",
        "refusal",
    ] {
        if !source.contains_key(field) {
            if let Some(v) = attrs.get(field) {
                source.insert(field.to_string(), to_structured(v, field, max_json_len));
            }
        }
    }

    if let Some(ec_raw) = attrs.get(LLM_EVENT_CONTENT_ATTR) {
        if let Value::Object(ec) = to_structured(ec_raw, LLM_EVENT_CONTENT_ATTR, max_json_len) {
            let mut base = match ec.get("message").and_then(Value::as_object) {
                Some(inner) => {
                    let mut b = inner.clone();
                    if !b.contains_key("finish_reason") {
                        if let Some(fr) = ec.get("finish_reason") {
                            b.insert("finish_reason".into(), fr.clone());
                        }
                    }
                    b
                }
                None => ec,
            };
            for (k, v) in base.iter_mut() {
                if !source.contains_key(k) {
                    source.insert(k.clone(), v.clone());
                }
            }
        }
    }

    if let Some(content_val) = source.get("content").filter(|v| v.is_string()).cloned() {
        source.insert(
            "content".into(),
            to_structured(&content_val, "content", max_json_len),
        );
    }

    if read_str_fields(&source, &["role"]).is_empty() {
        source.insert("role".into(), Value::String(default_role.to_string()));
    }

    let mut msg = normalize_message(&Value::Object(source), max_json_len)?;
    if msg.finish_reason.is_empty() {
        if let Some(fr) = attrs.get("finish_reason") {
            msg.finish_reason = scalar_to_string(fr).to_ascii_lowercase();
        }
    }
    Some(msg)
}

fn with_reasoning_apart(mut message: LlmMessage) -> LlmMessage {
    let mut changed = false;
    let mut parts = Vec::with_capacity(message.parts.len());
    for part in message.parts {
        if part.part_type == LlmMessagePartType::Text {
            let reading = split_model_reasoning(&part.text);
            if reading.had_reasoning {
                changed = true;
                parts.push(LlmMessagePart::reasoning(reading.reasoning));
                if !reading.answer.trim().is_empty() {
                    parts.push(LlmMessagePart {
                        text: reading.answer,
                        ..part
                    });
                }
                continue;
            }
        }
        parts.push(part);
    }
    message.parts = parts;
    let _ = changed;
    message
}

fn strip_quotes(raw: &str) -> &str {
    raw.trim_matches('"')
}

fn push_finish_reasons(val: Option<&Value>, out: &mut Vec<String>) {
    let Some(v) = val else {
        return;
    };
    if let Value::Array(arr) = v {
        for el in arr {
            push_finish_reasons(Some(el), out);
        }
        return;
    }
    let text = scalar_to_string(v);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with('[') {
        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
            for el in &arr {
                push_finish_reasons(Some(el), out);
            }
            return;
        }
    }
    for piece in trimmed.split(',') {
        let reason = strip_quotes(piece.trim()).to_ascii_lowercase();
        if !reason.is_empty() && !out.iter().any(|r| r == &reason) {
            out.push(reason);
        }
    }
}

fn read_evaluations(events: &[&Map<String, Value>]) -> Vec<LlmEvaluationResult> {
    let mut out = Vec::new();
    for event in events {
        if read_str_fields(event, &["name"]) != LLM_EVALUATION_RESULT_EVENT_NAME {
            continue;
        }
        let attrs = AttributeReader::from_value(event.get("attributes"));
        let score_text = attrs
            .get("gen_ai.evaluation.score.value")
            .map(scalar_to_string)
            .unwrap_or_default();
        let score = score_text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite());
        out.push(LlmEvaluationResult {
            name: attrs
                .get("gen_ai.evaluation.name")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
            label: attrs
                .get("gen_ai.evaluation.score.label")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
            score,
            explanation: attrs
                .get("gen_ai.evaluation.explanation")
                .map(|v| scalar_to_string(v).trim().to_string())
                .unwrap_or_default(),
        });
    }
    out
}

/// Parses all prompt, answer, system instruction, tool, and evaluation content
/// from a span's attributes and events (`LlmMessageParser.readCallContent`).
pub fn read_call_content(attributes: Option<&Value>, events: &[Value]) -> LlmCallContent {
    let max_json_len = LLM_MESSAGE_MAX_JSON_LENGTH;
    let reader = AttributeReader::from_value(attributes);
    let event_maps: Vec<&Map<String, Value>> = events.iter().filter_map(Value::as_object).collect();
    let details_event: Option<AttributeReader> = event_maps
        .iter()
        .find(|e| read_str_fields(e, &["name"]) == LLM_INFERENCE_DETAILS_EVENT_NAME)
        .map(|e| AttributeReader::from_value(e.get("attributes")));

    // 1. System instructions
    let system_instructions = {
        let found = reader.first(LLM_SYSTEM_INSTRUCTIONS_KEYS).or_else(|| {
            details_event
                .as_ref()
                .and_then(|d| d.first(LLM_SYSTEM_INSTRUCTIONS_KEYS))
        });
        match found {
            Some((key, val)) => {
                let structured = to_structured(val, key, max_json_len);
                match structured {
                    Value::String(s) => s.trim().to_string(),
                    other => parts_from_content(&other, max_json_len)
                        .into_iter()
                        .filter(|p| p.part_type == LlmMessagePartType::Text)
                        .map(|p| p.text)
                        .collect::<Vec<_>>()
                        .join("\n\n")
                        .trim()
                        .to_string(),
                }
            }
            None => String::new(),
        }
    };

    // 2. Input messages
    let input = read_input_messages(&reader, details_event.as_ref(), &event_maps, max_json_len);

    // 3. Output messages
    let mut output: Vec<LlmMessage> = Vec::new();
    let mut recorded = false;
    if let Some((key, val)) = reader.first(LLM_COMPLETION_JSON_KEYS) {
        recorded = true;
        let oversized = val.as_str().is_some_and(|s| s.len() > max_json_len);
        if !oversized {
            output = normalize_messages(
                &to_structured(val, key, max_json_len),
                "assistant",
                max_json_len,
            );
        }
    }
    if !recorded {
        if let Some(ref d) = details_event {
            if let Some(val) = d
                .get("gen_ai.output.messages")
                .filter(|v| !is_blank_value(v))
            {
                recorded = true;
                output = normalize_messages(
                    &to_structured(val, "gen_ai.output.messages", max_json_len),
                    "assistant",
                    max_json_len,
                );
            }
        }
    }
    if !recorded {
        for conv in COMPLETION_INDEXED_CONVENTIONS {
            if let Some(msgs) = read_indexed_messages(&reader, conv, max_json_len) {
                recorded = true;
                output = msgs
                    .into_iter()
                    .map(|mut m| {
                        if m.role.is_empty() {
                            m.role = "assistant".to_string();
                        }
                        m
                    })
                    .collect();
                break;
            }
        }
    }
    if !recorded {
        for event in &event_maps {
            let name = read_str_fields(event, &["name"]);
            if !LLM_COMPLETION_EVENT_NAMES.contains(&name.as_str()) {
                continue;
            }
            let er = AttributeReader::from_value(event.get("attributes"));
            if let Some(msg) = message_from_event(&er, "assistant", max_json_len) {
                output.push(msg);
            }
        }
    }

    // Vercel AI SDK separate tool calls
    if let Some((key, val)) = reader.first(LLM_RESPONSE_TOOL_CALLS_KEYS) {
        let tc_parts = tool_calls_from_list(Some(&to_structured(val, key, max_json_len)));
        if !tc_parts.is_empty() {
            if output.is_empty() {
                output.push(LlmMessage {
                    role: "assistant".to_string(),
                    name: String::new(),
                    parts: Vec::new(),
                    finish_reason: String::new(),
                });
            }
            if let Some(first) = output.first_mut() {
                first.parts.extend(tc_parts);
            }
        }
    }

    output = output.into_iter().map(with_reasoning_apart).collect();

    // 4. Finish reasons
    let mut finish_reasons = Vec::new();
    for &key in LLM_FINISH_REASON_KEYS {
        push_finish_reasons(reader.get(key), &mut finish_reasons);
    }
    if let Some(ref d) = details_event {
        push_finish_reasons(d.get("gen_ai.response.finish_reasons"), &mut finish_reasons);
    }
    for msg in &output {
        if !msg.finish_reason.is_empty() && !finish_reasons.iter().any(|r| r == &msg.finish_reason)
        {
            finish_reasons.push(msg.finish_reason.clone());
        }
    }

    // 5. Tool run
    let tool = {
        let name = reader.first_string(LLM_TOOL_NAME_KEYS);
        let id = reader.first_string(LLM_TOOL_CALL_ID_KEYS);
        if name.is_empty() && id.is_empty() {
            None
        } else {
            let args = value_to_text(reader.first_structured(LLM_TOOL_CALL_ARGS_KEYS).as_ref());
            let result = value_to_text(reader.first_structured(LLM_TOOL_CALL_RESULT_KEYS).as_ref());
            Some(LlmToolRun {
                id,
                name,
                arguments: args,
                result,
            })
        }
    };

    // 6. Error type & evaluations
    let mut error_type = reader.first_string(LLM_ERROR_TYPE_KEYS);
    if error_type.is_empty() {
        if let Some(ref d) = details_event {
            error_type = d.first_string(LLM_ERROR_TYPE_KEYS);
        }
    }
    let evaluations = read_evaluations(&event_maps);

    LlmCallContent {
        system_instructions,
        input,
        output,
        finish_reasons,
        tool,
        evaluations,
        error_type,
    }
}

fn read_input_messages(
    reader: &AttributeReader,
    details_event: Option<&AttributeReader>,
    event_maps: &[&Map<String, Value>],
    max_json_len: usize,
) -> Vec<LlmMessage> {
    if let Some((key, val)) = reader.first(LLM_PROMPT_JSON_KEYS) {
        if val.as_str().is_some_and(|s| s.len() > max_json_len) {
            return Vec::new();
        }
        return normalize_messages(&to_structured(val, key, max_json_len), "user", max_json_len);
    }
    if let Some(d) = details_event {
        if let Some(val) = d
            .get("gen_ai.input.messages")
            .filter(|v| !is_blank_value(v))
        {
            return normalize_messages(
                &to_structured(val, "gen_ai.input.messages", max_json_len),
                "user",
                max_json_len,
            );
        }
    }
    for conv in PROMPT_INDEXED_CONVENTIONS {
        if let Some(msgs) = read_indexed_messages(reader, conv, max_json_len) {
            return msgs
                .into_iter()
                .map(|mut m| {
                    if m.role.is_empty() {
                        m.role = "user".to_string();
                    }
                    m
                })
                .collect();
        }
    }
    let mut out = Vec::new();
    for event in event_maps {
        let name = read_str_fields(event, &["name"]);
        if !LLM_PROMPT_EVENT_NAMES.contains(&name.as_str()) {
            continue;
        }
        let role_from_name = normalize_role(
            name.trim_start_matches("gen_ai.")
                .trim_end_matches(".message"),
        );
        let er = AttributeReader::from_value(event.get("attributes"));
        if let Some(msg) = message_from_event(&er, &role_from_name, max_json_len) {
            out.push(msg);
        }
    }
    out
}

fn message_text(msg: &LlmMessage) -> String {
    msg.parts
        .iter()
        .filter(|p| {
            matches!(
                p.part_type,
                LlmMessagePartType::Text | LlmMessagePartType::Refusal
            )
        })
        .map(|p| p.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string()
}

// ============================================================================
// GenAI Log Events (LlmLogEvents.ts + LlmLogEventReader.ts)
// ============================================================================

#[derive(Debug, Clone)]
struct LlmLogEventRecord {
    trace_id: String,
    span_id: String,
    time_unix_nano: String,
    observed_time_unix_nano: String,
    row_offset: String,
    attributes: Map<String, Value>,
    body: String,
}

#[derive(Debug, Clone)]
struct LlmLogEventCall {
    span_id: String,
    trace_id: String,
    start_ms: i64,
    end_ms: i64,
    is_model_call: bool,
}

#[derive(Debug, Clone)]
struct LlmLogEventWindow {
    start_ms: i64,
    end_ms: i64,
    trace_ids: Vec<String>,
}

fn is_empty_log_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::String(s) => matches!(s.trim(), "" | "[]" | "{}" | "\"\"" | "null"),
        Value::Array(a) => a.is_empty(),
        _ => false,
    }
}

fn to_nano_digits(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return String::new();
    }
    let stripped = trimmed.trim_start_matches('0');
    if stripped.is_empty() {
        String::new()
    } else {
        stripped.to_string()
    }
}

fn compare_nano_digits(left: &str, right: &str) -> std::cmp::Ordering {
    match (left.is_empty(), right.is_empty()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => left.len().cmp(&right.len()).then_with(|| left.cmp(right)),
    }
}

fn log_event_time_digits(rec: &LlmLogEventRecord) -> String {
    let t = to_nano_digits(&rec.time_unix_nano);
    let obs = to_nano_digits(&rec.observed_time_unix_nano);
    if t.is_empty() {
        return obs;
    }
    if obs.is_empty() {
        return t;
    }
    if compare_nano_digits(&t, &obs) != std::cmp::Ordering::Greater {
        t
    } else {
        obs
    }
}

fn log_event_time_ms(rec: &LlmLogEventRecord) -> Option<i64> {
    let digits = log_event_time_digits(rec);
    if digits.is_empty() {
        return None;
    }
    let millis_str = if digits.len() > 6 {
        &digits[..digits.len() - 6]
    } else {
        "0"
    };
    millis_str.parse::<i64>().ok()
}

fn log_record_content_event_name(rec: &LlmLogEventRecord) -> Option<&'static str> {
    if let Some(name) = rec
        .attributes
        .get(LLM_LOG_EVENT_NAME_ATTR)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return LLM_CONTENT_EVENT_NAMES.iter().copied().find(|&c| c == name);
    }
    let has_details_attr = LLM_INFERENCE_DETAILS_CONTENT_ATTRS.iter().any(|&k| {
        rec.attributes
            .get(k)
            .is_some_and(|v| !is_empty_log_value(v))
    });
    has_details_attr.then_some(LLM_INFERENCE_DETAILS_EVENT_NAME)
}

fn is_otlp_any_value(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    if obj.is_empty() || (obj.len() == 1 && obj.contains_key("value")) {
        return true;
    }
    const FIELDS: &[&str] = &[
        "stringValue",
        "string_value",
        "boolValue",
        "bool_value",
        "intValue",
        "int_value",
        "doubleValue",
        "double_value",
        "arrayValue",
        "array_value",
        "kvlistValue",
        "kvlist_value",
        "bytesValue",
        "bytes_value",
    ];
    FIELDS.iter().any(|&f| obj.contains_key(f))
}

fn read_otlp_any_value(val: &Value, depth: usize) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    let Some(obj) = val.as_object() else {
        return Some(val.clone());
    };
    if let Some(v) = obj.get("stringValue").or_else(|| obj.get("string_value")) {
        return Some(Value::String(scalar_to_string(v)));
    }
    if let Some(v) = obj.get("boolValue").or_else(|| obj.get("bool_value")) {
        let b = v.as_bool().unwrap_or_else(|| v.as_str() == Some("true"));
        return Some(Value::Bool(b));
    }
    if let Some(v) = obj.get("intValue").or_else(|| obj.get("int_value")) {
        if let Some(n) = v.as_i64() {
            return Some(Value::Number(n.into()));
        }
        if let Some(s) = v.as_str() {
            if let Ok(n) = s.parse::<i64>() {
                return Some(Value::Number(n.into()));
            }
            return Some(Value::String(s.to_string()));
        }
        return Some(v.clone());
    }
    if let Some(v) = obj.get("doubleValue").or_else(|| obj.get("double_value")) {
        if let Some(n) = v
            .as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        {
            return serde_json::Number::from_f64(n).map(Value::Number);
        }
        return None;
    }
    if let Some(list) = obj
        .get("arrayValue")
        .or_else(|| obj.get("array_value"))
        .and_then(Value::as_object)
    {
        let vals = list
            .get("values")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|el| read_otlp_any_value(el, depth + 1))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        return Some(Value::Array(vals));
    }
    if let Some(list) = obj
        .get("kvlistValue")
        .or_else(|| obj.get("kvlist_value"))
        .and_then(Value::as_object)
    {
        let mut out = Map::new();
        if let Some(arr) = list.get("values").and_then(Value::as_array) {
            for entry in arr {
                let Some(pair) = entry.as_object() else {
                    continue;
                };
                let Some(k) = pair
                    .get("key")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if let Some(inner) = pair
                    .get("value")
                    .and_then(|v| read_otlp_any_value(v, depth + 1))
                {
                    out.insert(k.to_string(), inner);
                }
            }
        }
        return Some(Value::Object(out));
    }
    if let Some(v) = obj.get("bytesValue").or_else(|| obj.get("bytes_value")) {
        return v.as_str().map(|s| Value::String(s.to_string()));
    }
    None
}

fn read_log_body(body: &str) -> Option<Value> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.len() > LLM_MESSAGE_MAX_JSON_LENGTH {
        return None;
    }
    let first = trimmed.as_bytes()[0];
    if !matches!(first, b'{' | b'[' | b'"') {
        return Some(Value::String(body.to_string()));
    }
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return Some(Value::String(body.to_string()));
    };
    if let Value::String(s) = parsed {
        return (!s.is_empty()).then_some(Value::String(s));
    }
    if is_otlp_any_value(&parsed) {
        read_otlp_any_value(&parsed, 0)
    } else {
        Some(parsed)
    }
}

fn sort_log_records(records: &[LlmLogEventRecord]) -> Vec<&LlmLogEventRecord> {
    let mut keyed: Vec<(String, String, String, usize, &LlmLogEventRecord)> = records
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                log_event_time_digits(r),
                to_nano_digits(&r.observed_time_unix_nano),
                to_nano_digits(&r.row_offset),
                i,
                r,
            )
        })
        .collect();
    keyed.sort_by(|a, b| {
        compare_nano_digits(&a.0, &b.0)
            .then_with(|| compare_nano_digits(&a.1, &b.1))
            .then_with(|| compare_nano_digits(&a.2, &b.2))
            .then_with(|| a.3.cmp(&b.3))
    });
    keyed.into_iter().map(|e| e.4).collect()
}

fn log_records_to_events(records: &[LlmLogEventRecord]) -> Vec<Value> {
    let mut prompts: Vec<Value> = Vec::new();
    let mut choices: Vec<(i64, usize, Value)> = Vec::new();
    let mut details: Option<Map<String, Value>> = None;

    for (pos, rec) in sort_log_records(records).into_iter().enumerate() {
        let Some(name) = log_record_content_event_name(rec) else {
            continue;
        };
        let mut attrs = rec.attributes.clone();
        attrs.remove(LLM_LOG_EVENT_NAME_ATTR);
        let body = read_log_body(&rec.body);

        if name == LLM_INFERENCE_DETAILS_EVENT_NAME {
            let det = details.get_or_insert_with(Map::new);
            for (k, v) in &attrs {
                if !is_empty_log_value(v) && det.get(k).is_none_or(is_empty_log_value) {
                    det.insert(k.clone(), v.clone());
                }
            }
            if let Some(Value::Object(bo)) = body {
                for (k, v) in bo {
                    if !is_empty_log_value(&v) && det.get(&k).is_none_or(is_empty_log_value) {
                        det.insert(k, v);
                    }
                }
            }
            continue;
        }

        let mut msg = attrs;
        match body {
            Some(Value::Object(bo)) => {
                for (k, v) in bo {
                    msg.insert(k, v);
                }
            }
            Some(other) => {
                msg.insert("content".into(), other);
            }
            None => {}
        }

        let choice_idx = msg
            .get("index")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
            .unwrap_or(i64::MAX);
        let ev = json!({ "name": name, "attributes": Value::Object(msg) });
        if LLM_COMPLETION_EVENT_NAMES.contains(&name) {
            choices.push((choice_idx, pos, ev));
        } else if LLM_PROMPT_EVENT_NAMES.contains(&name) {
            prompts.push(ev);
        }
    }

    choices.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let mut events = prompts;
    events.extend(choices.into_iter().map(|(_, _, ev)| ev));
    if let Some(det) = details {
        events.push(json!({
            "name": LLM_INFERENCE_DETAILS_EVENT_NAME,
            "attributes": Value::Object(det),
        }));
    }
    events
}

fn part_says_something(part: &LlmMessagePart) -> bool {
    match part.part_type {
        LlmMessagePartType::ToolCall => part
            .arguments
            .as_deref()
            .is_some_and(|a| !a.trim().is_empty()),
        LlmMessagePartType::Media => {
            part.uri.as_deref().is_some_and(|u| !u.trim().is_empty())
                || part
                    .mime_type
                    .as_deref()
                    .is_some_and(|m| !m.trim().is_empty())
                || !part.text.trim().is_empty()
        }
        _ => !part.text.trim().is_empty(),
    }
}

fn read_log_events_content(records: &[LlmLogEventRecord]) -> LlmCallContent {
    let events = log_records_to_events(records);
    let mut content = read_call_content(None, &events);
    let filter_said = |msgs: Vec<LlmMessage>| -> Vec<LlmMessage> {
        msgs.into_iter()
            .filter_map(|mut m| {
                m.parts.retain(part_says_something);
                (!m.parts.is_empty()).then_some(m)
            })
            .collect()
    };
    content.input = filter_said(content.input);
    content.output = filter_said(content.output);
    content
}

fn merge_call_content(span: LlmCallContent, logs: LlmCallContent) -> LlmCallContent {
    LlmCallContent {
        system_instructions: if !span.system_instructions.is_empty() {
            span.system_instructions
        } else {
            logs.system_instructions
        },
        input: if !span.input.is_empty() {
            span.input
        } else {
            logs.input
        },
        output: if !span.output.is_empty() {
            span.output
        } else {
            logs.output
        },
        finish_reasons: if !span.finish_reasons.is_empty() {
            span.finish_reasons
        } else {
            logs.finish_reasons
        },
        tool: span.tool.or(logs.tool),
        evaluations: span.evaluations,
        error_type: if !span.error_type.is_empty() {
            span.error_type
        } else {
            logs.error_type
        },
    }
}

fn call_lacks_content(content: &LlmCallContent) -> bool {
    content.input.is_empty() || content.output.is_empty()
}

fn assign_log_records_to_calls(
    calls: &[LlmLogEventCall],
    records: &[LlmLogEventRecord],
) -> HashMap<String, Vec<LlmLogEventRecord>> {
    let mut by_span: HashMap<String, &LlmLogEventCall> = HashMap::new();
    let mut model_calls_by_trace: HashMap<String, Vec<&LlmLogEventCall>> = HashMap::new();

    for call in calls {
        let sid = call.span_id.to_ascii_lowercase();
        if !sid.is_empty() {
            by_span.insert(sid, call);
        }
        if call.is_model_call {
            model_calls_by_trace
                .entry(call.trace_id.to_ascii_lowercase())
                .or_default()
                .push(call);
        }
    }

    let mut result: HashMap<String, Vec<LlmLogEventRecord>> = HashMap::new();
    for rec in records {
        if log_record_content_event_name(rec).is_none() {
            continue;
        }
        let sid = rec.span_id.to_ascii_lowercase();
        let tid = rec.trace_id.to_ascii_lowercase();
        let matched = if !sid.is_empty() {
            by_span
                .get(&sid)
                .copied()
                .filter(|c| tid.is_empty() || c.trace_id.eq_ignore_ascii_case(&tid))
        } else if !tid.is_empty() {
            model_calls_by_trace.get(&tid).and_then(|cands| {
                if cands.len() == 1 {
                    return Some(cands[0]);
                }
                let at_ms = log_event_time_ms(rec)?;
                let during: Vec<&LlmLogEventCall> = cands
                    .iter()
                    .copied()
                    .filter(|c| c.start_ms <= at_ms && at_ms <= c.end_ms.max(c.start_ms))
                    .collect();
                (during.len() == 1).then(|| during[0])
            })
        } else {
            None
        };

        if let Some(call) = matched {
            result
                .entry(call.span_id.clone())
                .or_default()
                .push(rec.clone());
        }
    }
    result
}

fn get_log_event_windows(calls: &[LlmLogEventCall], max_windows: usize) -> Vec<LlmLogEventWindow> {
    let mut by_trace: HashMap<String, (i64, i64)> = HashMap::new();
    for call in calls {
        let tid = call.trace_id.to_ascii_lowercase();
        if tid.is_empty() {
            continue;
        }
        let start = call.start_ms.saturating_sub(LLM_LOG_EVENT_BEFORE_CALL_MS);
        let end = call
            .end_ms
            .max(call.start_ms)
            .saturating_add(LLM_LOG_EVENT_AFTER_CALL_MS);
        by_trace
            .entry(tid)
            .and_modify(|(s, e)| {
                *s = (*s).min(start);
                *e = (*e).max(end);
            })
            .or_insert((start, end));
    }

    let mut windows: Vec<LlmLogEventWindow> = by_trace
        .into_iter()
        .map(|(tid, (start_ms, end_ms))| LlmLogEventWindow {
            start_ms,
            end_ms,
            trace_ids: vec![tid],
        })
        .collect();
    windows.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| a.end_ms.cmp(&b.end_ms))
    });

    let mut merged: Vec<LlmLogEventWindow> = Vec::new();
    for w in windows {
        if let Some(last) = merged.last_mut() {
            if w.start_ms <= last.end_ms {
                last.end_ms = last.end_ms.max(w.end_ms);
                last.trace_ids.extend(w.trace_ids);
                continue;
            }
        }
        merged.push(w);
    }

    let limit = max_windows.max(1);
    while merged.len() > limit {
        let mut closest = 0usize;
        let mut smallest_gap = i64::MAX;
        for idx in 0..merged.len().saturating_sub(1) {
            let gap = merged[idx + 1].start_ms.saturating_sub(merged[idx].end_ms);
            if gap < smallest_gap {
                smallest_gap = gap;
                closest = idx;
            }
        }
        let right = merged.remove(closest + 1);
        let left = &mut merged[closest];
        left.start_ms = left.start_ms.min(right.start_ms);
        left.end_ms = left.end_ms.max(right.end_ms);
        left.trace_ids.extend(right.trace_ids);
    }
    merged
}

fn to_preview(text: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = true;
    for ch in text.chars() {
        if count >= LLM_USER_MESSAGE_PREVIEW_LENGTH {
            break;
        }
        let is_space = matches!(ch, ' ' | '\n' | '\t' | '\r');
        if is_space {
            if !last_space {
                out.push(' ');
                count += 1;
            }
            last_space = true;
            continue;
        }
        out.push(ch);
        count += 1;
        last_space = false;
    }
    out.trim().to_string()
}

fn title_from_log_records(records: &[LlmLogEventRecord]) -> String {
    let mut by_span: BTreeMap<(usize, String), Vec<LlmLogEventRecord>> = BTreeMap::new();
    let mut first_order: HashMap<String, usize> = HashMap::new();
    for (idx, rec) in sort_log_records(records).into_iter().enumerate() {
        let sid = rec.span_id.to_ascii_lowercase();
        let ord = *first_order.entry(sid.clone()).or_insert(idx);
        by_span.entry((ord, sid)).or_default().push(rec.clone());
    }
    for span_recs in by_span.values() {
        let content = read_log_events_content(span_recs);
        for msg in content.input.iter().rev() {
            if msg.role != "user" {
                continue;
            }
            let text = msg
                .parts
                .iter()
                .filter(|p| p.part_type == LlmMessagePartType::Text)
                .map(|p| p.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let preview = to_preview(&text);
            if !preview.is_empty() {
                return preview;
            }
        }
    }
    String::new()
}

// ============================================================================
// Call Counting (Common/Utils/Telemetry/LlmCallCounting.ts + LlmCountedCallsSql.ts)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct CountedFigures {
    tokens: bool,
    cost: bool,
}

fn call_key(trace_id: &str, span_id: &str) -> String {
    format!("{trace_id}/{span_id}")
}

fn carries_tokens(call: &LlmConversationCall) -> bool {
    call.input_tokens > 0 || call.output_tokens > 0
}

fn carries_cost(call: &LlmConversationCall) -> bool {
    call.cost_usd.is_finite() && call.cost_usd > 0.0
}

fn compute_counted_figures(calls: &[LlmConversationCall]) -> HashMap<String, CountedFigures> {
    let mut parents_of_tokens: HashSet<String> = HashSet::new();
    let mut parents_of_cost: HashSet<String> = HashSet::new();
    let mut token_starts: HashMap<&str, Vec<i64>> = HashMap::new();
    let mut cost_starts: HashMap<&str, Vec<i64>> = HashMap::new();

    for call in calls {
        let has_tokens = carries_tokens(call);
        let has_cost = carries_cost(call);

        if !call.parent_span_id.is_empty() && call.parent_span_id != call.span_id {
            let parent = call_key(&call.trace_id, &call.parent_span_id);
            if has_tokens {
                parents_of_tokens.insert(parent.clone());
            }
            if has_cost {
                parents_of_cost.insert(parent);
            }
        }
        if call.kind != LlmCallKind::Agent {
            if has_tokens {
                token_starts
                    .entry(&call.trace_id)
                    .or_default()
                    .push(call.start_ms);
            }
            if has_cost {
                cost_starts
                    .entry(&call.trace_id)
                    .or_default()
                    .push(call.start_ms);
            }
        }
    }

    let starts_within = |starts: Option<&Vec<i64>>, call: &LlmConversationCall| -> bool {
        starts.is_some_and(|list| list.iter().any(|&s| s >= call.start_ms && s <= call.end_ms))
    };

    let mut out = HashMap::with_capacity(calls.len());
    for call in calls {
        let key = call_key(&call.trace_id, &call.span_id);
        let is_agent = call.kind == LlmCallKind::Agent;
        let tokens = !(parents_of_tokens.contains(&key)
            || (is_agent && starts_within(token_starts.get(call.trace_id.as_str()), call)));
        let cost = !(parents_of_cost.contains(&key)
            || (is_agent && starts_within(cost_starts.get(call.trace_id.as_str()), call)));
        out.insert(key, CountedFigures { tokens, cost });
    }
    out
}

// ============================================================================
// Transcript Builder (Common/Utils/Telemetry/LlmConversationTranscript.ts)
// ============================================================================

fn normalize_for_fingerprint(text: &str) -> String {
    let mut normalized = String::new();
    let mut norm_chars = 0usize;
    let mut total_len = 0usize;
    let mut last_space = true;
    let mut pending_space = false;

    for ch in text.chars() {
        let is_space = matches!(ch, ' ' | '\n' | '\t' | '\r');
        if is_space {
            if !last_space {
                pending_space = true;
            }
            last_space = true;
            continue;
        }
        if pending_space {
            total_len += 1;
            if norm_chars < FINGERPRINT_TEXT_LENGTH {
                normalized.push(' ');
                norm_chars += 1;
            }
            pending_space = false;
        }
        total_len += 1;
        if norm_chars < FINGERPRINT_TEXT_LENGTH {
            normalized.push(ch);
            norm_chars += 1;
        }
        last_space = false;
    }

    format!("{normalized}#{total_len}")
}

fn fingerprint_message(msg: &LlmMessage) -> String {
    let mut pieces: Vec<String> = Vec::with_capacity(msg.parts.len());
    for part in &msg.parts {
        match part.part_type {
            LlmMessagePartType::Text | LlmMessagePartType::Refusal => {
                pieces.push(format!("t:{}", normalize_for_fingerprint(&part.text)));
            }
            LlmMessagePartType::ToolCall => {
                pieces.push(format!(
                    "c:{}:{}:{}",
                    part.tool_call_id.as_deref().unwrap_or(""),
                    part.tool_name.as_deref().unwrap_or(""),
                    normalize_for_fingerprint(part.arguments.as_deref().unwrap_or("")),
                ));
            }
            LlmMessagePartType::ToolResult => {
                pieces.push(format!(
                    "r:{}:{}",
                    part.tool_call_id.as_deref().unwrap_or(""),
                    normalize_for_fingerprint(&part.text),
                ));
            }
            LlmMessagePartType::Media => {
                pieces.push(format!(
                    "m:{}:{}",
                    part.modality.as_deref().unwrap_or(""),
                    part.uri.as_deref().unwrap_or(""),
                ));
            }
            LlmMessagePartType::Other => {
                pieces.push(format!("o:{}", normalize_for_fingerprint(&part.text)));
            }
            LlmMessagePartType::Reasoning => {}
        }
    }
    format!("{}|{}", msg.role, pieces.join("¦"))
}

fn collapse_whitespace(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    let mut last_space = true;
    for ch in text.chars() {
        if count > limit {
            break;
        }
        let is_space = matches!(ch, ' ' | '\n' | '\t' | '\r');
        if is_space {
            if !last_space {
                out.push(' ');
                count += 1;
            }
            last_space = true;
            continue;
        }
        out.push(ch);
        count += 1;
        last_space = false;
    }
    out.trim_end().to_string()
}

/// Formats a one-line title (`LlmConversationTranscriptUtil.getTitle`).
pub fn first_line_title(text: &str, limit: usize) -> String {
    let collapsed = collapse_whitespace(text, limit + 1);
    let char_count = collapsed.chars().count();
    if char_count <= limit {
        return collapsed;
    }
    let truncated: String = collapsed.chars().take(limit.saturating_sub(1)).collect();
    format!("{}…", truncated.trim_end())
}

fn is_question(msg: &LlmMessage) -> bool {
    msg.role == "user"
        && msg.parts.iter().any(|p| {
            (p.part_type == LlmMessagePartType::Text && !p.text.trim().is_empty())
                || p.part_type == LlmMessagePartType::Media
        })
}

const fn same_moment_rank(ty: LlmTranscriptStepType) -> u8 {
    match ty {
        LlmTranscriptStepType::Instructions => 0,
        LlmTranscriptStepType::UserMessage => 1,
        _ => 2,
    }
}

fn join_part_text(parts: &[LlmMessagePart], ty: LlmMessagePartType) -> String {
    parts
        .iter()
        .filter(|p| p.part_type == ty && !p.text.trim().is_empty())
        .map(|p| p.text.trim())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn call_has_content(content: &LlmCallContent) -> bool {
    !content.input.is_empty()
        || !content.output.is_empty()
        || !content.system_instructions.is_empty()
        || content
            .tool
            .as_ref()
            .is_some_and(|t| !t.arguments.is_empty() || !t.result.is_empty())
}

fn add_unique(list: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && !list.iter().any(|existing| existing == trimmed) {
        list.push(trimmed.to_string());
    }
}

fn make_call_meta(call: &LlmConversationCall) -> LlmTranscriptCallMeta {
    let end_ms = call.end_ms.max(call.start_ms);
    let error_message = if !call.status_message.trim().is_empty() {
        call.status_message.trim().to_string()
    } else {
        call.content.error_type.trim().to_string()
    };
    LlmTranscriptCallMeta {
        span_id: call.span_id.clone(),
        trace_id: call.trace_id.clone(),
        kind: call.kind,
        name: call.name.clone(),
        model: call.model.clone(),
        provider: call.provider.clone(),
        agent_name: call.agent_name.clone(),
        start_ms: call.start_ms,
        end_ms,
        duration_ms: (call.end_ms - call.start_ms).max(0),
        input_tokens: call.input_tokens,
        output_tokens: call.output_tokens,
        cost_usd: call.cost_usd,
        finish_reasons: call.content.finish_reasons.clone(),
        issues: call.issues.clone(),
        evaluations: call.content.evaluations.clone(),
        error_message,
    }
}

#[derive(Default)]
struct TranscriptBuilder {
    steps: Vec<LlmTranscriptStep>,
    shown: HashMap<String, usize>,
    shown_tool_call_ids: HashSet<String>,
    shown_tool_result_ids: HashSet<String>,
    instructions_seen: HashSet<String>,
    instructions: String,
    step_counter: HashMap<String, usize>,
}

struct NewStep {
    step_type: LlmTranscriptStepType,
    at_ms: i64,
    call: LlmTranscriptCallMeta,
    text: String,
    reasoning: String,
    media: Vec<LlmMessagePart>,
    tool_call_id: String,
    tool_name: String,
    tool_arguments: String,
    from_history: bool,
}

impl TranscriptBuilder {
    fn push_step(&mut self, data: NewStep) {
        let count = {
            let e = self
                .step_counter
                .entry(data.call.span_id.clone())
                .or_insert(0);
            *e += 1;
            *e
        };
        self.steps.push(LlmTranscriptStep {
            id: format!("{}:{count}", data.call.span_id),
            step_type: data.step_type,
            at_ms: data.at_ms,
            call: data.call,
            text: data.text,
            reasoning: data.reasoning,
            media: data.media,
            tool_call_id: data.tool_call_id,
            tool_name: data.tool_name,
            tool_arguments: data.tool_arguments,
            from_history: data.from_history,
        });
    }

    fn note_instructions(&mut self, text: &str, call: &LlmTranscriptCallMeta) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = normalize_for_fingerprint(trimmed);
        if !self.instructions_seen.insert(key) {
            return;
        }
        if self.instructions.is_empty() {
            self.instructions = trimmed.to_string();
            return;
        }
        self.push_step(NewStep {
            step_type: LlmTranscriptStepType::Instructions,
            at_ms: call.start_ms,
            call: call.clone(),
            text: trimmed.to_string(),
            reasoning: String::new(),
            media: Vec::new(),
            tool_call_id: String::new(),
            tool_name: String::new(),
            tool_arguments: String::new(),
            from_history: false,
        });
    }

    fn take_if_new(&mut self, msg: &LlmMessage, occurrences: &mut HashMap<String, usize>) -> bool {
        let key = fingerprint_message(msg);
        let seen_in_call = {
            let e = occurrences.entry(key.clone()).or_insert(0);
            *e += 1;
            *e
        };
        let shown_so_far = self.shown.get(&key).copied().unwrap_or(0);
        if seen_in_call <= shown_so_far {
            return false;
        }
        self.shown.insert(key, shown_so_far + 1);
        true
    }

    fn mark_shown(&mut self, msg: &LlmMessage) {
        let key = fingerprint_message(msg);
        *self.shown.entry(key).or_insert(0) += 1;
    }

    fn has_shown_tool_call(&self, id: Option<&str>) -> bool {
        id.filter(|s| !s.is_empty())
            .is_some_and(|s| self.shown_tool_call_ids.contains(s))
    }

    fn has_shown_tool_result(&self, id: Option<&str>) -> bool {
        id.filter(|s| !s.is_empty())
            .is_some_and(|s| self.shown_tool_result_ids.contains(s))
    }

    fn tool_name_for(&self, id: Option<&str>) -> String {
        let Some(id) = id.filter(|s| !s.is_empty()) else {
            return String::new();
        };
        self.steps
            .iter()
            .find(|s| s.step_type == LlmTranscriptStepType::ToolCall && s.tool_call_id == id)
            .map(|s| s.tool_name.clone())
            .unwrap_or_default()
    }

    fn emit_message(
        &mut self,
        msg: &LlmMessage,
        at_ms: i64,
        call: &LlmTranscriptCallMeta,
        is_answer: bool,
    ) {
        let parts: Vec<LlmMessagePart> = msg
            .parts
            .iter()
            .filter(|p| match p.part_type {
                LlmMessagePartType::ToolCall => {
                    !self.has_shown_tool_call(p.tool_call_id.as_deref())
                }
                LlmMessagePartType::ToolResult => {
                    !self.has_shown_tool_result(p.tool_call_id.as_deref())
                }
                _ => true,
            })
            .cloned()
            .collect();

        let text = [
            join_part_text(&parts, LlmMessagePartType::Text),
            join_part_text(&parts, LlmMessagePartType::Refusal),
            join_part_text(&parts, LlmMessagePartType::Other),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
        let reasoning = join_part_text(&parts, LlmMessagePartType::Reasoning);
        let media: Vec<LlmMessagePart> = parts
            .iter()
            .filter(|p| p.part_type == LlmMessagePartType::Media)
            .cloned()
            .collect();

        match msg.role.as_str() {
            "system" => {
                self.note_instructions(&text, call);
                return;
            }
            "user" => {
                if !text.is_empty() || !media.is_empty() {
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::UserMessage,
                        at_ms,
                        call: call.clone(),
                        text,
                        reasoning: String::new(),
                        media,
                        tool_call_id: String::new(),
                        tool_name: String::new(),
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                }
            }
            "tool" => {
                if !text.is_empty()
                    && !parts
                        .iter()
                        .any(|p| p.part_type == LlmMessagePartType::ToolResult)
                {
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolResult,
                        at_ms,
                        call: call.clone(),
                        text,
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: String::new(),
                        tool_name: String::new(),
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                }
            }
            _ => {
                if !text.is_empty() || !reasoning.is_empty() || !media.is_empty() || is_answer {
                    let has_tool_call = parts
                        .iter()
                        .any(|p| p.part_type == LlmMessagePartType::ToolCall);
                    if !text.is_empty()
                        || !reasoning.is_empty()
                        || !media.is_empty()
                        || !has_tool_call
                    {
                        self.push_step(NewStep {
                            step_type: LlmTranscriptStepType::AssistantMessage,
                            at_ms,
                            call: call.clone(),
                            text,
                            reasoning,
                            media,
                            tool_call_id: String::new(),
                            tool_name: String::new(),
                            tool_arguments: String::new(),
                            from_history: !is_answer,
                        });
                    }
                }
            }
        }

        for part in parts {
            match part.part_type {
                LlmMessagePartType::ToolCall => {
                    if let Some(ref id) = part.tool_call_id {
                        if !id.is_empty() {
                            self.shown_tool_call_ids.insert(id.clone());
                        }
                    }
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolCall,
                        at_ms,
                        call: call.clone(),
                        text: String::new(),
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: part.tool_call_id.unwrap_or_default(),
                        tool_name: part.tool_name.unwrap_or_default(),
                        tool_arguments: part.arguments.unwrap_or_default(),
                        from_history: !is_answer,
                    });
                }
                LlmMessagePartType::ToolResult => {
                    if let Some(ref id) = part.tool_call_id {
                        if !id.is_empty() {
                            self.shown_tool_result_ids.insert(id.clone());
                        }
                    }
                    let tool_name = part
                        .tool_name
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| self.tool_name_for(part.tool_call_id.as_deref()));
                    self.push_step(NewStep {
                        step_type: LlmTranscriptStepType::ToolResult,
                        at_ms,
                        call: call.clone(),
                        text: part.text,
                        reasoning: String::new(),
                        media: Vec::new(),
                        tool_call_id: part.tool_call_id.unwrap_or_default(),
                        tool_name,
                        tool_arguments: String::new(),
                        from_history: false,
                    });
                }
                _ => {}
            }
        }
    }

    fn emit_tool_run(
        &mut self,
        call: &LlmTranscriptCallMeta,
        content: &LlmCallContent,
        fallback_name: &str,
    ) {
        let id = content
            .tool
            .as_ref()
            .map(|t| t.id.clone())
            .unwrap_or_default();
        let name = content
            .tool
            .as_ref()
            .map(|t| t.name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| fallback_name.to_string());
        let args = content
            .tool
            .as_ref()
            .map(|t| t.arguments.clone())
            .unwrap_or_default();
        let result_text = content
            .tool
            .as_ref()
            .map(|t| t.result.clone())
            .unwrap_or_default();

        if id.is_empty() || !self.has_shown_tool_call(Some(&id)) {
            if !id.is_empty() {
                self.shown_tool_call_ids.insert(id.clone());
            }
            self.push_step(NewStep {
                step_type: LlmTranscriptStepType::ToolCall,
                at_ms: call.start_ms,
                call: call.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: id.clone(),
                tool_name: name.clone(),
                tool_arguments: args,
                from_history: false,
            });
        }

        if call.issues.contains(&LlmAnswerIssue::Failed) {
            self.push_step(NewStep {
                step_type: LlmTranscriptStepType::Failure,
                at_ms: call.end_ms,
                call: call.clone(),
                text: call.error_message.clone(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: id.clone(),
                tool_name: name,
                tool_arguments: String::new(),
                from_history: false,
            });
            if !id.is_empty() {
                self.shown_tool_result_ids.insert(id);
            }
            return;
        }

        if !id.is_empty() && self.has_shown_tool_result(Some(&id)) {
            return;
        }
        if !id.is_empty() {
            self.shown_tool_result_ids.insert(id.clone());
        }
        self.push_step(NewStep {
            step_type: LlmTranscriptStepType::ToolResult,
            at_ms: call.end_ms,
            call: call.clone(),
            text: result_text,
            reasoning: String::new(),
            media: Vec::new(),
            tool_call_id: id,
            tool_name: name,
            tool_arguments: String::new(),
            from_history: false,
        });
    }
}

/// Builds a deduplicated, chronologically ordered transcript from one conversation's
/// calls (`LlmConversationTranscriptUtil.build`).
pub fn build_transcript(calls_input: &[LlmConversationCall]) -> LlmTranscript {
    let mut calls: Vec<LlmConversationCall> = calls_input.to_vec();
    calls.sort_by(|a, b| {
        a.start_ms
            .cmp(&b.start_ms)
            .then_with(|| b.end_ms.cmp(&a.end_ms))
            .then_with(|| a.span_id.cmp(&b.span_id))
    });

    let mut request_start_ms: HashMap<String, i64> = HashMap::new();
    for call in &calls {
        request_start_ms
            .entry(call.trace_id.clone())
            .and_modify(|s| *s = (*s).min(call.start_ms))
            .or_insert(call.start_ms);
    }

    let mut requests_with_question: HashSet<String> = HashSet::new();
    let mut children_of: HashMap<String, Vec<usize>> = HashMap::new();
    for (idx, call) in calls.iter().enumerate() {
        if !call.parent_span_id.is_empty() {
            children_of
                .entry(call.parent_span_id.clone())
                .or_default()
                .push(idx);
        }
    }

    let counted = compute_counted_figures(&calls);
    let mut builder = TranscriptBuilder::default();
    let mut issue_totals: HashMap<LlmAnswerIssue, i64> = HashMap::new();
    let mut models = Vec::new();
    let mut users = Vec::new();
    let mut service_ids = Vec::new();
    let mut cost_usd = 0.0f64;
    let mut input_tokens = 0i64;
    let mut output_tokens = 0i64;
    let mut answer_count = 0usize;
    let mut content_recorded = false;

    for call in &calls {
        let meta = make_call_meta(call);
        let child_indices = children_of.get(&call.span_id);
        let is_wrapper = child_indices.is_some_and(|v| !v.is_empty());
        let children_have_content =
            child_indices.is_some_and(|v| v.iter().any(|&ci| call_has_content(&calls[ci].content)));
        let figures = counted
            .get(&call_key(&call.trace_id, &call.span_id))
            .copied()
            .unwrap_or(CountedFigures {
                tokens: true,
                cost: true,
            });

        for &issue in &call.issues {
            *issue_totals.entry(issue).or_insert(0) += 1;
        }
        add_unique(&mut models, &call.model);
        add_unique(&mut users, &call.user_label);
        add_unique(&mut service_ids, &call.service_id);

        if figures.cost {
            cost_usd += call.cost_usd;
        }
        if figures.tokens {
            input_tokens += call.input_tokens;
            output_tokens += call.output_tokens;
        }
        if call.kind == LlmCallKind::Answer {
            answer_count += 1;
        }

        let recorded = call_has_content(&call.content);
        content_recorded = content_recorded || recorded;

        if is_wrapper && (children_have_content || !recorded) {
            let child_failed = child_indices.is_some_and(|v| {
                v.iter()
                    .any(|&ci| calls[ci].issues.contains(&LlmAnswerIssue::Failed))
            });
            if call.issues.contains(&LlmAnswerIssue::Failed) && !child_failed {
                builder.push_step(NewStep {
                    step_type: LlmTranscriptStepType::Failure,
                    at_ms: meta.end_ms,
                    call: meta,
                    text: call.status_message.trim().to_string(),
                    reasoning: String::new(),
                    media: Vec::new(),
                    tool_call_id: String::new(),
                    tool_name: String::new(),
                    tool_arguments: String::new(),
                    from_history: false,
                });
            }
            continue;
        }

        if call.kind == LlmCallKind::Tool {
            builder.emit_tool_run(&meta, &call.content, &call.tool_name);
            continue;
        }

        if matches!(call.kind, LlmCallKind::Embedding | LlmCallKind::Retrieval) {
            let is_failed = call.issues.contains(&LlmAnswerIssue::Failed);
            let err_msg = if is_failed {
                meta.error_message.clone()
            } else {
                String::new()
            };
            builder.push_step(NewStep {
                step_type: if is_failed {
                    LlmTranscriptStepType::Failure
                } else {
                    LlmTranscriptStepType::Activity
                },
                at_ms: meta.start_ms,
                call: meta,
                text: err_msg,
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
            continue;
        }

        if !call.content.system_instructions.is_empty() {
            builder.note_instructions(&call.content.system_instructions, &meta);
        }

        let mut occurrences: HashMap<String, usize> = HashMap::new();
        for msg in &call.content.input {
            if builder.take_if_new(msg, &mut occurrences) {
                let mut at_ms = meta.start_ms;
                if !call.trace_id.is_empty()
                    && is_question(msg)
                    && !requests_with_question.contains(&call.trace_id)
                {
                    requests_with_question.insert(call.trace_id.clone());
                    let req_start = request_start_ms
                        .get(&call.trace_id)
                        .copied()
                        .unwrap_or(meta.start_ms);
                    at_ms = at_ms.min(req_start);
                }
                builder.emit_message(msg, at_ms, &meta, false);
            }
        }

        let answer = call.content.output.first();
        if let Some(ans) = answer.filter(|a| !a.parts.is_empty()) {
            builder.mark_shown(ans);
            let mut normalized_ans = ans.clone();
            if normalized_ans.role.is_empty() {
                normalized_ans.role = "assistant".to_string();
            }
            builder.emit_message(&normalized_ans, meta.end_ms, &meta, true);
        } else if call.issues.contains(&LlmAnswerIssue::Failed) {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::Failure,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: meta.error_message.clone(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
        } else if !call.content.output.is_empty() {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::AssistantMessage,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
        } else if matches!(
            call.kind,
            LlmCallKind::Answer | LlmCallKind::Other | LlmCallKind::Agent
        ) {
            builder.push_step(NewStep {
                step_type: LlmTranscriptStepType::SilentAnswer,
                at_ms: meta.end_ms,
                call: meta.clone(),
                text: String::new(),
                reasoning: String::new(),
                media: Vec::new(),
                tool_call_id: String::new(),
                tool_name: String::new(),
                tool_arguments: String::new(),
                from_history: false,
            });
        }

        if let Some(ans) = answer.filter(|a| !a.parts.is_empty()) {
            if call.issues.contains(&LlmAnswerIssue::Failed) && message_text(ans).is_empty() {
                builder.push_step(NewStep {
                    step_type: LlmTranscriptStepType::Failure,
                    at_ms: meta.end_ms,
                    call: meta.clone(),
                    text: meta.error_message.clone(),
                    reasoning: String::new(),
                    media: Vec::new(),
                    tool_call_id: String::new(),
                    tool_name: String::new(),
                    tool_arguments: String::new(),
                    from_history: false,
                });
            }
        }
    }

    let mut indexed_steps: Vec<(usize, LlmTranscriptStep)> =
        builder.steps.into_iter().enumerate().collect();
    indexed_steps.sort_by(|(li, ls), (ri, rs)| {
        ls.at_ms
            .cmp(&rs.at_ms)
            .then_with(|| same_moment_rank(ls.step_type).cmp(&same_moment_rank(rs.step_type)))
            .then_with(|| li.cmp(ri))
    });
    let steps: Vec<LlmTranscriptStep> = indexed_steps.into_iter().map(|(_, s)| s).collect();

    let title = steps
        .iter()
        .find(|s| s.step_type == LlmTranscriptStepType::UserMessage && !s.text.trim().is_empty())
        .map(|s| first_line_title(&s.text, LLM_TRANSCRIPT_TITLE_LENGTH))
        .unwrap_or_default();

    let start_ms = calls.iter().map(|c| c.start_ms).min().unwrap_or(0);
    let end_ms = calls
        .iter()
        .map(|c| c.end_ms.max(c.start_ms))
        .max()
        .unwrap_or(0);
    let user_message_count = steps
        .iter()
        .filter(|s| s.step_type == LlmTranscriptStepType::UserMessage)
        .count();

    let mut issue_counts = Map::new();
    for issue in ALL_ISSUES {
        let count = issue_totals.get(&issue).copied().unwrap_or(0);
        issue_counts.insert(issue.as_str().to_string(), json!(count));
    }

    LlmTranscript {
        steps,
        instructions: builder.instructions,
        title,
        start_ms,
        end_ms,
        call_count: calls.len(),
        answer_count,
        user_message_count,
        cost_usd,
        input_tokens,
        output_tokens,
        issue_counts,
        models,
        users,
        service_ids,
        content_recorded,
    }
}

// ============================================================================
// ClickHouse SQL Builders (LlmConversationService.ts + LlmCountedCallsSql.ts)
// ============================================================================

const CONVERSATION_KEY_SQL: &str =
    "if(llmConversationId != '', concat('c:', llmConversationId), concat('t:', lower(traceId)))";
const IS_ANSWER_SQL: &str =
    "(llmCallKind = 'answer' OR (llmCallKind = '' AND ifNull(llmRequestModel, '') != ''))";
const IS_FAILED_SQL: &str = "(ifNull(statusCode, 0) = 2 OR has(llmIssues, 'failed'))";
const HAS_PROBLEM_SQL: &str = "(ifNull(statusCode, 0) = 2 OR notEmpty(llmIssues))";

const LLM_CARRIES_ANY_SQL: &str =
    "((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0) OR llmCost > 0)";
const LLM_FIGURES_CARRIED_SQL: &str = "arrayFilter(carriedTag -> carriedTag != '', [if((llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0), 't', ''), if(llmCost > 0, 'c', '')])";

fn issue_condition_sql(issue: LlmAnswerIssue) -> String {
    match issue {
        LlmAnswerIssue::Failed => IS_FAILED_SQL.to_string(),
        other => format!("has(llmIssues, '{}')", other.as_str()),
    }
}

fn issue_count_sql(issue: LlmAnswerIssue) -> String {
    format!("countIf({})", issue_condition_sql(issue))
}

struct SpanScope<'a> {
    db: &'a str,
    project_id: &'a str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    includes_end: bool,
    service_filter: &'a TelemetryServiceFilter,
}

fn append_span_scope(stmt: &mut Statement, scope: &SpanScope<'_>) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, scope.project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(scope.start),
    );
    stmt.push_sql(if scope.includes_end {
        " AND startTime <= "
    } else {
        " AND startTime < "
    });
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(scope.end),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    scope
        .service_filter
        .append_to_statement(stmt, "primaryEntityId");
}

fn append_carrier_where(stmt: &mut Statement, scope: &SpanScope<'_>) {
    let win_start = scope.start - Duration::milliseconds(LLM_CARRIER_WINDOW_BEFORE_MS);
    let win_end = scope.end + Duration::milliseconds(LLM_CARRIER_WINDOW_AFTER_MS);
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, scope.project_id.to_string());
    stmt.push_sql(" AND isLlmSpan = 1 AND startTime >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(win_start),
    );
    stmt.push_sql(" AND startTime <= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(win_end),
    );
    stmt.push_sql(" AND retentionDate >= now()");
    scope
        .service_filter
        .append_to_statement(stmt, "primaryEntityId");
    stmt.push_sql(" AND ");
    stmt.push_sql(LLM_CARRIES_ANY_SQL);
}

fn append_counted_column(stmt: &mut Statement, scope: &SpanScope<'_>, column: &str, tag: &str) {
    stmt.push_sql("if((cityHash64(traceId, spanId, '");
    stmt.push_sql(tag);
    stmt.push_sql("') IN (SELECT cityHash64(traceId, ifNull(parentSpanId, ''), arrayJoin(");
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(")) FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND ifNull(parentSpanId, '') != '' AND ifNull(parentSpanId, '') != spanId) OR \
         (llmCallKind = 'agent' AND cityHash64(traceId, spanId, '",
    );
    stmt.push_sql(tag);
    stmt.push_sql(
        "') IN (SELECT cityHash64(runTraceId, runSpanId, runFigure) FROM \
         (SELECT cityHash64(traceId) AS innerTraceHash, startTimeUnixNano AS innerStart, arrayJoin(",
    );
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(") AS innerFigure FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind != 'agent' AND cityHash64(traceId) IN (SELECT cityHash64(traceId) FROM ",
    );
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind = 'agent')) AS innerCall INNER JOIN \
         (SELECT cityHash64(traceId) AS runTraceHash, traceId AS runTraceId, spanId AS runSpanId, \
         startTimeUnixNano AS runStart, endTimeUnixNano AS runEnd, arrayJoin(",
    );
    stmt.push_sql(LLM_FIGURES_CARRIED_SQL);
    stmt.push_sql(") AS runFigure FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_carrier_where(stmt, scope);
    stmt.push_sql(
        " AND llmCallKind = 'agent') AS agentRun \
         ON innerCall.innerTraceHash = agentRun.runTraceHash AND innerCall.innerFigure = agentRun.runFigure \
         WHERE innerCall.innerStart >= agentRun.runStart AND innerCall.innerStart <= agentRun.runEnd))), 0, ",
    );
    stmt.push_sql(column);
    stmt.push_sql(")");
}

fn append_counted_sums(stmt: &mut Statement, scope: &SpanScope<'_>, prefix: &str) {
    stmt.push_sql("sum(");
    append_counted_column(stmt, scope, "llmCost", "c");
    stmt.push_sql(&format!(") AS {prefix}costUsd, sum("));
    append_counted_column(stmt, scope, "llmInputTokens", "t");
    stmt.push_sql(&format!(") AS {prefix}inputTokens, sum("));
    append_counted_column(stmt, scope, "llmOutputTokens", "t");
    stmt.push_sql(&format!(") AS {prefix}outputTokens, "));
}

struct ListFilters {
    model: Option<String>,
    person: Option<String>,
    search: Option<String>,
    issue: Option<LlmIssueFilter>,
    sort: LlmConversationSort,
    limit: usize,
    skip: usize,
}

fn ilike_pattern(text: &str) -> String {
    format!("%{}%", escape_ilike_pattern(text))
}

fn append_list_having(stmt: &mut Statement, filters: &ListFilters, include_issue: bool) {
    let mut count = 0usize;
    let push_sep = |stmt: &mut Statement, count: &mut usize| {
        if *count == 0 {
            stmt.push_sql(" HAVING ");
        } else {
            stmt.push_sql(" AND ");
        }
        *count += 1;
    };

    if let Some(ref model) = filters.model {
        push_sep(stmt, &mut count);
        stmt.push_sql("countIf(ifNull(llmRequestModel, '') = ");
        stmt.push_text_param(model, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmResponseModel, '') = ");
        stmt.push_text_param(model, ParamOptions::plain());
        stmt.push_sql(") > 0");
    }

    if let Some(ref person) = filters.person {
        let pat = ilike_pattern(person);
        push_sep(stmt, &mut count);
        stmt.push_sql("countIf(ifNull(llmUserEmail, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserId, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(") > 0");
    }

    if let Some(ref search) = filters.search {
        let pat = ilike_pattern(search);
        push_sep(stmt, &mut count);
        stmt.push_sql("(countIf(llmUserMessagePreview ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserEmail, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmUserId, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmRequestModel, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmAgentName, '') ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(") > 0 OR conversationKey ILIKE ");
        stmt.push_text_param(&pat, ParamOptions::plain());
        stmt.push_sql(")");
    }

    if include_issue {
        if let Some(issue_filter) = filters.issue {
            push_sep(stmt, &mut count);
            match issue_filter {
                LlmIssueFilter::Any => {
                    stmt.push_sql(&format!("countIf({HAS_PROBLEM_SQL}) > 0"));
                }
                LlmIssueFilter::One(issue) => {
                    stmt.push_sql(&format!("{} > 0", issue_count_sql(issue)));
                }
            }
        }
    }
}

fn build_list_statement(scope: &SpanScope<'_>, filters: &ListFilters) -> Statement {
    let issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| format!("{} AS {}", issue_count_sql(i), i.count_alias()))
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql(format!(
        "SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         any(llmConversationId) AS conversationId, \
         argMin(traceId, startTimeUnixNano) AS firstTraceId, \
         intDiv(min(startTimeUnixNano), {NANOS_PER_MILLI}) AS startedAtMs, \
         intDiv(max(endTimeUnixNano), {NANOS_PER_MILLI}) AS endedAtMs, \
         count() AS callCount, \
         countIf({IS_ANSWER_SQL}) AS answerCount, "
    ));
    append_counted_sums(&mut stmt, scope, "");
    stmt.push_sql(&format!(
        "{issue_cols}, \
         maxIf(toFloat64(durationUnixNano), {IS_ANSWER_SQL}) AS slowestAnswerNano, \
         argMinIf(llmUserMessagePreview, startTimeUnixNano, llmUserMessagePreview != '') AS title, \
         groupUniqArrayIf(5)(ifNull(llmRequestModel, ''), ifNull(llmRequestModel, '') != '') AS models, \
         groupUniqArrayIf(5)("
    ));
    append_llm_person_sql(&mut stmt);
    stmt.push_sql(", ");
    append_llm_person_sql(&mut stmt);
    stmt.push_sql(
        " != '') AS people, \
         groupUniqArray(5)(primaryEntityId) AS serviceIds, \
         groupUniqArrayIf(5)(ifNull(llmAgentName, ''), ifNull(llmAgentName, '') != '') AS agents \
         FROM ",
    );
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);
    stmt.push_sql(" GROUP BY conversationKey");
    append_list_having(&mut stmt, filters, true);
    stmt.push_sql(&format!(
        " ORDER BY {} LIMIT {} OFFSET {}",
        filters.sort.order_by_sql(),
        filters.limit + 1,
        filters.skip,
    ));
    stmt
}

fn build_summary_statement(scope: &SpanScope<'_>, filters: &ListFilters) -> Statement {
    let inner_issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| format!("{} AS inner_{}", issue_count_sql(i), i.count_alias()))
        .collect::<Vec<_>>()
        .join(", ");
    let outer_issue_cols: String = ALL_ISSUES
        .iter()
        .map(|&i| {
            format!(
                "countIf(inner_{} > 0) AS {}Conversations",
                i.count_alias(),
                i.count_alias()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");

    let mut stmt = Statement::from_sql(format!(
        "SELECT count() AS conversationCount, \
         sum(inner_callCount) AS callCount, \
         sum(inner_answerCount) AS answerCount, \
         sum(inner_problemCallCount) AS problemCallCount, \
         countIf(inner_problemCallCount > 0) AS problemConversationCount, \
         {outer_issue_cols}, \
         sum(inner_costUsd) AS costUsd, \
         sum(inner_inputTokens) AS inputTokens, \
         sum(inner_outputTokens) AS outputTokens, \
         quantilesMerge(0.5, 0.95)(inner_answerLatencyState) AS answerLatencyNano \
         FROM (SELECT {CONVERSATION_KEY_SQL} AS conversationKey, \
         count() AS inner_callCount, \
         countIf({IS_ANSWER_SQL}) AS inner_answerCount, \
         countIf({HAS_PROBLEM_SQL}) AS inner_problemCallCount, \
         {inner_issue_cols}, "
    ));
    append_counted_sums(&mut stmt, scope, "inner_");
    stmt.push_sql(&format!(
        "quantilesStateIf(0.5, 0.95)(toFloat64(durationUnixNano), {IS_ANSWER_SQL}) AS inner_answerLatencyState \
         FROM "
    ));
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);
    stmt.push_sql(" GROUP BY conversationKey");
    append_list_having(&mut stmt, filters, false);
    stmt.push_sql(")");
    stmt
}

fn build_calls_statement(scope: &SpanScope<'_>, key: &LlmConversationKey) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT spanId, traceId, ifNull(parentSpanId, '') AS parentSpanId, ifNull(name, '') AS name, \
         intDiv(startTimeUnixNano, {NANOS_PER_MILLI}) AS startMs, \
         intDiv(endTimeUnixNano, {NANOS_PER_MILLI}) AS endMs, \
         ifNull(statusCode, 0) AS statusCode, ifNull(statusMessage, '') AS statusMessage, \
         llmCallKind, ifNull(llmOperation, '') AS llmOperation, \
         ifNull(llmRequestModel, '') AS llmRequestModel, ifNull(llmResponseModel, '') AS llmResponseModel, \
         ifNull(llmSystem, '') AS llmSystem, ifNull(llmAgentName, '') AS llmAgentName, \
         ifNull(llmToolName, '') AS llmToolName, \
         llmInputTokens, llmOutputTokens, llmCost, llmIssues, \
         ifNull(llmUserEmail, '') AS llmUserEmail, ifNull(llmUserId, '') AS llmUserId, \
         primaryEntityId, attributes, events \
         FROM "
    ));
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);

    match key.kind {
        LlmConversationKeyKind::Conversation => {
            stmt.push_sql(" AND llmConversationId = ");
            stmt.push_text_param(&key.value, ParamOptions::plain());
        }
        LlmConversationKeyKind::Request => {
            stmt.push_sql(" AND traceId = ");
            stmt.push_text_param(&key.value, ParamOptions::plain());
            stmt.push_sql(" AND llmConversationId = ''");
        }
    }

    stmt.push_sql(&format!(
        " ORDER BY startTimeUnixNano ASC LIMIT {}",
        LLM_CONVERSATION_MAX_CALLS + 1
    ));
    stmt
}

fn build_answer_count_statement(
    scope: &SpanScope<'_>,
    issues: &[LlmAnswerIssue],
    slow_answer_ms: Option<i64>,
    model: Option<&str>,
) -> Statement {
    let mut stmt = Statement::from_sql(format!("SELECT countIf({IS_ANSWER_SQL}) AS answerCount, "));
    let has_slow = slow_answer_ms.is_some_and(|ms| ms > 0);
    if issues.is_empty() && !has_slow {
        stmt.push_sql("toUInt64(0) AS badAnswerCount");
    } else {
        stmt.push_sql(&format!("countIf({IS_ANSWER_SQL} AND ("));
        let mut first = true;
        for &issue in issues {
            if !first {
                stmt.push_sql(" OR ");
            }
            first = false;
            stmt.push_sql(&issue_condition_sql(issue));
        }
        if let Some(ms) = slow_answer_ms.filter(|&m| m > 0) {
            if !first {
                stmt.push_sql(" OR ");
            }
            let nanos = i128::from(ms) * 1_000_000;
            stmt.push_sql("durationUnixNano > ");
            stmt.push_param(ChParamType::Int64, nanos.to_string());
        }
        stmt.push_sql(")) AS badAnswerCount");
    }
    stmt.push_sql(" FROM ");
    stmt.push_identifier(scope.db);
    stmt.push_sql(".SpanItemV3");
    append_span_scope(&mut stmt, scope);

    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        stmt.push_sql(" AND (ifNull(llmRequestModel, '') = ");
        stmt.push_text_param(m, ParamOptions::plain());
        stmt.push_sql(" OR ifNull(llmResponseModel, '') = ");
        stmt.push_text_param(m, ParamOptions::plain());
        stmt.push_sql(")");
    }
    stmt
}

fn append_log_events_where(
    stmt: &mut Statement,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
    event_names: &[&str],
) {
    stmt.push_sql(" WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND retentionDate >= now() AND (");
    for (idx, w) in windows.iter().enumerate() {
        if idx > 0 {
            stmt.push_sql(" OR ");
        }
        let s_dt = Utc
            .timestamp_millis_opt(w.start_ms)
            .single()
            .unwrap_or_else(Utc::now);
        let e_dt = Utc
            .timestamp_millis_opt(w.end_ms)
            .single()
            .unwrap_or_else(Utc::now);
        stmt.push_sql("(time >= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(s_dt));
        stmt.push_sql(" AND time <= ");
        stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(e_dt));
        stmt.push_sql(" AND ifNull(traceId, '') IN (");
        stmt.push_text_in_list(&w.trace_ids, false);
        stmt.push_sql("))");
    }
    let event_vec: Vec<String> = event_names.iter().map(|&s| s.to_string()).collect();
    let details_attrs: Vec<String> = LLM_INFERENCE_DETAILS_CONTENT_ATTRS
        .iter()
        .map(|&s| s.to_string())
        .collect();
    stmt.push_sql(") AND (attributes[");
    stmt.push_text_param(LLM_LOG_EVENT_NAME_ATTR, ParamOptions::plain());
    stmt.push_sql("] IN (");
    stmt.push_text_in_list(&event_vec, false);
    stmt.push_sql(") OR (attributes[");
    stmt.push_text_param(LLM_LOG_EVENT_NAME_ATTR, ParamOptions::plain());
    stmt.push_sql("] = '' AND hasAny(attributeKeys, ");
    stmt.push_text_array_param(&details_attrs, ParamOptions::plain());
    stmt.push_sql(")))");
    log_filter.append_to_statement(stmt, "primaryEntityId");
}

fn build_log_events_statement(
    db: &str,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
    span_ids: &[String],
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT ifNull(traceId, '') AS traceId, ifNull(spanId, '') AS spanId, \
         toString(timeUnixNano) AS timeUnixNano, \
         toString(ifNull(observedTimeUnixNano, 0)) AS observedTimeUnixNano, \
         toString(_part_offset) AS rowOffset, attributes, \
         if(length(ifNull(body, '')) > {LLM_MESSAGE_MAX_JSON_LENGTH}, '', ifNull(body, '')) AS body \
         FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3");
    append_log_events_where(
        &mut stmt,
        project_id,
        windows,
        log_filter,
        LLM_CONTENT_EVENT_NAMES,
    );
    if !span_ids.is_empty() {
        let lower_ids: Vec<String> = span_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
        stmt.push_sql(" AND (lower(ifNull(spanId, '')) IN (");
        stmt.push_text_in_list(&lower_ids, false);
        stmt.push_sql(") OR ifNull(spanId, '') = '')");
    }
    stmt.push_sql(&format!(
        " ORDER BY time DESC LIMIT {}",
        LLM_LOG_EVENT_MAX_RECORDS + 1
    ));
    stmt
}

fn build_log_titles_statement(
    db: &str,
    project_id: &str,
    windows: &[LlmLogEventWindow],
    log_filter: &TelemetryServiceFilter,
) -> Statement {
    let mut stmt = Statement::from_sql(format!(
        "SELECT ifNull(traceId, '') AS traceId, ifNull(spanId, '') AS spanId, \
         toString(timeUnixNano) AS timeUnixNano, \
         toString(ifNull(observedTimeUnixNano, 0)) AS observedTimeUnixNano, \
         toString(_part_offset) AS rowOffset, attributes, \
         if(length(ifNull(body, '')) > {LLM_MESSAGE_MAX_JSON_LENGTH}, '', ifNull(body, '')) AS body \
         FROM "
    ));
    stmt.push_identifier(db);
    stmt.push_sql(".LogItemV3");
    append_log_events_where(
        &mut stmt,
        project_id,
        windows,
        log_filter,
        LLM_TITLE_EVENT_NAMES,
    );
    stmt.push_sql(&format!(
        " ORDER BY time ASC LIMIT {LLM_LOG_EVENT_TITLE_RECORDS_PER_TRACE} BY traceId LIMIT {LLM_LOG_EVENT_MAX_RECORDS}"
    ));
    stmt
}

// ============================================================================
// JSON Row Readers & Converters
// ============================================================================

fn json_f64(obj: &Map<String, Value>, key: &str) -> f64 {
    obj.get(key)
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_i64().map(|n| n as f64))
                .or_else(|| v.as_u64().map(|n| n as f64))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite())
        .unwrap_or(0.0)
}

fn json_opt_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?;
    if v.is_null() {
        return None;
    }
    if let Some(s) = v.as_str() {
        if s.trim().is_empty() {
            return None;
        }
        return s.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    }
    v.as_f64()
        .or_else(|| v.as_i64().map(|n| n as f64))
        .or_else(|| v.as_u64().map(|n| n as f64))
        .filter(|n| n.is_finite())
}

fn json_i64(obj: &Map<String, Value>, key: &str) -> i64 {
    obj.get(key)
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|n| i64::try_from(n).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
                .or_else(|| {
                    v.as_f64()
                        .filter(|n| n.is_finite())
                        .map(|n| n.trunc() as i64)
                })
        })
        .unwrap_or(0)
}

fn json_str(obj: &Map<String, Value>, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn json_string_array(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .take(50)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn read_issue_columns(obj: &Map<String, Value>, suffix: &str) -> Map<String, Value> {
    let mut out = Map::new();
    for issue in ALL_ISSUES {
        let col = format!("{}{suffix}", issue.count_alias());
        let val = json_i64(obj, &col).max(0);
        out.insert(issue.as_str().to_string(), json!(val));
    }
    out
}

fn format_epoch_ms_iso(ms: i64) -> String {
    Utc.timestamp_millis_opt(ms)
        .single()
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn extract_partial_json_message_text(raw: &str) -> Option<String> {
    let search_from = raw
        .find("\"role\":\"user\"")
        .or_else(|| raw.find("\"role\": \"user\""))
        .unwrap_or(0);
    let slice = raw.get(search_from..)?;
    for key in ["\"content\"", "\"text\""] {
        let mut offset = 0usize;
        while let Some(pos) = slice.get(offset..).and_then(|s| s.find(key)) {
            let after_key = slice.get(offset + pos + key.len()..)?;
            let after_ws = after_key.trim_start();
            if let Some(after_colon) = after_ws.strip_prefix(':') {
                let after_ws2 = after_colon.trim_start();
                if let Some(quoted) = after_ws2.strip_prefix('"') {
                    let mut out = String::new();
                    let mut chars = quoted.chars();
                    while let Some(ch) = chars.next() {
                        if ch == '"' {
                            break;
                        }
                        if ch == '\\' {
                            match chars.next() {
                                Some('n') => out.push('\n'),
                                Some('r') => out.push('\r'),
                                Some('t') => out.push('\t'),
                                Some('"') => out.push('"'),
                                Some('\\') => out.push('\\'),
                                Some('/') => out.push('/'),
                                Some(other) => out.push(other),
                                None => break,
                            }
                        } else {
                            out.push(ch);
                        }
                    }
                    if !out.trim().is_empty() {
                        return Some(out);
                    }
                }
            }
            offset += pos + key.len();
        }
    }
    None
}

/// Cleans a `llmUserMessagePreview` column value into a display title.
///
/// Normally `llmUserMessagePreview` already holds plain user prompt text,
/// but if an ingest pipeline stored raw serialized `gen_ai.input.messages`
/// JSON (complete or truncated at 300 chars), this extracts the first user
/// question cleanly instead of displaying raw JSON in the list UI.
pub fn normalize_preview_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            let messages = normalize_messages(&parsed, "user", LLM_MESSAGE_MAX_JSON_LENGTH);
            if let Some(msg) = messages
                .iter()
                .find(|m| is_question(m))
                .or_else(|| messages.iter().find(|m| !message_text(m).trim().is_empty()))
            {
                let text = message_text(msg);
                let title = first_line_title(&text, LLM_TRANSCRIPT_TITLE_LENGTH);
                if !title.is_empty() {
                    return title;
                }
            }
        } else if trimmed.contains("\"role\"")
            && (trimmed.contains("\"content\"") || trimmed.contains("\"text\""))
        {
            if let Some(extracted) = extract_partial_json_message_text(trimmed) {
                let title = first_line_title(&extracted, LLM_TRANSCRIPT_TITLE_LENGTH);
                if !title.is_empty() {
                    return title;
                }
            }
        }
    }
    trimmed.to_string()
}

fn row_to_list_item(row: &Value) -> Option<LlmConversationListItem> {
    let obj = row.as_object()?;
    let key = LlmConversationKey::decode(obj.get("conversationKey").and_then(Value::as_str))?;
    let started_ms = json_i64(obj, "startedAtMs");
    let ended_ms = json_i64(obj, "endedAtMs").max(started_ms);
    let slowest_nano = json_f64(obj, "slowestAnswerNano").max(0.0);

    Some(LlmConversationListItem {
        key: key.encode(),
        kind: key.kind,
        conversation_id: match key.kind {
            LlmConversationKeyKind::Conversation => key.value,
            LlmConversationKeyKind::Request => String::new(),
        },
        trace_id: json_str(obj, "firstTraceId"),
        title: normalize_preview_title(&json_str(obj, "title")),
        started_at: format_epoch_ms_iso(started_ms),
        ended_at: format_epoch_ms_iso(ended_ms),
        duration_ms: (ended_ms - started_ms).max(0),
        call_count: json_i64(obj, "callCount").max(0),
        answer_count: json_i64(obj, "answerCount").max(0),
        cost_usd: json_f64(obj, "costUsd"),
        input_tokens: json_i64(obj, "inputTokens").max(0),
        output_tokens: json_i64(obj, "outputTokens").max(0),
        issue_counts: read_issue_columns(obj, ""),
        slowest_answer_ms: (slowest_nano / 1_000_000.0).round() as i64,
        models: json_string_array(obj, "models"),
        people: json_string_array(obj, "people"),
        service_ids: json_string_array(obj, "serviceIds"),
        agents: json_string_array(obj, "agents"),
    })
}

fn row_to_summary(row: Option<&Value>) -> LlmConversationSummary {
    let empty = Map::new();
    let obj = row.and_then(Value::as_object).unwrap_or(&empty);
    let answer_count = json_i64(obj, "answerCount").max(0);
    let latency = obj.get("answerLatencyNano").and_then(Value::as_array);
    let to_ms = |idx: usize| -> Option<i64> {
        if answer_count == 0 {
            return None;
        }
        let nano = json_opt_f64(latency.and_then(|arr| arr.get(idx)))?;
        Some((nano / 1_000_000.0).round() as i64)
    };
    LlmConversationSummary {
        conversation_count: json_i64(obj, "conversationCount").max(0),
        call_count: json_i64(obj, "callCount").max(0),
        answer_count,
        problem_call_count: json_i64(obj, "problemCallCount").max(0),
        problem_conversation_count: json_i64(obj, "problemConversationCount").max(0),
        issue_conversation_counts: read_issue_columns(obj, "Conversations"),
        cost_usd: json_f64(obj, "costUsd"),
        input_tokens: json_i64(obj, "inputTokens").max(0),
        output_tokens: json_i64(obj, "outputTokens").max(0),
        median_answer_ms: to_ms(0),
        p95_answer_ms: to_ms(1),
    }
}

fn parse_events_field(val: Option<&Value>) -> Vec<Value> {
    match val {
        Some(Value::Array(arr)) => arr.clone(),
        Some(Value::String(s)) if !s.trim().is_empty() => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// Converts a raw ClickHouse `SpanItemV3` JSON row into an [`LlmConversationCall`].
pub fn row_to_call(row: &Value) -> LlmConversationCall {
    let empty = Map::new();
    let obj = row.as_object().unwrap_or(&empty);
    let events = parse_events_field(obj.get("events"));
    let content = read_call_content(obj.get("attributes"), &events);
    let status_is_error = json_i64(obj, "statusCode") == 2;
    let mut issues = LlmAnswerIssue::from_values(obj.get("llmIssues"));
    if status_is_error && !issues.contains(&LlmAnswerIssue::Failed) {
        issues.insert(0, LlmAnswerIssue::Failed);
    }

    let response_model = json_str(obj, "llmResponseModel");
    let request_model = json_str(obj, "llmRequestModel");
    let model = if !response_model.is_empty() {
        response_model
    } else {
        request_model
    };
    let operation = json_str(obj, "llmOperation");
    let tool_name = json_str(obj, "llmToolName");
    let agent_name = json_str(obj, "llmAgentName");
    let kind = LlmCallKind::from_stored(&json_str(obj, "llmCallKind"))
        .unwrap_or_else(|| LlmCallKind::infer(&operation, &model, &tool_name, &agent_name));

    let user_label = read_llm_call_person(
        obj.get("llmUserEmail").and_then(Value::as_str),
        obj.get("llmUserId").and_then(Value::as_str),
    );

    LlmConversationCall {
        span_id: json_str(obj, "spanId"),
        trace_id: json_str(obj, "traceId"),
        parent_span_id: json_str(obj, "parentSpanId"),
        name: json_str(obj, "name"),
        start_ms: json_i64(obj, "startMs"),
        end_ms: json_i64(obj, "endMs"),
        status_is_error,
        status_message: json_str(obj, "statusMessage"),
        kind,
        model,
        provider: json_str(obj, "llmSystem"),
        agent_name,
        tool_name,
        input_tokens: json_i64(obj, "llmInputTokens"),
        output_tokens: json_i64(obj, "llmOutputTokens"),
        cost_usd: json_f64(obj, "llmCost"),
        issues,
        user_label,
        service_id: json_str(obj, "primaryEntityId"),
        content,
    }
}

fn row_to_log_record(row: &Value) -> LlmLogEventRecord {
    let empty = Map::new();
    let obj = row.as_object().unwrap_or(&empty);
    LlmLogEventRecord {
        trace_id: json_str(obj, "traceId"),
        span_id: json_str(obj, "spanId"),
        time_unix_nano: obj
            .get("timeUnixNano")
            .map(scalar_to_string)
            .unwrap_or_default(),
        observed_time_unix_nano: obj
            .get("observedTimeUnixNano")
            .map(scalar_to_string)
            .unwrap_or_default(),
        row_offset: obj
            .get("rowOffset")
            .map(scalar_to_string)
            .unwrap_or_default(),
        attributes: obj
            .get("attributes")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        body: json_str(obj, "body"),
    }
}

// ============================================================================
// Request Parameter Parsing & Scope Helpers
// ============================================================================

fn read_filter_text(body: &Map<String, Value>, key: &str) -> Option<String> {
    let raw = body.get(key).and_then(Value::as_str)?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed
        .chars()
        .take(LLM_CONVERSATION_MAX_FILTER_LENGTH)
        .collect();
    Some(truncated)
}

fn read_issue_filter(body: &Map<String, Value>) -> Option<LlmIssueFilter> {
    let raw = body.get("issue").and_then(Value::as_str)?;
    if raw == "any" {
        return Some(LlmIssueFilter::Any);
    }
    LlmAnswerIssue::from_str_opt(raw).map(LlmIssueFilter::One)
}

fn clamp_usize(val: Option<&Value>, fallback: usize, min: usize, max: usize) -> usize {
    let parsed = val.and_then(|v| {
        v.as_i64()
            .or_else(|| {
                v.as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| f.trunc() as i64)
            })
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
    });
    match parsed {
        Some(n) => {
            if n < min as i64 {
                min
            } else if n > max as i64 {
                max
            } else {
                n as usize
            }
        }
        None => fallback,
    }
}

fn read_body_date(val: Option<&Value>, fallback: DateTime<Utc>) -> DateTime<Utc> {
    val.and_then(|v| parse_datetime_value(v).ok())
        .unwrap_or(fallback)
}

fn read_service_ids(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let arr = body.get(key).and_then(Value::as_array)?;
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for entry in arr {
        let raw = entry.as_str().or_else(|| {
            entry
                .as_object()
                .and_then(|o| o.get("value"))
                .and_then(Value::as_str)
        });
        if let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) {
            if seen.insert(s.to_string()) {
                out.push(s.to_string());
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

fn read_valid_uuid_service_ids(body: &Map<String, Value>, key: &str) -> Option<Vec<String>> {
    let ids = read_service_ids(body, key)?;
    let valid: Vec<String> = ids
        .into_iter()
        .filter(|s| Uuid::parse_str(s).is_ok())
        .collect();
    (!valid.is_empty()).then_some(valid)
}

async fn get_conversation_log_scope(
    headers: &RequestCaller,
    raw_body: &Value,
) -> Result<Option<TelemetryReadScope>, AnalyticsApiError> {
    match authorize_guarded_read(headers, Some(raw_body), "LogItemV3", "Invalid Project ID").await {
        Ok((_project_id, scope)) => {
            if scope
                .normalized_readable_ids()
                .is_some_and(|ids| ids.is_empty())
            {
                Ok(None)
            } else {
                Ok(Some(scope))
            }
        }
        Err(AnalyticsApiError::NotAuthorized(_)) => Ok(None),
        Err(other) => Err(other),
    }
}

fn log_event_query_settings() -> QuerySettings {
    let mut s = QuerySettings::interactive();
    s.max_execution_time_secs = Some(LLM_LOG_EVENT_TIMEOUT_SECS);
    s
}

// ============================================================================
// Route Handlers
// ============================================================================

/// `POST /telemetry/llm/conversations`: lists AI conversations grouped by
/// `c:<llmConversationId>` or `t:<traceId>`, with optional summary & per-issue
/// counts, plus best-effort GenAI log-event title backfill.
pub(crate) async fn llm_conversations(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);
    let now = Utc::now();
    let end = read_body_date(body.get("endTime"), now);
    let start = read_body_date(body.get("startTime"), end - Duration::days(7));
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must be before endTime".into(),
        ));
    }

    let requested_services = read_service_ids(body, "serviceIds");
    let service_filter = span_scope.to_service_filter(requested_services.as_deref(), None);
    let log_scope = get_conversation_log_scope(&headers, &raw_body).await?;

    let filters = ListFilters {
        model: read_filter_text(body, "model"),
        person: read_filter_text(body, "person"),
        search: read_filter_text(body, "search"),
        issue: read_issue_filter(body),
        sort: LlmConversationSort::from_value(body.get("sort")),
        limit: clamp_usize(
            body.get("limit"),
            LLM_CONVERSATION_PAGE_SIZE,
            1,
            LLM_CONVERSATION_MAX_PAGE_SIZE,
        ),
        skip: clamp_usize(body.get("skip"), 0, 0, LLM_CONVERSATION_MAX_SKIP),
    };
    let include_summary = body.get("includeSummary").and_then(Value::as_bool) == Some(true);

    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: true,
        service_filter: &service_filter,
    };

    let list_stmt = build_list_statement(&scope, &filters);
    let summary_stmt = include_summary.then(|| build_summary_statement(&scope, &filters));
    let settings = QuerySettings::interactive();

    let (page_rows, summary_rows) = match summary_stmt {
        Some(ref s_stmt) => {
            let (l_res, s_res) = tokio::join!(
                state
                    .client
                    .query_statement_json_values(&list_stmt, &settings),
                state.client.query_statement_json_values(s_stmt, &settings),
            );
            (l_res?, Some(s_res?))
        }
        None => (
            state
                .client
                .query_statement_json_values(&list_stmt, &settings)
                .await?,
            None,
        ),
    };

    let has_more = page_rows.len() > filters.limit;
    let mut conversations: Vec<LlmConversationListItem> = page_rows
        .iter()
        .take(filters.limit)
        .filter_map(row_to_list_item)
        .collect();

    // Best-effort title backfill from GenAI log events for untitled rows.
    if let Some(ref l_scope) = log_scope {
        let untitled_indices: Vec<usize> = conversations
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.title.is_empty()
                    && !c.trace_id.is_empty()
                    && c.service_ids.iter().any(|sid| l_scope.is_readable(sid))
            })
            .map(|(i, _)| i)
            .collect();

        if !untitled_indices.is_empty() {
            let title_calls: Vec<LlmLogEventCall> = untitled_indices
                .iter()
                .filter_map(|&idx| {
                    let c = &conversations[idx];
                    let started_ms = DateTime::parse_from_rfc3339(&c.started_at)
                        .ok()?
                        .timestamp_millis();
                    Some(LlmLogEventCall {
                        span_id: String::new(),
                        trace_id: c.trace_id.clone(),
                        start_ms: started_ms,
                        end_ms: started_ms.saturating_add(LLM_LOG_EVENT_TITLE_CALLS_MS),
                        is_model_call: true,
                    })
                })
                .collect();
            let windows = get_log_event_windows(&title_calls, LLM_LOG_EVENT_MAX_WINDOWS);
            if !windows.is_empty() {
                let log_filter = l_scope.to_service_filter(None, None);
                let title_stmt = build_log_titles_statement(
                    state.client.database(),
                    &project_id,
                    &windows,
                    &log_filter,
                );
                match state
                    .client
                    .query_statement_json_values(&title_stmt, &log_event_query_settings())
                    .await
                {
                    Ok(log_rows) => {
                        let mut by_trace: HashMap<String, Vec<LlmLogEventRecord>> = HashMap::new();
                        for r in &log_rows {
                            let rec = row_to_log_record(r);
                            let tid = rec.trace_id.to_ascii_lowercase();
                            by_trace.entry(tid).or_default().push(rec);
                        }
                        for idx in untitled_indices {
                            let tid = conversations[idx].trace_id.to_ascii_lowercase();
                            if let Some(recs) = by_trace.get(&tid) {
                                let title = title_from_log_records(recs);
                                if !title.is_empty() {
                                    conversations[idx].title = title;
                                }
                            }
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            "Could not read conversation titles from GenAI log events: {err}"
                        );
                    }
                }
            }
        }
    }

    let summary = summary_rows
        .as_ref()
        .map(|rows| row_to_summary(rows.first()));
    let resp = LlmConversationListResponse {
        summary,
        conversations,
        has_more,
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}

/// `POST /telemetry/llm/conversation`: fetches all spans of one conversation
/// (`key: "c:<conversationId>"` or `"t:<32-hex-traceId>"`), backfills missing
/// prompt/answer content from GenAI log events when needed & permitted, and
/// returns the deduplicated transcript.
pub(crate) async fn llm_conversation(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);
    let key = LlmConversationKey::decode(body.get("key").and_then(Value::as_str))
        .ok_or_else(|| AnalyticsApiError::BadData("This is not a conversation.".into()))?;

    let now = Utc::now();
    let hint_start = body
        .get("startTime")
        .filter(|v| v.is_string())
        .map(|v| read_body_date(Some(v), now));
    let hint_end = body
        .get("endTime")
        .filter(|v| v.is_string())
        .map(|v| read_body_date(Some(v), now));

    let pad = Duration::milliseconds(LLM_CONVERSATION_HINT_PADDING_MS);
    let start = match hint_start {
        Some(s) => s - pad,
        None => now - Duration::milliseconds(LLM_CONVERSATION_DEFAULT_LOOKBACK_MS),
    };
    let end = match hint_end {
        Some(e) => (e + pad).min(now + pad),
        None => now,
    };
    if start > end {
        return Err(AnalyticsApiError::BadData(
            "startTime must be before endTime".into(),
        ));
    }

    let service_filter = span_scope.to_service_filter(None, None);
    let log_scope = get_conversation_log_scope(&headers, &raw_body).await?;

    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: true,
        service_filter: &service_filter,
    };
    let calls_stmt = build_calls_statement(&scope, &key);
    let rows = state
        .client
        .query_statement_json_values(&calls_stmt, &QuerySettings::interactive())
        .await?;

    let truncated = rows.len() > LLM_CONVERSATION_MAX_CALLS;
    let mut calls: Vec<LlmConversationCall> = rows
        .iter()
        .take(LLM_CONVERSATION_MAX_CALLS)
        .map(row_to_call)
        .collect();

    // Backfill prompt/answer content from GenAI log events when any Answer call lacks content.
    let lacking_indices: Vec<usize> = calls
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.kind == LlmCallKind::Answer && !c.span_id.is_empty() && call_lacks_content(&c.content)
        })
        .map(|(i, _)| i)
        .collect();

    let log_events = if lacking_indices.is_empty() {
        LlmLogEventsRead::NotNeeded
    } else if let Some(ref l_scope) = log_scope {
        let readable_indices: Vec<usize> = lacking_indices
            .iter()
            .copied()
            .filter(|&idx| {
                let sid = &calls[idx].service_id;
                sid.is_empty() || l_scope.is_readable(sid)
            })
            .collect();
        let target_state = if readable_indices.len() < lacking_indices.len() {
            LlmLogEventsRead::NotAllowed
        } else {
            LlmLogEventsRead::Read
        };
        if readable_indices.is_empty() {
            target_state
        } else {
            let readable_log_calls: Vec<LlmLogEventCall> = readable_indices
                .iter()
                .map(|&idx| {
                    let c = &calls[idx];
                    LlmLogEventCall {
                        span_id: c.span_id.clone(),
                        trace_id: c.trace_id.clone(),
                        start_ms: c.start_ms,
                        end_ms: c.end_ms,
                        is_model_call: c.kind == LlmCallKind::Answer,
                    }
                })
                .collect();
            let windows = get_log_event_windows(&readable_log_calls, LLM_LOG_EVENT_MAX_WINDOWS);
            if windows.is_empty() {
                target_state
            } else {
                let span_ids: Vec<String> = readable_log_calls
                    .iter()
                    .map(|c| c.span_id.clone())
                    .filter(|s| !s.is_empty())
                    .collect();
                let log_filter = l_scope.to_service_filter(None, None);
                let stmt = build_log_events_statement(
                    state.client.database(),
                    &project_id,
                    &windows,
                    &log_filter,
                    &span_ids,
                );
                match state
                    .client
                    .query_statement_json_values(&stmt, &log_event_query_settings())
                    .await
                {
                    Ok(log_rows) => {
                        let records: Vec<LlmLogEventRecord> = log_rows
                            .iter()
                            .take(LLM_LOG_EVENT_MAX_RECORDS)
                            .map(row_to_log_record)
                            .collect();
                        let all_log_calls: Vec<LlmLogEventCall> = calls
                            .iter()
                            .map(|c| LlmLogEventCall {
                                span_id: c.span_id.clone(),
                                trace_id: c.trace_id.clone(),
                                start_ms: c.start_ms,
                                end_ms: c.end_ms,
                                is_model_call: c.kind == LlmCallKind::Answer,
                            })
                            .collect();
                        let assigned = assign_log_records_to_calls(&all_log_calls, &records);
                        for idx in readable_indices {
                            if let Some(recs) = assigned.get(&calls[idx].span_id) {
                                if !recs.is_empty() {
                                    let log_content = read_log_events_content(recs);
                                    let existing = std::mem::take(&mut calls[idx].content);
                                    calls[idx].content = merge_call_content(existing, log_content);
                                }
                            }
                        }
                        target_state
                    }
                    Err(err) => {
                        tracing::warn!("Could not read GenAI log events of a conversation: {err}");
                        LlmLogEventsRead::Failed
                    }
                }
            }
        }
    } else {
        LlmLogEventsRead::NotAllowed
    };

    let transcript = build_transcript(&calls);
    let conversation_id = match key.kind {
        LlmConversationKeyKind::Conversation => key.value.clone(),
        LlmConversationKeyKind::Request => String::new(),
    };
    let resp = LlmConversationDetailResponse {
        key: key.encode(),
        kind: key.kind,
        conversation_id,
        transcript,
        truncated,
        log_events,
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}

/// `POST /telemetry/llm/answer-stats`: returns answer counts and bad-answer
/// percentage for an AI / LLM monitor preview (`MonitorStepLlmMonitor`).
pub(crate) async fn llm_answer_stats(
    State(state): State<Arc<AnalyticsApiState>>,
    headers: RequestCaller,
    Json(raw_body): Json<Value>,
) -> Result<Response, AnalyticsApiError> {
    let (project_id, span_scope) = authorize_guarded_read(
        &headers,
        Some(&raw_body),
        "SpanItemV3",
        "Invalid Project ID",
    )
    .await?;

    let empty = Map::new();
    let body = raw_body.as_object().unwrap_or(&empty);

    let requested_services = read_valid_uuid_service_ids(body, "telemetryServiceIds");
    let raw_issues = if body.get("issues").is_some_and(Value::is_array) {
        LlmAnswerIssue::from_values(body.get("issues"))
    } else {
        ALL_ISSUES.to_vec()
    };
    let slow_secs = body
        .get("slowAnswerSeconds")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| n.min(LLM_MONITOR_MAX_SLOW_ANSWER_SECONDS));
    let slow_answer_ms = slow_secs.map(|s| (s * 1000.0).round() as i64);

    let issues = if raw_issues.is_empty() && slow_answer_ms.is_none() {
        ALL_ISSUES.to_vec()
    } else {
        raw_issues
    };

    let model: Option<String> = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(LLM_MONITOR_MAX_MODEL_LENGTH).collect());

    let window_secs = body
        .get("lastXSecondsOfCalls")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|n| n.is_finite() && *n > 0.0)
        .map(|n| (n.round() as i64).clamp(1, LLM_MONITOR_MAX_WINDOW_SECONDS))
        .unwrap_or(LLM_MONITOR_DEFAULT_WINDOW_SECONDS);

    let end = Utc::now();
    let start = end - Duration::seconds(window_secs);

    let service_filter = span_scope.to_service_filter(requested_services.as_deref(), None);
    let scope = SpanScope {
        db: state.client.database(),
        project_id: &project_id,
        start,
        end,
        includes_end: false,
        service_filter: &service_filter,
    };

    let stmt = build_answer_count_statement(&scope, &issues, slow_answer_ms, model.as_deref());
    let rows = state
        .client
        .query_statement_json_values(&stmt, &QuerySettings::interactive())
        .await?;
    let row = rows.first().and_then(Value::as_object).unwrap_or(&empty);
    let answer_count = json_i64(row, "answerCount").max(0);
    let bad_answer_count = json_i64(row, "badAnswerCount").clamp(0, answer_count);
    let bad_answer_percent = if answer_count > 0 {
        let pct = (bad_answer_count as f64 / answer_count as f64) * 100.0;
        (pct * 100.0).round() / 100.0
    } else {
        0.0
    };

    let resp = LlmAnswerStatsResponse {
        answer_count,
        bad_answer_count,
        bad_answer_percent,
        start_time: start.to_rfc3339_opts(SecondsFormat::Millis, true),
        end_time: end.to_rfc3339_opts(SecondsFormat::Millis, true),
    };
    Ok((StatusCode::OK, Json(resp)).into_response())
}
