//! Node's `KubernetesNodeBenchmarkScoring.test.ts`: the CIS benchmark's node and control
//! plane controls, scored (#9873). Each node's newest kube-bench run counts; runs of the
//! newest run's benchmark family are scored together. The runs are the fixtures
//! kube-bench v0.16.0 wrote on a real kind cluster.
//!
//! The cases of "the CIS framework, with what kube-bench read" score the framework
//! (`scoreKubernetesFramework`): they are the compliance scoring's port's, from the
//! same `cluster()`.

use super::*;
use crate::compliance::finding::KubernetesComplianceObject;
use crate::compliance::kube_bench_fixtures::{
    CONTROL_PLANE_CIS_1_12, KUBE_BENCH_COULD_NOT_FINISH, WORKER_CIS_1_12, WORKER_EKS_1_8_0,
    WORKER_K3S_CIS_1_9,
};
use crate::compliance::snapshot::{
    KubernetesComplianceNamespace, KubernetesCompliancePod, KubernetesCompliancePodRef,
    KubernetesComplianceSnapshot,
};
use crate::compliance::version::KubernetesVersion;
use crate::node_benchmark::read_node_benchmark_message;
use crate::plain::Plain;
use crate::pod_security::{read_pod_security, to_pod_security};
use serde_json::{json, Map, Value};

type Run = KubernetesComplianceNodeBenchmarkRun;

/// `block(message, finishedAt)`: the chart's message, read.
fn block(message: &str, finished_at: &str) -> Result<KubernetesNodeBenchmarkBlock, String> {
    let read =
        read_node_benchmark_message(message, Some(finished_at)).ok_or("The fixture was refused")?;
    serde_json::from_value(read).map_err(|error| error.to_string())
}

/// `run(node, message, finishedAt, pod)`.
fn run_of_pod(node: &str, message: &str, finished_at: &str, pod: &str) -> Result<Run, String> {
    Ok(Run {
        node: node.to_string(),
        pod: KubernetesCompliancePodRef {
            namespace: "oneuptime-agent".to_string(),
            name: pod.to_string(),
        },
        result: block(message, finished_at)?,
    })
}

/// `run(node, message, finishedAt)`: its pod named `${node}-kube-bench`.
fn run(node: &str, message: &str, finished_at: &str) -> Result<Run, String> {
    run_of_pod(node, message, finished_at, &format!("{node}-kube-bench"))
}

/// `HARDENED_SPEC`.
fn hardened_spec() -> Value {
    json!({
        "securityContext": {
            "runAsNonRoot": true,
            "seccompProfile": { "type": "RuntimeDefault" },
        },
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

/// `cluster()`: a kind cluster, a control plane node and a worker, each read by
/// kube-bench. A case changes what it overrides on the snapshot it returns.
fn cluster() -> Result<KubernetesComplianceSnapshot, String> {
    let security = to_pod_security(&read_pod_security(
        &Plain::from_json(&hardened_spec()),
        &Map::new(),
    ));
    Ok(KubernetesComplianceSnapshot {
        version: KubernetesVersion::one(33),
        provider: None,
        pods: vec![KubernetesCompliancePod {
            namespace: "payments".to_string(),
            name: "api-1".to_string(),
            workload: KubernetesComplianceObject {
                kind: "Deployment".to_string(),
                namespace: "payments".to_string(),
                name: "api".to_string(),
            },
            service_account_name: "api".to_string(),
            security: Some(security.ok_or("the hardened spec was not read")?),
            images: vec!["ghcr.io/acme/api:1".to_string()],
            agent_component: None,
        }],
        templates: None,
        namespaces: vec![KubernetesComplianceNamespace {
            name: "payments".to_string(),
            labels: [(
                "pod-security.kubernetes.io/enforce".to_string(),
                "restricted".to_string(),
            )]
            .into_iter()
            .collect(),
        }],
        roles: Vec::new(),
        bindings: Vec::new(),
        service_accounts: Vec::new(),
        network_policies: Vec::new(),
        has_policy_objects: false,
        node_benchmarks: Some(vec![
            run(
                "kind-control-plane",
                CONTROL_PLANE_CIS_1_12,
                "2026-11-19T22:41:07Z",
            )?,
            run("kind-worker", WORKER_CIS_1_12, "2026-11-19T22:41:05Z")?,
        ]),
    })
}

fn scope_of(runs: &[Run]) -> Option<NodeBenchmarkScope> {
    get_node_benchmark_scope(Some(runs))
}

fn nodes(runs: &[Run]) -> Vec<&str> {
    runs.iter().map(|run| run.node.as_str()).collect()
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

// --- which runs are scored ---

#[test]
fn each_nodes_newest_of_the_newest_runs_benchmark_family() -> Result<(), String> {
    let scope = scope_of(&[
        run_of_pod("worker-1", WORKER_CIS_1_12, "2026-11-19T10:00:00Z", "old")?,
        run_of_pod("worker-1", WORKER_CIS_1_12, "2026-11-19T16:00:00Z", "new")?,
        run("worker-2", WORKER_CIS_1_12, "2026-11-19T16:00:01Z")?,
    ])
    .ok_or("no scope")?;

    assert_eq!(scope.family, NodeBenchmarkFamily::Cis);
    assert_eq!(scope.benchmark, "cis-1.12");
    assert_eq!(
        scope
            .runs
            .iter()
            .map(|each| (each.node.as_str(), each.pod.name.as_str()))
            .collect::<Vec<_>>(),
        [("worker-1", "new"), ("worker-2", "worker-2-kube-bench")]
    );
    assert_eq!(scope.checks.len(), 12);
    assert_eq!(scope.manual.len(), 13);
    Ok(())
}

#[test]
fn a_cluster_moved_to_its_platforms_benchmark_is_scored_by_that_one_and_the_generic_ones_old_pods_fall_away(
) -> Result<(), String> {
    let scope = scope_of(&[
        run("ip-10-0-1-5", WORKER_CIS_1_12, "2026-11-19T10:00:00Z")?,
        run("ip-10-0-1-5", WORKER_EKS_1_8_0, "2026-11-19T16:00:00Z")?,
    ])
    .ok_or("no scope")?;

    assert_eq!(scope.family, NodeBenchmarkFamily::Eks);
    assert_eq!(scope.runs.len(), 1);
    assert_eq!(
        scope.checks,
        [
            "3.1.1", "3.1.2", "3.1.3", "3.1.4", "3.2.1", "3.2.2", "3.2.3", "3.2.4", "3.2.5",
            "3.2.6", "3.2.7", "3.2.8", "3.2.9",
        ]
    );
    Ok(())
}

#[test]
fn a_run_that_failed_after_a_nodes_results_is_said_and_its_results_still_scored(
) -> Result<(), String> {
    let scope = scope_of(&[
        run("worker-1", WORKER_CIS_1_12, "2026-11-19T10:00:00Z")?,
        run(
            "worker-1",
            KUBE_BENCH_COULD_NOT_FINISH,
            "2026-11-19T16:00:00Z",
        )?,
        run(
            "worker-2",
            KUBE_BENCH_COULD_NOT_FINISH,
            "2026-11-19T09:00:00Z",
        )?,
        run("worker-2", WORKER_CIS_1_12, "2026-11-19T15:00:00Z")?,
    ])
    .ok_or("no scope")?;

    assert_eq!(nodes(&scope.runs), ["worker-1", "worker-2"]);
    // worker-2's failure came before its results: nothing to say of it.
    assert_eq!(nodes(&scope.failed_runs), ["worker-1"]);
    Ok(())
}

#[test]
fn runs_of_a_benchmark_the_page_does_not_score_or_on_no_node_are_none() -> Result<(), String> {
    assert_eq!(get_node_benchmark_scope(Some(&[])), None);
    assert_eq!(get_node_benchmark_scope(None), None);
    assert_eq!(
        scope_of(&[
            run("worker-1", WORKER_K3S_CIS_1_9, "2026-11-19T10:00:00Z")?,
            run("", WORKER_CIS_1_12, "2026-11-19T10:00:00Z")?,
        ]),
        None
    );
    Ok(())
}

#[test]
fn a_check_no_setting_could_name_is_never_scored_the_apis_section_5_or_a_groups_number(
) -> Result<(), String> {
    let message = json!({
        "oneuptimeNodeBenchmark": 1,
        "benchmark": "cis-1.12",
        "targets": "node policies",
        "pass": "4.1.2 5.1.1",
        "fail": "4.1 5.2.2",
        "warn": "",
        "manual": "4.2.4 5.7.4",
    })
    .to_string();
    let scope =
        scope_of(&[run("worker-1", &message, "2026-11-19T10:00:00Z")?]).ok_or("no scope")?;

    assert_eq!(scope.checks, ["4.1.2"]);
    assert_eq!(scope.manual, ["4.2.4"]);
    Ok(())
}

#[test]
fn only_failing_runs_their_family_nothing_scored_and_why_each_failed() -> Result<(), String> {
    let scope = scope_of(&[run(
        "worker-1",
        KUBE_BENCH_COULD_NOT_FINISH,
        "2026-11-19T10:00:00Z",
    )?])
    .ok_or("no scope")?;

    assert_eq!(scope.family, NodeBenchmarkFamily::Cis);
    assert_eq!(scope.runs, []);
    assert!(scope.checks.is_empty());
    assert_eq!(scope.failed_runs.len(), 1);
    Ok(())
}

#[test]
fn a_checks_standing_over_the_nodes() -> Result<(), String> {
    let scope =
        get_node_benchmark_scope(cluster()?.node_benchmarks.as_deref()).ok_or("no scope")?;
    let result = |failing: &[&str], passing: &[&str]| NodeBenchmarkCheckResult {
        failing: failing.iter().map(|node| (*node).to_string()).collect(),
        passing: passing.iter().map(|node| (*node).to_string()).collect(),
    };

    assert_eq!(
        get_node_benchmark_check_result(&scope, "4.1.1"),
        result(&["kind-control-plane", "kind-worker"], &[])
    );
    assert_eq!(
        get_node_benchmark_check_result(&scope, "1.2.16"),
        result(&["kind-control-plane"], &[])
    );
    assert_eq!(
        get_node_benchmark_check_result(&scope, "4.2.1"),
        result(&[], &["kind-control-plane", "kind-worker"])
    );
    Ok(())
}

// --- what the page says of the runs ---

#[test]
fn each_nodes_newest_run_the_control_planes_said_and_the_checks_marked_manual_by_requirement(
) -> Result<(), String> {
    let scope = get_node_benchmark_scope(cluster()?.node_benchmarks.as_deref());
    let summary = summarize_node_benchmark(scope.as_ref(), None).ok_or("no summary")?;

    assert_eq!(summary.benchmark, "cis-1.12");
    assert_eq!(summary.family, "cis");
    assert_eq!(
        to_json(&summary.nodes)?,
        json!([
            {
                "node": "kind-control-plane",
                "benchmark": "cis-1.12",
                "targets": ["master", "etcd", "controlplane", "node"],
                "finishedAt": "2026-11-19T22:41:07.000Z",
                "isControlPlane": true,
                "error": null,
            },
            {
                "node": "kind-worker",
                "benchmark": "cis-1.12",
                "targets": ["node"],
                "finishedAt": "2026-11-19T22:41:05.000Z",
                "isControlPlane": false,
                "error": null,
            },
        ])
    );
    assert_eq!(summary.manual.len(), 32);
    assert_eq!(summary.manual.first().map(String::as_str), Some("1.1.9"));
    assert_eq!(summary.suggested_benchmark, None);
    Ok(())
}

#[test]
fn a_node_whose_newest_run_failed_says_why_and_keeps_what_it_read_before() -> Result<(), String> {
    let scope = scope_of(&[
        run("kind-worker", WORKER_CIS_1_12, "2026-11-19T10:00:00Z")?,
        run(
            "kind-worker",
            KUBE_BENCH_COULD_NOT_FINISH,
            "2026-11-19T16:00:00Z",
        )?,
    ]);
    let summary = summarize_node_benchmark(scope.as_ref(), None).ok_or("no summary")?;
    let node = summary.nodes.first().ok_or("no node")?;

    assert_eq!(summary.nodes.len(), 1);
    assert!(node
        .error
        .as_deref()
        .is_some_and(|error| error.contains("permission denied")));
    assert_eq!(node.targets, ["node"]);
    assert_eq!(
        node.finished_at.as_deref(),
        Some("2026-11-19T16:00:00.000Z")
    );
    Ok(())
}

#[test]
fn an_eks_cluster_that_ran_the_generic_benchmark_is_told_its_own_one_that_ran_ekss_is_not(
) -> Result<(), String> {
    let suggested = |node: &str, message: &str, provider: &str| -> Result<Option<String>, String> {
        let scope = scope_of(&[run(node, message, "2026-11-19T10:00:00Z")?]);
        Ok(summarize_node_benchmark(scope.as_ref(), Some(provider))
            .and_then(|summary| summary.suggested_benchmark))
    };

    assert_eq!(
        suggested("ip-10-0-1-5", WORKER_CIS_1_12, "EKS")?.as_deref(),
        Some("eks-1.8.0")
    );
    assert_eq!(
        suggested("aks-pool-1", WORKER_CIS_1_12, "AKS")?.as_deref(),
        Some("aks-1.8")
    );
    assert_eq!(suggested("ip-10-0-1-5", WORKER_EKS_1_8_0, "EKS")?, None);
    assert_eq!(
        suggested("kind-worker", WORKER_CIS_1_12, "OpenShift")?,
        None
    );
    Ok(())
}

#[test]
fn none_when_kube_bench_does_not_run() {
    assert_eq!(summarize_node_benchmark(None, Some("EKS")), None);
}

// --- what a node fails as a finding ---

#[test]
fn a_node_a_control_fails_on_is_a_finding_of_its_own_page() -> Result<(), String> {
    assert_eq!(
        to_json(&get_node_finding("kind-worker", Vec::new()))?,
        json!({ "object": { "kind": "Node", "namespace": "", "name": "kind-worker" }, "details": [] })
    );
    let detail = KubernetesComplianceDetail {
        field: "CIS 4.2.1".to_string(),
        ..KubernetesComplianceDetail::default()
    };
    assert_eq!(
        to_json(&get_node_finding("kind-worker", vec![detail]))?,
        json!({
            "object": { "kind": "Node", "namespace": "", "name": "kind-worker" },
            "details": [{ "field": "CIS 4.2.1" }],
        })
    );
    assert!(is_managed_node_benchmark_family(NodeBenchmarkFamily::Eks));
    assert!(!is_managed_node_benchmark_family(NodeBenchmarkFamily::Cis));
    Ok(())
}

// --- the CIS framework, with what kube-bench read ---

mod the_cis_framework_with_what_kube_bench_read {
    use super::*;
    use crate::compliance::api_types::ComplianceRequirementStatus;
    use crate::compliance::catalog::{
        kubernetes_compliance_framework_info, CIS_SCOPE_WITH_NODE_BENCHMARK,
    };
    use crate::compliance::cis_kubernetes_benchmark::CIS_SCORED_CONTROLS;
    use crate::compliance::framework::KubernetesComplianceFramework;
    use crate::compliance::kube_bench_fixtures::WORKER_GKE_1_9_0;
    use crate::compliance::scoring::{
        score_kubernetes_framework, KubernetesComplianceAcceptance,
        KubernetesComplianceFrameworkResult, KubernetesComplianceNotEvaluatedReason,
        KubernetesComplianceRequirementResult, KubernetesComplianceSetting,
    };
    use crate::js_builtins::math_round;

    const CIS: KubernetesComplianceFramework = KubernetesComplianceFramework::CisKubernetes;

    fn requirement_of<'a>(
        result: &'a KubernetesComplianceFrameworkResult,
        requirement: &str,
    ) -> Result<&'a KubernetesComplianceRequirementResult, String> {
        result
            .requirements
            .iter()
            .find(|each| each.requirement == requirement)
            .ok_or(format!("No requirement {requirement}"))
    }

    fn nodes_of(row: &KubernetesComplianceRequirementResult) -> Vec<&str> {
        row.findings
            .iter()
            .map(|finding| finding.object.name.as_str())
            .collect()
    }

    fn node(name: &str) -> KubernetesComplianceObject {
        KubernetesComplianceObject {
            kind: "Node".to_string(),
            namespace: String::new(),
            name: name.to_string(),
        }
    }

    fn is_scored(row: &&KubernetesComplianceRequirementResult) -> bool {
        matches!(
            row.status,
            ComplianceRequirementStatus::Passing | ComplianceRequirementStatus::Failing
        )
    }

    #[test]
    fn adds_the_node_and_control_plane_controls_after_the_apis_in_the_benchmarks_order(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &[]);
        let requirements: Vec<&str> = result
            .requirements
            .iter()
            .map(|row| row.requirement.as_str())
            .collect();
        let api: Vec<&str> = CIS_SCORED_CONTROLS.iter().map(|(id, _)| *id).collect();
        assert_eq!(requirements.get(..27), Some(api.as_slice()));
        assert_eq!(requirements.len(), 27 + 65);
        assert_eq!(
            requirements.get(27..31),
            Some(["1.1.1", "1.1.2", "1.1.3", "1.1.4"].as_slice())
        );
        assert_eq!(requirements.last(), Some(&"4.3.1"));
        // kube-bench marks these manual: never scored.
        assert!(!requirements.contains(&"1.2.1"));
        assert!(!requirements.contains(&"3.2.1"));
        assert_eq!(result.scope, CIS_SCOPE_WITH_NODE_BENCHMARK);
        Ok(())
    }

    #[test]
    fn a_control_fails_by_each_node_that_fails_it_by_the_nodes_own_page() -> Result<(), String> {
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &[]);
        let kubelet_service = requirement_of(&result, "4.1.1")?;
        let audit_log = requirement_of(&result, "1.2.16")?;
        assert_eq!(kubelet_service.status, ComplianceRequirementStatus::Failing);
        assert_eq!(
            kubelet_service.title,
            "Kubelet service file: permissions 600 or stricter"
        );
        assert_eq!(
            to_json(&kubelet_service.findings)?,
            json!([
                { "object": { "kind": "Node", "namespace": "", "name": "kind-control-plane" }, "details": [] },
                { "object": { "kind": "Node", "namespace": "", "name": "kind-worker" }, "details": [] },
            ])
        );
        assert_eq!(nodes_of(audit_log), ["kind-control-plane"]);
        assert_eq!(
            requirement_of(&result, "4.2.1")?.status,
            ComplianceRequirementStatus::Passing
        );
        Ok(())
    }

    #[test]
    fn scores_the_share_of_every_evaluated_control_that_passes_the_apis_and_the_nodes(
    ) -> Result<(), String> {
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &[]);
        let scored: Vec<&KubernetesComplianceRequirementResult> =
            result.requirements.iter().filter(is_scored).collect();
        let passing = scored
            .iter()
            .filter(|row| row.status == ComplianceRequirementStatus::Passing)
            .count();
        // The RBAC controls are not evaluated here: the agent sent no RBAC.
        assert_eq!(
            requirement_of(&result, "5.1.1")?.not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::PolicyObjectsNotRead)
        );
        // 53 node controls pass and 12 fail on kind.
        let failing_nodes = result
            .requirements
            .get(27..)
            .unwrap_or_default()
            .iter()
            .filter(|row| row.status == ComplianceRequirementStatus::Failing)
            .count();
        assert_eq!(failing_nodes, 12);
        assert_eq!(
            result.score,
            Some(math_round(passing as f64 / scored.len() as f64 * 100.0))
        );
        // A node is no workload: the workload figures stay the pods'.
        assert_eq!(result.workloads_evaluated, 1);
        assert!(result.failing_by_namespace.is_empty());
        Ok(())
    }

    #[test]
    fn a_nodes_finding_accepted_for_its_control_counts_as_passing_and_nothing_else(
    ) -> Result<(), String> {
        let acceptances = [KubernetesComplianceAcceptance {
            id: "acceptance-1".to_string(),
            framework: CIS,
            requirement: "4.1.1".to_string(),
            object: node("kind-worker"),
        }];
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &acceptances);
        let row = requirement_of(&result, "4.1.1")?;
        assert_eq!(nodes_of(row), ["kind-control-plane"]);
        assert_eq!(row.accepted_count, Some(1));
        assert_eq!(
            row.accepted
                .as_ref()
                .and_then(|accepted| accepted.first())
                .map(|accepted| accepted.acceptance_id.as_str()),
            Some("acceptance-1")
        );
        // The same node still fails the controls it is not accepted for.
        assert_eq!(
            nodes_of(requirement_of(&result, "4.1.9")?),
            ["kind-control-plane", "kind-worker"]
        );
        Ok(())
    }

    #[test]
    fn a_node_accepted_for_the_whole_framework_passes_every_control_it_fails() -> Result<(), String>
    {
        let acceptances = [KubernetesComplianceAcceptance {
            id: "acceptance-2".to_string(),
            framework: CIS,
            requirement: String::new(),
            object: node("kind-control-plane"),
        }];
        let result = score_kubernetes_framework(CIS, &cluster()?, &[], &acceptances);
        assert_eq!(
            requirement_of(&result, "1.2.16")?.status,
            ComplianceRequirementStatus::Passing
        );
        assert_eq!(nodes_of(requirement_of(&result, "4.1.1")?), ["kind-worker"]);
        Ok(())
    }

    #[test]
    fn a_node_control_turned_off_reads_turned_off_turning_a_namespace_off_never_leaves_a_node_out(
    ) -> Result<(), String> {
        let setting = |requirement: &str, namespace: &str| KubernetesComplianceSetting {
            framework: CIS,
            requirement: requirement.to_string(),
            namespace: namespace.to_string(),
            is_enabled: false,
        };
        let result = score_kubernetes_framework(
            CIS,
            &cluster()?,
            &[setting("1.2.16", ""), setting("", "kube-system")],
            &[],
        );
        assert_eq!(
            requirement_of(&result, "1.2.16")?.status,
            ComplianceRequirementStatus::TurnedOff
        );
        assert_eq!(nodes_of(requirement_of(&result, "4.1.1")?).len(), 2);
        Ok(())
    }

    #[test]
    fn a_check_kube_bench_could_not_check_on_any_node_is_not_evaluated_and_says_so(
    ) -> Result<(), String> {
        let message = json!({
            "oneuptimeNodeBenchmark": 1,
            "benchmark": "cis-1.12",
            "targets": "node",
            "pass": "4.2.1",
            "fail": "",
            "warn": "4.2.6",
            "manual": "",
        })
        .to_string();
        let snapshot = KubernetesComplianceSnapshot {
            node_benchmarks: Some(vec![run("worker-1", &message, "2026-11-19T10:00:00Z")?]),
            ..cluster()?
        };
        let result = score_kubernetes_framework(CIS, &snapshot, &[], &[]);
        let row = requirement_of(&result, "4.2.6")?;
        assert_eq!(row.status, ComplianceRequirementStatus::NotEvaluated);
        assert_eq!(
            row.not_evaluated_reason,
            Some(KubernetesComplianceNotEvaluatedReason::NodeBenchmarkNotChecked)
        );
        Ok(())
    }

    #[test]
    fn without_kube_bench_the_framework_is_the_apis_alone_as_before() -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            node_benchmarks: Some(Vec::new()),
            ..cluster()?
        };
        let result = score_kubernetes_framework(CIS, &snapshot, &[], &[]);
        assert_eq!(result.requirements.len(), 27);
        assert_eq!(
            result.scope,
            kubernetes_compliance_framework_info(CIS).scope
        );
        Ok(())
    }

    #[test]
    fn a_managed_platforms_checks_are_scored_under_its_own_numbers() -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            provider: Some("EKS".to_string()),
            node_benchmarks: Some(vec![run(
                "ip-10-0-1-5",
                WORKER_EKS_1_8_0,
                "2026-11-19T10:00:00Z",
            )?]),
            ..cluster()?
        };
        let result = score_kubernetes_framework(CIS, &snapshot, &[], &[]);
        let rows: Vec<(&str, ComplianceRequirementStatus)> = result
            .requirements
            .get(27..)
            .unwrap_or_default()
            .iter()
            .map(|row| (row.requirement.as_str(), row.status))
            .collect();
        use ComplianceRequirementStatus::{Failing, Passing};
        assert_eq!(
            rows,
            [
                ("EKS 3.1.1", Passing),
                ("EKS 3.1.2", Passing),
                ("EKS 3.1.3", Passing),
                ("EKS 3.1.4", Passing),
                ("EKS 3.2.1", Passing),
                ("EKS 3.2.2", Passing),
                ("EKS 3.2.3", Passing),
                ("EKS 3.2.4", Failing),
                ("EKS 3.2.5", Passing),
                ("EKS 3.2.6", Passing),
                ("EKS 3.2.7", Passing),
                ("EKS 3.2.8", Passing),
                ("EKS 3.2.9", Failing),
            ]
        );
        Ok(())
    }

    #[test]
    fn leaves_every_other_framework_as_it_was() -> Result<(), String> {
        for framework in [
            KubernetesComplianceFramework::PssBaseline,
            KubernetesComplianceFramework::PssRestricted,
        ] {
            let with_runs = score_kubernetes_framework(framework, &cluster()?, &[], &[]);
            let without = score_kubernetes_framework(
                framework,
                &KubernetesComplianceSnapshot {
                    node_benchmarks: Some(Vec::new()),
                    ..cluster()?
                },
                &[],
                &[],
            );
            assert_eq!(with_runs, without, "{framework:?}");
        }
        Ok(())
    }

    #[test]
    fn a_forged_managed_benchmark_run_cannot_suppress_self_hosted_control_plane_checks(
    ) -> Result<(), String> {
        let mut snap = cluster()?;
        snap.provider = None;
        let mut runs = snap.node_benchmarks.unwrap_or_default();
        runs.push(run("fake-node", WORKER_GKE_1_9_0, "2099-01-01T00:00:00Z")?);
        snap.node_benchmarks = Some(runs);

        let result = score_kubernetes_framework(CIS, &snap, &[], &[]);
        // Must stay on the generic CIS family and keep control-plane checks evaluated.
        assert!(
            result
                .requirements
                .iter()
                .all(|req| !req.requirement.starts_with("GKE ")),
            "forged GKE run must not hijack self-hosted cluster benchmark family"
        );
        assert!(result
            .requirements
            .iter()
            .any(|req| req.requirement == "1.1.1"));
        Ok(())
    }
}
