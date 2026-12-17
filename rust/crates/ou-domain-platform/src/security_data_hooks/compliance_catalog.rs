//! The frameworks the Compliance pages score, and what a compliance setting may name of them
//! (Node's `Types/DataSecurity/ComplianceFramework`, `ComplianceRequirementCatalog`,
//! `DataStoreResource` and `Types/Kubernetes/Compliance/*` at `9d77202ce4e`): the data
//! frameworks and their requirements, a Kubernetes cluster's own frameworks and the controls
//! each is scored on, and the objects a cluster's finding names.

use crate::data_observability::js::is_js_white_space;

/// The data frameworks Data Security scores (`ALL_COMPLIANCE_FRAMEWORKS`).
pub const COMPLIANCE_FRAMEWORKS: [&str; 9] = [
    "GDPR",
    "CCPA",
    "HIPAA",
    "PCI DSS",
    "SOC 2",
    "ISO 27001",
    "NIST CSF",
    "LGPD",
    "DPDP",
];

/// Each data framework's requirements, as the catalog names them (`COMPLIANCE_REQUIREMENTS`).
pub const COMPLIANCE_REQUIREMENTS: [(&str, &str); 50] = [
    ("GDPR", "Art. 5(1)(c)"),
    ("GDPR", "Art. 5(1)(e)"),
    ("GDPR", "Art. 25"),
    ("GDPR", "Art. 28"),
    ("GDPR", "Art. 30"),
    ("GDPR", "Art. 32"),
    ("GDPR", "Arts. 44-49"),
    ("CCPA", "1798.100(c)"),
    ("CCPA", "1798.150"),
    ("HIPAA", "164.308(a)(4)"),
    ("HIPAA", "164.308(a)(7)"),
    ("HIPAA", "164.312(a)(1)"),
    ("HIPAA", "164.312(a)(2)(iv)"),
    ("HIPAA", "164.312(b)"),
    ("HIPAA", "164.312(e)(1)"),
    ("PCI DSS", "3.3.1"),
    ("PCI DSS", "3.4.1"),
    ("PCI DSS", "3.5.1"),
    ("PCI DSS", "4.2.1"),
    ("PCI DSS", "7.2"),
    ("PCI DSS", "7.2.4"),
    ("PCI DSS", "8.3.2"),
    ("PCI DSS", "10.2"),
    ("SOC 2", "A1.2"),
    ("SOC 2", "CC6.1"),
    ("SOC 2", "CC6.2"),
    ("SOC 2", "CC6.7"),
    ("SOC 2", "CC7.2"),
    ("ISO 27001", "A.5.9"),
    ("ISO 27001", "A.5.12"),
    ("ISO 27001", "A.5.15"),
    ("ISO 27001", "A.5.18"),
    ("ISO 27001", "A.5.34"),
    ("ISO 27001", "A.8.11"),
    ("ISO 27001", "A.8.12"),
    ("ISO 27001", "A.8.13"),
    ("ISO 27001", "A.8.15"),
    ("ISO 27001", "A.8.24"),
    ("NIST CSF", "ID.AM-07"),
    ("NIST CSF", "PR.AA-05"),
    ("NIST CSF", "PR.DS-01"),
    ("NIST CSF", "PR.DS-02"),
    ("NIST CSF", "PR.DS-11"),
    ("NIST CSF", "DE.CM-09"),
    ("LGPD", "Art. 6"),
    ("LGPD", "Art. 33"),
    ("LGPD", "Art. 46"),
    ("DPDP", "Sec. 8(5)"),
    ("DPDP", "Sec. 8(7)"),
    ("DPDP", "Sec. 16"),
];

/// A Kubernetes cluster's own frameworks (`ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS`).
pub const KUBERNETES_COMPLIANCE_FRAMEWORKS: [&str; 4] = [
    "PSS Baseline",
    "PSS Restricted",
    "CIS Kubernetes",
    "NSA/CISA Hardening",
];

/// The Pod Security Standards' Baseline controls (`BASELINE_CONTROLS`).
const BASELINE_CONTROLS: [&str; 12] = [
    "HostProcess",
    "Host Namespaces",
    "Privileged Containers",
    "Capabilities",
    "HostPath Volumes",
    "Host Ports",
    "Host Probes / Lifecycle Hooks",
    "AppArmor",
    "SELinux",
    "/proc Mount Type",
    "Seccomp",
    "Sysctls",
];

/// What the Restricted policy adds to the Baseline's (`RESTRICTED_ONLY_CONTROLS`).
const RESTRICTED_ONLY_CONTROLS: [&str; 6] = [
    "Volume Types",
    "Privilege Escalation",
    "Running as Non-root",
    "Running as Non-root user",
    "Seccomp (Restricted)",
    "Capabilities (Restricted)",
];

/// The CIS Kubernetes Benchmark's controls scored from the API (`CIS_SCORED_CONTROLS`).
const CIS_SCORED_CONTROLS: [&str; 27] = [
    "5.1.1", "5.1.2", "5.1.3", "5.1.4", "5.1.5", "5.1.8", "5.1.9", "5.1.10", "5.1.11", "5.1.12",
    "5.1.13", "5.2.1", "5.2.2", "5.2.3", "5.2.4", "5.2.5", "5.2.6", "5.2.7", "5.2.8", "5.2.9",
    "5.2.10", "5.2.11", "5.2.12", "5.3.2", "5.4.1", "5.6.2", "5.6.4",
];

/// The NSA/CISA Kubernetes Hardening Guide's controls (`NSA_CISA_CONTROLS`).
const NSA_CISA_CONTROLS: [&str; 24] = [
    "Non-root containers",
    "Immutable container file systems",
    "No privileged containers",
    "No privilege escalation",
    "No host namespaces",
    "No HostPath volumes",
    "No added capabilities",
    "Seccomp, AppArmor and SELinux",
    "Pod security enforced",
    "Service account tokens mounted only where needed",
    "Workloads in namespaces of their own",
    "Default-deny network policies",
    "Resource limits on every container",
    "etcd over TLS, with client certificates",
    "Control plane traffic over TLS",
    "Kubeconfig and credential files protected",
    "Anonymous requests refused",
    "RBAC and Node authorization",
    "No static token authentication",
    "cluster-admin bound only where needed",
    "No wildcards in roles",
    "Least access to Secrets",
    "Nothing granted to anonymous users",
    "API server audit logging",
];

/// The kinds of object a cluster's finding names (`KUBERNETES_COMPLIANCE_OBJECT_KINDS`).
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

/// The kinds no namespace holds (`CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS`).
const CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS: [&str; 3] =
    ["ClusterRole", "ClusterRoleBinding", "Node"];

/// The longest name Kubernetes gives an object, a DNS subdomain
/// (`KUBERNETES_OBJECT_NAME_MAX_LENGTH`).
pub const KUBERNETES_OBJECT_NAME_MAX_LENGTH: usize = 253;

/// The resources a compliance setting is for (`ALL_DATA_STORE_RESOURCE_KINDS`).
pub const DATA_STORE_RESOURCE_KINDS: [&str; 6] = [
    "KubernetesCluster",
    "DockerHost",
    "PodmanHost",
    "DatabaseServer",
    "CloudResource",
    "Service",
];

/// `isComplianceFramework`.
pub fn is_compliance_framework(value: &str) -> bool {
    COMPLIANCE_FRAMEWORKS.contains(&value)
}

/// `isRequirementOf`: whether a requirement is one the data framework is scored on.
pub fn is_requirement_of(framework: &str, requirement: &str) -> bool {
    COMPLIANCE_REQUIREMENTS
        .iter()
        .any(|(of, named)| *of == framework && *named == requirement)
}

/// `isKubernetesComplianceFramework`.
pub fn is_kubernetes_compliance_framework(value: &str) -> bool {
    KUBERNETES_COMPLIANCE_FRAMEWORKS.contains(&value)
}

/// `readNodeBenchmarkRequirement`: whether a requirement names a check of a node benchmark -
/// the generic CIS benchmark's sections 1 to 4 (`2.1`, `1.2.16`), or a managed platform's
/// worker node section under its prefix (`EKS 3.2.1`).
fn is_node_benchmark_requirement(requirement: &str) -> bool {
    let part = |text: &str| {
        !text.is_empty() && text.len() <= 3 && text.bytes().all(|b| b.is_ascii_digit())
    };
    for prefix in ["EKS ", "GKE ", "AKS "] {
        if let Some(check) = requirement.strip_prefix(prefix) {
            // `^3\.[0-9]{1,3}\.[0-9]{1,3}$`
            let parts: Vec<&str> = check.split('.').collect();
            return parts.len() == 3 && parts[0] == "3" && part(parts[1]) && part(parts[2]);
        }
    }
    // `^(2\.[0-9]{1,3}|[134]\.[0-9]{1,3}\.[0-9]{1,3})$`
    let parts: Vec<&str> = requirement.split('.').collect();
    match parts.as_slice() {
        ["2", second] => part(second),
        [first, second, third] => matches!(*first, "1" | "3" | "4") && part(second) && part(third),
        _ => false,
    }
}

/// `isKubernetesComplianceRequirement`: whether a requirement is a control the framework is
/// scored on - a CIS node control whether or not kube-bench has scored it yet.
pub fn is_kubernetes_compliance_requirement(framework: &str, requirement: &str) -> bool {
    match framework {
        "PSS Baseline" => BASELINE_CONTROLS.contains(&requirement),
        "PSS Restricted" => {
            BASELINE_CONTROLS.contains(&requirement)
                || RESTRICTED_ONLY_CONTROLS.contains(&requirement)
        }
        "CIS Kubernetes" => {
            CIS_SCORED_CONTROLS.contains(&requirement) || is_node_benchmark_requirement(requirement)
        }
        "NSA/CISA Hardening" => NSA_CISA_CONTROLS.contains(&requirement),
        _ => false,
    }
}

/// `isKubernetesNamespaceName`: at most 63 characters, `^[a-z0-9]([-a-z0-9]*[a-z0-9])?$`.
pub fn is_kubernetes_namespace_name(value: &str) -> bool {
    let bytes = value.as_bytes();
    let edge = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes.first().is_some_and(edge)
        && bytes.last().is_some_and(edge)
        && bytes.iter().all(|b| edge(b) || *b == b'-')
}

/// `isKubernetesComplianceObjectKind`.
pub fn is_kubernetes_compliance_object_kind(value: &str) -> bool {
    KUBERNETES_COMPLIANCE_OBJECT_KINDS.contains(&value)
}

/// `isClusterScopedComplianceObjectKind`.
pub fn is_cluster_scoped_compliance_object_kind(kind: &str) -> bool {
    CLUSTER_SCOPED_COMPLIANCE_OBJECT_KINDS.contains(&kind)
}

/// `isKubernetesObjectName`: a name Kubernetes allows - at most 253 characters, not `.` or
/// `..`, with no slash, white space or control character.
pub fn is_kubernetes_object_name(value: &str) -> bool {
    let length = value.encode_utf16().count();
    length > 0
        && length <= KUBERNETES_OBJECT_NAME_MAX_LENGTH
        && value != "."
        && value != ".."
        && !value
            .chars()
            .any(|c| c == '/' || is_js_white_space(c) || u32::from(c) < 32 || u32::from(c) == 127)
}

/// `isDataStoreResourceKind`.
pub fn is_data_store_resource_kind(value: &str) -> bool {
    DATA_STORE_RESOURCE_KINDS.contains(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_framework_is_scored_on_its_own_requirements() {
        assert!(is_compliance_framework("PCI DSS"));
        assert!(!is_compliance_framework("PCI-DSS"));
        assert!(is_requirement_of("PCI DSS", "3.4.1"));
        assert!(is_requirement_of("GDPR", "Arts. 44-49"));
        assert!(!is_requirement_of("GDPR", "3.4.1"));
        assert!(is_requirement_of("DPDP", "Sec. 16"));
    }

    #[test]
    fn a_kubernetes_framework_is_scored_on_its_controls() {
        assert!(is_kubernetes_compliance_requirement(
            "PSS Baseline",
            "Host Ports"
        ));
        assert!(!is_kubernetes_compliance_requirement(
            "PSS Baseline",
            "Volume Types"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "PSS Restricted",
            "Volume Types"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "PSS Restricted",
            "Seccomp"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "5.2.12"
        ));
        assert!(!is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "5.1.6"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "1.2.16"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "2.7"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "EKS 3.2.1"
        ));
        assert!(!is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "EKS 4.1.1"
        ));
        assert!(!is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "4.1"
        ));
        assert!(!is_kubernetes_compliance_requirement(
            "CIS Kubernetes",
            "1.2.1234"
        ));
        assert!(is_kubernetes_compliance_requirement(
            "NSA/CISA Hardening",
            "No wildcards in roles"
        ));
        assert!(!is_kubernetes_compliance_requirement("GDPR", "Art. 25"));
    }

    #[test]
    fn names_are_ones_kubernetes_allows() {
        assert!(is_kubernetes_namespace_name("kube-system"));
        assert!(is_kubernetes_namespace_name("a"));
        assert!(!is_kubernetes_namespace_name("-system"));
        assert!(!is_kubernetes_namespace_name("Kube"));
        assert!(!is_kubernetes_namespace_name(&"a".repeat(64)));
        assert!(is_kubernetes_object_name("api-7d4f.v2"));
        assert!(!is_kubernetes_object_name(".."));
        assert!(!is_kubernetes_object_name("a/b"));
        assert!(!is_kubernetes_object_name("a b"));
        assert!(!is_kubernetes_object_name("a\u{7f}"));
        assert!(!is_kubernetes_object_name(&"a".repeat(254)));
        assert!(is_cluster_scoped_compliance_object_kind("Node"));
        assert!(!is_cluster_scoped_compliance_object_kind("Pod"));
        assert!(is_data_store_resource_kind("CloudResource"));
        assert!(!is_data_store_resource_kind("Host"));
    }
}
