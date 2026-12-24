use super::*;
use std::collections::BTreeSet;

/// The Dashboard's list of the same names and addresses.
const DASHBOARD: &str =
    include_str!("../../../../../../packages/Common/Types/Telemetry/LlmProviders.ts");

/// The texts in quotes between two places of the Dashboard's list.
fn dashboard_texts(from: &str, to: &str) -> BTreeSet<String> {
    let part = DASHBOARD.split(from).nth(1).unwrap_or_default();
    let part = part.split(to).next().unwrap_or_default();
    part.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .flat_map(|line| line.split('"').skip(1).step_by(2))
        .map(str::to_string)
        .collect()
}

#[test]
fn the_dashboard_knows_the_same_providers_and_addresses() {
    let mut names: BTreeSet<String> = PROVIDERS
        .iter()
        .flat_map(|known| {
            [known.name, known.title]
                .into_iter()
                .chain(known.aliases.iter().copied())
        })
        .map(str::to_string)
        .collect();
    // These three are constants there.
    for constant in [OPENAI, AZURE_OPENAI, AZURE_AI_INFERENCE] {
        assert!(names.remove(constant), "{constant}");
        assert!(
            DASHBOARD.contains(&format!(": string = \"{constant}\";")),
            "{constant}"
        );
    }
    assert_eq!(dashboard_texts("export const LlmProviders:", "\n];"), names);
    for (provider, list) in [
        (AZURE_OPENAI, "const AZURE_OPENAI_HOST_SUFFIXES:"),
        (
            AZURE_AI_INFERENCE,
            "const AZURE_AI_INFERENCE_HOST_SUFFIXES:",
        ),
    ] {
        let suffixes: BTreeSet<String> = AZURE_HOST_SUFFIXES
            .iter()
            .filter(|(_, of)| *of == provider)
            .map(|(suffix, _)| (*suffix).to_string())
            .collect();
        assert_eq!(dashboard_texts(list, "\n];"), suffixes);
    }
    let hosts: BTreeSet<String> = HOSTS
        .iter()
        .flat_map(|(host, provider)| [*host, *provider])
        .filter(|text| *text != OPENAI)
        .map(str::to_string)
        .collect();
    assert_eq!(
        dashboard_texts("export const LLM_PROVIDER_EXACT_HOSTS", "\n};"),
        hosts
    );
}

#[test]
fn every_spelling_of_a_provider_is_its_one_name() {
    let mut seen = BTreeSet::new();
    for known in &PROVIDERS {
        for spelling in std::iter::once(&known.name).chain(known.aliases) {
            assert!(
                seen.insert(*spelling),
                "{spelling} stands for two providers"
            );
            assert_eq!(llm_provider_name(spelling), known.name);
            assert_eq!(
                llm_provider_name(&format!(" {} ", spelling.to_uppercase())),
                known.name
            );
        }
    }
    for own in ["MyGateway", "HuggingFace", "Replicate", "openai-compatible"] {
        assert_eq!(llm_provider_name(&format!("  {own} ")), own);
    }
}

#[test]
fn an_openai_call_to_azure_is_azures() {
    for (suffix, provider) in AZURE_HOST_SUFFIXES {
        for address in [
            format!("contoso{suffix}"),
            format!("Contoso{}", suffix.to_uppercase()),
            format!("contoso{suffix}:443"),
            format!("contoso{suffix}/openai/v1"),
            format!("https://contoso{suffix}/openai/v1/"),
        ] {
            for reported in ["openai", "OpenAI", ""] {
                assert_eq!(
                    llm_provider_of_call(reported, &["", &address]),
                    provider,
                    "{reported} at {address}"
                );
            }
            // A library that names another provider knows better.
            for (reported, name) in [
                ("anthropic", "anthropic"),
                ("az.ai.inference", AZURE_AI_INFERENCE),
                ("MyGateway", "MyGateway"),
            ] {
                assert_eq!(llm_provider_of_call(reported, &[&address]), name);
            }
        }
    }
    for address in [
        "",
        "api.openai.com",
        "https://",
        "openai.azure.com",
        "openai.azure.com.example.org",
        "contoso.openai.azure.com.example.org",
        "https://example.org/?to=contoso.openai.azure.com",
        "openai-azure.com",
        "[2001:db8::1]:443",
    ] {
        assert_eq!(
            llm_provider_of_call("openai", &[address]),
            OPENAI,
            "{address}"
        );
    }
    assert_eq!(llm_provider_of_call("", &["api.openai.com"]), "");
}

#[test]
fn an_address_belongs_to_a_provider() {
    for (host, provider) in HOSTS {
        assert_eq!(llm_provider_of_address(host), Some(provider));
    }
    for (address, provider) in [
        ("contoso.openai.azure.com", Some(AZURE_OPENAI)),
        ("models.inference.ai.azure.com", Some(AZURE_AI_INFERENCE)),
        ("us-central1-aiplatform.googleapis.com", Some(VERTEX_AI)),
        (
            "bedrock-runtime.us-east-1.amazonaws.com",
            Some("aws.bedrock"),
        ),
        (
            "bedrock-runtime-fips.us-east-1.amazonaws.com",
            Some("aws.bedrock"),
        ),
        ("s3.amazonaws.com", None),
        ("storage.googleapis.com", None),
        ("openai.com", None),
        ("example.com", None),
        ("", None),
    ] {
        assert_eq!(llm_provider_of_address(address), provider, "{address}");
    }
}

#[test]
fn a_provider_is_found_under_every_spelling_it_was_stored_as() {
    assert_eq!(
        llm_provider_stored_values(" Azure.AI.OpenAI "),
        [
            "azure.ai.openai",
            "az.ai.openai",
            "azure_openai",
            "azure-openai",
            "azure.openai",
            "azureopenai",
            "azure",
            "Azure OpenAI",
            "Azure.AI.OpenAI",
        ]
    );
    assert_eq!(llm_provider_stored_values("openai"), ["openai", "OpenAI"]);
    assert_eq!(llm_provider_stored_values(" MyGateway "), ["MyGateway"]);
    assert!(llm_provider_stored_values("  ").is_empty());
}
