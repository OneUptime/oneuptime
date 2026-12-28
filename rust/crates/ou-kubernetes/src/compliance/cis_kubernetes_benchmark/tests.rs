//! Node's `CisKubernetesBenchmark.test.ts`: the CIS Kubernetes Benchmark's policy
//! controls the API can answer (#9627) - RBAC as the API server's authorizer reads it,
//! the default service accounts, each namespace's policy mechanism and NetworkPolicies,
//! and the pod controls - each against roles, bindings and pods as clusters run them.
//!
//! The builders are Node's test helpers: `snapshot()` is a cluster with Kubernetes' own
//! roles and bindings, and a test changes it with `..snapshot()`.

use super::*;
use crate::compliance::rbac::{
    rule_grants, KubernetesLabels, KubernetesRbacObjectMeta, OneUptimeAgentInstall,
    OneUptimeAgentNodesProxyReason,
};
use crate::compliance::snapshot::{KubernetesComplianceNetworkPolicy, KubernetesCompliancePod};
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use crate::policy_objects::{
    KubernetesNetworkPolicySpec, KubernetesPolicyRule, KubernetesRoleBindingSpec,
    KubernetesRoleRef, KubernetesRoleSpec, KubernetesServiceAccountSpec, KubernetesSubject,
};
use serde_json::{json, Map, Value};

const V1_31: KubernetesVersion = KubernetesVersion::one(31);
const V1_36: KubernetesVersion = KubernetesVersion::one(36);

fn labels(pairs: &[(&str, &str)]) -> KubernetesLabels {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

/// `RBAC_DEFAULTS`: the bootstrapping label Kubernetes puts on its own roles.
fn rbac_defaults() -> KubernetesLabels {
    labels(&[("kubernetes.io/bootstrapping", "rbac-defaults")])
}

fn texts(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_string()).collect()
}

/// `rule(apiGroups, resources, verbs, resourceNames?)`.
fn rule(
    api_groups: &[&str],
    resources: &[&str],
    verbs: &[&str],
    resource_names: Option<&[&str]>,
) -> KubernetesPolicyRule {
    KubernetesPolicyRule {
        api_groups: texts(api_groups),
        resources: texts(resources),
        verbs: texts(verbs),
        resource_names: resource_names.map(texts),
        non_resource_urls: None,
    }
}

/// `clusterRole(name, rules, labels?)`.
fn cluster_role(
    name: &str,
    rules: Vec<KubernetesPolicyRule>,
    labels: Option<KubernetesLabels>,
) -> KubernetesComplianceRole {
    KubernetesComplianceRole {
        name: name.to_string(),
        labels,
        kind: "ClusterRole".to_string(),
        namespace: String::new(),
        spec: KubernetesRoleSpec {
            rules,
            is_aggregated: None,
            truncated: None,
        },
    }
}

/// `namespacedRole(namespace, name, rules)`.
fn namespaced_role(
    namespace: &str,
    name: &str,
    rules: Vec<KubernetesPolicyRule>,
) -> KubernetesComplianceRole {
    KubernetesComplianceRole {
        name: name.to_string(),
        labels: None,
        kind: "Role".to_string(),
        namespace: namespace.to_string(),
        spec: KubernetesRoleSpec {
            rules,
            is_aggregated: None,
            truncated: None,
        },
    }
}

/// A subject: `{ kind, name, namespace? }`.
fn subject(kind: &str, name: &str, namespace: Option<&str>) -> KubernetesSubject {
    KubernetesSubject {
        kind: kind.to_string(),
        name: name.to_string(),
        namespace: namespace.map(str::to_string),
    }
}

/// `clusterRoleBinding(name, role, subjects, labels?)`.
fn cluster_role_binding(
    name: &str,
    role: &str,
    subjects: Vec<KubernetesSubject>,
    labels: Option<KubernetesLabels>,
) -> KubernetesComplianceBinding {
    KubernetesComplianceBinding {
        name: name.to_string(),
        labels,
        kind: "ClusterRoleBinding".to_string(),
        namespace: String::new(),
        spec: KubernetesRoleBindingSpec {
            role_ref: KubernetesRoleRef {
                kind: "ClusterRole".to_string(),
                name: role.to_string(),
            },
            subjects,
            truncated: None,
        },
    }
}

/// `roleBinding(namespace, name, roleRef, subjects)`.
fn role_binding(
    namespace: &str,
    name: &str,
    role_ref: (&str, &str),
    subjects: Vec<KubernetesSubject>,
) -> KubernetesComplianceBinding {
    KubernetesComplianceBinding {
        name: name.to_string(),
        labels: None,
        kind: "RoleBinding".to_string(),
        namespace: namespace.to_string(),
        spec: KubernetesRoleBindingSpec {
            role_ref: KubernetesRoleRef {
                kind: role_ref.0.to_string(),
                name: role_ref.1.to_string(),
            },
            subjects,
            truncated: None,
        },
    }
}

/// `BUILT_IN_ROLES`: the roles every cluster has, as Kubernetes creates them.
fn built_in_roles() -> Vec<KubernetesComplianceRole> {
    vec![
        cluster_role(
            "cluster-admin",
            vec![rule(&["*"], &["*"], &["*"], None)],
            Some(rbac_defaults()),
        ),
        cluster_role(
            "edit",
            vec![
                rule(
                    &[""],
                    &["pods", "pods/exec"],
                    &["create", "delete", "get", "list"],
                    None,
                ),
                rule(
                    &[""],
                    &["secrets", "configmaps"],
                    &["create", "get", "list", "watch"],
                    None,
                ),
            ],
            Some(rbac_defaults()),
        ),
        cluster_role(
            "system:controller:certificate-controller",
            vec![rule(
                &["certificates.k8s.io"],
                &["certificatesigningrequests/approval"],
                &["update"],
                None,
            )],
            None,
        ),
    ]
}

/// `BUILT_IN_BINDINGS`.
fn built_in_bindings() -> Vec<KubernetesComplianceBinding> {
    vec![
        cluster_role_binding(
            "cluster-admin",
            "cluster-admin",
            vec![subject("Group", "system:masters", None)],
            Some(rbac_defaults()),
        ),
        cluster_role_binding(
            "system:controller:certificate-controller",
            "system:controller:certificate-controller",
            vec![subject(
                "ServiceAccount",
                "certificate-controller",
                Some("kube-system"),
            )],
            None,
        ),
        cluster_role_binding(
            "eks:addon-cluster-admin",
            "cluster-admin",
            vec![subject("User", "eks:addon-manager", None)],
            None,
        ),
    ]
}

fn with_built_in_roles(more: Vec<KubernetesComplianceRole>) -> Vec<KubernetesComplianceRole> {
    let mut roles = built_in_roles();
    roles.extend(more);
    roles
}

fn with_built_in_bindings(
    more: Vec<KubernetesComplianceBinding>,
) -> Vec<KubernetesComplianceBinding> {
    let mut bindings = built_in_bindings();
    bindings.extend(more);
    bindings
}

/// `snapshot()`: a 1.31 cluster with Kubernetes' own roles and bindings, whose agent sends
/// its policy objects.
fn snapshot() -> KubernetesComplianceSnapshot {
    KubernetesComplianceSnapshot {
        version: V1_31,
        provider: None,
        pods: Vec::new(),
        namespaces: Vec::new(),
        roles: built_in_roles(),
        bindings: built_in_bindings(),
        service_accounts: Vec::new(),
        network_policies: Vec::new(),
        has_policy_objects: true,
        ..KubernetesComplianceSnapshot::default()
    }
}

/// `readPodSecurity(spec)`, as the scoring reads the stored block back.
fn read(spec: &Value) -> Result<PodSecurity, String> {
    to_pod_security(&read_pod_security(&Plain::from_json(spec), &Map::new()))
        .ok_or_else(|| format!("the block of {spec} does not read back"))
}

/// `pod(namespace, name, { images?, spec? })`.
fn pod(
    namespace: &str,
    name: &str,
    images: Option<&[&str]>,
    spec: Option<Value>,
) -> Result<KubernetesCompliancePod, String> {
    let spec = spec.unwrap_or_else(|| json!({ "containers": [{ "name": "c" }] }));
    Ok(KubernetesCompliancePod {
        namespace: namespace.to_string(),
        name: name.to_string(),
        workload: KubernetesComplianceObject {
            kind: "Deployment".to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        },
        service_account_name: "default".to_string(),
        security: Some(read(&spec)?),
        images: texts(images.unwrap_or(&["ghcr.io/acme/app:1.0"])),
        agent_component: None,
    })
}

/// `objectsOf`: "kind namespace name" of each finding, an empty namespace left out.
fn objects_of(findings: &[KubernetesComplianceFinding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| {
            [
                finding.object.kind.as_str(),
                finding.object.namespace.as_str(),
                finding.object.name.as_str(),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
        })
        .collect()
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn detail(field: &str, value: &str) -> KubernetesComplianceDetail {
    KubernetesComplianceDetail {
        field: field.to_string(),
        value: Some(value.to_string()),
        ..KubernetesComplianceDetail::default()
    }
}

/// A request of the core group: `{ group: "", resource, subresource?, verb }`.
fn request(resource: &str, subresource: Option<&str>, verb: &str) -> KubernetesRbacRequest {
    KubernetesRbacRequest::new("", resource, subresource, verb)
}

fn meta<'a>(name: &'a str, labels: Option<&'a KubernetesLabels>) -> KubernetesRbacObjectMeta<'a> {
    KubernetesRbacObjectMeta { name, labels }
}

mod rbac_as_the_authorizer_reads_it {
    use super::*;
    use crate::compliance::rbac::is_built_in_rbac_object;

    #[test]
    fn a_wildcard_matches_every_group_resource_and_verb() -> Result<(), String> {
        assert!(rule_grants(
            &rule(&["*"], &["*"], &["*"], None),
            &request("secrets", None, "list"),
        ));
        Ok(())
    }

    #[test]
    fn a_subresource_is_matched_by_resource_subresource_or_star_subresource_never_by_resource_star(
    ) -> Result<(), String> {
        let proxy = request("nodes", Some("proxy"), "get");

        assert!(rule_grants(
            &rule(&[""], &["nodes/proxy"], &["get"], None),
            &proxy
        ));
        assert!(rule_grants(
            &rule(&[""], &["*/proxy"], &["get"], None),
            &proxy
        ));
        assert!(!rule_grants(
            &rule(&[""], &["nodes/*"], &["get"], None),
            &proxy
        ));
        assert!(!rule_grants(
            &rule(&[""], &["nodes"], &["get"], None),
            &proxy
        ));
        Ok(())
    }

    #[test]
    fn a_rule_for_another_group_resource_or_verb_grants_nothing_and_one_limited_to_named_objects_is_not_broad_access(
    ) -> Result<(), String> {
        let secrets = request("secrets", None, "get");

        assert!(!rule_grants(
            &rule(&["apps"], &["secrets"], &["get"], None),
            &secrets
        ));
        assert!(!rule_grants(
            &rule(&[""], &["configmaps"], &["get"], None),
            &secrets
        ));
        assert!(!rule_grants(
            &rule(&[""], &["secrets"], &["create"], None),
            &secrets
        ));
        assert!(!rule_grants(
            &rule(&[""], &["secrets"], &["get"], Some(&["tls-cert"])),
            &secrets,
        ));
        Ok(())
    }

    #[test]
    fn the_roles_kubernetes_and_the_platforms_keep_up_are_built_in() -> Result<(), String> {
        let defaults = rbac_defaults();

        assert!(is_built_in_rbac_object(meta("edit", Some(&defaults))));
        assert!(is_built_in_rbac_object(meta("system:node", None)));
        assert!(is_built_in_rbac_object(meta("eks:node-manager", None)));
        assert!(is_built_in_rbac_object(meta("gce:cloud-provider", None)));
        assert!(!is_built_in_rbac_object(meta("ci-deployer", None)));
        Ok(())
    }

    // kubeadm makes them again on every init and upgrade, kind's clusters included.
    #[test]
    fn kubeadms_own_bindings_are_built_in_and_a_name_merely_containing_kubeadm_is_not(
    ) -> Result<(), String> {
        assert!(is_built_in_rbac_object(meta(
            "kubeadm:apiserver-kubelet-client",
            None
        )));
        assert!(is_built_in_rbac_object(meta(
            "kubeadm:cluster-admins",
            None
        )));
        assert!(is_built_in_rbac_object(meta("kubeadm:get-nodes", None)));
        assert!(!is_built_in_rbac_object(meta("my-kubeadm:admins", None)));
        assert!(!is_built_in_rbac_object(meta("kubeadm-admins", None)));
        Ok(())
    }
}

/// `KUBEADM_BINDINGS`: what kubeadm binds on every cluster it makes (kind's too), as
/// `kubectl get clusterrolebindings` shows it - the API server's client for the
/// kubelets, which reaches nodes/proxy, and admin.conf's group, bound to cluster-admin.
fn kubeadm_bindings() -> Vec<KubernetesComplianceBinding> {
    vec![
        cluster_role_binding(
            "kubeadm:apiserver-kubelet-client",
            "system:kubelet-api-admin",
            vec![subject("User", "kube-apiserver-kubelet-client", None)],
            None,
        ),
        cluster_role_binding(
            "kubeadm:cluster-admins",
            "cluster-admin",
            vec![subject("Group", "kubeadm:cluster-admins", None)],
            None,
        ),
    ]
}

/// `KUBELET_API_ADMIN`.
fn kubelet_api_admin() -> KubernetesComplianceRole {
    cluster_role(
        "system:kubelet-api-admin",
        vec![rule(
            &[""],
            &["nodes/proxy", "nodes/log", "nodes/stats", "nodes/metrics"],
            &["*"],
            None,
        )],
        Some(rbac_defaults()),
    )
}

mod kubeadms_own_bindings {
    use super::*;

    #[test]
    fn pass_5_1_1_and_5_1_10_kubeadm_keeps_them_up_not_the_clusters_owner() -> Result<(), String> {
        let cluster = KubernetesComplianceSnapshot {
            roles: with_built_in_roles(vec![kubelet_api_admin()]),
            bindings: with_built_in_bindings(kubeadm_bindings()),
            ..snapshot()
        };

        assert_eq!(evaluate_cis_cluster_control("5.1.1", &cluster), Vec::new());
        assert_eq!(evaluate_cis_cluster_control("5.1.10", &cluster), Vec::new());
        Ok(())
    }
}

mod cluster_admin_bound_only_where_needed_5_1_1 {
    use super::*;

    #[test]
    fn passes_a_cluster_where_only_kubernetes_and_the_platform_bind_cluster_admin(
    ) -> Result<(), String> {
        assert_eq!(
            evaluate_cis_cluster_control("5.1.1", &snapshot()),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn fails_each_binding_of_cluster_admin_the_clusters_owner_made_naming_whom_it_grants(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.1",
            &KubernetesComplianceSnapshot {
                bindings: with_built_in_bindings(vec![
                    cluster_role_binding(
                        "ci-deployer",
                        "cluster-admin",
                        vec![
                            subject("ServiceAccount", "deployer", Some("ci")),
                            subject("User", "jane@example.com", None),
                        ],
                        None,
                    ),
                    role_binding(
                        "payments",
                        "payments-admin",
                        ("ClusterRole", "cluster-admin"),
                        vec![subject("Group", "payments-oncall", None)],
                    ),
                ]),
                ..snapshot()
            },
        );

        assert_eq!(
            to_json(&findings)?,
            json!([
                {
                    "object": { "kind": "ClusterRoleBinding", "namespace": "", "name": "ci-deployer" },
                    "details": [
                        { "field": "roleRef", "value": "ClusterRole cluster-admin" },
                        {
                            "field": "subjects",
                            "value": "ServiceAccount ci/deployer, User jane@example.com",
                        },
                    ],
                },
                {
                    "object": { "kind": "RoleBinding", "namespace": "payments", "name": "payments-admin" },
                    "details": [
                        { "field": "roleRef", "value": "ClusterRole cluster-admin" },
                        { "field": "subjects", "value": "Group payments-oncall" },
                    ],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_binding_with_no_subjects_grants_nothing() -> Result<(), String> {
        assert_eq!(
            evaluate_cis_cluster_control(
                "5.1.1",
                &KubernetesComplianceSnapshot {
                    bindings: vec![cluster_role_binding(
                        "orphan",
                        "cluster-admin",
                        Vec::new(),
                        None
                    )],
                    ..snapshot()
                },
            ),
            Vec::new()
        );
        Ok(())
    }
}

mod least_access_5_1_2_to_5_1_13 {
    use super::*;

    #[test]
    fn a_team_bound_to_the_built_in_edit_role_can_read_every_secret_of_its_namespace_5_1_2(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.2",
            &KubernetesComplianceSnapshot {
                bindings: with_built_in_bindings(vec![role_binding(
                    "web",
                    "web-devs",
                    ("ClusterRole", "edit"),
                    vec![subject("Group", "web-devs", None)],
                )]),
                ..snapshot()
            },
        );

        assert_eq!(objects_of(&findings), vec!["RoleBinding web web-devs"]);
        assert!(findings
            .first()
            .ok_or("a finding")?
            .details
            .contains(&detail("verbs", "get secrets, list secrets, watch secrets")));
        Ok(())
    }

    #[test]
    fn a_role_that_reads_only_the_secrets_it_names_passes_5_1_2() -> Result<(), String> {
        assert_eq!(
            evaluate_cis_cluster_control(
                "5.1.2",
                &KubernetesComplianceSnapshot {
                    roles: with_built_in_roles(vec![namespaced_role(
                        "cert-manager",
                        "tls-reader",
                        vec![rule(
                            &[""],
                            &["secrets"],
                            &["get", "watch"],
                            Some(&["ca-key-pair"])
                        )],
                    )]),
                    bindings: vec![role_binding(
                        "cert-manager",
                        "tls-reader",
                        ("Role", "tls-reader"),
                        vec![subject(
                            "ServiceAccount",
                            "cert-manager",
                            Some("cert-manager")
                        )],
                    )],
                    ..snapshot()
                },
            ),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn a_role_binding_resolves_a_role_of_its_own_namespace_only_and_a_binding_to_a_missing_role_grants_nothing(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.4",
            &KubernetesComplianceSnapshot {
                roles: with_built_in_roles(vec![namespaced_role(
                    "ci",
                    "pod-launcher",
                    vec![rule(&[""], &["pods"], &["create"], None)],
                )]),
                bindings: vec![
                    role_binding(
                        "ci",
                        "runner",
                        ("Role", "pod-launcher"),
                        vec![subject("ServiceAccount", "runner", None)],
                    ),
                    // The same Role's name in another namespace is another Role, which
                    // does not exist.
                    role_binding(
                        "web",
                        "runner",
                        ("Role", "pod-launcher"),
                        vec![subject("ServiceAccount", "runner", None)],
                    ),
                    role_binding(
                        "web",
                        "gone",
                        ("ClusterRole", "deleted-role"),
                        vec![subject("User", "sam", None)],
                    ),
                ],
                ..snapshot()
            },
        );

        assert_eq!(
            to_json(&findings)?,
            json!([
                {
                    "object": { "kind": "RoleBinding", "namespace": "ci", "name": "runner" },
                    "details": [
                        { "field": "roleRef", "value": "Role pod-launcher" },
                        { "field": "subjects", "value": "ServiceAccount runner" },
                        { "field": "verbs", "value": "create pods" },
                    ],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn each_of_5_1_8_5_1_9_5_1_11_5_1_12_and_5_1_13_finds_the_binding_that_grants_their_right(
    ) -> Result<(), String> {
        let grants: [(&str, KubernetesPolicyRule); 5] = [
            ("5.1.8", rule(&[""], &["users"], &["impersonate"], None)),
            (
                "5.1.9",
                rule(&[""], &["persistentvolumes"], &["create"], None),
            ),
            (
                "5.1.11",
                rule(
                    &["certificates.k8s.io"],
                    &["certificatesigningrequests/approval"],
                    &["update"],
                    None,
                ),
            ),
            (
                "5.1.12",
                rule(
                    &["admissionregistration.k8s.io"],
                    &["mutatingwebhookconfigurations"],
                    &["patch"],
                    None,
                ),
            ),
            (
                "5.1.13",
                rule(&[""], &["serviceaccounts/token"], &["create"], None),
            ),
        ];

        for (id, granted) in grants {
            let role_name = format!("grants-{id}");
            let cluster = KubernetesComplianceSnapshot {
                roles: with_built_in_roles(vec![cluster_role(&role_name, vec![granted], None)]),
                bindings: with_built_in_bindings(vec![cluster_role_binding(
                    &role_name,
                    &role_name,
                    vec![subject("User", "ops", None)],
                    None,
                )]),
                ..snapshot()
            };

            assert_eq!(
                objects_of(&evaluate_cis_cluster_control(id, &cluster)),
                vec![format!("ClusterRoleBinding {role_name}")],
                "{id}"
            );

            // And no other access control finds it, but the ones its right is part of.
            for (other, _) in CIS_ACCESS_REQUESTS.iter() {
                if *other != id {
                    assert_eq!(
                        evaluate_cis_cluster_control(other, &cluster),
                        Vec::new(),
                        "{id} {other}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn the_nodes_proxy_grant_an_agents_cluster_role_holds_is_found_5_1_10() -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &KubernetesComplianceSnapshot {
                roles: with_built_in_roles(vec![cluster_role(
                    "oneuptime-kubernetes-agent",
                    vec![rule(
                        &[""],
                        &["pods", "nodes", "nodes/proxy", "nodes/stats"],
                        &["get", "list", "watch"],
                        None,
                    )],
                    None,
                )]),
                bindings: with_built_in_bindings(vec![cluster_role_binding(
                    "oneuptime-kubernetes-agent",
                    "oneuptime-kubernetes-agent",
                    vec![subject(
                        "ServiceAccount",
                        "oneuptime-kubernetes-agent",
                        Some("oneuptime-agent"),
                    )],
                    None,
                )]),
                ..snapshot()
            },
        );

        assert_eq!(
            objects_of(&findings),
            vec!["ClusterRoleBinding oneuptime-kubernetes-agent"]
        );
        assert!(findings
            .first()
            .ok_or("a finding")?
            .details
            .contains(&detail("verbs", "get nodes/proxy")));
        Ok(())
    }

    #[test]
    fn the_built_in_controllers_own_bindings_are_left_out() -> Result<(), String> {
        // system:controller:certificate-controller approves CSRs: Kubernetes' own.
        assert_eq!(
            evaluate_cis_cluster_control("5.1.11", &snapshot()),
            Vec::new()
        );
        Ok(())
    }
}

/// `AGENT_LABELS`: the OneUptime agent's own binding (#9878). The kubernetes-agent chart
/// labels what it makes with its chart and OneUptime, and labels its ClusterRole with why
/// it still grants nodes/proxy: the page says the binding is the agent's, and why.
fn agent_labels() -> KubernetesLabels {
    labels(&[
        ("helm.sh/chart", "kubernetes-agent-16.2.0"),
        ("app.kubernetes.io/part-of", "oneuptime"),
        ("app.kubernetes.io/name", "kubernetes-agent"),
        ("app.kubernetes.io/instance", "oneuptime-agent"),
        ("app.kubernetes.io/managed-by", "Helm"),
    ])
}

fn agent_labels_and(more: &[(&str, &str)]) -> KubernetesLabels {
    let mut all = agent_labels();
    all.extend(labels(more));
    all
}

/// `agentCluster({ roleLabels?, rules?, bindingLabels? })`.
fn agent_cluster(
    role_labels: Option<KubernetesLabels>,
    rules: Option<Vec<KubernetesPolicyRule>>,
    binding_labels: Option<KubernetesLabels>,
) -> KubernetesComplianceSnapshot {
    KubernetesComplianceSnapshot {
        roles: with_built_in_roles(vec![cluster_role(
            "oneuptime-agent-kubernetes-agent",
            rules.unwrap_or_else(|| {
                vec![
                    rule(&[""], &["pods", "nodes"], &["get", "list", "watch"], None),
                    rule(
                        &[""],
                        &["nodes/stats", "nodes/metrics", "nodes/pods"],
                        &["get"],
                        None,
                    ),
                    rule(&[""], &["nodes/proxy"], &["get"], None),
                ]
            }),
            Some(role_labels.unwrap_or_else(agent_labels)),
        )]),
        bindings: with_built_in_bindings(vec![cluster_role_binding(
            "oneuptime-agent-kubernetes-agent",
            "oneuptime-agent-kubernetes-agent",
            vec![subject(
                "ServiceAccount",
                "oneuptime-agent-kubernetes-agent",
                Some("oneuptime-agent"),
            )],
            Some(binding_labels.unwrap_or_else(agent_labels)),
        )]),
        ..snapshot()
    }
}

fn first_agent_object(findings: &[KubernetesComplianceFinding]) -> Result<Option<Value>, String> {
    findings
        .first()
        .ok_or("a finding")?
        .one_uptime_agent
        .as_ref()
        .map(to_json)
        .transpose()
}

mod the_one_uptime_agents_own_binding {
    use super::*;

    #[test]
    fn is_told_by_its_charts_labels_whatever_its_release_is_called() -> Result<(), String> {
        let agent = agent_labels();
        assert!(is_one_uptime_agent_object(meta("x", Some(&agent))));
        let acme = labels(&[
            ("helm.sh/chart", "kubernetes-agent-0.7.3"),
            ("app.kubernetes.io/part-of", "oneuptime"),
        ]);
        assert!(is_one_uptime_agent_object(meta("acme-agent", Some(&acme))));
        for eval in [
            CisEvaluation::Pods,
            CisEvaluation::PolicyObjects,
            CisEvaluation::Namespaces,
        ] {
            assert_eq!(CisEvaluation::parse(eval.as_str()), Some(eval));
        }
        assert_eq!(CisEvaluation::parse("Unknown"), None);
        // The OneUptime server's own chart, another chart named like it, no labels.
        let server = labels(&[
            ("helm.sh/chart", "oneuptime-16.2.0"),
            ("app.kubernetes.io/part-of", "oneuptime"),
        ]);
        assert!(!is_one_uptime_agent_object(meta(
            "oneuptime",
            Some(&server)
        )));
        let unlabelled = labels(&[("helm.sh/chart", "kubernetes-agent-1.0.0")]);
        assert!(!is_one_uptime_agent_object(meta(
            "kubernetes-agent",
            Some(&unlabelled)
        )));
        assert!(!is_one_uptime_agent_object(meta("oneuptime-agent", None)));
        Ok(())
    }

    #[test]
    fn reads_why_its_role_grants_nodes_proxy_in_one_order_leaving_out_a_word_it_does_not_know(
    ) -> Result<(), String> {
        let reasons = |value: &str| {
            let labels = labels(&[("oneuptime.com/nodes-proxy", value)]);
            get_nodes_proxy_reasons(Some(meta("agent", Some(&labels))))
        };

        assert_eq!(
            reasons("kubelet-pods"),
            vec![OneUptimeAgentNodesProxyReason::KubeletPods]
        );
        assert_eq!(
            reasons("cost-prometheus.kubelet-pods"),
            vec![
                OneUptimeAgentNodesProxyReason::KubeletPods,
                OneUptimeAgentNodesProxyReason::CostPrometheus,
            ]
        );
        assert_eq!(
            reasons("cost-prometheus.something-newer"),
            vec![OneUptimeAgentNodesProxyReason::CostPrometheus]
        );
        assert_eq!(reasons(""), Vec::new());
        assert_eq!(
            get_nodes_proxy_reasons(Some(meta("agent", None))),
            Vec::new()
        );
        assert_eq!(get_nodes_proxy_reasons(None), Vec::new());
        Ok(())
    }

    #[test]
    fn fails_5_1_10_while_it_grants_nodes_proxy_saying_it_is_the_agents_and_why(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &agent_cluster(
                Some(agent_labels_and(&[(
                    "oneuptime.com/nodes-proxy",
                    "kubelet-pods",
                )])),
                None,
                None,
            ),
        );

        assert_eq!(
            to_json(&findings)?,
            json!([
                {
                    "object": {
                        "kind": "ClusterRoleBinding",
                        "namespace": "",
                        "name": "oneuptime-agent-kubernetes-agent",
                    },
                    "details": [
                        { "field": "roleRef", "value": "ClusterRole oneuptime-agent-kubernetes-agent" },
                        {
                            "field": "subjects",
                            "value": "ServiceAccount oneuptime-agent/oneuptime-agent-kubernetes-agent",
                        },
                        { "field": "verbs", "value": "get nodes/proxy" },
                    ],
                    "oneUptimeAgent": {
                        "nodesProxyReasons": ["kubelet-pods"],
                        "installedAs": "helm",
                    },
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn names_both_reasons_when_the_cost_prometheus_needs_it_too() -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &agent_cluster(
                Some(agent_labels_and(&[(
                    "oneuptime.com/nodes-proxy",
                    "kubelet-pods.cost-prometheus",
                )])),
                None,
                None,
            ),
        );

        assert_eq!(
            first_agent_object(&findings)?,
            Some(json!({
                "nodesProxyReasons": ["kubelet-pods", "cost-prometheus"],
                "installedAs": "helm",
            }))
        );
        Ok(())
    }

    // The Amazon EKS add-on is the same chart, which labels its ClusterRole with how it
    // was installed (#9928): its buyer drops nodes/proxy with the add-on's configuration
    // values, so the page names those.
    #[test]
    fn reads_how_the_agent_was_installed_the_amazon_eks_add_on_as_its_label_says_helm_otherwise(
    ) -> Result<(), String> {
        let install = |labels: Option<KubernetesLabels>| {
            get_one_uptime_agent_install(Some(meta("agent", labels.as_ref())))
        };

        assert_eq!(
            install(Some(labels(&[(
                "oneuptime.com/installed-as",
                "aws-eks-addon"
            )]))),
            OneUptimeAgentInstall::AwsEksAddon
        );
        // A chart before the label, an empty one, and a word the page does not know.
        assert_eq!(install(None), OneUptimeAgentInstall::Helm);
        assert_eq!(
            install(Some(labels(&[("oneuptime.com/installed-as", "")]))),
            OneUptimeAgentInstall::Helm
        );
        assert_eq!(
            install(Some(labels(&[(
                "oneuptime.com/installed-as",
                "gke-marketplace"
            )]))),
            OneUptimeAgentInstall::Helm
        );
        assert_eq!(
            get_one_uptime_agent_install(None),
            OneUptimeAgentInstall::Helm
        );
        Ok(())
    }

    #[test]
    fn the_amazon_eks_add_ons_binding_says_it_is_the_add_ons() -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &agent_cluster(
                Some(agent_labels_and(&[
                    ("oneuptime.com/nodes-proxy", "kubelet-pods"),
                    ("oneuptime.com/installed-as", "aws-eks-addon"),
                ])),
                None,
                None,
            ),
        );

        assert_eq!(
            first_agent_object(&findings)?,
            Some(json!({
                "nodesProxyReasons": ["kubelet-pods"],
                "installedAs": "aws-eks-addon",
            }))
        );
        Ok(())
    }

    #[test]
    fn from_a_chart_before_the_label_it_is_still_the_agents_with_no_reason_given(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &agent_cluster(
                None,
                // As charts before #9878 made it: nodes/proxy with get, list and watch.
                Some(vec![rule(
                    &[""],
                    &["pods", "nodes", "nodes/proxy", "nodes/stats"],
                    &["get", "list", "watch"],
                    None,
                )]),
                None,
            ),
        );

        assert_eq!(
            first_agent_object(&findings)?,
            Some(json!({ "nodesProxyReasons": [], "installedAs": "helm" }))
        );
        Ok(())
    }

    #[test]
    fn passes_5_1_10_once_its_role_grants_no_nodes_proxy_only_the_kubelets_own_subresources(
    ) -> Result<(), String> {
        assert_eq!(
            evaluate_cis_cluster_control(
                "5.1.10",
                &agent_cluster(
                    None,
                    Some(vec![
                        rule(&[""], &["pods", "nodes"], &["get", "list", "watch"], None),
                        rule(
                            &[""],
                            &["nodes/stats", "nodes/metrics", "nodes/pods"],
                            &["get"],
                            None
                        ),
                    ]),
                    None,
                ),
            ),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn a_binding_someone_else_made_that_grants_nodes_proxy_is_the_cluster_owners_even_named_like_the_agents(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.10",
            &agent_cluster(None, None, Some(KubernetesLabels::new())),
        );

        assert_eq!(
            objects_of(&findings),
            vec!["ClusterRoleBinding oneuptime-agent-kubernetes-agent"]
        );
        assert_eq!(first_agent_object(&findings)?, None);
        Ok(())
    }
}

mod no_wildcards_in_roles_5_1_3 {
    use super::*;

    #[test]
    fn fails_a_role_the_clusters_owner_made_with_a_wildcard_by_each_field_that_has_one(
    ) -> Result<(), String> {
        assert_eq!(
            to_json(&evaluate_cis_cluster_control(
                "5.1.3",
                &KubernetesComplianceSnapshot {
                    roles: with_built_in_roles(vec![
                        namespaced_role(
                            "web",
                            "deployer",
                            vec![
                                rule(&["apps"], &["deployments"], &["get", "update"], None),
                                rule(&["apps", "batch"], &["*"], &["*"], None),
                            ],
                        ),
                        cluster_role(
                            "monitoring-read",
                            vec![rule(&[""], &["pods", "nodes"], &["get", "list"], None)],
                            None,
                        ),
                    ]),
                    ..snapshot()
                },
            ))?,
            json!([
                {
                    "object": { "kind": "Role", "namespace": "web", "name": "deployer" },
                    "details": [
                        { "field": "rules[1].resources", "value": "*" },
                        { "field": "rules[1].verbs", "value": "*" },
                    ],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn passes_the_built_in_cluster_admin_which_is_all_wildcards() -> Result<(), String> {
        assert_eq!(
            evaluate_cis_cluster_control("5.1.3", &snapshot()),
            Vec::new()
        );
        Ok(())
    }
}

fn service_account(
    namespace: &str,
    name: &str,
    automount: Option<bool>,
) -> KubernetesComplianceServiceAccount {
    KubernetesComplianceServiceAccount {
        namespace: namespace.to_string(),
        name: name.to_string(),
        spec: KubernetesServiceAccountSpec {
            automount_service_account_token: automount,
        },
    }
}

mod default_service_accounts_not_used_5_1_5 {
    use super::*;

    #[test]
    fn fails_a_default_service_account_that_mounts_its_token_and_one_a_binding_grants_a_role(
    ) -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.1.5",
            &KubernetesComplianceSnapshot {
                service_accounts: vec![
                    service_account("payments", "default", None),
                    service_account("web", "default", Some(false)),
                    service_account("secure", "default", Some(false)),
                    service_account("web", "api", None),
                ],
                bindings: with_built_in_bindings(vec![
                    // A RoleBinding's ServiceAccount with no namespace is of the
                    // binding's.
                    role_binding(
                        "web",
                        "default-view",
                        ("ClusterRole", "view"),
                        vec![subject("ServiceAccount", "default", None)],
                    ),
                ]),
                ..snapshot()
            },
        );

        assert_eq!(
            to_json(&findings)?,
            json!([
                {
                    "object": { "kind": "ServiceAccount", "namespace": "payments", "name": "default" },
                    "details": [{ "field": "automountServiceAccountToken", "isNotSet": true }],
                },
                {
                    "object": { "kind": "ServiceAccount", "namespace": "web", "name": "default" },
                    "details": [
                        { "field": "RoleBinding web/default-view", "value": "ClusterRole view" },
                    ],
                },
            ])
        );
        Ok(())
    }
}

mod a_policy_control_mechanism_in_place_5_2_1 {
    use super::*;
    use crate::compliance::snapshot::KubernetesComplianceNamespace;

    fn namespaces() -> Vec<KubernetesComplianceNamespace> {
        let namespace = |name: &str, pairs: &[(&str, &str)]| KubernetesComplianceNamespace {
            name: name.to_string(),
            labels: labels(pairs),
        };
        vec![
            namespace(
                "payments",
                &[("pod-security.kubernetes.io/enforce", "restricted")],
            ),
            namespace("web", &[("kubernetes.io/metadata.name", "web")]),
            namespace(
                "legacy",
                &[("pod-security.kubernetes.io/enforce", "privileged")],
            ),
            namespace("empty", &[]),
        ]
    }

    fn pods() -> Result<Vec<KubernetesCompliancePod>, String> {
        Ok(vec![
            pod("payments", "api", None, None)?,
            pod("web", "frontend", None, None)?,
            pod("legacy", "batch", None, None)?,
        ])
    }

    #[test]
    fn fails_each_namespace_that_runs_pods_with_no_level_enforced_or_privileged(
    ) -> Result<(), String> {
        assert_eq!(
            to_json(&evaluate_cis_cluster_control(
                "5.2.1",
                &KubernetesComplianceSnapshot {
                    namespaces: namespaces(),
                    pods: pods()?,
                    ..snapshot()
                },
            ))?,
            json!([
                {
                    "object": { "kind": "Namespace", "namespace": "legacy", "name": "legacy" },
                    "details": [
                        {
                            "field": "metadata.labels[\"pod-security.kubernetes.io/enforce\"]",
                            "value": "privileged",
                        },
                    ],
                },
                {
                    "object": { "kind": "Namespace", "namespace": "web", "name": "web" },
                    "details": [
                        {
                            "field": "metadata.labels[\"pod-security.kubernetes.io/enforce\"]",
                            "isNotSet": true,
                        },
                    ],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn passes_when_a_policy_engine_runs_or_on_open_shift_whose_security_context_constraints_always_do(
    ) -> Result<(), String> {
        let mut with_kyverno = pods()?;
        let mut kyverno_pod = pod(
            "kyverno",
            "kyverno-admission-controller",
            Some(&["reg.kyverno.io/kyverno/kyverno:v1.13.2"]),
            None,
        )?;
        kyverno_pod.service_account_name = "kyverno-admission-controller".to_string();
        with_kyverno.push(kyverno_pod);

        // Without a ClusterRoleBinding when RBAC is collected, the pod is not trusted.
        assert!(!evaluate_cis_cluster_control(
            "5.2.1",
            &KubernetesComplianceSnapshot {
                namespaces: namespaces(),
                pods: with_kyverno.clone(),
                ..snapshot()
            },
        )
        .is_empty());

        let bindings = with_built_in_bindings(vec![cluster_role_binding(
            "kyverno:admission-controller",
            "kyverno:admission-controller",
            vec![subject(
                "ServiceAccount",
                "kyverno-admission-controller",
                Some("kyverno"),
            )],
            None,
        )]);
        assert_eq!(
            evaluate_cis_cluster_control(
                "5.2.1",
                &KubernetesComplianceSnapshot {
                    namespaces: namespaces(),
                    pods: with_kyverno,
                    bindings,
                    ..snapshot()
                },
            ),
            Vec::new()
        );
        assert_eq!(
            evaluate_cis_cluster_control(
                "5.2.1",
                &KubernetesComplianceSnapshot {
                    namespaces: namespaces(),
                    pods: pods()?,
                    provider: Some("OpenShift".to_string()),
                    ..snapshot()
                },
            ),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn tells_a_policy_engines_pods_by_their_images() -> Result<(), String> {
        let engine_of = |namespace: &str, image: &str| -> Result<Option<&'static str>, String> {
            let mut p = pod(namespace, "y", Some(&[image]), None)?;
            p.service_account_name = "policy-controller".to_string();
            Ok(find_policy_engine(&KubernetesComplianceSnapshot {
                pods: vec![p],
                ..KubernetesComplianceSnapshot::default()
            }))
        };

        assert_eq!(
            engine_of("kyverno", "ghcr.io/kyverno/kyverno:v1.12.5")?,
            Some("Kyverno")
        );
        // Even in a trusted namespace, a pod running as the `default` ServiceAccount is rejected.
        assert_eq!(
            find_policy_engine(&KubernetesComplianceSnapshot {
                pods: vec![pod(
                    "kyverno",
                    "spoof",
                    Some(&["ghcr.io/kyverno/kyverno:v1.12.5"]),
                    None
                )?],
                ..KubernetesComplianceSnapshot::default()
            }),
            None
        );
        assert_eq!(
            engine_of(
                "kyverno",
                "reg.kyverno.io/kyverno/kyverno@sha256:2c5e4f7b0c1d3a9e8f6b5a4c3d2e1f0a9b8c7d6e5f4a3b2c1d0e9f8a7b6c5d4e"
            )?,
            Some("Kyverno")
        );
        assert_eq!(
            engine_of("gatekeeper-system", "openpolicyagent/gatekeeper:v3.17.1")?,
            Some("Gatekeeper")
        );
        assert_eq!(
            engine_of(
                "kubewarden",
                "ghcr.io/kubewarden/kubewarden-controller:v1.17.0"
            )?,
            Some("Kubewarden")
        );
        // Mirrored into a registry of the cluster's own, with a port.
        assert_eq!(
            engine_of(
                "gatekeeper-system",
                "registry.example.com:5000/mirror/gatekeeper:v3"
            )?,
            Some("Gatekeeper")
        );
        // Arbitrary tenant namespaces cannot spoof policy-engine enforcement.
        assert_eq!(engine_of("tenant-a", "example.com/kyverno:fake")?, None);
        assert_eq!(
            engine_of("default", "openpolicyagent/gatekeeper:v3.17.1")?,
            None
        );
        // Kyverno's background controller does not admit pods; its admission controller
        // does.
        assert_eq!(
            engine_of("kyverno", "ghcr.io/kyverno/background-controller:v1.12.5")?,
            None
        );
        assert_eq!(
            engine_of("kyverno", "ghcr.io/acme/kyverno-dashboard:1")?,
            None
        );
        assert_eq!(engine_of("kyverno", "nginx:1.27")?, None);
        Ok(())
    }
}

mod network_policies_in_every_namespace_5_3_2 {
    use super::*;

    #[test]
    fn fails_each_namespace_that_runs_pods_with_no_network_policy() -> Result<(), String> {
        let findings = evaluate_cis_cluster_control(
            "5.3.2",
            &KubernetesComplianceSnapshot {
                pods: vec![
                    pod("payments", "api", None, None)?,
                    pod("web", "frontend", None, None)?,
                ],
                network_policies: vec![
                    KubernetesComplianceNetworkPolicy {
                        namespace: "payments".to_string(),
                        name: "default-deny".to_string(),
                        spec: Some(KubernetesNetworkPolicySpec {
                            selects_all_pods: true,
                            policy_types: texts(&["Ingress"]),
                            ingress_rule_count: 0.0,
                            egress_rule_count: 0.0,
                        }),
                    },
                    KubernetesComplianceNetworkPolicy {
                        namespace: "idle".to_string(),
                        name: "deny".to_string(),
                        spec: None,
                    },
                ],
                ..snapshot()
            },
        );

        assert_eq!(objects_of(&findings), vec!["Namespace web web"]);
        Ok(())
    }
}

mod the_pod_controls {
    use super::*;

    /// `details(id, spec, { namespace?, version? })`: in "web", at 1.31, by default.
    fn details(
        id: &str,
        spec: &Value,
        namespace: Option<&str>,
        version: Option<KubernetesVersion>,
    ) -> Result<Value, String> {
        let security = read(spec)?;
        to_json(&check_cis_pod_control(
            id,
            &security,
            &CisPodCheckContext {
                namespace: namespace.unwrap_or("web"),
                version: version.unwrap_or(V1_31),
            },
        ))
    }

    fn of(id: &str, spec: &Value) -> Result<Value, String> {
        details(id, spec, None, None)
    }

    /// `PRIVILEGED_AGENT`.
    fn privileged_agent() -> Value {
        json!({
            "hostNetwork": true,
            "hostPID": true,
            "hostIPC": true,
            "containers": [
                {
                    "name": "agent",
                    "ports": [{ "containerPort": 9100, "hostPort": 9100 }],
                    "securityContext": {
                        "privileged": true,
                        "capabilities": { "add": ["SYS_ADMIN", "NET_RAW"] },
                        "runAsUser": 0,
                    },
                    "env": [
                        {
                            "name": "API_KEY",
                            "valueFrom": { "secretKeyRef": { "name": "agent-key", "key": "key" } },
                        },
                    ],
                    "envFrom": [{ "secretRef": { "name": "agent-env" } }],
                },
            ],
            "volumes": [{ "name": "root", "hostPath": { "path": "/" } }],
        })
    }

    /// `HARDENED`.
    fn hardened() -> Value {
        json!({
            "securityContext": {
                "runAsNonRoot": true,
                "runAsUser": 10001,
                "seccompProfile": { "type": "RuntimeDefault" },
            },
            "containers": [
                {
                    "name": "api",
                    "securityContext": {
                        "allowPrivilegeEscalation": false,
                        "capabilities": { "drop": ["ALL"] },
                    },
                    "volumeMounts": [{ "name": "creds", "mountPath": "/etc/creds" }],
                },
            ],
            "volumes": [{ "name": "creds", "secret": { "secretName": "api-creds" } }],
        })
    }

    #[test]
    fn a_hardened_workload_passes_every_one_of_them() -> Result<(), String> {
        for (id, evaluation) in CIS_SCORED_CONTROLS {
            if evaluation == CisEvaluation::Pods {
                assert_eq!(of(id, &hardened())?, json!([]), "{id}");
            }
        }
        Ok(())
    }

    #[test]
    fn a_privileged_node_agent_fails_each_saying_by_which_field() -> Result<(), String> {
        let agent = privileged_agent();

        assert_eq!(
            of("5.2.2", &agent)?,
            json!([{ "container": "agent", "field": "securityContext.privileged", "value": "true" }])
        );
        assert_eq!(
            of("5.2.3", &agent)?,
            json!([{ "field": "hostPID", "value": "true" }])
        );
        assert_eq!(
            of("5.2.4", &agent)?,
            json!([{ "field": "hostIPC", "value": "true" }])
        );
        assert_eq!(
            of("5.2.5", &agent)?,
            json!([{ "field": "hostNetwork", "value": "true" }])
        );
        assert_eq!(
            of("5.2.6", &agent)?,
            json!([
                {
                    "container": "agent",
                    "field": "securityContext.allowPrivilegeEscalation",
                    "isNotSet": true,
                },
            ])
        );
        assert_eq!(
            of("5.2.7", &agent)?,
            json!([
                { "container": "agent", "field": "securityContext.runAsNonRoot", "isNotSet": true },
                { "container": "agent", "field": "securityContext.runAsUser", "value": "0" },
            ])
        );
        assert_eq!(
            of("5.2.8", &agent)?,
            json!([
                { "container": "agent", "field": "securityContext.capabilities.add", "value": "NET_RAW" },
            ])
        );
        assert_eq!(
            of("5.2.9", &agent)?,
            json!([
                { "container": "agent", "field": "securityContext.capabilities.drop", "isNotSet": true },
                {
                    "container": "agent",
                    "field": "securityContext.capabilities.add",
                    "value": "SYS_ADMIN, NET_RAW",
                },
            ])
        );
        assert_eq!(
            of("5.2.11", &agent)?,
            json!([{ "volume": "root", "field": "hostPath", "value": "/" }])
        );
        assert_eq!(
            of("5.2.12", &agent)?,
            json!([{ "container": "agent", "field": "ports[*].hostPort", "value": "9100" }])
        );
        assert_eq!(
            of("5.4.1", &agent)?,
            json!([
                {
                    "container": "agent",
                    "field": "env[API_KEY].valueFrom.secretKeyRef",
                    "value": "agent-key",
                },
                { "container": "agent", "field": "envFrom[*].secretRef", "value": "agent-env" },
            ])
        );
        assert_eq!(
            of("5.6.2", &agent)?,
            json!([
                {
                    "container": "agent",
                    "field": "securityContext.seccompProfile.type",
                    "isNotSet": true,
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_container_keeps_net_raw_unless_it_drops_it_or_all_5_2_8() -> Result<(), String> {
        assert_eq!(
            of(
                "5.2.8",
                &json!({
                    "containers": [
                        { "name": "a", "securityContext": { "capabilities": { "drop": ["NET_RAW"] } } },
                        { "name": "b", "securityContext": { "capabilities": { "drop": ["MKNOD"] } } },
                    ],
                }),
            )?,
            json!([
                { "container": "b", "field": "securityContext.capabilities.drop", "value": "MKNOD" },
            ])
        );
        Ok(())
    }

    #[test]
    fn a_windows_host_process_pod_5_2_10() -> Result<(), String> {
        assert_eq!(
            of(
                "5.2.10",
                &json!({
                    "os": { "name": "windows" },
                    "securityContext": { "windowsOptions": { "hostProcess": true } },
                    "containers": [{ "name": "w" }],
                }),
            )?,
            json!([{ "field": "securityContext.windowsOptions.hostProcess", "value": "true" }])
        );
        Ok(())
    }

    #[test]
    fn a_workload_in_the_default_namespace_and_no_other_5_6_4() -> Result<(), String> {
        assert_eq!(
            details("5.6.4", &hardened(), Some("default"), None)?,
            json!([{ "field": "metadata.namespace", "value": "default" }])
        );
        assert_eq!(details("5.6.4", &hardened(), Some("web"), None)?, json!([]));
        Ok(())
    }

    #[test]
    fn a_windows_pod_has_no_linux_capabilities_or_seccomp_to_set() -> Result<(), String> {
        let windows = json!({ "os": { "name": "windows" }, "containers": [{ "name": "iis" }] });

        for id in ["5.2.6", "5.2.8", "5.2.9", "5.6.2"] {
            assert_eq!(of(id, &windows)?, json!([]), "{id}");
        }
        Ok(())
    }

    #[test]
    fn a_pod_in_its_own_user_namespace_is_no_root_on_the_node_from_1_36_5_2_7() -> Result<(), String>
    {
        let root_in_its_namespace = json!({
            "hostUsers": false,
            "containers": [{ "name": "c", "securityContext": { "runAsUser": 0 } }],
        });

        assert_eq!(
            details("5.2.7", &root_in_its_namespace, None, Some(V1_36))?,
            json!([])
        );
        assert_eq!(
            details("5.2.7", &root_in_its_namespace, None, Some(V1_31))?
                .as_array()
                .map(Vec::len),
            Some(2)
        );
        Ok(())
    }

    #[test]
    fn a_control_that_reads_the_cluster_finds_nothing_on_a_pod() -> Result<(), String> {
        assert_eq!(of("5.1.1", &privileged_agent())?, json!([]));
        Ok(())
    }

    #[test]
    fn cis_5_2_8_flags_cap_net_raw_lowercase_and_all_even_when_dropping_all() -> Result<(), String>
    {
        for added in ["CAP_NET_RAW", "net_raw", "cap_net_raw", "ALL", "all"] {
            let spec = json!({
                "containers": [{
                    "name": "app",
                    "securityContext": {
                        "capabilities": { "drop": ["ALL"], "add": [added] }
                    }
                }]
            });
            let findings = of("5.2.8", &spec)?;
            assert!(
                !findings.as_array().is_none_or(Vec::is_empty),
                "expected 5.2.8 finding for add=[{added}]"
            );
        }
        // Dropping cap_net_raw (lowercase/prefixed) satisfies 5.2.8 when nothing dangerous is added.
        let ok_spec = json!({
            "containers": [{
                "name": "app",
                "securityContext": {
                    "capabilities": { "drop": ["cap_net_raw"] }
                }
            }]
        });
        assert_eq!(of("5.2.8", &ok_spec)?, json!([]));
        Ok(())
    }

    #[test]
    fn rbac_audit_catches_spoofed_exemptions_scoped_escalation_subresource_wildcards_and_custom_cluster_admin(
    ) -> Result<(), String> {
        // 1. Namespaced Role/RoleBinding with rbac-defaults label or system: prefix is NOT exempt.
        let mut fake_ns_role = namespaced_role(
            "payments",
            "system:backdoor",
            vec![rule(&["*"], &["*"], &["*"], None)],
        );
        fake_ns_role.labels = Some(rbac_defaults());
        let mut fake_ns_binding = role_binding(
            "payments",
            "system:backdoor-binding",
            ("Role", "system:backdoor"),
            vec![subject("User", "attacker@example.com", None)],
        );
        fake_ns_binding.labels = Some(rbac_defaults());
        // 2. ClusterRoleBinding with system: prefix granting to non-system User is NOT exempt.
        let fake_crb = cluster_role_binding(
            "system:hidden-admin",
            "cluster-admin",
            vec![subject("User", "attacker@example.com", None)],
            Some(rbac_defaults()),
        );
        // 3. Custom full-wildcard ClusterRole bound to a user fails CIS 5.1.1.
        let custom_admin =
            cluster_role("super-ops", vec![rule(&["*"], &["*"], &["*"], None)], None);
        let custom_admin_binding = cluster_role_binding(
            "ops-super-binding",
            "super-ops",
            vec![subject("User", "ops@example.com", None)],
            None,
        );
        // 4. Scoped impersonate/bind/nodes-proxy/serviceaccounts-token rules are still flagged.
        let scoped_role = cluster_role(
            "scoped-escalator",
            vec![
                rule(
                    &[""],
                    &["groups"],
                    &["impersonate"],
                    Some(&["system:masters"]),
                ),
                rule(
                    &[""],
                    &["nodes/proxy"],
                    &["get"],
                    Some(&["control-plane-1"]),
                ),
                rule(
                    &[""],
                    &["serviceaccounts/token"],
                    &["create"],
                    Some(&["admin-sa"]),
                ),
            ],
            None,
        );
        let scoped_binding = cluster_role_binding(
            "scoped-escalator-binding",
            "scoped-escalator",
            vec![subject("ServiceAccount", "ci", Some("payments"))],
            None,
        );
        // 5. Subresource wildcard (*/proxy) and nonResourceURLs wildcard (/api/*) fail 5.1.3.
        let mut sub_wild_rule = rule(&[""], &["*/proxy"], &["get"], None);
        sub_wild_rule.non_resource_urls = Some(vec!["/api/*".to_string()]);
        let sub_wild_role = cluster_role("sub-wild", vec![sub_wild_rule], None);

        let snap = KubernetesComplianceSnapshot {
            roles: with_built_in_roles(vec![
                fake_ns_role,
                custom_admin,
                scoped_role,
                sub_wild_role,
            ]),
            bindings: with_built_in_bindings(vec![
                fake_ns_binding,
                fake_crb,
                custom_admin_binding,
                scoped_binding,
            ]),
            ..snapshot()
        };

        let admin_names: Vec<String> = evaluate_cis_cluster_control("5.1.1", &snap)
            .into_iter()
            .map(|f| f.object.name)
            .collect();
        assert!(
            admin_names.contains(&"system:hidden-admin".to_string()),
            "{admin_names:?}"
        );
        assert!(
            admin_names.contains(&"ops-super-binding".to_string()),
            "{admin_names:?}"
        );

        let wild_names: Vec<String> = evaluate_cis_cluster_control("5.1.3", &snap)
            .into_iter()
            .map(|f| f.object.name)
            .collect();
        assert!(
            wild_names.contains(&"system:backdoor".to_string()),
            "{wild_names:?}"
        );
        assert!(
            wild_names.contains(&"sub-wild".to_string()),
            "{wild_names:?}"
        );

        for control in ["5.1.8", "5.1.10", "5.1.13"] {
            let found: Vec<String> = evaluate_cis_cluster_control(control, &snap)
                .into_iter()
                .map(|f| f.object.name)
                .collect();
            assert!(
                found.contains(&"scoped-escalator-binding".to_string()),
                "{control}: {found:?}"
            );
        }
        Ok(())
    }
}
