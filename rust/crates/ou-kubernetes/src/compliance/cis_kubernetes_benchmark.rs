//! The CIS Kubernetes Benchmark's policy controls, as the API shows them (#9627, Node's
//! `CisKubernetesBenchmark`).
//!
//! Section 5 of the CIS Kubernetes Benchmark v2.0 (Kubernetes 1.34+; v1.12, for 1.32 and
//! 1.33, numbers its controls the same) is about the policies a cluster runs under, and
//! most of it can be read through the Kubernetes API from what the agent reports. Each
//! control here is checked by a rule written for it - the benchmark marks these Manual,
//! so the rule is said where the control is (the catalog), and the same rule is applied
//! to every cluster:
//!
//! - 5.1.x, RBAC: a binding that grants cluster-admin, or a right the control names, to
//!   anyone; a role that uses a wildcard; a default service account that mounts its
//!   token or is granted a role. The roles and bindings Kubernetes and the platform keep
//!   up are left out (`KubernetesRbac`).
//! - 5.2.x, Pod Security Standards: a workload that runs a pod the control names -
//!   privileged, sharing a host namespace, running as root -, by the same reading of a
//!   pod's fields as the Pod Security Standards. 5.2.1 asks for a policy mechanism: a
//!   namespace that runs pods with no Pod Security Admission level enforced, unless a
//!   policy engine runs (Kyverno, Gatekeeper, Kubewarden) or the cluster is OpenShift,
//!   whose security context constraints always do.
//! - 5.3.2: a namespace that runs pods with no NetworkPolicy.
//! - 5.4.1, 5.6.2, 5.6.4: a container reading a Secret into its environment, a container
//!   with no seccomp profile, a workload in the default namespace.
//!
//! The rest of the benchmark - its node, control plane and etcd sections, and the few
//! policy controls no API answers - is not scored here; the catalog says which and why.
//! Pure: the server scores with it.

use crate::cluster_provider::OPENSHIFT_KUBERNETES_PROVIDER;
use crate::compliance::finding::{
    KubernetesComplianceAgentObject, KubernetesComplianceDetail, KubernetesComplianceFinding,
    KubernetesComplianceObject,
};
use crate::compliance::pod_security_standards::{
    check_pod_security_control, get_seccomp_restricted_details, PodSecurityControl,
    PodSecurityLevel, PodSecurityOptions,
};
use crate::compliance::rbac::{
    binds_service_account, describe_role_ref, describe_subject, find_bound_role,
    get_granted_requests, get_nodes_proxy_reasons, get_one_uptime_agent_install,
    get_wildcard_fields, is_built_in_binding, is_built_in_role, is_one_uptime_agent_object,
    KubernetesComplianceBinding, KubernetesComplianceRole, KubernetesRbacRequest,
};
use crate::compliance::snapshot::{
    get_namespaces_with_pods, KubernetesComplianceNamespace, KubernetesComplianceServiceAccount,
    KubernetesComplianceSnapshot,
};
use crate::compliance::version::KubernetesVersion;
use crate::js_builtins::trim;
use crate::pod_security::PodSecurity;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

/// `CisEvaluation`: how each scored control reads the cluster - from its pods, its RBAC
/// and service accounts (and network policies), or its namespaces' labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CisEvaluation {
    /// "Pods".
    Pods,
    /// "PolicyObjects".
    PolicyObjects,
    /// "Namespaces".
    Namespaces,
}

impl CisEvaluation {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pods => "Pods",
            Self::PolicyObjects => "PolicyObjects",
            Self::Namespaces => "Namespaces",
        }
    }

    /// The evaluation of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [Self::Pods, Self::PolicyObjects, Self::Namespaces]
            .into_iter()
            .find(|evaluation| evaluation.as_str() == value)
    }
}

/// `CIS_SCORED_CONTROLS`: the scored controls, and how each is read, in Node's order.
pub const CIS_SCORED_CONTROLS: [(&str, CisEvaluation); 27] = [
    ("5.1.1", CisEvaluation::PolicyObjects),
    ("5.1.2", CisEvaluation::PolicyObjects),
    ("5.1.3", CisEvaluation::PolicyObjects),
    ("5.1.4", CisEvaluation::PolicyObjects),
    ("5.1.5", CisEvaluation::PolicyObjects),
    ("5.1.8", CisEvaluation::PolicyObjects),
    ("5.1.9", CisEvaluation::PolicyObjects),
    ("5.1.10", CisEvaluation::PolicyObjects),
    ("5.1.11", CisEvaluation::PolicyObjects),
    ("5.1.12", CisEvaluation::PolicyObjects),
    ("5.1.13", CisEvaluation::PolicyObjects),
    ("5.2.1", CisEvaluation::Namespaces),
    ("5.2.2", CisEvaluation::Pods),
    ("5.2.3", CisEvaluation::Pods),
    ("5.2.4", CisEvaluation::Pods),
    ("5.2.5", CisEvaluation::Pods),
    ("5.2.6", CisEvaluation::Pods),
    ("5.2.7", CisEvaluation::Pods),
    ("5.2.8", CisEvaluation::Pods),
    ("5.2.9", CisEvaluation::Pods),
    ("5.2.10", CisEvaluation::Pods),
    ("5.2.11", CisEvaluation::Pods),
    ("5.2.12", CisEvaluation::Pods),
    ("5.3.2", CisEvaluation::PolicyObjects),
    ("5.4.1", CisEvaluation::Pods),
    ("5.6.2", CisEvaluation::Pods),
    ("5.6.4", CisEvaluation::Pods),
];

/// `CIS_SCORED_CONTROLS[id]`: how a scored control is read, `None` for one not scored.
pub fn cis_scored_control(id: &str) -> Option<CisEvaluation> {
    CIS_SCORED_CONTROLS
        .iter()
        .find(|(each, _)| *each == id)
        .map(|(_, evaluation)| *evaluation)
}

// ---------------------------------------------------------------------------
// 5.2, 5.4.1, 5.6.2, 5.6.4: what a pod runs
// ---------------------------------------------------------------------------

const RESTRICTED: PodSecurityLevel = PodSecurityLevel::Restricted;

/// `checkCisPodControl`'s context: the namespace the pod runs in, and the version the
/// cluster is scored against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CisPodCheckContext<'a> {
    /// `namespace`.
    pub namespace: &'a str,
    /// `version`.
    pub version: KubernetesVersion,
}

fn host_namespace_details(field: &str, value: Option<bool>) -> Vec<KubernetesComplianceDetail> {
    if value == Some(true) {
        vec![KubernetesComplianceDetail {
            field: field.to_string(),
            value: Some("true".to_string()),
            ..KubernetesComplianceDetail::default()
        }]
    } else {
        Vec::new()
    }
}

/// Normalizes a Linux capability name as container runtimes accept it: trims whitespace,
/// uppercases, and strips an optional leading `CAP_` prefix.
fn normalize_capability(capability: &str) -> String {
    let upper = capability.trim().to_ascii_uppercase();
    upper.strip_prefix("CAP_").unwrap_or(&upper).to_string()
}

/// 5.2.8: a container that keeps NET_RAW (drops neither it nor ALL) or adds NET_RAW / ALL.
fn net_raw_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    if pod.os_name.as_deref() == Some("windows") {
        return Vec::new();
    }
    let mut details = Vec::new();
    for container in &pod.containers {
        let dropped: &[String] = container.capabilities_drop.as_deref().unwrap_or(&[]);
        let drops = |target: &str| {
            dropped
                .iter()
                .any(|each| normalize_capability(each) == target)
        };
        let added = container
            .capabilities_add
            .iter()
            .flatten()
            .find(|capability| {
                let normalized = normalize_capability(capability);
                normalized == "NET_RAW" || normalized == "ALL"
            });
        if let Some(added) = added {
            details.push(KubernetesComplianceDetail {
                container: Some(container.name.clone()),
                field: "securityContext.capabilities.add".to_string(),
                value: Some(normalize_capability(added)),
                ..KubernetesComplianceDetail::default()
            });
        } else if !drops("ALL") && !drops("NET_RAW") {
            // The container runtime grants NET_RAW unless the container drops it.
            details.push(KubernetesComplianceDetail {
                container: Some(container.name.clone()),
                field: "securityContext.capabilities.drop".to_string(),
                value: (!dropped.is_empty()).then(|| dropped.join(", ")),
                is_not_set: dropped.is_empty().then_some(true),
                ..KubernetesComplianceDetail::default()
            });
        }
    }
    details
}

/// 5.4.1: the Secrets a container reads into its environment.
fn secret_environment_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    let mut details = Vec::new();
    for container in &pod.containers {
        for variable in container.secret_env.iter().flatten() {
            details.push(KubernetesComplianceDetail {
                container: Some(container.name.clone()),
                field: format!("env[{}].valueFrom.secretKeyRef", variable.variable),
                value: Some(variable.secret.clone()),
                ..KubernetesComplianceDetail::default()
            });
        }
        for secret in container.secret_env_from.iter().flatten() {
            details.push(KubernetesComplianceDetail {
                container: Some(container.name.clone()),
                field: "envFrom[*].secretRef".to_string(),
                value: Some(secret.clone()),
                ..KubernetesComplianceDetail::default()
            });
        }
    }
    details
}

/// 5.6.2: a seccomp profile on every container, as Restricted's Seccomp reads it.
fn seccomp_details(pod: &PodSecurity) -> Vec<KubernetesComplianceDetail> {
    // Seccomp is a Linux kernel feature: a Windows pod has none to set.
    if pod.os_name.as_deref() == Some("windows") {
        Vec::new()
    } else {
        get_seccomp_restricted_details(pod)
    }
}

/// `checkCisPodControl`: what a pod of this namespace fails a pod control by; nothing
/// when it meets it. The pod's own fields, read as the Pod Security Standards read them,
/// at the version the cluster is scored against.
pub fn check_cis_pod_control(
    id: &str,
    pod: &PodSecurity,
    context: &CisPodCheckContext<'_>,
) -> Vec<KubernetesComplianceDetail> {
    let pss = |control: PodSecurityControl| {
        check_pod_security_control(
            control,
            pod,
            &PodSecurityOptions {
                level: RESTRICTED,
                version: context.version,
            },
        )
    };
    match id {
        "5.2.2" => pss(PodSecurityControl::PrivilegedContainers),
        "5.2.3" => host_namespace_details("hostPID", pod.host_pid),
        "5.2.4" => host_namespace_details("hostIPC", pod.host_ipc),
        "5.2.5" => host_namespace_details("hostNetwork", pod.host_network),
        "5.2.6" => pss(PodSecurityControl::PrivilegeEscalation),
        "5.2.7" => {
            let mut details = pss(PodSecurityControl::RunningAsNonRoot);
            details.extend(pss(PodSecurityControl::RunningAsNonRootUser));
            details
        }
        "5.2.8" => net_raw_details(pod),
        "5.2.9" => pss(PodSecurityControl::CapabilitiesRestricted),
        "5.2.10" => pss(PodSecurityControl::HostProcess),
        "5.2.11" => pss(PodSecurityControl::HostPathVolumes),
        "5.2.12" => pss(PodSecurityControl::HostPorts),
        "5.4.1" => secret_environment_details(pod),
        "5.6.2" => seccomp_details(pod),
        "5.6.4" if context.namespace == "default" => vec![KubernetesComplianceDetail {
            field: "metadata.namespace".to_string(),
            value: Some("default".to_string()),
            ..KubernetesComplianceDetail::default()
        }],
        _ => Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// 5.1: RBAC and service accounts
// ---------------------------------------------------------------------------

const CORE: &str = "";
const RBAC_GROUP: &str = "rbac.authorization.k8s.io";

/// `requests`: each verb of each resource, in that order.
fn requests(
    group: &str,
    resources: &[&str],
    verbs: &[&str],
    subresource: Option<&str>,
) -> Vec<KubernetesRbacRequest> {
    resources
        .iter()
        .flat_map(|resource| {
            verbs
                .iter()
                .map(move |verb| KubernetesRbacRequest::new(group, resource, subresource, verb))
        })
        .collect()
}

/// `CIS_ACCESS_REQUESTS`: the rights each "minimize access" control looks for, in Node's
/// order.
pub static CIS_ACCESS_REQUESTS: LazyLock<Vec<(&'static str, Vec<KubernetesRbacRequest>)>> =
    LazyLock::new(|| {
        vec![
            // Reading Secrets.
            (
                "5.1.2",
                requests(CORE, &["secrets"], &["get", "list", "watch"], None),
            ),
            // Creating pods.
            ("5.1.4", requests(CORE, &["pods"], &["create"], None)),
            // Binding or escalating roles, and impersonating users, groups or service
            // accounts.
            ("5.1.8", {
                let mut rights = requests(
                    RBAC_GROUP,
                    &["roles", "clusterroles"],
                    &["bind", "escalate"],
                    None,
                );
                rights.extend(requests(
                    CORE,
                    &["users", "groups", "serviceaccounts"],
                    &["impersonate"],
                    None,
                ));
                rights
            }),
            // Creating persistent volumes.
            (
                "5.1.9",
                requests(CORE, &["persistentvolumes"], &["create"], None),
            ),
            // The proxy subresource of nodes, which reaches each kubelet's API.
            (
                "5.1.10",
                requests(
                    CORE,
                    &["nodes"],
                    &["get", "create", "update", "patch", "delete"],
                    Some("proxy"),
                ),
            ),
            // Approving certificate signing requests.
            (
                "5.1.11",
                requests(
                    "certificates.k8s.io",
                    &["certificatesigningrequests"],
                    &["update", "patch"],
                    Some("approval"),
                ),
            ),
            // Changing admission webhook configurations.
            (
                "5.1.12",
                requests(
                    "admissionregistration.k8s.io",
                    &[
                        "validatingwebhookconfigurations",
                        "mutatingwebhookconfigurations",
                    ],
                    &["create", "update", "patch", "delete"],
                    None,
                ),
            ),
            // Creating service account tokens.
            (
                "5.1.13",
                requests(CORE, &["serviceaccounts"], &["create"], Some("token")),
            ),
        ]
    });

/// `CIS_ACCESS_REQUESTS[id]`: the rights a "minimize access" control looks for, `None`
/// for another control.
pub fn cis_access_requests(id: &str) -> Option<&'static [KubernetesRbacRequest]> {
    CIS_ACCESS_REQUESTS
        .iter()
        .find(|(each, _)| *each == id)
        .map(|(_, wanted)| wanted.as_slice())
}

fn binding_object(binding: &KubernetesComplianceBinding) -> KubernetesComplianceObject {
    KubernetesComplianceObject {
        kind: binding.kind.clone(),
        namespace: binding.namespace.clone(),
        name: binding.name.clone(),
    }
}

/// `bindingFinding`: a binding a control fails on - the role it grants, and to whom -
/// with the details given after.
pub fn binding_finding(
    binding: &KubernetesComplianceBinding,
    extra: Vec<KubernetesComplianceDetail>,
) -> KubernetesComplianceFinding {
    let subjects: Vec<String> = binding.spec.subjects.iter().map(describe_subject).collect();
    let mut details = vec![
        KubernetesComplianceDetail {
            field: "roleRef".to_string(),
            value: Some(describe_role_ref(binding)),
            ..KubernetesComplianceDetail::default()
        },
        KubernetesComplianceDetail {
            field: "subjects".to_string(),
            value: Some(subjects.join(", ")),
            ..KubernetesComplianceDetail::default()
        },
    ];
    details.extend(extra);
    KubernetesComplianceFinding {
        object: binding_object(binding),
        details,
        ..KubernetesComplianceFinding::default()
    }
}

/// `ownBindings`: the bindings the cluster's owner made, that grant something to
/// someone.
pub fn own_bindings(snapshot: &KubernetesComplianceSnapshot) -> Vec<&KubernetesComplianceBinding> {
    snapshot
        .bindings
        .iter()
        .filter(|binding| !is_built_in_binding(binding) && !binding.spec.subjects.is_empty())
        .collect()
}

/// Whether `role` is a custom ClusterRole granting full `*/*/*` cluster-admin-equivalent access.
fn is_full_wildcard_cluster_role(role: &KubernetesComplianceRole) -> bool {
    role.kind == "ClusterRole"
        && role.spec.rules.iter().any(|rule| {
            rule.resource_names.as_ref().is_none_or(Vec::is_empty)
                && rule.api_groups.iter().any(|group| group == "*")
                && rule.resources.iter().any(|resource| resource == "*")
                && rule.verbs.iter().any(|verb| verb == "*")
        })
}

/// 5.1.1: a binding of cluster-admin (or a full-wildcard ClusterRole) the cluster's owner made.
fn cluster_admin_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    own_bindings(snapshot)
        .into_iter()
        .filter(|binding| {
            binding.spec.role_ref.kind == "ClusterRole"
                && (binding.spec.role_ref.name == "cluster-admin"
                    || find_bound_role(binding, &snapshot.roles)
                        .is_some_and(is_full_wildcard_cluster_role))
        })
        .map(|binding| {
            let mut extra = Vec::new();
            if binding.spec.truncated == Some(true) {
                extra.push(KubernetesComplianceDetail {
                    field: "subjects.truncated".to_string(),
                    value: Some("true".to_string()),
                    ..KubernetesComplianceDetail::default()
                });
            }
            binding_finding(binding, extra)
        })
        .collect()
}

/// "verb resource", or "verb resource/subresource".
fn describe_request(request: &KubernetesRbacRequest) -> String {
    match request
        .subresource
        .as_deref()
        .filter(|subresource| !subresource.is_empty())
    {
        Some(subresource) => format!("{} {}/{subresource}", request.verb, request.resource),
        None => format!("{} {}", request.verb, request.resource),
    }
}

/// 5.1.2, 5.1.4, 5.1.8-5.1.13: a binding whose role grants the control's rights (or whose
/// stored rules/subjects were truncated past the parser cap, failing closed).
fn access_findings(
    snapshot: &KubernetesComplianceSnapshot,
    wanted: &[KubernetesRbacRequest],
) -> Vec<KubernetesComplianceFinding> {
    let mut findings = Vec::new();
    for binding in own_bindings(snapshot) {
        // A binding to a role that does not exist grants nothing.
        let Some(role) = find_bound_role(binding, &snapshot.roles) else {
            continue;
        };
        let granted = get_granted_requests(&role.spec, wanted);
        let role_truncated = role.spec.truncated == Some(true);
        let binding_truncated = binding.spec.truncated == Some(true);
        if granted.is_empty() && !role_truncated && !binding_truncated {
            continue;
        }
        // `Array.from(new Set(...))`: each once, in the order first granted.
        let mut seen = BTreeSet::new();
        let verbs: Vec<String> = granted
            .iter()
            .map(describe_request)
            .filter(|verb| seen.insert(verb.clone()))
            .collect();
        let mut extra = Vec::new();
        if !verbs.is_empty() {
            extra.push(KubernetesComplianceDetail {
                field: "verbs".to_string(),
                value: Some(verbs.join(", ")),
                ..KubernetesComplianceDetail::default()
            });
        }
        if role_truncated {
            extra.push(KubernetesComplianceDetail {
                field: "rules.truncated".to_string(),
                value: Some("true".to_string()),
                ..KubernetesComplianceDetail::default()
            });
        }
        if binding_truncated {
            extra.push(KubernetesComplianceDetail {
                field: "subjects.truncated".to_string(),
                value: Some("true".to_string()),
                ..KubernetesComplianceDetail::default()
            });
        }
        let mut finding = binding_finding(binding, extra);

        // The OneUptime agent's own binding: the page says so, and why its role grants
        // nodes/proxy, as the role's label says (#9878), with the value that drops it as
        // the agent was installed (#9928).
        if is_one_uptime_agent_object(binding.meta()) {
            finding.one_uptime_agent = Some(agent_binding(role));
        }
        findings.push(finding);
    }
    findings
}

fn agent_binding(role: &KubernetesComplianceRole) -> KubernetesComplianceAgentObject {
    KubernetesComplianceAgentObject {
        nodes_proxy_reasons: get_nodes_proxy_reasons(Some(role.meta())),
        installed_as: Some(get_one_uptime_agent_install(Some(role.meta()))),
        ..KubernetesComplianceAgentObject::default()
    }
}

/// 5.1.3: a Role or ClusterRole the cluster's owner made that uses a wildcard (or whose
/// rules were truncated past the parser cap, failing closed).
fn wildcard_findings(snapshot: &KubernetesComplianceSnapshot) -> Vec<KubernetesComplianceFinding> {
    snapshot
        .roles
        .iter()
        .filter(|role| !is_built_in_role(role))
        .filter_map(|role| {
            let fields = get_wildcard_fields(&role.spec);
            let is_truncated = role.spec.truncated == Some(true);
            if fields.is_empty() && !is_truncated {
                return None;
            }
            let mut details: Vec<KubernetesComplianceDetail> = fields
                .into_iter()
                .map(|field| KubernetesComplianceDetail {
                    field,
                    value: Some("*".to_string()),
                    ..KubernetesComplianceDetail::default()
                })
                .collect();
            if is_truncated {
                details.push(KubernetesComplianceDetail {
                    field: "rules.truncated".to_string(),
                    value: Some("true".to_string()),
                    ..KubernetesComplianceDetail::default()
                });
            }
            Some(KubernetesComplianceFinding {
                object: KubernetesComplianceObject {
                    kind: role.kind.clone(),
                    namespace: role.namespace.clone(),
                    name: role.name.clone(),
                },
                details,
                ..KubernetesComplianceFinding::default()
            })
        })
        .collect()
}

/// 5.1.5: each namespace's default service account must not mount its token into pods
/// by default, nor be granted a role beyond the defaults.
fn default_service_account_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    let mut findings = Vec::new();
    for account in &snapshot.service_accounts {
        if account.name != "default" {
            continue;
        }
        let mut details = Vec::new();
        match account.spec.automount_service_account_token {
            Some(false) => {}
            Some(true) => details.push(KubernetesComplianceDetail {
                field: "automountServiceAccountToken".to_string(),
                value: Some("true".to_string()),
                ..KubernetesComplianceDetail::default()
            }),
            None => details.push(KubernetesComplianceDetail {
                field: "automountServiceAccountToken".to_string(),
                is_not_set: Some(true),
                ..KubernetesComplianceDetail::default()
            }),
        }
        for binding in own_bindings(snapshot) {
            if binds_service_account(binding, &account.namespace, &account.name) {
                details.push(KubernetesComplianceDetail {
                    field: if binding.namespace.is_empty() {
                        format!("{} {}", binding.kind, binding.name)
                    } else {
                        format!("{} {}/{}", binding.kind, binding.namespace, binding.name)
                    },
                    value: Some(describe_role_ref(binding)),
                    ..KubernetesComplianceDetail::default()
                });
            }
        }
        if !details.is_empty() {
            findings.push(KubernetesComplianceFinding {
                object: service_account_object(account),
                details,
                ..KubernetesComplianceFinding::default()
            });
        }
    }
    findings
}

fn service_account_object(
    account: &KubernetesComplianceServiceAccount,
) -> KubernetesComplianceObject {
    KubernetesComplianceObject {
        kind: "ServiceAccount".to_string(),
        namespace: account.namespace.clone(),
        name: account.name.clone(),
    }
}

// ---------------------------------------------------------------------------
// 5.2.1 and 5.3.2: what each namespace that runs pods has
// ---------------------------------------------------------------------------

/// `POD_SECURITY_ENFORCE_LABEL`.
pub const POD_SECURITY_ENFORCE_LABEL: &str = "pod-security.kubernetes.io/enforce";

/// The levels that restrict what a namespace admits.
const ENFORCING_LEVELS: [&str; 2] = ["baseline", "restricted"];

/// An entry of `POLICY_ENGINES`: a policy engine, and the names of the images its
/// admission controller runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyEngine {
    /// `name`.
    pub name: &'static str,
    /// `imageNames`.
    pub image_names: &'static [&'static str],
}

/// `POLICY_ENGINES`: the policy engines whose admission controllers say a cluster
/// enforces its own policies, by the name of the image each runs - wherever it is
/// mirrored from: ghcr.io/kyverno/kyverno, openpolicyagent/gatekeeper.
pub const POLICY_ENGINES: [PolicyEngine; 3] = [
    PolicyEngine {
        name: "Kyverno",
        image_names: &["kyverno"],
    },
    PolicyEngine {
        name: "Gatekeeper",
        image_names: &["gatekeeper"],
    },
    PolicyEngine {
        name: "Kubewarden",
        image_names: &["kubewarden-controller"],
    },
];

/// `getImageName`: an image's name - its repository's last part, with no registry, tag
/// or digest, lowercased.
pub fn get_image_name(image: &str) -> String {
    let repository = trim(image.split('@').next().unwrap_or(""));
    let name = repository.rsplit('/').next().unwrap_or("");
    name.split(':').next().unwrap_or("").to_lowercase()
}

/// Well-known administrative namespaces where cluster-wide admission policy engines run.
/// Pods with matching image names in arbitrary tenant namespaces are never trusted.
pub const TRUSTED_POLICY_ENGINE_NAMESPACES: [&str; 8] = [
    "kyverno",
    "gatekeeper-system",
    "kubewarden",
    "kube-system",
    "opa",
    "opa-system",
    "policy",
    "policy-system",
];

/// `findPolicyEngine`: the policy engine a cluster runs, by its pods' images in a trusted
/// policy-engine namespace (never an arbitrary tenant namespace or `default` ServiceAccount,
/// and backed by a cluster-scoped ClusterRoleBinding when cluster RBAC is present).
pub fn find_policy_engine(snapshot: &KubernetesComplianceSnapshot) -> Option<&'static str> {
    snapshot.pods.iter().find_map(|pod| {
        if !TRUSTED_POLICY_ENGINE_NAMESPACES.contains(&pod.namespace.as_str()) {
            return None;
        }
        if pod.service_account_name == "default" {
            return None;
        }
        if snapshot.has_policy_objects
            && !snapshot.bindings.is_empty()
            && !pod.service_account_name.is_empty()
        {
            let has_cluster_binding = snapshot.bindings.iter().any(|binding| {
                binding.kind == "ClusterRoleBinding"
                    && binds_service_account(binding, &pod.namespace, &pod.service_account_name)
            });
            if !has_cluster_binding {
                return None;
            }
        }
        pod.images.iter().find_map(|image| {
            let name = get_image_name(image);
            POLICY_ENGINES
                .iter()
                .find(|engine| engine.image_names.contains(&name.as_str()))
                .map(|engine| engine.name)
        })
    })
}

fn namespace_finding(
    name: &str,
    details: Vec<KubernetesComplianceDetail>,
) -> KubernetesComplianceFinding {
    KubernetesComplianceFinding {
        object: KubernetesComplianceObject {
            kind: "Namespace".to_string(),
            namespace: name.to_string(),
            name: name.to_string(),
        },
        details,
        ..KubernetesComplianceFinding::default()
    }
}

fn policy_mechanism_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    if snapshot.provider.as_deref() == Some(OPENSHIFT_KUBERNETES_PROVIDER)
        || find_policy_engine(snapshot).is_some()
    {
        return Vec::new();
    }
    // `new Map()` of the namespaces by name: the last of a name wins.
    let namespaces: BTreeMap<&str, &KubernetesComplianceNamespace> = snapshot
        .namespaces
        .iter()
        .map(|namespace| (namespace.name.as_str(), namespace))
        .collect();
    let field = format!("metadata.labels[\"{POD_SECURITY_ENFORCE_LABEL}\"]");
    let mut findings = Vec::new();
    for name in get_namespaces_with_pods(snapshot) {
        let level = namespaces
            .get(name.as_str())
            .and_then(|namespace| namespace.labels.get(POD_SECURITY_ENFORCE_LABEL))
            .filter(|level| !level.is_empty());
        if level.is_some_and(|level| ENFORCING_LEVELS.contains(&level.as_str())) {
            continue;
        }
        findings.push(namespace_finding(
            &name,
            vec![KubernetesComplianceDetail {
                field: field.clone(),
                value: level.cloned(),
                is_not_set: level.is_none().then_some(true),
                ..KubernetesComplianceDetail::default()
            }],
        ));
    }
    findings
}

fn network_policy_findings(
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    let covered: BTreeSet<&str> = snapshot
        .network_policies
        .iter()
        .map(|policy| policy.namespace.as_str())
        .collect();
    get_namespaces_with_pods(snapshot)
        .into_iter()
        .filter(|name| !covered.contains(name.as_str()))
        .map(|name| namespace_finding(&name, Vec::new()))
        .collect()
}

/// `evaluateCisClusterControl`: what a control that reads the cluster rather than its
/// pods finds; empty when it passes. A pod control finds nothing here: its pods are read
/// one by one ([`check_cis_pod_control`]).
pub fn evaluate_cis_cluster_control(
    id: &str,
    snapshot: &KubernetesComplianceSnapshot,
) -> Vec<KubernetesComplianceFinding> {
    match id {
        "5.1.1" => cluster_admin_findings(snapshot),
        "5.1.3" => wildcard_findings(snapshot),
        "5.1.5" => default_service_account_findings(snapshot),
        "5.2.1" => policy_mechanism_findings(snapshot),
        "5.3.2" => network_policy_findings(snapshot),
        _ => cis_access_requests(id)
            .map(|wanted| access_findings(snapshot, wanted))
            .unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests;
