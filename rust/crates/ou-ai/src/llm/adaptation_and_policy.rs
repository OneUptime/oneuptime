//! Per-endpoint request adaptation, SSRF guard, DNS lookup, retry policy, and served-model cache.

use super::*;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, TimeDelta, Utc};
use http::{HeaderMap, StatusCode};
use ou_http_kit::{AllowlistEntry, BoundedResponse, RetryConfig, SsrfPolicy};
use ou_runtime::job_places::WaitsOutside;
use ou_telemetry::llm_calls::{claude_model_version, ClaudeModelVersion};
use parking_lot::RwLock;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::provider_exchanges::{self, ExchangeAnswer, ExchangeCapture};
use crate::rejected_parameter;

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
pub(super) const ANTHROPIC_SAMPLING_PARAMETERS: [&str; 3] = ["temperature", "top_p", "top_k"];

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
pub(super) fn request_adaptation_for_openai_error(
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
pub(super) fn leaving_out(adaptation: &RequestAdaptation, param: &str) -> RequestAdaptation {
    let mut next = adaptation.clone();
    next.unsupported_params.insert(param.to_string());
    next
}

/// Whether `status` is a refusal of the request's fields: 400, or 422, which is how gateways
/// built on FastAPI refuse a field they do not know.
pub(super) fn refuses_fields(status: u16) -> bool {
    status == 400 || status == 422
}

/// The adaptation leaving out the droppable parameter a refusal's words say the model does not
/// accept (`getAdaptationDroppingRejectedParameter`). Only a parameter the refused request sent
/// can be the one refused.
pub(super) fn adaptation_dropping_rejected_parameter(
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
pub(super) fn adaptation_leaving_out_prompt_cache(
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
pub(super) fn has_cache_control_in_blocks(blocks: Option<&Value>) -> bool {
    blocks.and_then(Value::as_array).is_some_and(|blocks| {
        blocks.iter().any(|block| {
            block
                .as_object()
                .is_some_and(|block| block.contains_key("cache_control"))
        })
    })
}

/// Whether any block of any of `messages` carries a `cache_control` marker.
pub(super) fn has_cache_control_in_messages(messages: Option<&Value>) -> bool {
    messages.and_then(Value::as_array).is_some_and(|messages| {
        messages
            .iter()
            .any(|message| has_cache_control_in_blocks(message.get("content")))
    })
}

/// Whether an Anthropic answer has a thinking block in it (`hasAnthropicThinking`).
pub(super) fn has_anthropic_thinking(body: &[u8]) -> bool {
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
pub(super) fn provider_error_object(body: &[u8]) -> Option<Map<String, Value>> {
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
pub(super) fn stated_by(text: &str, answer: &Result<Value, serde_json::Error>) -> String {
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
pub(super) fn provider_message_of(body: &[u8], include_provider_error_details: bool) -> String {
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
pub(super) fn stated_message(text: &str) -> String {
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
pub(super) fn coerce_to_message(raw: &str) -> String {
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
pub(super) fn log_request_adaptation(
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
pub(super) fn is_reasoning_model_name(model: &str) -> bool {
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

/// Whether `version` is at least `major.minor`; a versionless id names no model that can be
/// placed (`ClaudeModels.isAtLeast`).
pub(super) fn claude_is_at_least(version: ClaudeModelVersion, major: u32, minor: u32) -> bool {
    version
        .major
        .is_some_and(|got| (got, version.minor) >= (major, minor))
}

/// Whether `model` is a Claude model that chooses its own sampling and refuses `temperature`,
/// `top_p` and `top_k` (`ClaudeModels.rejectsSamplingParameters`): Fable and Mythos, Opus from
/// 4.7, Sonnet and Haiku from 5.
pub(super) fn rejects_sampling_parameters(model: &str) -> bool {
    claude_model_version(model).is_some_and(|version| match version.family {
        "opus" => claude_is_at_least(version, 4, 7),
        "sonnet" | "haiku" => claude_is_at_least(version, 5, 0),
        _ => true,
    })
}

/// Whether `model` is a Claude model that thinks unless told not to
/// (`ClaudeModels.thinksByDefault`): Fable and Mythos, and Opus, Sonnet and Haiku from 5.
pub(super) fn thinks_by_default(model: &str) -> bool {
    claude_model_version(model).is_some_and(|version| match version.family {
        "opus" | "sonnet" | "haiku" => claude_is_at_least(version, 5, 0),
        _ => true,
    })
}

/// How long what an endpoint accepted is remembered (`ADAPTATION_CACHE_TTL_IN_MS`): what a
/// deployment accepts changes when its operator repoints or upgrades it.
pub const ADAPTATION_CACHE_TTL: Duration = Duration::from_secs(60 * 60);

/// How many endpoints' adaptations are remembered at most (Node's `MAX_ADAPTATION_CACHE_ENTRIES`
/// is 500, for the endpoints of all projects); the oldest is let go first.
pub const MAX_ADAPTATION_CACHE_ENTRIES: usize = 10_000;

/// What each provider endpoint and model was learned to accept, so only the first completion
/// pays for the discovery (`LLMService.requestAdaptationCache`): keyed by project, provider type,
/// Base URL as configured, and model name as written, for an hour, and at most
/// [`MAX_ADAPTATION_CACHE_ENTRIES`] of them, the oldest let go first.
///
/// By project, for what an endpoint refuses can lie in what it was sent: a project that has it
/// refuse a parameter, or think, changes what is sent for no other.
#[derive(Debug, Default)]
pub struct RequestAdaptationCache {
    pub(super) entries: RwLock<AdaptationEntries>,
}

#[derive(Debug, Default)]
pub(super) struct AdaptationEntries {
    pub(super) learned: HashMap<String, (RequestAdaptation, Instant)>,
    /// The keys in the order they were first remembered.
    pub(super) order: VecDeque<String>,
}

impl RequestAdaptationCache {
    /// Creates an empty adaptation cache.
    pub fn new() -> Self {
        Self::default()
    }

    pub(super) fn key(
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
    ) -> String {
        let project = project_id.map(|id| id.to_string()).unwrap_or_default();
        format!("{project}|{llm_type:?}|{base_url}|{model}")
    }

    /// What to send `model` at `base_url` first for a call of the project: what its calls learned
    /// within the hour, or what [`RequestAdaptation::for_model`] expects.
    pub fn get_or_init(
        &self,
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
    ) -> RequestAdaptation {
        self.get_or_init_at(project_id, llm_type, base_url, model, Instant::now())
    }

    /// [`get_or_init`](Self::get_or_init) at `now`.
    pub fn get_or_init_at(
        &self,
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        now: Instant,
    ) -> RequestAdaptation {
        let key = Self::key(project_id, llm_type, base_url, model);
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

    /// Remembers what a call of the project learned `model` at `base_url` to accept.
    pub fn store(
        &self,
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        adaptation: RequestAdaptation,
    ) {
        let now = Instant::now();
        self.store_at(project_id, llm_type, base_url, model, adaptation, now);
    }

    /// [`store`](Self::store) at `now`.
    pub fn store_at(
        &self,
        project_id: Option<Uuid>,
        llm_type: LlmType,
        base_url: &str,
        model: &str,
        adaptation: RequestAdaptation,
        now: Instant,
    ) {
        let key = Self::key(project_id, llm_type, base_url, model);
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

/// Builds the `SsrfPolicy` for an LLM provider call matching Node's `DataSourceEgressGuard`:
/// - `is_global_provider || !block_private_addresses`: permits RFC1918 / ULA / CGNAT private
///   networks (e.g. self-hosted Ollama / vLLM / LiteLLM or operator-configured ClusterIPs),
///   while STILL unconditionally blocking loopback (`127.0.0.0/8`, `::1`), link-local / cloud
///   metadata (`169.254.169.254`, `fe80::/10`), Kubernetes API service IP, and forbidden hosts.
/// - `!is_global_provider && block_private_addresses`: blocks ALL non-public CIDRs (multi-tenant
///   SaaS with `BILLING_ENABLED=true` or `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=true`).
///
/// Where private addresses are blocked, whoever writes a provider's address is not to learn which
/// names the server's own network has: such a name and one that does not exist are refused alike.
pub fn build_llm_ssrf_policy_for_deployment(
    is_global_provider: bool,
    block_private_addresses: bool,
    extra_allowlist: Vec<AllowlistEntry>,
) -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: is_global_provider || !block_private_addresses,
        allowlist: extra_allowlist,
        ..SsrfPolicy::egress(block_private_addresses)
    }
}

/// Builds the fail-closed `SsrfPolicy` for an LLM provider call (assuming
/// `block_private_addresses = true`, where only `is_global_provider == true` may reach private
/// networks). Deployment callers should prefer [`build_llm_ssrf_policy_for_deployment`].
#[cfg(any(test, feature = "testkit"))]
pub fn build_llm_ssrf_policy(
    is_global_provider: bool,
    extra_allowlist: Vec<AllowlistEntry>,
) -> SsrfPolicy {
    build_llm_ssrf_policy_for_deployment(is_global_provider, true, extra_allowlist)
}

/// Scrubs internal IP literals and cluster/local hostnames from provider error messages, each with
/// the URL it is in. One can stand anywhere in a word: in quotes, as JSON has it, or after the
/// name of a setting. What stands around it stays.
pub fn scrub_internal_addresses(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for word in message.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        let mut rest = word;
        while !rest.is_empty() {
            let mut end = (rest.find(|c: char| !is_in_an_address(c))).unwrap_or(rest.len());
            if holds_internal_address(&rest[..end]) {
                end = end_of_url(rest, end);
                let address = rest[..end].trim_end_matches(['.', ':', ',', ';', ')']);
                out.push_str("[redacted-address]");
                out.push_str(&rest[address.len()..end]);
            } else {
                out.push_str(&rest[..end]);
            }
            let after = end + length_of_break(&rest[end..]);
            out.push_str(&rest[end..after]);
            rest = &rest[after..];
        }
    }
    out
}

/// Whether `c` can be in an address, or in the URL it is in up to a query's values. Anything else
/// is a break between one and what stands next to it.
fn is_in_an_address(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._:/?#@[]%".contains(c)
}

/// The length of the break `text` begins with: a character, or what JSON writes for one (`\n`,
/// `\u0027`), whose letters are not the beginning of the address after it.
fn length_of_break(text: &str) -> usize {
    match text.as_bytes() {
        [b'\\', b'n' | b'r' | b't', ..] => 2,
        [b'\\', b'u', a, b, c, d, ..] if [a, b, c, d].iter().all(|c| c.is_ascii_hexdigit()) => 6,
        _ => text.chars().next().map_or(0, char::len_utf8),
    }
}

/// Where the URL ends that `word` begins with, whose host is before `end`. One with a path or a
/// query can go on after a break: `=` is one, and so is what JSON writes for `/` and `&`.
fn end_of_url(word: &str, end: usize) -> usize {
    let begun = &word[..end];
    let from_host = begun.split_once("://").map_or(begun, |(_, rest)| rest);
    if !from_host.contains(['/', '?', '#']) {
        return end;
    }
    let mut rest = &word[end..];
    loop {
        rest = rest.trim_start_matches(|c: char| is_in_an_address(c) || "=&+,;~!$*()".contains(c));
        let escaped = (rest.strip_prefix("\\/")).or_else(|| rest.strip_prefix("\\u0026"));
        let Some(more) = escaped else {
            return word.len() - rest.len();
        };
        rest = more;
    }
}

/// Whether an IP address, or the name of a host in a cluster or a private network, is in `text`:
/// alone, with a port, in a URL, or after something else (`ipv4:10.0.0.1`, `model/10.0.0.1`).
fn holds_internal_address(text: &str) -> bool {
    let is_ip = |text: &str| text.parse::<IpAddr>().is_ok();
    text.split(['/', '?', '#', '@', '[', ']', '%']).any(|part| {
        // An IPv6 address, which has colons of its own.
        is_ip(part)
            || is_ip(part.trim_end_matches(['.', ':']))
            || (part.split(':').map(|name| name.trim_end_matches('.')))
                .any(|name| is_ip(name) || is_internal_host(name))
    })
}

/// Whether `name` is one that only a cluster or a private network knows.
fn is_internal_host(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    // Not of the folder `.local`, which a path can have.
    let is_under = |domain: &str| (name.strip_suffix(domain)).is_some_and(|host| !host.is_empty());
    is_under(".internal")
        || is_under(".local")
        || is_under(".svc")
        || name.contains(".svc.cluster.")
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
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct StaticDnsLookup {
    pub(super) records: RwLock<HashMap<String, Vec<IpAddr>>>,
}

#[cfg(any(test, feature = "testkit"))]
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

#[cfg(any(test, feature = "testkit"))]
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
pub(super) const MIN_FULL_TIMEOUT_ATTEMPTS_WITHIN_DEADLINE: u32 = 3;

/// The least a `Retry-After` that is read waits (`DEFAULT_RETRY_AFTER_MIN_MS`): `0`, or a date
/// gone by, would spend every try at once.
pub(super) const MIN_RETRY_AFTER_MS: i64 = 1_000;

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
        tokio::time::sleep(delay).outside().await;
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
pub(super) fn retry_after_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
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

pub(super) const HTTP_DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

pub(super) const HTTP_LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

pub(super) const HTTP_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// An HTTP-date in one of RFC 9110's three shapes (section 5.6.7), case and spaces exactly as
/// written, as `RetryAfter.parseHttpDate` reads it: IMF-fixdate `Sun, 06 Nov 1994 08:49:37
/// GMT`, RFC 850 `Sunday, 06-Nov-94 08:49:37 GMT` (a two-digit year more than 50 years ahead
/// of `now` is the century before) or asctime `Sun Nov  6 08:49:37 1994`. (ou-cli carries the
/// same port, for the telemetry it sends.)
pub(super) fn parse_http_date(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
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
pub(super) fn digits(text: &str, count: usize) -> Option<u32> {
    if text.len() != count || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// A UTC date from its fields as written: `None` for a day the month does not have (never
/// the date it would roll over to) or a time past `23:59:60` (a leap second, which reads as
/// the next minute's first).
pub(super) fn http_utc_date(year: i32, month: &str, day: u32, time: &str) -> Option<DateTime<Utc>> {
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
pub(super) struct ProviderCall<'a> {
    pub(super) policy: &'a SsrfPolicy,
    pub(super) attempt: &'a RetryConfig,
    pub(super) method: http::Method,
    pub(super) endpoint: &'a str,
    pub(super) resolved_ips: &'a [IpAddr],
    pub(super) headers: &'a HeaderMap,
    pub(super) body: Option<Bytes>,
}

/// The model each OpenAI-compatible server listed first, by whose list it was
/// (`LLMService.servedModelCache`), the oldest let go first.
#[derive(Debug, Default)]
pub(super) struct ServedModelCache {
    /// Key, model and when it was learned, in the order the keys were first remembered.
    pub(super) entries: parking_lot::Mutex<VecDeque<(String, String, Instant)>>,
}

impl ServedModelCache {
    /// The model `key`'s server listed, while it is fresh.
    pub(super) fn get(&self, key: &str) -> Option<String> {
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
    pub(super) fn store(&self, key: String, model: String) {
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
    pub(super) fn forget(&self, key: &str) {
        self.entries.lock().retain(|(known, _, _)| known != key);
    }
}

/// Whose list a remembered model came from (`LLMService.getServedModelCacheKey`): the address
/// asked, the key it was asked with (a gateway can list each key's own models - only a hash of
/// the key is kept), and whether a global provider asked, which the egress guard lets reach
/// addresses a project's provider may not.
pub(super) fn served_model_cache_key(config: &LLMProviderConfig, models_url: &str) -> String {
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
pub(super) fn asks_server_for_model(config: &LLMProviderConfig) -> bool {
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
pub(super) fn report_exchange(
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
