//! Multi-provider LLM client, SSE stream reassembler, reasoning extractor,
//! per-endpoint adaptation to what a provider refused, and DNS-pinned SSRF egress guard.

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use ou_http_kit::{
    send_pinned_request, AllowlistEntry, BoundedResponse, HttpClientError, RetryConfig, SsrfError,
    SsrfPolicy,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use url::Url;

use crate::provider_exchanges::{self, ExchangeAnswer, ExchangeCapture};
use crate::rejected_parameter;

/// Hard response body cap for any LLM provider answer (`16 MiB`).
pub const LLM_PROVIDER_MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// Hard response body cap for an OpenAI-compatible `GET /models` response (`8 MiB`).
pub const LLM_PROVIDER_MAX_MODELS_LIST_BYTES: usize = 8 * 1024 * 1024;
/// Stable phrase leading a context-window overflow error (`LLMService.CONTEXT_WINDOW_OVERFLOW_ERROR`).
pub const CONTEXT_WINDOW_OVERFLOW_ERROR: &str =
    "the request is larger than the model's context window";
/// Recommended Ollama `num_ctx` value named in context-window overflow guidance
/// (`LLMService.RECOMMENDED_OLLAMA_NUM_CTX`).
pub const RECOMMENDED_OLLAMA_NUM_CTX: i64 = 65_536;
/// Official Anthropic API hostname checked before attaching non-Messages key hints.
const ANTHROPIC_OFFICIAL_HOST: &str = "api.anthropic.com";
/// Maximum accepted length of a model identifier returned by `GET /models`.
const MAX_SERVED_MODEL_NAME_LENGTH: usize = 200;
/// How long the model an OpenAI-compatible server listed first stands in for a blank Model Name
/// before the server is asked again (`SERVED_MODEL_CACHE_TTL_IN_MS`): a server restarted with
/// another model is followed within minutes, and at once when a request to the old one fails.
const SERVED_MODEL_TTL: Duration = Duration::from_secs(5 * 60);
/// The most servers whose model is remembered (`MAX_SERVED_MODEL_CACHE_ENTRIES`).
const MAX_SERVED_MODELS: usize = 500;
/// Default provider response timeout in seconds (`120s`).
pub const LLM_PROVIDER_DEFAULT_TIMEOUT_SECS: u64 = 120;
/// Default Ollama response timeout in seconds (`300s`).
pub const OLLAMA_DEFAULT_TIMEOUT_SECS: u64 = 300;
/// Minimum allowed per-provider timeout (`10s`).
pub const MIN_PROVIDER_TIMEOUT_SECS: u64 = 10;
/// Maximum allowed per-provider timeout (`3600s`).
pub const MAX_PROVIDER_TIMEOUT_SECS: u64 = 3_600;
/// Interactive UI generation timeout (`240s`, below Nginx's 300s proxy timeout) with 0 retries.
pub const INTERACTIVE_AI_GENERATION_TIMEOUT_MS: u64 = 240_000;
/// Maximum streamed tool calls reassembled from a single SSE response.
pub const MAX_STREAMED_TOOL_CALLS: usize = 128;
/// Maximum Anthropic `cache_control` breakpoints allowed per request.
pub const MAX_ANTHROPIC_CACHE_BREAKPOINTS: usize = 4;
const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
/// `LlmProviderEndpoint.AZURE_OPENAI_DEFAULT_API_VERSION`.
const DEFAULT_AZURE_API_VERSION: &str = "2024-10-21";

/// Supported LLM provider backends (exact wire parity with `LlmType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LlmType {
    /// OpenAI Chat Completions API.
    OpenAI,
    /// Azure OpenAI Service deployments.
    AzureOpenAI,
    /// Anthropic Messages API.
    Anthropic,
    /// Groq OpenAI-compatible API.
    Groq,
    /// Mistral Chat Completions API.
    Mistral,
    /// Ollama `/api/chat` wire format.
    Ollama,
    /// Generic OpenAI-compatible server (vLLM, LocalAI, LM Studio, Model Studio, etc.).
    OpenAICompatible,
}

impl LlmType {
    /// Default base URL for cloud providers when `base_url` is unset.
    pub fn default_base_url(self) -> Option<&'static str> {
        self.base_url_default().ok()
    }

    /// Where a provider of this type is sent without a Base URL of its own:
    /// Node's default, or the words Node refuses the provider in (Azure
    /// OpenAI, Ollama and OpenAI-compatible servers need one).
    const fn base_url_default(self) -> Result<&'static str, &'static str> {
        match self {
            Self::OpenAI => Ok("https://api.openai.com/v1"),
            Self::Anthropic => Ok("https://api.anthropic.com/v1"),
            Self::Groq => Ok("https://api.groq.com/openai/v1"),
            Self::Mistral => Ok("https://api.mistral.ai/v1"),
            Self::AzureOpenAI => Err("Azure OpenAI Base URL is required: your Microsoft Foundry or Azure OpenAI resource's endpoint (e.g. https://<resource>.openai.azure.com/openai/v1)."),
            Self::Ollama => Err("Ollama base URL is required"),
            Self::OpenAICompatible => Err("Base URL is required for OpenAI-compatible providers (e.g. http://your-vllm-server:8000/v1)"),
        }
    }

    /// Default model name used when a provider row omits one: Node's
    /// `defaultModels`, `AZURE_OPENAI_DEFAULT_DEPLOYMENT`,
    /// `ANTHROPIC_DEFAULT_MODEL` and Ollama's `llama3.1`. (Node asks an
    /// OpenAI-compatible server which model it serves; that is not ported.)
    pub const fn default_model(self) -> &'static str {
        match self {
            Self::OpenAI => "gpt-5.1",
            Self::AzureOpenAI => "gpt-4o",
            Self::Anthropic => "claude-sonnet-5-5",
            Self::Groq => "llama-3.3-70b-versatile",
            Self::Mistral => "mistral-large-latest",
            Self::Ollama => "llama3.1",
            Self::OpenAICompatible => "default",
        }
    }

    /// Default per-request timeout in seconds for this provider kind.
    pub const fn default_timeout_secs(self) -> u64 {
        match self {
            Self::Ollama => OLLAMA_DEFAULT_TIMEOUT_SECS,
            _ => LLM_PROVIDER_DEFAULT_TIMEOUT_SECS,
        }
    }
}

/// Role of a single turn in an LLM conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    /// System prompt instructions.
    System,
    /// Human / caller turn.
    User,
    /// Model turn (text and/or tool calls).
    Assistant,
    /// Tool execution output responding to a prior `tool_call_id`.
    Tool,
}

/// JSON-Schema tool definition exposed to the LLM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMToolDefinition {
    /// Unique tool name.
    pub name: String,
    /// Concise description of what the tool does.
    pub description: String,
    /// JSON Schema describing the tool's input object.
    pub input_schema: Value,
}

/// Single tool invocation returned by an LLM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMToolCall {
    /// Provider-issued tool call ID.
    pub id: String,
    /// Tool name to invoke.
    pub name: String,
    /// Parsed JSON object arguments (empty object when `arguments_parse_error` is set).
    pub arguments: Map<String, Value>,
    /// Preserved parse error when provider returned malformed argument JSON.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arguments_parse_error: Option<String>,
}

/// Unified chat message across all 7 LLM providers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMMessage {
    /// Message role.
    pub role: MessageRole,
    /// Message text content.
    pub content: String,
    /// Tool calls requested by an assistant turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<LLMToolCall>>,
    /// Identifier of the tool call answered by a `Tool` message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
}

impl LLMMessage {
    /// Constructs a `system` message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::System,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// Constructs a `user` message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::User,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
        }
    }

    /// Constructs an `assistant` message.
    pub fn assistant(content: impl Into<String>, tool_calls: Option<Vec<LLMToolCall>>) -> Self {
        Self {
            role: MessageRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
        }
    }

    /// Constructs a `tool` message answering `tool_call_id`.
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: MessageRole::Tool,
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

/// Token usage reported by a provider call.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMUsage {
    /// Total input tokens including cached read/write tokens.
    pub prompt_tokens: u64,
    /// Generated output tokens.
    pub completion_tokens: u64,
    /// Combined input + output tokens.
    pub total_tokens: u64,
    /// Input tokens served from provider prompt cache, if reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_input_tokens: Option<u64>,
    /// Input tokens written into provider prompt cache, if reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_creation_tokens: Option<u64>,
}

/// Normalized generation stop reason across all providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopReason {
    /// Normal end-of-turn stop.
    Stop,
    /// Model requested one or more tool calls.
    ToolUse,
    /// Output truncated at token cap (`finish_reason=length`, Anthropic `max_tokens`, Ollama `length`).
    Length,
}

/// Structured reasoning extracted out of a model's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMReplyReasoning {
    /// True when the reply closed a reasoning block opened by the model's chat template.
    pub started_inside_reasoning: bool,
    /// Extracted reasoning text (stripped out of `content`).
    pub text: String,
    /// True if generation ended while still inside an unclosed reasoning block.
    pub ended_inside_reasoning: bool,
}

/// Stored LLM provider configuration.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMProviderConfig {
    /// Provider wire type.
    pub llm_type: LlmType,
    /// Optional API key (optional for Ollama and self-hosted OpenAI-compatible gateways).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    /// Optional custom endpoint URL (required for AzureOpenAI and OpenAICompatible).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    /// Model / deployment identifier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// Operator-configured unowned global provider (allows RFC1918 ClusterIP, still blocks loopback/metadata).
    #[serde(default)]
    pub is_global_provider: bool,
    /// Optional per-provider timeout override in seconds (clamped `10..=3600`; `0` is none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_timeout_in_seconds: Option<u64>,
    /// Optional Azure API version override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub azure_api_version: Option<String>,
}

impl std::fmt::Debug for LLMProviderConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LLMProviderConfig")
            .field("llm_type", &self.llm_type)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("base_url", &self.base_url)
            .field("model_name", &self.model_name)
            .field("is_global_provider", &self.is_global_provider)
            .field(
                "request_timeout_in_seconds",
                &self.request_timeout_in_seconds,
            )
            .field("azure_api_version", &self.azure_api_version)
            .finish()
    }
}

impl LLMProviderConfig {
    /// The per-attempt HTTP timeout, as Node's `buildRequestPolicy` picks it:
    /// the request's own timeout as it is, else the provider's (none when 0,
    /// else clamped to `10s..=3600s`), else the provider kind's default.
    pub fn effective_timeout(&self, request_override_ms: Option<u64>) -> Duration {
        if let Some(ms) = request_override_ms {
            return Duration::from_millis(ms);
        }
        let seconds = match self.request_timeout_in_seconds {
            Some(seconds) if seconds > 0 => {
                seconds.clamp(MIN_PROVIDER_TIMEOUT_SECS, MAX_PROVIDER_TIMEOUT_SECS)
            }
            _ => self.llm_type.default_timeout_secs(),
        };
        Duration::from_secs(seconds)
    }

    /// Resolves the model name, falling back to the provider's default model.
    pub fn effective_model(&self) -> String {
        self.model_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.llm_type.default_model())
            .to_string()
    }
}

/// Request sent to `LLMClient::complete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMCompletionRequest {
    /// Conversation messages.
    pub messages: Vec<LLMMessage>,
    /// Optional sampling temperature.
    #[serde(default)]
    pub temperature: Option<f64>,
    /// Optional maximum output tokens.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// Optional provider-specific extra parameters.
    #[serde(default)]
    pub additional_params: Option<Map<String, Value>>,
    /// Optional tool definitions exposed to the model.
    #[serde(default)]
    pub tools: Option<Vec<LLMToolDefinition>>,
    /// Optional per-attempt timeout in milliseconds.
    #[serde(default)]
    pub request_timeout_in_ms: Option<u64>,
    /// Number of transport retries after the initial attempt (0 for interactive endpoints).
    #[serde(default)]
    pub request_retries: Option<u32>,
    /// When `true`, caller-owned fields override `additional_params`.
    #[serde(default)]
    pub protect_request_parameters: bool,
    /// When `false`, suppresses provider HTTP error body details to avoid echoing prompt content.
    #[serde(default = "default_include_error_details")]
    pub include_provider_error_details: bool,
    /// Optional OpenAI `prompt_cache_key`.
    #[serde(default)]
    pub prompt_cache_key: Option<String>,
    /// Provider configuration.
    pub llm_provider_config: LLMProviderConfig,
}

fn default_include_error_details() -> bool {
    true
}

impl LLMCompletionRequest {
    /// Configures this request for interactive UI endpoints (`240s` timeout, `0` retries).
    pub fn into_interactive(mut self) -> Self {
        self.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
        self.request_retries = Some(0);
        self
    }
}

/// Unified response returned by `LLMClient::complete`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMCompletionResponse {
    /// Final assistant content with model reasoning stripped out.
    pub content: String,
    /// Tool calls emitted by the model, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<LLMToolCall>>,
    /// Normalized stop reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<StopReason>,
    /// Token accounting, if reported by provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<LLMUsage>,
    /// Effective model identifier that answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    /// Extracted reasoning metadata & text, if the reply carried reasoning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<LLMReplyReasoning>,
}

/// Errors produced by the LLM wire layer.
#[derive(Debug, Error)]
pub enum LlmError {
    /// Provider configuration is incomplete or invalid.
    #[error("invalid LLM provider configuration: {0}")]
    InvalidConfig(String),
    /// SSRF guard refused the provider URL or resolved IP (`EgressGuardException`, address-free).
    #[error("{0}")]
    SsrfBlocked(String),
    /// Provider returned an HTTP redirect (forbidden to prevent SSRF/key leak).
    #[error("LLM provider returned redirect status {0}, which is refused")]
    RedirectRefused(u16),
    /// Provider response exceeded `LLM_PROVIDER_MAX_ANSWER_BYTES`
    /// (`LLMProviderAnswerTooLargeException`).
    #[error("{}", format_answer_too_large_display(provider.as_deref(), *max_bytes))]
    AnswerTooLarge {
        /// Provider name as Node names it (`"OpenAI"`, `"Azure OpenAI"`, ...), when known.
        provider: Option<String>,
        /// Configured byte limit.
        max_bytes: usize,
    },
    /// Provider returned a non-2xx HTTP status (scrubbed of internal addresses and optional details).
    #[error("LLM provider HTTP {status}: {message}")]
    ProviderHttp {
        /// HTTP status code.
        status: u16,
        /// Scrubbed error summary.
        message: String,
        /// What the provider said, in its own words (`providerMessage`): read from its error
        /// body whatever its shape, its internal addresses scrubbed; empty when the body said
        /// nothing readable, or the request left the provider's error details out.
        provider_message: String,
        /// Optional OneUptime diagnostic hint (Azure OpenAI, Anthropic, or empty Model Name
        /// `/models` refusal).
        hint: Option<String>,
    },
    /// Network or DNS error before the provider answered (`LLMService.toAddressFreeProviderError`).
    #[error("{0}")]
    Transport(String),
    /// The provider answered with nothing to use: a refusal, no content,
    /// context-window overflow guidance, or only reasoning. Node refuses these as bad data,
    /// in these words.
    #[error("{0}")]
    Unanswered(String),
}

// ============================================================================
// 1. Model Reasoning Extraction (ModelReasoning.ts parity)
// ============================================================================

#[derive(Debug, Clone, Copy)]
struct ReasoningTags {
    open: &'static str,
    close: &'static str,
    case_sensitive: bool,
}

const REASONING_TAGS: &[ReasoningTags] = &[
    ReasoningTags {
        open: "<think>",
        close: "</think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thinking>",
        close: "</thinking>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<thought>",
        close: "</thought>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reasoning>",
        close: "</reasoning>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<reason>",
        close: "</reason>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<seed:think>",
        close: "</seed:think>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "<|begin_of_thought|>",
        close: "<|end_of_thought|>",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "◁think▷",
        close: "◁/think▷",
        case_sensitive: false,
    },
    ReasoningTags {
        open: "[THINK]",
        close: "[/THINK]",
        case_sensitive: true,
    },
];

/// The one wrapper whose closing tag ends a block the model's chat template
/// opened (Node's `closesTemplateBlock`): only `</think>` is left behind by a
/// template or a reasoning parser.
const TEMPLATE_BLOCK_TAGS: ReasoningTags = REASONING_TAGS[0];

/// The text a wrapper's tags are looked for in: as written for the tags that
/// match only as written, in ASCII lower case for the rest.
fn search_text_for<'a>(tags: ReasoningTags, as_written: &'a str, folded: &'a str) -> &'a str {
    if tags.case_sensitive {
        as_written
    } else {
        folded
    }
}

/// Parsed outcome of stripping reasoning wrappers from a model's text output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelReasoningReading {
    /// Final answer with reasoning blocks removed.
    pub answer: String,
    /// Extracted reasoning text without tags (empty when `had_reasoning == false`).
    pub reasoning: String,
    /// True if any reasoning wrapper was stripped.
    pub had_reasoning: bool,
    /// True if the reply closed a template-opened `</think>` block it never opened.
    pub closed_block_it_never_opened: bool,
    /// True if the reply ended inside an unclosed reasoning block.
    pub ended_inside_reasoning: bool,
}

/// Extracts and strips model reasoning wrappers (`<think>...</think>`, etc.) while
/// ignoring tags that appear inside Markdown code fences, indented code lines,
/// inline backtick spans, or after a backslash escape.
#[derive(Debug, Default)]
pub struct ModelReasoning;

impl ModelReasoning {
    /// Reads `text` and separates the final answer from leading/template reasoning blocks.
    pub fn read(text: &str) -> ModelReasoningReading {
        if text.is_empty() {
            return Self::no_reasoning(text);
        }

        let folded = text.to_ascii_lowercase();
        let mut reasoning_parts: Vec<String> = Vec::new();
        let mut closed_block_it_never_opened = false;
        let mut answer_start = skip_whitespace(text, 0);

        if opening_at(text, &folded, answer_start).is_some() {
            let line_start = line_start_of(text, answer_start);
            if is_indented_code_prefix(&text[line_start..answer_start]) {
                return Self::no_reasoning(text);
            }
        } else {
            let ranges = find_code_ranges(text);
            let Some(close_at) = find_unopened_close(text, &folded, &ranges) else {
                return Self::no_reasoning(text);
            };
            reasoning_parts.push(text[..close_at].to_string());
            closed_block_it_never_opened = true;
            answer_start = skip_whitespace(text, close_at + TEMPLATE_BLOCK_TAGS.close.len());
        }

        // Either the reply opens with a block, which the loop reads, or it
        // closed one its template opened: there is a part from here on.
        while let Some(tags) = opening_at(text, &folded, answer_start) {
            let block_start = answer_start + tags.open.len();
            let search = search_text_for(tags, text, &folded);
            match search[block_start..].find(tags.close) {
                None => {
                    reasoning_parts.push(text[block_start..].to_string());
                    return ModelReasoningReading {
                        answer: String::new(),
                        reasoning: join_reasoning(&reasoning_parts),
                        had_reasoning: true,
                        closed_block_it_never_opened,
                        ended_inside_reasoning: true,
                    };
                }
                Some(rel_close) => {
                    let close_at = block_start + rel_close;
                    reasoning_parts.push(text[block_start..close_at].to_string());
                    answer_start = skip_whitespace(text, close_at + tags.close.len());
                }
            }
        }

        ModelReasoningReading {
            answer: text[answer_start..].to_string(),
            reasoning: join_reasoning(&reasoning_parts),
            had_reasoning: true,
            closed_block_it_never_opened,
            ended_inside_reasoning: false,
        }
    }

    /// Convenience helper returning only the answer text without reasoning blocks.
    pub fn remove_from(text: &str) -> String {
        Self::read(text).answer
    }

    fn no_reasoning(text: &str) -> ModelReasoningReading {
        ModelReasoningReading {
            answer: text.to_string(),
            reasoning: String::new(),
            had_reasoning: false,
            closed_block_it_never_opened: false,
            ended_inside_reasoning: false,
        }
    }
}

fn join_reasoning(parts: &[String]) -> String {
    parts
        .iter()
        .map(|p| p.trim_matches(is_js_white_space))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// One character of JavaScript's `\s`, which is also what its `trim` strips:
/// `char::is_whitespace` takes U+0085 as well and leaves out U+FEFF.
pub(crate) fn is_js_white_space(ch: char) -> bool {
    ch == '\u{feff}' || (ch != '\u{85}' && ch.is_whitespace())
}

/// The position after the JavaScript white space (`\s`) from `pos` on.
pub(crate) fn skip_whitespace(text: &str, mut pos: usize) -> usize {
    for (rel, ch) in text[pos..].char_indices() {
        if !is_js_white_space(ch) {
            return pos + rel;
        }
    }
    pos = text.len();
    pos
}

fn line_start_of(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |idx| idx + 1)
}

/// Node's `/^(?: {4}|[ ]{0,3}\t)/`: four spaces, or a tab after at most three.
fn is_indented_code_prefix(prefix: &str) -> bool {
    let spaces = prefix.bytes().take_while(|&b| b == b' ').count();
    spaces >= 4 || prefix.as_bytes().get(spaces) == Some(&b'\t')
}

fn opening_at(as_written: &str, folded: &str, pos: usize) -> Option<ReasoningTags> {
    for &tags in REASONING_TAGS {
        if search_text_for(tags, as_written, folded)
            .get(pos..)?
            .starts_with(tags.open)
        {
            return Some(tags);
        }
    }
    None
}

fn is_escaped(text: &str, offset: usize) -> bool {
    offset > 0 && text.as_bytes().get(offset - 1) == Some(&b'\\')
}

fn is_in_code(ranges: &[(usize, usize)], offset: usize) -> bool {
    let mut low = 0usize;
    let mut high = ranges.len();
    while low < high {
        let mid = low + (high - low) / 2;
        let (start, end) = ranges[mid];
        if offset < start {
            high = mid;
        } else if offset >= end {
            low = mid + 1;
        } else {
            return true;
        }
    }
    false
}

fn parse_fence_run(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == first).count();
    if len >= 3 {
        Some((first, len, &trimmed[len..]))
    } else {
        None
    }
}

/// Whether a fence run opens a block: a backtick fence's info string has no
/// backtick in it (CommonMark). A line that does not open one is still read
/// as indented code or for code spans.
fn opens_fence(&(c, _, rest): &(u8, usize, &str)) -> bool {
    c != b'`' || !rest.contains('`')
}

fn find_code_ranges(text: &str) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut line_start = 0usize;
    while line_start <= text.len() {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |r| line_start + r);
        let line = &text[line_start..line_end];
        let fence = parse_fence_run(line);
        if let Some((fchar, flen, fstart)) = open_fence {
            if let Some((c, len, rest)) = fence {
                if c == fchar && len >= flen && rest.chars().all(is_js_white_space) {
                    ranges.push((fstart, line_end));
                    open_fence = None;
                }
            }
        } else if let Some((c, len, _)) = fence.filter(opens_fence) {
            open_fence = Some((c, len, line_start));
        } else if is_indented_code_prefix(line) {
            ranges.push((line_start, line_end));
        } else {
            add_line_code_spans(line, line_start, &mut ranges);
        }
        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    if let Some((_, _, fstart)) = open_fence {
        ranges.push((fstart, text.len()));
    }
    ranges
}

fn add_line_code_spans(line: &str, line_start: usize, ranges: &mut Vec<(usize, usize)>) {
    if !line.contains('`') {
        return;
    }
    let bytes = line.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            runs.push((start, i - start));
        } else {
            i += 1;
        }
    }
    let mut idx = 0usize;
    while idx < runs.len() {
        let (start_a, len_a) = runs[idx];
        if let Some(rel_b) = runs[idx + 1..]
            .iter()
            .position(|&(_, len_b)| len_b == len_a)
        {
            let closer_idx = idx + 1 + rel_b;
            let (start_b, len_b) = runs[closer_idx];
            ranges.push((line_start + start_a, line_start + start_b + len_b));
            idx = closer_idx + 1;
        } else {
            idx += 1;
        }
    }
}

/// Where a `</think>` the reply never opened is, outside code: the first one
/// outside code, if no `<think>` outside code comes before it.
fn find_unopened_close(
    as_written: &str,
    folded: &str,
    code_ranges: &[(usize, usize)],
) -> Option<usize> {
    let tags = TEMPLATE_BLOCK_TAGS;
    let search = search_text_for(tags, as_written, folded);
    let mut from = 0usize;
    while let Some(rel_close) = search[from..].find(tags.close) {
        let close_at = from + rel_close;
        if !is_escaped(as_written, close_at) && !is_in_code(code_ranges, close_at) {
            let mut open_from = 0usize;
            while let Some(rel_open) = search[open_from..close_at].find(tags.open) {
                let open_at = open_from + rel_open;
                if !is_escaped(as_written, open_at) && !is_in_code(code_ranges, open_at) {
                    return None;
                }
                open_from = open_at + tags.open.len();
            }
            return Some(close_at);
        }
        from = close_at + tags.close.len();
    }
    None
}

// ============================================================================
// 2. SSE Streamed Answer Reassembly (LLMStreamedAnswer.ts parity)
// ============================================================================

/// Assembled representation of an OpenAI-compatible `chat.completion.chunk` SSE stream.
#[derive(Debug, Clone, PartialEq)]
pub struct LLMStreamedAnswerReading {
    /// Synthetic non-streamed OpenAI response JSON object `{ choices, usage?, model? }`.
    pub body: Map<String, Value>,
    /// Optional stream-level error message reported by an `error` event.
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct StreamedToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Debug, Default)]
struct StreamedMessage {
    content: Vec<String>,
    reasoning: Vec<String>,
    tool_calls: Vec<Option<StreamedToolCall>>,
    has_content: bool,
    finish_reason: Option<String>,
    usage: Option<Value>,
    model: Option<String>,
    error_message: Option<String>,
    read_chunk: bool,
}

/// Reassembles streamed `text/event-stream` `chat.completion.chunk` payloads into a unified body.
#[derive(Debug, Default)]
pub struct LLMStreamedAnswer;

impl LLMStreamedAnswer {
    /// Parses a complete SSE response body, returning `None` if no valid chunk was found.
    pub fn read(text: &str) -> Option<LLMStreamedAnswerReading> {
        let mut msg = StreamedMessage::default();
        for data in Self::read_events(text) {
            if data.trim_matches(is_js_white_space) == "[DONE]" {
                break;
            }
            let Ok(Value::Object(chunk)) = serde_json::from_str::<Value>(&data) else {
                continue;
            };
            Self::add_chunk(&mut msg, &chunk);
        }

        if !msg.read_chunk {
            return None;
        }

        let mut assembled = Map::new();
        assembled.insert("role".to_string(), Value::String("assistant".to_string()));
        assembled.insert(
            "content".to_string(),
            if msg.has_content {
                Value::String(msg.content.concat())
            } else {
                Value::Null
            },
        );
        if !msg.reasoning.is_empty() {
            assembled.insert(
                "reasoning_content".to_string(),
                Value::String(msg.reasoning.concat()),
            );
        }
        let tool_calls: Vec<Value> = msg
            .tool_calls
            .into_iter()
            .flatten()
            .map(|c| {
                json!({
                    "id": c.id,
                    "type": "function",
                    "function": {
                        "name": c.name,
                        "arguments": c.arguments,
                    }
                })
            })
            .collect();
        if !tool_calls.is_empty() {
            assembled.insert("tool_calls".to_string(), Value::Array(tool_calls));
        }

        let mut choice = Map::new();
        choice.insert("index".to_string(), json!(0));
        choice.insert("message".to_string(), Value::Object(assembled));
        choice.insert(
            "finish_reason".to_string(),
            msg.finish_reason.map_or(Value::Null, Value::String),
        );

        let mut body = Map::new();
        body.insert(
            "choices".to_string(),
            Value::Array(vec![Value::Object(choice)]),
        );
        if let Some(usage) = msg.usage {
            body.insert("usage".to_string(), usage);
        }
        if let Some(model) = msg.model {
            body.insert("model".to_string(), Value::String(model));
        }

        Some(LLMStreamedAnswerReading {
            body,
            error_message: msg.error_message,
        })
    }

    fn read_events(text: &str) -> Vec<String> {
        let mut events = Vec::new();
        let mut data_lines: Vec<&str> = Vec::new();
        for raw_line in text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if line.is_empty() {
                if !data_lines.is_empty() {
                    events.push(data_lines.join("\n"));
                    data_lines.clear();
                }
            } else if let Some(rest) = line.strip_prefix("data:") {
                let value = rest.strip_prefix(' ').unwrap_or(rest);
                data_lines.push(value);
            }
        }
        if !data_lines.is_empty() {
            events.push(data_lines.join("\n"));
        }
        events
    }

    fn add_chunk(msg: &mut StreamedMessage, chunk: &Map<String, Value>) {
        if let Some(err_val) = chunk.get("error") {
            let extracted = match err_val {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Object(obj) => obj
                    .get("message")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| Some("the stream ended with an error".to_string())),
                Value::String(_) => Some("the stream ended with an error".to_string()),
                _ => None,
            };
            if let Some(err_msg) = extracted {
                msg.read_chunk = true;
                msg.error_message = Some(err_msg);
                return;
            }
        }

        if let Some(model) = chunk
            .get("model")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            msg.model = Some(model.to_string());
        }

        if let Some(usage @ Value::Object(_)) = chunk.get("usage") {
            msg.read_chunk = true;
            msg.usage = Some(usage.clone());
        }

        let Some(Value::Array(choices)) = chunk.get("choices") else {
            return;
        };
        msg.read_chunk = true;

        for raw_choice in choices {
            let Some(choice) = raw_choice.as_object() else {
                continue;
            };
            // Any number but 0 is another choice's (Node: `typeof index === "number" && index`).
            if choice
                .get("index")
                .and_then(Value::as_f64)
                .is_some_and(|idx| idx != 0.0)
            {
                continue;
            }
            if let Some(delta) = choice
                .get("delta")
                .and_then(Value::as_object)
                .or_else(|| choice.get("message").and_then(Value::as_object))
            {
                Self::add_delta(msg, delta);
            }
            if let Some(fr) = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.finish_reason = Some(fr.to_string());
            }
        }
    }

    fn add_delta(msg: &mut StreamedMessage, delta: &Map<String, Value>) {
        if let Some(content) = delta.get("content") {
            match content {
                Value::String(s) => {
                    msg.has_content = true;
                    msg.content.push(s.clone());
                }
                Value::Array(parts) => {
                    for part in parts {
                        let Some(obj) = part.as_object() else {
                            continue;
                        };
                        let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
                        if ty == "thinking" || ty == "reasoning" {
                            msg.reasoning.push(read_part_text(obj));
                        } else if let Some(text) = obj.get("text").and_then(Value::as_str) {
                            msg.has_content = true;
                            msg.content.push(text.to_string());
                        }
                    }
                }
                _ => {}
            }
        }

        for key in ["reasoning_content", "reasoning"] {
            if let Some(r) = delta
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                msg.reasoning.push(r.to_string());
            }
        }

        if let Some(Value::Array(tool_calls)) = delta.get("tool_calls") {
            for raw_call in tool_calls {
                if let Some(call) = raw_call.as_object() {
                    Self::add_tool_call_piece(msg, call);
                }
            }
        }
    }

    fn add_tool_call_piece(msg: &mut StreamedMessage, piece: &Map<String, Value>) {
        let id = piece.get("id").and_then(Value::as_str).unwrap_or("");
        // Node: any number at or above 0, rounded down (`Math.floor`); a slot
        // past the last is dropped below (`as` saturates).
        let slot = if let Some(idx) = piece
            .get("index")
            .and_then(Value::as_f64)
            .filter(|idx| *idx >= 0.0)
        {
            idx.floor() as usize
        } else if !id.is_empty() {
            msg.tool_calls
                .iter()
                .position(|c| c.as_ref().is_some_and(|existing| existing.id == id))
                .unwrap_or(msg.tool_calls.len())
        } else {
            msg.tool_calls.len()
        };

        if slot >= MAX_STREAMED_TOOL_CALLS {
            return;
        }
        if msg.tool_calls.len() <= slot {
            msg.tool_calls.resize_with(slot + 1, || None);
        }
        let call = msg.tool_calls[slot].get_or_insert_with(StreamedToolCall::default);
        if !id.is_empty() && call.id.is_empty() {
            call.id = id.to_string();
        }
        let Some(func) = piece.get("function").and_then(Value::as_object) else {
            return;
        };
        if let Some(name) = func
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            if call.name.is_empty() {
                call.name = name.to_string();
            }
        }
        match func.get("arguments") {
            Some(Value::String(chunk)) => call.arguments.push_str(chunk),
            Some(obj @ Value::Object(_)) => call.arguments = obj.to_string(),
            _ => {}
        }
    }
}

fn read_part_text(part: &Map<String, Value>) -> String {
    for key in ["thinking", "reasoning", "text"] {
        match part.get(key) {
            Some(Value::String(s)) => return s.clone(),
            Some(Value::Array(items)) => {
                let mut out = String::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        out.push_str(s);
                    } else if let Some(s) = item.get("text").and_then(Value::as_str) {
                        out.push_str(s);
                    }
                }
                return out;
            }
            _ => {}
        }
    }
    String::new()
}

// ============================================================================
// 3. Per-Endpoint Request Adaptation (what an endpoint refused, and what it took)
// ============================================================================

/// Which output-token parameter spelling an OpenAI-style endpoint accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TokenLimitParam {
    /// Legacy `max_tokens`.
    #[default]
    Default,
    /// Modern reasoning-model `max_completion_tokens`.
    MaxCompletionTokens,
    /// Explicitly locked back to `max_tokens`.
    MaxTokens,
}

/// Anthropic prompt-cache breakpoint tier (`Conversation -> ToolsAndSystem -> Off`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnthropicPromptCache {
    /// Mark tools, system prompt, and recent conversation turns (up to 4 breakpoints).
    #[default]
    Conversation,
    /// Mark tools and system prompt only.
    ToolsAndSystem,
    /// Omit all `cache_control` markers.
    Off,
}

/// Learned per-endpoint compatibility profile.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RequestAdaptation {
    /// OpenAI wire token-limit field spelling.
    pub token_limit_param: TokenLimitParam,
    /// Sampling or extension params rejected by this endpoint (`temperature`, `top_p`, `prompt_cache_key`, etc.).
    pub unsupported_params: BTreeSet<String>,
    /// Anthropic wire: reserve extra thinking tokens on top of caller `max_tokens`.
    pub reserves_thinking_room: bool,
    /// Anthropic wire: prompt-cache breakpoint tier.
    pub anthropic_prompt_cache: AnthropicPromptCache,
}

impl RequestAdaptation {
    /// What is first sent to `model` on `llm_type`'s wire, before any endpoint has said
    /// otherwise (`LLMService.getInitialRequestAdaptation`): an OpenAI-wire reasoning model
    /// (o-series, gpt-5, codex-mini; never on Ollama's wire) is sent `max_completion_tokens` and
    /// room to think; a Claude model that chooses its own sampling is sent no `temperature`,
    /// `top_p` or `top_k`, on any wire; a Claude model that thinks by default is given room to.
    /// Each saves a first request that would be refused.
    pub fn for_model(llm_type: LlmType, model: &str) -> Self {
        let is_anthropic_wire = llm_type == LlmType::Anthropic;
        let is_openai_wire_reasoning_model =
            !is_anthropic_wire && llm_type != LlmType::Ollama && is_reasoning_model_name(model);
        let unsupported_params = if rejects_sampling_parameters(model) {
            ANTHROPIC_SAMPLING_PARAMETERS
                .iter()
                .map(|param| (*param).to_string())
                .collect()
        } else {
            BTreeSet::new()
        };
        Self {
            token_limit_param: if is_openai_wire_reasoning_model {
                TokenLimitParam::MaxCompletionTokens
            } else {
                TokenLimitParam::Default
            },
            unsupported_params,
            reserves_thinking_room: if is_anthropic_wire {
                thinks_by_default(model)
            } else {
                is_openai_wire_reasoning_model
            },
            anthropic_prompt_cache: AnthropicPromptCache::Conversation,
        }
    }
}

/// The sampling parameters a current Claude model refuses (`ANTHROPIC_SAMPLING_PARAMETERS`).
const ANTHROPIC_SAMPLING_PARAMETERS: [&str; 3] = ["temperature", "top_p", "top_k"];

/// The parameters a request is sent again without when its endpoint refuses one
/// (`DROPPABLE_UNSUPPORTED_PARAMETERS`): a model that will not take `top_k` answers the same
/// request without it, while one that refuses the conversation or the tools has nothing left to
/// answer.
pub const DROPPABLE_UNSUPPORTED_PARAMETERS: [&str; 10] = [
    "frequency_penalty",
    "logit_bias",
    "logprobs",
    "presence_penalty",
    "stream_options",
    "temperature",
    "top_k",
    "top_logprobs",
    "top_p",
    "prompt_cache_key",
];

/// How many times a refused request is adapted and sent again at most
/// (`MAX_REQUEST_ADAPTATION_ATTEMPTS`): both token-limit spellings, one drop for each droppable
/// parameter, and the Anthropic prompt cache's two steps down. A backstop only: no rule
/// suggests again what it has applied.
pub const MAX_REQUEST_ADAPTATION_ATTEMPTS: usize = 2 + DROPPABLE_UNSUPPORTED_PARAMETERS.len() + 2;

/// The token-limit spellings that have gone out on the wire (`attemptedTokenLimitParams`), read
/// off the bodies sent rather than the adaptation: [`TokenLimitParam::Default`] sends whatever
/// the body carried, and marks neither as tried.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AttemptedTokenLimitParams {
    /// A body sent `max_tokens`.
    pub max_tokens: bool,
    /// A body sent `max_completion_tokens`.
    pub max_completion_tokens: bool,
}

impl AttemptedTokenLimitParams {
    /// Records the spelling `body` sends.
    pub fn record(&mut self, body: &Value) {
        if body.get("max_completion_tokens").is_some() {
            self.max_completion_tokens = true;
        } else if body.get("max_tokens").is_some() {
            self.max_tokens = true;
        }
    }
}

/// How to reshape an OpenAI-wire request its endpoint refused (`getRequestAdaptationForError`):
/// as OpenAI's error names the parameter (`param`, `code`, `message`), else by the parameter a
/// gateway's words say the model refuses. `None` when the refusal is about something else (a
/// bad key, an unknown model, a rate limit) or names only what was already changed: then it is
/// the answer. `status` and `body` are the refusal; `sent_body` the request it refused.
pub fn request_adaptation_for_error(
    status: u16,
    body: &[u8],
    adaptation: &RequestAdaptation,
    attempted: AttemptedTokenLimitParams,
    sent_body: &Value,
) -> Option<RequestAdaptation> {
    let structured = provider_error_object(body)
        .and_then(|error| request_adaptation_for_openai_error(&error, adaptation, attempted));
    structured.or_else(|| {
        adaptation_dropping_rejected_parameter(
            status,
            &provider_error_text(body),
            adaptation,
            sent_body,
        )
    })
}

/// How to reshape an Anthropic-wire request its endpoint refused (`postAnthropicMessages`):
/// without the sampling parameter its words say the model refuses, else with fewer prompt-cache
/// markers. `None` when the refusal says neither.
pub fn anthropic_adaptation_for_error(
    status: u16,
    body: &[u8],
    adaptation: &RequestAdaptation,
    sent_body: &Value,
) -> Option<RequestAdaptation> {
    let text = provider_error_text(body);
    adaptation_dropping_rejected_parameter(status, &text, adaptation, sent_body)
        .or_else(|| adaptation_leaving_out_prompt_cache(status, &text, adaptation, sent_body))
}

/// OpenAI's own refusals (`getRequestAdaptationForOpenAIError`), which name the parameter in
/// `param` and say what is wrong with it in `code`.
fn request_adaptation_for_openai_error(
    error: &Map<String, Value>,
    adaptation: &RequestAdaptation,
    attempted: AttemptedTokenLimitParams,
) -> Option<RequestAdaptation> {
    let text_of = |key: &str| error.get(key).and_then(Value::as_str).unwrap_or_default();
    let (param, code, message) = (text_of("param"), text_of("code"), text_of("message"));
    // "Unsupported parameter: 'max_tokens' is not supported with this model. Use
    // 'max_completion_tokens' instead." A value too large is reported with this param too,
    // and renaming the parameter would not fix it.
    if param == "max_tokens"
        && (code == "unsupported_parameter" || message.contains("max_completion_tokens"))
        && !attempted.max_completion_tokens
    {
        return Some(RequestAdaptation {
            token_limit_param: TokenLimitParam::MaxCompletionTokens,
            ..adaptation.clone()
        });
    }
    // The reverse: older models and Azure API versions refuse max_completion_tokens, with no
    // param and no code. Each spelling is tried once: an endpoint refusing both has no
    // request that works, and its own error says so.
    if (message.contains("Unrecognized request argument")
        || (param == "max_completion_tokens" && code == "unsupported_parameter"))
        && message.contains("max_completion_tokens")
        && !attempted.max_tokens
    {
        return Some(RequestAdaptation {
            token_limit_param: TokenLimitParam::MaxTokens,
            reserves_thinking_room: false,
            ..adaptation.clone()
        });
    }
    // Reasoning models refuse temperature, top_p and the penalty and logprob parameters, as
    // either code.
    if (code == "unsupported_parameter" || code == "unsupported_value")
        && DROPPABLE_UNSUPPORTED_PARAMETERS.contains(&param)
        && !adaptation.unsupported_params.contains(param)
    {
        return Some(leaving_out(adaptation, param));
    }
    None
}

/// `adaptation`, leaving out `param` as well.
fn leaving_out(adaptation: &RequestAdaptation, param: &str) -> RequestAdaptation {
    let mut next = adaptation.clone();
    next.unsupported_params.insert(param.to_string());
    next
}

/// Whether `status` is a refusal of the request's fields: 400, or 422, which is how gateways
/// built on FastAPI refuse a field they do not know.
fn refuses_fields(status: u16) -> bool {
    status == 400 || status == 422
}

/// The adaptation leaving out the droppable parameter a refusal's words say the model does not
/// accept (`getAdaptationDroppingRejectedParameter`). Only a parameter the refused request sent
/// can be the one refused.
fn adaptation_dropping_rejected_parameter(
    status: u16,
    error_text: &str,
    adaptation: &RequestAdaptation,
    sent_body: &Value,
) -> Option<RequestAdaptation> {
    if !refuses_fields(status) {
        return None;
    }
    let candidates = DROPPABLE_UNSUPPORTED_PARAMETERS
        .into_iter()
        .filter(|param| {
            sent_body.get(*param).is_some() && !adaptation.unsupported_params.contains(*param)
        });
    rejected_parameter::find_in(error_text, candidates).map(|param| leaving_out(adaptation, param))
}

/// The adaptation sending fewer prompt-cache markers when an Anthropic-wire endpoint refused one
/// (`getAdaptationLeavingOutPromptCache`): first only the markers in the conversation, which
/// are newer than those on the system prompt and the tools, then every one.
fn adaptation_leaving_out_prompt_cache(
    status: u16,
    error_text: &str,
    adaptation: &RequestAdaptation,
    sent_body: &Value,
) -> Option<RequestAdaptation> {
    if !refuses_fields(status) {
        return None;
    }
    rejected_parameter::find_in(error_text, ["cache_control"])?;
    let messages = sent_body.get("messages");
    let step = if adaptation.anthropic_prompt_cache == AnthropicPromptCache::Conversation
        && has_cache_control_in_messages(messages)
    {
        AnthropicPromptCache::ToolsAndSystem
    } else if adaptation.anthropic_prompt_cache != AnthropicPromptCache::Off
        && (sent_body.get("cache_control").is_some()
            || has_cache_control_in_blocks(sent_body.get("system"))
            || has_cache_control_in_blocks(sent_body.get("tools"))
            || has_cache_control_in_messages(messages))
    {
        AnthropicPromptCache::Off
    } else {
        return None;
    };
    Some(RequestAdaptation {
        anthropic_prompt_cache: step,
        ..adaptation.clone()
    })
}

/// Whether any of `blocks` (or tools) carries a `cache_control` marker.
fn has_cache_control_in_blocks(blocks: Option<&Value>) -> bool {
    blocks.and_then(Value::as_array).is_some_and(|blocks| {
        blocks.iter().any(|block| {
            block
                .as_object()
                .is_some_and(|block| block.contains_key("cache_control"))
        })
    })
}

/// Whether any block of any of `messages` carries a `cache_control` marker.
fn has_cache_control_in_messages(messages: Option<&Value>) -> bool {
    messages.and_then(Value::as_array).is_some_and(|messages| {
        messages
            .iter()
            .any(|message| has_cache_control_in_blocks(message.get("content")))
    })
}

/// Whether an Anthropic answer has a thinking block in it (`hasAnthropicThinking`).
fn has_anthropic_thinking(body: &[u8]) -> bool {
    serde_json::from_slice::<Value>(body)
        .ok()
        .as_ref()
        .and_then(|answer| answer.get("content"))
        .and_then(Value::as_array)
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                matches!(
                    block.get("type").and_then(Value::as_str),
                    Some("thinking" | "redacted_thinking")
                )
            })
        })
}

/// The `error` object of an OpenAI-style refusal, as `getRequestAdaptationForError` reads it.
fn provider_error_object(body: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(mut answer)) => match answer.remove("error") {
            Some(Value::Object(error)) => Some(error),
            _ => None,
        },
        _ => None,
    }
}

/// The words of a provider's refusal (`getProviderErrorText`): the message where the answer has
/// one where Node's client looks for it (`HTTPErrorResponse.message`), and otherwise the whole
/// answer as JSON, an answer that is no JSON kept as `{"data": ...}` as Node's client keeps it.
pub fn provider_error_text(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let answer = serde_json::from_str::<Value>(&text);
    let stated = stated_by(&text, &answer);
    if !stated.is_empty() {
        return stated;
    }
    match answer {
        Ok(Value::String(_)) | Err(_) => json!({ "data": "" }).to_string(),
        Ok(_) => compact_json(&text),
    }
}

/// What a provider's refusal says (`HTTPErrorResponse.message`), its answer `text` read as
/// `answer`: the first of a JSON object's `data`, `message` and `error` that says something, and
/// JSON text, or an answer that is no JSON at all, as it is (Node's client keeps either as
/// `{"data": ...}`). Empty when the answer says nothing.
fn stated_by(text: &str, answer: &Result<Value, serde_json::Error>) -> String {
    match answer {
        Ok(Value::Object(_)) => stated_message(text),
        Ok(Value::String(words)) => words.clone(),
        Ok(_) => String::new(),
        Err(_) => text.to_string(),
    }
}

/// What the provider said in its refusal, in its own words
/// (`LLMProviderHTTPException.providerMessage`), its internal addresses scrubbed line by line so
/// that its first line stays its first line; empty where the request leaves the provider's error
/// details out.
fn provider_message_of(body: &[u8], include_provider_error_details: bool) -> String {
    if !include_provider_error_details {
        return String::new();
    }
    let text = String::from_utf8_lossy(body);
    stated_by(&text, &serde_json::from_str::<Value>(&text))
        .split('\n')
        .map(scrub_internal_addresses)
        .collect::<Vec<_>>()
        .join("\n")
}

/// `HTTPErrorResponse.message` of an answer that is a JSON object: the first of its `data`,
/// `message` and `error` that says something.
fn stated_message(text: &str) -> String {
    serde_json::from_str::<HashMap<String, Box<serde_json::value::RawValue>>>(text)
        .ok()
        .and_then(|fields| {
            ["data", "message", "error"]
                .into_iter()
                .filter_map(|key| fields.get(key))
                .map(|raw| coerce_to_message(raw.get()))
                .find(|message| !message.is_empty())
        })
        .unwrap_or_default()
}

/// `HTTPErrorResponse.coerceToMessage` of the JSON `raw`: text as it is; an object's own
/// `message` (else its `error`) when that is text, else the object as JSON; any other value as
/// text.
fn coerce_to_message(raw: &str) -> String {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::String(words)) => words,
        Ok(Value::Object(fields)) => {
            let nested = match fields.get("message") {
                None | Some(Value::Null) => fields.get("error"),
                message => message,
            };
            match nested {
                Some(Value::String(words)) if !words.is_empty() => words.clone(),
                _ => compact_json(raw),
            }
        }
        Ok(Value::Array(_)) => compact_json(raw),
        Ok(Value::Bool(value)) => value.to_string(),
        Ok(Value::Number(value)) => value.to_string(),
        Ok(Value::Null) | Err(_) => String::new(),
    }
}

/// Node's `logRequestAdaptation`: one debug line per reshaped request, naming only parameters
/// from OneUptime's own lists, never the provider's words.
fn log_request_adaptation(
    llm_type: LlmType,
    model: &str,
    previous: &RequestAdaptation,
    next: &RequestAdaptation,
) {
    let mut changes: Vec<String> = next
        .unsupported_params
        .difference(&previous.unsupported_params)
        .map(|param| format!("leaving out {param}"))
        .collect();
    if next.token_limit_param != previous.token_limit_param {
        changes.push(
            if next.token_limit_param == TokenLimitParam::MaxCompletionTokens {
                "sending max_completion_tokens instead of max_tokens"
            } else {
                "sending max_tokens instead of max_completion_tokens"
            }
            .to_string(),
        );
    }
    if next.anthropic_prompt_cache != previous.anthropic_prompt_cache {
        changes.push(
            if next.anthropic_prompt_cache == AnthropicPromptCache::Off {
                "leaving out every cache_control marker"
            } else {
                "leaving out the cache_control markers in the conversation"
            }
            .to_string(),
        );
    }
    let changes = if changes.is_empty() {
        String::new()
    } else {
        format!(" ({})", changes.join(", "))
    };
    let message = format!(
        "{llm_type:?} rejected a request parameter for model {model}. Retrying with a request adapted to what the model accepts{changes}."
    );
    tracing::debug!("{message}");
}

/// Whether `model` names a reasoning model, which takes `max_completion_tokens` and refuses
/// `max_tokens` (`REASONING_MODEL_NAME_REGEX`, `/^(?:o\d+(?:[-_.]|$)|gpt-?5|codex-mini)/i`).
fn is_reasoning_model_name(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix('o') {
        let after_digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        if after_digits.len() < rest.len()
            && (after_digits.is_empty() || after_digits.starts_with(['-', '_', '.']))
        {
            return true;
        }
    }
    ["gpt5", "gpt-5", "codex-mini"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
}

/// A Claude model's family and version, as `ClaudeModelId.parse` reads them from a model name
/// (`claude-opus-4-7`, `us.anthropic.claude-sonnet-5-5-v1:0`, `claude-haiku-5`): the first
/// `claude-<family>` not inside a longer word, with an optional major version and a minor
/// version of one or two digits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ClaudeModelVersion {
    family: &'static str,
    major: Option<u32>,
    minor: u32,
}

const CLAUDE_MODEL_FAMILIES: [&str; 5] = ["opus", "sonnet", "haiku", "fable", "mythos"];

/// `/(?:^|[^a-z0-9])claude-(opus|sonnet|haiku|fable|mythos)(?:-(\d+)(?:[-.](\d{1,2})(?!\d))?)?(?![a-z])/i`.
fn claude_model_version(model: &str) -> Option<ClaudeModelVersion> {
    let lower = model.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    lower.match_indices("claude-").find_map(|(at, _)| {
        let starts_word = at == 0 || !bytes[at - 1].is_ascii_alphanumeric();
        let rest = &lower[at + "claude-".len()..];
        let family = CLAUDE_MODEL_FAMILIES
            .into_iter()
            .find(|family| starts_word && rest.starts_with(family))?;
        let (major, minor) = claude_version_of(&rest[family.len()..])?;
        Some(ClaudeModelVersion {
            family,
            major,
            minor,
        })
    })
}

/// The version after a Claude family name, as the pattern's backtracking settles it: of the
/// `-<major>[-.<minor>]` readings, longest first, the first not followed by a letter (nor, for a
/// minor, a digit); else no version, when no letter follows the family; else no match.
fn claude_version_of(text: &str) -> Option<(Option<u32>, u32)> {
    let not_letter = |rest: &str| !rest.starts_with(|c: char| c.is_ascii_alphabetic());
    let leading_digits =
        |part: &str| part.len() - part.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let version = text.strip_prefix('-').unwrap_or_default();
    for major_len in (1..=leading_digits(version)).rev() {
        let (major, after_major) = version.split_at(major_len);
        // Digits too many for a number are a version past every other.
        let major = major.parse::<u32>().unwrap_or(u32::MAX);
        let minor_part = after_major.strip_prefix(['-', '.']).unwrap_or_default();
        for minor_len in (1..=leading_digits(minor_part).min(2)).rev() {
            let (minor, after_minor) = minor_part.split_at(minor_len);
            if leading_digits(after_minor) == 0 && not_letter(after_minor) {
                return Some((Some(major), minor.parse().unwrap_or_default()));
            }
        }
        if not_letter(after_major) {
            return Some((Some(major), 0));
        }
    }
    not_letter(text).then_some((None, 0))
}

/// Whether `version` is at least `major.minor`; a versionless id names no model that can be
/// placed (`ClaudeModels.isAtLeast`).
fn claude_is_at_least(version: ClaudeModelVersion, major: u32, minor: u32) -> bool {
    version
        .major
        .is_some_and(|got| (got, version.minor) >= (major, minor))
}

/// Whether `model` is a Claude model that chooses its own sampling and refuses `temperature`,
/// `top_p` and `top_k` (`ClaudeModels.rejectsSamplingParameters`): Fable and Mythos, Opus from
/// 4.7, Sonnet and Haiku from 5.
fn rejects_sampling_parameters(model: &str) -> bool {
    claude_model_version(model).is_some_and(|version| match version.family {
        "opus" => claude_is_at_least(version, 4, 7),
        "sonnet" | "haiku" => claude_is_at_least(version, 5, 0),
        _ => true,
    })
}

/// Whether `model` is a Claude model that thinks unless told not to
/// (`ClaudeModels.thinksByDefault`): Fable and Mythos, and Opus, Sonnet and Haiku from 5.
fn thinks_by_default(model: &str) -> bool {
    claude_model_version(model).is_some_and(|version| match version.family {
        "opus" | "sonnet" | "haiku" => claude_is_at_least(version, 5, 0),
        _ => true,
    })
}

/// How long what an endpoint accepted is remembered (`ADAPTATION_CACHE_TTL_IN_MS`): what a
/// deployment accepts changes when its operator repoints or upgrades it.
pub const ADAPTATION_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// How many endpoints' adaptations are remembered at most (`MAX_ADAPTATION_CACHE_ENTRIES`); the
/// oldest is let go first.
pub const MAX_ADAPTATION_CACHE_ENTRIES: usize = 500;

/// What each provider endpoint and model was learned to accept, so only the first completion
/// pays for the discovery (`LLMService.requestAdaptationCache`): keyed by provider type, Base
/// URL as configured, and model name as written, for an hour, and at most
/// [`MAX_ADAPTATION_CACHE_ENTRIES`] of them, the oldest let go first.
#[derive(Debug, Default)]
pub struct RequestAdaptationCache {
    entries: RwLock<AdaptationEntries>,
}

#[derive(Debug, Default)]
struct AdaptationEntries {
    learned: HashMap<String, (RequestAdaptation, Instant)>,
    /// The keys in the order they were first remembered.
    order: VecDeque<String>,
}

impl RequestAdaptationCache {
    /// Creates an empty adaptation cache.
    pub fn new() -> Self {
        Self::default()
    }

    fn key(llm_type: LlmType, base_url: &str, model: &str) -> String {
        format!("{llm_type:?}|{base_url}|{model}")
    }

    /// What to send `model` at `base_url` first: what was learned within the hour, or what
    /// [`RequestAdaptation::for_model`] expects.
    pub fn get_or_init(&self, llm_type: LlmType, base_url: &str, model: &str) -> RequestAdaptation {
        self.get_or_init_at(llm_type, base_url, model, Instant::now())
    }

    /// [`get_or_init`](Self::get_or_init) at `now`.
    pub fn get_or_init_at(
        &self,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        now: Instant,
    ) -> RequestAdaptation {
        let key = Self::key(llm_type, base_url, model);
        let mut entries = self.entries.write();
        if let Some((adaptation, learned_at)) = entries.learned.get(&key) {
            if now.saturating_duration_since(*learned_at) < ADAPTATION_CACHE_TTL {
                return adaptation.clone();
            }
            entries.learned.remove(&key);
            entries.order.retain(|kept| *kept != key);
        }
        RequestAdaptation::for_model(llm_type, model)
    }

    /// Remembers what `model` at `base_url` was learned to accept.
    pub fn store(
        &self,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        adaptation: RequestAdaptation,
    ) {
        self.store_at(llm_type, base_url, model, adaptation, Instant::now());
    }

    /// [`store`](Self::store) at `now`.
    pub fn store_at(
        &self,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        adaptation: RequestAdaptation,
        now: Instant,
    ) {
        let key = Self::key(llm_type, base_url, model);
        let mut entries = self.entries.write();
        if !entries.learned.contains_key(&key) {
            if entries.learned.len() >= MAX_ADAPTATION_CACHE_ENTRIES {
                // The order holds every key remembered, the oldest first.
                let oldest = entries.order.pop_front().unwrap_or_default();
                entries.learned.remove(&oldest);
            }
            entries.order.push_back(key.clone());
        }
        entries.learned.insert(key, (adaptation, now));
    }

    /// How many endpoints' adaptations are remembered.
    pub fn len(&self) -> usize {
        self.entries.read().learned.len()
    }

    /// Whether nothing is remembered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

// ============================================================================
// 4. SSRF Guard, Error Scrubbing & DNS Abstraction
// ============================================================================

/// Builds the exact `SsrfPolicy` for an LLM provider call:
/// - `is_global_provider == true`: permits RFC1918 private IPs (in-cluster vLLM / ClusterIP)
///   while STILL refusing loopback, link-local, cloud metadata, and forbidden hostnames.
/// - `is_global_provider == false`: blocks ALL non-public CIDRs.
pub fn build_llm_ssrf_policy(
    is_global_provider: bool,
    extra_allowlist: Vec<AllowlistEntry>,
) -> SsrfPolicy {
    SsrfPolicy {
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allow_private_networks: is_global_provider,
        allowlist: extra_allowlist,
        opaque_errors: false,
    }
}

/// Scrubs internal IP literals and cluster/local hostnames from provider error messages.
pub fn scrub_internal_addresses(message: &str) -> String {
    let mut out = Vec::new();
    for token in message.split_whitespace() {
        let clean = token
            .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''));
        let host_part = clean
            .strip_prefix("http://")
            .or_else(|| clean.strip_prefix("https://"))
            .unwrap_or(clean)
            .split('/')
            .next()
            .unwrap_or(clean);
        // An IPv6 address is bracketed when a port follows it, the opening
        // bracket already trimmed off a bare token.
        let host_part = host_part.trim_start_matches('[');
        let bare = match host_part.split_once(']') {
            Some((inside, _)) => inside,
            None => host_part.split(':').next().unwrap_or(host_part),
        };
        let is_ip = bare.parse::<IpAddr>().is_ok() || host_part.parse::<IpAddr>().is_ok();
        let lower = bare.to_ascii_lowercase();
        let is_internal_host = lower.ends_with(".internal")
            || lower.ends_with(".local")
            || lower.ends_with(".svc")
            || lower.contains(".svc.cluster.");
        if is_ip || is_internal_host {
            out.push("[redacted-address]");
        } else {
            out.push(token);
        }
    }
    out.join(" ")
}

/// Pluggable DNS lookup trait used to pin validated IPs into `ou_http_kit::send_pinned_request`.
#[async_trait]
pub trait DnsLookup: Send + Sync + std::fmt::Debug {
    /// Resolves `host` and `port` into IP addresses.
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, LlmError>;
}

/// Production DNS resolver backed by `tokio::net::lookup_host`.
#[derive(Debug, Default)]
pub struct SystemDnsLookup;

#[async_trait]
impl DnsLookup for SystemDnsLookup {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, LlmError> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let addrs = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| LlmError::Transport(scrub_internal_addresses(&e.to_string())))?;
        let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
        Ok(ips)
    }
}

/// Deterministic static DNS resolver for testing SSRF and pinned mock servers.
#[derive(Debug, Default)]
pub struct StaticDnsLookup {
    records: RwLock<HashMap<String, Vec<IpAddr>>>,
}

impl StaticDnsLookup {
    /// Creates an empty static DNS table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds `host` (case-insensitive) to `ips`.
    pub fn insert(&self, host: impl Into<String>, ips: Vec<IpAddr>) {
        self.records
            .write()
            .insert(host.into().to_ascii_lowercase(), ips);
    }
}

#[async_trait]
impl DnsLookup for StaticDnsLookup {
    async fn resolve(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, LlmError> {
        if let Ok(ip) = host.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let key = host.to_ascii_lowercase();
        Ok(self.records.read().get(&key).cloned().unwrap_or_default())
    }
}

// ============================================================================
// 4b. Retry Policy (LLMService.buildRequestPolicy, API's retries, RetryAfter)
// ============================================================================

/// How many times a completion is tried when its request names no number of retries
/// (`LLMService.DEFAULT_REQUEST_ATTEMPTS`): enough to ride out a provider's blip - a rate
/// limit that lapses, an overloaded backend, a dropped connection - rather than end a chat turn
/// on it.
pub const DEFAULT_REQUEST_ATTEMPTS: u32 = 10;

/// The longest wait between two tries (`LLMService.MAX_BACKOFF_IN_MS`): the waits go 2, 4, 8,
/// 8, ... seconds, about a minute in all before jitter.
pub const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(8);

/// The wall clock a completion's tries may take together (`DEFAULT_RETRY_DEADLINE_IN_MS`):
/// ten tries that each time out would otherwise take twenty minutes.
pub const DEFAULT_RETRY_DEADLINE: Duration = Duration::from_secs(5 * 60);

/// How many full timeouts the deadline always leaves room for
/// (`MIN_FULL_TIMEOUT_ATTEMPTS_WITHIN_DEADLINE`), so a slow provider loses no try it had
/// before the deadline existed.
const MIN_FULL_TIMEOUT_ATTEMPTS_WITHIN_DEADLINE: u32 = 3;

/// The least a `Retry-After` that is read waits (`DEFAULT_RETRY_AFTER_MIN_MS`): `0`, or a date
/// gone by, would spend every try at once.
const MIN_RETRY_AFTER_MS: i64 = 1_000;

/// The clock and the dice a completion's retries are timed with: the system's, or a test's.
#[async_trait]
pub trait RetryClock: Send + Sync + std::fmt::Debug {
    /// Now, as the retry deadline counts it.
    fn now(&self) -> Instant;
    /// A number in `[0, 1)` (`Math.random`), which spreads the waits.
    fn random(&self) -> f64;
    /// Waits `delay` before the next try.
    async fn sleep(&self, delay: Duration);
}

/// The system's clock, Tokio's timer and `rand`'s thread generator.
#[derive(Debug, Default)]
pub struct SystemRetryClock;

#[async_trait]
impl RetryClock for SystemRetryClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn random(&self) -> f64 {
        rand::random::<f64>()
    }

    async fn sleep(&self, delay: Duration) {
        tokio::time::sleep(delay).await;
    }
}

/// The wall clock a completion's tries get together when each may take `timeout`
/// (`LLMService.getRetryDeadlineInMs`): five minutes, or three full timeouts when that is more.
///
/// Node's request may name a deadline of its own (`requestRetryDeadlineInMs`); no caller does,
/// so `LLMCompletionRequest` carries none.
pub fn retry_deadline(timeout: Duration) -> Duration {
    DEFAULT_RETRY_DEADLINE.max(timeout.saturating_mul(MIN_FULL_TIMEOUT_ATTEMPTS_WITHIN_DEADLINE))
}

/// Whether a provider's answer is a failure that asking again could fix (`API.isRetryableError`
/// for an answer): the server broke (`5xx`), or it asks to be asked again later (`408`, `425`,
/// `429`). Everything else fails the same way every time.
pub fn is_retryable_status(status: StatusCode) -> bool {
    status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429)
}

/// How long to wait before the try after try `attempt` (counted from 0)
/// (`API.getRetryDelayInMs`): what the failure's `Retry-After` asks, held between a second and
/// [`MAX_RETRY_BACKOFF`]; else `2^(attempt + 1)` seconds up to [`MAX_RETRY_BACKOFF`], half of
/// it fixed and half spread by `random` (in `[0, 1)`), so everything that failed together does
/// not come back at the same moment.
pub fn retry_delay(
    attempt: u32,
    retry_after: Option<&str>,
    now: DateTime<Utc>,
    random: f64,
) -> Duration {
    let ceiling_ms = MAX_RETRY_BACKOFF.as_secs_f64() * 1000.0;
    if let Some(wait_ms) = retry_after.and_then(|value| retry_after_ms(value, now)) {
        return Duration::from_millis(wait_ms);
    }
    let doublings = i32::try_from(attempt.saturating_add(1)).unwrap_or(i32::MAX);
    let backoff_ms = (2f64.powi(doublings) * 1000.0).min(ceiling_ms);
    Duration::from_millis((backoff_ms / 2.0 + random * (backoff_ms / 2.0)).round() as u64)
}

/// A `Retry-After` value as `RetryAfter.parseMs` reads it, in milliseconds held between a
/// second and [`MAX_RETRY_BACKOFF`]: delay-seconds (ASCII digits and nothing else) or an
/// HTTP-date in one of RFC 9110's three shapes, spaces and tabs around it left out. `None` for
/// anything else - a fraction, a sign, words, another date shape - so the backoff applies.
fn retry_after_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let text = value.trim_matches([' ', '\t']);
    let wait_ms = if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        // Digits too many for a number ask for the longest wait.
        text.parse::<i64>()
            .ok()
            .and_then(|seconds| seconds.checked_mul(1000))
            .unwrap_or(i64::MAX)
    } else {
        parse_http_date(text, now)?.timestamp_millis() - now.timestamp_millis()
    };
    let ceiling_ms = i64::try_from(MAX_RETRY_BACKOFF.as_millis()).unwrap_or(i64::MAX);
    u64::try_from(wait_ms.max(MIN_RETRY_AFTER_MS).min(ceiling_ms)).ok()
}

const HTTP_DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const HTTP_LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const HTTP_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// An HTTP-date in one of RFC 9110's three shapes (section 5.6.7), case and spaces exactly as
/// written, as `RetryAfter.parseHttpDate` reads it: IMF-fixdate `Sun, 06 Nov 1994 08:49:37
/// GMT`, RFC 850 `Sunday, 06-Nov-94 08:49:37 GMT` (a two-digit year more than 50 years ahead
/// of `now` is the century before) or asctime `Sun Nov  6 08:49:37 1994`. (ou-cli carries the
/// same port, for the telemetry it sends.)
fn parse_http_date(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Some((day, rest)) = text.split_once(", ") {
        let (date, time) = rest.strip_suffix(" GMT")?.rsplit_once(' ')?;
        if HTTP_DAY_NAMES.contains(&day) {
            // IMF-fixdate: "06 Nov 1994" "08:49:37".
            let (dd, month_year) = date.split_once(' ')?;
            let (month, yyyy) = month_year.split_once(' ')?;
            return http_utc_date(
                i32::try_from(digits(yyyy, 4)?).ok()?,
                month,
                digits(dd, 2)?,
                time,
            );
        }
        // RFC 850: "06-Nov-94" "08:49:37".
        if !HTTP_LONG_DAY_NAMES.contains(&day) {
            return None;
        }
        let (dd, month_yy) = date.split_once('-')?;
        let (month, yy) = month_yy.split_once('-')?;
        let (day, yy) = (digits(dd, 2)?, i32::try_from(digits(yy, 2)?).ok()?);
        let this_century = now.year() - now.year() % 100;
        let at = http_utc_date(this_century + yy, month, day, time)?;
        // Not past the same moment fifty years on (a 29 February then is 1 March).
        let lookahead_end = NaiveDate::from_ymd_opt(now.year() + 50, now.month(), now.day())
            .or(NaiveDate::from_ymd_opt(now.year() + 50, 3, 1))?
            .and_time(now.time())
            .and_utc();
        if at <= lookahead_end {
            return Some(at);
        }
        return http_utc_date(this_century - 100 + yy, month, day, time);
    }
    // asctime: "Sun Nov  6 08:49:37 1994", its day of the month two digits or a space and one.
    let (day, rest) = text.split_once(' ')?;
    let (month, rest) = rest.split_once(' ')?;
    let dd = rest.get(..2)?;
    let dd = match dd.strip_prefix(' ') {
        Some(d) => digits(d, 1)?,
        None => digits(dd, 2)?,
    };
    let (time, yyyy) = rest.get(2..)?.strip_prefix(' ')?.split_once(' ')?;
    if !HTTP_DAY_NAMES.contains(&day) {
        return None;
    }
    http_utc_date(i32::try_from(digits(yyyy, 4)?).ok()?, month, dd, time)
}

/// `text` as a number when it is exactly `count` ASCII digits.
fn digits(text: &str, count: usize) -> Option<u32> {
    if text.len() != count || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A UTC date from its fields as written: `None` for a day the month does not have (never
/// the date it would roll over to) or a time past `23:59:60` (a leap second, which reads as
/// the next minute's first).
fn http_utc_date(year: i32, month: &str, day: u32, time: &str) -> Option<DateTime<Utc>> {
    let month = HTTP_MONTHS.iter().position(|m| *m == month)?;
    let date = NaiveDate::from_ymd_opt(year, u32::try_from(month).ok()? + 1, day)?;
    let (hh, rest) = time.split_once(':')?;
    let (mm, ss) = rest.split_once(':')?;
    let (hour, minute, second) = (digits(hh, 2)?, digits(mm, 2)?, digits(ss, 2)?);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let seconds = i64::from(hour * 3600 + minute * 60 + second);
    Some(date.and_time(NaiveTime::MIN).and_utc() + TimeDelta::seconds(seconds))
}

/// One request, and where it goes, as every try of it is sent.
struct ProviderCall<'a> {
    policy: &'a SsrfPolicy,
    attempt: &'a RetryConfig,
    endpoint: &'a str,
    resolved_ips: &'a [IpAddr],
    headers: &'a HeaderMap,
    body: Bytes,
}

/// The model each OpenAI-compatible server listed first, by whose list it was
/// (`LLMService.servedModelCache`), the oldest let go first.
#[derive(Debug, Default)]
struct ServedModelCache {
    /// Key, model and when it was learned, in the order the keys were first remembered.
    entries: parking_lot::Mutex<VecDeque<(String, String, Instant)>>,
}

impl ServedModelCache {
    /// The model `key`'s server listed, while it is fresh.
    fn get(&self, key: &str) -> Option<String> {
        let mut entries = self.entries.lock();
        let at = entries.iter().position(|(known, _, _)| known == key)?;
        match entries.get(at) {
            Some((_, model, learned_at)) if learned_at.elapsed() < SERVED_MODEL_TTL => {
                Some(model.clone())
            }
            _ => {
                entries.remove(at);
                None
            }
        }
    }

    /// Remembers `model` for `key` (`cacheServedModel`).
    fn store(&self, key: String, model: String) {
        let mut entries = self.entries.lock();
        if let Some(entry) = entries.iter_mut().find(|(known, _, _)| *known == key) {
            entry.1 = model;
            entry.2 = Instant::now();
            return;
        }
        if entries.len() >= MAX_SERVED_MODELS {
            entries.pop_front();
        }
        entries.push_back((key, model, Instant::now()));
    }

    /// Forgets `key`'s model, so the next request asks again (`forgetServedModel`).
    fn forget(&self, key: &str) {
        self.entries.lock().retain(|(known, _, _)| known != key);
    }
}

/// Whose list a remembered model came from (`LLMService.getServedModelCacheKey`): the address
/// asked, the key it was asked with (a gateway can list each key's own models - only a hash of
/// the key is kept), and whether a global provider asked, which the egress guard lets reach
/// addresses a project's provider may not.
fn served_model_cache_key(config: &LLMProviderConfig, models_url: &str) -> String {
    let api_key_hash = config
        .api_key
        .as_deref()
        .filter(|key| !key.is_empty())
        .map(|key| hex::encode(Sha256::digest(key.as_bytes())))
        .unwrap_or_default();
    let asker = if config.is_global_provider {
        "global"
    } else {
        "project"
    };
    format!("{asker}|{models_url}|{api_key_hash}")
}

/// Whether `config` leaves its model to the server: an OpenAI-compatible provider whose Model
/// Name is blank asks it for the first model it lists (`asksServerForModel`).
fn asks_server_for_model(config: &LLMProviderConfig) -> bool {
    config.llm_type == LlmType::OpenAICompatible
        && config
            .model_name
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .is_empty()
}

/// Tells Test LLM Provider's recording, when one runs, what one request sent and what came back
/// (`LLMProviderExchangeRecorder.capture`): the answer, or the error the caller is given.
fn report_exchange(
    method: &str,
    url: &str,
    headers: &HeaderMap,
    body: Option<&Value>,
    outcome: Result<&BoundedResponse, &LlmError>,
    started_at: Instant,
) {
    if !provider_exchanges::is_recording() {
        return;
    }
    let error_text;
    let (answer, error) = match outcome {
        Ok(response) => (
            Some(ExchangeAnswer {
                status: response.status.as_u16(),
                headers: &response.headers,
                body: &response.body,
            }),
            None,
        ),
        Err(error) => {
            error_text = error.to_string();
            (None, Some(error_text.as_str()))
        }
    };
    provider_exchanges::capture(&ExchangeCapture {
        method,
        url,
        request_headers: headers,
        request_body: body,
        answer,
        error,
        started_at,
    });
}

// ============================================================================
// 5. Unified 7-Provider LLM Client
// ============================================================================

/// Multi-provider SSRF-guarded LLM client with streaming SSE fallback, adapting a refused
/// request to what its endpoint accepts.
#[derive(Debug)]
pub struct LLMClient {
    adaptations: RequestAdaptationCache,
    dns: Arc<dyn DnsLookup>,
    extra_allowlist: Vec<AllowlistEntry>,
    max_answer_bytes: usize,
    retry_clock: Arc<dyn RetryClock>,
    served_models: ServedModelCache,
}

impl Default for LLMClient {
    fn default() -> Self {
        Self::new()
    }
}

impl LLMClient {
    /// Builds a production `LLMClient` using system DNS and `LLM_PROVIDER_MAX_ANSWER_BYTES` (16 MiB).
    pub fn new() -> Self {
        Self {
            adaptations: RequestAdaptationCache::new(),
            dns: Arc::new(SystemDnsLookup),
            extra_allowlist: Vec::new(),
            max_answer_bytes: LLM_PROVIDER_MAX_ANSWER_BYTES,
            retry_clock: Arc::new(SystemRetryClock),
            served_models: ServedModelCache::default(),
        }
    }

    /// Times retries with `clock` (a test's, which need not wait).
    pub fn with_retry_clock(mut self, clock: Arc<dyn RetryClock>) -> Self {
        self.retry_clock = clock;
        self
    }

    /// Replaces the DNS lookup implementation (e.g. `StaticDnsLookup` for deterministic tests).
    pub fn with_dns(mut self, dns: Arc<dyn DnsLookup>) -> Self {
        self.dns = dns;
        self
    }

    /// Appends explicit SSRF allowlist entries (for operator-allowlisted or local mock test hosts).
    pub fn with_extra_allowlist(mut self, entries: Vec<AllowlistEntry>) -> Self {
        self.extra_allowlist = entries;
        self
    }

    /// Overrides the maximum response size cap (never exceeds `LLM_PROVIDER_MAX_ANSWER_BYTES`).
    pub fn with_max_answer_bytes(mut self, bytes: usize) -> Self {
        self.max_answer_bytes = bytes.min(LLM_PROVIDER_MAX_ANSWER_BYTES);
        self
    }

    /// Returns a reference to the per-endpoint adaptation cache.
    pub fn adaptations(&self) -> &RequestAdaptationCache {
        &self.adaptations
    }

    /// Resolves the target HTTP endpoint URL for `config`.
    pub fn resolve_endpoint_url(config: &LLMProviderConfig) -> Result<String, LlmError> {
        let base = match config
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(configured) => configured,
            None => config
                .llm_type
                .base_url_default()
                .map_err(|message| LlmError::InvalidConfig(message.to_string()))?,
        };

        Ok(match config.llm_type {
            LlmType::OpenAI | LlmType::Groq | LlmType::Mistral | LlmType::OpenAICompatible => {
                openai_compatible_chat_url(base)
            }
            LlmType::AzureOpenAI => {
                azure_openai_chat_url(base, config.azure_api_version.as_deref())
            }
            LlmType::Anthropic => anthropic_messages_url(base),
            // Node appends /api/chat to the Base URL as typed; a trailing slash
            // or the path itself typed in would then name a path Ollama does
            // not serve, so neither is doubled here.
            LlmType::Ollama => {
                let base = base.trim_end_matches('/');
                if base.ends_with("/api/chat") {
                    base.to_string()
                } else {
                    format!("{base}/api/chat")
                }
            }
        })
    }

    /// Executes a completion request against any of the 7 supported LLM providers.
    pub async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let cfg = &request.llm_provider_config;
        // Node checks the key before the Base URL.
        let headers = build_provider_headers(cfg)?;
        let endpoint = Self::resolve_endpoint_url(cfg)?;
        // An OpenAI-compatible provider whose Model Name is blank uses the model its server
        // lists first (`getOpenAICompatibleServedModel`); the others have a default.
        let served_model_key = asks_server_for_model(cfg).then(|| {
            served_model_cache_key(
                cfg,
                &build_openai_compatible_models_url(
                    cfg.base_url.as_deref().map(str::trim).unwrap_or_default(),
                ),
            )
        });
        let model = match &served_model_key {
            Some(key) => match self.served_models.get(key) {
                Some(model) => model,
                None => {
                    let model = self
                        .fetch_openai_compatible_served_model(
                            cfg,
                            request.include_provider_error_details,
                        )
                        .await?;
                    self.served_models.store(key.clone(), model.clone());
                    model
                }
            },
            None => cfg.effective_model(),
        };
        let parsed_url = Url::parse(&endpoint)
            .map_err(|e| LlmError::InvalidConfig(format!("malformed endpoint URL: {e}")))?;
        let host = parsed_url
            .host_str()
            .ok_or_else(|| LlmError::InvalidConfig("endpoint URL missing host".to_string()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = parsed_url.port_or_known_default().unwrap_or(443);

        // send_pinned_request checks the URL and these addresses against the
        // policy before it connects, and refuses them as HttpClientError::Ssrf.
        let policy = build_llm_ssrf_policy(cfg.is_global_provider, self.extra_allowlist.clone());
        if let Err(err) = policy.validate_hostname(&host) {
            return Err(LlmError::SsrfBlocked(format_egress_refusal(
                cfg.llm_type,
                &err,
            )));
        }
        let timeout = cfg.effective_timeout(request.request_timeout_in_ms);
        let resolved_ips =
            self.dns
                .resolve(&host, port)
                .await
                .map_err(|err| match err {
                    LlmError::Transport(raw) => LlmError::Transport(
                        format_provider_transport_error(cfg.llm_type, &raw, Some(timeout)),
                    ),
                    other => other,
                })?;
        let retries = request
            .request_retries
            .unwrap_or(DEFAULT_REQUEST_ATTEMPTS - 1);
        // One try per call: the retries are this client's own (`send_with_retries`). The
        // timeout holds for the whole of a try, body and all (`abortAttemptOnTimeout`).
        let attempt_cfg = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: timeout,
            max_response_bytes: self.max_answer_bytes,
        };

        let base_url = cfg.base_url.as_deref().unwrap_or_default();
        let mut adaptation = self.adaptations.get_or_init(cfg.llm_type, base_url, &model);
        // A refused request is adapted to what its endpoint accepts and sent again on the OpenAI
        // and Anthropic wires (`postOpenAIChatCompletion`, `postAnthropicMessages`); Ollama's is
        // sent once.
        let adapts = cfg.llm_type != LlmType::Ollama;
        let mut adaptations_left = if adapts {
            MAX_REQUEST_ADAPTATION_ATTEMPTS
        } else {
            0
        };
        let mut attempted = AttemptedTokenLimitParams::default();
        loop {
            let body = build_provider_request_body(request, &model, &adaptation);
            attempted.record(&body);
            let call = ProviderCall {
                policy: &policy,
                attempt: &attempt_cfg,
                endpoint: &endpoint,
                resolved_ips: &resolved_ips,
                headers: &headers,
                body: Bytes::from(body.to_string()),
            };
            let started_at = Instant::now();
            let response = self
                .send_with_retries(&call, retries, retry_deadline(timeout))
                .await
                .map_err(|err| match err {
                    HttpClientError::Ssrf(e) => {
                        LlmError::SsrfBlocked(format_egress_refusal(cfg.llm_type, &e))
                    }
                    HttpClientError::ResponseTooLarge { max_bytes } => LlmError::AnswerTooLarge {
                        provider: Some(provider_name(cfg.llm_type)),
                        max_bytes,
                    },
                    HttpClientError::Transport(e) => LlmError::Transport(
                        format_provider_transport_error(cfg.llm_type, &e, Some(timeout)),
                    ),
                });
            report_exchange(
                "POST",
                &endpoint,
                &headers,
                Some(&body),
                response.as_ref(),
                started_at,
            );
            let response = response?;

            if response.status.is_redirection() {
                return Err(LlmError::RedirectRefused(response.status.as_u16()));
            }

            if !response.status.is_success() {
                let status = response.status.as_u16();
                let next = match (adaptations_left, cfg.llm_type) {
                    (0, _) => None,
                    (_, LlmType::Anthropic) => {
                        anthropic_adaptation_for_error(status, &response.body, &adaptation, &body)
                    }
                    _ => request_adaptation_for_error(
                        status,
                        &response.body,
                        &adaptation,
                        attempted,
                        &body,
                    ),
                };
                if let Some(next) = next {
                    log_request_adaptation(cfg.llm_type, &model, &adaptation, &next);
                    adaptations_left -= 1;
                    adaptation = next;
                    continue;
                }
                // The server may serve another model by now: the next request asks it again.
                if let Some(key) = &served_model_key {
                    self.served_models.forget(key);
                }
                if let Some(overflow) = describe_context_window_overflow(
                    cfg.llm_type,
                    &request.messages,
                    request.additional_params.as_ref(),
                    &response.body,
                ) {
                    return Err(LlmError::Unanswered(overflow));
                }
                let hint = match cfg.llm_type {
                    LlmType::AzureOpenAI => describe_azure_openai_failure(
                        status,
                        &response.body,
                        azure_endpoint_uses_v1_api(&endpoint),
                        &model,
                    ),
                    LlmType::Anthropic => describe_anthropic_failure(
                        status,
                        cfg.api_key.as_deref().unwrap_or_default(),
                        &endpoint,
                    ),
                    _ => None,
                };
                return Err(LlmError::ProviderHttp {
                    status,
                    message: describe_provider_http_error_with_hint(
                        cfg.llm_type,
                        &response.body,
                        request.include_provider_error_details,
                        hint.as_deref(),
                    ),
                    provider_message: provider_message_of(
                        &response.body,
                        request.include_provider_error_details,
                    ),
                    hint,
                });
            }

            // What the endpoint took is remembered for the next request to it; an answer with
            // a thinking block comes from a model that thinks, whatever it is called.
            if adapts {
                if cfg.llm_type == LlmType::Anthropic
                    && !adaptation.reserves_thinking_room
                    && has_anthropic_thinking(&response.body)
                {
                    adaptation.reserves_thinking_room = true;
                }
                self.adaptations
                    .store(cfg.llm_type, base_url, &model, adaptation);
            }

            let answer = parse_provider_response(
                cfg.llm_type,
                &model,
                &response.body,
                request.include_provider_error_details,
            )?;
            if answer.reasoning.is_some() {
                self.remember_thinking_model(cfg.llm_type, base_url, &model);
            }
            return Ok(answer);
        }
    }

    /// Remembers that `model` reasons (`rememberThinkingModelIfReasoned`): an answer with its
    /// reasoning in it (tags, a field of its own, thinking blocks), so later short calls leave
    /// room for thinking on top of the caller's cap.
    fn remember_thinking_model(&self, llm_type: LlmType, base_url: &str, model: &str) {
        let adaptation = self.adaptations.get_or_init(llm_type, base_url, model);
        if !adaptation.reserves_thinking_room {
            self.adaptations.store(
                llm_type,
                base_url,
                model,
                RequestAdaptation {
                    reserves_thinking_room: true,
                    ..adaptation
                },
            );
        }
    }

    /// Fetches the first chat model listed at `GET <base>/models` on an OpenAI-compatible
    /// server when `Model Name` was left empty (`LLMService.getOpenAICompatibleServedModel`).
    ///
    /// On a non-2xx HTTP response, includes Node's empty-Model-Name hint in `ProviderHttp`.
    pub async fn fetch_openai_compatible_served_model(
        &self,
        config: &LLMProviderConfig,
        include_provider_error_details: bool,
    ) -> Result<String, LlmError> {
        let base = config
            .base_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                LlmError::InvalidConfig(
                    "Base URL is required for OpenAI-compatible LLM".to_string(),
                )
            })?;
        let models_url = build_openai_compatible_models_url(base);
        let parsed_url = Url::parse(&models_url)
            .map_err(|e| LlmError::InvalidConfig(format!("malformed endpoint URL: {e}")))?;
        let host = parsed_url
            .host_str()
            .ok_or_else(|| LlmError::InvalidConfig("endpoint URL missing host".to_string()))?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let port = parsed_url.port_or_known_default().unwrap_or(443);

        let policy = build_llm_ssrf_policy(config.is_global_provider, self.extra_allowlist.clone());
        if let Err(err) = policy.validate_hostname(&host) {
            return Err(LlmError::SsrfBlocked(format_egress_refusal(
                config.llm_type,
                &err,
            )));
        }
        let timeout = Duration::from_secs(30);
        let resolved_ips =
            self.dns
                .resolve(&host, port)
                .await
                .map_err(|err| match err {
                    LlmError::Transport(raw) => LlmError::Transport(
                        format_provider_transport_error(config.llm_type, &raw, Some(timeout)),
                    ),
                    other => other,
                })?;
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::ACCEPT,
            HeaderValue::from_static("application/json"),
        );
        if let Some(key) = config
            .api_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            headers.insert(
                http::header::AUTHORIZATION,
                key_header(&format!("Bearer {key}"))?,
            );
        }
        let attempt_cfg = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: timeout,
            max_response_bytes: self
                .max_answer_bytes
                .min(LLM_PROVIDER_MAX_MODELS_LIST_BYTES),
        };
        let started_at = Instant::now();
        let response =
            send_pinned_request(
                &policy,
                &attempt_cfg,
                Method::GET,
                &models_url,
                resolved_ips,
                headers.clone(),
                None,
            )
            .await
            .map_err(|err| match err {
                HttpClientError::Ssrf(e) => {
                    LlmError::SsrfBlocked(format_egress_refusal(config.llm_type, &e))
                }
                HttpClientError::ResponseTooLarge { max_bytes } => LlmError::AnswerTooLarge {
                    provider: Some(provider_name(config.llm_type)),
                    max_bytes,
                },
                HttpClientError::Transport(e) => LlmError::Transport(
                    format_provider_transport_error(config.llm_type, &e, Some(timeout)),
                ),
            });
        // Test LLM Provider shows the model list request too.
        report_exchange(
            "GET",
            &models_url,
            &headers,
            None,
            response.as_ref(),
            started_at,
        );
        let response = response?;
        if response.status.is_redirection() {
            return Err(LlmError::RedirectRefused(response.status.as_u16()));
        }
        if !response.status.is_success() {
            let status = response.status.as_u16();
            let hint = describe_empty_model_name_models_list_hint(status);
            return Err(LlmError::ProviderHttp {
                status,
                message: describe_provider_http_error_with_hint(
                    config.llm_type,
                    &response.body,
                    include_provider_error_details,
                    Some(&hint),
                ),
                provider_message: provider_message_of(
                    &response.body,
                    include_provider_error_details,
                ),
                hint: Some(hint),
            });
        }
        let parsed: Value = serde_json::from_slice(&response.body).unwrap_or(Value::Null);
        get_first_listed_model(&parsed).ok_or_else(|| {
            LlmError::InvalidConfig(
                "Model Name is empty and the server listed no models. Type the name of a model it serves in Model Name."
                    .to_string(),
            )
        })
    }

    /// Sends `call` as Node's `API` sends a completion (`LLMService.buildRequestPolicy`): tried
    /// again, up to `retries` more times, only after a failure that asking again could fix (no
    /// answer at all, or a status [`is_retryable_status`] takes: `retryOnlyOnRetryableErrors`),
    /// after the wait [`retry_delay`] gives, and only while the next try would start within
    /// `deadline` of the first (`totalTimeoutInMs`): a wait that would end past it is not
    /// waited. A refusal of the address or an answer too large is final, and the last failure
    /// is the answer.
    async fn send_with_retries(
        &self,
        call: &ProviderCall<'_>,
        retries: u32,
        deadline: Duration,
    ) -> Result<BoundedResponse, HttpClientError> {
        let started = self.retry_clock.now();
        let mut attempt = 0u32;
        loop {
            let outcome = send_pinned_request(
                call.policy,
                call.attempt,
                Method::POST,
                call.endpoint,
                call.resolved_ips.to_vec(),
                call.headers.clone(),
                Some(call.body.clone()),
            )
            .await;
            let retry_after = match &outcome {
                Ok(response) if is_retryable_status(response.status) => response
                    .headers
                    .get(http::header::RETRY_AFTER)
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_string),
                Err(HttpClientError::Transport(_)) => None,
                _ => return outcome,
            };
            if attempt >= retries {
                return outcome;
            }
            let delay = retry_delay(
                attempt,
                retry_after.as_deref(),
                Utc::now(),
                self.retry_clock.random(),
            );
            if self.retry_clock.now().saturating_duration_since(started) + delay >= deadline {
                return outcome;
            }
            self.retry_clock.sleep(delay).await;
            attempt += 1;
        }
    }
}

/// The scheme (with its `://`) and the rest of a URL, when it starts with one
/// (`^[a-z][a-z0-9+.-]*://`, any case).
fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let end = url.find("://")?;
    let mut scheme = url[..end].chars();
    let valid = scheme.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    valid.then(|| url.split_at(end + 3))
}

fn ends_with_ignore_case(text: &str, suffix: &str) -> bool {
    text.len()
        .checked_sub(suffix.len())
        .and_then(|start| text.get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// A Base URL in parts, as `LlmProviderEndpoint.splitBaseUrl` reads it: no
/// fragment, the query (`?...`, or nothing for a bare `?`) apart, the scheme
/// in lower case, the host without user info or port, and the path without
/// trailing slashes.
struct SplitBaseUrl<'a> {
    origin: String,
    host: String,
    path: &'a str,
    query: &'a str,
}

fn split_base_url(base_url: &str) -> SplitBaseUrl<'_> {
    let raw = base_url.trim_matches(is_js_white_space);
    let without_fragment = raw.split('#').next().unwrap_or(raw);
    let (before_query, query) = without_fragment
        .find('?')
        .map_or((without_fragment, ""), |at| without_fragment.split_at(at));
    let query = if query == "?" { "" } else { query };
    let Some((scheme, rest)) = split_scheme(before_query) else {
        return SplitBaseUrl {
            origin: String::new(),
            host: String::new(),
            path: before_query.trim_end_matches('/'),
            query,
        };
    };
    let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = match host.rsplit_once(':') {
        Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    SplitBaseUrl {
        origin: format!("{}{authority}", scheme.to_ascii_lowercase()),
        host: host.to_ascii_lowercase(),
        path: path.trim_end_matches('/'),
        query,
    }
}

/// `LLMService.buildOpenAICompatibleUrl` for chat: the full endpoint as it
/// is, a path trusted, a bare server root given `/v1`, the query and the
/// fragment put back after the path.
fn openai_compatible_chat_url(base_url: &str) -> String {
    let raw = base_url.trim_matches(is_js_white_space);
    let (without_fragment, fragment) = raw.find('#').map_or((raw, ""), |at| raw.split_at(at));
    let (before_query, query) = without_fragment
        .find('?')
        .map_or((without_fragment, ""), |at| without_fragment.split_at(at));
    let (scheme, rest) = split_scheme(before_query).unwrap_or(("", before_query));
    let lowered = format!("{}{rest}", scheme.to_ascii_lowercase());
    let base = lowered.trim_end_matches('/');
    let has_path_after_host = !scheme.is_empty()
        && rest
            .find('/')
            .is_some_and(|slash| slash > 0 && slash + 1 < base.len() - scheme.len());
    let path = if ends_with_ignore_case(base, "/chat/completions") {
        base.to_string()
    } else if has_path_after_host {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    };
    format!("{path}{query}{fragment}")
}

/// `LlmProviderEndpoint.resolveAzureOpenAI`: the resource's v1 API for a
/// bare endpoint or `/openai`, and a deployment URL given the default
/// api-version unless it names one. `api_version` (the port's own provider
/// setting) stands in for that default.
fn azure_openai_chat_url(base_url: &str, api_version: Option<&str>) -> String {
    let parts = split_base_url(base_url);
    let path = if ends_with_ignore_case(parts.path, "/chat/completions") {
        &parts.path[..parts.path.len() - "/chat/completions".len()]
    } else {
        parts.path
    }
    .trim_end_matches('/');
    let path = if path.is_empty() {
        "/openai/v1".to_string()
    } else if path.eq_ignore_ascii_case("/openai") {
        format!("{path}/v1")
    } else {
        path.to_string()
    };
    let uses_v1_api = ends_with_ignore_case(&path, "/openai/v1");
    let query = parts.query.strip_prefix('?').unwrap_or(parts.query);
    let mut params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    if !uses_v1_api && !params.iter().any(|(name, _)| name == "api-version") {
        let version = api_version
            .filter(|v| !v.is_empty())
            .unwrap_or(DEFAULT_AZURE_API_VERSION);
        params.push(("api-version".to_string(), version.to_string()));
    }
    let query = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(&params)
        .finish();
    let query = if query.is_empty() {
        query
    } else {
        format!("?{query}")
    };
    format!("{}{path}/chat/completions{query}", parts.origin)
}

/// `LlmProviderEndpoint.resolveAnthropicMessagesUrl`: the endpoint as it is,
/// `/v1/messages` after a gateway's `/anthropic`, Claude in Microsoft Foundry
/// at a resource's `/anthropic`, and `/messages` after any other path.
fn anthropic_messages_url(base_url: &str) -> String {
    let parts = split_base_url(base_url);
    let path = if ends_with_ignore_case(parts.path, "/messages") {
        parts.path.to_string()
    } else if ends_with_ignore_case(parts.path, "/anthropic") {
        format!("{}/v1/messages", parts.path)
    } else if parts.path.is_empty() && is_foundry_host(&parts.host) {
        "/anthropic/v1/messages".to_string()
    } else {
        format!("{}/messages", parts.path)
    };
    format!("{}{path}{}", parts.origin, parts.query)
}

/// A Microsoft Foundry resource's host (`*.services.ai.azure.{com,us,cn}`).
fn is_foundry_host(host: &str) -> bool {
    ["com", "us", "cn"]
        .iter()
        .any(|tld| host.ends_with(&format!(".services.ai.azure.{tld}")))
}

fn build_provider_headers(cfg: &LLMProviderConfig) -> Result<HeaderMap, LlmError> {
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );

    // White space around a pasted key is not part of it (Node sends the key
    // as typed, and the provider refuses it).
    let api_key = cfg
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match cfg.llm_type {
        LlmType::OpenAI | LlmType::Groq | LlmType::Mistral => {
            let key = required_key(api_key, &format!("{:?} API key is required", cfg.llm_type))?;
            headers.insert(
                http::header::AUTHORIZATION,
                key_header(&format!("Bearer {key}"))?,
            );
        }
        LlmType::AzureOpenAI => {
            let key = required_key(api_key, "Azure OpenAI API key is required: KEY 1 or KEY 2 from the resource's Keys and Endpoint page in the Azure portal.")?;
            headers.insert(HeaderName::from_static("api-key"), key_header(key)?);
        }
        LlmType::Anthropic => {
            let key = required_key(api_key, "Anthropic API key is required")?;
            headers.insert(HeaderName::from_static("x-api-key"), key_header(key)?);
            headers.insert(
                HeaderName::from_static("anthropic-version"),
                HeaderValue::from_static(DEFAULT_ANTHROPIC_VERSION),
            );
        }
        // Node sends an OpenAI-compatible server its key only when one is
        // set (a keyless vLLM refuses an empty bearer token), and Ollama,
        // keyless by design, none at all.
        LlmType::OpenAICompatible => {
            if let Some(key) = api_key {
                headers.insert(
                    http::header::AUTHORIZATION,
                    key_header(&format!("Bearer {key}"))?,
                );
            }
        }
        LlmType::Ollama => {}
    }

    Ok(headers)
}

fn required_key<'a>(api_key: Option<&'a str>, missing: &str) -> Result<&'a str, LlmError> {
    api_key.ok_or_else(|| LlmError::InvalidConfig(missing.to_string()))
}

fn key_header(value: &str) -> Result<HeaderValue, LlmError> {
    HeaderValue::from_str(value)
        .map_err(|_| LlmError::InvalidConfig("invalid API key header value".to_string()))
}

/// Builds the JSON request body for `request.llm_provider_config.llm_type` applying `adaptation`.
pub fn build_provider_request_body(
    request: &LLMCompletionRequest,
    model: &str,
    adaptation: &RequestAdaptation,
) -> Value {
    match request.llm_provider_config.llm_type {
        LlmType::Anthropic => build_anthropic_request_body(request, model, adaptation),
        LlmType::Ollama => build_ollama_request_body(request, model, adaptation),
        LlmType::OpenAI
        | LlmType::AzureOpenAI
        | LlmType::Groq
        | LlmType::Mistral
        | LlmType::OpenAICompatible => build_openai_request_body(request, model, adaptation),
    }
}

/// Node's `PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST`: the only Additional
/// Parameters sent for a provider whose request parameters are protected.
const PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST: [&str; 24] = [
    "frequency_penalty",
    "length_penalty",
    "logit_bias",
    "logprobs",
    "max_completion_tokens",
    "min_p",
    "min_tokens",
    "output_config",
    "presence_penalty",
    "random_seed",
    "reasoning_effort",
    "repetition_penalty",
    "response_format",
    "safe_prompt",
    "seed",
    "stop",
    "stop_sequences",
    "stream",
    "stream_options",
    "thinking",
    "top_k",
    "top_logprobs",
    "top_p",
    "verbosity",
];

/// Node's `LLMService.THINKING_ROOM_TOKENS`: the output budget added on the
/// OpenAI wire for a model known to reason.
pub const THINKING_ROOM_TOKENS: u32 = 8_192;

/// Node's `toOpenAIMessages`.
fn to_openai_messages(messages: &[LLMMessage]) -> Value {
    let messages = messages.iter().map(|m| match (m.role, &m.tool_calls) {
        (MessageRole::Assistant, Some(calls)) if !calls.is_empty() => json!({
            "role": "assistant",
            "content": if m.content.is_empty() { Value::Null } else { Value::String(m.content.clone()) },
            "tool_calls": calls.iter().map(|c| json!({
                "id": c.id,
                "type": "function",
                "function": {
                    "name": c.name,
                    "arguments": Value::Object(c.arguments.clone()).to_string()
                }
            })).collect::<Vec<Value>>(),
        }),
        (MessageRole::Tool, _) => json!({
            "role": "tool",
            "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
            "content": m.content,
        }),
        _ => json!({ "role": m.role, "content": m.content }),
    });
    Value::Array(messages.collect())
}

/// Node's `buildOpenAIRequestBody`. A protected provider's Additional
/// Parameters are only those on the allowlist, which holds none of the
/// fields Node then deletes (tools, tool_choice, functions, function_call,
/// parallel_tool_calls, best_of) or sets again (model, messages,
/// temperature), so those steps are left out.
fn build_openai_request_body(
    request: &LLMCompletionRequest,
    model: &str,
    adaptation: &RequestAdaptation,
) -> Value {
    let max_tokens = request.max_tokens.filter(|n| *n > 0);
    let mut data = Map::new();
    data.insert("model".to_string(), Value::String(model.to_string()));
    data.insert(
        "messages".to_string(),
        to_openai_messages(&request.messages),
    );
    data.insert(
        "temperature".to_string(),
        json!(request.temperature.unwrap_or(0.7)),
    );
    if let Some(n) = max_tokens {
        data.insert("max_tokens".to_string(), json!(n));
    }
    if let Some(tools) = request.tools.as_ref().filter(|t| !t.is_empty()) {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema
                    }
                })
            })
            .collect();
        data.insert("tools".to_string(), Value::Array(tools));
    }
    for (key, value) in request.additional_params.iter().flatten() {
        if !request.protect_request_parameters
            || PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST.contains(&key.as_str())
        {
            data.insert(key.clone(), value.clone());
        }
    }

    if request.protect_request_parameters {
        let stream = data.get("stream") == Some(&Value::Bool(true));
        data.insert("stream".to_string(), Value::Bool(stream));
        data.insert("n".to_string(), json!(1));
        if let Some(n) = max_tokens.filter(|_| data.contains_key("max_completion_tokens")) {
            data.insert("max_completion_tokens".to_string(), json!(n));
            data.remove("max_tokens");
        }
    }

    if request.llm_provider_config.llm_type == LlmType::OpenAI
        && !data.contains_key("prompt_cache_key")
    {
        if let Some(key) = request.prompt_cache_key.as_ref().filter(|k| !k.is_empty()) {
            data.insert("prompt_cache_key".to_string(), Value::String(key.clone()));
        }
    }
    if data.get("stream") == Some(&Value::Bool(true)) && !data.contains_key("stream_options") {
        data.insert(
            "stream_options".to_string(),
            json!({ "include_usage": true }),
        );
    }
    if data.contains_key("max_completion_tokens") {
        data.remove("max_tokens");
    }

    // Node's getOpenAIThinkingRoom: room for a model known to reason, unless
    // reasoning is turned off or the operator set the token limit.
    let operator_sets_token_limit = !request.protect_request_parameters
        && request.additional_params.as_ref().is_some_and(|params| {
            params.contains_key("max_tokens") || params.contains_key("max_completion_tokens")
        });
    let reasoning_off = data.get("reasoning_effort") == Some(&json!("none"))
        || data.get("enable_thinking") == Some(&Value::Bool(false));
    if let Some(n) = max_tokens {
        if adaptation.reserves_thinking_room && !reasoning_off && !operator_sets_token_limit {
            let key = if data.contains_key("max_completion_tokens") {
                "max_completion_tokens"
            } else {
                "max_tokens"
            };
            data.insert(
                key.to_string(),
                json!(n.saturating_add(THINKING_ROOM_TOKENS)),
            );
        }
    }

    apply_request_adaptation(&mut data, adaptation);
    Value::Object(data)
}

/// Node's `applyRequestAdaptation`: the token limit under the name the
/// model takes (`??` passes over null), and the parameters it rejects left
/// out.
fn apply_request_adaptation(data: &mut Map<String, Value>, adaptation: &RequestAdaptation) {
    let rename = match adaptation.token_limit_param {
        TokenLimitParam::MaxCompletionTokens => Some(("max_tokens", "max_completion_tokens")),
        TokenLimitParam::MaxTokens => Some(("max_completion_tokens", "max_tokens")),
        TokenLimitParam::Default => None,
    };
    if let Some((from, to)) = rename {
        if let Some(limit) = data.remove(from).filter(|limit| !limit.is_null()) {
            data.insert(to.to_string(), limit);
        }
    }
    for param in &adaptation.unsupported_params {
        data.remove(param);
    }
}

/// Node's `ANTHROPIC_RESERVED_REQUEST_KEYS`: Additional Parameters never
/// sent on the Anthropic wire.
const ANTHROPIC_RESERVED_REQUEST_KEYS: [&str; 6] = [
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "stream",
];

/// Node's `ANTHROPIC_DEFAULT_MAX_TOKENS`: Anthropic requires a cap.
const ANTHROPIC_DEFAULT_MAX_TOKENS: u32 = 4_096;

/// A turn on the Anthropic wire, its content text or blocks.
struct AnthropicTurn {
    role: MessageRole,
    content: AnthropicContent,
}

enum AnthropicContent {
    Text(String),
    Blocks(Vec<Value>),
}

/// Node's `toAnthropicMessages`: system turns hoisted, a tool result
/// joined to the user turn of results before it, an assistant turn with
/// nothing to say left out, and turns of one role in a row merged.
fn to_anthropic_messages(messages: &[LLMMessage]) -> Vec<AnthropicTurn> {
    let mut turns: Vec<AnthropicTurn> = Vec::new();
    for m in messages {
        match (m.role, &m.tool_calls) {
            (MessageRole::System, _) => {}
            (MessageRole::Assistant, Some(calls)) if !calls.is_empty() => {
                let text =
                    (!m.content.is_empty()).then(|| json!({ "type": "text", "text": m.content }));
                let blocks = text.into_iter().chain(calls.iter().map(|c| {
                    json!({ "type": "tool_use", "id": c.id, "name": c.name, "input": c.arguments })
                }));
                turns.push(AnthropicTurn {
                    role: MessageRole::Assistant,
                    content: AnthropicContent::Blocks(blocks.collect()),
                });
            }
            (MessageRole::Tool, _) => {
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                    "content": m.content,
                });
                match turns.last_mut() {
                    Some(AnthropicTurn {
                        role: MessageRole::User,
                        content: AnthropicContent::Blocks(blocks),
                    }) => blocks.push(block),
                    _ => turns.push(AnthropicTurn {
                        role: MessageRole::User,
                        content: AnthropicContent::Blocks(vec![block]),
                    }),
                }
            }
            (MessageRole::Assistant, _) if m.content.trim_matches(is_js_white_space).is_empty() => {
            }
            (role, _) => match turns.last_mut().filter(|last| last.role == role) {
                Some(AnthropicTurn {
                    content: AnthropicContent::Text(text),
                    ..
                }) => {
                    text.push_str("\n\n");
                    text.push_str(&m.content);
                }
                Some(AnthropicTurn {
                    content: AnthropicContent::Blocks(blocks),
                    ..
                }) => blocks.push(json!({ "type": "text", "text": m.content })),
                None => turns.push(AnthropicTurn {
                    role,
                    content: AnthropicContent::Text(m.content.clone()),
                }),
            },
        }
    }
    turns
}

/// Node's `canCarryAnthropicCacheControl`, for the blocks made here: text
/// and tool results with something in them, and tool calls.
fn can_carry_anthropic_cache_control(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("text") => block["text"].as_str(),
        Some("tool_result") => block["content"].as_str(),
        _ => return true,
    }
    .is_some_and(|text| !text.trim_matches(is_js_white_space).is_empty())
}

/// Node's `markLastCacheableAnthropicBlock`.
fn mark_last_cacheable_anthropic_block(turn: &mut AnthropicTurn) {
    match &mut turn.content {
        AnthropicContent::Text(text) => {
            if !text.trim_matches(is_js_white_space).is_empty() {
                turn.content = AnthropicContent::Blocks(vec![json!({
                    "type": "text",
                    "text": text,
                    "cache_control": { "type": "ephemeral" },
                })]);
            }
        }
        AnthropicContent::Blocks(blocks) => {
            if let Some(Value::Object(block)) = blocks
                .iter_mut()
                .rev()
                .find(|block| can_carry_anthropic_cache_control(block))
            {
                block.insert("cache_control".to_string(), json!({ "type": "ephemeral" }));
            }
        }
    }
}

/// Node's `markAnthropicConversationForCache`: the last turn, and the user
/// turn before the last assistant turn, where the previous call's
/// conversation ended. The system prompt and the tools take at most two of
/// Anthropic's four breakpoints, so the conversation always has its two.
fn mark_anthropic_conversation_for_cache(turns: &mut [AnthropicTurn]) {
    let Some(last) = turns.len().checked_sub(1) else {
        return;
    };
    let entry = turns
        .iter()
        .rposition(|turn| turn.role == MessageRole::Assistant)
        .and_then(|assistant| {
            turns[..assistant]
                .iter()
                .rposition(|turn| turn.role == MessageRole::User)
        });
    for index in std::iter::once(last).chain(entry) {
        mark_last_cacheable_anthropic_block(&mut turns[index]);
    }
}

/// Node's `getAnthropicThinkingRoom`: none when thinking is off, the
/// operator's budget when it is above the room, else the room, for a model
/// known to think or a request that asks it to.
fn anthropic_thinking_room(data: &Map<String, Value>, adaptation: &RequestAdaptation) -> u64 {
    let thinking = data.get("thinking").filter(|t| t.is_object());
    let thinking_type = thinking.and_then(|t| t.get("type")).and_then(Value::as_str);
    let room = u64::from(THINKING_ROOM_TOKENS);
    match thinking_type {
        Some("disabled" | "between_tools") => 0,
        Some("enabled") => thinking
            .and_then(|t| t.get("budget_tokens"))
            .and_then(Value::as_u64)
            .filter(|budget| *budget > room)
            .unwrap_or(room),
        Some("adaptive") => room,
        _ if adaptation.reserves_thinking_room => room,
        _ => 0,
    }
}

/// Node's `buildAnthropicRequestBody`.
fn build_anthropic_request_body(
    request: &LLMCompletionRequest,
    model: &str,
    adaptation: &RequestAdaptation,
) -> Value {
    let caches_prefix = adaptation.anthropic_prompt_cache != AnthropicPromptCache::Off;
    let ephemeral = json!({ "type": "ephemeral" });
    let mut turns = to_anthropic_messages(&request.messages);
    let mut data = Map::new();
    data.insert("model".to_string(), Value::String(model.to_string()));
    data.insert(
        "temperature".to_string(),
        json!(request.temperature.unwrap_or(0.7)),
    );

    // Node sends the last system turn, when it says something.
    if let Some(system) = request
        .messages
        .iter()
        .rev()
        .find(|m| m.role == MessageRole::System)
        .filter(|m| !m.content.is_empty())
    {
        let mut block = json!({ "type": "text", "text": system.content });
        if caches_prefix {
            block["cache_control"] = ephemeral.clone();
        }
        data.insert("system".to_string(), json!([block]));
    }

    let tools = request.tools.as_ref().filter(|t| !t.is_empty());
    if let Some(tools) = tools {
        let mut tools: Vec<Value> = tools
            .iter()
            .map(|t| json!({ "name": t.name, "description": t.description, "input_schema": t.input_schema }))
            .collect();
        if let Some(last) = tools.last_mut().filter(|_| caches_prefix) {
            last["cache_control"] = ephemeral.clone();
        }
        data.insert("tools".to_string(), Value::Array(tools));
    }

    let applied: Map<String, Value> = request
        .additional_params
        .iter()
        .flatten()
        .filter(|(key, _)| {
            !ANTHROPIC_RESERVED_REQUEST_KEYS.contains(&key.as_str())
                && (!request.protect_request_parameters
                    || PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST.contains(&key.as_str()))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    data.extend(applied.clone());

    if adaptation.anthropic_prompt_cache == AnthropicPromptCache::Conversation
        && tools.is_some()
        && !data.contains_key("cache_control")
    {
        mark_anthropic_conversation_for_cache(&mut turns);
    }
    if !caches_prefix {
        data.remove("cache_control");
    }
    for param in &adaptation.unsupported_params {
        data.remove(param);
    }
    if data.contains_key("temperature") && data.contains_key("top_p") {
        if request.protect_request_parameters {
            data.remove("top_p");
        } else if !applied.contains_key("temperature") {
            data.remove("temperature");
        }
    }

    let operator_sets_max_tokens =
        !request.protect_request_parameters && applied.contains_key("max_tokens");
    if !operator_sets_max_tokens {
        let cap = request
            .max_tokens
            .filter(|n| *n > 0)
            .unwrap_or(ANTHROPIC_DEFAULT_MAX_TOKENS);
        let max_tokens = u64::from(cap).saturating_add(anthropic_thinking_room(&data, adaptation));
        data.insert("max_tokens".to_string(), json!(max_tokens));
    }

    let messages: Vec<Value> = turns
        .into_iter()
        .map(|turn| {
            let content = match turn.content {
                AnthropicContent::Text(text) => Value::String(text),
                AnthropicContent::Blocks(blocks) => Value::Array(blocks),
            };
            json!({ "role": turn.role, "content": content })
        })
        .collect();
    data.insert("messages".to_string(), Value::Array(messages));
    Value::Object(data)
}

/// Node's `OLLAMA_RESERVED_REQUEST_KEYS`: Additional Parameters never sent
/// to Ollama (its `options` are merged into the body's own).
const OLLAMA_RESERVED_REQUEST_KEYS: [&str; 5] = ["model", "messages", "tools", "stream", "options"];

/// Node's Ollama request body (`getOllamaCompletion`). Node takes no
/// parameter out for Ollama on a 400, so the adaptation only gives room
/// for thinking.
fn build_ollama_request_body(
    request: &LLMCompletionRequest,
    model: &str,
    adaptation: &RequestAdaptation,
) -> Value {
    let max_tokens = request.max_tokens.filter(|n| *n > 0);
    let temperature = json!(request.temperature.unwrap_or(0.7));
    let messages: Vec<Value> = request
        .messages
        .iter()
        .map(|m| match &m.tool_calls {
            Some(calls) if m.role == MessageRole::Assistant && !calls.is_empty() => json!({
                "role": "assistant",
                "content": m.content,
                "tool_calls": calls
                    .iter()
                    .map(|c| json!({ "function": { "name": c.name, "arguments": c.arguments } }))
                    .collect::<Vec<Value>>(),
            }),
            _ => json!({ "role": m.role, "content": m.content }),
        })
        .collect();
    let mut options = Map::new();
    options.insert("temperature".to_string(), temperature.clone());
    if let Some(n) = max_tokens {
        options.insert("num_predict".to_string(), json!(n));
    }
    let mut data = Map::new();
    data.insert("model".to_string(), Value::String(model.to_string()));
    data.insert("messages".to_string(), Value::Array(messages));
    data.insert("stream".to_string(), Value::Bool(false));
    if let Some(tools) = request.tools.as_ref().filter(|t| !t.is_empty()) {
        let tools: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.input_schema
                    }
                })
            })
            .collect();
        data.insert("tools".to_string(), Value::Array(tools));
    }

    let params = request.additional_params.as_ref();
    for (key, value) in params.into_iter().flatten() {
        if !OLLAMA_RESERVED_REQUEST_KEYS.contains(&key.as_str())
            && (!request.protect_request_parameters
                || PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST.contains(&key.as_str()))
        {
            data.insert(key.clone(), value.clone());
        }
    }
    // The operator's options are merged in whole; a protected provider's
    // temperature and cap are the caller's.
    let operator_options = params
        .and_then(|params| params.get("options"))
        .and_then(Value::as_object);
    let mut operator_sets_num_predict = false;
    if let Some(operator_options) = operator_options {
        operator_sets_num_predict =
            !request.protect_request_parameters && operator_options.contains_key("num_predict");
        options.extend(operator_options.clone());
        if request.protect_request_parameters {
            options.insert("temperature".to_string(), temperature);
            if let Some(n) = max_tokens {
                options.insert("num_predict".to_string(), json!(n));
            }
        }
    }
    if let Some(n) = max_tokens {
        if !operator_sets_num_predict
            && adaptation.reserves_thinking_room
            && data.get("think") != Some(&Value::Bool(false))
        {
            options.insert(
                "num_predict".to_string(),
                json!(n.saturating_add(THINKING_ROOM_TOKENS)),
            );
        }
    }
    data.insert("options".to_string(), Value::Object(options));
    Value::Object(data)
}

/// Node's `REASONING_WITHOUT_ANSWER_ERROR`: the reply was only its reasoning.
pub const REASONING_WITHOUT_ANSWER_ERROR: &str = "The model stopped without an answer: its reply was only its reasoning. Try again, or choose another model for this LLM provider.";

/// What a provider answered, before its text is read for reasoning.
struct ProviderAnswer {
    text: String,
    /// Reasoning the provider sent apart from the text, in order.
    separate_reasoning: Vec<String>,
    had_separate_reasoning: bool,
    tool_calls: Option<Vec<LLMToolCall>>,
    stop_reason: StopReason,
    usage: Option<LLMUsage>,
}

/// Node's `toAnswer`: the text read for reasoning, and a stop that is only
/// reasoning (no answer, no tool call) refused.
fn to_answer(model_name: &str, answer: ProviderAnswer) -> Result<LLMCompletionResponse, LlmError> {
    let reading = ModelReasoning::read(&answer.text);
    let had_reasoning = reading.had_reasoning || answer.had_separate_reasoning;
    if had_reasoning
        && answer.stop_reason == StopReason::Stop
        && reading.answer.trim_matches(is_js_white_space).is_empty()
        && answer.tool_calls.is_none()
    {
        return Err(LlmError::Unanswered(
            REASONING_WITHOUT_ANSWER_ERROR.to_string(),
        ));
    }
    let mut reasoning_parts = answer.separate_reasoning;
    if !reading.reasoning.is_empty() {
        reasoning_parts.push(reading.reasoning);
    }
    let reasoning = had_reasoning.then(|| LLMReplyReasoning {
        started_inside_reasoning: reading.closed_block_it_never_opened,
        text: join_reasoning(&reasoning_parts),
        ended_inside_reasoning: reading.ended_inside_reasoning,
    });
    Ok(LLMCompletionResponse {
        content: reading.answer,
        tool_calls: answer.tool_calls,
        stop_reason: Some(answer.stop_reason),
        usage: answer.usage,
        model_name: Some(model_name.to_string()),
        reasoning,
    })
}

/// Parses a raw HTTP response body from any of the 7 providers into `LLMCompletionResponse`.
///
/// The answer names the model that was asked for, as Node's does, not the
/// one the provider says answered.
pub fn parse_provider_response(
    llm_type: LlmType,
    requested_model: &str,
    body: &[u8],
    include_provider_error_details: bool,
) -> Result<LLMCompletionResponse, LlmError> {
    // Node's HTTP client reads the body as UTF-8 text, a bad byte as U+FFFD.
    let text = String::from_utf8_lossy(body);
    let answer = match llm_type {
        LlmType::Anthropic => parse_anthropic_response(&text),
        LlmType::Ollama => parse_ollama_response(&text),
        LlmType::OpenAI
        | LlmType::AzureOpenAI
        | LlmType::Groq
        | LlmType::Mistral
        | LlmType::OpenAICompatible => parse_openai_response(
            &provider_name(llm_type),
            &text,
            include_provider_error_details,
        ),
    }?;
    to_answer(requested_model, answer)
}

/// `LLMService.buildOpenAICompatibleModelsUrl`: where an OpenAI-compatible server
/// lists the models it serves (`.../v1/models`).
pub fn build_openai_compatible_models_url(base_url: &str) -> String {
    let (without_fragment, fragment) = match base_url.find('#') {
        Some(at) => (&base_url[..at], &base_url[at..]),
        None => (base_url, ""),
    };
    let (without_query, query) = match without_fragment.find('?') {
        Some(at) => (&without_fragment[..at], &without_fragment[at..]),
        None => (without_fragment, ""),
    };
    let (scheme, rest) = split_scheme(without_query).unwrap_or(("", without_query));
    let lowered = format!("{}{rest}", scheme.to_ascii_lowercase());
    let base = lowered.trim_end_matches('/');
    let has_path_after_host = !scheme.is_empty()
        && rest
            .find('/')
            .is_some_and(|slash| slash > 0 && slash + 1 < base.len() - scheme.len());
    let path = if ends_with_ignore_case(base, "/chat/completions") {
        format!("{}/models", &base[..base.len() - "/chat/completions".len()])
    } else if ends_with_ignore_case(base, "/models") {
        base.to_string()
    } else if has_path_after_host {
        format!("{base}/models")
    } else {
        format!("{base}/v1/models")
    };
    format!("{path}{query}{fragment}")
}

/// First non-embedding model name from an OpenAI-compatible `GET /models` payload
/// (`LLMService.getFirstListedModel`).
pub fn get_first_listed_model(list: &Value) -> Option<String> {
    let entries = match list {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("data")
            .and_then(Value::as_array)
            .or_else(|| map.get("models").and_then(Value::as_array))
            .map(Vec::as_slice)?,
        _ => return None,
    };
    let mut names: Vec<String> = Vec::new();
    for entry in entries {
        let candidate = match entry {
            Value::Object(map) => ["id", "name", "model"]
                .into_iter()
                .find_map(|key| map.get(key).and_then(Value::as_str)),
            Value::String(s) => Some(s.as_str()),
            _ => None,
        };
        if let Some(name) = candidate
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= MAX_SERVED_MODEL_NAME_LENGTH)
        {
            names.push(name.to_string());
        }
    }
    names
        .iter()
        .find(|name| !name.to_ascii_lowercase().contains("embed"))
        .or_else(|| names.first())
        .cloned()
}

/// Whether a resolved Azure OpenAI endpoint URL uses the `/openai/v1` API rather than
/// a legacy `/openai/deployments/<name>` URL.
pub fn azure_endpoint_uses_v1_api(endpoint_url: &str) -> bool {
    let parts = split_base_url(endpoint_url);
    let path = if ends_with_ignore_case(parts.path, "/chat/completions") {
        &parts.path[..parts.path.len() - "/chat/completions".len()]
    } else {
        parts.path
    }
    .trim_end_matches('/');
    ends_with_ignore_case(path, "/openai/v1")
}

/// Formats a byte limit matching Node's `ResponseTooLarge.formatSize` (`"16\u{00A0}MB"`,
/// `"64\u{00A0}KB"`, `"1.5\u{00A0}MB"`, `"10 bytes"`, `"1 byte"`).
pub fn format_response_size(bytes: usize) -> String {
    const UNITS: [(&str, usize); 3] = [
        ("GB", 1024 * 1024 * 1024),
        ("MB", 1024 * 1024),
        ("KB", 1024),
    ];
    for (unit, size) in UNITS {
        if bytes >= size {
            let tenths = ((bytes as f64 / size as f64) * 10.0).round() as u64;
            return if tenths.is_multiple_of(10) {
                format!("{}\u{00A0}{unit}", tenths / 10)
            } else {
                format!("{}.{}\u{00A0}{unit}", tenths / 10, tenths % 10)
            };
        }
    }
    if bytes == 1 {
        "1 byte".to_string()
    } else {
        format!("{bytes} bytes")
    }
}

/// Formats `ResponseTooLarge.getMessage(max_bytes, subject)`:
/// `"<subject> was larger than 16\u{00A0}MB, so it was not read."`
pub fn response_too_large_message(max_bytes: usize, subject: &str) -> String {
    format!(
        "{subject} was larger than {}, so it was not read.",
        format_response_size(max_bytes)
    )
}

/// Formats `LLMProviderAnswerTooLargeException` for `LlmError::AnswerTooLarge`'s Display:
/// `"<Provider> API request failed: the answer was larger than 16\u{00A0}MB, so it was not read."`
pub fn format_answer_too_large_error(llm_type: LlmType, max_bytes: usize) -> String {
    format_answer_too_large_display(Some(&provider_name(llm_type)), max_bytes)
}

fn format_answer_too_large_display(provider: Option<&str>, max_bytes: usize) -> String {
    let name = provider.unwrap_or("LLM provider");
    format!(
        "{name} API request failed: {}",
        response_too_large_message(max_bytes, "the answer")
    )
}

/// Formats Node's address-free EgressGuard refusal for `llm_type`
/// (`LLMService.toAddressFreeProviderError` + `EGRESS_REFUSAL_DESCRIPTIONS`).
pub fn format_egress_refusal(llm_type: LlmType, err: &SsrfError) -> String {
    let description = match err {
        SsrfError::InvalidUrl(_) | SsrfError::DisallowedProtocol(_) => {
            "the LLM provider base URL is not a valid http or https URL"
        }
        SsrfError::Blocked(_) => {
            "the LLM provider base URL points to an address OneUptime is not allowed to connect to"
        }
        SsrfError::ResolutionFailed(_) => "the LLM provider's host name could not be resolved",
    };
    format!(
        "{} API request failed: {description}.",
        provider_name(llm_type)
    )
}

/// Formats a timeout duration matching Node's `LLMService.formatTimeoutDuration`.
fn format_timeout_duration(timeout: Duration) -> String {
    let ms = timeout.as_millis();
    let seconds = ((ms as f64) / 1000.0).round() as u64;
    if seconds >= 1 {
        format!("{seconds} second{}", if seconds == 1 { "" } else { "s" })
    } else {
        format!("{ms} ms")
    }
}

/// Classifies a transport error before the provider answered into Node's exact
/// address-free description (`LLMService.describeTransportFailure`).
pub fn describe_transport_failure(raw_error: &str, timeout: Option<Duration>) -> String {
    let lower = raw_error.to_ascii_lowercase();
    let upper = raw_error.to_ascii_uppercase();

    // Hard per-attempt abort when an answer trickles past Response Timeout.
    if upper.contains("ERR_CANCELED")
        || lower.contains("canceled")
        || lower.contains("cancelled")
        || lower.contains("did not finish answering")
    {
        return match timeout {
            Some(d) => format!(
                "the LLM provider did not finish answering within {}",
                format_timeout_duration(d)
            ),
            None => "the LLM provider did not finish answering in time".to_string(),
        };
    }

    // Connection-level timeout (`ETIMEDOUT` / `ESOCKETTIMEDOUT`).
    if upper.contains("ETIMEDOUT")
        || upper.contains("ESOCKETTIMEDOUT")
        || lower.contains("connect timeout")
        || lower.contains("connection timed out")
    {
        return "the connection to the LLM provider timed out".to_string();
    }

    // Per-attempt response timeout (`ECONNABORTED`, reqwest timeout, etc.).
    if upper.contains("ECONNABORTED")
        || lower.contains("timeout of")
        || lower.contains("timed out")
        || lower.contains("timeout")
    {
        return match timeout {
            Some(d) => format!(
                "the LLM provider did not respond within {}",
                format_timeout_duration(d)
            ),
            None => "the LLM provider did not respond in time".to_string(),
        };
    }

    if upper.contains("ECONNREFUSED") || lower.contains("connection refused") {
        return "the LLM provider refused the connection".to_string();
    }

    if upper.contains("ECONNRESET")
        || upper.contains("EPIPE")
        || lower.contains("socket hang up")
        || lower.contains("connection reset")
        || lower.contains("broken pipe")
        || lower.contains("unexpected eof")
        || lower.contains("closed before message completed")
        || lower.contains("connection closed")
    {
        return "the LLM provider closed the connection before responding".to_string();
    }

    if upper.contains("ENOTFOUND")
        || upper.contains("EAI_AGAIN")
        || lower.contains("failed to lookup address")
        || lower.contains("dns error")
        || lower.contains("no such host")
        || lower.contains("could not resolve")
        || lower.contains("nul byte")
    {
        return "the LLM provider's host name could not be resolved".to_string();
    }

    if upper.contains("EHOSTUNREACH")
        || upper.contains("ENETUNREACH")
        || upper.contains("EADDRNOTAVAIL")
        || lower.contains("host is unreachable")
        || lower.contains("network is unreachable")
    {
        return "the LLM provider could not be reached over the network".to_string();
    }

    if upper.contains("CERT_")
        || upper.contains("ERR_TLS_")
        || upper.contains("ERR_SSL_")
        || upper.contains("EPROTO")
        || upper.contains("SELF_SIGNED")
        || upper.contains("UNABLE_TO_")
        || lower.contains("tls")
        || lower.contains("certificate")
        || lower.contains("handshake")
    {
        return "a secure connection to the LLM provider could not be established".to_string();
    }

    "the LLM provider could not be reached".to_string()
}

/// Formats a transport failure as Node's `LLMService.toAddressFreeProviderError`:
/// `"<Provider> API request failed: <description>."`
pub fn format_provider_transport_error(
    llm_type: LlmType,
    raw_error: &str,
    timeout: Option<Duration>,
) -> String {
    format!(
        "{} API request failed: {}.",
        provider_name(llm_type),
        describe_transport_failure(raw_error, timeout)
    )
}

/// Whether `messages` carries a user question (excluding Qwen-style wrapped tool responses),
/// matching `LLMService.hasUserQuery`.
fn has_user_query(messages: &[LLMMessage]) -> bool {
    messages.iter().any(|message| {
        if message.role != MessageRole::User {
            return false;
        }
        let content = message.content.trim();
        !(content.starts_with("<tool_response>") && content.ends_with("</tool_response>"))
    })
}

/// Formats a finite JSON number as JavaScript's `String(n)` writes it for whole values.
fn format_num_ctx(value: f64) -> String {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        (value as i64).to_string()
    } else {
        value.to_string()
    }
}

/// Node's `LLMService.describeContextWindowOverflow`: replaces a provider HTTP error when the
/// model server rejected the request because it overflowed the model's context window,
/// naming `OLLAMA_CONTEXT_LENGTH` and `num_ctx` in OneUptime's own words.
pub fn describe_context_window_overflow(
    llm_type: LlmType,
    messages: &[LLMMessage],
    additional_params: Option<&Map<String, Value>>,
    body: &[u8],
) -> Option<String> {
    let provider_error = {
        let extracted = provider_message_of(body, true);
        if extracted.is_empty() {
            String::from_utf8_lossy(body).into_owned()
        } else {
            extracted
        }
    };
    let lower = provider_error.to_ascii_lowercase();
    let is_ollama = llm_type == LlmType::Ollama;

    let symptom = if lower.contains("no user query found in messages") && has_user_query(messages) {
        let server = if is_ollama { "Ollama" } else { "the server" };
        format!(
            ", so {server} dropped the oldest messages, the question among them, and the model rejected the rest (\"no user query found in messages\")"
        )
    } else if lower.contains("prompt is longer than the context length") {
        " (\"the prompt is longer than the context length currently available to the model\")"
            .to_string()
    } else {
        return None;
    };

    let provider = provider_name(llm_type);
    if !is_ollama {
        return Some(format!(
            "{provider} API error: {CONTEXT_WINDOW_OVERFLOW_ERROR}{symptom}. If Ollama serves this model, set OLLAMA_CONTEXT_LENGTH on the Ollama server (its OpenAI-compatible API ignores num_ctx), or switch this provider to Ollama and set num_ctx in its Additional Parameters."
        ));
    }

    let configured_num_ctx = additional_params
        .and_then(|params| params.get("options"))
        .and_then(Value::as_object)
        .and_then(|options| options.get("num_ctx"))
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite());

    let default_target = format!("to {RECOMMENDED_OLLAMA_NUM_CTX} or more");
    let target = match configured_num_ctx {
        Some(n) if n >= RECOMMENDED_OLLAMA_NUM_CTX as f64 => {
            format!("above {}", format_num_ctx(n))
        }
        Some(n) => format!("{default_target} (it is {} now)", format_num_ctx(n)),
        None => default_target,
    };

    Some(format!(
        "{provider} API error: {CONTEXT_WINDOW_OVERFLOW_ERROR}{symptom}. Raise the context window: set \"num_ctx\" under \"options\" in this LLM provider's Additional Parameters {target}, or set OLLAMA_CONTEXT_LENGTH on the Ollama server."
    ))
}

/// Extracts `YYYY-MM-DD` or `YYYY-MM-DD-preview` from Azure's
/// `"enabled only for api version(s) <ver> and later"` phrase.
fn extract_azure_required_api_version(error_text: &str) -> Option<String> {
    let lower = error_text.to_ascii_lowercase();
    let needle = "enabled only for api version";
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(needle) {
        let mut cursor = search_from + rel + needle.len();
        if lower.as_bytes().get(cursor) == Some(&b's') {
            cursor += 1;
        }
        if lower.as_bytes().get(cursor) != Some(&b' ') {
            search_from = cursor;
            continue;
        }
        cursor += 1;
        let candidate = &lower[cursor..];
        let bytes = candidate.as_bytes();
        let is_dated = bytes.len() >= 10
            && bytes[0..4].iter().all(u8::is_ascii_digit)
            && bytes[4] == b'-'
            && bytes[5..7].iter().all(u8::is_ascii_digit)
            && bytes[7] == b'-'
            && bytes[8..10].iter().all(u8::is_ascii_digit);
        if is_dated {
            let ver_len = if candidate[10..].starts_with("-preview") {
                18
            } else {
                10
            };
            if candidate[ver_len..].starts_with(" and later") {
                return Some(error_text[cursor..cursor + ver_len].to_string());
            }
        }
        search_from = cursor;
    }
    None
}

/// Node's `LLMService.describeAzureOpenAIFailure`: actionable hint for common Azure OpenAI /
/// Microsoft Foundry HTTP failures.
pub fn describe_azure_openai_failure(
    status: u16,
    body: &[u8],
    uses_v1_api: bool,
    model_name: &str,
) -> Option<String> {
    let parsed = serde_json::from_slice::<Value>(body).ok();
    let error_code = parsed
        .as_ref()
        .and_then(|root| root.get("error"))
        .and_then(Value::as_object)
        .and_then(|err| err.get("code"))
        .and_then(|code| match code {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let mut error_text = provider_error_text(body);
    let msg = provider_message_of(body, true);
    if !msg.is_empty() && !error_text.contains(&msg) {
        if !error_text.is_empty() {
            error_text.push(' ');
        }
        error_text.push_str(&msg);
    }
    let lower = error_text.to_ascii_lowercase();

    if let Some(required_version) = extract_azure_required_api_version(&error_text) {
        return Some(format!(
            "This model needs api-version {required_version} or later. Use the resource's v1 API, which takes no api-version: set the Base URL to https://<resource>.openai.azure.com/openai/v1 and Model Name to the deployment's name. Or add ?api-version={required_version} to the Base URL."
        ));
    }

    const UNSUPPORTED_API_VERSION_PHRASES: [&str; 8] = [
        "api-version not supported",
        "api version not supported",
        "api-version is not supported",
        "api version is not supported",
        "unsupported api-version",
        "unsupported api version",
        "invalid api-version",
        "invalid api version",
    ];
    if UNSUPPORTED_API_VERSION_PHRASES
        .iter()
        .any(|phrase| lower.contains(phrase))
    {
        return Some(
            if uses_v1_api {
                "Azure's v1 API takes no dated api-version: remove api-version from the Base URL."
            } else {
                "Azure does not take the api-version this request asked for: remove api-version from the Base URL, or set the Base URL to the resource's v1 API (https://<resource>.openai.azure.com/openai/v1)."
            }
            .to_string(),
        );
    }

    if status == 401 {
        return Some(
            "Azure did not accept the API key. Copy KEY 1 or KEY 2 from the Keys and Endpoint page of the same resource the Base URL points to."
                .to_string(),
        );
    }

    if status == 403
        && (error_code == "AuthenticationTypeDisabled"
            || lower.contains("key based authentication is disabled"))
    {
        return Some(
            "Key-based authentication is turned off for this resource, and OneUptime signs in with the resource's API key. Turn key access back on for the resource (disableLocalAuth set to false)."
                .to_string(),
        );
    }

    if status == 403 {
        return Some(
            "Azure refused the request. If the resource's Networking settings allow only selected networks or private endpoints, OneUptime has to reach it from one of them."
                .to_string(),
        );
    }

    if status == 404
        && (matches!(
            error_code.as_str(),
            "DeploymentNotFound" | "model_not_found"
        ) || lower.contains("deployment for this resource does not exist"))
    {
        return Some(if uses_v1_api {
            format!(
                "This resource has no deployment named \"{model_name}\". Set Model Name to the deployment's name exactly as the Foundry portal shows it. A deployment created in the last few minutes may not be ready yet."
            )
        } else {
            "This resource has no deployment with the name in the Base URL (after /openai/deployments/). Check that name, or set the Base URL to the resource's v1 API (https://<resource>.openai.azure.com/openai/v1) and Model Name to the deployment's name."
                .to_string()
        });
    }

    if status == 404 {
        return Some(
            "Azure found nothing at this address. Set the Base URL to the resource's endpoint, such as https://<resource>.openai.azure.com/openai/v1."
                .to_string(),
        );
    }

    None
}

/// Checks `/^sk-ant-o[ar]t\d*-/i`.
fn is_anthropic_oauth_token(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("sk-ant-o") else {
        return false;
    };
    let rest = match rest.as_bytes() {
        [b'a' | b'r', b't', tail @ ..] => tail,
        _ => return false,
    };
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    rest.get(digits) == Some(&b'-')
}

/// Checks `/^sk-ant-admin\d*-/i`.
fn is_anthropic_admin_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("sk-ant-admin") else {
        return false;
    };
    let rest = rest.as_bytes();
    let digits = rest.iter().take_while(|b| b.is_ascii_digit()).count();
    rest.get(digits) == Some(&b'-')
}

/// Node's `LLMService.describeAnthropicFailure`: actionable hint when `api.anthropic.com`
/// rejects a Claude subscription OAuth token or Admin API key with HTTP 401/403.
pub fn describe_anthropic_failure(status: u16, api_key: &str, request_url: &str) -> Option<String> {
    if status != 401 && status != 403 {
        return None;
    }
    let parts = split_base_url(request_url);
    if !parts.host.eq_ignore_ascii_case(ANTHROPIC_OFFICIAL_HOST) {
        return None;
    }
    let key = api_key.trim();
    if is_anthropic_oauth_token(key) {
        return Some(format!(
            "Anthropic did not accept this token (HTTP {status}). Claude subscription OAuth tokens (such as from claude setup-token) are restricted by Anthropic to Claude Code and native Claude apps. Create an API key at console.anthropic.com under API Keys instead."
        ));
    }
    if is_anthropic_admin_key(key) {
        return Some(format!(
            "Anthropic did not accept this key (HTTP {status}). Anthropic Admin API keys cannot call the Messages API. Create an API key at console.anthropic.com under API Keys instead."
        ));
    }
    None
}

/// Node's hint when `Model Name` was empty and `GET <base>/models` answered with HTTP `status`.
pub fn describe_empty_model_name_models_list_hint(status: u16) -> String {
    format!(
        "Model Name is empty, so the server was asked which models it serves, and it answered HTTP {status}. Check the Base URL and the API Key, or type the name of a model it serves in Model Name."
    )
}

/// Node's `throwProviderHTTPError` message, without per-provider hints:
/// delegates to [`describe_provider_http_error_with_hint`] with `hint: None`.
pub fn describe_provider_http_error(
    llm_type: LlmType,
    body: &[u8],
    include_provider_error_details: bool,
) -> String {
    describe_provider_http_error_with_hint(llm_type, body, include_provider_error_details, None)
}

/// Node's `throwProviderHTTPError` message with an optional leading per-provider hint:
/// the provider's answer as JSON (a body that is no JSON as `{"data": ...}`, as Node's
/// client keeps it) where its errors may be shown. The details are scrubbed of internal
/// addresses and cut to 512 characters.
pub fn describe_provider_http_error_with_hint(
    llm_type: LlmType,
    body: &[u8],
    include_provider_error_details: bool,
    hint: Option<&str>,
) -> String {
    let provider = provider_name(llm_type);
    let hint = hint.map(str::trim).filter(|h| !h.is_empty());
    if !include_provider_error_details {
        return format!(
            "{provider} API request failed. {}",
            hint.unwrap_or("Review the provider configuration and try again.")
        );
    }
    let text = String::from_utf8_lossy(body);
    let details = if serde_json::from_str::<Value>(&text).is_ok() {
        compact_json(&text)
    } else {
        json!({ "data": text }).to_string()
    };
    let scrubbed = truncate_chars(&scrub_internal_addresses(&details), 512);
    match hint {
        Some(hint) => format!("{provider} API error: {hint} Details: {scrubbed}"),
        None => format!("{provider} API error: {scrubbed}"),
    }
}

/// JSON text without the white space between its tokens, as
/// `JSON.stringify(JSON.parse(text))` writes it, its keys kept in order.
fn compact_json(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for ch in text.chars() {
        if in_string {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            out.push(ch);
        } else if !ch.is_ascii_whitespace() {
            out.push(ch);
        }
    }
    out
}

/// The provider's name in Node's messages: its `LlmType`, Azure's spelled
/// "Azure OpenAI".
fn provider_name(llm_type: LlmType) -> String {
    match llm_type {
        LlmType::AzureOpenAI => "Azure OpenAI".to_string(),
        other => format!("{other:?}"),
    }
}

/// JavaScript's truthiness of a JSON value.
fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Node's `parseOpenAIResponse`; a body that is no JSON is read as a
/// streamed answer if it is one (`readOpenAIAnswerBody`), and an answer
/// without a choice is "No response from <provider>".
fn parse_openai_response(
    provider: &str,
    text: &str,
    include_provider_error_details: bool,
) -> Result<ProviderAnswer, LlmError> {
    let root = match serde_json::from_str::<Value>(text) {
        Ok(root) => root,
        Err(_) => match LLMStreamedAnswer::read(text) {
            Some(streamed) => {
                if let Some(err) = streamed.error_message {
                    // The provider's words (scrubbed) only where its errors
                    // may be shown.
                    let words: String = if include_provider_error_details {
                        js_substring(&scrub_internal_addresses(&err), 500)
                    } else {
                        String::new()
                    };
                    return Err(LlmError::Unanswered(
                        format!("{provider} sent an error in its streamed answer. {words}")
                            .trim_end_matches(is_js_white_space)
                            .to_string(),
                    ));
                }
                Value::Object(streamed.body)
            }
            None => Value::Null,
        },
    };

    let Some(choice) = root
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Err(LlmError::Unanswered(format!("No response from {provider}")));
    };
    // A choice or message that is no object reads as an empty one.
    let message = choice.get("message").unwrap_or(&Value::Null);

    let mut raw_content = String::new();
    let mut external_reasoning = Vec::new();
    let mut had_separate_reasoning = false;
    match message.get("content") {
        Some(Value::String(s)) => raw_content.push_str(s),
        Some(Value::Array(parts)) => {
            for part in parts {
                match part {
                    Value::String(text) => raw_content.push_str(text),
                    Value::Object(obj) => {
                        let ty = obj.get("type").and_then(Value::as_str).unwrap_or("");
                        if ty == "thinking" || ty == "reasoning" {
                            had_separate_reasoning = true;
                            let r = read_part_text(obj);
                            if !r.is_empty() {
                                external_reasoning.push(r);
                            }
                        } else if let Some(t) = obj.get("text").and_then(Value::as_str) {
                            raw_content.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }

    for key in ["reasoning_content", "reasoning"] {
        if let Some(r) = message
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.trim_matches(is_js_white_space).is_empty())
        {
            had_separate_reasoning = true;
            external_reasoning.push(r.to_string());
        }
    }

    let tool_calls = parse_openai_tool_calls(message.get("tool_calls"));
    // Node: cut off is "length"; otherwise any tool call makes it tool use.
    let stop_reason = if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
        StopReason::Length
    } else if tool_calls.is_some() {
        StopReason::ToolUse
    } else {
        StopReason::Stop
    };

    let usage = root.get("usage").and_then(Value::as_object).map(|u| {
        let prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
        let completion_tokens = u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_tokens = u
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| prompt_tokens.saturating_add(completion_tokens));
        let details = u.get("prompt_tokens_details");
        let cached_input_tokens = token_count(details.and_then(|d| d.get("cached_tokens")));
        let cache_creation_tokens = token_count(details.and_then(|d| d.get("cache_write_tokens")));
        LLMUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
            cached_input_tokens,
            cache_creation_tokens,
        }
    });
    // Node: reasoning tokens in the usage mean the model reasoned.
    let reasoning_tokens = token_count(
        root.get("usage")
            .and_then(|u| u.get("completion_tokens_details"))
            .and_then(|d| d.get("reasoning_tokens")),
    );

    Ok(ProviderAnswer {
        text: raw_content,
        had_separate_reasoning: had_separate_reasoning || reasoning_tokens.is_some(),
        separate_reasoning: external_reasoning,
        tool_calls,
        stop_reason,
        usage,
    })
}

/// Node's `readTokenCount`: a count above 0, rounded down; anything else is none.
fn token_count(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_f64)
        .filter(|count| *count > 0.0)
        .map(|count| count.floor() as u64)
}

/// Node's `parseOpenAIToolCalls`: every call kept, in order, one without an
/// id named by its place (`tool_call_<index>`).
fn parse_openai_tool_calls(raw: Option<&Value>) -> Option<Vec<LLMToolCall>> {
    let calls: Vec<LLMToolCall> = raw?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let function = item.get("function");
            let (arguments, arguments_parse_error) =
                parse_tool_arguments(function.and_then(|f| f.get("arguments")));
            LLMToolCall {
                id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map_or_else(|| format!("tool_call_{index}"), ToString::to_string),
                name: function
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                arguments,
                arguments_parse_error,
            }
        })
        .collect();
    (!calls.is_empty()).then_some(calls)
}

/// Node's `parseToolCallArguments`: missing or empty arguments are an empty
/// object, a parse error is kept instead of thrown. Arguments sent as an
/// object are read as they are (as Node's Ollama branch reads them); a JSON
/// value that is no object is refused, where Node passes it through.
pub fn parse_tool_arguments(raw: Option<&Value>) -> (Map<String, Value>, Option<String>) {
    const MALFORMED: &str = "Tool arguments were malformed JSON and could not be parsed.";
    const NOT_AN_OBJECT: &str = "Tool arguments were not a JSON object.";
    let parsed = match raw {
        None | Some(Value::Null) => return (Map::new(), None),
        Some(Value::String(text)) if text.is_empty() => return (Map::new(), None),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(value) => value,
            Err(_) => return (Map::new(), Some(MALFORMED.to_string())),
        },
        Some(other) => other.clone(),
    };
    match parsed {
        Value::Object(map) => (map, None),
        _ => (Map::new(), Some(NOT_AN_OBJECT.to_string())),
    }
}

/// Anthropic's stop reasons for an answer that was cut off.
const ANTHROPIC_TRUNCATED_STOP_REASONS: [&str; 2] = ["max_tokens", "model_context_window_exceeded"];

/// Node's `describeAnthropicRefusal`: the category is named when it looks
/// like one (`^[a-z][a-z_]{0,39}$`).
fn describe_anthropic_refusal(root: &Value) -> String {
    let category = root
        .get("stop_details")
        .and_then(|details| details.get("category"))
        .and_then(Value::as_str)
        .filter(|category| {
            let bytes = category.as_bytes();
            bytes.len() <= 40
                && bytes.first().is_some_and(u8::is_ascii_lowercase)
                && bytes.iter().all(|&b| b.is_ascii_lowercase() || b == b'_')
        })
        .map_or_else(String::new, |category| format!(" ({category})"));
    format!("Anthropic declined this request: the model's safety classifiers stopped it{category}. Rephrase the request, or choose a different Claude model for this provider.")
}

/// Node's `parseAnthropicResponse`; a body that is no JSON has no content.
fn parse_anthropic_response(text: &str) -> Result<ProviderAnswer, LlmError> {
    let root = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);

    let anthropic_stop_reason = root
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    if anthropic_stop_reason == "refusal" {
        return Err(LlmError::Unanswered(describe_anthropic_refusal(&root)));
    }

    // Node's getAnthropicContentBlocks: the blocks that are objects (an array
    // is one to JavaScript, with no type).
    let blocks: Vec<&Value> = root
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter(|block| block.is_object() || block.is_array())
                .collect()
        })
        .unwrap_or_default();
    let is_truncated = ANTHROPIC_TRUNCATED_STOP_REASONS.contains(&anthropic_stop_reason);
    if blocks.is_empty() && !is_truncated {
        return Err(LlmError::Unanswered(
            "No response from Anthropic".to_string(),
        ));
    }

    let mut content_parts = Vec::new();
    let mut thinking_parts = Vec::new();
    let mut tool_calls = Vec::new();
    let mut had_thinking = false;
    for block in blocks {
        match block.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = block.get("text").and_then(Value::as_str) {
                    content_parts.push(t.to_string());
                }
            }
            "thinking" => {
                had_thinking = true;
                if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                    thinking_parts.push(t.to_string());
                }
            }
            "redacted_thinking" => had_thinking = true,
            "tool_use" => tool_calls.push(LLMToolCall {
                id: block
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                name: block
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                arguments: block
                    .get("input")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
                arguments_parse_error: None,
            }),
            _ => {}
        }
    }

    let joined_text = content_parts.concat();
    if joined_text.is_empty() && tool_calls.is_empty() && !is_truncated {
        return Err(LlmError::Unanswered(
            "No text content in Anthropic response".to_string(),
        ));
    }
    let stop_reason = if anthropic_stop_reason == "tool_use" {
        StopReason::ToolUse
    } else if is_truncated {
        StopReason::Length
    } else {
        StopReason::Stop
    };

    // Anthropic reports input_tokens WITHOUT cached tokens — add cache_read + cache_creation back.
    let usage = root.get("usage").and_then(Value::as_object).map(|u| {
        let count = |key: &str| u.get(key).and_then(Value::as_u64).unwrap_or(0);
        let (base_in, cache_read, cache_create) = (
            count("input_tokens"),
            count("cache_read_input_tokens"),
            count("cache_creation_input_tokens"),
        );
        let prompt_tokens = base_in
            .saturating_add(cache_read)
            .saturating_add(cache_create);
        let completion_tokens = count("output_tokens");
        LLMUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.saturating_add(completion_tokens),
            cached_input_tokens: (cache_read > 0).then_some(cache_read),
            cache_creation_tokens: (cache_create > 0).then_some(cache_create),
        }
    });

    Ok(ProviderAnswer {
        text: joined_text,
        separate_reasoning: thinking_parts,
        had_separate_reasoning: had_thinking,
        tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
        stop_reason,
        usage,
    })
}

/// Node's Ollama branch: no message (or a body that is no JSON) is "No
/// response from Ollama"; a message that is no object reads as an empty one.
fn parse_ollama_response(text: &str) -> Result<ProviderAnswer, LlmError> {
    let root = serde_json::from_str::<Value>(text).unwrap_or(Value::Null);
    let message = root
        .get("message")
        .filter(|message| is_truthy(message))
        .ok_or_else(|| LlmError::Unanswered("No response from Ollama".to_string()))?;

    let raw_content = message.get("content").and_then(Value::as_str).unwrap_or("");
    let thinking: Vec<String> = message
        .get("thinking")
        .and_then(Value::as_str)
        .filter(|s| !s.trim_matches(is_js_white_space).is_empty())
        .map(ToString::to_string)
        .into_iter()
        .collect();

    let tool_calls = parse_ollama_tool_calls(message.get("tool_calls"));
    let stop_reason = match root.get("done_reason").and_then(Value::as_str) {
        Some("length" | "limit") => StopReason::Length,
        _ if tool_calls.is_some() => StopReason::ToolUse,
        _ => StopReason::Stop,
    };

    let prompt_tokens = root
        .get("prompt_eval_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion_tokens = root.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
    let usage = if prompt_tokens > 0 || completion_tokens > 0 {
        Some(LLMUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.saturating_add(completion_tokens),
            cached_input_tokens: None,
            cache_creation_tokens: None,
        })
    } else {
        None
    };

    Ok(ProviderAnswer {
        text: raw_content.to_string(),
        had_separate_reasoning: !thinking.is_empty(),
        separate_reasoning: thinking,
        tool_calls,
        stop_reason,
        usage,
    })
}

/// Node's Ollama branch: every call kept and named by its place
/// (`tool_call_<index>`), its arguments an object, JSON text, or else empty.
fn parse_ollama_tool_calls(raw: Option<&Value>) -> Option<Vec<LLMToolCall>> {
    let calls: Vec<LLMToolCall> = raw?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let function = item.get("function");
            let (arguments, arguments_parse_error) = match function.and_then(|f| f.get("arguments"))
            {
                Some(text @ Value::String(_)) => parse_tool_arguments(Some(text)),
                Some(Value::Object(map)) => (map.clone(), None),
                _ => (Map::new(), None),
            };
            LLMToolCall {
                id: format!("tool_call_{index}"),
                name: function
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                arguments,
                arguments_parse_error,
            }
        })
        .collect();
    (!calls.is_empty()).then_some(calls)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let end = s
        .char_indices()
        .nth(max_chars)
        .map_or(s.len(), |(idx, _)| idx);
    format!("{}...", &s[..end])
}

/// `text.substring(0, length)`: the first `length` UTF-16 code units, half a pair at the cut
/// being U+FFFD, as it is once sent.
pub(crate) fn js_substring(text: &str, length: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(length).collect();
    String::from_utf16_lossy(&units)
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn llm_provider_config_redacts_api_key_in_debug() {
        let cfg = LLMProviderConfig {
            llm_type: LlmType::OpenAI,
            api_key: Some("sk-live-secret-999".to_string()),
            base_url: Some("https://api.openai.com/v1".to_string()),
            model_name: Some("gpt-5.1".to_string()),
            is_global_provider: false,
            request_timeout_in_seconds: None,
            azure_api_version: None,
        };
        let printed = format!("{cfg:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("sk-live-secret-999"));
    }
}
