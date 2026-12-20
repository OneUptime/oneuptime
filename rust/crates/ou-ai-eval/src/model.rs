//! Direct pinned-model calling and production-worded judging (Node's `PinnedModel.ts` and
//! `EvalJudge.ts`).
//!
//! Calls `ou_ai::llm::LLMClient` directly with the operator's pinned provider/model/key — no
//! project is billed, no `LlmLog` row is written, and `include_provider_error_details` is always
//! `false` so prompt/telemetry text is never echoed in provider errors.

use std::net::IpAddr;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::agentic::LlmCompletionBackend;
use ou_ai::investigation_engine::{
    confidence_classification_messages, parse_confidence_classification_token,
    CONFIDENCE_CLASSIFICATION_MAX_TOKENS,
};
use ou_ai::investigation_grading::{
    grading_messages, parse_auto_grade, AutoGrade, GRADING_MAX_TOKENS,
};
use ou_ai::llm::{
    LLMClient, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMProviderConfig,
    LLMToolDefinition, LlmError, LlmType,
};
use ou_http_kit::AllowlistEntry;
use url::Url;

use crate::cli::llm_type_name;

/// Provider and model pinned from the command line and environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedModelOptions {
    /// Provider kind (`OpenAI`, `Anthropic`, `Ollama`, ...).
    pub llm_type: LlmType,
    /// Optional explicit model name; provider default when absent.
    pub model_name: Option<String>,
    /// Optional custom endpoint URL (required for Ollama, OpenAICompatible, AzureOpenAI).
    pub base_url: Option<String>,
    /// API key read strictly from the environment.
    pub api_key: Option<String>,
    /// Optional per-request timeout in seconds.
    pub request_timeout_in_seconds: Option<u64>,
}

impl PinnedModelOptions {
    /// Converts into an [`LLMProviderConfig`] for [`LLMClient::complete`].
    pub fn to_provider_config(&self) -> LLMProviderConfig {
        LLMProviderConfig {
            llm_type: self.llm_type,
            api_key: self.api_key.clone(),
            base_url: self.base_url.clone(),
            model_name: self.model_name.clone(),
            is_global_provider: true,
            request_timeout_in_seconds: self.request_timeout_in_seconds,
            azure_api_version: None,
        }
    }
}

/// Builds an [`LLMClient`] for CLI eval usage, explicitly allowlisting an operator-supplied
/// `--base-url` host (such as local Ollama / vLLM / mock test servers on loopback or private IPs).
pub fn build_eval_llm_client(options: &PinnedModelOptions) -> LLMClient {
    let mut client = LLMClient::new();
    if let Some(base_url) = options.base_url.as_deref() {
        if let Some(entry) = allowlist_entry_for_url(base_url) {
            client = client.with_extra_allowlist(vec![entry]);
        }
    }
    client
}

fn allowlist_entry_for_url(raw: &str) -> Option<AllowlistEntry> {
    let parsed = Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?.trim();
    if host.is_empty() {
        return None;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(match ip {
            IpAddr::V4(v4) => AllowlistEntry::Ipv4Cidr(u32::from(v4), 32),
            IpAddr::V6(v6) => AllowlistEntry::Ipv6Cidr(u128::from(v6), 128),
        });
    }
    Some(AllowlistEntry::ExactHost(bare.to_ascii_lowercase()))
}

/// One direct model completion backend pinned to a single [`PinnedModelOptions`].
#[derive(Debug)]
pub struct PinnedModelBackend {
    client: LLMClient,
    options: PinnedModelOptions,
}

impl PinnedModelBackend {
    /// Constructs a new pinned backend calling [`LLMClient::complete`] directly.
    pub fn new(options: PinnedModelOptions) -> Self {
        let client = build_eval_llm_client(&options);
        Self { client, options }
    }

    /// Returns the pinned options.
    pub fn options(&self) -> &PinnedModelOptions {
        &self.options
    }

    /// Executes a direct single completion call (for judging, Data Security, fast-model evals).
    pub async fn complete_messages(
        &self,
        messages: Vec<LLMMessage>,
        tools: Option<Vec<LLMToolDefinition>>,
        max_tokens: Option<u32>,
        temperature: Option<f64>,
        timeout_in_ms: Option<u64>,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let request = LLMCompletionRequest {
            messages,
            temperature,
            max_tokens,
            additional_params: None,
            tools,
            request_timeout_in_ms: timeout_in_ms,
            request_retries: None,
            protect_request_parameters: true,
            // Prompt holds telemetry or code: never echo provider error details.
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: self.options.to_provider_config(),
        };
        self.client.complete(&request).await
    }
}

#[async_trait]
impl LlmCompletionBackend for PinnedModelBackend {
    async fn complete(
        &self,
        request: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let mut pinned = request.clone();
        pinned.llm_provider_config = self.options.to_provider_config();
        pinned.include_provider_error_details = false;
        self.client.complete(&pinned).await
    }

    fn last_provider_name(&self) -> Option<String> {
        Some(llm_type_name(self.options.llm_type).to_string())
    }
}

/// Convenience helper for passing an `Arc<dyn LlmCompletionBackend>` directly into production
/// evaluators and [`EvalJudge`].
pub type EvalModelBackend = Arc<dyn LlmCompletionBackend>;

/// Builds a pinned [`EvalModelBackend`] from [`PinnedModelOptions`].
pub fn create_pinned_model(options: PinnedModelOptions) -> EvalModelBackend {
    Arc::new(PinnedModelBackend::new(options))
}

/// Production-worded judge for investigation root-cause grades and confidence classifications
/// (Node's `EvalJudge`).
#[derive(Debug)]
pub struct EvalJudge;

impl EvalJudge {
    /// Grades `analysis_markdown` against `root_cause` using production's exact
    /// [`ou_ai::investigation_grading::grading_messages`] and [`parse_auto_grade`].
    pub async fn grade(
        root_cause: &str,
        analysis_markdown: &str,
        model: &dyn LlmCompletionBackend,
        provider_config: &LLMProviderConfig,
    ) -> Result<Option<AutoGrade>, LlmError> {
        let root_cause = root_cause.trim();
        let analysis = analysis_markdown.trim();
        if root_cause.is_empty() || analysis.is_empty() {
            return Ok(None);
        }

        let request = LLMCompletionRequest {
            messages: grading_messages(root_cause, analysis),
            temperature: Some(0.0),
            max_tokens: Some(GRADING_MAX_TOKENS),
            additional_params: None,
            tools: None,
            request_timeout_in_ms: None,
            request_retries: None,
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: provider_config.clone(),
        };
        let reply = model.complete(&request).await?;
        Ok(parse_auto_grade(&reply.content))
    }

    /// Classifies `analysis_markdown` (`CODE_FIX`, `NO_CODE_FIX`, or `INCONCLUSIVE`) using
    /// production's exact [`confidence_classification_messages`] and
    /// [`parse_confidence_classification_token`].
    pub async fn classify(
        analysis_markdown: &str,
        model: &dyn LlmCompletionBackend,
        provider_config: &LLMProviderConfig,
    ) -> Result<Option<&'static str>, LlmError> {
        let analysis = analysis_markdown.trim();
        if analysis.is_empty() {
            return Ok(None);
        }

        let request = LLMCompletionRequest {
            messages: confidence_classification_messages(analysis),
            temperature: Some(0.0),
            max_tokens: Some(CONFIDENCE_CLASSIFICATION_MAX_TOKENS),
            additional_params: None,
            tools: None,
            request_timeout_in_ms: None,
            request_retries: None,
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: provider_config.clone(),
        };
        let reply = model.complete(&request).await?;
        Ok(parse_confidence_classification_token(&reply.content))
    }
}

/// Counts tokens from an [`LLMCompletionResponse`], preferring `usage.total_tokens` then
/// `prompt_tokens + completion_tokens`.
pub fn response_total_tokens(response: &LLMCompletionResponse) -> u64 {
    match &response.usage {
        Some(usage) => {
            if usage.total_tokens > 0 {
                usage.total_tokens
            } else {
                usage.prompt_tokens.saturating_add(usage.completion_tokens)
            }
        }
        None => 0,
    }
}
