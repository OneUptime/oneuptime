//! What a compliance control found on a cluster (#9627, Node's
//! `KubernetesComplianceFinding`), in the words of the objects themselves: the field a
//! workload sets and what it sets it to, the role a binding grants, the namespace with
//! no NetworkPolicy. Field paths and values are Kubernetes' own, drawn as code in every
//! language; only the control's own explanation and fix are worded (the catalog).

use crate::compliance::agent_workloads::{OneUptimeAgentComponent, OneUptimeAgentNodeRead};
use crate::compliance::rbac::{OneUptimeAgentInstall, OneUptimeAgentNodesProxyReason};
use serde::{Deserialize, Serialize};

/// `KubernetesComplianceDetail`: one thing found wrong, a field of the object, of one of
/// its containers or volumes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceDetail {
    /// `container`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container: Option<String>,
    /// `volume`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,
    /// `field`: as Kubernetes names it from the object or the part,
    /// "securityContext.privileged".
    pub field: String,
    /// `value`: what it is set to, as written ("true", "NET_ADMIN, SYS_ADMIN").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `isNotSet`: the field is not set where the control needs it set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_not_set: Option<bool>,
}

/// `KubernetesComplianceObject`: the object a control failed on - a workload, a pod, a
/// namespace, a role, a binding, a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KubernetesComplianceObject {
    /// `kind`.
    pub kind: String,
    /// `namespace`: "" for a cluster-wide object.
    pub namespace: String,
    /// `name`.
    pub name: String,
}

/// `KubernetesComplianceAgentObject`: a binding (#9878) or a workload (#9929) the
/// OneUptime agent's chart made.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceAgentObject {
    /// `nodesProxyReasons`: why its role grants nodes/proxy, as the chart labels it.
    #[serde(default)]
    pub nodes_proxy_reasons: Vec<OneUptimeAgentNodesProxyReason>,
    /// `installedAs`: how it was installed, as its role's label says (#9928).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_as: Option<OneUptimeAgentInstall>,
    /// `component`: the agent's component a workload is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component: Option<OneUptimeAgentComponent>,
    /// `nodeReads`: what the node collector's pods read from the node (#12522).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_reads: Option<Vec<OneUptimeAgentNodeRead>>,
}

/// `KubernetesComplianceFinding`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceFinding {
    /// `object`.
    pub object: KubernetesComplianceObject,
    /// `details`.
    #[serde(default)]
    pub details: Vec<KubernetesComplianceDetail>,
    /// `podCount`: a workload's pods that fail the control, when it is a workload's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pod_count: Option<u64>,
    /// `isFromTemplate`: read from the workload's pod template, as no pod of it runs
    /// now (#9880).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_from_template: Option<bool>,
    /// `oneUptimeAgent`: the OneUptime agent's own binding or workload, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_uptime_agent: Option<KubernetesComplianceAgentObject>,
}

/// `KubernetesComplianceAcceptedFinding`: a finding someone accepted for its object
/// (#9874) - it still fails the control, but counts as passing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesComplianceAcceptedFinding {
    /// The finding.
    #[serde(flatten)]
    pub finding: KubernetesComplianceFinding,
    /// `acceptanceId`: the setting that accepts it, revoked by its id.
    pub acceptance_id: String,
}

/// `getComplianceDetailKey`: a detail's own key, so the same field of the same part is
/// said once.
pub fn get_compliance_detail_key(detail: &KubernetesComplianceDetail) -> String {
    [
        detail.container.as_deref().unwrap_or(""),
        detail.volume.as_deref().unwrap_or(""),
        detail.field.as_str(),
        detail.value.as_deref().unwrap_or(""),
        if detail.is_not_set == Some(true) {
            "unset"
        } else {
            ""
        },
    ]
    .join("|")
}

/// `getComplianceObjectKey`: "kind|namespace|name".
pub fn get_compliance_object_key(object: &KubernetesComplianceObject) -> String {
    format!("{}|{}|{}", object.kind, object.namespace, object.name)
}
