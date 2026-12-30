//! What the CIS benchmark's node and control plane controls score (#9873, Node's
//! `KubernetesNodeBenchmarkScoring`).
//!
//! kube-bench runs on a node per node group, and on a control plane node where the
//! cluster runs its own (`crate::node_benchmark`). Each node's newest run is what
//! counts: the CronJobs keep the last one's pod for its results, and a run that could
//! not finish after it is said, not scored. Runs of one benchmark family are scored
//! together - the family of the newest run - so a cluster moved from the generic
//! benchmark to EKS's is scored by EKS's once it runs, and the generic one's older pods
//! fall away.
//!
//! A check is scored when kube-bench scored it on a node: failing when a node fails it,
//! by that node; passing when nodes pass it and none fails; and not evaluated when
//! kube-bench could not check it anywhere. A check the benchmark marks manual is never
//! scored: the page lists it with the benchmark's other controls a person reviews.
//!
//! Pure: the scoring reads it, and its tests pin it.

use crate::compliance::api_types::{
    KubernetesComplianceNodeBenchmark, KubernetesComplianceNodeBenchmarkNode,
};
use crate::compliance::finding::{
    KubernetesComplianceDetail, KubernetesComplianceFinding, KubernetesComplianceObject,
};
use crate::compliance::snapshot::KubernetesComplianceNodeBenchmarkRun;
use crate::js_builtins::{date_parse, locale_compare_default};
use crate::node_benchmark::{
    get_node_benchmark_family, get_node_benchmark_requirement, is_node_benchmark_requirement,
    node_benchmark_for_provider, sort_check_ids, KubernetesNodeBenchmarkBlock, NodeBenchmarkFamily,
    NodeBenchmarkTarget, MANAGED_NODE_BENCHMARK_FAMILIES,
};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// `NodeBenchmarkScope`: the scope of a cluster's kube-bench runs that are scored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeBenchmarkScope {
    /// `family`.
    pub family: NodeBenchmarkFamily,
    /// `benchmark`: the benchmark the newest run scored, "eks-1.8.0".
    pub benchmark: String,
    /// `runs`: each node's newest run that finished with results, by node.
    pub runs: Vec<KubernetesComplianceNodeBenchmarkRun>,
    /// `failedRuns`: each node's newest run that could not finish, when newer than its
    /// results.
    pub failed_runs: Vec<KubernetesComplianceNodeBenchmarkRun>,
    /// `checks`: the scored checks any node reported, in the benchmark's order.
    pub checks: Vec<String>,
    /// `manual`: the checks the benchmark marks manual, never scored.
    pub manual: Vec<String>,
}

/// `finishedAt`: when a run finished, in milliseconds; 0 when it does not say, or says
/// what is no time.
fn finished_at(run: &KubernetesComplianceNodeBenchmarkRun) -> i64 {
    run.result
        .finished_at
        .as_deref()
        .filter(|time| !time.is_empty())
        .and_then(date_parse)
        .unwrap_or(0)
}

/// `compareNewest`: the newest first; of two finished at once, the one named first.
fn compare_newest(
    a: &KubernetesComplianceNodeBenchmarkRun,
    b: &KubernetesComplianceNodeBenchmarkRun,
) -> Ordering {
    finished_at(b)
        .cmp(&finished_at(a))
        .then_with(|| locale_compare_default(&a.pod.name, &b.pod.name))
}

/// `hasResults`: a run that finished, rather than one that says why it could not.
fn has_results(result: &KubernetesNodeBenchmarkBlock) -> bool {
    result.error.as_deref().is_none_or(str::is_empty)
}

/// Runs of the nodes, each node's first kept: `Map<node, run>` as Node fills one, in the
/// order the nodes came.
#[derive(Default)]
struct RunsByNode<'a> {
    nodes: BTreeSet<&'a str>,
    runs: Vec<&'a KubernetesComplianceNodeBenchmarkRun>,
}

impl<'a> RunsByNode<'a> {
    fn has(&self, node: &str) -> bool {
        self.nodes.contains(node)
    }

    fn set(&mut self, run: &'a KubernetesComplianceNodeBenchmarkRun) {
        if self.nodes.insert(run.node.as_str()) {
            self.runs.push(run);
        }
    }

    /// `Array.from(map.values()).sort(by node)`.
    fn by_node(self) -> Vec<KubernetesComplianceNodeBenchmarkRun> {
        let mut runs: Vec<KubernetesComplianceNodeBenchmarkRun> =
            self.runs.into_iter().cloned().collect();
        runs.sort_by(|a, b| locale_compare_default(&a.node, &b.node));
        runs
    }
}

/// `getNodeBenchmarkScope`: the runs that are scored - of the family of the newest run
/// kube-bench finished, each node's newest; `None` when no run of a benchmark the page
/// scores reached OneUptime.
#[cfg(test)]
fn get_node_benchmark_scope(
    runs: Option<&[KubernetesComplianceNodeBenchmarkRun]>,
) -> Option<NodeBenchmarkScope> {
    get_node_benchmark_scope_with_provider(runs, None, false)
}

/// `getNodeBenchmarkScope` constrained by the cluster's detected `provider`: a run
/// claiming a managed platform's benchmark family (`eks`, `gke`, `aks`) is ignored unless
/// the cluster's detected `provider` matches that managed family, preventing forged
/// managed-family runs from suppressing control-plane checks on self-hosted clusters.
pub fn get_node_benchmark_scope_for_provider(
    runs: Option<&[KubernetesComplianceNodeBenchmarkRun]>,
    provider: Option<&str>,
) -> Option<NodeBenchmarkScope> {
    get_node_benchmark_scope_with_provider(runs, provider, true)
}

fn get_node_benchmark_scope_with_provider(
    runs: Option<&[KubernetesComplianceNodeBenchmarkRun]>,
    provider: Option<&str>,
    enforce_provider_family: bool,
) -> Option<NodeBenchmarkScope> {
    let expected_managed_family = provider
        .and_then(node_benchmark_for_provider)
        .and_then(get_node_benchmark_family);
    let mut known: Vec<&KubernetesComplianceNodeBenchmarkRun> = runs
        .unwrap_or_default()
        .iter()
        .filter(|run| {
            if run.node.is_empty() {
                return false;
            }
            let Some(family) = get_node_benchmark_family(&run.result.benchmark) else {
                return false;
            };
            if enforce_provider_family && is_managed_node_benchmark_family(family) {
                return expected_managed_family == Some(family);
            }
            true
        })
        .collect();
    known.sort_by(|a, b| compare_newest(a, b));
    let newest = known
        .iter()
        .find(|run| has_results(&run.result))
        .or_else(|| known.first())?;
    let family = get_node_benchmark_family(&newest.result.benchmark)?;
    let mut scored = RunsByNode::default();
    let mut failed = RunsByNode::default();

    for run in &known {
        if get_node_benchmark_family(&run.result.benchmark) != Some(family) {
            continue;
        }
        if has_results(&run.result) {
            scored.set(run);
        } else if !scored.has(&run.node) {
            // Newest first: a failure is said only while no newer run has results.
            failed.set(run);
        }
    }

    let scored_runs = scored.by_node();
    // Only checks scored under a requirement a setting can name: one to turn off or
    // accept, and never one of the API's own (section 5).
    let is_scored_check =
        |id: &str| is_node_benchmark_requirement(&get_node_benchmark_requirement(family, id));
    let checks: Vec<String> = sort_check_ids(scored_runs.iter().flat_map(|run| {
        run.result
            .pass
            .iter()
            .chain(&run.result.fail)
            .chain(&run.result.warn)
            .map(String::as_str)
    }))
    .into_iter()
    .filter(|id| is_scored_check(id))
    .collect();
    let checked: BTreeSet<&str> = checks.iter().map(String::as_str).collect();
    let manual: Vec<String> = sort_check_ids(
        scored_runs
            .iter()
            .flat_map(|run| run.result.manual.iter().map(String::as_str)),
    )
    .into_iter()
    .filter(|id| is_scored_check(id) && !checked.contains(id.as_str()))
    .collect();

    Some(NodeBenchmarkScope {
        family,
        benchmark: newest.result.benchmark.clone(),
        runs: scored_runs,
        failed_runs: failed.by_node(),
        checks,
        manual,
    })
}

/// `isManagedNodeBenchmarkFamily`: a managed platform's family, whose control plane is
/// the provider's.
pub fn is_managed_node_benchmark_family(family: NodeBenchmarkFamily) -> bool {
    MANAGED_NODE_BENCHMARK_FAMILIES.contains(&family)
}

/// `readsControlPlane`: whether a run read the control plane - kube-bench found the API
/// server there.
pub fn reads_control_plane(run: &KubernetesComplianceNodeBenchmarkRun) -> bool {
    run.result.targets.contains(&NodeBenchmarkTarget::Master)
}

/// `NodeBenchmarkCheckResult`: how the scored runs stand on one check.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeBenchmarkCheckResult {
    /// `failing`: the nodes that fail it, by name.
    pub failing: Vec<String>,
    /// `passing`: the nodes that pass it.
    pub passing: Vec<String>,
}

/// `getNodeBenchmarkCheckResult`: how the scored runs stand on one check.
pub fn get_node_benchmark_check_result(
    scope: &NodeBenchmarkScope,
    check_id: &str,
) -> NodeBenchmarkCheckResult {
    let mut result = NodeBenchmarkCheckResult::default();
    for run in &scope.runs {
        if run.result.fail.iter().any(|id| id == check_id) {
            result.failing.push(run.node.clone());
        } else if run.result.pass.iter().any(|id| id == check_id) {
            result.passing.push(run.node.clone());
        }
    }
    result
}

/// `summarizeNodeBenchmark`: what the page says of the runs scored - each node's newest
/// run, its failure when one came after its results, the controls the benchmark marks
/// manual, and - where the cluster's platform has a benchmark of its own and kube-bench
/// ran the generic one - which to set. `None` when none ran.
pub fn summarize_node_benchmark(
    scope: Option<&NodeBenchmarkScope>,
    provider: Option<&str>,
) -> Option<KubernetesComplianceNodeBenchmark> {
    let scope = scope?;
    let targets_of = |run: &KubernetesComplianceNodeBenchmarkRun| -> Vec<String> {
        run.result
            .targets
            .iter()
            .map(|target| target.as_str().to_string())
            .collect()
    };
    let text = |value: &Option<String>| value.clone().filter(|value| !value.is_empty());
    // `Map<node, summary>`: a node set again keeps its place.
    let mut by_node: Vec<KubernetesComplianceNodeBenchmarkNode> = Vec::new();

    for run in &scope.runs {
        let summary = KubernetesComplianceNodeBenchmarkNode {
            node: run.node.clone(),
            benchmark: run.result.benchmark.clone(),
            targets: targets_of(run),
            finished_at: text(&run.result.finished_at),
            is_control_plane: reads_control_plane(run),
            error: None,
        };
        set_node(&mut by_node, summary);
    }

    for run in &scope.failed_runs {
        let scored = by_node.iter().find(|each| each.node == run.node);
        let summary = KubernetesComplianceNodeBenchmarkNode {
            node: run.node.clone(),
            benchmark: run.result.benchmark.clone(),
            targets: scored.map_or_else(|| targets_of(run), |scored| scored.targets.clone()),
            finished_at: text(&run.result.finished_at),
            is_control_plane: scored.is_some_and(|scored| scored.is_control_plane)
                || reads_control_plane(run),
            error: text(&run.result.error),
        };
        set_node(&mut by_node, summary);
    }

    by_node.sort_by(|a, b| locale_compare_default(&a.node, &b.node));
    let suggested = provider
        .filter(|provider| !provider.is_empty())
        .and_then(node_benchmark_for_provider);

    Some(KubernetesComplianceNodeBenchmark {
        benchmark: scope.benchmark.clone(),
        family: scope.family.as_str().to_string(),
        nodes: by_node,
        manual: scope
            .manual
            .iter()
            .map(|check_id| get_node_benchmark_requirement(scope.family, check_id))
            .collect(),
        suggested_benchmark: suggested
            .filter(|_| scope.family == NodeBenchmarkFamily::Cis)
            .map(str::to_string),
    })
}

/// `byNode.set(node, summary)`.
fn set_node(
    by_node: &mut Vec<KubernetesComplianceNodeBenchmarkNode>,
    summary: KubernetesComplianceNodeBenchmarkNode,
) {
    match by_node.iter_mut().find(|each| each.node == summary.node) {
        Some(slot) => *slot = summary,
        None => by_node.push(summary),
    }
}

/// `getNodeFinding`: a node a control fails on, as a finding names it - the node's own
/// page. Node's `details` defaults to none.
pub fn get_node_finding(
    node: &str,
    details: Vec<KubernetesComplianceDetail>,
) -> KubernetesComplianceFinding {
    KubernetesComplianceFinding {
        object: KubernetesComplianceObject {
            kind: "Node".to_string(),
            namespace: String::new(),
            name: node.to_string(),
        },
        details,
        ..KubernetesComplianceFinding::default()
    }
}

#[cfg(test)]
mod tests;
