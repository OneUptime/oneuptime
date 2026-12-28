//! Node's `KubernetesComplianceScoring.test.ts`: a cluster scored against the Pod Security
//! Standards and the CIS Kubernetes Benchmark (#9627) - what fails, by workload; what is
//! turned off for the cluster or for a namespace; what cannot be evaluated yet, and why.

use super::*;
use crate::compliance::rbac::KubernetesComplianceRole;
use crate::compliance::snapshot::{
    KubernetesComplianceNamespace, KubernetesComplianceServiceAccount,
};
use crate::compliance::version::KubernetesVersion;
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use crate::policy_objects::{
    KubernetesPolicyRule, KubernetesRoleSpec, KubernetesServiceAccountSpec,
};
use serde_json::{json, Map, Value};

const BASELINE: KubernetesComplianceFramework = KubernetesComplianceFramework::PssBaseline;
const RESTRICTED: KubernetesComplianceFramework = KubernetesComplianceFramework::PssRestricted;
const CIS: KubernetesComplianceFramework = KubernetesComplianceFramework::CisKubernetes;

/// `HARDENED_SPEC`.
fn hardened_spec() -> Value {
    json!({
        "securityContext": {
            "runAsNonRoot": true,
            "seccompProfile": { "type": "RuntimeDefault" },
        },
        "automountServiceAccountToken": false,
        "containers": [
            {
                "name": "api",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": { "drop": ["ALL"] },
                },
            },
        ],
    })
}

/// `PRIVILEGED_SPEC`.
fn privileged_spec() -> Value {
    json!({
        "hostNetwork": true,
        "containers": [{ "name": "proxy", "securityContext": { "privileged": true } }],
        "volumes": [{ "name": "modules", "hostPath": { "path": "/lib/modules" } }],
    })
}

/// `readPodSecurity(spec)`, as the scoring reads the stored block back.
fn read(spec: &Value) -> Result<PodSecurity, String> {
    to_pod_security(&read_pod_security(&Plain::from_json(spec), &Map::new()))
        .ok_or_else(|| format!("the block of {spec} does not read back"))
}

/// `pod(namespace, name, workload, spec)`: a pod of a workload; `None` for one stored
/// before its security fields were kept.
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

fn namespace(name: &str, labels: &[(&str, &str)]) -> KubernetesComplianceNamespace {
    KubernetesComplianceNamespace {
        name: name.to_string(),
        labels: labels
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect(),
    }
}

/// `cluster()`: a cluster running a hardened API, two kube-proxy pods and an nginx.
fn cluster() -> Result<KubernetesComplianceSnapshot, String> {
    Ok(KubernetesComplianceSnapshot {
        version: KubernetesVersion::one(31),
        provider: None,
        pods: vec![
            pod(
                "payments",
                "api-7d9f8-abcde",
                ("Deployment", "api"),
                Some(hardened_spec()),
            )?,
            pod(
                "payments",
                "api-7d9f8-fghij",
                ("Deployment", "api"),
                Some(hardened_spec()),
            )?,
            pod(
                "kube-system",
                "kube-proxy-x1",
                ("DaemonSet", "kube-proxy"),
                Some(privileged_spec()),
            )?,
            pod(
                "kube-system",
                "kube-proxy-x2",
                ("DaemonSet", "kube-proxy"),
                Some(privileged_spec()),
            )?,
            pod(
                "web",
                "nginx",
                ("Pod", "nginx"),
                Some(json!({ "containers": [{ "name": "nginx", "image": "nginx:1.27" }] })),
            )?,
        ],
        namespaces: vec![
            namespace(
                "payments",
                &[("pod-security.kubernetes.io/enforce", "restricted")],
            ),
            namespace("kube-system", &[]),
            namespace("web", &[]),
        ],
        roles: Vec::new(),
        bindings: Vec::new(),
        service_accounts: Vec::new(),
        network_policies: Vec::new(),
        has_policy_objects: true,
        ..KubernetesComplianceSnapshot::default()
    })
}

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

/// `off(framework, requirement = "", namespace = "")`: a setting that turns it off.
fn off(
    framework: KubernetesComplianceFramework,
    requirement: &str,
    namespace: &str,
) -> KubernetesComplianceSetting {
    KubernetesComplianceSetting {
        framework,
        requirement: requirement.to_string(),
        namespace: namespace.to_string(),
        is_enabled: false,
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

const PRIVILEGED_CONTAINERS: &str = "Privileged Containers";
const HOST_NAMESPACES: &str = "Host Namespaces";

mod scoring_pod_security_standards_baseline {
    use super::*;

    #[test]
    fn fails_a_control_by_the_workload_that_runs_the_pods_counting_its_pods_once_each(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(BASELINE, &cluster()?, &[], &[]);
        let privileged =
            requirement_of(&result, PodSecurityControl::PrivilegedContainers.as_str())?;

        assert_eq!(privileged.status, ComplianceRequirementStatus::Failing);
        assert_eq!(privileged.failing_count, 1);
        assert_eq!(
            to_json(&privileged.findings)?,
            json!([
                {
                    "object": { "kind": "DaemonSet", "namespace": "kube-system", "name": "kube-proxy" },
                    "details": [
                        { "container": "proxy", "field": "securityContext.privileged", "value": "true" },
                    ],
                    "podCount": 2,
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn scores_the_share_of_controls_that_pass_and_counts_workloads_that_meet_the_level(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(BASELINE, &cluster()?, &[], &[]);

        // Host Namespaces, Privileged Containers and HostPath Volumes fail; 1.31 has no Host
        // Probes control.
        assert_eq!(result.requirements.len(), 11);
        assert_eq!(
            result
                .requirements
                .iter()
                .filter(|each| each.status == ComplianceRequirementStatus::Failing)
                .map(|each| each.requirement.as_str())
                .collect::<Vec<_>>(),
            vec![
                PodSecurityControl::HostNamespaces.as_str(),
                PodSecurityControl::PrivilegedContainers.as_str(),
                PodSecurityControl::HostPathVolumes.as_str(),
            ]
        );
        assert_eq!(result.score, Some(math_round(8.0 / 11.0 * 100.0)));
        assert_eq!(result.workloads_evaluated, 3);
        assert_eq!(result.workloads_passing, 2);
        assert_eq!(
            to_json(&result.failing_by_namespace)?,
            json!({ "kube-system": 1 })
        );
        assert_eq!(result.full_name, "Pod Security Standards: Baseline");
        Ok(())
    }

    #[test]
    fn scores_against_the_standard_of_the_clusters_version_1_34_adds_host_probes_lifecycle_hooks(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                version: KubernetesVersion::one(34),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(result.requirements.len(), 12);
        assert_eq!(
            requirement_of(&result, PodSecurityControl::HostProbes.as_str())?.status,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }
}

mod what_is_turned_off {
    use super::*;

    #[test]
    fn a_control_turned_off_for_the_cluster_reads_turned_off_and_counts_neither_way(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[off(BASELINE, PRIVILEGED_CONTAINERS, "")],
            &[],
        );

        assert_eq!(
            to_json(requirement_of(&result, PRIVILEGED_CONTAINERS)?)?,
            json!({
                "requirement": PRIVILEGED_CONTAINERS,
                "title": "Privileged Containers",
                "status": "Turned off",
                "failingCount": 0,
                "findings": [],
                "turnedOffNamespaces": [],
            })
        );
        assert_eq!(result.turned_off_requirements, vec![PRIVILEGED_CONTAINERS]);
        assert_eq!(result.score, Some(math_round(8.0 / 10.0 * 100.0)));
        Ok(())
    }

    #[test]
    fn a_framework_turned_off_for_a_namespace_leaves_everything_of_that_namespace_out_as_pod_security_admission_exempts_one(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[off(BASELINE, "", "kube-system")],
            &[],
        );

        assert_eq!(result.turned_off_namespaces, vec!["kube-system"]);
        assert_eq!(result.score, Some(100.0));
        assert_eq!(result.workloads_evaluated, 2);
        assert_eq!(to_json(&result.failing_by_namespace)?, json!({}));
        Ok(())
    }

    #[test]
    fn a_control_turned_off_for_a_namespace_leaves_that_namespace_out_of_it_alone(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[off(BASELINE, PRIVILEGED_CONTAINERS, "kube-system")],
            &[],
        );
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(privileged.status, ComplianceRequirementStatus::Passing);
        assert_eq!(privileged.turned_off_namespaces, vec!["kube-system"]);
        assert_eq!(
            requirement_of(&result, HOST_NAMESPACES)?.status,
            ComplianceRequirementStatus::Failing
        );
        Ok(())
    }

    #[test]
    fn a_framework_turned_off_for_the_cluster_says_so_and_another_framework_is_not_touched(
    ) -> Result<(), String> {
        let results = score_kubernetes_frameworks(&cluster()?, &[off(RESTRICTED, "", "")], &[]);

        assert_eq!(
            results
                .iter()
                .map(|result| (result.framework, result.is_turned_off))
                .collect::<Vec<_>>(),
            vec![
                (BASELINE, false),
                (RESTRICTED, true),
                (CIS, false),
                (KubernetesComplianceFramework::NsaCisaHardening, false),
            ]
        );
        Ok(())
    }

    #[test]
    fn the_last_setting_for_a_thing_wins_turned_off_then_on_again() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[
                off(BASELINE, PRIVILEGED_CONTAINERS, ""),
                KubernetesComplianceSetting {
                    framework: BASELINE,
                    requirement: PRIVILEGED_CONTAINERS.to_string(),
                    namespace: String::new(),
                    is_enabled: true,
                },
            ],
            &[],
        );

        assert_eq!(
            requirement_of(&result, PRIVILEGED_CONTAINERS)?.status,
            ComplianceRequirementStatus::Failing
        );
        assert_eq!(result.turned_off_requirements, Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn a_setting_of_another_framework_changes_nothing_here() -> Result<(), String> {
        assert_eq!(
            score_kubernetes_framework(BASELINE, &cluster()?, &[off(CIS, "5.2.2", "")], &[]),
            score_kubernetes_framework(BASELINE, &cluster()?, &[], &[])
        );
        Ok(())
    }
}

mod what_cannot_be_evaluated_yet {
    use super::*;

    #[test]
    fn a_cluster_whose_agent_reported_no_pod_every_pod_control_says_so_and_there_is_no_score(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(result.score, None);
        for requirement in &result.requirements {
            assert_eq!(
                requirement.status,
                ComplianceRequirementStatus::NotEvaluated,
                "{}",
                requirement.requirement
            );
            assert_eq!(
                requirement.not_evaluated_reason,
                Some(KubernetesComplianceNotEvaluatedReason::NoPods),
                "{}",
                requirement.requirement
            );
        }
        Ok(())
    }

    #[test]
    fn pods_stored_before_their_security_fields_were_kept_are_counted_and_read_at_the_next_pull(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            RESTRICTED,
            &KubernetesComplianceSnapshot {
                pods: vec![pod("web", "old", ("Pod", "old"), None)?],
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(result.pods_not_read, 1);
        assert_eq!(result.score, None);
        assert_eq!(
            result
                .requirements
                .first()
                .ok_or("a requirement")?
                .not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::PodsNotRead)
        );
        Ok(())
    }

    #[test]
    fn a_cluster_partly_read_scores_the_pods_that_were_and_says_how_many_were_not(
    ) -> Result<(), String> {
        let base = cluster()?;
        let mut pods = base.pods.clone();
        pods.push(pod("web", "old", ("Pod", "old"), None)?);
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot { pods, ..cluster()? },
            &[],
            &[],
        );

        assert_eq!(result.pods_not_read, 1);
        assert_eq!(result.workloads_evaluated, 3);
        Ok(())
    }

    #[test]
    fn every_namespace_that_runs_pods_turned_off_nothing_is_in_scope() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[
                off(BASELINE, "", "payments"),
                off(BASELINE, "", "kube-system"),
                off(BASELINE, "", "web"),
            ],
            &[],
        );

        assert_eq!(result.score, None);
        assert_eq!(
            result
                .requirements
                .first()
                .ok_or("a requirement")?
                .not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::NoPodsInScope)
        );
        Ok(())
    }

    #[test]
    fn an_agent_that_sends_no_rbac_the_cis_controls_that_read_it_are_not_evaluated_its_pod_controls_are(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            CIS,
            &KubernetesComplianceSnapshot {
                has_policy_objects: false,
                ..cluster()?
            },
            &[],
            &[],
        );

        for id in ["5.1.1", "5.1.3", "5.1.5", "5.3.2"] {
            let row = requirement_of(&result, id)?;
            assert_eq!(
                row.status,
                ComplianceRequirementStatus::NotEvaluated,
                "{id}"
            );
            assert_eq!(
                row.not_evaluated_reason,
                Some(KubernetesComplianceNotEvaluatedReason::PolicyObjectsNotRead),
                "{id}"
            );
        }

        assert_eq!(
            requirement_of(&result, "5.2.2")?.status,
            ComplianceRequirementStatus::Failing
        );
        // 5.2.1 reads the namespaces' labels, which every agent sends.
        assert_eq!(
            requirement_of(&result, "5.2.1")?.status,
            ComplianceRequirementStatus::Failing
        );
        assert!(result.score.is_some());
        Ok(())
    }
}

mod scoring_the_cis_kubernetes_benchmark {
    use super::*;

    #[test]
    fn is_scored_on_its_27_policy_controls_the_api_answers_in_the_benchmarks_order(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &[]);

        assert_eq!(
            result
                .requirements
                .iter()
                .map(|each| each.requirement.clone())
                .collect::<Vec<_>>(),
            get_kubernetes_compliance_controls(CIS)
                .into_iter()
                .map(|control| control.requirement)
                .collect::<Vec<_>>()
        );
        assert_eq!(result.requirements.len(), 27);
        Ok(())
    }

    #[test]
    fn a_namespaces_findings_leave_with_the_namespace_and_the_cluster_wide_ones_stay(
    ) -> Result<(), String> {
        let with_rbac = KubernetesComplianceSnapshot {
            roles: vec![KubernetesComplianceRole {
                name: "ops".to_string(),
                labels: None,
                kind: "ClusterRole".to_string(),
                namespace: String::new(),
                spec: KubernetesRoleSpec {
                    rules: vec![KubernetesPolicyRule {
                        api_groups: vec!["*".to_string()],
                        resources: vec!["*".to_string()],
                        verbs: vec!["get".to_string()],
                        resource_names: None,
                        non_resource_urls: None,
                    }],
                    is_aggregated: None,
                    truncated: None,
                },
            }],
            service_accounts: vec![KubernetesComplianceServiceAccount {
                namespace: "web".to_string(),
                name: "default".to_string(),
                spec: KubernetesServiceAccountSpec::default(),
            }],
            ..cluster()?
        };
        let result = score_kubernetes_framework(CIS, &with_rbac, &[off(CIS, "", "web")], &[]);

        assert_eq!(requirement_of(&result, "5.1.3")?.failing_count, 1);
        assert_eq!(
            requirement_of(&result, "5.1.5")?.status,
            ComplianceRequirementStatus::Passing
        );
        assert_eq!(
            to_json(&requirement_of(&result, "5.3.2")?.findings)?,
            json!([
                {
                    "object": { "kind": "Namespace", "namespace": "kube-system", "name": "kube-system" },
                    "details": [],
                },
                {
                    "object": { "kind": "Namespace", "namespace": "payments", "name": "payments" },
                    "details": [],
                },
            ])
        );
        Ok(())
    }
}

mod a_large_cluster {
    use super::*;

    #[test]
    fn lists_at_most_max_findings_per_control_workloads_of_a_control_and_counts_them_all(
    ) -> Result<(), String> {
        let mut pods = Vec::new();
        for index in 0..MAX_FINDINGS_PER_CONTROL + 25 {
            let name = format!("job-{index}");
            pods.push(pod(
                "batch",
                &name,
                ("Job", &name),
                Some(privileged_spec()),
            )?);
        }

        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot { pods, ..cluster()? },
            &[],
            &[],
        );
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(
            privileged.failing_count,
            (MAX_FINDINGS_PER_CONTROL + 25) as u64
        );
        assert_eq!(privileged.findings.len(), MAX_FINDINGS_PER_CONTROL);
        assert_eq!(
            to_json(&result.failing_by_namespace)?,
            json!({ "batch": MAX_FINDINGS_PER_CONTROL + 25 })
        );
        Ok(())
    }
}
