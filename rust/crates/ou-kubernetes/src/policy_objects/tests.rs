//! Node's `KubernetesPolicyObjects.test.ts`: the RBAC objects, ServiceAccounts and
//! NetworkPolicies the agent reads for the CIS Kubernetes Benchmark (#9627), from the
//! OTLP encoding it sends them in to the few fields the inventory keeps, and back from a
//! stored row. Node's `parseRoleObject` and its kin are this crate's
//! `parse_policy_object_by_resource_type`.

use super::*;
use crate::inventory::extract_inventory_resource;
use chrono::{DateTime, Utc};

impl KubernetesPolicyRule {
    /// `readPolicyRule`, typed.
    fn read(value: &Value) -> Self {
        serde_json::from_value(read_policy_rule(&Plain::from_json(value))).unwrap_or_default()
    }
}

impl KubernetesSubject {
    /// `readSubject`, typed: `None` without a kind or a name.
    fn read(value: &Value) -> Option<Self> {
        read_subject(&Plain::from_json(value))
            .and_then(|subject| serde_json::from_value(subject).ok())
    }
}

impl KubernetesNetworkPolicySpec {
    /// `readNetworkPolicySpec`, typed: a NetworkPolicy's spec as Kubernetes writes it.
    fn read(value: &Value) -> Self {
        serde_json::from_value(read_network_policy_spec(&Plain::from_json(value)))
            .unwrap_or_default()
    }
}

// --- the OTLP encoding, as the agent's k8sobjects pull sends an object ---

fn kv(entries: Vec<(&str, Value)>) -> Value {
    json!({
        "values": entries
            .into_iter()
            .map(|(key, value)| json!({ "key": key, "value": value }))
            .collect::<Vec<_>>(),
    })
}

fn str_value(value: &str) -> Value {
    json!({ "stringValue": value })
}

fn bool_value(value: bool) -> Value {
    json!({ "boolValue": value })
}

fn obj(kv_list: Value) -> Value {
    json!({ "kvlistValue": kv_list })
}

fn arr(items: Vec<Value>) -> Value {
    json!({ "arrayValue": { "values": items } })
}

fn strings(items: &[&str]) -> Value {
    arr(items.iter().map(|item| str_value(item)).collect())
}

fn metadata(name: &str, namespace: Option<&str>) -> (&'static str, Value) {
    let mut entries = vec![("name", str_value(name))];
    if let Some(namespace) = namespace {
        entries.push(("namespace", str_value(namespace)));
    }
    entries.push((
        "labels",
        obj(kv(vec![(
            "kubernetes.io/bootstrapping",
            str_value("rbac-defaults"),
        )])),
    ));
    ("metadata", obj(kv(entries)))
}

fn cluster_admin_role() -> Value {
    kv(vec![
        ("kind", str_value("ClusterRole")),
        metadata("cluster-admin", None),
        (
            "rules",
            arr(vec![
                obj(kv(vec![
                    ("apiGroups", strings(&["*"])),
                    ("resources", strings(&["*"])),
                    ("verbs", strings(&["*"])),
                ])),
                obj(kv(vec![
                    ("nonResourceURLs", strings(&["*"])),
                    ("verbs", strings(&["*"])),
                ])),
            ]),
        ),
    ])
}

fn ci_binding() -> Value {
    kv(vec![
        ("kind", str_value("ClusterRoleBinding")),
        metadata("ci-deployer", None),
        (
            "roleRef",
            obj(kv(vec![
                ("apiGroup", str_value("rbac.authorization.k8s.io")),
                ("kind", str_value("ClusterRole")),
                ("name", str_value("cluster-admin")),
            ])),
        ),
        (
            "subjects",
            arr(vec![
                obj(kv(vec![
                    ("kind", str_value("ServiceAccount")),
                    ("name", str_value("deployer")),
                    ("namespace", str_value("ci")),
                ])),
                obj(kv(vec![
                    ("kind", str_value("User")),
                    ("name", str_value("jane@example.com")),
                    ("apiGroup", str_value("rbac.authorization.k8s.io")),
                ])),
            ]),
        ),
    ])
}

fn seen() -> DateTime<Utc> {
    "2026-11-19T10:00:00.000Z"
        .parse::<DateTime<Utc>>()
        .unwrap_or_default()
}

// --- RBAC objects ---

#[test]
fn a_cluster_role_keeps_its_rules_its_non_resource_urls_included() -> Result<(), String> {
    let role = parse_policy_object_by_resource_type("clusterroles", &cluster_admin_role())
        .ok_or("the role")?;
    assert_eq!(role.metadata.name, "cluster-admin");
    assert_eq!(
        Value::Object(role.metadata.labels.clone()),
        json!({ "kubernetes.io/bootstrapping": "rbac-defaults" })
    );
    assert_eq!(
        role.spec,
        Some(json!({
            "rules": [
                { "apiGroups": ["*"], "resources": ["*"], "verbs": ["*"] },
                { "apiGroups": [], "resources": [], "verbs": ["*"], "nonResourceURLs": ["*"] },
            ],
        }))
    );
    Ok(())
}

#[test]
fn a_role_keeps_the_names_a_rule_is_limited_to_and_an_aggregated_cluster_role_says_so() {
    let role = KubernetesRoleSpec::read(&json!({
        "rules": [{
            "apiGroups": [""],
            "resources": ["secrets"],
            "resourceNames": ["tls-cert"],
            "verbs": ["get"],
        }],
    }));
    assert_eq!(
        serde_json::to_value(&role).unwrap_or_default(),
        json!({
            "rules": [{
                "apiGroups": [""],
                "resources": ["secrets"],
                "verbs": ["get"],
                "resourceNames": ["tls-cert"],
            }],
        })
    );
    let aggregated = KubernetesRoleSpec::read(&json!({
        "aggregationRule": {
            "clusterRoleSelectors": [
                { "matchLabels": { "rbac.example.com/aggregate-to-monitoring": "true" } },
            ],
        },
        "rules": [],
    }));
    assert_eq!(
        serde_json::to_value(&aggregated).unwrap_or_default(),
        json!({ "rules": [], "isAggregated": true })
    );
}

#[test]
fn a_binding_keeps_the_role_it_grants_and_every_subject_a_service_accounts_namespace_too(
) -> Result<(), String> {
    let binding = parse_policy_object_by_resource_type("clusterrolebindings", &ci_binding())
        .ok_or("the binding")?;
    assert_eq!(
        binding.spec,
        Some(json!({
            "roleRef": { "kind": "ClusterRole", "name": "cluster-admin" },
            "subjects": [
                { "kind": "ServiceAccount", "name": "deployer", "namespace": "ci" },
                { "kind": "User", "name": "jane@example.com" },
            ],
        }))
    );
    Ok(())
}

#[test]
fn a_binding_with_no_subjects_or_with_one_missing_its_name_keeps_only_the_whole_ones() {
    let binding = KubernetesRoleBindingSpec::read(&json!({
        "roleRef": { "kind": "Role", "name": "reader" },
        "subjects": [{ "kind": "User" }, { "kind": "Group", "name": "devs" }, "x"],
    }));
    assert_eq!(
        serde_json::to_value(&binding).unwrap_or_default(),
        json!({
            "roleRef": { "kind": "Role", "name": "reader" },
            "subjects": [{ "kind": "Group", "name": "devs" }],
        })
    );
    assert_eq!(
        serde_json::to_value(KubernetesRoleBindingSpec::read(&json!({}))).unwrap_or_default(),
        json!({ "roleRef": { "kind": "", "name": "" }, "subjects": [] })
    );
}

#[test]
fn a_stored_spec_reads_back_as_it_was_written() -> Result<(), String> {
    let role = parse_policy_object_by_resource_type("clusterroles", &cluster_admin_role())
        .and_then(|role| role.spec)
        .ok_or("the role's spec")?;
    let binding = parse_policy_object_by_resource_type("clusterrolebindings", &ci_binding())
        .and_then(|binding| binding.spec)
        .ok_or("the binding's spec")?;
    assert_eq!(
        serde_json::to_value(KubernetesRoleSpec::read(&role)).unwrap_or_default(),
        role
    );
    assert_eq!(
        serde_json::to_value(KubernetesRoleBindingSpec::read(&binding)).unwrap_or_default(),
        binding
    );
    Ok(())
}

// --- ServiceAccounts ---

#[test]
fn a_service_account_keeps_whether_its_token_is_mounted_and_never_its_secrets() -> Result<(), String>
{
    let account = parse_policy_object_by_resource_type(
        "serviceaccounts",
        &kv(vec![
            ("kind", str_value("ServiceAccount")),
            metadata("default", Some("payments")),
            ("automountServiceAccountToken", bool_value(false)),
            (
                "secrets",
                arr(vec![obj(kv(vec![(
                    "name",
                    str_value("default-token-x2k9"),
                )]))]),
            ),
        ]),
    )
    .ok_or("the account")?;
    assert_eq!(account.metadata.namespace, "payments");
    let spec = account.spec.ok_or("its spec")?;
    assert_eq!(spec, json!({ "automountServiceAccountToken": false }));
    assert!(!spec.to_string().contains("default-token"));
    Ok(())
}

#[test]
fn a_service_account_that_does_not_say_keeps_nothing_so_the_default_applies() {
    assert_eq!(
        KubernetesServiceAccountSpec::read(&json!({ "metadata": { "name": "default" } })),
        KubernetesServiceAccountSpec::default()
    );
    assert_eq!(
        KubernetesServiceAccountSpec::read(&json!({ "automountServiceAccountToken": "true" })),
        KubernetesServiceAccountSpec {
            automount_service_account_token: Some(true)
        }
    );
}

// --- NetworkPolicies ---

#[test]
fn a_default_deny_policy_selects_every_pod_and_limits_both_ways() -> Result<(), String> {
    let policy = parse_policy_object_by_resource_type(
        "networkpolicies",
        &kv(vec![
            ("kind", str_value("NetworkPolicy")),
            metadata("default-deny", Some("payments")),
            (
                "spec",
                obj(kv(vec![
                    ("podSelector", obj(kv(vec![]))),
                    ("policyTypes", strings(&["Ingress", "Egress"])),
                ])),
            ),
        ]),
    )
    .ok_or("the policy")?;
    assert_eq!(
        policy.spec,
        Some(json!({
            "selectsAllPods": true,
            "policyTypes": ["Ingress", "Egress"],
            "ingressRuleCount": 0,
            "egressRuleCount": 0,
        }))
    );
    Ok(())
}

#[test]
fn a_policy_for_some_pods_counts_its_rules_and_keeps_none_of_its_peers() {
    let spec = KubernetesNetworkPolicySpec::read(&json!({
        "podSelector": { "matchLabels": { "app": "api" } },
        "policyTypes": ["Ingress"],
        "ingress": [{
            "from": [{ "namespaceSelector": { "matchLabels": { "team": "web" } } }],
            "ports": [{ "port": 8080 }],
        }],
    }));
    let written = serde_json::to_value(&spec).unwrap_or_default();
    assert_eq!(
        written,
        json!({
            "selectsAllPods": false,
            "policyTypes": ["Ingress"],
            "ingressRuleCount": 1,
            "egressRuleCount": 0,
        })
    );
    assert_eq!(to_network_policy_spec(&written), Some(spec));
    assert_eq!(to_network_policy_spec(&json!({})), None);
}

// --- the inventory ---

#[test]
fn the_inventory_keeps_each_kind_under_its_own_name_with_its_spec_and_its_labels(
) -> Result<(), String> {
    let role = extract_inventory_resource(
        "clusterroles",
        &json!({ "kvlistValue": cluster_admin_role() }).to_string(),
        seen(),
        None,
    )
    .ok_or("the role's row")?;
    let binding = extract_inventory_resource(
        "clusterrolebindings",
        &json!({ "kvlistValue": ci_binding() }).to_string(),
        seen(),
        None,
    )
    .ok_or("the binding's row")?;
    assert_eq!(role.resource.kind, "ClusterRole");
    assert_eq!(role.resource.namespace_key, "");
    assert_eq!(
        role.resource
            .spec
            .as_ref()
            .and_then(|spec| spec.get("rules"))
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        role.resource.labels,
        Some(json!({ "kubernetes.io/bootstrapping": "rbac-defaults" }))
    );
    // Nothing about a role ever needs attention on the Overview.
    assert_eq!(role.resource.health_severity, None);
    assert_eq!(binding.resource.kind, "ClusterRoleBinding");
    assert_eq!(
        KubernetesRoleBindingSpec::read(binding.resource.spec.as_ref().ok_or("its spec")?)
            .role_ref
            .name,
        "cluster-admin"
    );
    Ok(())
}

#[test]
fn a_namespaced_object_keeps_its_namespace() -> Result<(), String> {
    let record = extract_inventory_resource(
        "serviceaccounts",
        &json!({
            "kvlistValue": kv(vec![
                ("kind", str_value("ServiceAccount")),
                metadata("default", Some("payments")),
            ]),
        })
        .to_string(),
        seen(),
        None,
    )
    .ok_or("the account's row")?;
    assert_eq!(record.resource.kind, "ServiceAccount");
    assert_eq!(record.resource.namespace_key, "payments");
    assert_eq!(record.resource.spec, Some(json!({})));
    Ok(())
}

#[test]
fn an_object_with_no_metadata_is_not_kept() {
    let rule = KubernetesPolicyRule::read(&json!({
        "apiGroups": [""],
        "resources": ["pods"],
        "verbs": ["get"]
    }));
    assert_eq!(rule.verbs, vec!["get"]);
    assert!(KubernetesSubject::read(&json!({"kind": "User", "name": "alice"})).is_some());
    assert!(KubernetesSubject::read(&json!({"kind": ""})).is_none());
    assert_eq!(
        KubernetesServiceAccountSpec::read(&json!({ "automountServiceAccountToken": "false" })),
        KubernetesServiceAccountSpec {
            automount_service_account_token: Some(false)
        }
    );
    assert!(extract_inventory_resource(
        "roles",
        &json!({
            "kvlistValue": kv(vec![("kind", str_value("Role")), ("rules", arr(vec![]))]),
        })
        .to_string(),
        seen(),
        None,
    )
    .is_none());
}

#[test]
fn truncated_role_rules_and_binding_subjects_set_truncated_marker() {
    let rules: Vec<Value> = (0..205)
        .map(|_| json!({ "apiGroups": [""], "resources": ["pods"], "verbs": ["get"] }))
        .collect();
    let role_spec = KubernetesRoleSpec::read(&json!({ "rules": rules }));
    assert_eq!(role_spec.rules.len(), 200);
    assert_eq!(role_spec.truncated, Some(true));

    let subjects: Vec<Value> = (0..205)
        .map(|i| json!({ "kind": "User", "name": format!("u-{i}") }))
        .collect();
    let binding_spec = KubernetesRoleBindingSpec::read(&json!({
        "roleRef": { "kind": "ClusterRole", "name": "view" },
        "subjects": subjects,
    }));
    assert_eq!(binding_spec.subjects.len(), 200);
    assert_eq!(binding_spec.truncated, Some(true));
}
