//! `LLMClient` against fake providers on 127.0.0.1, compared with Node's
//! LLMService (packages/Common/Server/Utils/LLM/LLMService.ts) and
//! LlmProviderEndpoint (packages/Common/Utils/LLM/LlmProviderEndpoint.ts).

use ou_ai::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ALL_TYPES: [LlmType; 7] = [
    LlmType::OpenAI,
    LlmType::AzureOpenAI,
    LlmType::Anthropic,
    LlmType::Groq,
    LlmType::Mistral,
    LlmType::Ollama,
    LlmType::OpenAICompatible,
];

fn config(llm_type: LlmType) -> LLMProviderConfig {
    LLMProviderConfig {
        llm_type,
        api_key: None,
        base_url: None,
        model_name: None,
        is_global_provider: false,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    }
}

#[test]
fn a_provider_without_a_model_name_asks_for_nodes_default_model() {
    // LLMService: defaultModels (OpenAI, Groq, Mistral),
    // AZURE_OPENAI_DEFAULT_DEPLOYMENT, ANTHROPIC_DEFAULT_MODEL and Ollama's
    // "llama3.1".
    let expected = [
        (LlmType::OpenAI, "gpt-5.1"),
        (LlmType::AzureOpenAI, "gpt-4o"),
        (LlmType::Anthropic, "claude-sonnet-5-5"),
        (LlmType::Groq, "llama-3.3-70b-versatile"),
        (LlmType::Mistral, "mistral-large-latest"),
        (LlmType::Ollama, "llama3.1"),
    ];
    for (llm_type, model) in expected {
        assert_eq!(llm_type.default_model(), model, "{llm_type:?}");
        assert_eq!(config(llm_type).effective_model(), model, "{llm_type:?}");
    }
}
