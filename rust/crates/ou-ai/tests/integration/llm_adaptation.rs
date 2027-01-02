//! What a completion is first sent before an endpoint has said otherwise, and how long what an
//! endpoint accepted is remembered, pinned to Node's `LLMService.getInitialRequestAdaptation`
//! and `requestAdaptationCache` (packages/Common/Server/Utils/LLM/LLMService.ts), with
//! `ClaudeModels` and `ClaudeModelId` (packages/Common/Server/Utils/LLM/ClaudeModels.ts,
//! packages/Common/Utils/LLM/ClaudeModelId.ts). The expectations were computed with Node 26.

use ou_ai::*;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use uuid::Uuid;

const SAMPLING: [&str; 3] = ["temperature", "top_k", "top_p"];

fn sampling() -> BTreeSet<String> {
    SAMPLING.iter().map(|param| (*param).to_string()).collect()
}

#[test]
fn a_claude_model_is_sent_what_its_version_takes() {
    // Name, whether it refuses sampling parameters, whether it thinks by default.
    for (model, rejects, thinks) in [
        ("claude-opus-4-7", true, false),
        ("claude-opus-4-6", false, false),
        ("claude-opus-4-1-20250805", false, false),
        ("claude-opus-4-20250514", false, false),
        ("claude-sonnet-4-5-20250929", false, false),
        ("claude-sonnet-5", true, true),
        ("claude-sonnet-5-5", true, true),
        ("claude-haiku-4-5", false, false),
        ("claude-haiku-5-0", true, true),
        ("claude-fable-1", true, true),
        ("claude-mythos", true, true),
        ("claude-opus", false, false),
        ("claude-opus-4abc", false, false),
        ("claude-opus-45x", false, false),
        ("claude-opus-4-5a", false, false),
        ("claude-opus-4-55a", false, false),
        ("claude-opus-4-123", false, false),
        ("claude-opus-4.7", true, false),
        ("us.anthropic.claude-sonnet-5-5-v1:0", true, true),
        ("anthropic/claude-opus-4.7", true, false),
        ("xclaude-opus-5", false, false),
        ("Claude-Opus-5", true, true),
        ("claude-opusx", false, false),
        ("claude-opus-abc", false, false),
        ("claude-claude-opus-5", true, true),
        ("claude-opus-99999999999", true, true),
        ("claude-3-5-sonnet", false, false),
        ("my-claude-sonnet-5x-claude-haiku-5", false, false),
        ("claude-sonnet-5-", true, true),
        ("claude-opus-5.10", true, true),
        ("claude-opus-4-07", true, false),
        ("\u{e9}-claude-mythos-1", true, true),
    ] {
        let anthropic = RequestAdaptation::for_model(LlmType::Anthropic, model);
        let expected_params = if rejects { sampling() } else { BTreeSet::new() };
        assert_eq!(
            (
                &anthropic.unsupported_params,
                anthropic.reserves_thinking_room
            ),
            (&expected_params, thinks),
            "{model}"
        );
        assert_eq!(anthropic.token_limit_param, TokenLimitParam::Default);
        assert_eq!(
            anthropic.anthropic_prompt_cache,
            AnthropicPromptCache::Conversation
        );
        // A Claude model refuses sampling on any wire, a gateway's included; only the Anthropic
        // wire reads whether it thinks.
        for wire in [LlmType::OpenAICompatible, LlmType::Ollama] {
            let elsewhere = RequestAdaptation::for_model(wire, model);
            assert_eq!(elsewhere.unsupported_params, expected_params, "{model}");
            assert!(!elsewhere.reserves_thinking_room, "{model}");
        }
    }
}

#[test]
fn a_reasoning_model_is_sent_max_completion_tokens_and_room_to_think() {
    for (model, reasons) in [
        ("o1", true),
        ("o3-mini", true),
        ("o4_mini", true),
        ("o3.5", true),
        ("O3", true),
        ("o", false),
        ("o1x", false),
        ("omni", false),
        ("gpt-5", true),
        ("GPT5-mini", true),
        ("gpt-5.1", true),
        ("gpt-4o", false),
        ("codex-mini-latest", true),
        ("Codex-Mini", true),
        ("oo1", false),
        ("o12", true),
        ("deepseek-r1", false),
        ("my-o3", false),
    ] {
        let expected = if reasons {
            TokenLimitParam::MaxCompletionTokens
        } else {
            TokenLimitParam::Default
        };
        for wire in [
            LlmType::OpenAI,
            LlmType::AzureOpenAI,
            LlmType::Groq,
            LlmType::Mistral,
            LlmType::OpenAICompatible,
        ] {
            let adaptation = RequestAdaptation::for_model(wire, model);
            assert_eq!(
                (
                    adaptation.token_limit_param,
                    adaptation.reserves_thinking_room
                ),
                (expected, reasons),
                "{model} on {wire:?}"
            );
            // Its sampling parameters are left out only once it refuses them.
            assert!(adaptation.unsupported_params.is_empty(), "{model}");
        }
        // Not on Ollama's wire, nor Anthropic's.
        for wire in [LlmType::Ollama, LlmType::Anthropic] {
            let adaptation = RequestAdaptation::for_model(wire, model);
            assert_eq!(
                (
                    adaptation.token_limit_param,
                    adaptation.reserves_thinking_room
                ),
                (TokenLimitParam::Default, false),
                "{model} on {wire:?}"
            );
        }
    }
}

#[test]
fn what_an_endpoint_accepted_is_remembered_for_an_hour() {
    let cache = RequestAdaptationCache::new();
    assert!(cache.is_empty());
    let learned = RequestAdaptation {
        token_limit_param: TokenLimitParam::MaxTokens,
        ..RequestAdaptation::for_model(LlmType::OpenAI, "gpt-4o")
    };
    let t0 = Instant::now();
    let base = "https://llm.example/v1";
    cache.store_at(None, LlmType::OpenAI, base, "gpt-4o", learned.clone(), t0);
    let read = |at: Instant, base: &str, model: &str| {
        cache.get_or_init_at(None, LlmType::OpenAI, base, model, at)
    };
    assert_eq!(
        read(t0 + Duration::from_secs(3_599), base, "gpt-4o"),
        learned
    );
    // Keyed by the Base URL as configured and the model name as written.
    let fresh = RequestAdaptation::for_model(LlmType::OpenAI, "gpt-4o");
    assert_eq!(read(t0, "https://llm.example/v1/", "gpt-4o"), fresh);
    assert_eq!(read(t0, base, "GPT-4o"), fresh);
    // And by the project whose calls learned it.
    let of_a_project = Some(Uuid::new_v4());
    assert_eq!(
        cache.get_or_init_at(of_a_project, LlmType::OpenAI, base, "gpt-4o", t0),
        fresh
    );
    assert_eq!(
        cache.get_or_init_at(None, LlmType::AzureOpenAI, base, "gpt-4o", t0),
        RequestAdaptation::for_model(LlmType::AzureOpenAI, "gpt-4o")
    );
    // After an hour it is asked again, and forgotten.
    assert_eq!(read(t0 + ADAPTATION_CACHE_TTL, base, "gpt-4o"), fresh);
    assert!(cache.is_empty());
    assert_eq!(read(t0, base, "gpt-4o"), fresh);
    // Without a time, now.
    cache.store(None, LlmType::OpenAI, base, "gpt-4o", learned.clone());
    assert_eq!(
        cache.get_or_init(None, LlmType::OpenAI, base, "gpt-4o"),
        learned
    );
}

#[test]
fn at_most_so_many_endpoints_are_remembered_the_oldest_let_go_first() {
    let cache = RequestAdaptationCache::new();
    let t0 = Instant::now();
    let learned = RequestAdaptation {
        token_limit_param: TokenLimitParam::MaxTokens,
        ..RequestAdaptation::default()
    };
    let model = |n: usize| format!("model-{n}");
    for n in 0..MAX_ADAPTATION_CACHE_ENTRIES {
        cache.store_at(None, LlmType::OpenAI, "", &model(n), learned.clone(), t0);
    }
    // Learning again what is remembered keeps its place.
    cache.store_at(None, LlmType::OpenAI, "", &model(0), learned.clone(), t0);
    assert_eq!(cache.len(), MAX_ADAPTATION_CACHE_ENTRIES);
    cache.store_at(None, LlmType::OpenAI, "", "one-more", learned.clone(), t0);
    assert_eq!(cache.len(), MAX_ADAPTATION_CACHE_ENTRIES);
    let read = |model: &str| cache.get_or_init_at(None, LlmType::OpenAI, "", model, t0);
    assert_eq!(
        read(&model(0)),
        RequestAdaptation::for_model(LlmType::OpenAI, &model(0))
    );
    assert_eq!(read(&model(1)), learned);
    assert_eq!(read("one-more"), learned);
}
