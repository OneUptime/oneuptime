//! What a call to an AI model costs, and which price a model's name finds, against what Node
//! says of each model of its price list: `Scripts/RustCodegen/GenerateLlmModelPrices.js` writes
//! that down (#17253).

use ou_telemetry::{builtin_llm_pricing_catalog, LlmModelPriceService};
use serde::Deserialize;
use std::collections::BTreeSet;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Deserialize)]
struct Node {
    /// A model, its prompt, answer, cache read and cache write tokens, and the cost in USD.
    calls: Vec<(String, i32, i32, i32, i32, f64)>,
    /// A model's name, and the price it finds.
    names: Vec<(String, Option<String>)>,
}

fn node() -> Result<Node, serde_json::Error> {
    serde_json::from_str(include_str!("../fixtures/node_llm_call_costs.json"))
}

#[test]
fn a_call_to_any_model_costs_what_node_says() -> TestResult {
    let calls = node()?.calls;
    let wrong: Vec<String> = calls
        .iter()
        .filter_map(|call| {
            let (model, prompt, answer, read, written, cost) = call;
            let here = LlmModelPriceService::compute_cost_usd(
                model,
                *prompt,
                *answer,
                *read,
                *written,
                &[],
            );
            (here != Some(*cost)).then(|| format!("{call:?}: {here:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{} wrong: {wrong:#?}", wrong.len());
    let called: BTreeSet<&str> = calls.iter().map(|call| call.0.as_str()).collect();
    let priced: BTreeSet<&str> = builtin_llm_pricing_catalog()
        .iter()
        .map(|price| price.model_prefix.as_str())
        .collect();
    assert_eq!(called, priced);
    Ok(())
}

#[test]
fn a_long_prompt_pays_its_price_for_every_token() {
    let cost = |prompt, read, written| {
        LlmModelPriceService::compute_cost_usd("gpt-5.4", prompt, 1_000, read, written, &[])
    };
    // 2.50 and 15 USD a million up to 272,000 tokens, 5 and 22.50 past them.
    assert_eq!(cost(272_000, 0, 0), Some(0.695));
    assert_eq!(cost(272_001, 0, 0), Some(1.382505));
    // Tokens of the cache are of the prompt: 0.25 USD a million, then 0.50.
    assert_eq!(cost(272_000, 271_000, 0), Some(0.08525));
    assert_eq!(cost(272_001, 271_001, 0), Some(0.1630005));
    // Also when the call says only them.
    assert_eq!(cost(0, 271_000, 1_000), Some(0.08525));
    assert_eq!(cost(0, 271_001, 1_000), Some(0.1630005));
}

#[test]
fn a_models_name_finds_the_price_it_finds_on_node() -> TestResult {
    for (name, price) in node()?.names {
        let found = LlmModelPriceService::find_price(&name, &[]).map(|price| price.model_prefix);
        assert_eq!(found, price, "{name:?}");
    }
    Ok(())
}
