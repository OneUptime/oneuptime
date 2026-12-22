//! What an account's cost summary (`CloudAccount.costSummary`) says of the
//! currency its figures are in (`Types/Cloud/CloudCost`): the rule Costs,
//! the API and the reports all count accounts by.

use super::numbers::locale_compare;
use serde_json::Value;
use std::collections::BTreeMap;

/// The currency figures are in when nothing says otherwise.
pub const CLOUD_COST_DEFAULT_CURRENCY: &str = "USD";

/// Whether a connection could read an account's costs (`CloudCostState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostState {
    /// It did.
    Reading,
    /// Its access may not read them yet.
    NotAllowed,
    /// The cloud has nothing to read until someone sets it up.
    NotSetUp,
    /// The cloud answered with an error.
    Failed,
    /// Its first figures wait their turn.
    Queued,
}

impl CostState {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "reading" => Some(Self::Reading),
            "not-allowed" => Some(Self::NotAllowed),
            "not-set-up" => Some(Self::NotSetUp),
            "failed" => Some(Self::Failed),
            "queued" => Some(Self::Queued),
            _ => None,
        }
    }
}

/// What a summary says of its currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostSummaryCurrency {
    /// Whether its costs could be read.
    pub state: CostState,
    /// The currency it is billed in.
    pub currency: String,
    /// Whether its cloud said what its costs came to in US dollars.
    pub has_usd: bool,
}

/// A stored summary's currency, read back: `None` when there is none or it
/// is malformed (`readCloudAccountCostSummary`).
pub fn read_summary_currency(value: Option<&Value>) -> Option<CostSummaryCurrency> {
    let record = value?.as_object()?;
    let state = CostState::parse(record.get("state")?.as_str()?)?;
    let currency = record
        .get("currency")
        .and_then(Value::as_str)
        .filter(|currency| !currency.is_empty())
        .unwrap_or(CLOUD_COST_DEFAULT_CURRENCY)
        .to_string();
    let has_usd = record.get("inUsd").is_some_and(Value::is_object);
    Some(CostSummaryCurrency {
        state,
        currency,
        has_usd,
    })
}

/// Whether `currency` is US dollars (`isCloudCostUsd`).
pub fn is_usd(currency: &str) -> bool {
    currency
        .trim()
        .eq_ignore_ascii_case(CLOUD_COST_DEFAULT_CURRENCY)
}

/// Whether a summary has figures in `currency`: its own, or the US dollars
/// its cloud converted them to (`getCloudAccountCostSummaryInCurrency`).
pub fn has_figures_in(summary: &CostSummaryCurrency, currency: &str) -> bool {
    let wanted = currency.trim().to_uppercase();
    summary.currency.trim().to_uppercase() == wanted || (is_usd(&wanted) && summary.has_usd)
}

/// Whether a summary's figures in `currency` are its cloud's conversion of
/// them (`isCloudAccountCostSummaryConverted`).
pub fn is_converted(summary: &CostSummaryCurrency, currency: &str) -> bool {
    !summary
        .currency
        .trim()
        .eq_ignore_ascii_case(currency.trim())
        && has_figures_in(summary, currency)
}

/// The currency figures over several accounts are in
/// (`getCloudCostTotalsCurrency`): the one that counts the most of the
/// accounts read, an account counting in the currency it is billed in and
/// in US dollars too where its cloud converted its costs; of two that count
/// as many, the one more are billed in, then the alphabetically first.
pub fn totals_currency<'a>(summaries: impl IntoIterator<Item = &'a CostSummaryCurrency>) -> String {
    let mut counted: BTreeMap<String, usize> = BTreeMap::new();
    let mut billed: BTreeMap<String, usize> = BTreeMap::new();
    for summary in summaries {
        if summary.state != CostState::Reading {
            continue;
        }
        let currency = summary.currency.to_uppercase();
        *billed.entry(currency.clone()).or_default() += 1;
        *counted.entry(currency.clone()).or_default() += 1;
        if !is_usd(&currency) && summary.has_usd {
            *counted
                .entry(CLOUD_COST_DEFAULT_CURRENCY.to_string())
                .or_default() += 1;
        }
    }
    let mut ranked: Vec<(String, usize)> = counted.into_iter().collect();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| billed.get(&b.0).cmp(&billed.get(&a.0)))
            .then_with(|| locale_compare(&a.0, &b.0))
    });
    ranked.into_iter().next().map_or_else(
        || CLOUD_COST_DEFAULT_CURRENCY.to_string(),
        |(currency, _)| currency,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn summary(value: Value) -> CostSummaryCurrency {
        read_summary_currency(Some(&value)).unwrap_or(CostSummaryCurrency {
            state: CostState::Failed,
            currency: String::new(),
            has_usd: false,
        })
    }

    #[test]
    fn accounts_are_counted_in_the_currency_most_of_them_are_in() {
        let eur = summary(json!({"state": "reading", "currency": "EUR"}));
        let eur_in_usd = summary(json!({"state": "reading", "currency": "EUR", "inUsd": {}}));
        let usd = summary(json!({"state": "reading", "currency": "USD"}));
        let failed = summary(json!({"state": "failed", "currency": "GBP"}));
        assert_eq!(totals_currency([&eur, &eur, &usd]), "EUR");
        // Two billed in euros and one in dollars, the euros converted: dollars count all three.
        assert_eq!(totals_currency([&eur_in_usd, &eur_in_usd, &usd]), "USD");
        // A tie goes to the currency more are billed in, then the first.
        assert_eq!(totals_currency([&eur_in_usd, &usd]), "USD");
        assert_eq!(totals_currency([&failed]), "USD");
        assert_eq!(totals_currency([]), "USD");
        assert!(is_converted(&eur_in_usd, "USD"));
        assert!(!is_converted(&eur, "USD"));
        assert!(read_summary_currency(Some(&json!({"state": "maybe"}))).is_none());
        assert_eq!(summary(json!({"state": "reading"})).currency, "USD");
    }
}
