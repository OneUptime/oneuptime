//! Provider response parsing, error diagnostics, and tool-call extraction.

use super::*;
use ou_config::TextRoom;
use ou_http_kit::{HttpClientError, SsrfError};
use serde_json::{json, Map, Value};
use std::time::Duration;

/// Node's `toAnswer`: the text read for reasoning, and a stop that is only
/// reasoning (no answer, no tool call) refused.
pub(super) fn to_answer(
    model_name: &str,
    answer: ProviderAnswer,
    usage: Option<LLMUsage>,
) -> Result<LLMCompletionResponse, LlmError> {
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
        usage,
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
    // A body that is no JSON has nothing in it.
    let root = || serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
    let (usage, answer) = match llm_type {
        LlmType::Anthropic => {
            let root = root();
            (anthropic_usage(&root), parse_anthropic_response(&root))
        }
        LlmType::Ollama => {
            let root = root();
            (ollama_usage(&root), parse_ollama_response(&root))
        }
        LlmType::OpenAI
        | LlmType::AzureOpenAI
        | LlmType::Groq
        | LlmType::Mistral
        | LlmType::OpenAICompatible => {
            let body = OpenAiBody::read(&text);
            let provider = provider_name(llm_type);
            let answer = parse_openai_response(&provider, &body, include_provider_error_details);
            (openai_usage(&body.root), answer)
        }
    };
    let answer = answer.and_then(|answer| to_answer(requested_model, answer, usage.clone()));
    answer.map_err(|refused| match (refused, usage) {
        (LlmError::Unanswered(message), Some(usage)) => LlmError::UnusableAnswer { message, usage },
        (refused, _) => refused,
    })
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

/// The name of an `entry` of a models list: the first of its `id`, `name` and `model` that can be
/// one (`LLMService.getListedModelName`).
fn listed_model_name(entry: &Value) -> Option<&str> {
    let is_usable =
        |name: &&str| !name.is_empty() && name.chars().count() <= MAX_SERVED_MODEL_NAME_LENGTH;
    match entry {
        Value::Object(map) => ["id", "name", "model"]
            .into_iter()
            .filter_map(|key| map.get(key).and_then(Value::as_str).map(str::trim))
            .find(is_usable),
        Value::String(name) => Some(name.trim()).filter(is_usable),
        _ => None,
    }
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
    let names: Vec<&str> = entries.iter().filter_map(listed_model_name).collect();
    names
        .iter()
        .find(|name| !name.to_ascii_lowercase().contains("embed"))
        .or_else(|| names.first())
        .map(|name| (*name).to_string())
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
#[cfg(any(test, feature = "testkit"))]
pub fn format_answer_too_large_error(llm_type: LlmType, max_bytes: usize) -> String {
    format_answer_too_large_display(Some(&provider_name(llm_type)), max_bytes)
}

pub(super) fn format_answer_too_large_display(provider: Option<&str>, max_bytes: usize) -> String {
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
        SsrfError::Unreachable => "the LLM provider could not be reached",
    };
    format!(
        "{} API request failed: {description}.",
        provider_name(llm_type)
    )
}

/// Formats a timeout duration matching Node's `LLMService.formatTimeoutDuration`.
pub(super) fn format_timeout_duration(timeout: Duration) -> String {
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
pub(super) fn has_user_query(messages: &[LLMMessage]) -> bool {
    messages.iter().any(|message| {
        if message.role != MessageRole::User {
            return false;
        }
        let content = message.content.trim();
        !(content.starts_with("<tool_response>") && content.ends_with("</tool_response>"))
    })
}

/// Formats a finite JSON number as JavaScript's `String(n)` writes it for whole values.
pub(super) fn format_num_ctx(value: f64) -> String {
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
pub(super) fn extract_azure_required_api_version(error_text: &str) -> Option<String> {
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

/// How Azure refused a request: its error's code, and all it said.
struct AzureRefusal {
    code: String,
    text: String,
}

impl AzureRefusal {
    fn read(body: &[u8]) -> Self {
        let parsed = serde_json::from_slice::<Value>(body).ok();
        let code = parsed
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
        let mut text = provider_error_text(body);
        let msg = provider_message_of(body, true);
        if !msg.is_empty() && !text.contains(&msg) {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&msg);
        }
        Self { code, text }
    }

    /// Whether the resource is said to have no deployment of the name it was asked for.
    fn is_missing_deployment(&self) -> bool {
        matches!(self.code.as_str(), "DeploymentNotFound" | "model_not_found")
            || self
                .text
                .to_ascii_lowercase()
                .contains("deployment for this resource does not exist")
    }
}

/// The hint for a failure of Claude in Microsoft Foundry. The key, the network rules and the
/// deployments are the resource's, as OpenAI's models have them; the address is its Anthropic
/// API's, and takes no api-version.
pub(super) fn describe_foundry_claude_failure(
    status: u16,
    body: &[u8],
    model_name: &str,
) -> Option<String> {
    match status {
        404 if !AzureRefusal::read(body).is_missing_deployment() => Some(format!(
            "This resource has no deployment named \"{model_name}\", or the Base URL is not its Anthropic API. Set Model Name to the deployment's name exactly as the Foundry portal shows it, and the Base URL to the resource's /anthropic address, such as https://<resource>.services.ai.azure.com/anthropic."
        )),
        401 | 403 | 404 => describe_azure_openai_failure(status, body, true, model_name),
        _ => None,
    }
}

/// Node's `LLMService.describeAzureOpenAIFailure`: actionable hint for common Azure OpenAI /
/// Microsoft Foundry HTTP failures.
pub fn describe_azure_openai_failure(
    status: u16,
    body: &[u8],
    uses_v1_api: bool,
    model_name: &str,
) -> Option<String> {
    let refusal = AzureRefusal::read(body);
    let lower = refusal.text.to_ascii_lowercase();

    if let Some(required_version) = extract_azure_required_api_version(&refusal.text) {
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
        && (refusal.code == "AuthenticationTypeDisabled"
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

    if status == 404 && refusal.is_missing_deployment() {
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
pub(super) fn is_anthropic_oauth_token(key: &str) -> bool {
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
pub(super) fn is_anthropic_admin_key(key: &str) -> bool {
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
#[cfg(any(test, feature = "testkit"))]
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
pub(super) fn compact_json(text: &str) -> String {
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
pub(super) fn provider_name(llm_type: LlmType) -> String {
    match llm_type {
        LlmType::AzureOpenAI => "Azure OpenAI".to_string(),
        other => format!("{other:?}"),
    }
}

/// JavaScript's truthiness of a JSON value.
pub(super) fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// The body of an answer on OpenAI's wire (`readOpenAIAnswerBody`): a body that is no JSON is read
/// as a streamed answer if it is one, and else has nothing in it.
#[derive(Default)]
struct OpenAiBody {
    root: Value,
    /// The error its stream ended with.
    stream_error: Option<String>,
    /// Whether an event of its stream was too large to read.
    has_too_many_values: bool,
}

impl OpenAiBody {
    fn read(text: &str) -> Self {
        if let Ok(root) = serde_json::from_str(text) {
            return Self {
                root,
                ..Self::default()
            };
        }
        LLMStreamedAnswer::read(text).map_or_else(Self::default, |streamed| Self {
            root: Value::Object(streamed.body),
            stream_error: streamed.error_message,
            has_too_many_values: streamed.has_too_many_values,
        })
    }
}

/// Node's `parseOpenAIResponse`; an answer without a choice is "No response from <provider>".
fn parse_openai_response(
    provider: &str,
    body: &OpenAiBody,
    include_provider_error_details: bool,
) -> Result<ProviderAnswer, LlmError> {
    if body.has_too_many_values {
        let megabytes = MAX_ANSWER_VALUES_MB;
        let error = HttpClientError::TooManyValues { megabytes };
        return Err(answer_not_read(provider, &error));
    }
    if let Some(error) = &body.stream_error {
        // The provider's words (scrubbed) only where its errors may be shown.
        let words: String = if include_provider_error_details {
            js_substring(&scrub_internal_addresses(error), 500)
        } else {
            String::new()
        };
        return Err(LlmError::Unanswered(
            format!("{provider} sent an error in its streamed answer. {words}")
                .trim_end_matches(is_js_white_space)
                .to_string(),
        ));
    }
    let Some(choice) = body
        .root
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
    else {
        return Err(LlmError::Unanswered(format!("No response from {provider}")));
    };
    // A choice or message that is no object reads as an empty one.
    let message = choice.get("message").unwrap_or(&Value::Null);

    let mut raw_content = String::new();
    let mut refusal_parts = Vec::new();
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
                        } else if ty == "refusal" {
                            if let Some(refusal) = obj
                                .get("refusal")
                                .or_else(|| obj.get("text"))
                                .and_then(Value::as_str)
                                .map(|s| s.trim_matches(is_js_white_space))
                                .filter(|s| !s.is_empty())
                            {
                                refusal_parts.push(refusal.to_string());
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

    if let Some(refusal) = message
        .get("refusal")
        .and_then(Value::as_str)
        .map(|s| s.trim_matches(is_js_white_space))
        .filter(|s| !s.is_empty())
    {
        refusal_parts.push(refusal.to_string());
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
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str);
    let has_answer_text = !raw_content.trim_matches(is_js_white_space).is_empty();

    if !has_answer_text && tool_calls.is_none() {
        if !refusal_parts.is_empty() {
            let reason = if include_provider_error_details {
                let words = js_substring(&scrub_internal_addresses(&refusal_parts.join("\n")), 500);
                format!("{provider} declined this request: {words}")
            } else {
                format!("{provider} declined this request.")
            };
            return Err(LlmError::Unanswered(reason));
        }
        if finish_reason == Some("content_filter") {
            return Err(LlmError::Unanswered(format!(
                "{provider}'s content filter stopped this response."
            )));
        }
    }

    // Cut off is "length"; content filter with partial text/tools is "content_filter";
    // otherwise any tool call makes it tool use.
    let stop_reason = match finish_reason {
        Some("length") => StopReason::Length,
        Some("content_filter") => StopReason::ContentFilter,
        _ if tool_calls.is_some() => StopReason::ToolUse,
        _ => StopReason::Stop,
    };

    // Node: reasoning tokens in the usage mean the model reasoned.
    let details = (body.root.get("usage")).and_then(|usage| usage.get("completion_tokens_details"));
    let reasoning_tokens = token_count(details.and_then(|details| details.get("reasoning_tokens")));

    Ok(ProviderAnswer {
        text: raw_content,
        had_separate_reasoning: had_separate_reasoning || reasoning_tokens.is_some(),
        separate_reasoning: external_reasoning,
        tool_calls,
        stop_reason,
    })
}

/// What an answer on OpenAI's wire took, as its `usage` counts it.
fn openai_usage(root: &Value) -> Option<LLMUsage> {
    root.get("usage").and_then(Value::as_object).map(|u| {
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
    })
}

/// An answer of `provider` that was not read, for what `error` says of it.
pub(super) fn answer_not_read(provider: &str, error: &HttpClientError) -> LlmError {
    LlmError::Unanswered(format!("{provider} API request failed: {error}."))
}

/// Node's `readTokenCount`: a count above 0, rounded down; anything else is none.
pub(super) fn token_count(value: Option<&Value>) -> Option<u64> {
    value
        .and_then(Value::as_f64)
        .filter(|count| *count > 0.0)
        .map(|count| count.floor() as u64)
}

/// Node's `parseOpenAIToolCalls`: every call kept, in order, one without an
/// id named by its place (`tool_call_<index>`).
pub(super) fn parse_openai_tool_calls(raw: Option<&Value>) -> Option<Vec<LLMToolCall>> {
    let room = TextRoom::of_megabytes(MAX_ANSWER_VALUES_MB);
    let calls: Vec<LLMToolCall> = raw?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let function = item.get("function");
            let (arguments, arguments_parse_error) =
                parse_tool_arguments(function.and_then(|f| f.get("arguments")), &room);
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
/// value that is no object is refused, where Node passes it through. Those of
/// all calls of an answer share `room`.
pub fn parse_tool_arguments(
    raw: Option<&Value>,
    room: &TextRoom,
) -> (Map<String, Value>, Option<String>) {
    const MALFORMED: &str = "Tool arguments were malformed JSON and could not be parsed.";
    const NOT_AN_OBJECT: &str = "Tool arguments were not a JSON object.";
    let parsed = match raw {
        None | Some(Value::Null) => return (Map::new(), None),
        Some(Value::String(text)) if text.is_empty() => return (Map::new(), None),
        Some(Value::String(text)) if room.take_value_of(text).is_err() => {
            let too_large = format!("Tool arguments take more than {MAX_ANSWER_VALUES_MB}\u{a0}MB of memory and were not read.");
            return (Map::new(), Some(too_large));
        }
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
pub(super) const ANTHROPIC_TRUNCATED_STOP_REASONS: [&str; 2] =
    ["max_tokens", "model_context_window_exceeded"];

/// Node's `describeAnthropicRefusal`: the category is named when it looks
/// like one (`^[a-z][a-z_]{0,39}$`).
pub(super) fn describe_anthropic_refusal(root: &Value) -> String {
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

/// Node's `parseAnthropicResponse`.
fn parse_anthropic_response(root: &Value) -> Result<ProviderAnswer, LlmError> {
    let anthropic_stop_reason = root
        .get("stop_reason")
        .and_then(Value::as_str)
        .unwrap_or("");
    if anthropic_stop_reason == "refusal" {
        return Err(LlmError::Unanswered(describe_anthropic_refusal(root)));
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

    Ok(ProviderAnswer {
        text: joined_text,
        separate_reasoning: thinking_parts,
        had_separate_reasoning: had_thinking,
        tool_calls: (!tool_calls.is_empty()).then_some(tool_calls),
        stop_reason,
    })
}

/// What an answer of Anthropic's took.
fn anthropic_usage(root: &Value) -> Option<LLMUsage> {
    // Anthropic reports input_tokens WITHOUT cached tokens — add cache_read + cache_creation back.
    root.get("usage").and_then(Value::as_object).map(|u| {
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
    })
}

/// Node's Ollama branch: no message is "No response from Ollama"; a message that is no object
/// reads as an empty one.
fn parse_ollama_response(root: &Value) -> Result<ProviderAnswer, LlmError> {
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

    Ok(ProviderAnswer {
        text: raw_content.to_string(),
        had_separate_reasoning: !thinking.is_empty(),
        separate_reasoning: thinking,
        tool_calls,
        stop_reason,
    })
}

/// What an answer of Ollama's took. It has no count of what it did not count.
fn ollama_usage(root: &Value) -> Option<LLMUsage> {
    let prompt_tokens = root
        .get("prompt_eval_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let completion_tokens = root.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
    if prompt_tokens > 0 || completion_tokens > 0 {
        Some(LLMUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: prompt_tokens.saturating_add(completion_tokens),
            cached_input_tokens: None,
            cache_creation_tokens: None,
        })
    } else {
        None
    }
}

/// Node's Ollama branch: every call kept and named by its place
/// (`tool_call_<index>`), its arguments an object, JSON text, or else empty.
pub(super) fn parse_ollama_tool_calls(raw: Option<&Value>) -> Option<Vec<LLMToolCall>> {
    let room = TextRoom::of_megabytes(MAX_ANSWER_VALUES_MB);
    let calls: Vec<LLMToolCall> = raw?
        .as_array()?
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let function = item.get("function");
            let (arguments, arguments_parse_error) = match function.and_then(|f| f.get("arguments"))
            {
                Some(text @ Value::String(_)) => parse_tool_arguments(Some(text), &room),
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

pub(super) fn truncate_chars(s: &str, max_chars: usize) -> String {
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
