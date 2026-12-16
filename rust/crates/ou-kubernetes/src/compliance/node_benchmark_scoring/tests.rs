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
