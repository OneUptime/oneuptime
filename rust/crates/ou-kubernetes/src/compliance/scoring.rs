//! How a cluster stands against each framework (#9627, Node's
//! `KubernetesComplianceScoring`): its controls scored from the snapshot, with what is
//! turned off and what is accepted left out.

use crate::compliance::api_types::ComplianceRequirementStatus;
use crate::compliance::finding::{
    KubernetesComplianceAcceptedFinding, KubernetesComplianceFinding, KubernetesComplianceObject,
};
use crate::compliance::framework::KubernetesComplianceFramework;
use crate::js_builtins::serialize_optional_number;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `MAX_FINDINGS_PER_CONTROL`: the most objects one control's answer lists; how many fail
/// is still counted.
pub const MAX_FINDINGS_PER_CONTROL: usize = 200;

/// `KubernetesComplianceNotEvaluatedReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KubernetesComplianceNotEvaluatedReason {
    /// The agent has reported no pod of the cluster.
    NoPods,
    /// Every namespace that runs pods is turned off for the framework.
    NoPodsInScope,
    /// Its pods were stored before their security fields were kept.
    PodsNotRead,
    /// The agent does not send RBAC, service accounts and network policies.
    PolicyObjectsNotRead,
    /// kube-bench does not run on the cluster: compliance.nodeBenchmark is off (#9873).
    NodeBenchmarkNotRun,
    /// kube-bench ran, but checked it on no node.
    NodeBenchmarkNotChecked,
    /// The benchmark kube-bench ran leaves it to a person's review.
    NodeBenchmarkManual,
    /// The provider runs the cluster's control plane, which no pod reaches.
    ManagedControlPlane,
}

/// `KubernetesComplianceSetting`: a compliance setting as the scoring reads one, oldest
/// first, the last wins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceSetting {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: a control of the framework; "" for the whole framework.
    pub requirement: String,
    /// `namespace`: a namespace of the cluster; "" for the whole cluster.
    pub namespace: String,
    /// `isEnabled`.
    pub is_enabled: bool,
}

/// `KubernetesComplianceAcceptance`: a finding accepted for an object (#9874).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceAcceptance {
    /// `id`: the setting that accepts it, which the page revokes it by.
    pub id: String,
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: a control of the framework; "" for every control of it.
    pub requirement: String,
    /// `object`.
    pub object: KubernetesComplianceObject,
}

/// `KubernetesComplianceRequirementResult`: one control's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceRequirementResult {
    /// `requirement`.
    pub requirement: String,
    /// `title`.
    pub title: String,
    /// `status`.
    pub status: ComplianceRequirementStatus,
    /// `notEvaluatedReason`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_evaluated_reason: Option<KubernetesComplianceNotEvaluatedReason>,
    /// `failingCount`: how many objects fail it, what is turned off or accepted left out.
    pub failing_count: u64,
    /// `findings`: the objects that fail it, at most [`MAX_FINDINGS_PER_CONTROL`].
    pub findings: Vec<KubernetesComplianceFinding>,
    /// `accepted`: the objects that fail it but are accepted (#9874), at most
    /// [`MAX_FINDINGS_PER_CONTROL`]; they count as passing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<Vec<KubernetesComplianceAcceptedFinding>>,
    /// `acceptedCount`: how many objects are accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_count: Option<u64>,
    /// `turnedOffNamespaces`: the namespaces it is turned off for.
    pub turned_off_namespaces: Vec<String>,
}

/// `KubernetesComplianceFrameworkResult`: how the cluster stands against one framework.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFrameworkResult {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `fullName`.
    pub full_name: String,
    /// `scope`.
    pub scope: String,
    /// `score`: 0 to 100, or `null` when nothing could be evaluated.
    #[serde(serialize_with = "serialize_optional_number")]
    pub score: Option<f64>,
    /// `isTurnedOff`: turned off for the whole cluster.
    pub is_turned_off: bool,
    /// `turnedOffRequirements`: controls turned off for the whole cluster.
    pub turned_off_requirements: Vec<String>,
    /// `turnedOffNamespaces`: namespaces the whole framework is turned off for.
    pub turned_off_namespaces: Vec<String>,
    /// `workloadsEvaluated`: workloads whose pods - or, running none, whose pod template
    /// (#9880) - were read, outside the namespaces turned off.
    pub workloads_evaluated: u64,
    /// `workloadsPassing`: of those, the ones no pod control fails, what is accepted left
    /// out.
    pub workloads_passing: u64,
    /// `workloadsFromTemplates`: of those, the ones read from their pod template.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workloads_from_templates: Option<u64>,
    /// `acceptedCount`: findings accepted, over every control (#9874).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted_count: Option<u64>,
    /// `podsNotRead`: pods stored before their security fields were kept.
    pub pods_not_read: u64,
    /// `failingByNamespace`: failing objects by namespace.
    pub failing_by_namespace: BTreeMap<String, u64>,
    /// `requirements`.
    pub requirements: Vec<KubernetesComplianceRequirementResult>,
}
