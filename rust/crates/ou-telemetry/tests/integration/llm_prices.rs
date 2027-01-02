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

/// What a name is looked up by is as long as the name for each word a cloud writes before it, so a
/// long name of nothing but such words came to gigabytes of names.
#[test]
fn a_name_longer_than_any_model_s_is_looked_up_by_nothing() {
    let looked_up = |name: &str| LlmModelPriceService::normalized_candidates(name);
    let bytes = |name: &str| looked_up(name).iter().map(String::len).sum::<usize>();
    let of_clouds = |times: usize| format!("{}gpt-4o", "us.".repeat(times));

    assert_eq!(bytes(&of_clouds(1_000)), 0);
    assert_eq!(bytes(&of_clouds(2_000)), 0);
    assert_eq!(
        LlmModelPriceService::compute_cost_usd(&of_clouds(1_000), 1_000, 0, 0, 0, &[]),
        None
    );

    // The space around a name is no part of it, and the longest name has its price.
    let longest = format!("  {}gpt-4o  ", "x".repeat(505) + "/");
    assert_eq!(longest.trim().len(), 512);
    assert_eq!(looked_up(&longest), [longest.trim(), "gpt-4o"]);
    assert!(LlmModelPriceService::find_price(&longest, &[]).is_some());
    let longer = format!("{}gpt-4o", "x".repeat(506) + "/");
    assert!(looked_up(&longer).is_empty());
    assert_eq!(LlmModelPriceService::find_price(&longer, &[]), None);
}

/// Google's price page as it was on 2026-12-26: a prompt of 100,000 tokens, 40,000 of them from
/// the cache, answered with 10,000 (#20433).
#[test]
fn a_call_to_each_gemini_model_costs_what_google_s_page_says() {
    let cost = |model: &str, prompt, answer, read| {
        LlmModelPriceService::compute_cost_usd(model, prompt, answer, read, 0, &[])
    };
    for (model, price) in [
        ("gemini-4-carbon", 0.448),
        ("gemini-4-neon", 0.336),
        ("gemini-4-hydrogen", 0.168),
        ("gemini-helium", 0.168),
        ("gemini-3.8-flash", 0.0855),
        ("gemini-3.6-flash", 0.0855),
        ("gemini-3.5-flash-lite", 0.0442),
        ("gemini-3.1-flash-lite", 0.031),
        ("gemini-3.1-pro-preview", 0.248),
        ("gemini-3-flash-preview", 0.062),
        ("gemini-2.5-flash-lite", 0.0104),
        // What Gemini CLI asks for beside them.
        ("gemini-3.1-pro-preview-customtools", 0.248),
        ("gemini-3-pro-preview", 0.248),
        ("gemini-3.5-flash", 0.186),
        ("gemini-2.5-pro", 0.18),
        // As the SDKs, Google Cloud and gateways write them.
        ("models/gemini-3.8-flash", 0.0855),
        ("publishers/google/models/gemini-4-neon", 0.336),
        ("google/gemini-3.1-pro-preview", 0.248),
    ] {
        assert_eq!(cost(model, 100_000, 10_000, 40_000), Some(price), "{model}");
    }
    // Past 200,000 tokens of the prompt a Pro model costs more.
    let pro = "gemini-3.1-pro-preview-customtools";
    assert_eq!(cost(pro, 200_000, 10_000, 100_000), Some(0.34));
    assert_eq!(cost(pro, 200_001, 10_000, 100_000), Some(0.620_004));
    // Speech and pictures have their own price, and a model nobody priced has none.
    assert_eq!(cost("gemini-3.8-flash-tts", 0, 250, 0), Some(0.002_25));
    assert_eq!(
        cost("gemini-3.1-flash-lite-image", 0, 1_120, 0),
        Some(0.0336)
    );
    assert_eq!(cost("gemini-3.9-flash", 100_000, 10_000, 0), None);
}
