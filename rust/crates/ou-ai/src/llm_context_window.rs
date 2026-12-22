//! How many tokens one request to a model may hold - its prompt and its answer together - as
//! far as OneUptime can tell from the LLM provider's settings (Node's `LLMContextWindow`, issue
//! #6530). The Runner's code agent sizes its conversation to it, so a model with a large window
//! keeps more of a long task whole, and one with a small window is never sent more than it
//! holds.
//!
//! Where it comes from:
//!
//! - Ollama: the provider's own `num_ctx` (Additional Parameters → `options`), which is the
//!   window Ollama serves the model with. Without it, Ollama picks the window by the GPU memory
//!   it finds, which OneUptime cannot know.
//! - Every other provider: the model, by the catalog below - the hosted providers' models, under
//!   the ids their APIs, Azure deployments and gateways (OpenRouter's `openai/gpt-4o`, Bedrock's
//!   `us.anthropic.claude-...`) name them.
//!
//! Unknown is none - a self-hosted model on an OpenAI-compatible server, a model released after
//! this list - and the agent keeps its default size. Every number here is the model's whole
//! window as its provider documents it, or less where the provider holds a request's prompt to
//! less (the GPT-5 models take 272,000 prompt tokens of their 400,000): never more, so a
//! conversation sized to it fits.

use serde_json::Value;

use crate::llm::LlmType;

/// The default models, as the AI service asks for them when Model Name is blank
/// (`DEFAULT_MODEL_NAMES`): none for Ollama and OpenAI-compatible servers.
pub fn default_model_name(llm_type: &str) -> Option<&'static str> {
    match llm_type {
        "OpenAI" => Some("gpt-5.1"),
        "AzureOpenAI" => Some("gpt-4o"),
        "Anthropic" => Some("claude-sonnet-5-5"),
        "Groq" => Some("llama-3.3-70b-versatile"),
        "Mistral" => Some("mistral-large-latest"),
        _ => None,
    }
}

/// A model of the catalog and its window (`LLMContextWindowEntry`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextWindowEntry {
    /// A model id, lower case, as its provider names it. It names the model itself and the ids
    /// that go on from it after a "-", ":", "@" or "_" (a date, a size, a tag) - never one that
    /// goes on to a later version ("gpt-4" is never "gpt-4.5" or "gpt-4o").
    pub model: &'static str,
    /// The most tokens one request may hold, prompt and answer together.
    pub tokens: u64,
}

const fn entry(model: &'static str, tokens: u64) -> ContextWindowEntry {
    ContextWindowEntry { model, tokens }
}

/// The catalog (`LLM_CONTEXT_WINDOW_CATALOG`).
pub const CONTEXT_WINDOW_CATALOG: &[ContextWindowEntry] = &[
    // ---- OpenAI (and Azure OpenAI deployments named after their model) ----
    entry("gpt-5", 272_000),
    entry("gpt-5.1", 272_000),
    entry("gpt-5.2", 272_000),
    // ChatGPT's own GPT-5 models take 128,000.
    entry("gpt-5-chat", 128_000),
    entry("gpt-5.1-chat", 128_000),
    entry("gpt-4.1", 1_047_576),
    entry("gpt-4o", 128_000),
    entry("chatgpt-4o", 128_000),
    entry("gpt-4.5", 128_000),
    entry("gpt-4-turbo", 128_000),
    entry("gpt-4-1106", 128_000),
    entry("gpt-4-0125", 128_000),
    entry("gpt-4-32k", 32_768),
    entry("gpt-4", 8_192),
    entry("gpt-3.5-turbo", 16_385),
    entry("o1", 200_000),
    entry("o1-mini", 128_000),
    entry("o1-preview", 128_000),
    entry("o3", 200_000),
    entry("o3-mini", 200_000),
    entry("o4-mini", 200_000),
    entry("codex-mini", 200_000),
    entry("gpt-oss-120b", 131_072),
    entry("gpt-oss-20b", 131_072),
    // ---- Anthropic: every Claude model since Claude 2.1 takes 200,000 ----
    entry("claude", 200_000),
    entry("claude-2", 100_000),
    entry("claude-2.0", 100_000),
    entry("claude-instant", 100_000),
    // ---- Groq ----
    entry("llama-3.3-70b-versatile", 131_072),
    entry("llama-3.1-8b-instant", 131_072),
    entry("llama-4-scout-17b-16e-instruct", 131_072),
    entry("llama-4-maverick-17b-128e-instruct", 131_072),
    entry("llama3-70b-8192", 8_192),
    entry("llama3-8b-8192", 8_192),
    entry("mixtral-8x7b-32768", 32_768),
    entry("gemma2-9b-it", 8_192),
    entry("qwen3-32b", 131_072),
    entry("kimi-k2-instruct", 131_072),
    entry("kimi-k2-instruct-0905", 262_144),
    entry("deepseek-r1-distill-llama-70b", 131_072),
    // ---- Mistral ----
    entry("mistral-large", 131_072),
    entry("mistral-medium", 131_072),
    entry("mistral-small", 131_072),
    entry("mistral-small-2402", 32_768),
    entry("codestral", 256_000),
    entry("codestral-2405", 32_768),
    entry("devstral", 131_072),
    entry("ministral", 131_072),
    entry("open-mistral-nemo", 131_072),
    entry("pixtral-large", 131_072),
];

/// The least a window may be to be one: a number below it is a typo
/// (`MIN_CONTEXT_WINDOW_TOKENS`).
pub const MIN_CONTEXT_WINDOW_TOKENS: u64 = 1_024;

/// The most: past every model's window, inside a Postgres integer
/// (`MAX_CONTEXT_WINDOW_TOKENS`).
pub const MAX_CONTEXT_WINDOW_TOKENS: u64 = 100_000_000;

/// The name a provider type is kept under (`LlmType`'s values).
pub fn llm_type_name(llm_type: LlmType) -> &'static str {
    match llm_type {
        LlmType::OpenAI => "OpenAI",
        LlmType::AzureOpenAI => "AzureOpenAI",
        LlmType::Anthropic => "Anthropic",
        LlmType::Groq => "Groq",
        LlmType::Mistral => "Mistral",
        LlmType::Ollama => "Ollama",
        LlmType::OpenAICompatible => "OpenAICompatible",
    }
}

/// The window of the model a request went to, or none when OneUptime cannot tell
/// (`getContextWindowTokens`). `model_name` is the model the request asked for (the AI Log's);
/// the provider type's default stands in for a blank one. `additional_params` is the provider's
/// Additional Parameters.
pub fn context_window_tokens(
    llm_type: Option<&str>,
    model_name: Option<&str>,
    additional_params: Option<&Value>,
) -> Option<u64> {
    let llm_type = llm_type.map(str::trim).filter(|kind| !kind.is_empty())?;
    if llm_type == "Ollama" {
        return ollama_num_ctx(additional_params);
    }
    let model_name = model_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .or_else(|| default_model_name(llm_type))
        .unwrap_or_default();
    catalog_window(model_name)
}

/// The `num_ctx` an Ollama provider asks for in its Additional Parameters
/// (`{"options": {"num_ctx": 65536}}`), or none when it asks for none or for something that is
/// not a number of tokens (`getOllamaNumCtx`).
pub fn ollama_num_ctx(additional_params: Option<&Value>) -> Option<u64> {
    let options = additional_params?.get("options")?.as_object()?;
    read_tokens(options.get("num_ctx")?)
}

/// The catalog's window for a model id, or none for a model it does not know
/// (`getCatalogWindow`). The longest entry that names the model wins: gpt-4o-mini is gpt-4o's,
/// gpt-4-0613 is gpt-4's, gpt-4.5-preview neither.
pub fn catalog_window(model_name: &str) -> Option<u64> {
    let id = normalize_model_id(model_name);
    if id.is_empty() {
        return None;
    }
    CONTEXT_WINDOW_CATALOG
        .iter()
        .filter(|entry| names_model(entry.model, &id))
        .fold(None::<&ContextWindowEntry>, |best, entry| match best {
            Some(kept) if kept.model.len() >= entry.model.len() => Some(kept),
            _ => Some(entry),
        })
        .map(|entry| entry.tokens)
}

/// A model id as the catalog lists it (`normalizeModelId`): lower case, without the provider's
/// path a gateway or Groq puts before it (`openai/`, `meta-llama/`, `anthropic/`) and without
/// Bedrock's region and namespace (`us.anthropic.`).
pub fn normalize_model_id(model_name: &str) -> String {
    let lower = model_name.trim().to_lowercase();
    let last_segment = lower.rsplit('/').next().unwrap_or_default();
    strip_bedrock_prefix(last_segment).to_string()
}

/// `id` without a leading `(?:[a-z]{2,6}\.)?anthropic\.`.
fn strip_bedrock_prefix(id: &str) -> &str {
    if let Some(rest) = id.strip_prefix("anthropic.") {
        return rest;
    }
    if let Some((region, rest)) = id.split_once('.') {
        let is_region =
            (2..=6).contains(&region.len()) && region.bytes().all(|byte| byte.is_ascii_lowercase());
        if is_region {
            if let Some(model) = rest.strip_prefix("anthropic.") {
                return model;
            }
        }
    }
    id
}

/// A number of tokens a window may be, or none (`readTokens`): a number, or a string of one,
/// from [`MIN_CONTEXT_WINDOW_TOKENS`] to [`MAX_CONTEXT_WINDOW_TOKENS`], its fraction dropped.
pub fn read_tokens(value: &Value) -> Option<u64> {
    let tokens = match value {
        Value::Number(number) => number.as_f64()?,
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    let in_bounds = tokens.is_finite()
        && tokens >= MIN_CONTEXT_WINDOW_TOKENS as f64
        && tokens <= MAX_CONTEXT_WINDOW_TOKENS as f64;
    // In bounds, the floor is a whole number below 2^27: it converts exactly.
    in_bounds.then(|| tokens.floor() as u64)
}

/// Whether the catalog's `entry` names the model `id`: the same id, or one that goes on from
/// it after a "-", ":", "@" or "_".
fn names_model(entry: &str, id: &str) -> bool {
    id == entry
        || id
            .strip_prefix(entry)
            .is_some_and(|rest| rest.starts_with(['-', ':', '@', '_']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn window_of(llm_type: &str, model_name: Option<&str>, params: Option<Value>) -> Option<u64> {
        context_window_tokens(Some(llm_type), model_name, params.as_ref())
    }

    #[test]
    fn openais_models_by_id_dated_or_not() {
        for (model, tokens) in [
            ("gpt-5.1", 272_000),
            ("gpt-5", 272_000),
            ("gpt-5-mini", 272_000),
            ("gpt-5-2025-08-07", 272_000),
            ("gpt-5-chat-latest", 128_000),
            ("gpt-4.1", 1_047_576),
            ("gpt-4.1-mini", 1_047_576),
            ("gpt-4o", 128_000),
            ("gpt-4o-mini-2024-07-18", 128_000),
            ("o3", 200_000),
            ("o4-mini", 200_000),
            ("o1-mini", 128_000),
        ] {
            assert_eq!(
                window_of("OpenAI", Some(model), None),
                Some(tokens),
                "{model}"
            );
        }
    }

    #[test]
    fn an_id_is_never_read_as_another_versions() {
        assert_eq!(window_of("OpenAI", Some("gpt-4"), None), Some(8_192));
        assert_eq!(window_of("OpenAI", Some("gpt-4-0613"), None), Some(8_192));
        assert_eq!(
            window_of("OpenAI", Some("gpt-4-turbo-2024-04-09"), None),
            Some(128_000)
        );
        assert_eq!(
            window_of("OpenAI", Some("gpt-4.5-preview"), None),
            Some(128_000)
        );
        assert_eq!(window_of("OpenAI", Some("gpt-4.3"), None), None);
        // A version after the list: unknown, never the older model's window.
        assert_eq!(window_of("OpenAI", Some("gpt-5.7"), None), None);
        assert_eq!(window_of("OpenAI", Some("gpt-6-sol"), None), None);
    }

    #[test]
    fn a_blank_model_name_is_the_model_the_ai_service_asks_for() {
        assert_eq!(window_of("OpenAI", None, None), Some(272_000));
        assert_eq!(window_of("OpenAI", Some("  "), None), Some(272_000));
        assert_eq!(window_of("AzureOpenAI", None, None), Some(128_000));
        assert_eq!(window_of("Anthropic", None, None), Some(200_000));
        assert_eq!(window_of("Groq", None, None), Some(131_072));
        assert_eq!(window_of("Mistral", None, None), Some(131_072));
        // The first model an OpenAI-compatible server lists cannot be told.
        assert_eq!(window_of("OpenAICompatible", None, None), None);
    }

    #[test]
    fn an_azure_deployment_has_its_models_window_when_named_after_it() {
        assert_eq!(
            window_of("AzureOpenAI", Some("gpt-4o"), None),
            Some(128_000)
        );
        assert_eq!(
            window_of("AzureOpenAI", Some("gpt-4.1-mini"), None),
            Some(1_047_576)
        );
        assert_eq!(window_of("AzureOpenAI", Some("prod-chat"), None), None);
    }

    #[test]
    fn every_claude_since_two_point_one_takes_200000_tokens() {
        for model in [
            "claude-sonnet-5-5",
            "claude-opus-4-1-20250805",
            "claude-3-5-sonnet-20241022",
            "claude-3-haiku-20240307",
            "claude-2.1",
        ] {
            assert_eq!(
                window_of("Anthropic", Some(model), None),
                Some(200_000),
                "{model}"
            );
        }
        assert_eq!(
            window_of("Anthropic", Some("claude-2.0"), None),
            Some(100_000)
        );
        assert_eq!(
            window_of("Anthropic", Some("claude-2"), None),
            Some(100_000)
        );
        assert_eq!(
            window_of("Anthropic", Some("claude-instant-1.2"), None),
            Some(100_000)
        );
    }

    #[test]
    fn groqs_and_mistrals_models_by_the_ids_they_name_them() {
        for (model, tokens) in [
            ("llama-3.3-70b-versatile", 131_072),
            ("openai/gpt-oss-120b", 131_072),
            ("meta-llama/llama-4-scout-17b-16e-instruct", 131_072),
            ("moonshotai/kimi-k2-instruct", 131_072),
            ("moonshotai/kimi-k2-instruct-0905", 262_144),
            ("gemma2-9b-it", 8_192),
            ("mixtral-8x7b-32768", 32_768),
        ] {
            assert_eq!(
                window_of("Groq", Some(model), None),
                Some(tokens),
                "{model}"
            );
        }
        for (model, tokens) in [
            ("mistral-large-latest", 131_072),
            ("mistral-medium-2505", 131_072),
            ("codestral-latest", 256_000),
            ("devstral-small-2507", 131_072),
            ("mistral-small-2402", 32_768),
            ("codestral-2405", 32_768),
            ("mistral-small-latest", 131_072),
        ] {
            assert_eq!(
                window_of("Mistral", Some(model), None),
                Some(tokens),
                "{model}"
            );
        }
    }

    #[test]
    fn ollamas_window_is_the_num_ctx_its_provider_asks_for() {
        assert_eq!(
            window_of(
                "Ollama",
                Some("llama3.1"),
                Some(json!({ "options": { "num_ctx": 32_768 } }))
            ),
            Some(32_768)
        );
        assert_eq!(
            window_of(
                "Ollama",
                Some("qwen3:32b"),
                Some(json!({ "options": { "num_ctx": "65536" } }))
            ),
            Some(65_536)
        );
        // Without it, Ollama sizes the window by the GPU it finds.
        assert_eq!(window_of("Ollama", Some("llama3.1"), None), None);
        assert_eq!(window_of("Ollama", Some("llama3.1"), Some(json!({}))), None);
        assert_eq!(
            window_of(
                "Ollama",
                Some("llama3.1"),
                Some(json!({ "options": { "temperature": 0.2 } }))
            ),
            None
        );
        // The model's own window is not what Ollama serves it with.
        assert_eq!(window_of("Ollama", Some("gpt-oss-120b"), None), None);
        for num_ctx in [
            json!(0),
            json!(-4096),
            json!(512),
            json!("lots"),
            json!(true),
            Value::Null,
        ] {
            assert_eq!(
                window_of(
                    "Ollama",
                    Some("llama3.1"),
                    Some(json!({ "options": { "num_ctx": num_ctx } }))
                ),
                None
            );
        }
        assert_eq!(
            window_of(
                "Ollama",
                Some("llama3.1"),
                Some(json!({ "options": [{ "num_ctx": 8192 }] }))
            ),
            None
        );
        assert_eq!(
            window_of("Ollama", Some("llama3.1"), Some(json!({ "num_ctx": 8192 }))),
            None
        );
    }

    #[test]
    fn a_self_hosted_model_cannot_be_told_and_a_gateways_hosted_one_can() {
        assert_eq!(
            window_of(
                "OpenAICompatible",
                Some("Qwen/Qwen2.5-Coder-32B-Instruct"),
                None
            ),
            None
        );
        assert_eq!(
            window_of("OpenAICompatible", Some("local-model"), None),
            None
        );
        assert_eq!(
            window_of(
                "OpenAICompatible",
                Some("anthropic/claude-sonnet-4-5"),
                None
            ),
            Some(200_000)
        );
        assert_eq!(
            window_of("OpenAICompatible", Some("openai/gpt-4o"), None),
            Some(128_000)
        );
        assert_eq!(
            window_of(
                "OpenAICompatible",
                Some("us.anthropic.claude-3-5-sonnet-20241022-v2:0"),
                None
            ),
            Some(200_000)
        );
        // No provider type is no window.
        assert_eq!(context_window_tokens(None, Some("gpt-4o"), None), None);
    }

    #[test]
    fn every_catalog_entry_is_a_lower_case_id_in_bounds_each_once_and_reads_back_as_itself() {
        let mut seen = std::collections::HashSet::new();
        for entry in CONTEXT_WINDOW_CATALOG {
            assert_eq!(entry.model, entry.model.trim().to_lowercase());
            assert!(!entry.model.contains('/'), "{}", entry.model);
            assert!(
                (MIN_CONTEXT_WINDOW_TOKENS..=MAX_CONTEXT_WINDOW_TOKENS).contains(&entry.tokens),
                "{}",
                entry.model
            );
            assert!(seen.insert(entry.model), "{} twice", entry.model);
            assert_eq!(
                catalog_window(entry.model),
                Some(entry.tokens),
                "{}",
                entry.model
            );
        }
        for llm_type in [
            LlmType::OpenAI,
            LlmType::AzureOpenAI,
            LlmType::Anthropic,
            LlmType::Groq,
            LlmType::Mistral,
        ] {
            let name = llm_type_name(llm_type);
            assert!(
                default_model_name(name).and_then(catalog_window).is_some(),
                "{name}"
            );
        }
    }

    #[test]
    fn the_longest_entry_that_names_a_model_wins() {
        assert_eq!(catalog_window("o1-mini-2024-09-12"), Some(128_000));
        assert_eq!(catalog_window("o1-2024-12-17"), Some(200_000));
    }

    #[test]
    fn a_model_id_is_read_without_its_case_a_gateways_path_or_bedrocks_region() {
        assert_eq!(normalize_model_id(" GPT-4o "), "gpt-4o");
        assert_eq!(normalize_model_id("openai/gpt-4o"), "gpt-4o");
        assert_eq!(
            normalize_model_id("eu.anthropic.claude-3-7-sonnet-20250219-v1:0"),
            "claude-3-7-sonnet-20250219-v1:0"
        );
        assert_eq!(
            normalize_model_id("anthropic.claude-3-haiku-20240307-v1:0"),
            "claude-3-haiku-20240307-v1:0"
        );
        // Not a region: kept.
        assert_eq!(
            normalize_model_id("x1234567.anthropic.claude"),
            "x1234567.anthropic.claude"
        );
    }

    #[test]
    fn the_default_models_are_the_ones_the_llm_client_asks_for() {
        // A blank Model Name is read as the model the call is made with: the two must name the
        // same model, or the window would be another model's.
        for llm_type in [
            LlmType::OpenAI,
            LlmType::AzureOpenAI,
            LlmType::Anthropic,
            LlmType::Groq,
            LlmType::Mistral,
        ] {
            assert_eq!(
                default_model_name(llm_type_name(llm_type)),
                Some(llm_type.default_model()),
                "{llm_type:?}"
            );
        }
        // Ollama's and an OpenAI-compatible server's window is not their model's.
        assert_eq!(default_model_name("Ollama"), None);
        assert_eq!(default_model_name("OpenAICompatible"), None);
    }
}
