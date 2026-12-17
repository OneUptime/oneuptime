//! The NSA/CISA Kubernetes Hardening Guide, as what OneUptime can read (#9875, Node's
//! `NsaCisaHardening`).
//!
//! The guide (v1.2, August 2022) is the document US public-sector and defence auditors
//! ask for beside the CIS benchmark. It numbers nothing, so each control here is named by
//! a short title of OneUptime's own and the guide's section it is from. Each is answered
//! from one place:
//!
//! - the pods (and the pod templates of workloads that run none, #9880), by the same
//!   reading as the Pod Security Standards, and by two checks of the guide's own:
//!   immutable root file systems, and CPU and memory limits on every container;
//! - the RBAC, service accounts, namespaces and NetworkPolicies the agent sends, by the
//!   CIS benchmark's checks where the guide asks the same, and by two of its own: a
//!   default-deny NetworkPolicy, both ways, in every namespace that runs pods, and
//!   nothing granted to anonymous users;
//! - the nodes and the control plane, by the CIS benchmark's node and control plane
//!   checks kube-bench reads (#9873), when it runs.
//!
//! What it asks that none of these answers - image scanning, Secrets' encryption at rest,
//! the network around the nodes, threat detection, patching - is listed as not scored,
//! with why ([`NSA_CISA_NOT_SCORED`]), and is never passed or failed. A control whose
//! source the cluster has not told - no kube-bench, an agent that sends no RBAC - is not
//! evaluated, as every framework's is, and counts neither way.
//!
//! A control's requirement is its English title: what a setting stores, so none changes
//! once released. Its words are OneUptime's - keys of the Dashboard's locales, verbatim;
//! where the CIS benchmark checks the same thing, they are the benchmark control's.

use crate::compliance::cis_kubernetes_benchmark::{
    binding_finding, check_cis_pod_control, evaluate_cis_cluster_control, own_bindings,
    CisPodCheckContext,
};
use crate::compliance::finding::{
    KubernetesComplianceDetail, KubernetesComplianceFinding, KubernetesComplianceObject,
};
use crate::compliance::pod_security_standards::{
    check_pod_security_control, PodSecurityControl, PodSecurityLevel, PodSecurityOptions,
};
use crate::compliance::snapshot::{
    get_namespaces_with_pods, KubernetesComplianceNetworkPolicy, KubernetesComplianceSnapshot,
};
use crate::node_benchmark::NodeBenchmarkFamily;
use crate::pod_security::{PodSecurity, PodSecurityContainer, PodSecurityContainerList};
use serde::{Deserialize, Serialize};

/// `NsaCisaSection`: the guide's sections, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NsaCisaSection {
    /// "PodSecurity".
    PodSecurity,
    /// "NetworkSeparation".
    NetworkSeparation,
    /// "Authentication".
    Authentication,
    /// "AuditLogging".
    AuditLogging,
    /// "Upgrades".
    Upgrades,
}

impl NsaCisaSection {
    /// Every section, in the guide's order.
    pub const ALL: [Self; 5] = [
        Self::PodSecurity,
        Self::NetworkSeparation,
        Self::Authentication,
        Self::AuditLogging,
        Self::Upgrades,
    ];

    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PodSecurity => "PodSecurity",
            Self::NetworkSeparation => "NetworkSeparation",
            Self::Authentication => "Authentication",
            Self::AuditLogging => "AuditLogging",
            Self::Upgrades => "Upgrades",
        }
    }

    /// The section of a name.
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|section| section.as_str() == value)
    }
}

/// `NSA_CISA_SECTION_WORDS`: each section's name, as the guide words it.
pub const NSA_CISA_SECTION_WORDS: [(NsaCisaSection, &str); 5] = [
    (NsaCisaSection::PodSecurity, "Kubernetes Pod security"),
    (
        NsaCisaSection::NetworkSeparation,
        "Network separation and hardening",
    ),
    (
        NsaCisaSection::Authentication,
        "Authentication and authorization",
    ),
    (
        NsaCisaSection::AuditLogging,
        "Audit logging and threat detection",
    ),
    (
        NsaCisaSection::Upgrades,
        "Upgrading and application security practices",
    ),
];

/// `NSA_CISA_SECTION_WORDS[section]`.
pub fn nsa_cisa_section_words(section: NsaCisaSection) -> &'static str {
    NSA_CISA_SECTION_WORDS
        .iter()
        .find(|(each, _)| *each == section)
        .map_or("", |(_, words)| *words)
}

/// `NsaCisaSource`: where a control is answered from, which says when it cannot be yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NsaCisaSource {
    /// "Pods": the pods and the templates of workloads that run none.
    Pods,
    /// "PolicyObjects": RBAC, service accounts and NetworkPolicies.
    PolicyObjects,
    /// "Namespaces": the namespaces that run pods, and their labels.
    Namespaces,
    /// "Nodes": kube-bench's node and control plane checks.
    Nodes,
}

impl NsaCisaSource {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pods => "Pods",
            Self::PolicyObjects => "PolicyObjects",
            Self::Namespaces => "Namespaces",
            Self::Nodes => "Nodes",
        }
    }

    /// The source of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::Pods,
            Self::PolicyObjects,
            Self::Namespaces,
            Self::Nodes,
        ]
        .into_iter()
        .find(|source| source.as_str() == value)
    }
}

/// `NsaCisaPodCheckContext`: what a pod check reads besides the pod - the namespace it
/// runs in and the version the cluster is scored against, as the CIS benchmark's pod
/// checks read them.
pub type NsaCisaPodCheckContext<'a> = CisPodCheckContext<'a>;

/// `NsaCisaControl["checkPod"]`: what a pod, or a pod template, fails a control by.
pub type NsaCisaPodCheck =
    fn(&PodSecurity, &NsaCisaPodCheckContext<'_>) -> Vec<KubernetesComplianceDetail>;

/// `NsaCisaControl["isPodRead"]`: whether a pod's block holds what the check reads.
pub type NsaCisaPodRead = fn(&PodSecurity) -> bool;

/// `NsaCisaControl["evaluate"]`: the objects that fail a control.
pub type NsaCisaEvaluate = fn(&KubernetesComplianceSnapshot) -> Vec<KubernetesComplianceFinding>;

/// `NsaCisaControl["nodeChecks"]`: the kube-bench checks that answer a control, by
/// benchmark family, in Node's order.
pub type NsaCisaNodeChecks = &'static [(NodeBenchmarkFamily, &'static [&'static str])];

/// `NsaCisaControl`: one of the guide's controls, and the one source that answers it.
#[derive(Debug, Clone, Copy)]
pub struct NsaCisaControl {
    /// `requirement`: its key - its title, in English.
    pub requirement: &'static str,
    /// `section`.
    pub section: NsaCisaSection,
    /// `title`.
    pub title: &'static str,
    /// `description`.
    pub description: &'static str,
    /// `fix`.
    pub fix: &'static str,
    /// `source`.
    pub source: NsaCisaSource,
    /// `checkPod`: Pods - what a pod, or a pod template, fails it by.
    pub check_pod: Option<NsaCisaPodCheck>,
    /// `isPodRead`: Pods - whether a pod's block holds what `check_pod` reads; every
    /// block does by default.
    pub is_pod_read: Option<NsaCisaPodRead>,
    /// `evaluate`: PolicyObjects and Namespaces - the objects that fail it.
    pub evaluate: Option<NsaCisaEvaluate>,
    /// `needsPods`: PolicyObjects - whether it also looks at the namespaces pods run in.
    pub needs_pods: Option<bool>,
    /// `nodeChecks`: Nodes - the kube-bench checks that answer it, by benchmark family.
    pub node_checks: Option<NsaCisaNodeChecks>,
}

impl NsaCisaControl {
    /// `nodeChecks?.[family]`: the kube-bench checks of one family that answer it.
    pub fn node_checks_of(&self, family: NodeBenchmarkFamily) -> Option<&'static [&'static str]> {
        self.node_checks?
            .iter()
            .find(|(each, _)| *each == family)
            .map(|(_, checks)| *checks)
    }
}

// ---------------------------------------------------------------------------
// The guide's own checks
// ---------------------------------------------------------------------------

/// `pss(control)`: a Pod Security Standards control at Restricted, as a pod check.
fn pss(
    control: PodSecurityControl,
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    check_pod_security_control(
        control,
        pod,
        &PodSecurityOptions {
            level: PodSecurityLevel::Restricted,
            version: context.version,
        },
    )
}

/// `workContainers`: the containers that run the pod's work - its containers and init
/// containers.
fn work_containers(pod: &PodSecurity) -> impl Iterator<Item = &PodSecurityContainer> {
    pod.containers
        .iter()
        .filter(|container| container.list != PodSecurityContainerList::EphemeralContainers)
}

const READ_ONLY_ROOT_FILESYSTEM_FIELD: &str = "securityContext.readOnlyRootFilesystem";

/// `getWritableRootFilesystemDetails`: immutable container file systems - every
/// container's root file system read only, so an attacker cannot change its binaries.
/// Windows containers have no such setting.
pub fn get_writable_root_filesystem_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    if pod.os_name.as_deref() == Some("windows") {
        return Vec::new();
    }
    work_containers(pod)
        .filter(|container| container.read_only_root_filesystem != Some(true))
        .map(|container| KubernetesComplianceDetail {
            container: Some(container.name.clone()),
            field: READ_ONLY_ROOT_FILESYSTEM_FIELD.to_string(),
            value: (container.read_only_root_filesystem == Some(false))
                .then(|| "false".to_string()),
            is_not_set: (container.read_only_root_filesystem != Some(false)).then_some(true),
            ..KubernetesComplianceDetail::default()
        })
        .collect()
}

/// `NSA_CISA_LIMITED_RESOURCES`: the resources the guide asks every container to be
/// capped on.
pub const NSA_CISA_LIMITED_RESOURCES: [&str; 2] = ["cpu", "memory"];

/// `getMissingLimitDetails`: resource limits - CPU and memory capped on every container,
/// set on it or by a LimitRange's defaults, so one pod cannot starve its node.
pub fn get_missing_limit_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    for container in work_containers(pod) {
        let limits: &[String] = container.limits.as_deref().unwrap_or(&[]);
        for resource in NSA_CISA_LIMITED_RESOURCES {
            if !limits.iter().any(|limit| limit == resource) {
                details.push(KubernetesComplianceDetail {
                    container: Some(container.name.clone()),
                    field: format!("resources.limits.{resource}"),
                    is_not_set: Some(true),
                    ..KubernetesComplianceDetail::default()
                });
            }
        }
    }
    details
}

/// `getPolicyTypes`: a policy's types, as Kubernetes defaults them when it names none.
fn get_policy_types(policy: &KubernetesComplianceNetworkPolicy) -> Vec<&str> {
    let Some(spec) = &policy.spec else {
        return Vec::new();
    };
    if spec.policy_types.is_empty() {
        return if spec.egress_rule_count > 0.0 {
            vec!["Ingress", "Egress"]
        } else {
            vec!["Ingress"]
        };
    }
    spec.policy_types.iter().map(String::as_str).collect()
}

/// The two ways traffic goes, as a NetworkPolicy's types name them.
const DIRECTIONS: [&str; 2] = ["Ingress", "Egress"];

/// `deniesByDefault`: whether a policy denies a direction to every pod of its namespace,
/// by default.
fn denies_by_default(policy: &KubernetesComplianceNetworkPolicy, direction: &str) -> bool {
    policy.spec.as_ref().is_some_and(|spec| {
        spec.selects_all_pods
            && get_policy_types(policy).contains(&direction)
            && if direction == "Ingress" {
                spec.ingress_rule_count == 0.0
            } else {
                spec.egress_rule_count == 0.0
            }
    })
}

/// `getDefaultDenyFindings`: default-deny NetworkPolicies - each namespace that runs pods
/// has a policy that selects all of them and allows no traffic in, and one that allows
/// none out, so only what another policy allows gets through. Only the snapshot's pods
/// and network policies are read.
pub fn get_default_deny_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    let mut findings = Vec::new();
    for namespace in get_namespaces_with_pods(snapshot) {
        let policies: Vec<&KubernetesComplianceNetworkPolicy> = snapshot
            .network_policies
            .iter()
            .filter(|policy| policy.namespace == namespace)
            .collect();
        let missing: Vec<&str> = DIRECTIONS
            .into_iter()
            .filter(|direction| {
                !policies
                    .iter()
                    .any(|policy| denies_by_default(policy, direction))
            })
            .collect();
        if !missing.is_empty() {
            findings.push(KubernetesComplianceFinding {
                object: KubernetesComplianceObject {
                    kind: "Namespace".to_string(),
                    namespace: namespace.clone(),
                    name: namespace,
                },
                details: missing
                    .into_iter()
                    .map(|direction| KubernetesComplianceDetail {
                        field: format!(
                            "NetworkPolicy podSelector: {{}} policyTypes: [{direction}]"
                        ),
                        is_not_set: Some(true),
                        ..KubernetesComplianceDetail::default()
                    })
                    .collect(),
                ..KubernetesComplianceFinding::default()
            });
        }
    }
    findings
}

/// The subjects anyone gets without signing in: `{ kind, name }`.
const ANONYMOUS_SUBJECTS: [(&str, &str); 2] = [
    ("User", "system:anonymous"),
    ("Group", "system:unauthenticated"),
];

/// `getAnonymousBindingFindings`: nothing granted to anonymous users - a binding the
/// cluster's owner made that names system:anonymous or system:unauthenticated grants its
/// role to whoever reaches the API server. Kubernetes' own (the discovery and health
/// endpoints' roles) are built in and left out.
pub fn get_anonymous_binding_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    own_bindings(snapshot)
        .into_iter()
        .filter(|binding| {
            binding.spec.subjects.iter().any(|subject| {
                ANONYMOUS_SUBJECTS
                    .iter()
                    .any(|(kind, name)| subject.kind == *kind && subject.name == *name)
            })
        })
        .map(|binding| binding_finding(binding, Vec::new()))
        .collect()
}

// ---------------------------------------------------------------------------
// Each control's check, as Node's table writes it inline
// ---------------------------------------------------------------------------

/// Non-root containers: Running as Non-root and Running as Non-root user.
fn check_non_root_containers(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    let mut details = pss(PodSecurityControl::RunningAsNonRoot, pod, context);
    details.extend(pss(PodSecurityControl::RunningAsNonRootUser, pod, context));
    details
}

/// Immutable container file systems: `getWritableRootFilesystemDetails`, which reads
/// only the pod.
fn check_writable_root_filesystem(
    pod: &PodSecurity,
    _context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    get_writable_root_filesystem_details(pod)
}

fn check_privileged_containers(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    pss(PodSecurityControl::PrivilegedContainers, pod, context)
}

fn check_privilege_escalation(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    pss(PodSecurityControl::PrivilegeEscalation, pod, context)
}

fn check_host_namespaces(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    pss(PodSecurityControl::HostNamespaces, pod, context)
}

fn check_host_path_volumes(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    pss(PodSecurityControl::HostPathVolumes, pod, context)
}

fn check_added_capabilities(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    pss(PodSecurityControl::CapabilitiesRestricted, pod, context)
}

/// Seccomp, AppArmor and SELinux: the CIS benchmark's 5.6.2, then the standard's
/// AppArmor and SELinux.
fn check_seccomp_app_armor_and_se_linux(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    let mut details = check_cis_pod_control("5.6.2", pod, context);
    details.extend(pss(PodSecurityControl::AppArmor, pod, context));
    details.extend(pss(PodSecurityControl::SELinux, pod, context));
    details
}

/// Workloads in namespaces of their own: the CIS benchmark's 5.6.4.
fn check_default_namespace(
    pod: &PodSecurity,
    context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    check_cis_pod_control("5.6.4", pod, context)
}

/// Resource limits on every container: `getMissingLimitDetails`, which reads only the
/// pod.
fn check_missing_limits(
    pod: &PodSecurity,
    _context: &NsaCisaPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    get_missing_limit_details(pod)
}

/// A block stored before its containers' limits were read (#9875) says nothing of them.
fn is_resources_read(pod: &PodSecurity) -> bool {
    pod.resources_read == Some(true)
}

fn evaluate_pod_security_enforced(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    evaluate_cis_cluster_control("5.2.1", snapshot)
}

fn evaluate_default_service_accounts(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    evaluate_cis_cluster_control("5.1.5", snapshot)
}

fn evaluate_cluster_admin(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    evaluate_cis_cluster_control("5.1.1", snapshot)
}

fn evaluate_wildcards(snapshot: &KubernetesComplianceSnapshot) -> Vec<KubernetesComplianceFinding> {
    evaluate_cis_cluster_control("5.1.3", snapshot)
}

fn evaluate_secrets_access(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    evaluate_cis_cluster_control("5.1.2", snapshot)
}

// ---------------------------------------------------------------------------
// The controls, in the guide's order
// ---------------------------------------------------------------------------

const ETCD_TLS_CHECKS: NsaCisaNodeChecks = &[(
    NodeBenchmarkFamily::Cis,
    &["1.2.23", "1.2.26", "2.1", "2.2", "2.3", "2.4", "2.5", "2.6"],
)];

const CONTROL_PLANE_TLS_CHECKS: NsaCisaNodeChecks = &[(
    NodeBenchmarkFamily::Cis,
    &["1.2.4", "1.2.5", "1.2.24", "1.2.25"],
)];

const CREDENTIAL_FILES_CHECKS: NsaCisaNodeChecks = &[
    (
        NodeBenchmarkFamily::Cis,
        &[
            "1.1.13", "1.1.14", "1.1.15", "1.1.16", "1.1.17", "1.1.18", "1.1.19", "4.1.5", "4.1.6",
        ],
    ),
    (NodeBenchmarkFamily::Eks, &["3.1.1", "3.1.2"]),
    (NodeBenchmarkFamily::Gke, &["3.1.1", "3.1.2"]),
    (NodeBenchmarkFamily::Aks, &["3.1.1", "3.1.2"]),
];

const ANONYMOUS_REQUESTS_CHECKS: NsaCisaNodeChecks = &[
    (NodeBenchmarkFamily::Cis, &["1.2.1", "4.2.1", "4.2.4"]),
    (NodeBenchmarkFamily::Eks, &["3.2.1", "3.2.4"]),
    (NodeBenchmarkFamily::Aks, &["3.2.1", "3.2.4"]),
];

const AUTHORIZATION_CHECKS: NsaCisaNodeChecks = &[
    (
        NodeBenchmarkFamily::Cis,
        &["1.2.6", "1.2.7", "1.2.8", "4.2.2"],
    ),
    (NodeBenchmarkFamily::Eks, &["3.2.2"]),
    (NodeBenchmarkFamily::Aks, &["3.2.2"]),
];

const STATIC_TOKEN_CHECKS: NsaCisaNodeChecks = &[(NodeBenchmarkFamily::Cis, &["1.2.2"])];

const AUDIT_LOGGING_CHECKS: NsaCisaNodeChecks = &[(
    NodeBenchmarkFamily::Cis,
    &["1.2.16", "1.2.17", "1.2.18", "1.2.19"],
)];

/// What each control of the table sets, besides its words and source.
const CONTROL: NsaCisaControl = NsaCisaControl {
    requirement: "",
    section: NsaCisaSection::PodSecurity,
    title: "",
    description: "",
    fix: "",
    source: NsaCisaSource::Pods,
    check_pod: None,
    is_pod_read: None,
    evaluate: None,
    needs_pods: None,
    node_checks: None,
};

/// `NSA_CISA_CONTROLS`: the guide's controls, in its order.
pub static NSA_CISA_CONTROLS: [NsaCisaControl; 24] = [
    // --- Kubernetes Pod security ---------------------------------------------------
    NsaCisaControl {
        requirement: "Non-root containers",
        section: NsaCisaSection::PodSecurity,
        title: "Non-root containers",
        description: "Containers that may run as root.",
        fix: "Set securityContext.runAsNonRoot: true, and a user other than 0.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_non_root_containers),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Immutable container file systems",
        section: NsaCisaSection::PodSecurity,
        title: "Immutable container file systems",
        description: "Containers whose root file system is writable, so whoever runs code in one can change its binaries.",
        fix: "Set securityContext.readOnlyRootFilesystem: true on every container, and mount an emptyDir where it writes.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_writable_root_filesystem),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No privileged containers",
        section: NsaCisaSection::PodSecurity,
        title: "No privileged containers",
        description: "Workloads that run privileged containers.",
        fix: "Remove securityContext.privileged, or set it to false.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_privileged_containers),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No privilege escalation",
        section: NsaCisaSection::PodSecurity,
        title: "No privilege escalation",
        description: "Containers that may gain more privileges than their parent process.",
        fix: "Set securityContext.allowPrivilegeEscalation: false on every container.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_privilege_escalation),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No host namespaces",
        section: NsaCisaSection::PodSecurity,
        title: "No host namespaces",
        description: "Pods must not share the node's network, process or IPC namespace.",
        fix: "Remove hostNetwork, hostPID and hostIPC from the pod, or set them to false.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_host_namespaces),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No HostPath volumes",
        section: NsaCisaSection::PodSecurity,
        title: "No HostPath volumes",
        description: "Workloads that mount directories of the node with hostPath volumes.",
        fix: "Use a PersistentVolumeClaim, an emptyDir or a CSI volume instead.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_host_path_volumes),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No added capabilities",
        section: NsaCisaSection::PodSecurity,
        title: "No added capabilities",
        description: "Containers that do not drop ALL capabilities, or that add some beyond NET_BIND_SERVICE.",
        fix: "Set securityContext.capabilities.drop: [ALL], and add back only what the container needs.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_added_capabilities),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Seccomp, AppArmor and SELinux",
        section: NsaCisaSection::PodSecurity,
        title: "Seccomp, AppArmor and SELinux",
        description: "Containers that run with no seccomp profile, or that turn off AppArmor or loosen SELinux.",
        fix: "Set securityContext.seccompProfile.type: RuntimeDefault on the pod, and leave AppArmor and SELinux at their defaults.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_seccomp_app_armor_and_se_linux),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Pod security enforced",
        section: NsaCisaSection::PodSecurity,
        title: "Pod security enforced",
        description: "Namespaces that run pods with no Pod Security Admission level enforced, when no policy engine runs.",
        fix: "Label each namespace with pod-security.kubernetes.io/enforce: baseline or restricted, or run a policy engine such as Kyverno or Gatekeeper.",
        source: NsaCisaSource::Namespaces,
        evaluate: Some(evaluate_pod_security_enforced),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Service account tokens mounted only where needed",
        section: NsaCisaSection::PodSecurity,
        title: "Default service accounts not used",
        description: "Default service accounts that mount their token into pods, or that are granted a role.",
        fix: "Set automountServiceAccountToken: false on each default service account, and give workloads that call the API a service account of their own.",
        source: NsaCisaSource::PolicyObjects,
        evaluate: Some(evaluate_default_service_accounts),
        ..CONTROL
    },
    // --- Network separation and hardening -------------------------------------------
    NsaCisaControl {
        requirement: "Workloads in namespaces of their own",
        section: NsaCisaSection::NetworkSeparation,
        title: "Nothing in the default namespace",
        description: "Workloads that run in the default namespace.",
        fix: "Move each workload to a namespace of its own.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_default_namespace),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Default-deny network policies",
        section: NsaCisaSection::NetworkSeparation,
        title: "Default-deny network policies",
        description: "Namespaces that run pods with no NetworkPolicy that denies all traffic in, and all traffic out, by default.",
        fix: "Add a NetworkPolicy with podSelector: {} and no rules for each of Ingress and Egress to every namespace, then allow only the traffic each workload needs.",
        source: NsaCisaSource::PolicyObjects,
        needs_pods: Some(true),
        evaluate: Some(get_default_deny_findings),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Resource limits on every container",
        section: NsaCisaSection::NetworkSeparation,
        title: "Resource limits on every container",
        description: "Containers with no CPU or memory limit, set on them or by a LimitRange, so one pod can starve its node.",
        fix: "Set resources.limits.cpu and resources.limits.memory on every container, or a LimitRange with default limits in each namespace.",
        source: NsaCisaSource::Pods,
        check_pod: Some(check_missing_limits),
        is_pod_read: Some(is_resources_read),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "etcd over TLS, with client certificates",
        section: NsaCisaSection::NetworkSeparation,
        title: "etcd over TLS, with client certificates",
        description: "The TLS etcd serves, the certificates it asks of its clients and peers, and the API server's to it.",
        fix: "Give etcd and the API server the certificates the failing CIS controls name, and turn on client certificate authentication.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(ETCD_TLS_CHECKS),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Control plane traffic over TLS",
        section: NsaCisaSection::NetworkSeparation,
        title: "Control plane traffic over TLS",
        description: "The API server's TLS certificate and client CA, and its certificates to the kubelets.",
        fix: "Set the certificate flags the failing CIS controls name on the API server.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(CONTROL_PLANE_TLS_CHECKS),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Kubeconfig and credential files protected",
        section: NsaCisaSection::NetworkSeparation,
        title: "Kubeconfig and credential files protected",
        description: "The permissions and owners of the nodes' kubeconfig files and the control plane's credentials.",
        fix: "Run the chmod and chown commands the failing CIS controls name on each node.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(CREDENTIAL_FILES_CHECKS),
        ..CONTROL
    },
    // --- Authentication and authorization -------------------------------------------
    NsaCisaControl {
        requirement: "Anonymous requests refused",
        section: NsaCisaSection::Authentication,
        title: "Anonymous requests refused",
        description: "Kubelets and API servers that answer requests from anyone who has not signed in.",
        fix: "Set authentication.anonymous.enabled: false and readOnlyPort: 0 in each kubelet's configuration, and --anonymous-auth=false on the API server.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(ANONYMOUS_REQUESTS_CHECKS),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "RBAC and Node authorization",
        section: NsaCisaSection::Authentication,
        title: "RBAC and Node authorization",
        description: "API servers that do not authorize with RBAC and Node, and kubelets that allow every request.",
        fix: "Set --authorization-mode=Node,RBAC on the API server, and authorization.mode: Webhook in each kubelet's configuration.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(AUTHORIZATION_CHECKS),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No static token authentication",
        section: NsaCisaSection::Authentication,
        title: "API server: no static token file",
        description: "API servers that accept the long-lived bearer tokens of a static token file.",
        fix: "Remove --token-auth-file from the API server's manifest on each control plane node.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(STATIC_TOKEN_CHECKS),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "cluster-admin bound only where needed",
        section: NsaCisaSection::Authentication,
        title: "cluster-admin bound only where needed",
        description: "Bindings that grant cluster-admin, which can do anything in the cluster.",
        fix: "Bind a role that grants only what the subject needs, then delete the binding.",
        source: NsaCisaSource::PolicyObjects,
        evaluate: Some(evaluate_cluster_admin),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "No wildcards in roles",
        section: NsaCisaSection::Authentication,
        title: "No wildcards in roles",
        description: "Roles and ClusterRoles that use * for API groups, resources or verbs.",
        fix: "List the API groups, resources and verbs the role needs instead of *.",
        source: NsaCisaSource::PolicyObjects,
        evaluate: Some(evaluate_wildcards),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Least access to Secrets",
        section: NsaCisaSection::Authentication,
        title: "Least access to Secrets",
        description: "Bindings that let someone read every Secret of a namespace or of the cluster.",
        fix: "Name the Secrets the role needs with resourceNames, or remove get, list and watch on secrets.",
        source: NsaCisaSource::PolicyObjects,
        evaluate: Some(evaluate_secrets_access),
        ..CONTROL
    },
    NsaCisaControl {
        requirement: "Nothing granted to anonymous users",
        section: NsaCisaSection::Authentication,
        title: "Nothing granted to anonymous users",
        description: "Bindings that grant a role to system:anonymous or system:unauthenticated: to anyone who reaches the API server.",
        fix: "Remove system:anonymous and system:unauthenticated from the binding's subjects, or delete it.",
        source: NsaCisaSource::PolicyObjects,
        evaluate: Some(get_anonymous_binding_findings),
        ..CONTROL
    },
    // --- Audit logging and threat detection ------------------------------------------
    NsaCisaControl {
        requirement: "API server audit logging",
        section: NsaCisaSection::AuditLogging,
        title: "API server audit logging",
        description: "API servers that keep no audit log, or keep it too briefly to investigate an incident.",
        fix: "Set --audit-log-path, --audit-log-maxage=30, --audit-log-maxbackup=10 and --audit-log-maxsize=100 on the API server, with an audit policy.",
        source: NsaCisaSource::Nodes,
        node_checks: Some(AUDIT_LOGGING_CHECKS),
        ..CONTROL
    },
];

/// `findNsaCisaControl`: the control of a requirement.
pub fn find_nsa_cisa_control(requirement: &str) -> Option<&'static NsaCisaControl> {
    NSA_CISA_CONTROLS
        .iter()
        .find(|control| control.requirement == requirement)
}

// ---------------------------------------------------------------------------
// What the guide asks that is not scored here
// ---------------------------------------------------------------------------

/// `NsaCisaNotScoredReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NsaCisaNotScoredReason {
    /// "OutsideKubernetes": outside what the Kubernetes API and the nodes show - the
    /// network, the cloud, the registry.
    OutsideKubernetes,
    /// "ControlPlane": the control plane's own configuration, which kube-bench leaves to
    /// a person.
    ControlPlane,
    /// "NotReadYet": what the agent does not read yet.
    NotReadYet,
    /// "Manual": a judgement no API answers.
    Manual,
}

impl NsaCisaNotScoredReason {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OutsideKubernetes => "OutsideKubernetes",
            Self::ControlPlane => "ControlPlane",
            Self::NotReadYet => "NotReadYet",
            Self::Manual => "Manual",
        }
    }

    /// The reason of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::OutsideKubernetes,
            Self::ControlPlane,
            Self::NotReadYet,
            Self::Manual,
        ]
        .into_iter()
        .find(|reason| reason.as_str() == value)
    }
}

/// `NSA_CISA_NOT_SCORED_REASON_WORDS`.
pub const NSA_CISA_NOT_SCORED_REASON_WORDS: [(NsaCisaNotScoredReason, &str); 4] = [
    (
        NsaCisaNotScoredReason::OutsideKubernetes,
        "Outside what the Kubernetes API and the nodes show: the network, the cloud and the image registry.",
    ),
    (
        NsaCisaNotScoredReason::ControlPlane,
        "Needs access to the control plane: the API server's, controller manager's, scheduler's and etcd's flags.",
    ),
    (
        NsaCisaNotScoredReason::NotReadYet,
        "The Kubernetes agent does not read it yet.",
    ),
    (
        NsaCisaNotScoredReason::Manual,
        "Needs a person's review: the Kubernetes API cannot answer it.",
    ),
];

/// `NSA_CISA_NOT_SCORED_REASON_WORDS[reason]`.
pub fn nsa_cisa_not_scored_reason_words(reason: NsaCisaNotScoredReason) -> &'static str {
    NSA_CISA_NOT_SCORED_REASON_WORDS
        .iter()
        .find(|(each, _)| *each == reason)
        .map_or("", |(_, words)| *words)
}

/// `NsaCisaNotScored`: one of the guide's recommendations no source answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NsaCisaNotScored {
    /// `title`.
    pub title: &'static str,
    /// `section`.
    pub section: NsaCisaSection,
    /// `reason`.
    pub reason: NsaCisaNotScoredReason,
}

const fn not_scored(
    title: &'static str,
    section: NsaCisaSection,
    reason: NsaCisaNotScoredReason,
) -> NsaCisaNotScored {
    NsaCisaNotScored {
        title,
        section,
        reason,
    }
}

/// `NSA_CISA_NOT_SCORED`: the guide's recommendations no source answers, in its order.
pub const NSA_CISA_NOT_SCORED: [NsaCisaNotScored; 10] = [
    not_scored(
        "Container images scanned for vulnerabilities",
        NsaCisaSection::PodSecurity,
        NsaCisaNotScoredReason::OutsideKubernetes,
    ),
    not_scored(
        "Rootless container engines and sandboxed runtimes",
        NsaCisaSection::PodSecurity,
        NsaCisaNotScoredReason::Manual,
    ),
    not_scored(
        "Secrets encrypted at rest",
        NsaCisaSection::NetworkSeparation,
        NsaCisaNotScoredReason::ControlPlane,
    ),
    not_scored(
        "LimitRanges and ResourceQuotas in every namespace",
        NsaCisaSection::NetworkSeparation,
        NsaCisaNotScoredReason::NotReadYet,
    ),
    not_scored(
        "Nodes on networks of their own, behind firewalls",
        NsaCisaSection::NetworkSeparation,
        NsaCisaNotScoredReason::OutsideKubernetes,
    ),
    not_scored(
        "Cloud metadata services kept from pods",
        NsaCisaSection::NetworkSeparation,
        NsaCisaNotScoredReason::OutsideKubernetes,
    ),
    not_scored(
        "Strong authentication for people",
        NsaCisaSection::Authentication,
        NsaCisaNotScoredReason::Manual,
    ),
    not_scored(
        "Threat detection and alerting",
        NsaCisaSection::AuditLogging,
        NsaCisaNotScoredReason::Manual,
    ),
    not_scored(
        "Security patches applied promptly",
        NsaCisaSection::Upgrades,
        NsaCisaNotScoredReason::Manual,
    ),
    not_scored(
        "Periodic vulnerability scans and penetration tests",
        NsaCisaSection::Upgrades,
        NsaCisaNotScoredReason::Manual,
    ),
];

#[cfg(test)]
mod tests;
