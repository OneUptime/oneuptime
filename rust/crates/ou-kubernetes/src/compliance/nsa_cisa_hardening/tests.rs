//! Node's `NsaCisaHardening.test.ts`: the NSA/CISA Kubernetes Hardening Guide, as what
//! OneUptime can read (#9875). Each of the guide's controls is answered from the pods, the
//! RBAC and NetworkPolicies the agent sends, or kube-bench's node checks (#9873); what
//! none answers is listed as not scored, never passed. A control whose source the cluster
//! has not told is not evaluated and counts neither way.

use super::*;
use crate::compliance::api_types::{
    ComplianceRequirementStatus, KubernetesComplianceFrameworkResponse,
};
use crate::compliance::catalog::get_kubernetes_compliance_controls;
use crate::compliance::framework::KubernetesComplianceFramework;
use crate::compliance::kube_bench_fixtures::{
    CONTROL_PLANE_CIS_1_12, WORKER_CIS_1_12, WORKER_EKS_1_8_0, WORKER_GKE_1_9_0,
};
use crate::compliance::node_benchmark_catalog::get_named_node_benchmark_checks;
use crate::compliance::rbac::{
    KubernetesComplianceBinding, KubernetesComplianceRole, KubernetesLabels,
};
use crate::compliance::scoring::{
    score_kubernetes_framework, score_kubernetes_frameworks, KubernetesComplianceFrameworkResult,
    KubernetesComplianceNotEvaluatedReason, KubernetesComplianceRequirementResult,
    KubernetesComplianceSetting,
};
use crate::compliance::snapshot::{
    KubernetesComplianceNamespace, KubernetesComplianceNodeBenchmarkRun, KubernetesCompliancePod,
    KubernetesCompliancePodRef, KubernetesComplianceServiceAccount,
};
use crate::compliance::summary::summarize_kubernetes_framework;
use crate::compliance::version::KubernetesVersion;
use crate::js_builtins::{math_round, trim};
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

/// `PRIVILEGED_SPEC`: a node agent - privileged on the host, mounting /var/log, as root.
fn privileged_spec() -> Value {
    json!({
        "hostPID": true,
        "hostNetwork": true,
        "containers": [
            {
                "name": "agent",
                "securityContext": { "privileged": true, "runAsUser": 0 },
            },
        ],
        "volumes": [{ "name": "logs", "hostPath": { "path": "/var/log" } }],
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

const NSA: KubernetesComplianceFramework = KubernetesComplianceFramework::NsaCisaHardening;

/// `requirementOf`: a control's result, by its requirement.
fn requirement_of<'a>(
    result: &'a KubernetesComplianceFrameworkResult,
    requirement: &str,
) -> Result<&'a KubernetesComplianceRequirementResult, String> {
    result
        .requirements
        .iter()
        .find(|each| each.requirement == requirement)
        .ok_or_else(|| format!("No requirement {requirement}"))
}

/// `statusOf`: a control's status, and why it is not evaluated.
fn status_of(
    result: &KubernetesComplianceFrameworkResult,
    requirement: &str,
) -> Result<
    (
        ComplianceRequirementStatus,
        Option<KubernetesComplianceNotEvaluatedReason>,
    ),
    String,
> {
    let row = requirement_of(result, requirement)?;
    Ok((row.status, row.not_evaluated_reason))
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
    fn every_kube_bench_check_a_control_names_is_one_the_benchmark_scores_or_marks_manual(
    ) -> Result<(), String> {
        let manual_in_generic = ["1.2.1", "4.2.4"];

        for control in &NSA_CISA_CONTROLS {
            for (family, checks) in control.node_checks.unwrap_or(&[]) {
                let named = get_named_node_benchmark_checks(*family);

                for check_id in *checks {
                    assert!(
                        named.iter().any(|each| each == check_id)
                            || manual_in_generic.contains(check_id),
                        "{} {} {check_id}",
                        control.requirement,
                        family.as_str()
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn the_catalog_holds_them_in_the_guides_order_keyed_by_their_english_titles(
    ) -> Result<(), String> {
        assert_eq!(
            get_kubernetes_compliance_controls(NSA)
                .into_iter()
                .map(|control| control.requirement)
                .collect::<Vec<_>>(),
            NSA_CISA_CONTROLS
                .iter()
                .map(|control| control.requirement.to_string())
                .collect::<Vec<_>>()
        );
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

mod scoring_the_guide {
    use super::*;

    #[test]
    fn a_hardened_workload_default_deny_policies_and_a_kube_bench_run_each_control_answered_from_its_source(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(NSA, &cluster()?, &[], &[]);

        assert_eq!(result.framework, NSA);
        assert_eq!(result.full_name, "NSA/CISA Kubernetes Hardening Guide v1.2");
        assert_eq!(result.requirements.len(), 24);
        for requirement in [
            "Non-root containers",
            "Immutable container file systems",
            "No privileged containers",
            "No host namespaces",
            "Resource limits on every container",
            "Default-deny network policies",
            "Pod security enforced",
            "Nothing granted to anonymous users",
            "etcd over TLS, with client certificates",
            "No static token authentication",
            "RBAC and Node authorization",
            "Anonymous requests refused",
        ] {
            assert_eq!(
                status_of(&result, requirement)?,
                (ComplianceRequirementStatus::Passing, None),
                "{requirement}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_node_check_fails_a_guide_control_by_the_node_said_by_the_cis_controls_number(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(NSA, &cluster()?, &[], &[]);
        let audit = requirement_of(&result, "API server audit logging")?;
        let tls = requirement_of(&result, "Control plane traffic over TLS")?;

        assert_eq!(audit.status, ComplianceRequirementStatus::Failing);
        assert_eq!(
            to_json(&audit.findings)?,
            json!([
                {
                    "object": { "kind": "Node", "namespace": "", "name": "kind-control-plane" },
                    "details": [
                        { "field": "CIS 1.2.16" },
                        { "field": "CIS 1.2.17" },
                        { "field": "CIS 1.2.18" },
                        { "field": "CIS 1.2.19" },
                    ],
                },
            ])
        );
        assert_eq!(
            to_json(&tls.findings.first().ok_or("a finding")?.details)?,
            json!([{ "field": "CIS 1.2.5" }])
        );
        assert_eq!(
            requirement_of(&result, "Kubeconfig and credential files protected")?.status,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }

    #[test]
    fn a_privileged_node_agent_fails_the_pod_controls_by_its_workload_once_each(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                pods: vec![
                    pod(
                        "payments",
                        "api-1",
                        ("Deployment", "api"),
                        Some(hardened_spec()),
                    )?,
                    pod(
                        "kube-system",
                        "agent-a",
                        ("DaemonSet", "agent"),
                        Some(privileged_spec()),
                    )?,
                    pod(
                        "kube-system",
                        "agent-b",
                        ("DaemonSet", "agent"),
                        Some(privileged_spec()),
                    )?,
                ],
                ..cluster()?
            },
            &[],
            &[],
        );

        for requirement in [
            "Non-root containers",
            "No privileged containers",
            "No host namespaces",
            "No HostPath volumes",
            "Immutable container file systems",
            "Resource limits on every container",
        ] {
            let row = requirement_of(&result, requirement)?;

            assert_eq!(
                (
                    row.status,
                    row.failing_count,
                    row.findings.first().and_then(|finding| finding.pod_count),
                ),
                (ComplianceRequirementStatus::Failing, 1, Some(2)),
                "{requirement}"
            );
        }
        assert_eq!(result.workloads_evaluated, 2);
        assert_eq!(result.workloads_passing, 1);
        Ok(())
    }

    #[test]
    fn its_score_is_the_share_of_the_evaluated_controls_that_pass() -> Result<(), String> {
        let result = score_kubernetes_framework(NSA, &cluster()?, &[], &[]);
        let evaluated: Vec<&KubernetesComplianceRequirementResult> = result
            .requirements
            .iter()
            .filter(|row| {
                row.status == ComplianceRequirementStatus::Passing
                    || row.status == ComplianceRequirementStatus::Failing
            })
            .collect();
        let passing = evaluated
            .iter()
            .filter(|row| row.status == ComplianceRequirementStatus::Passing)
            .count();

        assert!(!evaluated.is_empty());
        assert_eq!(
            result.score,
            Some(math_round(passing as f64 / evaluated.len() as f64 * 100.0))
        );
        Ok(())
    }
}

mod what_the_guide_cannot_be_scored_on_yet_and_says_so {
    use super::*;

    #[test]
    fn without_kube_bench_its_node_controls_wait_for_it_and_count_neither_way() -> Result<(), String>
    {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                node_benchmarks: Some(Vec::new()),
                ..cluster()?
            },
            &[],
            &[],
        );

        for requirement in [
            "etcd over TLS, with client certificates",
            "API server audit logging",
            "Anonymous requests refused",
        ] {
            assert_eq!(
                status_of(&result, requirement)?,
                (
                    ComplianceRequirementStatus::NotEvaluated,
                    Some(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotRun),
                ),
                "{requirement}"
            );
        }
        // The pod and policy controls are scored all the same.
        assert_eq!(
            status_of(&result, "Default-deny network policies")?.0,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }

    #[test]
    fn on_eks_what_only_the_control_plane_answers_is_the_providers_with_or_without_kube_bench(
    ) -> Result<(), String> {
        for node_benchmarks in [Vec::new(), vec![node_run("ip-10-0-1-5", WORKER_EKS_1_8_0)?]] {
            let runs = node_benchmarks.len();
            let result = score_kubernetes_framework(
                NSA,
                &KubernetesComplianceSnapshot {
                    provider: Some("EKS".to_string()),
                    node_benchmarks: Some(node_benchmarks),
                    ..cluster()?
                },
                &[],
                &[],
            );

            assert_eq!(
                status_of(&result, "etcd over TLS, with client certificates")?,
                (
                    ComplianceRequirementStatus::NotEvaluated,
                    Some(KubernetesComplianceNotEvaluatedReason::ManagedControlPlane),
                ),
                "{runs} runs"
            );
            assert_eq!(
                status_of(&result, "API server audit logging")?.1,
                Some(KubernetesComplianceNotEvaluatedReason::ManagedControlPlane),
                "{runs} runs"
            );
        }
        Ok(())
    }

    #[test]
    fn on_eks_with_kube_bench_the_kubelets_controls_are_scored_from_eks_own_benchmark(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                provider: Some("EKS".to_string()),
                node_benchmarks: Some(vec![node_run("ip-10-0-1-5", WORKER_EKS_1_8_0)?]),
                ..cluster()?
            },
            &[],
            &[],
        );
        let anonymous = requirement_of(&result, "Anonymous requests refused")?;

        // EKS 3.2.4: the read-only port is open on kind's kubelet.
        assert_eq!(anonymous.status, ComplianceRequirementStatus::Failing);
        assert_eq!(
            to_json(&anonymous.findings.first().ok_or("a finding")?.details)?,
            json!([{ "field": "EKS 3.2.4" }])
        );
        assert_eq!(
            status_of(&result, "RBAC and Node authorization")?.0,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }

    #[test]
    fn on_gke_whose_benchmark_reads_only_the_kubelets_files_the_kubelets_settings_are_the_providers(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                provider: Some("GKE".to_string()),
                node_benchmarks: Some(vec![node_run("gke-node-1", WORKER_GKE_1_9_0)?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            status_of(&result, "Anonymous requests refused")?.1,
            Some(KubernetesComplianceNotEvaluatedReason::ManagedControlPlane)
        );
        assert_eq!(
            status_of(&result, "Kubeconfig and credential files protected")?.0,
            ComplianceRequirementStatus::Failing
        );
        Ok(())
    }

    #[test]
    fn a_self_managed_cluster_kube_bench_read_no_control_plane_node_of_its_control_plane_controls_wait(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                node_benchmarks: Some(vec![node_run("kind-worker", WORKER_CIS_1_12)?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            status_of(&result, "API server audit logging")?,
            (
                ComplianceRequirementStatus::NotEvaluated,
                Some(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotChecked),
            )
        );
        // The kubelet's are read on the worker.
        assert_eq!(
            status_of(&result, "Anonymous requests refused")?.0,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }

    #[test]
    fn a_control_only_checks_its_benchmark_marks_manual_answer_waits_for_a_person(
    ) -> Result<(), String> {
        let message = json!({
            "oneuptimeNodeBenchmark": 1,
            "benchmark": "cis-1.12",
            "targets": "node",
            "pass": "4.2.2",
            "fail": "",
            "warn": "",
            "manual": "4.2.1 4.2.4",
        })
        .to_string();
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                node_benchmarks: Some(vec![node_run("kind-worker", &message)?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            status_of(&result, "Anonymous requests refused")?.1,
            Some(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkManual)
        );
        Ok(())
    }

    #[test]
    fn an_agent_that_sends_no_rbac_the_rbac_and_network_policy_controls_wait_for_it(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                has_policy_objects: false,
                roles: Vec::new(),
                ..cluster()?
            },
            &[],
            &[],
        );

        for requirement in [
            "cluster-admin bound only where needed",
            "No wildcards in roles",
            "Least access to Secrets",
            "Nothing granted to anonymous users",
            "Default-deny network policies",
            "Service account tokens mounted only where needed",
        ] {
            assert_eq!(
                status_of(&result, requirement)?.1,
                Some(KubernetesComplianceNotEvaluatedReason::PolicyObjectsNotRead),
                "{requirement}"
            );
        }
        Ok(())
    }

    #[test]
    fn pods_stored_before_their_limits_were_read_are_not_counted_as_having_none(
    ) -> Result<(), String> {
        let mut old_block = read(&hardened_spec())?;
        old_block.resources_read = None;
        for container in &mut old_block.containers {
            container.limits = None;
        }

        let result = score_kubernetes_framework(
            NSA,
            &KubernetesComplianceSnapshot {
                pods: vec![KubernetesCompliancePod {
                    security: Some(old_block),
                    ..pod("payments", "api-1", ("Deployment", "api"), None)?
                }],
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            status_of(&result, "Resource limits on every container")?,
            (
                ComplianceRequirementStatus::NotEvaluated,
                Some(KubernetesComplianceNotEvaluatedReason::PodsNotRead),
            )
        );
        // Every other pod control reads the old block as it always has.
        assert_eq!(
            status_of(&result, "No privileged containers")?.0,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }
}

mod the_guide_on_the_projects_page_with_no_special_case {
    use super::*;

    #[test]
    fn every_cluster_is_scored_against_it_with_the_others_and_its_summary_is_the_others_shape(
    ) -> Result<(), String> {
        let results = score_kubernetes_frameworks(&cluster()?, &[], &[]);
        let guide = results
            .iter()
            .find(|result| result.framework == NSA)
            .ok_or("the guide is scored")?;

        let summary = summarize_kubernetes_framework(&KubernetesComplianceFrameworkResponse {
            result: guide.clone(),
            turned_off: Vec::new(),
            acceptances: Some(Vec::new()),
        });

        assert_eq!(summary.framework, "NSA/CISA Hardening");
        assert_eq!(
            summary.full_name,
            "NSA/CISA Kubernetes Hardening Guide v1.2"
        );
        assert!(summary.controls_evaluated > 0);
        assert_eq!(
            summary
                .failing_controls
                .iter()
                .map(|control| control.requirement.as_str())
                .collect::<Vec<_>>(),
            vec!["Control plane traffic over TLS", "API server audit logging"]
        );
        Ok(())
    }

    #[test]
    fn turning_the_guide_off_for_the_cluster_leaves_the_other_frameworks_as_they_were(
    ) -> Result<(), String> {
        let results = score_kubernetes_frameworks(
            &cluster()?,
            &[KubernetesComplianceSetting {
                framework: NSA,
                requirement: String::new(),
                namespace: String::new(),
                is_enabled: false,
            }],
            &[],
        );

        assert_eq!(
            results
                .iter()
                .map(|result| (result.framework, result.is_turned_off))
                .collect::<Vec<_>>(),
            vec![
                (KubernetesComplianceFramework::PssBaseline, false),
                (KubernetesComplianceFramework::PssRestricted, false),
                (KubernetesComplianceFramework::CisKubernetes, false),
                (NSA, true),
            ]
        );
        Ok(())
    }

    #[test]
    fn nsa_cisa_enums_round_trip_and_const_not_scored_helper_works() {
        for section in NsaCisaSection::ALL {
            assert_eq!(NsaCisaSection::parse(section.as_str()), Some(section));
            assert!(!nsa_cisa_section_words(section).is_empty());
        }
        assert_eq!(NsaCisaSection::parse("Unknown"), None);

        for source in [
            NsaCisaSource::Pods,
            NsaCisaSource::PolicyObjects,
            NsaCisaSource::Namespaces,
            NsaCisaSource::Nodes,
        ] {
            assert_eq!(NsaCisaSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(NsaCisaSource::parse("Unknown"), None);

        for reason in [
            NsaCisaNotScoredReason::OutsideKubernetes,
            NsaCisaNotScoredReason::ControlPlane,
            NsaCisaNotScoredReason::NotReadYet,
            NsaCisaNotScoredReason::Manual,
        ] {
            assert_eq!(NsaCisaNotScoredReason::parse(reason.as_str()), Some(reason));
            assert!(!nsa_cisa_not_scored_reason_words(reason).is_empty());
        }
        assert_eq!(NsaCisaNotScoredReason::parse("Unknown"), None);

        let entry = not_scored(
            "Sample",
            NsaCisaSection::Upgrades,
            NsaCisaNotScoredReason::Manual,
        );
        assert_eq!(entry.title, "Sample");
    }
}
