//! Node's `KubernetesComplianceAcceptances.test.ts`: one object's finding, accepted
//! (#9874). A CNI DaemonSet runs privileged on the host's network on purpose, beside
//! workloads in kube-system that should still be scored. Turning the control off for
//! kube-system hid the next workload that broke it there; accepting the DaemonSet's
//! finding lists it under the control as accepted and counts it as passing, and nothing
//! else.

use super::*;
use crate::compliance::framework::{
    is_kubernetes_acceptance_in_force, is_kubernetes_acceptance_text_in_force,
    is_kubernetes_compliance_object_kind, is_kubernetes_object_name,
};
use crate::compliance::rbac::{KubernetesComplianceBinding, KubernetesComplianceRole};
use crate::compliance::snapshot::KubernetesComplianceNamespace;
use crate::compliance::version::KubernetesVersion;
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use crate::policy_objects::{
    KubernetesPolicyRule, KubernetesRoleBindingSpec, KubernetesRoleRef, KubernetesRoleSpec,
    KubernetesSubject,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

const BASELINE: KubernetesComplianceFramework = KubernetesComplianceFramework::PssBaseline;
const RESTRICTED: KubernetesComplianceFramework = KubernetesComplianceFramework::PssRestricted;
const CIS: KubernetesComplianceFramework = KubernetesComplianceFramework::CisKubernetes;

const PRIVILEGED_CONTAINERS: &str = "Privileged Containers";
const HOST_NAMESPACES: &str = "Host Namespaces";
const HOST_PATH_VOLUMES: &str = "HostPath Volumes";

/// `PRIVILEGED_SPEC`.
fn privileged_spec() -> Value {
    json!({
        "hostNetwork": true,
        "containers": [{ "name": "agent", "securityContext": { "privileged": true } }],
    })
}

/// `HOST_PATH_SPEC`.
fn host_path_spec() -> Value {
    json!({
        "containers": [{ "name": "exporter" }],
        "volumes": [{ "name": "proc", "hostPath": { "path": "/proc" } }],
    })
}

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

/// `readPodSecurity(spec)`, as the scoring reads the stored block back.
fn read(spec: &Value) -> Result<PodSecurity, String> {
    to_pod_security(&read_pod_security(&Plain::from_json(spec), &Map::new()))
        .ok_or_else(|| format!("the block of {spec} does not read back"))
}

/// `pod(namespace, name, workload, spec)`.
fn pod(
    namespace: &str,
    name: &str,
    workload: (&str, &str),
    spec: &Value,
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
        security: Some(read(spec)?),
        images: vec!["ghcr.io/acme/app:1".to_string()],
        agent_component: None,
    })
}

fn object(kind: &str, namespace: &str, name: &str) -> KubernetesComplianceObject {
    KubernetesComplianceObject {
        kind: kind.to_string(),
        namespace: namespace.to_string(),
        name: name.to_string(),
    }
}

/// `CILIUM`.
fn cilium() -> KubernetesComplianceObject {
    object("DaemonSet", "kube-system", "cilium")
}

fn namespace(name: &str) -> KubernetesComplianceNamespace {
    KubernetesComplianceNamespace {
        name: name.to_string(),
        labels: Default::default(),
    }
}

/// `cluster()`: a CNI agent, a node exporter and a privileged debug pod in kube-system.
fn cluster() -> Result<KubernetesComplianceSnapshot, String> {
    Ok(KubernetesComplianceSnapshot {
        version: KubernetesVersion::one(31),
        provider: None,
        pods: vec![
            pod(
                "kube-system",
                "cilium-a",
                ("DaemonSet", "cilium"),
                &privileged_spec(),
            )?,
            pod(
                "kube-system",
                "cilium-b",
                ("DaemonSet", "cilium"),
                &privileged_spec(),
            )?,
            pod(
                "kube-system",
                "debug-shell",
                ("Pod", "debug-shell"),
                &privileged_spec(),
            )?,
            pod(
                "monitoring",
                "node-exporter-a",
                ("DaemonSet", "node-exporter"),
                &host_path_spec(),
            )?,
            pod("payments", "api-a", ("Deployment", "api"), &hardened_spec())?,
        ],
        namespaces: vec![
            namespace("kube-system"),
            namespace("monitoring"),
            namespace("payments"),
        ],
        roles: Vec::new(),
        bindings: Vec::new(),
        service_accounts: Vec::new(),
        network_policies: Vec::new(),
        has_policy_objects: true,
        ..KubernetesComplianceSnapshot::default()
    })
}

/// `acceptance({ object })`: accepted for Privileged Containers of PSS Baseline, as
/// "accept-1"; a test changes the rest with `..acceptance(object)`.
fn acceptance(object: KubernetesComplianceObject) -> KubernetesComplianceAcceptance {
    KubernetesComplianceAcceptance {
        id: "accept-1".to_string(),
        framework: BASELINE,
        requirement: PRIVILEGED_CONTAINERS.to_string(),
        object,
    }
}

/// `requirementOf`.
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

fn name_of(object: &KubernetesComplianceObject) -> String {
    format!("{} {}/{}", object.kind, object.namespace, object.name)
}

/// `names(findings)`: "kind namespace/name" of each.
fn names(findings: &[KubernetesComplianceFinding]) -> Vec<String> {
    findings
        .iter()
        .map(|finding| name_of(&finding.object))
        .collect()
}

/// `names(accepted)`: of the accepted findings, none when there are none.
fn accepted_names(accepted: Option<&Vec<KubernetesComplianceAcceptedFinding>>) -> Vec<String> {
    accepted
        .into_iter()
        .flatten()
        .map(|accepted| name_of(&accepted.finding.object))
        .collect()
}

fn first_accepted(
    requirement: &KubernetesComplianceRequirementResult,
) -> Result<&KubernetesComplianceAcceptedFinding, String> {
    requirement
        .accepted
        .as_ref()
        .and_then(|accepted| accepted.first())
        .ok_or_else(|| format!("nothing accepted of {}", requirement.requirement))
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

mod an_objects_finding_accepted_for_one_control {
    use super::*;

    #[test]
    fn is_listed_as_accepted_apart_from_what_fails_with_the_acceptance_it_is_under(
    ) -> Result<(), String> {
        let result =
            score_kubernetes_framework(BASELINE, &cluster()?, &[], &[acceptance(cilium())]);
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(
            names(&privileged.findings),
            vec!["Pod kube-system/debug-shell"]
        );
        assert_eq!(privileged.failing_count, 1);
        assert_eq!(privileged.accepted_count, Some(1));
        assert_eq!(
            to_json(&privileged.accepted)?,
            json!([
                {
                    "object": { "kind": "DaemonSet", "namespace": "kube-system", "name": "cilium" },
                    "details": [
                        { "container": "agent", "field": "securityContext.privileged", "value": "true" },
                    ],
                    "podCount": 2,
                    "acceptanceId": "accept-1",
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn hides_nothing_else_the_next_workload_to_break_the_control_in_its_namespace_still_fails_it(
    ) -> Result<(), String> {
        let result =
            score_kubernetes_framework(BASELINE, &cluster()?, &[], &[acceptance(cilium())]);

        // Turning the control off for kube-system would have hidden debug-shell too.
        assert_eq!(
            requirement_of(&result, PRIVILEGED_CONTAINERS)?.status,
            ComplianceRequirementStatus::Failing
        );
        assert_eq!(
            to_json(&result.failing_by_namespace)?,
            json!({ "kube-system": 2, "monitoring": 1 })
        );
        Ok(())
    }

    #[test]
    fn accepts_only_that_control_the_object_still_fails_the_others() -> Result<(), String> {
        let result =
            score_kubernetes_framework(BASELINE, &cluster()?, &[], &[acceptance(cilium())]);

        assert_eq!(
            names(&requirement_of(&result, HOST_NAMESPACES)?.findings),
            vec![
                "DaemonSet kube-system/cilium",
                "Pod kube-system/debug-shell"
            ]
        );
        assert_eq!(
            requirement_of(&result, HOST_NAMESPACES)?.accepted_count,
            Some(0)
        );
        Ok(())
    }

    #[test]
    fn a_control_whose_every_failing_object_is_accepted_passes() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[],
            &[KubernetesComplianceAcceptance {
                id: "accept-exporter".to_string(),
                requirement: HOST_PATH_VOLUMES.to_string(),
                ..acceptance(object("DaemonSet", "monitoring", "node-exporter"))
            }],
        );
        let host_path = requirement_of(&result, HOST_PATH_VOLUMES)?;

        assert_eq!(host_path.status, ComplianceRequirementStatus::Passing);
        assert_eq!(host_path.failing_count, 0);
        assert_eq!(host_path.findings, Vec::new());
        assert_eq!(
            accepted_names(host_path.accepted.as_ref()),
            vec!["DaemonSet monitoring/node-exporter"]
        );
        Ok(())
    }
}

mod the_score_with_accepted_findings {
    use super::*;

    #[test]
    fn an_accepted_finding_counts_as_passing_the_control_passes_and_the_score_rises_by_its_share(
    ) -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            pods: vec![
                pod(
                    "monitoring",
                    "node-exporter-a",
                    ("DaemonSet", "node-exporter"),
                    &host_path_spec(),
                )?,
                pod("payments", "api-a", ("Deployment", "api"), &hardened_spec())?,
            ],
            ..cluster()?
        };
        let before = score_kubernetes_framework(BASELINE, &snapshot, &[], &[]);
        let after = score_kubernetes_framework(
            BASELINE,
            &snapshot,
            &[],
            &[KubernetesComplianceAcceptance {
                requirement: HOST_PATH_VOLUMES.to_string(),
                ..acceptance(object("DaemonSet", "monitoring", "node-exporter"))
            }],
        );
        let scored = before
            .requirements
            .iter()
            .filter(|each| {
                each.status == ComplianceRequirementStatus::Passing
                    || each.status == ComplianceRequirementStatus::Failing
            })
            .count() as f64;

        // One control of the scored ones failed; accepted, none does.
        assert_eq!(
            before.score,
            Some(math_round((scored - 1.0) / scored * 100.0))
        );
        assert_eq!(after.score, Some(100.0));
        assert_eq!(after.workloads_passing, 2);
        assert_eq!(before.workloads_passing, 1);
        assert_eq!(after.accepted_count, Some(1));
        assert_eq!(after.workloads_evaluated, before.workloads_evaluated);
        Ok(())
    }

    #[test]
    fn an_object_that_fails_another_control_as_well_still_counts_as_failing() -> Result<(), String>
    {
        let result =
            score_kubernetes_framework(BASELINE, &cluster()?, &[], &[acceptance(cilium())]);

        // cilium still fails Host Namespaces, so it is not a passing workload.
        assert_eq!(result.workloads_evaluated, 4);
        assert_eq!(result.workloads_passing, 1);
        Ok(())
    }
}

mod an_objects_finding_accepted_for_the_whole_framework {
    use super::*;

    #[test]
    fn accepts_it_under_every_control_of_the_framework_and_of_no_other_framework(
    ) -> Result<(), String> {
        let accepted = [KubernetesComplianceAcceptance {
            requirement: String::new(),
            ..acceptance(cilium())
        }];
        let baseline = score_kubernetes_framework(BASELINE, &cluster()?, &[], &accepted);
        let restricted = score_kubernetes_framework(RESTRICTED, &cluster()?, &[], &accepted);

        for control in [PRIVILEGED_CONTAINERS, HOST_NAMESPACES] {
            assert_eq!(
                accepted_names(requirement_of(&baseline, control)?.accepted.as_ref()),
                vec!["DaemonSet kube-system/cilium"],
                "{control}"
            );
            assert_eq!(
                names(&requirement_of(&baseline, control)?.findings),
                vec!["Pod kube-system/debug-shell"],
                "{control}"
            );
        }

        // Accepted for PSS Baseline: Restricted still fails it.
        assert!(
            names(&requirement_of(&restricted, PRIVILEGED_CONTAINERS)?.findings)
                .contains(&"DaemonSet kube-system/cilium".to_string())
        );
        assert_eq!(restricted.accepted_count, Some(0));
        assert_eq!(baseline.accepted_count, Some(2));
        Ok(())
    }

    #[test]
    fn a_controls_own_acceptance_is_the_one_a_finding_is_listed_under() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[],
            &[
                KubernetesComplianceAcceptance {
                    id: "whole".to_string(),
                    requirement: String::new(),
                    ..acceptance(cilium())
                },
                KubernetesComplianceAcceptance {
                    id: "privileged-only".to_string(),
                    ..acceptance(cilium())
                },
            ],
        );

        assert_eq!(
            first_accepted(requirement_of(&result, PRIVILEGED_CONTAINERS)?)?.acceptance_id,
            "privileged-only"
        );
        assert_eq!(
            first_accepted(requirement_of(&result, HOST_NAMESPACES)?)?.acceptance_id,
            "whole"
        );
        Ok(())
    }
}

mod what_an_acceptance_names {
    use super::*;

    #[test]
    fn an_object_of_another_kind_or_namespace_with_the_same_name_is_not_accepted(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[],
            &[
                acceptance(KubernetesComplianceObject {
                    kind: "Deployment".to_string(),
                    ..cilium()
                }),
                acceptance(KubernetesComplianceObject {
                    namespace: "default".to_string(),
                    ..cilium()
                }),
            ],
        );

        assert_eq!(
            requirement_of(&result, PRIVILEGED_CONTAINERS)?.accepted_count,
            Some(0)
        );
        Ok(())
    }

    #[test]
    fn a_cis_benchmark_bindings_finding_can_be_accepted_too() -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            roles: vec![KubernetesComplianceRole {
                name: "cluster-admin".to_string(),
                labels: Some(Default::default()),
                kind: "ClusterRole".to_string(),
                namespace: String::new(),
                spec: KubernetesRoleSpec {
                    rules: vec![KubernetesPolicyRule {
                        api_groups: vec!["*".to_string()],
                        resources: vec!["*".to_string()],
                        verbs: vec!["*".to_string()],
                        resource_names: None,
                        non_resource_urls: None,
                    }],
                    is_aggregated: None,
                },
            }],
            bindings: vec![KubernetesComplianceBinding {
                name: "break-glass".to_string(),
                labels: Some(Default::default()),
                kind: "ClusterRoleBinding".to_string(),
                namespace: String::new(),
                spec: KubernetesRoleBindingSpec {
                    role_ref: KubernetesRoleRef {
                        kind: "ClusterRole".to_string(),
                        name: "cluster-admin".to_string(),
                    },
                    subjects: vec![KubernetesSubject {
                        kind: "User".to_string(),
                        name: "oncall@example.com".to_string(),
                        namespace: None,
                    }],
                },
            }],
            ..cluster()?
        };
        let before = score_kubernetes_framework(CIS, &snapshot, &[], &[]);
        let after = score_kubernetes_framework(
            CIS,
            &snapshot,
            &[],
            &[KubernetesComplianceAcceptance {
                framework: CIS,
                requirement: "5.1.1".to_string(),
                ..acceptance(object("ClusterRoleBinding", "", "break-glass"))
            }],
        );

        assert_eq!(
            names(&requirement_of(&before, "5.1.1")?.findings),
            vec!["ClusterRoleBinding /break-glass"]
        );
        assert_eq!(
            requirement_of(&after, "5.1.1")?.status,
            ComplianceRequirementStatus::Passing
        );
        assert_eq!(
            accepted_names(requirement_of(&after, "5.1.1")?.accepted.as_ref()),
            vec!["ClusterRoleBinding /break-glass"]
        );
        Ok(())
    }

    #[test]
    fn a_workload_read_from_its_pod_template_keeps_saying_so_once_accepted() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                templates: Some(vec![KubernetesComplianceTemplate {
                    workload: object("CronJob", "ops", "backup"),
                    security: Some(read(&privileged_spec())?),
                    agent_component: None,
                }]),
                ..cluster()?
            },
            &[],
            &[acceptance(object("CronJob", "ops", "backup"))],
        );

        assert_eq!(
            first_accepted(requirement_of(&result, PRIVILEGED_CONTAINERS)?)?
                .finding
                .is_from_template,
            Some(true)
        );
        Ok(())
    }

    #[test]
    fn every_framework_is_scored_with_the_same_acceptances_each_reading_its_own(
    ) -> Result<(), String> {
        let results = score_kubernetes_frameworks(&cluster()?, &[], &[acceptance(cilium())]);

        assert_eq!(
            results
                .iter()
                .map(|result| (result.framework, result.accepted_count))
                .collect::<Vec<_>>(),
            vec![
                (BASELINE, Some(1)),
                (RESTRICTED, Some(0)),
                (CIS, Some(0)),
                (KubernetesComplianceFramework::NsaCisaHardening, Some(0)),
            ]
        );
        Ok(())
    }

    #[test]
    fn a_control_turned_off_or_not_evaluated_lists_nothing_accepted() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &cluster()?,
            &[KubernetesComplianceSetting {
                framework: BASELINE,
                requirement: PRIVILEGED_CONTAINERS.to_string(),
                namespace: String::new(),
                is_enabled: false,
            }],
            &[acceptance(cilium())],
        );
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(privileged.status, ComplianceRequirementStatus::TurnedOff);
        assert_eq!(privileged.findings, Vec::new());
        assert_eq!(privileged.accepted, None);
        Ok(())
    }
}

/// `isKubernetesComplianceObjectKind(value: unknown)`: Node asks first that the value is a
/// string, which Rust's `&str` already is.
fn is_object_kind(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(is_kubernetes_compliance_object_kind)
}

/// `isKubernetesObjectName(value: unknown)`, likewise.
fn is_object_name(value: &Value) -> bool {
    value.as_str().is_some_and(is_kubernetes_object_name)
}

fn time(text: &str) -> Result<DateTime<Utc>, String> {
    text.parse::<DateTime<Utc>>()
        .map_err(|error| format!("{text}: {error}"))
}

mod the_objects_a_finding_names_and_an_acceptances_expiry {
    use super::*;

    #[test]
    fn the_kinds_a_finding_names() -> Result<(), String> {
        for kind in [
            "Deployment",
            "StatefulSet",
            "DaemonSet",
            "ReplicaSet",
            "Job",
            "CronJob",
            "DeploymentConfig",
            "Pod",
            "Role",
            "ClusterRole",
            "RoleBinding",
            "ClusterRoleBinding",
            "ServiceAccount",
            "Namespace",
        ] {
            assert!(is_object_kind(&json!(kind)), "{kind}");
        }

        assert!(!is_object_kind(&json!("Secret")));
        assert!(!is_object_kind(&json!("deployment")));
        // `undefined`.
        assert!(!is_object_kind(&Value::Null));
        Ok(())
    }

    #[test]
    fn a_name_as_kubernetes_allows_one_a_roles_colon_included() -> Result<(), String> {
        assert!(is_object_name(&json!("cilium")));
        assert!(is_object_name(&json!("system:node-proxier")));
        assert!(is_object_name(&json!("a".repeat(253))));
        assert!(!is_object_name(&json!("a".repeat(254))));
        assert!(!is_object_name(&json!("")));
        assert!(!is_object_name(&json!("kube-system/cilium")));
        assert!(!is_object_name(&json!("two words")));
        assert!(!is_object_name(&json!("..")));
        assert!(!is_object_name(&json!(7)));
        Ok(())
    }

    #[test]
    fn an_acceptance_holds_until_its_expiry_then_fails_again() -> Result<(), String> {
        let now = time("2026-11-19T12:00:00.000Z")?;

        // `null` and `undefined`: no expiry.
        assert!(is_kubernetes_acceptance_in_force(None, now));
        assert!(is_kubernetes_acceptance_text_in_force(None, now));
        // A `Date`.
        assert!(is_kubernetes_acceptance_in_force(
            Some(time("2026-11-19T12:00:01.000Z")?),
            now
        ));
        // A string.
        assert!(!is_kubernetes_acceptance_text_in_force(
            Some("2026-11-19T12:00:00.000Z"),
            now
        ));
        assert!(!is_kubernetes_acceptance_text_in_force(
            Some("2026-01-01T00:00:00.000Z"),
            now
        ));
        Ok(())
    }
}
