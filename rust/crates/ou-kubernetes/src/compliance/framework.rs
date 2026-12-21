//! The frameworks a Kubernetes cluster itself is scored against (#9627, Node's
//! `KubernetesComplianceFramework`): the Pod Security Standards' two policies, the CIS
//! Kubernetes Benchmark and the NSA/CISA Kubernetes Hardening Guide (#9875). Each value
//! is the name a framework's tile prints, and the key a compliance setting stores
//! (`DataSecurityComplianceSetting.framework`), so none changes once released. Also the
//! objects a finding names (#9874), and so the objects a finding can be accepted for.

use crate::js::utf16_len;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// `KubernetesComplianceFramework`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum KubernetesComplianceFramework {
    /// "PSS Baseline".
    #[serde(rename = "PSS Baseline")]
    PssBaseline,
    /// "PSS Restricted".
    #[serde(rename = "PSS Restricted")]
    PssRestricted,
    /// "CIS Kubernetes".
    #[serde(rename = "CIS Kubernetes")]
    CisKubernetes,
    /// "NSA/CISA Hardening".
    #[serde(rename = "NSA/CISA Hardening")]
    NsaCisaHardening,
}

impl KubernetesComplianceFramework {
    /// The framework's name, as Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PssBaseline => "PSS Baseline",
            Self::PssRestricted => "PSS Restricted",
            Self::CisKubernetes => "CIS Kubernetes",
            Self::NsaCisaHardening => "NSA/CISA Hardening",
        }
    }

    /// The framework of a name, as a setting stores it.
    pub fn parse(value: &str) -> Option<Self> {
        ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS
            .into_iter()
            .find(|framework| framework.as_str() == value)
    }
}

/// `ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS`.
pub const ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS: [KubernetesComplianceFramework; 4] = [
    KubernetesComplianceFramework::PssBaseline,
    KubernetesComplianceFramework::PssRestricted,
    KubernetesComplianceFramework::CisKubernetes,
    KubernetesComplianceFramework::NsaCisaHardening,
];

/// `isKubernetesComplianceFramework`.
pub fn is_kubernetes_compliance_framework(value: &str) -> bool {
    KubernetesComplianceFramework::parse(value).is_some()
}

/// `isKubernetesNamespaceName`: a namespace's name as Kubernetes allows one (an RFC
/// 1123 label, `/^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/`, at most 63 characters).
pub fn is_kubernetes_namespace_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    let is_end = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    match (bytes.first(), bytes.last()) {
        (Some(first), Some(last)) => {
            bytes.len() <= 63
                && is_end(first)
                && is_end(last)
                && bytes.iter().all(|byte| is_end(byte) || *byte == b'-')
        }
        _ => false,
    }
}

/// `KUBERNETES_COMPLIANCE_OBJECT_KINDS`: the objects a finding names, as Kubernetes
/// names each kind.
pub const KUBERNETES_COMPLIANCE_OBJECT_KINDS: [&str; 15] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "ReplicaSet",
    "Job",
    "CronJob",
    "DeploymentConfig",
    "Pod",
    "Role",
    "ClusterRole",
    "RoleBinding",
    "ClusterRoleBinding",
    "ServiceAccount",
    "Namespace",
    "Node",
];

/// `CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS`: the kinds no namespace holds.
pub const CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS: [&str; 3] =
    ["ClusterRole", "ClusterRoleBinding", "Node"];

/// `isKubernetesComplianceObjectKind`.
pub fn is_kubernetes_compliance_object_kind(value: &str) -> bool {
    KUBERNETES_COMPLIANCE_OBJECT_KINDS.contains(&value)
}

/// `isClusterScopedComplianceObjectKind`.
pub fn is_cluster_scoped_compliance_object_kind(kind: &str) -> bool {
    CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS.contains(&kind)
}

/// `KUBERNETES_OBJECT_NAME_MAX_LENGTH`: the longest name Kubernetes gives an object.
pub const KUBERNETES_OBJECT_NAME_MAX_LENGTH: usize = 253;

/// `isKubernetesObjectName`: an object's name as Kubernetes allows one - at most 253
/// characters (UTF-16 units, as JavaScript counts them), none of them a slash, a space
/// (JavaScript's `\s`) or a control character, and never "." or "..". Looser than a
/// DNS name on purpose: a role may be named "system:node-proxier".
pub fn is_kubernetes_object_name(value: &str) -> bool {
    let length = utf16_len(value);
    length > 0
        && length <= KUBERNETES_OBJECT_NAME_MAX_LENGTH
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| c == '/' || crate::js_builtins::is_js_white_space(c))
        && !value
            .chars()
            .any(|c| u32::from(c) < 32 || u32::from(c) == 127)
}

/// `isKubernetesAcceptanceInForce`: whether an accepted finding still holds - until its
/// expiry, when it has one. Once that passes the finding fails again, as it did before
/// it was accepted.
pub fn is_kubernetes_acceptance_in_force(
    expires_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    expires_at.is_none_or(|expires_at| expires_at > now)
}

/// `isKubernetesAcceptanceInForce` of an expiry written as text (an answer's
/// `expiresAt`): a text that is no time (`new Date(text)` is NaN) never expires, as in
/// Node; an empty one is none.
pub fn is_kubernetes_acceptance_text_in_force(
    expires_at: Option<&str>,
    now: DateTime<Utc>,
) -> bool {
    match expires_at.filter(|text| !text.is_empty()) {
        None => true,
        Some(text) => {
            crate::js_builtins::date_parse(text).is_none_or(|time| time > now.timestamp_millis())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_rfc1123_namespace_names() {
        assert!(is_kubernetes_namespace_name("default"));
        assert!(is_kubernetes_namespace_name("kube-system"));
        assert!(is_kubernetes_namespace_name("a"));
        assert!(!is_kubernetes_namespace_name(""));
        assert!(!is_kubernetes_namespace_name("-bad"));
        assert!(!is_kubernetes_namespace_name("bad-"));
        assert!(!is_kubernetes_namespace_name("Upper"));
        assert!(!is_kubernetes_namespace_name(&"a".repeat(64)));
    }
}
