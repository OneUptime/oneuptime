//! What a model call's tokens count for, as Node's `AiTokenCount` counts them: a token
//! read from the provider's prompt cache counts at what the call's model charges for it
//! against a fresh input token (a tenth on most current models), one written to the cache
//! at what writing costs, and every other token as one. A model the price catalog does not
//! know counts a read as a tenth and a write as five fourths.
//!
//! The daily AI limits, the autonomous token budgets and the price of a billed call are all
//! counted this way, from each model's sums apart: the AI Logs group them by model, and the
//! running count of a day in Valkey keeps them by model (`daily_usage`).

use ou_telemetry::{LlmModelPriceService, LlmPriceOverrides};

/// A fraction a token is counted at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiTokenWeight {
    /// Its numerator.
    pub numerator: u64,
    /// Its denominator, never 0.
    pub denominator: u64,
}

/// What a token read from the cache counts for when the model's price is not known.
pub const CACHE_READ_TOKEN_WEIGHT: AiTokenWeight = AiTokenWeight {
    numerator: 1,
    denominator: 10,
};

/// What a token written to the cache counts for when the model's price is not known.
pub const CACHE_WRITE_TOKEN_WEIGHT: AiTokenWeight = AiTokenWeight {
    numerator: 5,
    denominator: 4,
};

/// What a fresh token counts for.
pub const FRESH_TOKEN_WEIGHT: AiTokenWeight = AiTokenWeight {
    numerator: 1,
    denominator: 1,
};

/// The denominator a priced model's weights are reduced from.
const MODEL_WEIGHT_DENOMINATOR: u64 = 1_000_000;

/// One model's tokens, summed: what an AI Log row records, or the sum of a day's rows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiTokenUsageSum {
    /// Every token of the calls (`LlmLog.totalTokens`).
    pub total_tokens: u64,
    /// The tokens read from the provider's prompt cache (`cachedInputTokens`).
    pub cached_input_tokens: u64,
    /// The tokens written to it (`cacheCreationTokens`).
    pub cache_creation_tokens: u64,
    /// The model (`LlmLog.modelName`); `None` for calls that named none.
    pub model_name: Option<String>,
}

/// The weights of a model's cached tokens (Node's `AiTokenCacheWeights`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiTokenCacheWeights {
    /// A token read from the cache.
    pub read: AiTokenWeight,
    /// A token written to it.
    pub write: AiTokenWeight,
    /// Whether the weights come from the model's price.
    pub is_model_priced: bool,
}

/// The weights of a model the catalog does not price.
pub const DEFAULT_CACHE_TOKEN_WEIGHTS: AiTokenCacheWeights = AiTokenCacheWeights {
    read: CACHE_READ_TOKEN_WEIGHT,
    write: CACHE_WRITE_TOKEN_WEIGHT,
    is_model_priced: false,
};

/// The tokens `usage` counts for (`AiTokenCount.count`).
pub fn count(usage: &AiTokenUsageSum) -> u64 {
    let fresh = usage
        .total_tokens
        .saturating_sub(usage.cached_input_tokens)
        .saturating_sub(usage.cache_creation_tokens);
    let weights = cache_weights(usage.model_name.as_deref());
    fresh
        .saturating_add(weigh(usage.cached_input_tokens, weights.read))
        .saturating_add(weigh(usage.cache_creation_tokens, weights.write))
}

/// The tokens `sums` count for together: each model's at its own weights.
pub fn count_all(sums: &[AiTokenUsageSum]) -> u64 {
    sums.iter().map(count).fold(0, u64::saturating_add)
}

/// The weights of `model_name`'s cached tokens: from its price in the catalog when it has an
/// input price above nothing and a cache-read price (a write without a price of its own
/// counts as a fresh token), else the defaults.
pub fn cache_weights(model_name: Option<&str>) -> AiTokenCacheWeights {
    let name = model_name.map(str::trim).unwrap_or_default();
    let price = (!name.is_empty())
        .then(|| LlmModelPriceService::find_price(name, &LlmPriceOverrides::default()))
        .flatten();
    let Some(price) = price else {
        return DEFAULT_CACHE_TOKEN_WEIGHTS;
    };
    let input = price.input_price_per_million;
    match price.cache_read_price_per_million {
        Some(read) if is_price(read) && is_price(input) && input > 0.0 => AiTokenCacheWeights {
            read: to_weight(read, input),
            write: price
                .cache_write_price_per_million
                .filter(|write| is_price(*write))
                .map_or(FRESH_TOKEN_WEIGHT, |write| to_weight(write, input)),
            is_model_priced: true,
        },
        _ => DEFAULT_CACHE_TOKEN_WEIGHTS,
    }
}

/// A count as a whole number of tokens, as Node's `AiTokenCount.toTokenCount` reads text a
/// SQL sum or Valkey answers: a finite number above 0, rounded down; anything else is 0.
pub fn to_token_count(text: &str) -> u64 {
    match text.trim().parse::<f64>() {
        // Saturating: no count reaches u64's bound.
        Ok(parsed) if parsed.is_finite() && parsed > 0.0 => parsed.floor() as u64,
        _ => 0,
    }
}

fn is_price(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

/// `price` against `input`, as a fraction over a millionth, reduced: a price that rounds to
/// nothing weighs nothing (`0/1`).
fn to_weight(price: f64, input: f64) -> AiTokenWeight {
    // JavaScript's Math.round, for a value that is never negative here; a cache price more
    // than u64 can hold above the input price saturates.
    let numerator = ((price / input) * MODEL_WEIGHT_DENOMINATOR as f64 + 0.5).floor() as u64;
    let divisor = greatest_common_divisor(numerator, MODEL_WEIGHT_DENOMINATOR);
    AiTokenWeight {
        numerator: numerator / divisor,
        denominator: MODEL_WEIGHT_DENOMINATOR / divisor,
    }
}

fn greatest_common_divisor(a: u64, b: u64) -> u64 {
    let (mut x, mut y) = (a, b);
    while y != 0 {
        (x, y) = (y, x % y);
    }
    x
}

/// `tokens` at `weight`, rounded up.
fn weigh(tokens: u64, weight: AiTokenWeight) -> u64 {
    if tokens == 0 || weight.numerator == 0 {
        return 0;
    }
    let weighed = (u128::from(tokens) * u128::from(weight.numerator))
        .div_ceil(u128::from(weight.denominator));
    u64::try_from(weighed).unwrap_or(u64::MAX)
}
