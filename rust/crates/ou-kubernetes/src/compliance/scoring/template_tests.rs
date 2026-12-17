//! Node's `KubernetesComplianceTemplateScoring.test.ts`: workloads that run no pod,
//! scored from their pod templates (#9880). A Deployment or StatefulSet scaled to zero, a
//! CronJob between runs, a DaemonSet matching no node: each is scored from its template,
//! and its finding says so. A workload that runs pods is scored from them alone - they are
//! what was admitted, and a rollout or a mutating webhook makes them differ from the
//! template.

use super::*;
use crate::compliance::snapshot::KubernetesComplianceNamespace;
use crate::compliance::version::KubernetesVersion;
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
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
        "volumes": [{ "name": "varlog", "hostPath": { "path": "/var/log" } }],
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

/// `template(kind, namespace, name, spec)`: a workload's pod template; `None` for one
/// stored before it was read.
fn template(
    kind: &str,
    namespace: &str,
    name: &str,
    spec: Option<Value>,
) -> Result<KubernetesComplianceTemplate, String> {
    Ok(KubernetesComplianceTemplate {
        workload: KubernetesComplianceObject {
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        },
        security: spec.as_ref().map(read).transpose()?,
        agent_component: None,
    })
}

/// `cluster()`: one hardened API Deployment, its pod and its template.
fn cluster() -> Result<KubernetesComplianceSnapshot, String> {
    Ok(KubernetesComplianceSnapshot {
        version: KubernetesVersion::one(31),
        provider: None,
        pods: vec![pod(
            "payments",
            "api-1",
            ("Deployment", "api"),
            Some(hardened_spec()),
        )?],
        templates: Some(vec![template(
            "Deployment",
            "payments",
            "api",
            Some(hardened_spec()),
        )?]),
        namespaces: vec![KubernetesComplianceNamespace {
            name: "payments".to_string(),
            labels: Default::default(),
        }],
        roles: Vec::new(),
        bindings: Vec::new(),
        service_accounts: Vec::new(),
        network_policies: Vec::new(),
        has_policy_objects: true,
        ..KubernetesComplianceSnapshot::default()
    })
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

/// `failingObjects`: "kind namespace/name", " (template)" for one read from its template.
fn failing_objects(
    result: &KubernetesComplianceFrameworkResult,
    requirement: &str,
) -> Result<Vec<String>, String> {
    Ok(requirement_of(result, requirement)?
        .findings
        .iter()
        .map(|finding| {
            format!(
                "{} {}/{}{}",
                finding.object.kind,
                finding.object.namespace,
                finding.object.name,
                if finding.is_from_template == Some(true) {
                    " (template)"
                } else {
                    ""
                }
            )
        })
        .collect())
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn first_finding<'a>(
    result: &'a KubernetesComplianceFrameworkResult,
    requirement: &str,
) -> Result<&'a KubernetesComplianceFinding, String> {
    requirement_of(result, requirement)?
        .findings
        .first()
        .ok_or_else(|| format!("no finding of {requirement}"))
}

mod a_workload_that_runs_no_pod_is_scored_from_its_pod_template {
    use super::*;

    /// `"%s fails what its template fails, said to be from its template"`, one case of
    /// Node's `test.each`.
    fn fails_what_its_template_fails_said_to_be_from_its_template(
        kind: &str,
        name: &str,
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                templates: Some(vec![
                    template("Deployment", "payments", "api", Some(hardened_spec()))?,
                    template(kind, "ops", name, Some(privileged_spec()))?,
                ]),
                ..cluster()?
            },
            &[],
            &[],
        );
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(
            privileged.status,
            ComplianceRequirementStatus::Failing,
            "{kind}"
        );
        assert_eq!(
            to_json(&privileged.findings)?,
            json!([
                {
                    "object": { "kind": kind, "namespace": "ops", "name": name },
                    "details": [
                        { "container": "agent", "field": "securityContext.privileged", "value": "true" },
                    ],
                    "isFromTemplate": true,
                },
            ]),
            "{kind}"
        );
        // No pod of it runs, so none is counted.
        assert_eq!(
            privileged.findings.first().ok_or("a finding")?.pod_count,
            None,
            "{kind}"
        );
        assert_eq!(
            failing_objects(&result, HOST_NAMESPACES)?,
            vec![format!("{kind} ops/{name} (template)")],
            "{kind}"
        );
        assert_eq!(
            failing_objects(&result, HOST_PATH_VOLUMES)?,
            vec![format!("{kind} ops/{name} (template)")],
            "{kind}"
        );
        // Evaluated beside the Deployment its pod was read for, and failing.
        assert_eq!(result.workloads_evaluated, 2, "{kind}");
        assert_eq!(result.workloads_passing, 1, "{kind}");
        assert_eq!(result.workloads_from_templates, Some(1), "{kind}");
        assert_eq!(
            to_json(&result.failing_by_namespace)?,
            json!({ "ops": 1 }),
            "{kind}"
        );
        Ok(())
    }

    #[test]
    fn a_deployment_scaled_to_zero_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("Deployment", "log-shipper")
    }

    #[test]
    fn a_stateful_set_scaled_to_zero_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("StatefulSet", "ledger")
    }

    #[test]
    fn a_daemon_set_whose_node_selector_matches_no_node_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("DaemonSet", "gpu-driver")
    }

    #[test]
    fn a_cron_job_between_runs_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("CronJob", "nightly-backup")
    }

    #[test]
    fn a_job_nothing_runs_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("Job", "migrate")
    }

    #[test]
    fn a_replica_set_nothing_owns_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("ReplicaSet", "legacy-web")
    }

    #[test]
    fn an_open_shift_deployment_config_scaled_to_zero_fails_what_its_template_fails_said_to_be_from_its_template(
    ) -> Result<(), String> {
        fails_what_its_template_fails_said_to_be_from_its_template("DeploymentConfig", "frontend")
    }

    #[test]
    fn a_privileged_cron_job_that_runs_at_night_fails_by_day() -> Result<(), String> {
        let night = KubernetesComplianceSnapshot {
            pods: vec![pod(
                "ops",
                "nightly-backup-29000000-x7k2p",
                ("CronJob", "nightly-backup"),
                Some(privileged_spec()),
            )?],
            templates: Some(vec![template(
                "CronJob",
                "ops",
                "nightly-backup",
                Some(privileged_spec()),
            )?]),
            ..cluster()?
        };
        let day = KubernetesComplianceSnapshot {
            pods: Vec::new(),
            templates: Some(vec![template(
                "CronJob",
                "ops",
                "nightly-backup",
                Some(privileged_spec()),
            )?]),
            ..cluster()?
        };

        // At night its run's pod is read, and counted.
        let at_night = score_kubernetes_framework(BASELINE, &night, &[], &[]);
        let finding = first_finding(&at_night, PRIVILEGED_CONTAINERS)?;
        assert_eq!(finding.object.kind, "CronJob");
        assert_eq!(finding.object.name, "nightly-backup");
        assert_eq!(finding.pod_count, Some(1));
        // By day, its template: the same failure, from the template.
        let by_day = score_kubernetes_framework(BASELINE, &day, &[], &[]);
        let finding = first_finding(&by_day, PRIVILEGED_CONTAINERS)?;
        assert_eq!(finding.object.kind, "CronJob");
        assert_eq!(finding.object.name, "nightly-backup");
        assert_eq!(finding.is_from_template, Some(true));
        Ok(())
    }

    #[test]
    fn a_cis_pod_control_reads_the_template_too() -> Result<(), String> {
        let result = score_kubernetes_framework(
            CIS,
            &KubernetesComplianceSnapshot {
                templates: Some(vec![template(
                    "CronJob",
                    "ops",
                    "nightly-backup",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            failing_objects(&result, "5.2.2")?,
            vec!["CronJob ops/nightly-backup (template)"]
        );
        assert_eq!(
            failing_objects(&result, "5.2.5")?,
            vec!["CronJob ops/nightly-backup (template)"]
        );
        Ok(())
    }

    #[test]
    fn a_hardened_template_passes_and_counts_as_a_workload_evaluated() -> Result<(), String> {
        let result = score_kubernetes_framework(
            RESTRICTED,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                templates: Some(vec![template(
                    "Deployment",
                    "payments",
                    "api",
                    Some(hardened_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(result.score, Some(100.0));
        assert_eq!(result.workloads_evaluated, 1);
        assert_eq!(result.workloads_passing, 1);
        assert_eq!(result.workloads_from_templates, Some(1));
        Ok(())
    }
}

mod running_pods_count_first {
    use super::*;

    #[test]
    fn a_workload_with_pods_is_scored_from_them_however_its_template_differs() -> Result<(), String>
    {
        // Its template asks for privileged containers its pods do not run: a rollout under
        // way, or a mutating webhook that changed them. What runs is what was admitted.
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: vec![pod(
                    "payments",
                    "api-1",
                    ("Deployment", "api"),
                    Some(hardened_spec()),
                )?],
                templates: Some(vec![template(
                    "Deployment",
                    "payments",
                    "api",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            requirement_of(&result, PRIVILEGED_CONTAINERS)?.status,
            ComplianceRequirementStatus::Passing
        );
        assert_eq!(result.workloads_from_templates, Some(0));
        Ok(())
    }

    #[test]
    fn pods_that_fail_are_read_as_they_are_though_the_template_was_fixed() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: vec![
                    pod(
                        "payments",
                        "api-1",
                        ("Deployment", "api"),
                        Some(privileged_spec()),
                    )?,
                    pod(
                        "payments",
                        "api-2",
                        ("Deployment", "api"),
                        Some(privileged_spec()),
                    )?,
                ],
                templates: Some(vec![template(
                    "Deployment",
                    "payments",
                    "api",
                    Some(hardened_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );
        let findings = &requirement_of(&result, PRIVILEGED_CONTAINERS)?.findings;

        // `[expect.objectContaining({ object, podCount: 2 })]`.
        assert_eq!(findings.len(), 1);
        let finding = findings.first().ok_or("a finding")?;
        assert_eq!(
            to_json(&finding.object)?,
            json!({ "kind": "Deployment", "namespace": "payments", "name": "api" })
        );
        assert_eq!(finding.pod_count, Some(2));
        assert_eq!(finding.is_from_template, None);
        Ok(())
    }

    #[test]
    fn a_workload_whose_pods_are_not_read_yet_waits_for_them_not_for_its_template(
    ) -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            pods: vec![
                pod(
                    "payments",
                    "api-1",
                    ("Deployment", "api"),
                    Some(hardened_spec()),
                )?,
                pod("ops", "agent-1", ("DaemonSet", "agent"), None)?,
            ],
            templates: Some(vec![template(
                "DaemonSet",
                "ops",
                "agent",
                Some(privileged_spec()),
            )?]),
            ..cluster()?
        };

        assert_eq!(
            get_templates_to_score(&snapshot),
            Vec::<&KubernetesComplianceTemplate>::new()
        );
        assert_eq!(
            score_kubernetes_framework(BASELINE, &snapshot, &[], &[]).pods_not_read,
            1
        );
        Ok(())
    }

    #[test]
    fn the_templates_scored_are_those_no_pod_belongs_to_each_once() -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            templates: Some(vec![
                template("Deployment", "payments", "api", Some(hardened_spec()))?,
                template("CronJob", "ops", "backup", Some(privileged_spec()))?,
                template("CronJob", "ops", "backup", Some(privileged_spec()))?,
                // Same name, another kind and another namespace: other workloads.
                template("Deployment", "ops", "backup", Some(privileged_spec()))?,
                template("Deployment", "staging", "api", Some(privileged_spec()))?,
            ]),
            ..cluster()?
        };

        assert_eq!(
            get_templates_to_score(&snapshot)
                .into_iter()
                .map(|each| format!(
                    "{} {}/{}",
                    each.workload.kind, each.workload.namespace, each.workload.name
                ))
                .collect::<Vec<_>>(),
            vec![
                "CronJob ops/backup",
                "Deployment ops/backup",
                "Deployment staging/api",
            ]
        );
        Ok(())
    }
}

mod what_is_turned_off_applies_to_templates_as_it_does_to_pods {
    use super::*;

    #[test]
    fn a_namespace_turned_off_for_the_framework_leaves_its_templates_out() -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                templates: Some(vec![template(
                    "CronJob",
                    "ops",
                    "nightly-backup",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[KubernetesComplianceSetting {
                framework: BASELINE,
                requirement: String::new(),
                namespace: "ops".to_string(),
                is_enabled: false,
            }],
            &[],
        );

        assert_eq!(
            failing_objects(&result, PRIVILEGED_CONTAINERS)?,
            Vec::<String>::new()
        );
        assert_eq!(result.workloads_evaluated, 1);
        assert_eq!(result.workloads_from_templates, Some(0));
        Ok(())
    }

    #[test]
    fn a_control_turned_off_for_a_namespace_leaves_its_templates_out_of_that_control_alone(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                templates: Some(vec![template(
                    "CronJob",
                    "ops",
                    "nightly-backup",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[KubernetesComplianceSetting {
                framework: BASELINE,
                requirement: PRIVILEGED_CONTAINERS.to_string(),
                namespace: "ops".to_string(),
                is_enabled: false,
            }],
            &[],
        );

        assert_eq!(
            failing_objects(&result, PRIVILEGED_CONTAINERS)?,
            Vec::<String>::new()
        );
        assert_eq!(
            failing_objects(&result, HOST_PATH_VOLUMES)?,
            vec!["CronJob ops/nightly-backup (template)"]
        );
        Ok(())
    }
}

mod what_can_be_evaluated_with_templates {
    use super::*;

    #[test]
    fn a_cluster_running_no_pod_every_workload_scaled_to_zero_is_scored_from_its_templates(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                templates: Some(vec![template(
                    "Deployment",
                    "payments",
                    "api",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );

        assert_eq!(
            requirement_of(&result, PRIVILEGED_CONTAINERS)?.status,
            ComplianceRequirementStatus::Failing
        );
        assert!(result.score.is_some());
        Ok(())
    }

    #[test]
    fn still_reads_the_namespaces_that_run_pods_none_runs_so_it_is_not_evaluated_5_3_2(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(
            CIS,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                templates: Some(vec![template(
                    "Deployment",
                    "payments",
                    "api",
                    Some(privileged_spec()),
                )?]),
                ..cluster()?
            },
            &[],
            &[],
        );
        let network_policies = requirement_of(&result, "5.3.2")?;

        assert_eq!(
            network_policies.status,
            ComplianceRequirementStatus::NotEvaluated
        );
        assert_eq!(
            network_policies.not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::NoPods)
        );
        assert_eq!(
            requirement_of(&result, "5.2.2")?.status,
            ComplianceRequirementStatus::Failing
        );
        Ok(())
    }

    #[test]
    fn templates_stored_before_they_were_read_wait_for_the_agents_next_report() -> Result<(), String>
    {
        let result = score_kubernetes_framework(
            BASELINE,
            &KubernetesComplianceSnapshot {
                pods: Vec::new(),
                templates: Some(vec![template("Deployment", "payments", "api", None)?]),
                ..cluster()?
            },
            &[],
            &[],
        );
        let privileged = requirement_of(&result, PRIVILEGED_CONTAINERS)?;

        assert_eq!(privileged.status, ComplianceRequirementStatus::NotEvaluated);
        assert_eq!(
            privileged.not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::PodsNotRead)
        );
        assert_eq!(result.workloads_evaluated, 0);
        Ok(())
    }

    #[test]
    fn a_snapshot_read_before_templates_were_kept_scores_its_pods_as_before() -> Result<(), String>
    {
        let without_templates = KubernetesComplianceSnapshot {
            templates: None,
            ..cluster()?
        };

        let result = score_kubernetes_framework(BASELINE, &without_templates, &[], &[]);

        assert_eq!(result.score, Some(100.0));
        assert_eq!(result.workloads_evaluated, 1);
        assert_eq!(result.workloads_from_templates, Some(0));
        Ok(())
    }
}
