//! The AI providers a call can go to, each under one name (Node's `LlmProviders`).
//!
//! Libraries spell a provider in several ways, and the OpenAI libraries say "openai" also when
//! the address they call is Azure's. So the server decides which provider it was when the call
//! arrives. The budgets, the filters and the usage pages go by the same names, and also find
//! what was stored under another spelling before.

use url::Url;

const OPENAI: &str = "openai";
const AZURE_OPENAI: &str = "azure.ai.openai";
const AZURE_AI_INFERENCE: &str = "azure.ai.inference";

/// A provider: its name in the GenAI conventions, what the product calls it, and the other
/// spellings it arrives under, in small letters.
struct Provider {
    name: &'static str,
    title: &'static str,
    aliases: &'static [&'static str],
}

const fn provider(
    name: &'static str,
    title: &'static str,
    aliases: &'static [&'static str],
) -> Provider {
    Provider {
        name,
        title,
        aliases,
    }
}

const PROVIDERS: [Provider; 20] = [
    provider(OPENAI, "OpenAI", &[]),
    provider(
        AZURE_OPENAI,
        "Azure OpenAI",
        &[
            "az.ai.openai",
            "azure_openai",
            "azure-openai",
            "azure.openai",
            "azureopenai",
            "azure",
        ],
    ),
    provider(
        AZURE_AI_INFERENCE,
        "Azure AI Inference",
        &[
            "az.ai.inference",
            "azure_ai_inference",
            "azure-ai-inference",
        ],
    ),
    provider("anthropic", "Anthropic", &[]),
    provider(
        "aws.bedrock",
        "Amazon Bedrock",
        &["aws_bedrock", "aws-bedrock", "bedrock"],
    ),
    provider(
        "gcp.vertex_ai",
        "Google Vertex AI",
        &["vertex_ai", "vertexai", "gcp.vertexai"],
    ),
    provider("gcp.gemini", "Gemini API", &["gemini"]),
    provider("gcp.gen_ai", "Google Gen AI", &[]),
    provider("cohere", "Cohere", &[]),
    provider("deepseek", "DeepSeek", &[]),
    provider("groq", "Groq", &[]),
    provider(
        "ibm.watsonx.ai",
        "IBM watsonx.ai",
        &["ibm_watsonx_ai", "watsonx"],
    ),
    provider("mistral_ai", "Mistral AI", &["mistralai", "mistral"]),
    provider("perplexity", "Perplexity", &[]),
    provider("x_ai", "xAI", &["xai"]),
    provider("github", "GitHub", &[]),
    provider("cursor", "Cursor", &[]),
    provider("microsoft.copilot", "Microsoft 365 Copilot", &[]),
    provider("openrouter", "OpenRouter", &[]),
    provider("ollama", "Ollama", &[]),
];

/// The hosts of Azure's AI services, by the provider a call to them goes to. The dot in front
/// keeps out hosts that only look alike.
const AZURE_HOST_SUFFIXES: [(&str, &str); 10] = [
    (".openai.azure.com", AZURE_OPENAI),
    (".openai.azure.us", AZURE_OPENAI),
    (".openai.azure.cn", AZURE_OPENAI),
    (".cognitiveservices.azure.com", AZURE_OPENAI),
    (".cognitiveservices.azure.us", AZURE_OPENAI),
    (".cognitiveservices.azure.cn", AZURE_OPENAI),
    (".services.ai.azure.com", AZURE_OPENAI),
    (".services.ai.azure.us", AZURE_OPENAI),
    (".models.ai.azure.com", AZURE_AI_INFERENCE),
    (".inference.ai.azure.com", AZURE_AI_INFERENCE),
];

/// The public addresses of the other providers.
const HOSTS: [(&str, &str); 12] = [
    ("api.openai.com", OPENAI),
    ("api.anthropic.com", "anthropic"),
    ("generativelanguage.googleapis.com", "gcp.gemini"),
    ("aiplatform.googleapis.com", VERTEX_AI),
    ("api.mistral.ai", "mistral_ai"),
    ("api.cohere.com", "cohere"),
    ("api.cohere.ai", "cohere"),
    ("api.groq.com", "groq"),
    ("api.deepseek.com", "deepseek"),
    ("api.x.ai", "x_ai"),
    ("api.perplexity.ai", "perplexity"),
    ("openrouter.ai", "openrouter"),
];

const VERTEX_AI: &str = "gcp.vertex_ai";
/// Vertex AI's addresses of one region, such as `us-central1-aiplatform.googleapis.com`.
const VERTEX_AI_REGION_SUFFIX: &str = "-aiplatform.googleapis.com";

/// Bedrock's addresses, `bedrock-runtime(-fips).<region>.amazonaws.com`: how they start.
pub const BEDROCK_HOST_PREFIX: &str = "bedrock-runtime";
/// How Bedrock's addresses end.
pub const BEDROCK_HOST_SUFFIX: &str = ".amazonaws.com";

fn find(spelling: &str) -> Option<&'static Provider> {
    let spelling = spelling.trim().to_lowercase();
    PROVIDERS
        .iter()
        .find(|known| known.name == spelling || known.aliases.contains(&spelling.as_str()))
}

/// The one name of the provider `spelling` stands for. A name that is not in the list stays as
/// it was sent, without the spaces around it.
pub fn llm_provider_name(spelling: &str) -> String {
    find(spelling).map_or_else(
        || spelling.trim().to_string(),
        |known| known.name.to_string(),
    )
}

/// The provider a call went to (`normalizeLlmProvider`): what its library reported, or Azure
/// when the library said "openai" or nothing and one of the `addresses` it called is Azure's.
pub(crate) fn llm_provider_of_call(reported: &str, addresses: &[&str]) -> String {
    let name = llm_provider_name(reported);
    if name.is_empty() || name == OPENAI {
        let azure = addresses
            .iter()
            .find_map(|address| azure_provider_of_host(&llm_endpoint_host(address)));
        if let Some(azure) = azure {
            return azure.to_string();
        }
    }
    name
}

/// Every value a provider may be stored under: its name, its other spellings, its title and the
/// value as given (`getLlmProviderStoredValues`).
pub fn llm_provider_stored_values(value: &str) -> Vec<String> {
    let given = value.trim();
    if given.is_empty() {
        return Vec::new();
    }
    let Some(known) = find(given) else {
        return vec![given.to_string()];
    };
    let mut values: Vec<String> = Vec::new();
    let spellings = std::iter::once(known.name)
        .chain(known.aliases.iter().copied())
        .chain([known.title, given]);
    for spelling in spellings {
        if !values.iter().any(|value| value == spelling) {
            values.push(spelling.to_string());
        }
    }
    values
}

/// The host in an address, in small letters: a bare host, one with a port, or a URL. Empty when
/// there is none (`getLlmEndpointHost`).
fn llm_endpoint_host(address: &str) -> String {
    let address = address.trim().to_lowercase();
    if address.contains("://") {
        return Url::parse(&address)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
    }
    let host_and_port = address.split('/').next().unwrap_or_default();
    if host_and_port.starts_with('[') {
        return host_and_port
            .split_inclusive(']')
            .next()
            .unwrap_or_default()
            .to_string();
    }
    host_and_port
        .split(':')
        .next()
        .unwrap_or_default()
        .to_string()
}

fn azure_provider_of_host(host: &str) -> Option<&'static str> {
    AZURE_HOST_SUFFIXES
        .iter()
        .find(|(suffix, _)| host.ends_with(suffix))
        .map(|(_, provider)| *provider)
}

/// The provider an address belongs to, if any (`getLlmProviderOfAddress`).
pub fn llm_provider_of_address(address: &str) -> Option<&'static str> {
    let host = llm_endpoint_host(address);
    if let Some(azure) = azure_provider_of_host(&host) {
        return Some(azure);
    }
    if let Some((_, provider)) = HOSTS.iter().find(|(known, _)| *known == host) {
        return Some(provider);
    }
    if host.ends_with(VERTEX_AI_REGION_SUFFIX) {
        return Some(VERTEX_AI);
    }
    (host.starts_with(BEDROCK_HOST_PREFIX) && host.ends_with(BEDROCK_HOST_SUFFIX))
        .then_some("aws.bedrock")
}

/// The providers' hosts that are known whole, for a query that looks for calls to them.
pub fn llm_provider_hosts() -> impl Iterator<Item = &'static str> {
    HOSTS.iter().map(|(host, _)| *host)
}

/// What the other hosts of providers end with, but for Bedrock's
/// ([`BEDROCK_HOST_PREFIX`], [`BEDROCK_HOST_SUFFIX`]).
pub fn llm_provider_host_suffixes() -> impl Iterator<Item = &'static str> {
    AZURE_HOST_SUFFIXES
        .iter()
        .map(|(suffix, _)| *suffix)
        .chain(std::iter::once(VERTEX_AI_REGION_SUFFIX))
}

#[cfg(test)]
mod tests;
