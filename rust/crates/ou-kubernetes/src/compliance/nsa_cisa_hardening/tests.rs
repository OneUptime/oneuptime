//! The cases of Node's `NsaCisaHardening.test.ts` that need only the guide, the CIS
//! benchmark, the Pod Security Standards and the types they read (#9875): its controls,
//! each mapped to the one source that answers it, what it does not score and why, and
//! its own checks. The cases that score the guide (`scoreKubernetesFramework`), read the
//! node benchmark's catalog or the catalog, or summarize it, are ported with those
//! modules.

use super::*;
use crate::compliance::kube_bench_fixtures::{CONTROL_PLANE_CIS_1_12, WORKER_CIS_1_12};
use crate::compliance::rbac::{
    KubernetesComplianceBinding, KubernetesComplianceRole, KubernetesLabels,
};
use crate::compliance::snapshot::{
    KubernetesComplianceNamespace, KubernetesComplianceNodeBenchmarkRun, KubernetesCompliancePod,
    KubernetesCompliancePodRef, KubernetesComplianceServiceAccount,
};
use crate::compliance::version::KubernetesVersion;
use crate::js_builtins::trim;
use crate::node_benchmark::{read_node_benchmark_message, KubernetesNodeBenchmarkBlock};
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use crate::policy_objects::{
    KubernetesNetworkPolicySpec, KubernetesRoleBindingSpec, KubernetesRoleRef, KubernetesRoleSpec,
    KubernetesServiceAccountSpec, KubernetesSubject,
};
use serde_json::{json, Map, Value};

/// `readPodSecurity(spec)`, as the scoring reads the stored block back.
fn read(spec: &Value) -> Result<PodSecurity, String> {
    to_pod_security(&read_pod_security(&Plain::from_json(spec), &Map::new()))
        .ok_or_else(|| format!("the block of {spec} does not read back"))
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn labels(pairs: &[(&str, &str)]) -> KubernetesLabels {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

/// `HARDENED_SPEC`: what the guide asks of a pod, all of it.
fn hardened_spec() -> Value {
    json!({
        "automountServiceAccountToken": false,
        "securityContext": {
            "runAsNonRoot": true,
            "runAsUser": 10001,
            "seccompProfile": { "type": "RuntimeDefault" },
        },
        "containers": [
            {
                "name": "api",
                "image": "ghcr.io/acme/api:1",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "readOnlyRootFilesystem": true,
                    "capabilities": { "drop": ["ALL"] },
                },
                "resources": { "limits": { "cpu": "500m", "memory": "256Mi" } },
            },
        ],
    })
}

/// `pod(namespace, name, workload, spec)`.
fn pod(
    namespace: &str,
    name: &str,
    workload: (&str, &str),
    spec: Option<Value>,
) -> Result<KubernetesCompliancePod, String> {
    Ok(KubernetesCompliancePod {
        namespace: namespace.to_string(),
        name: name.to_string(),
        workload: KubernetesComplianceObject {
            kind: workload.0.to_string(),
            namespace: namespace.to_string(),
            name: workload.1.to_string(),
        },
        service_account_name: "default".to_string(),
        security: spec.as_ref().map(read).transpose()?,
        images: vec!["ghcr.io/acme/app:1".to_string()],
        agent_component: None,
    })
}

/// `nodeRun(node, message)`: what kube-bench wrote on a node, as the ingest keeps it.
fn node_run(node: &str, message: &str) -> Result<KubernetesComplianceNodeBenchmarkRun, String> {
    let result = read_node_benchmark_message(message, Some("2026-11-19T22:41:07Z"))
        .and_then(|block| KubernetesNodeBenchmarkBlock::from_stored(&block))
        .ok_or("The fixture was refused")?;
    Ok(KubernetesComplianceNodeBenchmarkRun {
        node: node.to_string(),
        pod: KubernetesCompliancePodRef {
            namespace: "oneuptime-agent".to_string(),
            name: node.to_string(),
        },
        result,
    })
}

fn network_policy(
    namespace: &str,
    name: &str,
    selects_all_pods: bool,
    policy_types: &[&str],
    ingress_rule_count: f64,
    egress_rule_count: f64,
) -> KubernetesComplianceNetworkPolicy {
    KubernetesComplianceNetworkPolicy {
        namespace: namespace.to_string(),
        name: name.to_string(),
        spec: Some(KubernetesNetworkPolicySpec {
            selects_all_pods,
            policy_types: policy_types
                .iter()
                .map(|each| (*each).to_string())
                .collect(),
            ingress_rule_count,
            egress_rule_count,
        }),
    }
}

/// `DEFAULT_DENY`: a default-deny policy both ways in payments, and one that lets the
/// web in.
fn default_deny() -> Vec<KubernetesComplianceNetworkPolicy> {
    vec![
        network_policy(
            "payments",
            "default-deny",
            true,
            &["Ingress", "Egress"],
            0.0,
            0.0,
        ),
        network_policy("payments", "allow-web", false, &["Ingress"], 1.0, 0.0),
    ]
}

/// `cluster()`: a 1.33 cluster running one hardened workload in a restricted namespace,
/// with default-deny policies and a kube-bench run on each of its two nodes.
fn cluster() -> Result<KubernetesComplianceSnapshot, String> {
    Ok(KubernetesComplianceSnapshot {
        version: KubernetesVersion::one(33),
        provider: None,
        pods: vec![pod(
            "payments",
            "api-1",
            ("Deployment", "api"),
            Some(hardened_spec()),
        )?],
        namespaces: vec![KubernetesComplianceNamespace {
            name: "payments".to_string(),
            labels: labels(&[("pod-security.kubernetes.io/enforce", "restricted")]),
        }],
        roles: vec![KubernetesComplianceRole {
            name: "view".to_string(),
            labels: Some(labels(&[("kubernetes.io/bootstrapping", "rbac-defaults")])),
            kind: "ClusterRole".to_string(),
            namespace: String::new(),
            spec: KubernetesRoleSpec::default(),
        }],
        bindings: Vec::new(),
        service_accounts: vec![KubernetesComplianceServiceAccount {
            namespace: "payments".to_string(),
            name: "default".to_string(),
            spec: KubernetesServiceAccountSpec {
                automount_service_account_token: Some(false),
            },
        }],
        network_policies: default_deny(),
        has_policy_objects: true,
        node_benchmarks: Some(vec![
            node_run("kind-control-plane", CONTROL_PLANE_CIS_1_12)?,
            node_run("kind-worker", WORKER_CIS_1_12)?,
        ]),
        ..KubernetesComplianceSnapshot::default()
    })
}

mod the_guides_controls_mapped_to_what_one_uptime_reads {
    use super::*;

    #[test]
    fn each_control_names_the_guides_section_and_the_one_source_that_answers_it(
    ) -> Result<(), String> {
        assert_eq!(NSA_CISA_CONTROLS.len(), 24);

        for control in &NSA_CISA_CONTROLS {
            assert!(!nsa_cisa_section_words(control.section).is_empty());
            assert!(
                !control.requirement.is_empty() && trim(control.requirement) == control.requirement,
                "{}",
                control.requirement
            );

            match control.source {
                NsaCisaSource::Pods => {
                    assert!(control.check_pod.is_some(), "{}", control.requirement);
                }
                NsaCisaSource::Nodes => {
                    assert!(
                        control
                            .node_checks_of(NodeBenchmarkFamily::Cis)
                            .is_some_and(|checks| !checks.is_empty()),
                        "{}",
                        control.requirement
                    );
                }
                NsaCisaSource::PolicyObjects | NsaCisaSource::Namespaces => {
                    assert!(control.evaluate.is_some(), "{}", control.requirement);
                }
            }
        }
        Ok(())
    }

    #[test]
    fn what_no_source_answers_is_listed_with_why_never_passed() -> Result<(), String> {
        assert!(NSA_CISA_NOT_SCORED.len() >= 10);

        for item in &NSA_CISA_NOT_SCORED {
            assert!(!nsa_cisa_section_words(item.section).is_empty());
            assert!(
                nsa_cisa_not_scored_reason_words(item.reason).ends_with('.'),
                "{}",
                item.title
            );
        }

        let titles: Vec<&str> = NSA_CISA_NOT_SCORED.iter().map(|item| item.title).collect();

        assert!(titles.contains(&"Secrets encrypted at rest"));
        assert!(titles.contains(&"Container images scanned for vulnerabilities"));
        assert!(titles.contains(&"LimitRanges and ResourceQuotas in every namespace"));
        Ok(())
    }
}

mod the_guides_own_checks {
    use super::*;

    #[test]
    fn immutable_container_file_systems_every_containers_root_file_system_read_only(
    ) -> Result<(), String> {
        let security = read(&json!({
            "initContainers": [{ "name": "migrate" }],
            "containers": [
                { "name": "api", "securityContext": { "readOnlyRootFilesystem": true } },
                { "name": "worker", "securityContext": { "readOnlyRootFilesystem": false } },
            ],
        }))?;

        // The block lists a pod's containers, then its init containers.
        assert_eq!(
            to_json(&get_writable_root_filesystem_details(&security))?,
            json!([
                {
                    "container": "worker",
                    "field": "securityContext.readOnlyRootFilesystem",
                    "value": "false",
                },
                {
                    "container": "migrate",
                    "field": "securityContext.readOnlyRootFilesystem",
                    "isNotSet": true,
                },
            ])
        );
        // Windows containers have no such setting.
        assert_eq!(
            get_writable_root_filesystem_details(&read(&json!({
                "os": { "name": "windows" },
                "containers": [{ "name": "iis" }],
            }))?),
            Vec::new()
        );
        Ok(())
    }

    #[test]
    fn resource_limits_cpu_and_memory_capped_on_every_container_a_limit_ranges_defaults_included(
    ) -> Result<(), String> {
        let security = read(&json!({
            "containers": [
                { "name": "api", "resources": { "limits": { "cpu": "1", "memory": "1Gi" } } },
                { "name": "cache", "resources": { "limits": { "memory": "512Mi" } } },
                { "name": "sidecar", "resources": { "requests": { "cpu": "10m" } } },
            ],
        }))?;

        assert_eq!(security.resources_read, Some(true));
        assert_eq!(
            to_json(&get_missing_limit_details(&security))?,
            json!([
                { "container": "cache", "field": "resources.limits.cpu", "isNotSet": true },
                { "container": "sidecar", "field": "resources.limits.cpu", "isNotSet": true },
                { "container": "sidecar", "field": "resources.limits.memory", "isNotSet": true },
            ])
        );
        Ok(())
    }

    #[test]
    fn default_deny_network_policies_both_ways_in_every_namespace_that_runs_pods(
    ) -> Result<(), String> {
        let mut network_policies = default_deny();
        network_policies.extend([
            // Ingress only: Egress is still open.
            network_policy("web", "deny-ingress", true, &["Ingress"], 0.0, 0.0),
            // Names no types, so Kubernetes reads it as Ingress: it denies traffic in.
            network_policy("jobs", "deny-all", true, &[], 0.0, 0.0),
            // Selects every pod but allows traffic in: no default deny.
            network_policy(
                "batch",
                "allow-everything",
                true,
                &["Ingress", "Egress"],
                1.0,
                1.0,
            ),
        ]);
        let snapshot = KubernetesComplianceSnapshot {
            pods: vec![
                pod(
                    "payments",
                    "api-1",
                    ("Deployment", "api"),
                    Some(hardened_spec()),
                )?,
                pod(
                    "web",
                    "nginx-1",
                    ("Deployment", "nginx"),
                    Some(hardened_spec()),
                )?,
                pod(
                    "jobs",
                    "worker-1",
                    ("Deployment", "worker"),
                    Some(hardened_spec()),
                )?,
                pod(
                    "batch",
                    "etl-1",
                    ("Deployment", "etl"),
                    Some(hardened_spec()),
                )?,
            ],
            network_policies,
            ..KubernetesComplianceSnapshot::default()
        };

        assert_eq!(
            to_json(&get_default_deny_findings(&snapshot))?,
            json!([
                {
                    "object": { "kind": "Namespace", "namespace": "batch", "name": "batch" },
                    "details": [
                        {
                            "field": "NetworkPolicy podSelector: {} policyTypes: [Ingress]",
                            "isNotSet": true,
                        },
                        {
                            "field": "NetworkPolicy podSelector: {} policyTypes: [Egress]",
                            "isNotSet": true,
                        },
                    ],
                },
                {
                    "object": { "kind": "Namespace", "namespace": "jobs", "name": "jobs" },
                    "details": [
                        {
                            "field": "NetworkPolicy podSelector: {} policyTypes: [Egress]",
                            "isNotSet": true,
                        },
                    ],
                },
                {
                    "object": { "kind": "Namespace", "namespace": "web", "name": "web" },
                    "details": [
                        {
                            "field": "NetworkPolicy podSelector: {} policyTypes: [Egress]",
                            "isNotSet": true,
                        },
                    ],
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn nothing_granted_to_anonymous_users_kubernetes_own_discovery_bindings_aside(
    ) -> Result<(), String> {
        let binding = |kind: &str,
                       namespace: &str,
                       name: &str,
                       binding_labels: KubernetesLabels,
                       role_ref: (&str, &str),
                       subject: (&str, &str)| KubernetesComplianceBinding {
            name: name.to_string(),
            labels: Some(binding_labels),
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            spec: KubernetesRoleBindingSpec {
                role_ref: KubernetesRoleRef {
                    kind: role_ref.0.to_string(),
                    name: role_ref.1.to_string(),
                },
                subjects: vec![KubernetesSubject {
                    kind: subject.0.to_string(),
                    name: subject.1.to_string(),
                    namespace: None,
                }],
            },
        };
        let findings = get_anonymous_binding_findings(&KubernetesComplianceSnapshot {
            bindings: vec![
                binding(
                    "ClusterRoleBinding",
                    "",
                    "public-dashboards",
                    KubernetesLabels::new(),
                    ("ClusterRole", "view"),
                    ("Group", "system:unauthenticated"),
                ),
                binding(
                    "ClusterRoleBinding",
                    "",
                    "system:public-info-viewer",
                    labels(&[("kubernetes.io/bootstrapping", "rbac-defaults")]),
                    ("ClusterRole", "system:public-info-viewer"),
                    ("Group", "system:unauthenticated"),
                ),
                binding(
                    "RoleBinding",
                    "payments",
                    "deployers",
                    KubernetesLabels::new(),
                    ("Role", "deployer"),
                    ("User", "jane@example.com"),
                ),
            ],
            ..cluster()?
        });

        assert_eq!(
            to_json(&findings)?,
            json!([
                {
                    "object": {
                        "kind": "ClusterRoleBinding",
                        "namespace": "",
                        "name": "public-dashboards",
                    },
                    "details": [
                        { "field": "roleRef", "value": "ClusterRole view" },
                        { "field": "subjects", "value": "Group system:unauthenticated" },
                    ],
                },
            ])
        );
        Ok(())
    }
}
