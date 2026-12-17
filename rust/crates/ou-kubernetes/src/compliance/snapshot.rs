//! One cluster, as its compliance is scored (#9627, Node's `KubernetesComplianceSnapshot`):
//! what the inventory holds of it - its pods with what each says about its security, its
//! namespaces and their Pod Security Admission labels, and, when the agent reads them,
//! its RBAC, service accounts and network policies. The server reads it from the
//! inventory; the scoring and its tests only read this.

use crate::compliance::agent_workloads::OneUptimeAgentComponent;
use crate::compliance::finding::{get_compliance_object_key, KubernetesComplianceObject};
use crate::compliance::rbac::{
    KubernetesComplianceBinding, KubernetesComplianceRole, KubernetesLabels,
};
use crate::compliance::version::KubernetesVersion;
use crate::js_builtins::sort_code_units;
use crate::node_benchmark::KubernetesNodeBenchmarkBlock;
use crate::pod_security::PodSecurity;
use crate::policy_objects::{KubernetesNetworkPolicySpec, KubernetesServiceAccountSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// `KubernetesCompliancePod`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesCompliancePod {
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
    /// `workload`: the workload the pod belongs to, or the pod itself when nothing does.
    pub workload: KubernetesComplianceObject,
    /// `serviceAccountName`.
    #[serde(default)]
    pub service_account_name: String,
    /// `security`: what it says about its own security; `None` for a pod stored before
    /// it was kept.
    #[serde(default)]
    pub security: Option<PodSecurity>,
    /// `images`: its containers' images, to tell a policy engine's pods.
    #[serde(default)]
    pub images: Vec<String>,
    /// `agentComponent`: the OneUptime agent's component its workload is (#9929).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_component: Option<OneUptimeAgentComponent>,
}

/// `KubernetesComplianceTemplate`: a workload's pod template (#9880), scored only while
/// no pod of the workload runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceTemplate {
    /// `workload`.
    pub workload: KubernetesComplianceObject,
    /// `security`: what its pods would say; `None` for one stored before it was kept.
    #[serde(default)]
    pub security: Option<PodSecurity>,
    /// `agentComponent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_component: Option<OneUptimeAgentComponent>,
}

/// `KubernetesComplianceNamespace` (of the snapshot): a namespace and its labels.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesComplianceNamespace {
    /// `name`.
    pub name: String,
    /// `labels`.
    #[serde(default)]
    pub labels: KubernetesLabels,
}

/// The pod that ran kube-bench (`KubernetesComplianceNodeBenchmarkRun.pod`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesCompliancePodRef {
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
}

/// `KubernetesComplianceNodeBenchmarkRun`: one run of kube-bench on one node (#9873).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesComplianceNodeBenchmarkRun {
    /// `node`: the node it ran on.
    pub node: String,
    /// `pod`: the pod that ran it, in the agent's namespace.
    pub pod: KubernetesCompliancePodRef,
    /// `result`.
    pub result: KubernetesNodeBenchmarkBlock,
}

/// `KubernetesComplianceServiceAccount`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesComplianceServiceAccount {
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
    /// `spec`.
    #[serde(default)]
    pub spec: KubernetesServiceAccountSpec,
}

/// `KubernetesComplianceNetworkPolicy`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct KubernetesComplianceNetworkPolicy {
    /// `namespace`.
    pub namespace: String,
    /// `name`.
    pub name: String,
    /// `spec`: `None` when the stored spec is not one.
    #[serde(default)]
    pub spec: Option<KubernetesNetworkPolicySpec>,
}

/// `KubernetesComplianceSnapshot`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceSnapshot {
    /// `version`: the Pod Security Standards version the cluster is scored against.
    pub version: KubernetesVersion,
    /// `provider`: the cluster's platform, as the cluster's page names it.
    #[serde(default)]
    pub provider: Option<String>,
    /// `pods`.
    #[serde(default)]
    pub pods: Vec<KubernetesCompliancePod>,
    /// `templates`: the cluster's workloads' pod templates (#9880); absent from a
    /// snapshot read before templates were kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub templates: Option<Vec<KubernetesComplianceTemplate>>,
    /// `namespaces`.
    #[serde(default)]
    pub namespaces: Vec<KubernetesComplianceNamespace>,
    /// `roles`.
    #[serde(default)]
    pub roles: Vec<KubernetesComplianceRole>,
    /// `bindings`.
    #[serde(default)]
    pub bindings: Vec<KubernetesComplianceBinding>,
    /// `serviceAccounts`.
    #[serde(default)]
    pub service_accounts: Vec<KubernetesComplianceServiceAccount>,
    /// `networkPolicies`.
    #[serde(default)]
    pub network_policies: Vec<KubernetesComplianceNetworkPolicy>,
    /// `hasPolicyObjects`: whether the agent sends RBAC, service accounts and network
    /// policies - every cluster has ClusterRoles, so an inventory with none has an agent
    /// that does not.
    #[serde(default)]
    pub has_policy_objects: bool,
    /// `nodeBenchmarks`: what kube-bench found on the nodes (#9873); none, or absent,
    /// leaves the CIS benchmark's node and control plane controls not scored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_benchmarks: Option<Vec<KubernetesComplianceNodeBenchmarkRun>>,
}

/// `getTemplatesToScore`: the pod templates scored (#9880) - those of the workloads no
/// pod of the snapshot belongs to, each workload's first.
pub fn get_templates_to_score(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<&KubernetesComplianceTemplate> {
    let running: BTreeSet<String> = snapshot
        .pods
        .iter()
        .map(|pod| get_compliance_object_key(&pod.workload))
        .collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    snapshot
        .templates
        .iter()
        .flatten()
        .filter(|template| {
            let key = get_compliance_object_key(&template.workload);
            !running.contains(&key) && seen.insert(key)
        })
        .collect()
}

/// `getNamespacesWithPods`: the namespaces that run pods, the ones the namespace
/// controls look at, sorted as JavaScript's `sort()` sorts them.
pub fn get_namespaces_with_pods(snapshot: &KubernetesComplianceSnapshot) -> Vec<String> {
    let mut names: Vec<String> = snapshot
        .pods
        .iter()
        .map(|pod| pod.namespace.clone())
        .filter(|namespace| !namespace.is_empty())
        .collect::<BTreeSet<String>>()
        .into_iter()
        .collect();
    sort_code_units(&mut names);
    names
}

impl Default for KubernetesComplianceSnapshot {
    /// An empty snapshot, scored against the newest standard this release knows: what a
    /// test starts from.
    fn default() -> Self {
        Self {
            version: crate::compliance::version::NEWEST_POD_SECURITY_STANDARD,
            provider: None,
            pods: Vec::new(),
            templates: None,
            namespaces: Vec::new(),
            roles: Vec::new(),
            bindings: Vec::new(),
            service_accounts: Vec::new(),
            network_policies: Vec::new(),
            has_policy_objects: false,
            node_benchmarks: None,
        }
    }
}
