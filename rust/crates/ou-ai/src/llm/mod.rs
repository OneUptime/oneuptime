//! Multi-provider LLM client, SSE stream reassembler, reasoning extractor,
//! per-endpoint adaptation to what a provider refused, and DNS-pinned SSRF egress guard.

mod adaptation_and_policy;
mod client;
mod reasoning_and_streaming;
mod request_builders;
mod response_parsing;

pub use adaptation_and_policy::*;
pub use client::*;
pub use reasoning_and_streaming::*;
pub use request_builders::*;
pub use response_parsing::*;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::time::Duration;
use thiserror::Error;
use uuid::Uuid;

/// Hard response body cap for any LLM provider answer (`16 MiB`).
pub const LLM_PROVIDER_MAX_ANSWER_BYTES: usize = 16 * 1024 * 1024;
/// What the values may take in memory that are read from JSON in an answer, which its text can hold
/// beside its own: as much as its own may ([`ou_http_kit::HttpClientError::TooManyValues`]).
pub(crate) const MAX_ANSWER_VALUES_MB: usize = 256;
/// Hard response body cap for an OpenAI-compatible `GET /models` response (`8 MiB`).
pub const LLM_PROVIDER_MAX_MODELS_LIST_BYTES: usize = 8 * 1024 * 1024;
/// Stable phrase leading a context-window overflow error (`LLMService.CONTEXT_WINDOW_OVERFLOW_ERROR`).
pub const CONTEXT_WINDOW_OVERFLOW_ERROR: &str =
    "the request is larger than the model's context window";
/// Recommended Ollama `num_ctx` value named in context-window overflow guidance
/// (`LLMService.RECOMMENDED_OLLAMA_NUM_CTX`).
pub const RECOMMENDED_OLLAMA_NUM_CTX: i64 = 65_536;
/// Official Anthropic API hostname checked before attaching non-Messages key hints.
pub(super) const ANTHROPIC_OFFICIAL_HOST: &str = "api.anthropic.com";
/// The longest model name taken from a server's `GET /models`, in characters
/// (`LLMService.MAX_SERVED_MODEL_NAME_LENGTH`): vLLM and llama.cpp name a model that they loaded
/// from disk by its path.
pub(super) const MAX_SERVED_MODEL_NAME_LENGTH: usize = 512;
/// How long the model an OpenAI-compatible server listed first stands in for a blank Model Name
/// before the server is asked again (`SERVED_MODEL_CACHE_TTL_IN_MS`): a server restarted with
/// another model is followed within minutes, and at once when a request to the old one fails.
pub(super) const SERVED_MODEL_TTL: Duration = Duration::from_secs(5 * 60);
/// The most servers whose model is remembered (`MAX_SERVED_MODEL_CACHE_ENTRIES`).
pub(super) const MAX_SERVED_MODELS: usize = 500;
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
pub(super) const DEFAULT_ANTHROPIC_VERSION: &str = "2023-06-01";
/// `LlmProviderEndpoint.AZURE_OPENAI_DEFAULT_API_VERSION`.
pub(super) const DEFAULT_AZURE_API_VERSION: &str = "2024-10-21";

/// Supported LLM provider backends (exact wire parity with `LlmType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LlmType {
    /// OpenAI Chat Completions API.
    OpenAI,
    /// Azure OpenAI and Microsoft Foundry deployments, Claude's among them
    /// ([`LLMProviderConfig::api_type`]).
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
    /// Where a provider of this type is sent without a Base URL of its own:
    /// Node's default, or the words Node refuses the provider in (Azure
    /// OpenAI, Ollama and OpenAI-compatible servers need one).
    pub(super) const fn base_url_default(self) -> Result<&'static str, &'static str> {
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
    /// `ANTHROPIC_DEFAULT_MODEL` and Ollama's `llama3.1`.
    ///
    /// For `OpenAICompatible`, [`client::fetch_openai_compatible_served_model`] asks the server
    /// (`GET /v1/models`) first when [`Self::asks_server_for_model`] applies; `"default"` is only
    /// the fallback name when no model-list request is made.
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
    /// Output stopped by the provider's content filter (`finish_reason=content_filter`).
    ContentFilter,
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
    /// The Response Timeout set on the provider, held between `10s` and `3600s`; none when it is
    /// not set, or 0.
    pub fn response_timeout(&self) -> Option<Duration> {
        let seconds = self
            .request_timeout_in_seconds
            .filter(|seconds| *seconds > 0)?;
        Some(Duration::from_secs(
            seconds.clamp(MIN_PROVIDER_TIMEOUT_SECS, MAX_PROVIDER_TIMEOUT_SECS),
        ))
    }

    /// The per-attempt HTTP timeout, as Node's `buildRequestPolicy` picks it: the request's own
    /// timeout as it is, else the provider's Response Timeout, else the provider kind's default.
    pub fn effective_timeout(&self, request_override_ms: Option<u64>) -> Duration {
        request_override_ms
            .map(Duration::from_millis)
            .or_else(|| self.response_timeout())
            .unwrap_or_else(|| Duration::from_secs(self.llm_type.default_timeout_secs()))
    }

    /// The type whose API this provider is asked over: its own, but Anthropic for Claude in
    /// Microsoft Foundry, which a provider of type Azure OpenAI / Microsoft Foundry names by the
    /// Base URL of an Anthropic API (`LLMService.getAzureOpenAICompletion`). Foundry serves
    /// Claude over no other.
    pub fn api_type(&self) -> LlmType {
        let base_url = self.base_url.as_deref().unwrap_or_default();
        if self.llm_type == LlmType::AzureOpenAI && is_anthropic_api_base_url(base_url) {
            LlmType::Anthropic
        } else {
            self.llm_type
        }
    }

    /// Resolves the model name, falling back to the default model of the API it is asked over.
    pub fn effective_model(&self) -> String {
        self.model_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.api_type().default_model())
            .to_string()
    }
}

/// Request sent to `LLMClient::complete`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LLMCompletionRequest {
    /// The project it is for, if it is for one: what its calls teach of an endpoint shapes its own
    /// calls alone ([`RequestAdaptationCache`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<Uuid>,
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

pub(super) fn default_include_error_details() -> bool {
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
    /// in these words. Or the server stopped before the answer came.
    #[error("{0}")]
    Unanswered(String),
    /// The same, where the provider counted what its answer took: the call is charged for it, and
    /// counts toward the project's daily limits, as any other.
    #[error("{message}")]
    UnusableAnswer {
        /// Why there is nothing to use, in Node's words.
        message: String,
        /// What the answer took.
        usage: LLMUsage,
    },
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
