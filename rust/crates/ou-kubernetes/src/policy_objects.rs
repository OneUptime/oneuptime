//! RBAC, ServiceAccounts and NetworkPolicies (Node's `KubernetesPolicyObjects`): what
//! the CIS Kubernetes Benchmark's policy checks read, kept as each object's stored spec.

use crate::object_parser::{parse_metadata, ParsedObject};
use crate::otlp_kv::kv_node;
use crate::plain::{kv_list_to_plain, Plain};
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

/// `POLICY_RESOURCE_TYPES`.
pub fn policy_resource_types() -> impl Iterator<Item = &'static str> {
    POLICY_KIND_BY_RESOURCE_TYPE
        .iter()
        .map(|(resource, _)| *resource)
}

fn as_object(value: &Plain) -> &Plain {
    static EMPTY: Plain = Plain::Map(Vec::new());
    if value.is_map() {
        value
    } else {
        &EMPTY
    }
}

fn read_texts(value: &Plain) -> Vec<Value> {
    value
        .items()
        .iter()
        .filter_map(Plain::as_text)
        .take(MAX_LIST_LENGTH)
        .map(|text| Value::String(text.to_string()))
        .collect()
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
pub fn read_policy_rule(value: &Plain) -> Value {
    let rule = as_object(value);
    let mut result = Map::new();
    result.insert(
        "apiGroups".into(),
        Value::Array(read_texts(rule.get("apiGroups"))),
    );
    result.insert(
        "resources".into(),
        Value::Array(read_texts(rule.get("resources"))),
    );
    result.insert("verbs".into(), Value::Array(read_texts(rule.get("verbs"))));
    let resource_names = read_texts(rule.get("resourceNames"));
    if !resource_names.is_empty() {
        result.insert("resourceNames".into(), Value::Array(resource_names));
    }
    let non_resource_urls = read_texts(rule.get("nonResourceURLs"));
    if !non_resource_urls.is_empty() {
        result.insert("nonResourceURLs".into(), Value::Array(non_resource_urls));
    }
    Value::Object(result)
}

/// `readRoleSpec`: a Role's or ClusterRole's rules, and whether it is aggregated.
pub fn read_role_spec(value: &Plain) -> Value {
    let role = as_object(value);
    let rules: Vec<Value> = role
        .get("rules")
        .items()
        .iter()
        .take(MAX_LIST_LENGTH)
        .map(read_policy_rule)
        .collect();
    let mut spec = Map::new();
    spec.insert("rules".into(), Value::Array(rules));
    if role.get("aggregationRule").is_truthy() || role.get("isAggregated") == &Plain::Bool(true) {
        spec.insert("isAggregated".into(), Value::Bool(true));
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
    let subjects: Vec<Value> = binding
        .get("subjects")
        .items()
        .iter()
        .take(MAX_LIST_LENGTH)
        .filter_map(read_subject)
        .collect();
    json!({
        "roleRef": {"kind": read_text(role_ref.get("kind")), "name": read_text(role_ref.get("name"))},
        "subjects": subjects,
    })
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
