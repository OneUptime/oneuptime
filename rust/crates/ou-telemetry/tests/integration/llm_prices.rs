//! What a call to an AI model costs, and which price a model's name finds, against what Node
//! says of each model of its price list: `Scripts/RustCodegen/GenerateLlmModelPrices.js` writes
//! that down (#17253).

use crate::pipelines::make_span;
use ou_config::js::{trim, utf16_len};
use ou_telemetry::{
    builtin_llm_pricing_catalog, LlmModelPrice, LlmModelPriceService, LlmPriceOverrides,
};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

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
                &LlmPriceOverrides::default(),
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
        LlmModelPriceService::compute_cost_usd(
            "gpt-5.4",
            prompt,
            1_000,
            read,
            written,
            &LlmPriceOverrides::default(),
        )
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
        let found = LlmModelPriceService::find_price(&name, &LlmPriceOverrides::default())
            .map(|price| price.model_prefix);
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
        LlmModelPriceService::compute_cost_usd(
            &of_clouds(1_000),
            1_000,
            0,
            0,
            0,
            &LlmPriceOverrides::default()
        ),
        None
    );

    // The space around a name is no part of it, and the longest name has its price.
    let longest = format!("  {}gpt-4o  ", "x".repeat(505) + "/");
    assert_eq!(longest.trim().len(), 512);
    assert_eq!(looked_up(&longest), [longest.trim(), "gpt-4o"]);
    assert!(LlmModelPriceService::find_price(&longest, &LlmPriceOverrides::default()).is_some());
    let longer = format!("{}gpt-4o", "x".repeat(506) + "/");
    assert!(looked_up(&longer).is_empty());
    assert_eq!(
        LlmModelPriceService::find_price(&longer, &LlmPriceOverrides::default()),
        None
    );
}

/// A call finds its price among those that its project set itself, however many they are: to
/// compare its model with each would take minutes here.
#[test]
fn a_call_is_priced_as_fast_by_many_prices_of_its_project_as_by_few() {
    const PRICES: usize = 10_000;
    const CALLS: usize = 50_000;
    let own = (0..PRICES)
        .map(|at| LlmModelPrice {
            model_prefix: format!("Model-{at:05}"),
            input_price_per_million: 2.0,
            output_price_per_million: 8.0,
            ..LlmModelPrice::default()
        })
        .collect();
    let model = format!("model-{:05}-large", PRICES - 1);
    let mut call = make_span(
        "chat",
        "SPAN_KIND_CLIENT",
        &[
            ("gen_ai.request.model", &model),
            ("gen_ai.usage.input_tokens", "1000000"),
        ],
    );

    let began = Instant::now();
    let own = LlmPriceOverrides::new(own);
    for _ in 0..CALLS {
        call.llm_cost = 0.0;
        LlmModelPriceService::enrich_span(&mut call, &own);
        assert_eq!(call.llm_cost, 2.0);
    }
    assert!(
        began.elapsed() < Duration::from_secs(30),
        "{:?}",
        began.elapsed()
    );
}

/// How often each rule of [`by_comparing_each`] decided.
#[derive(Debug, Default)]
struct Decided {
    /// A project's price, and one of the price list, for having the longest prefix.
    longest_own: usize,
    longest_listed: usize,
    /// A project's price over one of the list as long as it, and over its own of a later name.
    own_before_listed: usize,
    own_of_an_earlier_name: usize,
}

/// The price `model` finds among the `own` ones of its project and the price list, as it was
/// looked up before a project's were sorted: each is compared with each of the model's names.
fn by_comparing_each(
    model: &str,
    own: &[LlmModelPrice],
    decided: &mut Decided,
) -> Option<LlmModelPrice> {
    let is_usable = |price: f64| price.is_finite() && price >= 0.0;
    let own: Vec<LlmModelPrice> = own
        .iter()
        .map(|price| LlmModelPrice {
            model_prefix: trim(&price.model_prefix).to_lowercase(),
            input_price_per_million: price.input_price_per_million,
            output_price_per_million: price.output_price_per_million,
            ..LlmModelPrice::default()
        })
        .filter(|price| {
            !price.model_prefix.is_empty()
                && is_usable(price.input_price_per_million)
                && is_usable(price.output_price_per_million)
        })
        .collect();
    let length = |price: &LlmModelPrice| utf16_len(&price.model_prefix);
    let mut best: Option<(&LlmModelPrice, bool)> = None;
    for name in LlmModelPriceService::normalized_candidates(model) {
        for price in &own {
            if !name.starts_with(&price.model_prefix) {
                continue;
            }
            match best {
                Some((longest, _)) if length(longest) > length(price) => continue,
                Some((longest, true)) if length(longest) == length(price) => {
                    decided.own_of_an_earlier_name += usize::from(longest != price);
                    continue;
                }
                Some((longest, false)) if length(longest) == length(price) => {
                    decided.own_before_listed += 1;
                }
                _ => decided.longest_own += 1,
            }
            best = Some((price, true));
        }
        for price in builtin_llm_pricing_catalog() {
            if LlmModelPriceService::builtin_prefix_matches(&price.model_prefix, &name)
                && best.is_none_or(|(longest, _)| length(price) > length(longest))
            {
                decided.longest_listed += 1;
                best = Some((price, false));
            }
        }
    }
    best.map(|(price, _)| price.clone())
}

/// A prefix or a model's name: one, two or three of the pieces that names are made of.
fn drawn_name(random: &mut StdRng) -> String {
    const PIECES: [&str; 24] = [
        "gpt-4",
        "gpt-4o",
        "GPT-4x",
        "gpt-4o-mini",
        "gpt-5",
        "claude-",
        "claude-sonnet-4.5",
        "claude-sonnet-4-5",
        "us.",
        "eu.",
        "anthropic.",
        "models/",
        "/",
        "-",
        ".",
        "4",
        "x",
        "é",
        "É",
        "İ",
        "𝒳",
        "𝒳𝒳",
        " ",
        "\u{feff}",
    ];
    (0..random.gen_range(1..=3))
        .map(|_| PIECES[random.gen_range(0..PIECES.len())])
        .collect()
}

/// Which price wins is what it was while each was compared with each name of a model: over drawn
/// lists, with prefixes that start with others, that are there twice, or that are as long as a
/// listed one that the model's name starts with.
#[test]
fn of_a_project_s_prices_the_one_wins_that_comparing_each_finds() {
    let mut random = StdRng::seed_from_u64(20_433);
    let mut decided = Decided::default();
    let listed = builtin_llm_pricing_catalog();
    for _ in 0..5_000 {
        let listed = &listed[random.gen_range(0..listed.len())].model_prefix;
        let as_long = "x".repeat(utf16_len(listed));
        let own: Vec<LlmModelPrice> = (0..random.gen_range(0..30))
            .map(|at| LlmModelPrice {
                model_prefix: if at == 1 {
                    as_long.clone()
                } else {
                    drawn_name(&mut random)
                },
                // Says which of the list it is.
                input_price_per_million: f64::from(at),
                output_price_per_million: [1.0, 2.0, 0.0, -1.0, f64::NAN][random.gen_range(0..5)],
                cache_read_price_per_million: Some(0.5),
                ..LlmModelPrice::default()
            })
            .collect();
        let sorted = LlmPriceOverrides::new(own.clone());
        let mut models = vec![format!("{listed}/{as_long}")];
        models.extend((0..10).map(|_| drawn_name(&mut random)));
        for model in models {
            assert_eq!(
                LlmModelPriceService::find_price(&model, &sorted),
                by_comparing_each(&model, &own, &mut decided),
                "{model:?} among {own:?}"
            );
        }
    }
    let met = [
        decided.longest_own,
        decided.longest_listed,
        decided.own_before_listed,
        decided.own_of_an_earlier_name,
    ];
    assert!(met.iter().all(|times| *times > 200), "{decided:?}");
}

/// Google's price page as it was on 2026-12-26: a prompt of 100,000 tokens, 40,000 of them from
/// the cache, answered with 10,000 (#20433).
#[test]
fn a_call_to_each_gemini_model_costs_what_google_s_page_says() {
    let cost = |model: &str, prompt, answer, read| {
        LlmModelPriceService::compute_cost_usd(
            model,
            prompt,
            answer,
            read,
            0,
            &LlmPriceOverrides::default(),
        )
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
