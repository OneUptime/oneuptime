//! RBAC, ServiceAccounts and NetworkPolicies (Node's `KubernetesPolicyObjects`): what
//! the CIS Kubernetes Benchmark's policy checks read, kept as each object's stored spec.

use crate::object_parser::{parse_metadata, ParsedObject};
use crate::otlp_kv::kv_node;
use crate::plain::{kv_list_to_plain, Plain};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// The most entries of one list a policy spec keeps.
const MAX_LIST_LENGTH: usize = 200;

/// `POLICY_KIND_BY_RESOURCE_TYPE`: the k8sobjects resource type → kind.
pub const POLICY_KIND_BY_RESOURCE_TYPE: [(&str, &str); 6] = [
    ("roles", "Role"),
    ("clusterroles", "ClusterRole"),
    ("rolebindings", "RoleBinding"),
    ("clusterrolebindings", "ClusterRoleBinding"),
    ("serviceaccounts", "ServiceAccount"),
    ("networkpolicies", "NetworkPolicy"),
];

fn as_object(value: &Plain) -> &Plain {
    static EMPTY: Plain = Plain::Map(Vec::new());
    if value.is_map() {
        value
    } else {
        &EMPTY
    }
}

fn read_texts_tracked(value: &Plain) -> (Vec<Value>, bool) {
    let mut out = Vec::new();
    let mut truncated = false;
    for item in value.items() {
        if let Some(text) = item.as_text() {
            if out.len() < MAX_LIST_LENGTH {
                out.push(Value::String(text.to_string()));
            } else {
                truncated = true;
            }
        }
    }
    (out, truncated)
}

fn read_texts(value: &Plain) -> Vec<Value> {
    read_texts_tracked(value).0
}

fn read_text(value: &Plain) -> String {
    value.as_text().unwrap_or_default().to_string()
}

fn read_boolean(value: &Plain) -> Option<bool> {
    match value {
        Plain::Bool(flag) => Some(*flag),
        Plain::Text(text) if text == "true" => Some(true),
        Plain::Text(text) if text == "false" => Some(false),
        _ => None,
    }
}

/// `readPolicyRule`.
#[cfg(test)]
fn read_policy_rule(value: &Plain) -> Value {
    read_policy_rule_tracked(value).0
}

fn read_policy_rule_tracked(value: &Plain) -> (Value, bool) {
    let rule = as_object(value);
    let mut result = Map::new();
    let (api_groups, t1) = read_texts_tracked(rule.get("apiGroups"));
    let (resources, t2) = read_texts_tracked(rule.get("resources"));
    let (verbs, t3) = read_texts_tracked(rule.get("verbs"));
    let (resource_names, t4) = read_texts_tracked(rule.get("resourceNames"));
    let (non_resource_urls, t5) = read_texts_tracked(rule.get("nonResourceURLs"));
    result.insert("apiGroups".into(), Value::Array(api_groups));
    result.insert("resources".into(), Value::Array(resources));
    result.insert("verbs".into(), Value::Array(verbs));
    if !resource_names.is_empty() {
        result.insert("resourceNames".into(), Value::Array(resource_names));
    }
    if !non_resource_urls.is_empty() {
        result.insert("nonResourceURLs".into(), Value::Array(non_resource_urls));
    }
    (Value::Object(result), t1 || t2 || t3 || t4 || t5)
}

/// `readRoleSpec`: a Role's or ClusterRole's rules, and whether it is aggregated.
pub fn read_role_spec(value: &Plain) -> Value {
    let role = as_object(value);
    let raw_rules = role.get("rules").items();
    let mut is_truncated =
        raw_rules.len() > MAX_LIST_LENGTH || role.get("truncated") == &Plain::Bool(true);
    let mut rules = Vec::with_capacity(raw_rules.len().min(MAX_LIST_LENGTH));
    for item in raw_rules.iter().take(MAX_LIST_LENGTH) {
        let (parsed, rule_truncated) = read_policy_rule_tracked(item);
        is_truncated |= rule_truncated;
        rules.push(parsed);
    }
    let mut spec = Map::new();
    spec.insert("rules".into(), Value::Array(rules));
    if role.get("aggregationRule").is_truthy() || role.get("isAggregated") == &Plain::Bool(true) {
        spec.insert("isAggregated".into(), Value::Bool(true));
    }
    if is_truncated {
        spec.insert("truncated".into(), Value::Bool(true));
    }
    Value::Object(spec)
}

fn read_subject(value: &Plain) -> Option<Value> {
    let subject = as_object(value);
    let kind = read_text(subject.get("kind"));
    let name = read_text(subject.get("name"));
    if kind.is_empty() || name.is_empty() {
        return None;
    }
    let namespace = read_text(subject.get("namespace"));
    Some(if namespace.is_empty() {
        json!({"kind": kind, "name": name})
    } else {
        json!({"kind": kind, "name": name, "namespace": namespace})
    })
}

/// `readRoleBindingSpec`.
pub fn read_role_binding_spec(value: &Plain) -> Value {
    let binding = as_object(value);
    let role_ref = as_object(binding.get("roleRef"));
    let raw_subjects = binding.get("subjects").items();
    let mut subjects = Vec::new();
    let mut is_truncated = binding.get("truncated") == &Plain::Bool(true);
    for item in raw_subjects {
        if let Some(subject) = read_subject(item) {
            if subjects.len() < MAX_LIST_LENGTH {
                subjects.push(subject);
            } else {
                is_truncated = true;
            }
        }
    }
    let mut spec = Map::new();
    spec.insert(
        "roleRef".into(),
        json!({"kind": read_text(role_ref.get("kind")), "name": read_text(role_ref.get("name"))}),
    );
    spec.insert("subjects".into(), Value::Array(subjects));
    if is_truncated {
        spec.insert("truncated".into(), Value::Bool(true));
    }
    Value::Object(spec)
}

/// `readServiceAccountSpec`.
pub fn read_service_account_spec(value: &Plain) -> Value {
    match read_boolean(as_object(value).get("automountServiceAccountToken")) {
        Some(automount) => json!({"automountServiceAccountToken": automount}),
        None => json!({}),
    }
}

/// `readNetworkPolicySpec`.
pub fn read_network_policy_spec(value: &Plain) -> Value {
    let spec = as_object(value);
    let selector = as_object(spec.get("podSelector"));
    json!({
        "selectsAllPods": as_object(selector.get("matchLabels")).entries().is_empty()
            && selector.get("matchExpressions").items().is_empty(),
        "policyTypes": read_texts(spec.get("policyTypes")),
        "ingressRuleCount": spec.get("ingress").items().len(),
        "egressRuleCount": spec.get("egress").items().len(),
    })
}

fn parse_policy_object(object: &Value, read_spec: fn(&Plain) -> Value) -> Option<ParsedObject> {
    let metadata = parse_metadata(kv_node(Some(object), "metadata")?);
    let plain = kv_list_to_plain(Some(object));
    Some(ParsedObject {
        metadata,
        spec: Some(read_spec(&plain)),
        status: None,
    })
}

/// `parsePolicyObjectByResourceType`.
pub fn parse_policy_object_by_resource_type(
    resource_type: &str,
    object: &Value,
) -> Option<ParsedObject> {
    match resource_type.to_lowercase().as_str() {
        "roles" | "clusterroles" => parse_policy_object(object, read_role_spec),
        "rolebindings" | "clusterrolebindings" => {
            parse_policy_object(object, read_role_binding_spec)
        }
        "serviceaccounts" => parse_policy_object(object, read_service_account_spec),
        "networkpolicies" => {
            parse_policy_object(object, |plain| read_network_policy_spec(plain.get("spec")))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// The specs as the compliance scoring reads them, from an object or a stored spec
// ---------------------------------------------------------------------------

/// `KubernetesPolicyRule`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesPolicyRule {
    /// `apiGroups`.
    #[serde(default)]
    pub api_groups: Vec<String>,
    /// `resources`.
    #[serde(default)]
    pub resources: Vec<String>,
    /// `verbs`.
    #[serde(default)]
    pub verbs: Vec<String>,
    /// `resourceNames`: set only when the rule names some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_names: Option<Vec<String>>,
    /// `nonResourceURLs`: set only when the rule names some.
    #[serde(
        default,
        rename = "nonResourceURLs",
        skip_serializing_if = "Option::is_none"
    )]
    pub non_resource_urls: Option<Vec<String>>,
}

/// `KubernetesRoleSpec`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesRoleSpec {
    /// `rules`.
    #[serde(default)]
    pub rules: Vec<KubernetesPolicyRule>,
    /// `isAggregated`: a ClusterRole whose rules the controller fills from the roles it
    /// selects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_aggregated: Option<bool>,
    /// `truncated`: whether the role's rules or rule arrays exceeded the parser cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

impl KubernetesRoleSpec {
    /// `readRoleSpec`, typed: a Role's or a ClusterRole's rules, from the object or a
    /// stored spec.
    pub fn read(value: &Value) -> Self {
        serde_json::from_value(read_role_spec(&Plain::from_json(value))).unwrap_or_default()
    }
}

/// `KubernetesRoleRef`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesRoleRef {
    /// `kind`: "Role" or "ClusterRole".
    pub kind: String,
    /// `name`.
    pub name: String,
}

/// `KubernetesSubject`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KubernetesSubject {
    /// `kind`: "User", "Group" or "ServiceAccount".
    pub kind: String,
    /// `name`.
    pub name: String,
    /// `namespace`: a ServiceAccount's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

/// `KubernetesRoleBindingSpec`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesRoleBindingSpec {
    /// `roleRef`.
    pub role_ref: KubernetesRoleRef,
    /// `subjects`.
    #[serde(default)]
    pub subjects: Vec<KubernetesSubject>,
    /// `truncated`: whether the binding's subject list exceeded the parser cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
}

impl KubernetesRoleBindingSpec {
    /// `readRoleBindingSpec`, typed: a binding's role and subjects, from the object or a
    /// stored spec.
    pub fn read(value: &Value) -> Self {
        serde_json::from_value(read_role_binding_spec(&Plain::from_json(value))).unwrap_or_default()
    }
}

/// `KubernetesServiceAccountSpec`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesServiceAccountSpec {
    /// `automountServiceAccountToken`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automount_service_account_token: Option<bool>,
}

impl KubernetesServiceAccountSpec {
    /// `readServiceAccountSpec`, typed: a ServiceAccount's token automounting, from the
    /// object or a stored spec.
    pub fn read(value: &Value) -> Self {
        serde_json::from_value(read_service_account_spec(&Plain::from_json(value)))
            .unwrap_or_default()
    }
}

/// `KubernetesNetworkPolicySpec`: the few fields of a NetworkPolicy's spec kept.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KubernetesNetworkPolicySpec {
    /// `selectsAllPods`: its podSelector is empty, so it selects every pod of its
    /// namespace.
    pub selects_all_pods: bool,
    /// `policyTypes`.
    #[serde(default)]
    pub policy_types: Vec<String>,
    /// `ingressRuleCount`.
    #[serde(serialize_with = "crate::js_builtins::serialize_number")]
    pub ingress_rule_count: f64,
    /// `egressRuleCount`.
    #[serde(serialize_with = "crate::js_builtins::serialize_number")]
    pub egress_rule_count: f64,
}

/// `toNetworkPolicySpec`: a stored NetworkPolicy spec read back; `None` when it is not
/// one (no boolean `selectsAllPods`).
pub fn to_network_policy_spec(value: &Value) -> Option<KubernetesNetworkPolicySpec> {
    let stored = value.as_object()?;
    let selects_all_pods = stored.get("selectsAllPods").and_then(Value::as_bool)?;
    let count = |key: &str| stored.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    Some(KubernetesNetworkPolicySpec {
        selects_all_pods,
        policy_types: stored
            .get("policyTypes")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .take(MAX_LIST_LENGTH)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        ingress_rule_count: count("ingressRuleCount"),
        egress_rule_count: count("egressRuleCount"),
    })
}

#[cfg(test)]
mod tests;
