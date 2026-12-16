//! The platform a Kubernetes cluster runs on, as a cluster's Provider
//! (`KubernetesCluster.provider`) names it (Node's `KubernetesClusterProvider`), read
//! from the resource attributes of the telemetry the cluster sends.
//!
//! - The kubernetes-agent chart's openshift preset stamps
//!   `oneuptime.kubernetes.distribution=openshift` on everything its collectors send,
//!   on every platform, on-premises included: "OpenShift".
//! - Otherwise a managed platform's `cloud.platform`, which an application's
//!   OpenTelemetry resource detector sets: "EKS", "GKE", "AKS", ...
//!
//! Anything else names no platform: `None`, which ingest never writes, so a batch that
//! carries neither leaves what the cluster shows. The label is the same for every
//! record a cluster sends, so it never alternates between two.

use crate::js_builtins::trim;

/// `KUBERNETES_DISTRIBUTION_ATTRIBUTE`.
pub const KUBERNETES_DISTRIBUTION_ATTRIBUTE: &str = "oneuptime.kubernetes.distribution";

/// `OPENSHIFT_KUBERNETES_PROVIDER`: what an OpenShift cluster's Provider reads.
pub const OPENSHIFT_KUBERNETES_PROVIDER: &str = "OpenShift";

/// `KUBERNETES_DISTRIBUTION_PROVIDERS`: `oneuptime.kubernetes.distribution` values,
/// lowercase, and their label.
pub const KUBERNETES_DISTRIBUTION_PROVIDERS: [(&str, &str); 1] =
    [("openshift", OPENSHIFT_KUBERNETES_PROVIDER)];

/// `KUBERNETES_CLOUD_PLATFORM_PROVIDERS`: the semantic conventions' Kubernetes
/// `cloud.platform` values, and their label.
pub const KUBERNETES_CLOUD_PLATFORM_PROVIDERS: [(&str, &str); 9] = [
    ("aws_eks", "EKS"),
    ("gcp_kubernetes_engine", "GKE"),
    ("azure_aks", "AKS"),
    ("alibaba_cloud_ack", "ACK"),
    ("tencent_cloud_eks", "Tencent EKS"),
    ("aws_openshift", OPENSHIFT_KUBERNETES_PROVIDER),
    ("azure_openshift", OPENSHIFT_KUBERNETES_PROVIDER),
    ("gcp_openshift", OPENSHIFT_KUBERNETES_PROVIDER),
    ("ibm_cloud_openshift", OPENSHIFT_KUBERNETES_PROVIDER),
];

/// `CLOUD_PLATFORM_ALIASES` (Node's `Cloud/CloudPlatform`): the spellings of a
/// `cloud.platform` that are not the canonical one.
const CLOUD_PLATFORM_ALIASES: [(&str, &str); 6] = [
    ("azure.container_apps", "azure_container_apps"),
    ("azure.container_instances", "azure_container_instances"),
    ("azure.app_service", "azure_app_service"),
    ("azure.functions", "azure_functions"),
    ("azure.vm", "azure_vm"),
    ("azure.aks", "azure_aks"),
];

/// `labelFor`: a table's label for a key; an own entry only, never a blank one.
fn label_for(labels: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    labels
        .iter()
        .find(|(name, _)| *name == key)
        .map(|(_, label)| *label)
        .filter(|label| !label.is_empty())
}

/// `normalizeCloudPlatform` (Node's `Cloud/CloudPlatform`): the canonical
/// `cloud.platform` for a value as sent - trimmed, a known alias mapped, anything else
/// untouched; `None` for nothing.
pub fn normalize_cloud_platform(value: Option<&str>) -> Option<String> {
    let trimmed = trim(value.unwrap_or(""));
    if trimmed.is_empty() {
        return None;
    }
    Some(
        label_for(&CLOUD_PLATFORM_ALIASES, trimmed)
            .unwrap_or(trimmed)
            .to_string(),
    )
}

/// `getKubernetesClusterProvider`: the Provider the telemetry's distribution, else its
/// cloud platform, names; `None` for neither.
pub fn get_kubernetes_cluster_provider(
    distribution: Option<&str>,
    cloud_platform: Option<&str>,
) -> Option<String> {
    let distribution = trim(distribution.unwrap_or("")).to_lowercase();
    if !distribution.is_empty() {
        if let Some(label) = label_for(&KUBERNETES_DISTRIBUTION_PROVIDERS, &distribution) {
            return Some(label.to_string());
        }
    }
    let cloud_platform = normalize_cloud_platform(cloud_platform)?;
    label_for(&KUBERNETES_CLOUD_PLATFORM_PROVIDERS, &cloud_platform).map(str::to_string)
}

/// `isOpenShiftClusterProvider`: whether a cluster's stored Provider says it is
/// OpenShift, whichever cloud it runs on, case aside.
pub fn is_openshift_cluster_provider(provider: Option<&str>) -> bool {
    trim(provider.unwrap_or("")).to_lowercase() == OPENSHIFT_KUBERNETES_PROVIDER.to_lowercase()
}

/// `getKubernetesClusterProviderLabel`: what a cluster's Provider shows for the stored
/// value - nothing when no telemetry has named the platform yet (the column's default
/// is "unknown").
pub fn get_kubernetes_cluster_provider_label(provider: Option<&str>) -> Option<String> {
    let trimmed = trim(provider.unwrap_or(""));
    if trimmed.is_empty() || trimmed.to_lowercase() == "unknown" {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests;
