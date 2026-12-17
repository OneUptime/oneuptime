//! The frameworks a Kubernetes cluster is scored against, and their controls (#9627,
//! Node's `KubernetesComplianceCatalog`): each control's short title, what it finds
//! wrong, and how to fix that, in a sentence each. The Pod Security Standards are
//! Kubernetes' own (CC BY 4.0) and keep the standard's names; the CIS Kubernetes
//! Benchmark's controls are named by their number and a title of OneUptime's own. A
//! framework's value is the name its tile prints and the key a setting stores; a
//! control's is the requirement a setting stores. The words are the Dashboard's
//! translation keys, verbatim (generated from Node's own values).

use crate::compliance::cis_kubernetes_benchmark::CIS_SCORED_CONTROLS;
pub use crate::compliance::framework::{
    is_kubernetes_compliance_framework, KubernetesComplianceFramework,
    ALL_KUBERNETES_COMPLIANCE_FRAMEWORKS,
};
use crate::compliance::node_benchmark_catalog::{
    find_node_benchmark_control_info, NodeBenchmarkControlInfo,
};
use crate::compliance::nsa_cisa_hardening::{
    nsa_cisa_section_words, NsaCisaControl, NSA_CISA_CONTROLS,
};
use crate::compliance::pod_security_standards::{
    PodSecurityControl, BASELINE_CONTROLS, RESTRICTED_ONLY_CONTROLS,
};
use std::collections::BTreeMap;
use std::sync::LazyLock;

/// `KubernetesComplianceFrameworkInfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KubernetesComplianceFrameworkInfo {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `fullName`.
    pub full_name: &'static str,
    /// `scope`: what it is scored over, in a sentence.
    pub scope: &'static str,
}

/// `KUBERNETES_COMPLIANCE_FRAMEWORK_INFO`.
pub fn kubernetes_compliance_framework_info(
    framework: KubernetesComplianceFramework,
) -> KubernetesComplianceFrameworkInfo {
    let (full_name, scope) = match framework {
        KubernetesComplianceFramework::PssBaseline => (
            "Pod Security Standards: Baseline",
            "Every workload running on the cluster, against the Baseline policy of its Kubernetes version.",
        ),
        KubernetesComplianceFramework::PssRestricted => (
            "Pod Security Standards: Restricted",
            "Every workload running on the cluster, against the Restricted policy of its Kubernetes version.",
        ),
        KubernetesComplianceFramework::CisKubernetes => (
            "CIS Kubernetes Benchmark v2.0",
            "The policy controls the Kubernetes API shows. Node and control plane controls are listed, not scored.",
        ),
        KubernetesComplianceFramework::NsaCisaHardening => (
            "NSA/CISA Kubernetes Hardening Guide v1.2",
            "The guide's recommendations the pods, RBAC and NetworkPolicies answer, and the nodes' once kube-bench reads them. The rest is listed, not scored.",
        ),
    };
    KubernetesComplianceFrameworkInfo {
        framework,
        full_name,
        scope,
    }
}

/// `CIS_SCOPE_WITH_NODE_BENCHMARK`: the CIS benchmark's scope once kube-bench reads the
/// nodes (#9873).
pub const CIS_SCOPE_WITH_NODE_BENCHMARK: &str =
    "The policy controls the Kubernetes API shows, and the node and control plane controls kube-bench reads on the nodes.";

/// `KubernetesComplianceControlInfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KubernetesComplianceControlInfo {
    /// `framework`.
    pub framework: KubernetesComplianceFramework,
    /// `requirement`: its name in the standard, or its number in the benchmark.
    pub requirement: String,
    /// `isNumbered`: the requirement is a number to draw as code (the benchmark's).
    pub is_numbered: bool,
    /// `title`.
    pub title: String,
    /// `description`: what it finds wrong, in a sentence.
    pub description: String,
    /// `fix`: how to fix it, in a sentence.
    pub fix: String,
    /// `fixSlots`: what the fix's sentence says to set or run, drawn as code (#9873).
    pub fix_slots: Option<BTreeMap<String, String>>,
    /// `section`: the section of its document it is from (the NSA/CISA guide's).
    pub section: Option<String>,
    /// `isNodeControl`: a CIS node or control plane control, read by kube-bench (#9873).
    pub is_node_control: Option<bool>,
}

/// `ControlWords`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ControlWords {
    title: &'static str,
    description: &'static str,
    fix: &'static str,
}

/// `POD_SECURITY_WORDS`: each Pod Security Standards control's words; its name is its title.
fn pod_security_words(control: PodSecurityControl) -> ControlWords {
    match control {
        PodSecurityControl::HostProcess => ControlWords {
            title: "HostProcess",
            description: "Windows pods must not run HostProcess containers, which have privileged access to the Windows host.",
            fix: "Remove windowsOptions.hostProcess from the pod and its containers, or set it to false.",
        },
        PodSecurityControl::HostNamespaces => ControlWords {
            title: "Host Namespaces",
            description: "Pods must not share the node's network, process or IPC namespace.",
            fix: "Remove hostNetwork, hostPID and hostIPC from the pod, or set them to false.",
        },
        PodSecurityControl::PrivilegedContainers => ControlWords {
            title: "Privileged Containers",
            description: "Containers must not run privileged: a privileged container turns off most of its isolation from the node.",
            fix: "Remove securityContext.privileged, or set it to false, and add only the capabilities the container needs.",
        },
        PodSecurityControl::Capabilities => ControlWords {
            title: "Capabilities (Linux capabilities)",
            description: "Containers may add only the capabilities the Baseline policy lists, such as NET_BIND_SERVICE or CHOWN.",
            fix: "Remove the other capabilities from securityContext.capabilities.add.",
        },
        PodSecurityControl::HostPathVolumes => ControlWords {
            title: "HostPath Volumes",
            description: "Pods must not mount directories of the node with hostPath volumes.",
            fix: "Use a PersistentVolumeClaim, an emptyDir, a ConfigMap or a CSI volume instead.",
        },
        PodSecurityControl::HostPorts => ControlWords {
            title: "Host Ports",
            description: "Containers must not bind ports on the node.",
            fix: "Remove hostPort, and reach the pod through a Service.",
        },
        PodSecurityControl::HostProbes => ControlWords {
            title: "Host Probes / Lifecycle Hooks",
            description: "Probes and lifecycle hooks must not name a host, which could reach other machines from the node.",
            fix: "Remove host from the httpGet and tcpSocket probes and hooks, so they reach the pod itself.",
        },
        PodSecurityControl::AppArmor => ControlWords {
            title: "AppArmor",
            description: "Pods must not turn off the default AppArmor profile, or override it with an unconfined one.",
            fix: "Set appArmorProfile.type to RuntimeDefault or Localhost, or remove it.",
        },
        PodSecurityControl::SELinux => ControlWords {
            title: "SELinux",
            description: "Pods must not set an SELinux user or role, or a type other than container_t, container_init_t, container_kvm_t or container_engine_t.",
            fix: "Remove seLinuxOptions.user and seLinuxOptions.role, and use one of the allowed types or none.",
        },
        PodSecurityControl::ProcMount => ControlWords {
            title: "/proc Mount Type",
            description: "Containers must keep the default masks on /proc.",
            fix: "Remove securityContext.procMount, or set it to Default.",
        },
        PodSecurityControl::Seccomp => ControlWords {
            title: "Seccomp",
            description: "Pods must not set the seccomp profile to Unconfined.",
            fix: "Set seccompProfile.type to RuntimeDefault or Localhost, or remove it.",
        },
        PodSecurityControl::Sysctls => ControlWords {
            title: "Sysctls",
            description: "Pods may set only the safe sysctls, which are isolated from the other pods on the node.",
            fix: "Remove the other sysctls from securityContext.sysctls.",
        },
        PodSecurityControl::VolumeTypes => ControlWords {
            title: "Volume Types",
            description: "Pods may use only configMap, csi, downwardAPI, emptyDir, ephemeral, persistentVolumeClaim, projected and secret volumes.",
            fix: "Replace each other volume with a PersistentVolumeClaim or a CSI volume.",
        },
        PodSecurityControl::PrivilegeEscalation => ControlWords {
            title: "Privilege Escalation",
            description: "Containers must set allowPrivilegeEscalation to false, so no process gains more privileges than its parent.",
            fix: "Set securityContext.allowPrivilegeEscalation: false on every container.",
        },
        PodSecurityControl::RunningAsNonRoot => ControlWords {
            title: "Running as Non-root",
            description: "Containers must be required to run as a user other than root.",
            fix: "Set securityContext.runAsNonRoot: true on the pod, or on every container.",
        },
        PodSecurityControl::RunningAsNonRootUser => ControlWords {
            title: "Running as Non-root user",
            description: "Containers must not run as user 0.",
            fix: "Set securityContext.runAsUser to a user other than 0, or remove it.",
        },
        PodSecurityControl::SeccompRestricted => ControlWords {
            title: "Seccomp (Restricted)",
            description: "Every container must run with the RuntimeDefault or a Localhost seccomp profile.",
            fix: "Set securityContext.seccompProfile.type: RuntimeDefault on the pod.",
        },
        PodSecurityControl::CapabilitiesRestricted => ControlWords {
            title: "Capabilities (Restricted)",
            description: "Containers must drop ALL capabilities, and may add back only NET_BIND_SERVICE.",
            fix: "Set securityContext.capabilities.drop: [ALL] on every container, and add NET_BIND_SERVICE only to bind a port under 1024.",
        },
    }
}

/// `CIS_WORDS`: each scored CIS control's words, by its number.
fn cis_words(id: &str) -> Option<ControlWords> {
    Some(match id {
        "5.1.1" => ControlWords {
            title: "cluster-admin bound only where needed",
            description: "Bindings that grant cluster-admin, which can do anything in the cluster.",
            fix: "Bind a role that grants only what the subject needs, then delete the binding.",
        },
        "5.1.2" => ControlWords {
            title: "Least access to Secrets",
            description: "Bindings that let someone read every Secret of a namespace or of the cluster.",
            fix: "Name the Secrets the role needs with resourceNames, or remove get, list and watch on secrets.",
        },
        "5.1.3" => ControlWords {
            title: "No wildcards in roles",
            description: "Roles and ClusterRoles that use * for API groups, resources or verbs.",
            fix: "List the API groups, resources and verbs the role needs instead of *.",
        },
        "5.1.4" => ControlWords {
            title: "Least access to create pods",
            description: "Bindings that let someone create pods, and with them run anything the namespace admits.",
            fix: "Remove create on pods from the roles of those who do not start pods themselves.",
        },
        "5.1.5" => ControlWords {
            title: "Default service accounts not used",
            description: "Default service accounts that mount their token into pods, or that are granted a role.",
            fix: "Set automountServiceAccountToken: false on each default service account, and give workloads that call the API a service account of their own.",
        },
        "5.1.8" => ControlWords {
            title: "Least use of bind, impersonate and escalate",
            description: "Bindings that let someone bind or escalate roles, or impersonate users, groups or service accounts.",
            fix: "Remove the bind, escalate and impersonate verbs from the roles of those who do not manage RBAC.",
        },
        "5.1.9" => ControlWords {
            title: "Least access to create persistent volumes",
            description: "Bindings that let someone create persistent volumes, which can mount any path of a node.",
            fix: "Let workloads use PersistentVolumeClaims, and leave creating PersistentVolumes to administrators.",
        },
        "5.1.10" => ControlWords {
            title: "Least access to the nodes/proxy subresource",
            description: "Bindings that grant the nodes/proxy subresource, which reaches each node's kubelet API.",
            fix: "Remove nodes/proxy from the role, and read node metrics from the metrics endpoints instead.",
        },
        "5.1.11" => ControlWords {
            title: "Least access to approve certificate requests",
            description: "Bindings that let someone approve certificate signing requests, and so issue client certificates.",
            fix: "Leave approving certificate signing requests to the controller manager and administrators.",
        },
        "5.1.12" => ControlWords {
            title: "Least access to webhook configurations",
            description: "Bindings that let someone create, change or delete admission webhook configurations.",
            fix: "Let only the operator that owns each webhook change its configuration.",
        },
        "5.1.13" => ControlWords {
            title: "Least access to create service account tokens",
            description: "Bindings that let someone create tokens for service accounts.",
            fix: "Remove create on serviceaccounts/token from the roles of those who do not issue tokens.",
        },
        "5.2.1" => ControlWords {
            title: "A policy control mechanism in place",
            description: "Namespaces that run pods with no Pod Security Admission level enforced, when no policy engine runs.",
            fix: "Label each namespace with pod-security.kubernetes.io/enforce: baseline or restricted, or run a policy engine such as Kyverno or Gatekeeper.",
        },
        "5.2.2" => ControlWords {
            title: "No privileged containers",
            description: "Workloads that run privileged containers.",
            fix: "Remove securityContext.privileged, or set it to false.",
        },
        "5.2.3" => ControlWords {
            title: "No sharing of the host's process namespace",
            description: "Workloads that share the node's process namespace.",
            fix: "Remove hostPID, or set it to false.",
        },
        "5.2.4" => ControlWords {
            title: "No sharing of the host's IPC namespace",
            description: "Workloads that share the node's IPC namespace.",
            fix: "Remove hostIPC, or set it to false.",
        },
        "5.2.5" => ControlWords {
            title: "No sharing of the host's network namespace",
            description: "Workloads that share the node's network namespace.",
            fix: "Remove hostNetwork, or set it to false, and reach the pod through a Service.",
        },
        "5.2.6" => ControlWords {
            title: "No privilege escalation",
            description: "Containers that may gain more privileges than their parent process.",
            fix: "Set securityContext.allowPrivilegeEscalation: false on every container.",
        },
        "5.2.7" => ControlWords {
            title: "No root containers",
            description: "Containers that may run as root.",
            fix: "Set securityContext.runAsNonRoot: true, and a user other than 0.",
        },
        "5.2.8" => ControlWords {
            title: "No NET_RAW capability",
            description: "Containers that keep NET_RAW, which lets them craft packets on the node's network.",
            fix: "Add NET_RAW, or ALL, to securityContext.capabilities.drop.",
        },
        "5.2.9" => ControlWords {
            title: "No added capabilities",
            description: "Containers that do not drop ALL capabilities, or that add some beyond NET_BIND_SERVICE.",
            fix: "Set securityContext.capabilities.drop: [ALL], and add back only what the container needs.",
        },
        "5.2.10" => ControlWords {
            title: "No Windows HostProcess containers",
            description: "Windows pods that run HostProcess containers.",
            fix: "Remove windowsOptions.hostProcess, or set it to false.",
        },
        "5.2.11" => ControlWords {
            title: "No HostPath volumes",
            description: "Workloads that mount directories of the node with hostPath volumes.",
            fix: "Use a PersistentVolumeClaim, an emptyDir or a CSI volume instead.",
        },
        "5.2.12" => ControlWords {
            title: "No host ports",
            description: "Containers that bind ports on the node.",
            fix: "Remove hostPort, and reach the pod through a Service.",
        },
        "5.3.2" => ControlWords {
            title: "NetworkPolicies in every namespace",
            description: "Namespaces that run pods with no NetworkPolicy, so anything in the cluster can reach their pods.",
            fix: "Add a NetworkPolicy to each namespace, starting with one that denies what is not allowed.",
        },
        "5.4.1" => ControlWords {
            title: "Secrets as files, not environment variables",
            description: "Containers that read Secrets into environment variables, which logs and crash reports can expose.",
            fix: "Mount the Secret as a volume, and read it from the file.",
        },
        "5.6.2" => ControlWords {
            title: "A seccomp profile on every pod",
            description: "Containers that run with no seccomp profile.",
            fix: "Set securityContext.seccompProfile.type: RuntimeDefault on the pod.",
        },
        "5.6.4" => ControlWords {
            title: "Nothing in the default namespace",
            description: "Workloads that run in the default namespace.",
            fix: "Move each workload to a namespace of its own.",
        },
        _ => return None,
    })
}

/// `controlInfo`.
fn control_info(
    framework: KubernetesComplianceFramework,
    requirement: &str,
    title: &str,
    description: &str,
    fix: &str,
    is_numbered: bool,
) -> KubernetesComplianceControlInfo {
    KubernetesComplianceControlInfo {
        framework,
        requirement: requirement.to_string(),
        is_numbered,
        title: title.to_string(),
        description: description.to_string(),
        fix: fix.to_string(),
        fix_slots: None,
        section: None,
        is_node_control: None,
    }
}

/// `KUBERNETES_COMPLIANCE_CONTROLS`: every control a framework is scored on, in the
/// standard's, the benchmark's or the guide's order - Baseline's, Restricted's (Baseline's
/// and its own), the CIS benchmark's API controls by their number, and the guide's with
/// their section. A Pod Security Standards control a cluster's version does not have yet
/// is left out of that cluster's score (`get_pod_security_controls`), not of the catalog.
pub static KUBERNETES_COMPLIANCE_CONTROLS: LazyLock<Vec<KubernetesComplianceControlInfo>> =
    LazyLock::new(|| {
        let pod_security = |framework: KubernetesComplianceFramework,
                            control: &PodSecurityControl| {
            let words = pod_security_words(*control);
            control_info(
                framework,
                control.as_str(),
                words.title,
                words.description,
                words.fix,
                false,
            )
        };
        let baseline = BASELINE_CONTROLS
            .iter()
            .map(|control| pod_security(KubernetesComplianceFramework::PssBaseline, control));
        let restricted = BASELINE_CONTROLS
            .iter()
            .chain(RESTRICTED_ONLY_CONTROLS.iter())
            .map(|control| pod_security(KubernetesComplianceFramework::PssRestricted, control));
        // `CIS_WORDS[id]!`: every scored control has its words (the catalog's tests pin it).
        let cis = CIS_SCORED_CONTROLS.iter().map(|(id, _)| {
            let words = cis_words(id).unwrap_or(ControlWords {
                title: "",
                description: "",
                fix: "",
            });
            control_info(
                KubernetesComplianceFramework::CisKubernetes,
                id,
                words.title,
                words.description,
                words.fix,
                true,
            )
        });
        let nsa = NSA_CISA_CONTROLS.iter().map(|control: &NsaCisaControl| {
            KubernetesComplianceControlInfo {
                section: Some(nsa_cisa_section_words(control.section).to_string()),
                ..control_info(
                    KubernetesComplianceFramework::NsaCisaHardening,
                    control.requirement,
                    control.title,
                    control.description,
                    control.fix,
                    false,
                )
            }
        });
        baseline.chain(restricted).chain(cis).chain(nsa).collect()
    });

/// `getKubernetesComplianceControls`: the controls a framework is always scored on, in
/// the catalog's order. The CIS benchmark's node and control plane controls are not among
/// them: which are scored is the benchmark kube-bench ran on the cluster's.
pub fn get_kubernetes_compliance_controls(
    framework: KubernetesComplianceFramework,
) -> Vec<KubernetesComplianceControlInfo> {
    KUBERNETES_COMPLIANCE_CONTROLS
        .iter()
        .filter(|control| control.framework == framework)
        .cloned()
        .collect()
}

/// `toNodeControlInfo`: a CIS node or control plane control as every other control reads
/// (#9873).
pub fn to_node_control_info(info: &NodeBenchmarkControlInfo) -> KubernetesComplianceControlInfo {
    KubernetesComplianceControlInfo {
        framework: KubernetesComplianceFramework::CisKubernetes,
        requirement: info.requirement.clone(),
        is_numbered: true,
        title: info.title.clone(),
        description: info.description.clone(),
        fix: info.fix.template.clone(),
        fix_slots: Some(info.fix.slots.clone()),
        section: None,
        is_node_control: Some(true),
    }
}

/// `findKubernetesComplianceControl`: a control's words - the catalog's, or for a CIS
/// requirement a benchmark kube-bench runs numbers ("4.2.1", "EKS 3.2.1"), the node
/// control's.
pub fn find_kubernetes_compliance_control(
    framework: KubernetesComplianceFramework,
    requirement: &str,
) -> Option<KubernetesComplianceControlInfo> {
    let control = KUBERNETES_COMPLIANCE_CONTROLS
        .iter()
        .find(|each| each.framework == framework && each.requirement == requirement);
    if control.is_some() || framework != KubernetesComplianceFramework::CisKubernetes {
        return control.cloned();
    }
    find_node_benchmark_control_info(requirement).map(|node| to_node_control_info(&node))
}

/// `isKubernetesComplianceRequirement`: whether a requirement is a control the framework
/// is scored on - what a setting may name. A CIS node control may be named whether or not
/// kube-bench has scored it yet, so it can be turned off before it runs.
pub fn is_kubernetes_compliance_requirement(
    framework: KubernetesComplianceFramework,
    requirement: &str,
) -> bool {
    find_kubernetes_compliance_control(framework, requirement).is_some()
}

/// `CisNotScoredReason`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CisNotScoredReason {
    /// Files and the kubelet's configuration on each node.
    NodeAccess,
    /// The API server's, controller manager's, scheduler's and etcd's flags.
    ControlPlaneAccess,
    /// A judgement no API answers.
    Manual,
}

impl CisNotScoredReason {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NodeAccess => "NodeAccess",
            Self::ControlPlaneAccess => "ControlPlaneAccess",
            Self::Manual => "Manual",
        }
    }

    /// `CIS_NOT_SCORED_REASON_WORDS`.
    pub fn words(self) -> &'static str {
        match self {
            Self::NodeAccess => "Needs access to the nodes: file permissions and the kubelet's configuration.",
            Self::ControlPlaneAccess => "Needs access to the control plane: the API server's, controller manager's, scheduler's and etcd's flags.",
            Self::Manual => "Needs a person's review: the Kubernetes API cannot answer it.",
        }
    }
}

/// `CisNotScoredGroup`: a section of the benchmark, or one control, not scored here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CisNotScoredGroup {
    /// `id`: "1.2", "5.5.1".
    pub id: &'static str,
    /// `title`.
    pub title: &'static str,
    /// `controlCount`: how many of the benchmark's controls it holds.
    pub control_count: u64,
    /// `reason`.
    pub reason: CisNotScoredReason,
    /// `why`: for a single control.
    pub why: Option<&'static str>,
}

/// `CIS_NOT_SCORED`: the benchmark's sections and controls no API answers, in its order.
pub const CIS_NOT_SCORED: [CisNotScoredGroup; 17] = [
    CisNotScoredGroup {
        id: "1.1",
        title: "Control plane node configuration files",
        control_count: 21,
        reason: CisNotScoredReason::NodeAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "1.2",
        title: "API server",
        control_count: 30,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "1.3",
        title: "Controller manager",
        control_count: 7,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "1.4",
        title: "Scheduler",
        control_count: 2,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "2",
        title: "etcd",
        control_count: 7,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "3.1",
        title: "Authentication and authorization",
        control_count: 3,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "3.2",
        title: "Logging",
        control_count: 2,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "4.1",
        title: "Worker node configuration files",
        control_count: 10,
        reason: CisNotScoredReason::NodeAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "4.2",
        title: "Kubelet",
        control_count: 14,
        reason: CisNotScoredReason::NodeAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "4.3",
        title: "kube-proxy",
        control_count: 1,
        reason: CisNotScoredReason::NodeAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "5.1.6",
        title: "Service account tokens mounted only where needed",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Which pods need to call the Kubernetes API is yours to decide: 5.1.5 checks the default service accounts."),
    },
    CisNotScoredGroup {
        id: "5.1.7",
        title: "No use of the system:masters group",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Membership of system:masters comes from client certificates, which the API does not list."),
    },
    CisNotScoredGroup {
        id: "5.3.1",
        title: "A CNI that enforces NetworkPolicies",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Whether the network plugin enforces NetworkPolicies cannot be read from the API."),
    },
    CisNotScoredGroup {
        id: "5.4.2",
        title: "External secret storage",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Where secrets are kept outside the cluster is a choice the API cannot see."),
    },
    CisNotScoredGroup {
        id: "5.5.1",
        title: "Image provenance through ImagePolicyWebhook",
        control_count: 1,
        reason: CisNotScoredReason::ControlPlaneAccess,
        why: None,
    },
    CisNotScoredGroup {
        id: "5.6.1",
        title: "Namespaces as administrative boundaries",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Which namespaces mark an administrative boundary needs a person's review."),
    },
    CisNotScoredGroup {
        id: "5.6.3",
        title: "Security contexts on pods and containers",
        control_count: 1,
        reason: CisNotScoredReason::Manual,
        why: Some("Which security context fits a workload needs a person's review: Pod Security Standards: Restricted checks the settings that matter most."),
    },
];

/// `getCisNotScoredControlCount`: how many of the benchmark's controls are not scored here.
pub fn get_cis_not_scored_control_count() -> u64 {
    CIS_NOT_SCORED.iter().map(|group| group.control_count).sum()
}

#[cfg(test)]
mod tests;
