//! What a cluster's compliance route answers (#9627, Node's
//! `KubernetesComplianceApiTypes`): how the cluster itself stands against the Pod
//! Security Standards, the CIS Kubernetes Benchmark and the NSA/CISA Hardening Guide,
//! worked out when it is asked from what the inventory holds. The server builds it and
//! the cluster's Compliance page reads it, so each type serializes to the JSON Node sent:
//! camelCase keys, an optional field left out when it is not there, `null` where Node
//! sent one. With the few Data Security types it extends (Node's
//! `DataSecurity/DataSecurityApiTypes` and `ComplianceRequirementCatalog`).

use crate::compliance::finding::KubernetesComplianceObject;
use crate::compliance::framework::KubernetesComplianceFramework;
use crate::compliance::scoring::KubernetesComplianceFrameworkResult;
use serde::{Deserialize, Serialize};

/// `getKubernetesComplianceRoute`: POST, with the cluster's id.
pub fn get_kubernetes_compliance_route(cluster_id: &str) -> String {
    format!("/kubernetes-resource/compliance/{cluster_id}")
}

/// `ComplianceRequirementStatus` (Node's `DataSecurity/ComplianceRequirementCatalog`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ComplianceRequirementStatus {
    /// "Passing".
    #[serde(rename = "Passing")]
    Passing,
    /// "Failing".
    #[serde(rename = "Failing")]
    Failing,
    /// "Not evaluated".
    #[serde(rename = "Not evaluated")]
    NotEvaluated,
    /// "Turned off": every store in scope turned the requirement off; left out of the
    /// score, as a requirement not evaluated is.
    #[serde(rename = "Turned off")]
    TurnedOff,
}

impl ComplianceRequirementStatus {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passing => "Passing",
            Self::Failing => "Failing",
            Self::NotEvaluated => "Not evaluated",
            Self::TurnedOff => "Turned off",
        }
    }
}

/// `DataStoreResourceKind` (Node's `DataSecurity/DataStoreResource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DataStoreResourceKind {
    /// "KubernetesCluster".
    KubernetesCluster,
    /// "DockerHost".
    DockerHost,
    /// "PodmanHost".
    PodmanHost,
    /// "DatabaseServer".
    DatabaseServer,
    /// "CloudResource".
    CloudResource,
    /// "Service".
    Service,
}

/// `DataSecurityResourceRef`: a resource, as the resource routes are asked about one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSecurityResourceRef {
    /// `kind`.
    pub kind: DataStoreResourceKind,
    /// `id`.
    pub id: String,
    /// `name`.
    pub name: String,
}

/// `KubernetesComplianceTurnedOff` (with `DataSecurityComplianceTurnedOff`, which it
/// extends): what is turned off of a framework, and why - the whole framework or one
/// control, for the cluster or one namespace, with who turned it off and when. Its fields
/// are in the order `readTurnedOff` wrote them, which the answer's JSON keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceTurnedOff {
    /// `id`: the setting's own id, which its reason is written to.
    pub id: String,
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `resource`.
    pub resource: DataSecurityResourceRef,
    /// `requirement`: the requirement, as the catalog names it; `null` for the whole
    /// framework.
    pub requirement: Option<String>,
    /// `namespace`: the namespace it is for; `null` for the whole cluster.
    pub namespace: Option<String>,
    /// `note`: why it does not apply there, as written; "" when nobody said.
    pub note: String,
    /// `turnedOffAt`: when it was last turned off; `null` when not known.
    pub turned_off_at: Option<String>,
    /// `turnedOffBy`: who, by name or email; `null` for an API key, or when not known.
    pub turned_off_by: Option<String>,
}

/// `MAX_COMPLIANCE_TURNED_OFF` (Node's `DataSecurityApiTypes`): the most of a framework's
/// turned-off settings an answer lists, the latest first.
pub const MAX_COMPLIANCE_TURNED_OFF: usize = 200;

/// `KubernetesComplianceAcceptanceEntry`: a finding accepted for one object (#9874),
/// listed whether or not the object fails anything now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceAcceptanceEntry {
    /// `id`: the setting that accepts it.
    pub id: String,
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: the control it is for; `null` for every control of the framework.
    pub requirement: Option<String>,
    /// `object`.
    pub object: KubernetesComplianceObject,
    /// `note`: why it is accepted, as written.
    pub note: String,
    /// `acceptedAt`: when it was accepted; `null` when not known.
    pub accepted_at: Option<String>,
    /// `acceptedBy`: by whom; `null` when not known, or an API key's.
    pub accepted_by: Option<String>,
    /// `expiresAt`: when it fails again; `null` when it stays accepted until revoked.
    pub expires_at: Option<String>,
    /// `isExpired`: its expiry has passed, so the finding fails again.
    pub is_expired: bool,
    /// `isOnCluster`: its object is on the cluster now.
    pub is_on_cluster: bool,
}

/// `KubernetesComplianceFrameworkResponse`: a framework's result, with what is turned
/// off of it and what is accepted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFrameworkResponse {
    /// The framework's result.
    #[serde(flatten)]
    pub result: KubernetesComplianceFrameworkResult,
    /// `turnedOff`: what is turned off of it, the latest first.
    pub turned_off: Vec<KubernetesComplianceTurnedOff>,
    /// `acceptances`: the findings accepted for one object (#9874), the latest first,
    /// expired ones too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptances: Option<Vec<KubernetesComplianceAcceptanceEntry>>,
}

/// `KubernetesComplianceNodeBenchmarkNode`: one node kube-bench ran on (#9873).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceNodeBenchmarkNode {
    /// `node`.
    pub node: String,
    /// `benchmark`.
    pub benchmark: String,
    /// `targets`.
    pub targets: Vec<String>,
    /// `finishedAt`.
    pub finished_at: Option<String>,
    /// `isControlPlane`: it read the control plane, kube-bench found the API server on
    /// the node.
    pub is_control_plane: bool,
    /// `error`: why its newest run could not finish; `null` for one that did.
    pub error: Option<String>,
}

/// `KubernetesComplianceNodeBenchmark`: what kube-bench read of the cluster's nodes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceNodeBenchmark {
    /// `benchmark`: "cis-1.12", "eks-1.8.0".
    pub benchmark: String,
    /// `family`: "cis", "eks", "gke" or "aks".
    pub family: String,
    /// `nodes`.
    pub nodes: Vec<KubernetesComplianceNodeBenchmarkNode>,
    /// `manual`: the requirements of the controls the benchmark marks manual.
    pub manual: Vec<String>,
    /// `suggestedBenchmark`: the benchmark of the cluster's platform's own, when
    /// kube-bench ran the generic one there.
    pub suggested_benchmark: Option<String>,
}

/// `KubernetesComplianceNamespace` (of the answer): a namespace that runs pods, and the
/// Pod Security Admission levels it says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceNamespace {
    /// `name`.
    pub name: String,
    /// `podCount`.
    pub pod_count: u64,
    /// `enforce`.
    pub enforce: Option<String>,
    /// `audit`.
    pub audit: Option<String>,
    /// `warn`.
    pub warn: Option<String>,
}

/// `KubernetesComplianceResponse`: what the cluster's compliance route answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceResponse {
    /// `clusterId`.
    pub cluster_id: String,
    /// `kubernetesVersion`: from its nodes, "1.31"; `null` when none reported one.
    pub kubernetes_version: Option<String>,
    /// `standardVersion`: the Pod Security Standards version it is scored against.
    pub standard_version: String,
    /// `provider`: "EKS", "OpenShift"...; `null` when not known.
    pub provider: Option<String>,
    /// `isManagedControlPlane`: a managed platform runs the control plane, so its
    /// controls are the provider's.
    pub is_managed_control_plane: bool,
    /// `podCount`.
    pub pod_count: u64,
    /// `podsRead`: of them, the pods whose security fields were read.
    pub pods_read: u64,
    /// `templateCount`: workloads that run no pod now, read from their templates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_count: Option<u64>,
    /// `hasPolicyObjects`.
    pub has_policy_objects: bool,
    /// `policyEngine`: a policy engine the cluster runs, by name, for CIS 5.2.1.
    pub policy_engine: Option<String>,
    /// `isTruncated`: more pods than one answer reads, the first ones were scored.
    pub is_truncated: bool,
    /// `namespaces`.
    pub namespaces: Vec<KubernetesComplianceNamespace>,
    /// `nodeBenchmark`: what kube-bench read of the nodes; `null` when it does not run.
    pub node_benchmark: Option<KubernetesComplianceNodeBenchmark>,
    /// `frameworks`.
    pub frameworks: Vec<KubernetesComplianceFrameworkResponse>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_and_requirement_status_strings_match_node() {
        assert_eq!(
            get_kubernetes_compliance_route("cluster-123"),
            "/kubernetes-resource/compliance/cluster-123"
        );
        assert_eq!(ComplianceRequirementStatus::Passing.as_str(), "Passing");
        assert_eq!(ComplianceRequirementStatus::Failing.as_str(), "Failing");
        assert_eq!(
            ComplianceRequirementStatus::NotEvaluated.as_str(),
            "Not evaluated"
        );
        assert_eq!(
            ComplianceRequirementStatus::TurnedOff.as_str(),
            "Turned off"
        );
    }
}
