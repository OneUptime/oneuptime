//! Node's `KubernetesClusterProvider.test.ts`: a cluster's Provider names the platform it
//! runs on, read from the telemetry it sends - OpenShift from the kubernetes-agent
//! chart's openshift preset, a managed platform from an application's `cloud.platform`.
//! The attribute and value read here are the ones the chart stamps; the label is the
//! same for every record an OpenShift cluster sends; anything that names no platform
//! gives `None`; values off the wire never reach a table entry they do not name.

use super::*;

/// The semantic conventions' `cloud.platform` values for a Kubernetes service.
const SEMCONV_KUBERNETES_PLATFORMS: [&str; 9] = [
    "aws_eks",
    "gcp_kubernetes_engine",
    "azure_aks",
    "alibaba_cloud_ack",
    "tencent_cloud_eks",
    "aws_openshift",
    "gcp_openshift",
    "azure_openshift",
    "ibm_cloud_openshift",
];

const OPENSHIFT_PLATFORMS: [&str; 4] = [
    "aws_openshift",
    "gcp_openshift",
    "azure_openshift",
    "ibm_cloud_openshift",
];

/// Object.prototype's members, which a plain object lookup would hand back.
const PROTOTYPE_KEYS: [&str; 6] = [
    "constructor",
    "__proto__",
    "toString",
    "hasOwnProperty",
    "valueOf",
    "isPrototypeOf",
];

/// Node's `MANAGED_CLOUD_PLATFORM_VALUES` and `FAAS_CLOUD_PLATFORM_VALUES`.
const MANAGED_CLOUD_PLATFORM_VALUES: [&str; 8] = [
    "aws_ecs",
    "aws_elastic_beanstalk",
    "aws_app_runner",
    "gcp_cloud_run",
    "gcp_app_engine",
    "azure_container_apps",
    "azure_container_instances",
    "azure_app_service",
];
const FAAS_CLOUD_PLATFORM_VALUES: [&str; 5] = [
    "aws_lambda",
    "gcp_cloud_functions",
    "azure_functions",
    "tencent_cloud_scf",
    "alibaba_cloud_fc",
];

fn provider(distribution: Option<&str>, cloud_platform: Option<&str>) -> Option<String> {
    get_kubernetes_cluster_provider(distribution, cloud_platform)
}

// --- the distribution the kubernetes-agent chart stamps ---

/// The body of the chart's `kubernetes-agent.distributionAttribute` helper.
fn distribution_helper() -> Result<String, String> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../HelmChart/Public/kubernetes-agent/templates/_helpers.tpl"
    );
    let helpers = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let start = helpers
        .find("{{- define \"kubernetes-agent.distributionAttribute\" -}}")
        .ok_or("the helper")?;
    let end = helpers[start..]
        .find("{{- end -}}")
        .map(|end| start + end)
        .ok_or("the helper's end")?;
    Ok(helpers[start..end].to_string())
}

#[test]
fn the_distribution_the_chart_stamps_is_the_attribute_read_here() -> Result<(), String> {
    assert!(
        distribution_helper()?.contains(&format!("- key: {KUBERNETES_DISTRIBUTION_ATTRIBUTE}\n"))
    );
    Ok(())
}

#[test]
fn the_distribution_the_chart_stamps_names_a_distribution_this_module_labels_as_openshift(
) -> Result<(), String> {
    let helper = distribution_helper()?;
    // `/\n {2}value: ([^\n]+)\n/`
    let start = helper.find("\n  value: ").ok_or("a value")? + "\n  value: ".len();
    let rest = &helper[start..];
    let end = rest.find('\n').ok_or("the value's end")?;
    let value = &rest[..end];
    assert_eq!(value, "openshift");
    assert_eq!(provider(Some(value), None).as_deref(), Some("OpenShift"));
    Ok(())
}

// --- getKubernetesClusterProvider: the openshift preset's distribution ---

#[test]
fn the_openshift_presets_distribution_is_openshift() {
    assert_eq!(
        provider(Some("openshift"), None).as_deref(),
        Some("OpenShift")
    );
}

#[test]
fn the_distribution_is_openshift_however_it_is_spelled_or_padded() {
    for distribution in ["OpenShift", "OPENSHIFT", " openshift ", "\topenshift\n"] {
        assert_eq!(
            provider(Some(distribution), None).as_deref(),
            Some("OpenShift"),
            "{distribution:?}"
        );
    }
}

#[test]
fn the_distribution_is_the_same_label_for_every_record_the_cluster_sends() {
    for cloud_platform in [
        None,
        Some("aws_openshift"),
        Some("azure_openshift"),
        Some("gcp_openshift"),
        Some("ibm_cloud_openshift"),
        Some("aws_ec2"),
        Some(""),
    ] {
        assert_eq!(
            provider(Some("openshift"), cloud_platform).as_deref(),
            Some("OpenShift"),
            "{cloud_platform:?}"
        );
    }
}

#[test]
fn the_distribution_wins_over_any_cloud_platform_a_record_carries() {
    assert_eq!(
        provider(Some("openshift"), Some("aws_eks")).as_deref(),
        Some("OpenShift")
    );
}

// --- getKubernetesClusterProvider: a managed platform's cloud.platform ---

#[test]
fn each_kubernetes_cloud_platform_is_its_label() {
    for (cloud_platform, label) in KUBERNETES_CLOUD_PLATFORM_PROVIDERS {
        assert_eq!(
            provider(None, Some(cloud_platform)).as_deref(),
            Some(label),
            "{cloud_platform}"
        );
    }
}

#[test]
fn each_managed_kubernetes_platform_reads_as_its_short_name() {
    for (cloud_platform, label) in [
        ("aws_eks", "EKS"),
        ("gcp_kubernetes_engine", "GKE"),
        ("azure_aks", "AKS"),
        ("alibaba_cloud_ack", "ACK"),
        ("tencent_cloud_eks", "Tencent EKS"),
    ] {
        assert_eq!(
            provider(None, Some(cloud_platform)).as_deref(),
            Some(label),
            "{cloud_platform}"
        );
    }
}

#[test]
fn each_openshift_platform_is_openshift_the_label_the_preset_gives_the_same_cluster() {
    for cloud_platform in OPENSHIFT_PLATFORMS {
        assert_eq!(
            provider(None, Some(cloud_platform)).as_deref(),
            Some("OpenShift"),
            "{cloud_platform}"
        );
    }
}

#[test]
fn a_cloud_platform_is_read_with_its_known_aliases_as_ingest_normalizes_them() {
    assert_eq!(
        normalize_cloud_platform(Some("azure.aks")).as_deref(),
        Some("azure_aks")
    );
    assert_eq!(provider(None, Some("azure.aks")).as_deref(), Some("AKS"));
}

#[test]
fn a_cloud_platform_is_read_trimmed() {
    assert_eq!(provider(None, Some(" aws_eks ")).as_deref(), Some("EKS"));
}

#[test]
fn a_cloud_platform_is_used_when_the_distribution_is_one_this_module_does_not_know() {
    assert_eq!(
        provider(Some("rke2"), Some("azure_aks")).as_deref(),
        Some("AKS")
    );
}

// --- getKubernetesClusterProvider: names no platform ---

#[test]
fn names_no_platform_for_a_record_that_carries_neither() {
    for (distribution, cloud_platform) in [
        (None, None),
        (Some(""), Some("")),
        (Some("   "), Some("   ")),
    ] {
        assert_eq!(
            provider(distribution, cloud_platform),
            None,
            "{distribution:?} {cloud_platform:?}"
        );
    }
}

#[test]
fn names_no_platform_for_a_distribution_it_does_not_know_on_its_own() {
    for distribution in ["k3s", "rke2", "microk8s", "kind", "eks"] {
        assert_eq!(provider(Some(distribution), None), None, "{distribution}");
    }
}

#[test]
fn names_no_platform_for_a_cloud_platform_that_is_not_a_kubernetes_service() {
    for cloud_platform in [
        "aws_ec2",
        "gcp_compute_engine",
        "azure_vm",
        "aws_lambda",
        "gcp_cloud_run",
        "azure_container_apps",
        "aws_ecs",
        "kubernetes",
        "openshift",
    ] {
        assert_eq!(
            provider(None, Some(cloud_platform)),
            None,
            "{cloud_platform}"
        );
    }
}

#[test]
fn names_no_platform_for_an_object_prototype_member() {
    for key in PROTOTYPE_KEYS {
        assert_eq!(provider(Some(key), None), None, "{key}");
        assert_eq!(provider(None, Some(key)), None, "{key}");
        assert_eq!(provider(Some(key), Some(key)), None, "{key}");
    }
}

#[test]
fn always_returns_a_label_of_its_tables_or_none() {
    let values: Vec<Option<&str>> = SEMCONV_KUBERNETES_PLATFORMS
        .iter()
        .chain(PROTOTYPE_KEYS.iter())
        .map(|value| Some(*value))
        .chain([Some("openshift"), Some(""), None])
        .collect();
    let labels: Vec<&str> = KUBERNETES_DISTRIBUTION_PROVIDERS
        .iter()
        .chain(KUBERNETES_CLOUD_PLATFORM_PROVIDERS.iter())
        .map(|(_, label)| *label)
        .collect();
    for distribution in &values {
        for cloud_platform in &values {
            let found = provider(*distribution, *cloud_platform);
            assert!(found.as_deref().is_none_or(|label| labels.contains(&label)));
        }
    }
}

// --- the label tables ---

#[test]
fn the_label_tables_cover_exactly_the_semantic_conventions_kubernetes_platforms() {
    let mut keys: Vec<&str> = KUBERNETES_CLOUD_PLATFORM_PROVIDERS
        .iter()
        .map(|(platform, _)| *platform)
        .collect();
    keys.sort_unstable();
    let mut expected = SEMCONV_KUBERNETES_PLATFORMS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
}

#[test]
fn the_label_tables_name_no_managed_or_serverless_platform() {
    for (platform, _) in KUBERNETES_CLOUD_PLATFORM_PROVIDERS {
        assert!(
            !MANAGED_CLOUD_PLATFORM_VALUES.contains(&platform),
            "{platform}"
        );
        assert!(
            !FAAS_CLOUD_PLATFORM_VALUES.contains(&platform),
            "{platform}"
        );
    }
}

#[test]
fn the_label_tables_key_the_distributions_in_lowercase_as_they_are_read() {
    for (distribution, _) in KUBERNETES_DISTRIBUTION_PROVIDERS {
        assert_eq!(distribution, distribution.to_lowercase().trim());
    }
}

#[test]
fn the_label_tables_give_every_openshift_the_one_label() {
    let mut labels: Vec<&str> = KUBERNETES_DISTRIBUTION_PROVIDERS
        .iter()
        .filter(|(distribution, _)| *distribution == "openshift")
        .map(|(_, label)| *label)
        .chain(OPENSHIFT_PLATFORMS.iter().filter_map(|platform| {
            KUBERNETES_CLOUD_PLATFORM_PROVIDERS
                .iter()
                .find(|(key, _)| key == platform)
                .map(|(_, label)| *label)
        }))
        .collect();
    labels.dedup();
    assert_eq!(labels, ["OpenShift"]);
}

#[test]
fn the_label_tables_give_short_labels_that_fit_a_table_column() {
    for (_, label) in KUBERNETES_DISTRIBUTION_PROVIDERS
        .iter()
        .chain(KUBERNETES_CLOUD_PLATFORM_PROVIDERS.iter())
    {
        assert!(
            !label.is_empty() && label.len() <= 20 && *label == label.trim(),
            "{label}"
        );
    }
}

// --- isOpenShiftClusterProvider ---

#[test]
fn is_openshift_of_what_ingest_stores_for_an_openshift_cluster_every_way_it_gets_there() {
    for stored in [
        provider(Some("openshift"), None),
        provider(None, Some("aws_openshift")),
        provider(None, Some("azure_openshift")),
        provider(None, Some("gcp_openshift")),
        provider(None, Some("ibm_cloud_openshift")),
    ] {
        assert_eq!(stored.as_deref(), Some("OpenShift"));
        assert!(is_openshift_cluster_provider(stored.as_deref()));
    }
}

#[test]
fn is_openshift_whatever_its_case() {
    for stored in ["OpenShift", "openshift", "OPENSHIFT", " OpenShift "] {
        assert!(is_openshift_cluster_provider(Some(stored)), "{stored:?}");
    }
}

#[test]
fn is_not_openshift_of_any_other_label() {
    let others = KUBERNETES_CLOUD_PLATFORM_PROVIDERS
        .iter()
        .map(|(_, label)| *label)
        .filter(|label| *label != "OpenShift")
        .chain(["unknown", "", "OpenShift on AWS", "not-openshift"]);
    for stored in others {
        assert!(!is_openshift_cluster_provider(Some(stored)), "{stored:?}");
    }
}

#[test]
fn is_not_openshift_with_no_provider_at_all() {
    assert!(!is_openshift_cluster_provider(None));
}

// --- getKubernetesClusterProviderLabel ---

#[test]
fn shows_a_stored_platform_as_it_is() {
    for stored in ["OpenShift", "EKS", "GKE", "AKS", "self-managed"] {
        assert_eq!(
            get_kubernetes_cluster_provider_label(Some(stored)).as_deref(),
            Some(stored)
        );
    }
}

#[test]
fn trims_what_it_shows() {
    assert_eq!(
        get_kubernetes_cluster_provider_label(Some("  OpenShift ")).as_deref(),
        Some("OpenShift")
    );
}

#[test]
fn shows_nothing_for_the_columns_default() {
    for stored in ["unknown", "Unknown", "UNKNOWN", " unknown "] {
        assert_eq!(
            get_kubernetes_cluster_provider_label(Some(stored)),
            None,
            "{stored:?}"
        );
    }
}

#[test]
fn shows_nothing_when_nothing_is_stored() {
    for stored in [None, Some(""), Some("   ")] {
        assert_eq!(
            get_kubernetes_cluster_provider_label(stored),
            None,
            "{stored:?}"
        );
    }
}

#[test]
fn shows_every_label_get_kubernetes_cluster_provider_can_store() {
    for (_, label) in KUBERNETES_DISTRIBUTION_PROVIDERS
        .iter()
        .chain(KUBERNETES_CLOUD_PLATFORM_PROVIDERS.iter())
    {
        assert_eq!(
            get_kubernetes_cluster_provider_label(Some(label)).as_deref(),
            Some(*label)
        );
    }
}
