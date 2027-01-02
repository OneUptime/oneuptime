//! Provider endpoint URLs, headers, and OpenAI/Anthropic/Ollama request body builders.

use super::*;
use http::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};

/// The scheme (with its `://`) and the rest of a URL, when it starts with one
/// (`^[a-z][a-z0-9+.-]*://`, any case).
pub(super) fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let end = url.find("://")?;
    let mut scheme = url[..end].chars();
    let valid = scheme.next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    valid.then(|| url.split_at(end + 3))
}

pub(super) fn ends_with_ignore_case(text: &str, suffix: &str) -> bool {
    text.len()
        .checked_sub(suffix.len())
        .and_then(|start| text.get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix))
}

/// A Base URL in parts, as `LlmProviderEndpoint.splitBaseUrl` reads it: no
/// fragment, the query (`?...`, or nothing for a bare `?`) apart, the scheme
/// in lower case, the host without user info or port, and the path without
/// trailing slashes.
pub(super) struct SplitBaseUrl<'a> {
    pub(super) origin: String,
    pub(super) host: String,
    pub(super) path: &'a str,
    pub(super) query: &'a str,
}

pub(super) fn split_base_url(base_url: &str) -> SplitBaseUrl<'_> {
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
pub(super) fn openai_compatible_chat_url(base_url: &str) -> String {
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
pub(super) fn azure_openai_chat_url(base_url: &str, api_version: Option<&str>) -> String {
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
pub(super) fn anthropic_messages_url(base_url: &str) -> String {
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

/// Whether `base_url` is where an Anthropic API is served, a Microsoft Foundry resource's or a
/// gateway's `/anthropic`, and not a deployment that somebody called so
/// (`LlmProviderEndpoint.isAnthropicApiBaseUrl`: `/\/anthropic(?:\/v1)?(?:\/messages)?$/i`).
pub(super) fn is_anthropic_api_base_url(base_url: &str) -> bool {
    let path = split_base_url(base_url).path.to_ascii_lowercase();
    let api = path.strip_suffix("/messages").unwrap_or(&path);
    let api = api.strip_suffix("/v1").unwrap_or(api);
    api.ends_with("/anthropic") && !path.contains("/openai/deployments/")
}

/// A Microsoft Foundry resource's host (`*.services.ai.azure.{com,us,cn}`).
pub(super) fn is_foundry_host(host: &str) -> bool {
    ["com", "us", "cn"]
        .iter()
        .any(|tld| host.ends_with(&format!(".services.ai.azure.{tld}")))
}

pub(super) fn build_provider_headers(cfg: &LLMProviderConfig) -> Result<HeaderMap, LlmError> {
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
            if cfg.api_type() == LlmType::Anthropic {
                insert_anthropic_headers(&mut headers, key)?;
            } else {
                headers.insert(HeaderName::from_static("api-key"), key_header(key)?);
            }
        }
        LlmType::Anthropic => {
            let key = required_key(api_key, "Anthropic API key is required")?;
            insert_anthropic_headers(&mut headers, key)?;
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

/// The key as an Anthropic API takes it, and the version of the API the requests are written for.
fn insert_anthropic_headers(headers: &mut HeaderMap, key: &str) -> Result<(), LlmError> {
    headers.insert(HeaderName::from_static("x-api-key"), key_header(key)?);
    headers.insert(
        HeaderName::from_static("anthropic-version"),
        HeaderValue::from_static(DEFAULT_ANTHROPIC_VERSION),
    );
    Ok(())
}

pub(super) fn required_key<'a>(
    api_key: Option<&'a str>,
    missing: &str,
) -> Result<&'a str, LlmError> {
    api_key.ok_or_else(|| LlmError::InvalidConfig(missing.to_string()))
}

pub(super) fn key_header(value: &str) -> Result<HeaderValue, LlmError> {
    HeaderValue::from_str(value)
        .map_err(|_| LlmError::InvalidConfig("invalid API key header value".to_string()))
}

/// Builds the JSON request body for the API the request's provider is asked over
/// ([`LLMProviderConfig::api_type`]), applying `adaptation`.
pub fn build_provider_request_body(
    request: &LLMCompletionRequest,
    model: &str,
    adaptation: &RequestAdaptation,
) -> Value {
    match request.llm_provider_config.api_type() {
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
pub(super) const PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST: [&str; 23] = [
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
pub(super) fn to_openai_messages(messages: &[LLMMessage]) -> Value {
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

/// Whether a server streams its answer for a `stream` of this value: `true`, or what servers
/// written in Python read as it.
fn asks_for_a_stream(stream: &Value) -> bool {
    match stream {
        Value::Bool(stream) => *stream,
        Value::Number(number) => number.as_f64() == Some(1.0),
        Value::String(word) => {
            let word = word.trim().to_ascii_lowercase();
            ["1", "on", "t", "true", "y", "yes"].contains(&word.as_str())
        }
        _ => false,
    }
}

/// Node's `buildOpenAIRequestBody`. A protected provider's Additional
/// Parameters are only those on the allowlist, which holds none of the
/// fields Node then deletes (tools, tool_choice, functions, function_call,
/// parallel_tool_calls, best_of) or sets again (model, messages,
/// temperature), so those steps are left out.
pub(super) fn build_openai_request_body(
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
        // Servers written in Go know a field in any letter case.
        let key: &str = match key.to_uppercase().as_str() {
            "STREAM" => "stream",
            "STREAM_OPTIONS" => continue,
            _ => key,
        };
        if !request.protect_request_parameters
            || PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST.contains(&key)
        {
            data.insert(key.to_string(), value.clone());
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
    // What a call used counts toward its project's limits and AI credits, and a streamed answer says
    // it only where it is asked for. The Additional Parameters have no say in it: an endpoint that
    // refuses what they have of the stream's options is asked without any from then on.
    if data.get("stream").is_some_and(asks_for_a_stream) {
        let options = json!({ "include_usage": true });
        data.insert("stream_options".to_string(), options);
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
pub(super) fn apply_request_adaptation(
    data: &mut Map<String, Value>,
    adaptation: &RequestAdaptation,
) {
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
pub(super) const ANTHROPIC_RESERVED_REQUEST_KEYS: [&str; 6] = [
    "model",
    "messages",
    "system",
    "tools",
    "tool_choice",
    "stream",
];

/// Node's `ANTHROPIC_DEFAULT_MAX_TOKENS`: Anthropic requires a cap.
pub(super) const ANTHROPIC_DEFAULT_MAX_TOKENS: u32 = 4_096;

/// A turn on the Anthropic wire, its content text or blocks.
pub(super) struct AnthropicTurn {
    pub(super) role: MessageRole,
    pub(super) content: AnthropicContent,
}

pub(super) enum AnthropicContent {
    Text(String),
    Blocks(Vec<Value>),
}

/// Node's `toAnthropicMessages`: system turns hoisted, a tool result
/// joined to the user turn of results before it, an assistant turn with
/// nothing to say left out, and turns of one role in a row merged.
pub(super) fn to_anthropic_messages(messages: &[LLMMessage]) -> Vec<AnthropicTurn> {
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
pub(super) fn can_carry_anthropic_cache_control(block: &Value) -> bool {
    match block["type"].as_str() {
        Some("text") => block["text"].as_str(),
        Some("tool_result") => block["content"].as_str(),
        _ => return true,
    }
    .is_some_and(|text| !text.trim_matches(is_js_white_space).is_empty())
}

/// Node's `markLastCacheableAnthropicBlock`.
pub(super) fn mark_last_cacheable_anthropic_block(turn: &mut AnthropicTurn) {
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
pub(super) fn mark_anthropic_conversation_for_cache(turns: &mut [AnthropicTurn]) {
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
pub(super) fn anthropic_thinking_room(
    data: &Map<String, Value>,
    adaptation: &RequestAdaptation,
) -> u64 {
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
pub(super) fn build_anthropic_request_body(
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
pub(super) const OLLAMA_RESERVED_REQUEST_KEYS: [&str; 5] =
    ["model", "messages", "tools", "stream", "options"];

/// Node's Ollama request body (`getOllamaCompletion`). Node takes no
/// parameter out for Ollama on a 400, so the adaptation only gives room
/// for thinking.
pub(super) fn build_ollama_request_body(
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
pub(super) struct ProviderAnswer {
    pub(super) text: String,
    /// Reasoning the provider sent apart from the text, in order.
    pub(super) separate_reasoning: Vec<String>,
    pub(super) had_separate_reasoning: bool,
    pub(super) tool_calls: Option<Vec<LLMToolCall>>,
    pub(super) stop_reason: StopReason,
    pub(super) usage: Option<LLMUsage>,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST;

    /// The English guide on LLM providers.
    const GUIDE: &str =
        include_str!("../../../../../packages/App/FeatureSet/Docs/Content/en/ai/llm-provider.md");

    /// By which name a model takes the limit of its answer is the provider's to say, the limit
    /// itself is the request's: the guide does not name it.
    #[test]
    fn the_guide_names_every_parameter_that_a_protected_request_carries() -> Result<(), String> {
        let (_, rest) = GUIDE
            .split_once("only the parameters that say how the model answers: ")
            .ok_or("the guide says nothing of these requests")?;
        let (list, _) = rest
            .split_once(", and `options`")
            .ok_or("the guide's list has no end")?;
        let mut named: BTreeSet<&str> = list.split('`').skip(1).step_by(2).collect();
        named.insert("max_completion_tokens");
        let carried: BTreeSet<&str> = PROTECTED_ADDITIONAL_PARAMETER_ALLOWLIST
            .into_iter()
            .collect();
        assert_eq!(named, carried);
        Ok(())
    }
}
