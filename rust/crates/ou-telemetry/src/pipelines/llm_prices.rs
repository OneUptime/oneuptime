//! What an AI call costs, from its tokens and the list price of its model
//! (`Common/Types/Telemetry/LlmCostCatalog.ts`).

use crate::llm_calls::claude_model_version;
use ou_config::js::{trim, utf16_len};
use serde::Deserialize;
use std::sync::LazyLock;

/// The list prices of `LlmCostCatalog.ts`, written there by
/// `Scripts/RustCodegen/GenerateLlmModelPrices.js`.
static LIST_PRICES: LazyLock<Vec<LlmModelPrice>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../llm_model_prices.json")).unwrap_or_else(|error| {
        tracing::error!("The prices of the AI models could not be read: {error}");
        Vec::new()
    })
});

/// What a model costs, in USD for a million tokens (`LlmModelPrice`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct LlmModelPrice {
    /// What the names of the model start with, in lower case (`gpt-4o-mini`, `claude-sonnet-4-5`).
    #[serde(rename = "modelPrefix")]
    pub model_prefix: String,
    /// Of a token of the prompt.
    #[serde(rename = "inputPricePerMillionTokensInUSD")]
    pub input_price_per_million: f64,
    /// Of a token of the answer.
    #[serde(rename = "outputPricePerMillionTokensInUSD")]
    pub output_price_per_million: f64,
    /// Of a token read from the provider's prompt cache; without one, the input price.
    #[serde(rename = "cacheReadPricePerMillionTokensInUSD")]
    pub cache_read_price_per_million: Option<f64>,
    /// Of a token written to it; without one, the input price.
    #[serde(rename = "cacheWritePricePerMillionTokensInUSD")]
    pub cache_write_price_per_million: Option<f64>,
    /// What a call with a long prompt costs, when that is another price.
    #[serde(rename = "longPrompt")]
    pub long_prompt: Option<LlmLongPromptPrice>,
}

/// What a call costs from a prompt length on (`LlmLongPromptPrice`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct LlmLongPromptPrice {
    /// The first length, in tokens and cached ones counted, that pays these prices.
    #[serde(rename = "fromPromptTokens")]
    pub from_prompt_tokens: u32,
    /// As [`LlmModelPrice::input_price_per_million`].
    #[serde(rename = "inputPricePerMillionTokensInUSD")]
    pub input_price_per_million: f64,
    /// As [`LlmModelPrice::output_price_per_million`].
    #[serde(rename = "outputPricePerMillionTokensInUSD")]
    pub output_price_per_million: f64,
    /// As [`LlmModelPrice::cache_read_price_per_million`].
    #[serde(rename = "cacheReadPricePerMillionTokensInUSD")]
    pub cache_read_price_per_million: Option<f64>,
    /// As [`LlmModelPrice::cache_write_price_per_million`].
    #[serde(rename = "cacheWritePricePerMillionTokensInUSD")]
    pub cache_write_price_per_million: Option<f64>,
}

/// The prices one call pays (`LlmCallPrices`).
struct CallPrices {
    input: f64,
    output: f64,
    cache_read: f64,
    cache_write: f64,
}

impl LlmModelPrice {
    /// The prices of a call with a prompt of `prompt_tokens` (`LlmCostCatalogUtil.callPrices`):
    /// a long prompt pays the long price for the whole call.
    fn of_call(&self, prompt_tokens: f64) -> CallPrices {
        let (input, output, cache_read, cache_write) = match &self.long_prompt {
            Some(long) if prompt_tokens >= f64::from(long.from_prompt_tokens) => (
                long.input_price_per_million,
                long.output_price_per_million,
                long.cache_read_price_per_million,
                long.cache_write_price_per_million,
            ),
            _ => (
                self.input_price_per_million,
                self.output_price_per_million,
                self.cache_read_price_per_million,
                self.cache_write_price_per_million,
            ),
        };
        CallPrices {
            input,
            output,
            cache_read: cache_read.unwrap_or(input),
            cache_write: cache_write.unwrap_or(input),
        }
    }
}

/// The list prices of the models OneUptime knows.
pub fn builtin_llm_pricing_catalog() -> &'static [LlmModelPrice] {
    &LIST_PRICES
}

/// What a cloud or a gateway writes before a model's name (`us.anthropic.claude-...`).
const ROUTING_PREFIX_TOKENS: &[&str] = &[
    "us",
    "eu",
    "apac",
    "jp",
    "au",
    "global",
    "anthropic",
    "openai",
    "google",
    "meta",
    "amazon",
    "mistral",
    "mistralai",
    "cohere",
    "ai21",
    "deepseek",
    "xai",
    "azure",
    "models",
];

/// The longest name that is looked up, in bytes: several times what the longest ones come to, a
/// cloud's path of resources or an ARN, and a project's own prefix has at most 100 characters. Each
/// routing token before a name makes another name of it, nearly as long.
const LONGEST_MODEL_NAME: usize = 512;

fn push_unique(candidates: &mut Vec<String>, candidate: String) {
    if !candidates.contains(&candidate) {
        candidates.push(candidate);
    }
}

/// Finds a model's price, prices a call, and reads an AI call's columns off its span
/// (`LlmModelPriceService::enrich_span`).
#[derive(Debug, Default)]
pub struct LlmModelPriceService;

impl LlmModelPriceService {
    /// The names `model` is looked up by (`normalizedCandidates`): as written, without the path
    /// and the routing tokens before it, and for a Claude model the id Anthropic's API gives it
    /// (`anthropic/claude-sonnet-4.5` is `claude-sonnet-4-5`). A gateway's own name for a Claude
    /// model is not read so: the gateway charges its own way. A name longer than any model's has
    /// none, as an unknown model has no price.
    pub fn normalized_candidates(model: &str) -> Vec<String> {
        let model = trim(model);
        if model.is_empty() || model.len() > LONGEST_MODEL_NAME {
            return Vec::new();
        }
        let norm = model.to_lowercase();
        let mut cands = vec![norm.clone()];
        let last_seg = norm
            .rsplit_once('/')
            .map_or(norm.as_str(), |(_, last)| last);
        if !last_seg.is_empty() {
            push_unique(&mut cands, last_seg.to_string());
        }
        for base in cands.clone() {
            let mut rem = base.as_str();
            while let Some(dot) = rem.find('.').filter(|&dot| dot > 0) {
                if !ROUTING_PREFIX_TOKENS.contains(&&rem[..dot]) {
                    break;
                }
                rem = &rem[dot + 1..];
                if !rem.is_empty() {
                    push_unique(&mut cands, rem.to_string());
                }
            }
        }
        for cand in cands.clone() {
            if cand.starts_with("claude-") {
                if let Some(id) = claude_model_version(&cand).and_then(|version| version.api_id()) {
                    push_unique(&mut cands, id);
                }
            }
        }
        cands
    }

    /// Word-boundary & later-version guard for built-in catalog entries:
    /// `"gpt-5"` matches `"gpt-5"` / `"gpt-5-20250807"` but NEVER `"gpt-5.4"` or `"gpt-5-mini"`.
    pub fn builtin_prefix_matches(prefix: &str, candidate: &str) -> bool {
        if prefix.is_empty() || !candidate.starts_with(prefix) {
            return false;
        }
        let rest = &candidate[prefix.len()..];
        if rest.is_empty() {
            return true;
        }
        // Continues the same word? (e.g. "gpt-4" vs "gpt-4o")
        if rest
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric())
        {
            return false;
        }
        // Prefix ends in a digit and rest starts with a minor version `.N` or `-1..99` (not date/0-prefixed)?
        let ends_digit = prefix.as_bytes().last().is_some_and(u8::is_ascii_digit);
        if ends_digit {
            if rest.starts_with('.') && rest.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
                return false;
            }
            if let Some(after_dash) = rest.strip_prefix('-') {
                let digits_len = after_dash.bytes().take_while(u8::is_ascii_digit).count();
                if (1..=2).contains(&digits_len)
                    && !after_dash.starts_with('0')
                    && after_dash
                        .as_bytes()
                        .get(digits_len)
                        .is_none_or(|b| !b.is_ascii_alphanumeric())
                {
                    return false;
                }
            }
        }
        true
    }

    /// Finds the best price entry across project custom overrides and the
    /// built-in catalog, as Node's `findPriceForModel`: the longest prefix
    /// wins (in UTF-16 units); on equal length, a project override beats a
    /// built-in entry.
    pub fn find_price(model: &str, overrides: &[LlmModelPrice]) -> Option<LlmModelPrice> {
        let overrides = Self::sanitize_overrides(overrides);
        let mut best: Option<(&LlmModelPrice, bool)> = None;
        for cand in Self::normalized_candidates(model) {
            for entry in &overrides {
                if cand.starts_with(&entry.model_prefix)
                    && best.is_none_or(|(b, is_override)| {
                        let (len, best_len) =
                            (utf16_len(&entry.model_prefix), utf16_len(&b.model_prefix));
                        len > best_len || (len == best_len && !is_override)
                    })
                {
                    best = Some((entry, true));
                }
            }
            for entry in builtin_llm_pricing_catalog() {
                if Self::builtin_prefix_matches(&entry.model_prefix, &cand)
                    && best.is_none_or(|(b, _)| {
                        utf16_len(&entry.model_prefix) > utf16_len(&b.model_prefix)
                    })
                {
                    best = Some((entry, false));
                }
            }
        }
        best.map(|(price, _)| price.clone())
    }

    /// Node's `sanitizeOverrides`: an override keeps its prefix, trimmed and
    /// lowercased, and its input and output prices if both are finite and
    /// not negative - and nothing else, so its cached tokens are priced as
    /// input.
    fn sanitize_overrides(overrides: &[LlmModelPrice]) -> Vec<LlmModelPrice> {
        let usable = |price: f64| price.is_finite() && price >= 0.0;
        overrides
            .iter()
            .map(|ov| LlmModelPrice {
                model_prefix: trim(&ov.model_prefix).to_lowercase(),
                input_price_per_million: ov.input_price_per_million,
                output_price_per_million: ov.output_price_per_million,
                ..LlmModelPrice::default()
            })
            .filter(|ov| {
                !ov.model_prefix.is_empty()
                    && usable(ov.input_price_per_million)
                    && usable(ov.output_price_per_million)
            })
            .collect()
    }

    /// Computes estimated USD cost rounded to 8 decimal places, or `None` if model unknown/0 tokens.
    pub fn compute_cost_usd(
        model: &str,
        input_tokens: i32,
        output_tokens: i32,
        cache_read_tokens: i32,
        cache_write_tokens: i32,
        overrides: &[LlmModelPrice],
    ) -> Option<f64> {
        let cr = cache_read_tokens.max(0) as f64;
        let cw = cache_write_tokens.max(0) as f64;
        let out = output_tokens.max(0) as f64;
        let prompt = (input_tokens.max(0) as f64).max(cr + cw);
        if prompt == 0.0 && out == 0.0 {
            return None;
        }
        let price = Self::find_price(model, overrides)?;
        let prices = price.of_call(prompt);
        let cost = ((prompt - cr - cw) * prices.input
            + cr * prices.cache_read
            + cw * prices.cache_write
            + out * prices.output)
            / 1_000_000.0;
        Some((cost * 1e8).round() / 1e8)
    }
}
