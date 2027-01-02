//! What an AI call costs, from its tokens and the list price of its model
//! (`Common/Types/Telemetry/LlmCostCatalog.ts`).

use crate::llm_calls::claude_model_version;
use ou_config::js::{trim, utf16_len};
use serde::Deserialize;
use std::iter::successors;
use std::sync::{Arc, LazyLock};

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

/// The prices that a project set itself (`sanitizeOverrides`), ready to be looked up: made once,
/// when they are read, and shared by all the calls that they price. A project may have thousands.
///
/// Each keeps its prefix, trimmed and lowercased, and its input and output prices if both are
/// finite and not negative - and nothing else, so its cached tokens are priced as input.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LlmPriceOverrides(Arc<[PriceOverride]>);

#[derive(Debug, PartialEq)]
struct PriceOverride {
    price: LlmModelPrice,
    /// Which has the longest of the other prefixes that its own starts with.
    shorter: Option<usize>,
}

impl LlmPriceOverrides {
    /// Of `prices` with the same prefix the first one counts.
    pub fn new(prices: Vec<LlmModelPrice>) -> Self {
        let usable = |price: f64| price.is_finite() && price >= 0.0;
        let mut prices: Vec<LlmModelPrice> = prices
            .into_iter()
            .map(|price| LlmModelPrice {
                model_prefix: trim(&price.model_prefix).to_lowercase(),
                input_price_per_million: price.input_price_per_million,
                output_price_per_million: price.output_price_per_million,
                ..LlmModelPrice::default()
            })
            .filter(|price| {
                !price.model_prefix.is_empty()
                    && usable(price.input_price_per_million)
                    && usable(price.output_price_per_million)
            })
            .collect();
        prices.sort_by(|a, b| a.model_prefix.cmp(&b.model_prefix));
        prices.dedup_by(|later, first| later.model_prefix == first.model_prefix);
        let mut sorted: Vec<PriceOverride> = Vec::with_capacity(prices.len());
        for price in prices {
            let shorter = Self::longest_start(&sorted, sorted.len(), &price.model_prefix);
            sorted.push(PriceOverride { price, shorter });
        }
        Self(sorted.into())
    }

    /// The price with the longest prefix that `name` starts with.
    fn find(&self, name: &str) -> Option<&LlmModelPrice> {
        let before = |own: &PriceOverride| own.price.model_prefix.as_str() <= name;
        let count = self.0.partition_point(before);
        let found = self.0.get(Self::longest_start(&self.0, count, name)?)?;
        Some(&found.price)
    }

    /// Which of the first `count` of `sorted`, which come before `name`, has the longest prefix
    /// that `name` starts with. All that is sorted between a prefix and a name that starts with it
    /// starts with it too, so it is the last of them or one that the last one starts with.
    fn longest_start(sorted: &[PriceOverride], count: usize, name: &str) -> Option<usize> {
        successors(count.checked_sub(1), |at| sorted.get(*at)?.shorter).find(|at| {
            let own = sorted.get(*at);
            own.is_some_and(|own| name.starts_with(&own.price.model_prefix))
        })
    }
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
    pub fn find_price(model: &str, overrides: &LlmPriceOverrides) -> Option<LlmModelPrice> {
        let mut best: Option<(&LlmModelPrice, bool)> = None;
        for cand in Self::normalized_candidates(model) {
            let longest = overrides.find(&cand).filter(|entry| {
                best.is_none_or(|(b, is_override)| {
                    let (len, best_len) =
                        (utf16_len(&entry.model_prefix), utf16_len(&b.model_prefix));
                    len > best_len || (len == best_len && !is_override)
                })
            });
            if let Some(entry) = longest {
                best = Some((entry, true));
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

    /// Computes estimated USD cost rounded to 8 decimal places, or `None` if model unknown/0 tokens.
    pub fn compute_cost_usd(
        model: &str,
        input_tokens: i32,
        output_tokens: i32,
        cache_read_tokens: i32,
        cache_write_tokens: i32,
        overrides: &LlmPriceOverrides,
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
