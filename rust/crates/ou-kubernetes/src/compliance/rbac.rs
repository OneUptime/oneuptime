//! What a cluster's RBAC grants, as the CIS Kubernetes Benchmark asks (#9627, Node's
//! `KubernetesRbac`).
//!
//! A rule grants a request the way the API server's authorizer decides it: a `*`
//! matches every group, resource or verb; a subresource is matched by
//! `resource/subresource` or `*/subresource`, never by `resource/*`. A rule limited to
//! some `resourceNames` grants access to those objects only, which the "minimize
//! access" controls do not count against a cluster. The roles and bindings Kubernetes,
//! its bootstrapper and the managed platforms keep up themselves are not the cluster
//! owner's to change, so the controls read the others. The OneUptime agent's own roles
//! and bindings are the owner's, but the page says which they are, and why (#9878).

use crate::policy_objects::{
    KubernetesPolicyRule, KubernetesRoleBindingSpec, KubernetesRoleSpec, KubernetesSubject,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// An object's labels, as its metadata holds them.
pub type KubernetesLabels = BTreeMap<String, String>;

/// `KubernetesRbacRequest`: a request the API server authorizes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesRbacRequest {
    /// `group`: the API group, "" for the core group.
    pub group: String,
    /// `resource`.
    pub resource: String,
    /// `subresource`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subresource: Option<String>,
    /// `verb`.
    pub verb: String,
}

impl KubernetesRbacRequest {
    /// A request of a group, a resource (and a subresource) and a verb.
    pub fn new(group: &str, resource: &str, subresource: Option<&str>, verb: &str) -> Self {
        Self {
            group: group.to_string(),
            resource: resource.to_string(),
            subresource: subresource.map(str::to_string),
            verb: verb.to_string(),
        }
    }
}

/// `KubernetesRbacObjectMeta`: what the rules read of a role's or a binding's metadata.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KubernetesRbacObjectMeta<'a> {
    /// `name`.
    pub name: &'a str,
    /// `labels`.
    pub labels: Option<&'a KubernetesLabels>,
}

/// `KubernetesComplianceRole`: a Role or a ClusterRole.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesComplianceRole {
    /// `name`.
    pub name: String,
    /// `labels`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<KubernetesLabels>,
    /// `kind`: "Role" or "ClusterRole".
    pub kind: String,
    /// `namespace`: "" for a ClusterRole.
    pub namespace: String,
    /// `spec`.
    pub spec: KubernetesRoleSpec,
}

impl KubernetesComplianceRole {
    /// Its name and labels.
    pub fn meta(&self) -> KubernetesRbacObjectMeta<'_> {
        KubernetesRbacObjectMeta {
            name: &self.name,
            labels: self.labels.as_ref(),
        }
    }
}

/// `KubernetesComplianceBinding`: a RoleBinding or a ClusterRoleBinding.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesComplianceBinding {
    /// `name`.
    pub name: String,
    /// `labels`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<KubernetesLabels>,
    /// `kind`: "RoleBinding" or "ClusterRoleBinding".
    pub kind: String,
    /// `namespace`: "" for a ClusterRoleBinding.
    pub namespace: String,
    /// `spec`.
    pub spec: KubernetesRoleBindingSpec,
}

impl KubernetesComplianceBinding {
    /// Its name and labels.
    pub fn meta(&self) -> KubernetesRbacObjectMeta<'_> {
        KubernetesRbacObjectMeta {
            name: &self.name,
            labels: self.labels.as_ref(),
        }
    }
}

const WILDCARD: &str = "*";

/// `BOOTSTRAPPING_LABEL`.
pub const BOOTSTRAPPING_LABEL: &str = "kubernetes.io/bootstrapping";
/// `BOOTSTRAPPING_VALUE`.
pub const BOOTSTRAPPING_VALUE: &str = "rbac-defaults";

/// `BUILT_IN_RBAC_NAME_PREFIXES`: names Kubernetes, kubeadm and the managed platforms
/// give the RBAC objects they keep up.
pub const BUILT_IN_RBAC_NAME_PREFIXES: [&str; 4] = ["system:", "kubeadm:", "eks:", "gce:"];

/// Known Kubernetes bootstrapped default ClusterRole names created with
/// `kubernetes.io/bootstrapping: rbac-defaults`.
const BUILT_IN_BOOTSTRAPPED_CLUSTER_ROLES: [&str; 4] = ["cluster-admin", "admin", "edit", "view"];

/// System namespaces whose ServiceAccounts may be bound by a built-in ClusterRoleBinding.
const BUILT_IN_SYSTEM_NAMESPACES: [&str; 3] = ["kube-system", "kube-public", "kube-node-lease"];

/// A label's value, as `(labels || {})[name]` reads it.
fn label<'a>(labels: Option<&'a KubernetesLabels>, name: &str) -> Option<&'a str> {
    labels
        .and_then(|labels| labels.get(name))
        .map(String::as_str)
}

/// `isBuiltInRbacObject`: one Kubernetes, its bootstrapper or a managed platform keeps
/// up - the bootstrapping label, or a built-in name prefix.
#[cfg(test)]
pub(crate) fn is_built_in_rbac_object(object: KubernetesRbacObjectMeta<'_>) -> bool {
    label(object.labels, BOOTSTRAPPING_LABEL) == Some(BOOTSTRAPPING_VALUE)
        || BUILT_IN_RBAC_NAME_PREFIXES
            .iter()
            .any(|prefix| object.name.starts_with(prefix))
}

fn has_built_in_prefix(name: &str) -> bool {
    BUILT_IN_RBAC_NAME_PREFIXES
        .iter()
        .any(|prefix| name.starts_with(prefix))
}

/// Known Kubernetes bootstrapped discovery ClusterRoleBindings that legitimately bind
/// `system:authenticated` / `system:unauthenticated` to their own read-only discovery ClusterRole.
const BUILT_IN_DISCOVERY_BINDINGS: [&str; 3] = [
    "system:public-info-viewer",
    "system:discovery",
    "system:basic-user",
];

/// Whether `subject` is a Kubernetes control-plane/system identity (never a user,
/// custom group, tenant ServiceAccount, or global `system:authenticated`/`system:unauthenticated`).
fn is_built_in_system_subject(subject: &KubernetesSubject) -> bool {
    match subject.kind.as_str() {
        "ServiceAccount" => subject
            .namespace
            .as_deref()
            .is_some_and(|ns| BUILT_IN_SYSTEM_NAMESPACES.contains(&ns)),
        "User" => {
            has_built_in_prefix(&subject.name)
                || subject.name.starts_with("kube-apiserver-")
                || subject.name.starts_with("gke:")
        }
        "Group" => {
            !matches!(
                subject.name.as_str(),
                "system:authenticated" | "system:unauthenticated"
            ) && (has_built_in_prefix(&subject.name) || subject.name.starts_with("gke:"))
        }
        _ => false,
    }
}

/// Whether `subject` is allowed in one of Kubernetes's exact bootstrapped discovery bindings.
fn is_built_in_discovery_subject(subject: &KubernetesSubject) -> bool {
    is_built_in_system_subject(subject)
        || (subject.kind == "Group"
            && matches!(
                subject.name.as_str(),
                "system:authenticated" | "system:unauthenticated"
            ))
}

/// Whether `role` is a built-in cluster-scoped ClusterRole managed by Kubernetes or a
/// managed platform. Namespaced `Role` objects and arbitrary user-labeled ClusterRoles
/// are never exempted.
pub fn is_built_in_role(role: &KubernetesComplianceRole) -> bool {
    if role.kind != "ClusterRole" || !role.namespace.is_empty() {
        return false;
    }
    if has_built_in_prefix(&role.name) {
        return true;
    }
    label(role.labels.as_ref(), BOOTSTRAPPING_LABEL) == Some(BOOTSTRAPPING_VALUE)
        && BUILT_IN_BOOTSTRAPPED_CLUSTER_ROLES.contains(&role.name.as_str())
}

/// Whether `binding` is a built-in cluster-scoped ClusterRoleBinding granting only to
/// Kubernetes system subjects (or one of Kubernetes's exact bootstrapped read-only
/// discovery bindings). Namespaced `RoleBinding` objects and any binding granting
/// to non-system subjects are never exempted.
pub fn is_built_in_binding(binding: &KubernetesComplianceBinding) -> bool {
    if binding.kind != "ClusterRoleBinding"
        || !binding.namespace.is_empty()
        || binding.spec.subjects.is_empty()
    {
        return false;
    }
    let has_bootstrapping_label =
        label(binding.labels.as_ref(), BOOTSTRAPPING_LABEL) == Some(BOOTSTRAPPING_VALUE);
    if has_bootstrapping_label
        && BUILT_IN_DISCOVERY_BINDINGS.contains(&binding.name.as_str())
        && binding.spec.role_ref.kind == "ClusterRole"
        && binding.spec.role_ref.name == binding.name
        && binding
            .spec
            .subjects
            .iter()
            .all(is_built_in_discovery_subject)
    {
        return true;
    }
    if !binding.spec.subjects.iter().all(is_built_in_system_subject) {
        return false;
    }
    if has_built_in_prefix(&binding.name) {
        return true;
    }
    has_bootstrapping_label && binding.name == "cluster-admin"
}

/// `HELM_CHART_LABEL`.
pub const HELM_CHART_LABEL: &str = "helm.sh/chart";
/// `ONEUPTIME_AGENT_CHART_PREFIX`.
pub const ONEUPTIME_AGENT_CHART_PREFIX: &str = "kubernetes-agent-";
/// `PART_OF_LABEL`.
pub const PART_OF_LABEL: &str = "app.kubernetes.io/part-of";
/// `ONEUPTIME_PART_OF`.
pub const ONEUPTIME_PART_OF: &str = "oneuptime";
/// `NODES_PROXY_REASON_LABEL`.
pub const NODES_PROXY_REASON_LABEL: &str = "oneuptime.com/nodes-proxy";
/// `INSTALLED_AS_LABEL`.
pub const INSTALLED_AS_LABEL: &str = "oneuptime.com/installed-as";

/// `OneUptimeAgentInstall`: how the agent was installed, as its chart's installedAs
/// value says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneUptimeAgentInstall {
    /// "helm": with Helm, the label not there, as on a chart from before it.
    #[serde(rename = "helm")]
    Helm,
    /// "aws-eks-addon": as the Amazon EKS add-on.
    #[serde(rename = "aws-eks-addon")]
    AwsEksAddon,
}

impl OneUptimeAgentInstall {
    /// As the chart's value says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Helm => "helm",
            Self::AwsEksAddon => "aws-eks-addon",
        }
    }
}

/// `OneUptimeAgentNodesProxyReason`: why the agent's ClusterRole grants nodes/proxy, as
/// its chart names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneUptimeAgentNodesProxyReason {
    /// "kubelet-pods": the node collector reads each node's pod list from its kubelet,
    /// which a kubelet older than Kubernetes 1.33 allows only with nodes/proxy.
    #[serde(rename = "kubelet-pods")]
    KubeletPods,
    /// "cost-prometheus": the bundled cost Prometheus reads cAdvisor through the API
    /// server's node proxy, as EKS Fargate needs.
    #[serde(rename = "cost-prometheus")]
    CostPrometheus,
}

impl OneUptimeAgentNodesProxyReason {
    /// Every reason, in Node's order.
    pub const ALL: [Self; 2] = [Self::KubeletPods, Self::CostPrometheus];

    /// As the chart's label says it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KubeletPods => "kubelet-pods",
            Self::CostPrometheus => "cost-prometheus",
        }
    }
}

/// `isOneUptimeAgentObject`: whether the OneUptime agent's chart made this role or
/// binding (part of oneuptime, of a kubernetes-agent chart).
pub fn is_one_uptime_agent_object(object: KubernetesRbacObjectMeta<'_>) -> bool {
    label(object.labels, PART_OF_LABEL) == Some(ONEUPTIME_PART_OF)
        && label(object.labels, HELM_CHART_LABEL)
            .unwrap_or("")
            .starts_with(ONEUPTIME_AGENT_CHART_PREFIX)
}

/// `getNodesProxyReasons`: why the agent's role grants nodes/proxy, as its label says
/// (words joined by a dot), in one order; a word the page does not know left out.
pub fn get_nodes_proxy_reasons(
    role: Option<KubernetesRbacObjectMeta<'_>>,
) -> Vec<OneUptimeAgentNodesProxyReason> {
    let named: BTreeSet<&str> = label(role.and_then(|role| role.labels), NODES_PROXY_REASON_LABEL)
        .unwrap_or("")
        .split('.')
        .map(crate::js_builtins::trim)
        .collect();
    OneUptimeAgentNodesProxyReason::ALL
        .into_iter()
        .filter(|reason| named.contains(reason.as_str()))
        .collect()
}

/// `getOneUptimeAgentInstall`: the Amazon EKS add-on when its role's label says so,
/// Helm for anything else.
pub fn get_one_uptime_agent_install(
    role: Option<KubernetesRbacObjectMeta<'_>>,
) -> OneUptimeAgentInstall {
    if label(role.and_then(|role| role.labels), INSTALLED_AS_LABEL)
        == Some(OneUptimeAgentInstall::AwsEksAddon.as_str())
    {
        OneUptimeAgentInstall::AwsEksAddon
    } else {
        OneUptimeAgentInstall::Helm
    }
}

fn matches_group(rule: &KubernetesPolicyRule, group: &str) -> bool {
    rule.api_groups
        .iter()
        .any(|rule_group| rule_group == WILDCARD || rule_group == group)
}

fn matches_resource(
    rule: &KubernetesPolicyRule,
    resource: &str,
    subresource: Option<&str>,
) -> bool {
    // `subresource ? ... : resource`: an empty subresource is none.
    let subresource = subresource.filter(|subresource| !subresource.is_empty());
    let combined = match subresource {
        Some(subresource) => format!("{resource}/{subresource}"),
        None => resource.to_string(),
    };
    rule.resources.iter().any(|rule_resource| {
        rule_resource == WILDCARD
            || *rule_resource == combined
            || subresource.is_some_and(|subresource| *rule_resource == format!("*/{subresource}"))
    })
}

fn matches_verb(rule: &KubernetesPolicyRule, verb: &str) -> bool {
    rule.verbs
        .iter()
        .any(|rule_verb| rule_verb == WILDCARD || rule_verb == verb)
}

/// Whether a request represents a high-risk privilege escalation primitive that remains
/// critical even when scoped to specific `resourceNames`.
fn is_high_risk_escalation_request(request: &KubernetesRbacRequest) -> bool {
    matches!(request.verb.as_str(), "impersonate" | "bind" | "escalate")
        || (request.resource == "nodes" && request.subresource.as_deref() == Some("proxy"))
        || (request.resource == "serviceaccounts"
            && request.subresource.as_deref() == Some("token"))
}

/// `ruleGrants`: whether a rule grants the request to every object of its kind; a rule
/// limited to named objects does not, except for high-risk privilege-escalation requests
/// (`impersonate`, `bind`, `escalate`, `nodes/proxy`, `serviceaccounts/token`).
pub fn rule_grants(rule: &KubernetesPolicyRule, request: &KubernetesRbacRequest) -> bool {
    let scope_allowed = rule.resource_names.as_ref().is_none_or(Vec::is_empty)
        || is_high_risk_escalation_request(request);
    scope_allowed
        && matches_group(rule, &request.group)
        && matches_resource(rule, &request.resource, request.subresource.as_deref())
        && matches_verb(rule, &request.verb)
}

/// `getGrantedRequests`: the requests of the list the role grants, in the list's order.
pub fn get_granted_requests(
    role: &KubernetesRoleSpec,
    requests: &[KubernetesRbacRequest],
) -> Vec<KubernetesRbacRequest> {
    requests
        .iter()
        .filter(|request| role.rules.iter().any(|rule| rule_grants(rule, request)))
        .cloned()
        .collect()
}

/// `findBoundRole`: the role a binding grants - a ClusterRole, or a Role of the
/// binding's namespace.
pub fn find_bound_role<'a>(
    binding: &KubernetesComplianceBinding,
    roles: &'a [KubernetesComplianceRole],
) -> Option<&'a KubernetesComplianceRole> {
    let reference = &binding.spec.role_ref;
    roles.iter().find(|role| {
        role.name == reference.name
            && role.kind == reference.kind
            && (role.kind == "ClusterRole" || role.namespace == binding.namespace)
    })
}

/// `describeSubject`: "ServiceAccount ci/deployer", "User jane@example.com", "Group devs".
pub fn describe_subject(subject: &KubernetesSubject) -> String {
    let name = match subject.namespace.as_deref() {
        Some(namespace) if subject.kind == "ServiceAccount" && !namespace.is_empty() => {
            format!("{namespace}/{}", subject.name)
        }
        _ => subject.name.clone(),
    };
    format!("{} {name}", subject.kind)
}

/// `describeRoleRef`: "ClusterRole cluster-admin".
pub fn describe_role_ref(binding: &KubernetesComplianceBinding) -> String {
    format!(
        "{} {}",
        binding.spec.role_ref.kind, binding.spec.role_ref.name
    )
}

/// `getWildcardFields`: where a rule uses a wildcard (including subresource wildcards
/// like `*/proxy`, `*/exec`, `*/token`, `nodes/*` and `nonResourceURLs` wildcards), as
/// `"rules[<n>].<field>"`.
pub fn get_wildcard_fields(role: &KubernetesRoleSpec) -> Vec<String> {
    let mut fields = Vec::new();
    for (index, rule) in role.rules.iter().enumerate() {
        if rule.api_groups.iter().any(|value| value == WILDCARD) {
            fields.push(format!("rules[{index}].apiGroups"));
        }
        if rule
            .resources
            .iter()
            .any(|value| value == WILDCARD || value.starts_with("*/") || value.ends_with("/*"))
        {
            fields.push(format!("rules[{index}].resources"));
        }
        if rule.verbs.iter().any(|value| value == WILDCARD) {
            fields.push(format!("rules[{index}].verbs"));
        }
        if rule
            .non_resource_urls
            .iter()
            .flatten()
            .any(|value| value.contains(WILDCARD))
        {
            fields.push(format!("rules[{index}].nonResourceURLs"));
        }
    }
    fields
}

/// `bindsServiceAccount`: whether a binding names a service account of this namespace
/// and name. A RoleBinding's subject with no namespace is of the binding's own.
pub fn binds_service_account(
    binding: &KubernetesComplianceBinding,
    namespace: &str,
    name: &str,
) -> bool {
    binding.spec.subjects.iter().any(|subject| {
        subject.kind == "ServiceAccount"
            && subject.name == name
            && subject
                .namespace
                .as_deref()
                .filter(|namespace| !namespace.is_empty())
                .unwrap_or(&binding.namespace)
                == namespace
    })
}
