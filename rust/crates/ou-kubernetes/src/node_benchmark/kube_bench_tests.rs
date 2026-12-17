//! Node's `KubernetesNodeBenchmark.test.ts` and `KubernetesNodeBenchmarkPod.test.ts`:
//! what kube-bench found on a node, as its pod says it (#9873).
//!
//! The chart's kube-bench container writes each check's number by its result as its
//! termination message, and the inventory reads it into a block of the pod's spec. The
//! fixtures are what kube-bench v0.16.0 and the chart's own jq program wrote on a real
//! kind cluster, for the generic benchmark on a control plane node and a worker, and for
//! each managed platform's; and the pod the chart's workers CronJob ran there, encoded as
//! the collector's k8sobjects receiver sends it.

use super::*;
use crate::compliance::agent_workloads::{get_one_uptime_agent_component, OneUptimeAgentComponent};
use crate::compliance::kube_bench_fixtures::{
    CONTROL_PLANE_CIS_1_12, KUBE_BENCH_COULD_NOT_FINISH, WORKER_AKS_1_8, WORKER_CIS_1_12,
    WORKER_EKS_1_8_0, WORKER_GKE_1_9_0, WORKER_K3S_CIS_1_9,
};
use crate::compliance::rbac::KubernetesLabels;
use crate::inventory::{extract_inventory_resource, ExtractedRecord};
use crate::js::utf16_len;
use crate::js_builtins::number_to_string;
use crate::pod_security::to_pod_security;

const FINISHED_AT: &str = "2026-11-19T22:41:07Z";

/// What `readNodeBenchmarkMessage(message, FINISHED_AT)` stores.
fn read_value(message: &str) -> Result<Value, String> {
    read_node_benchmark_message(message, Some(FINISHED_AT))
        .ok_or_else(|| "The message was refused".to_string())
}

/// `read(message)`: the block, as the scoring reads it.
fn read(message: &str) -> Result<KubernetesNodeBenchmarkBlock, String> {
    serde_json::from_value(read_value(message)?).map_err(|error| error.to_string())
}

fn ids(list: &[&str]) -> Vec<String> {
    list.iter().map(|id| (*id).to_string()).collect()
}

// --- reading what kube-bench wrote on real nodes ---

#[test]
fn a_control_plane_nodes_generic_benchmark_every_target_it_found_running_each_check_by_its_result(
) -> Result<(), String> {
    let block = read(CONTROL_PLANE_CIS_1_12)?;

    assert_eq!(block.version, NODE_BENCHMARK_BLOCK_VERSION);
    assert_eq!(block.benchmark, "cis-1.12");
    assert_eq!(
        block.targets,
        [
            NodeBenchmarkTarget::Master,
            NodeBenchmarkTarget::Etcd,
            NodeBenchmarkTarget::ControlPlane,
            NodeBenchmarkTarget::Node,
        ]
    );
    assert_eq!(block.pass.len(), 53);
    assert_eq!(
        block.fail,
        ids(&[
            "1.1.12", "1.2.5", "1.2.15", "1.2.16", "1.2.17", "1.2.18", "1.2.19", "1.2.30", "1.3.2",
            "1.4.1", "4.1.1", "4.1.9",
        ])
    );
    assert!(block.warn.is_empty());
    assert_eq!(block.manual.len(), 32);
    assert!(block.manual.contains(&"3.2.1".to_string()));
    assert_eq!(
        block.finished_at.as_deref(),
        Some("2026-11-19T22:41:07.000Z")
    );
    assert_eq!(block.error, None);
    assert_eq!(read_value(CONTROL_PLANE_CIS_1_12)?.get("error"), None);
    Ok(())
}

#[test]
fn a_workers_generic_benchmark_the_node_target_alone_as_kube_bench_found_no_api_server_there(
) -> Result<(), String> {
    let block = read(WORKER_CIS_1_12)?;

    assert_eq!(block.targets, [NodeBenchmarkTarget::Node]);
    assert_eq!(
        block.pass,
        ids(&[
            "4.1.2", "4.1.5", "4.1.6", "4.1.10", "4.2.1", "4.2.2", "4.2.3", "4.2.6", "4.2.10",
            "4.3.1",
        ])
    );
    assert_eq!(block.fail, ids(&["4.1.1", "4.1.9"]));
    assert_eq!(
        block.manual,
        ids(&[
            "4.1.3", "4.1.4", "4.1.7", "4.1.8", "4.2.4", "4.2.5", "4.2.7", "4.2.8", "4.2.9",
            "4.2.11", "4.2.12", "4.2.13", "4.2.14",
        ])
    );
    Ok(())
}

#[test]
fn each_managed_platforms_benchmark_its_worker_node_section_numbered_its_own_way(
) -> Result<(), String> {
    let eks = read(WORKER_EKS_1_8_0)?;
    let gke = read(WORKER_GKE_1_9_0)?;
    let aks = read(WORKER_AKS_1_8)?;

    assert_eq!(
        (eks.benchmark.as_str(), eks.pass.len(), &eks.fail),
        ("eks-1.8.0", 11, &ids(&["3.2.4", "3.2.9"]))
    );
    assert_eq!(
        (gke.benchmark.as_str(), &gke.pass, &gke.fail),
        (
            "gke-1.9.0",
            &ids(&["3.1.3", "3.1.4"]),
            &ids(&["3.1.1", "3.1.2"])
        )
    );
    assert_eq!(
        (aks.benchmark.as_str(), aks.pass.len(), &aks.fail),
        ("aks-1.8", 10, &ids(&["3.2.4", "3.2.7", "3.2.9"]))
    );

    for block in [&eks, &gke, &aks] {
        assert_eq!(
            block.targets,
            [NodeBenchmarkTarget::Node],
            "{}",
            block.benchmark
        );
        assert!(block.manual.is_empty(), "{}", block.benchmark);
    }
    Ok(())
}

#[test]
fn a_benchmark_the_page_does_not_score_is_still_read_and_its_checks_kube_bench_skipped_kept_apart(
) -> Result<(), String> {
    let block = read(WORKER_K3S_CIS_1_9)?;

    assert_eq!(block.benchmark, "k3s-cis-1.9");
    assert_eq!(
        block.warn,
        ids(&["4.1.1", "4.1.2", "4.1.9", "4.1.10", "4.2.7"])
    );
    assert_eq!(get_node_benchmark_family(&block.benchmark), None);
    Ok(())
}

#[test]
fn a_run_kube_bench_could_not_finish_keeps_why_and_no_result() -> Result<(), String> {
    let block = read(KUBE_BENCH_COULD_NOT_FINISH)?;
    let error = block.error.as_deref().ok_or("no error")?;

    assert_eq!(block.benchmark, "cis-1.12");
    assert_eq!(
        error,
        "error looking for file /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: stat /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: permission denied exit status 1"
    );
    assert!(utf16_len(error) <= NODE_BENCHMARK_ERROR_MAX_LENGTH);
    assert_eq!(
        [&block.pass, &block.fail, &block.warn, &block.manual],
        [&Vec::<String>::new(); 4]
    );
    Ok(())
}

// --- refusing what is not the chart's message ---

#[test]
fn not_json_another_containers_message_another_version_or_no_benchmark() {
    for message in [
        "",
        "Completed",
        "panic: runtime error",
        r#"{"benchmark":"cis-1.12","pass":"1.1.1"}"#,
        r#"{"oneuptimeNodeBenchmark":2,"benchmark":"cis-1.12","pass":"1.1.1"}"#,
        r#"{"oneuptimeNodeBenchmark":"1","benchmark":"cis-1.12","pass":"1.1.1"}"#,
        r#"{"oneuptimeNodeBenchmark":1,"pass":"1.1.1"}"#,
        r#"{"oneuptimeNodeBenchmark":1,"benchmark":"CIS 1.12","pass":"1.1.1"}"#,
        r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis","pass":"1.1.1"}"#,
        r#"[{"oneuptimeNodeBenchmark":1}]"#,
    ] {
        assert_eq!(
            read_node_benchmark_message(message, None),
            None,
            "{message}"
        );
    }
}

#[test]
fn a_message_longer_than_the_kubelet_keeps_is_refused_never_read_in_part() {
    let pass: Vec<String> = (0..900).map(|index| format!("4.2.{index}")).collect();
    let long = json!({
        "oneuptimeNodeBenchmark": 1,
        "benchmark": "cis-1.12",
        "pass": pass.join(" "),
    })
    .to_string();

    assert!(utf16_len(&long) > NODE_BENCHMARK_MESSAGE_MAX_LENGTH);
    assert_eq!(read_node_benchmark_message(&long, None), None);
}

#[test]
fn a_run_that_reported_nothing_and_gave_no_reason_says_nothing() {
    assert_eq!(
        read_node_benchmark_message(
            r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.12","targets":"node","pass":"","fail":"","warn":"","manual":""}"#,
            None
        ),
        None
    );
}

#[test]
fn keeps_only_check_numbers_a_forged_or_broken_entry_is_dropped_never_shown() -> Result<(), String>
{
    let block = read(
        &json!({
            "oneuptimeNodeBenchmark": 1,
            "benchmark": "cis-1.12",
            "targets": "node policies managedservices /etc master",
            "pass": "4.2.1 ../etc/passwd <script>alert(1)</script> 4.2.x 4..2 4.2.1",
            "fail": "4.1.1 4.1.1",
            "warn": "",
            "manual": "",
        })
        .to_string(),
    )?;

    assert_eq!(block.pass, ids(&["4.2.1"]));
    assert_eq!(block.fail, ids(&["4.1.1"]));
    // Only the targets the page scores, in kube-bench's order.
    assert_eq!(
        block.targets,
        [NodeBenchmarkTarget::Master, NodeBenchmarkTarget::Node]
    );
    Ok(())
}

#[test]
fn a_check_said_both_passing_and_failing_reads_failing_and_a_scored_one_is_never_also_manual(
) -> Result<(), String> {
    let block = read(
        &json!({
            "oneuptimeNodeBenchmark": 1,
            "benchmark": "cis-1.12",
            "targets": "node",
            "pass": "4.2.1 4.2.2 4.2.3",
            "fail": "4.2.1",
            "warn": "4.2.2",
            "manual": "4.2.3 4.2.4",
        })
        .to_string(),
    )?;

    assert_eq!(block.fail, ids(&["4.2.1"]));
    assert_eq!(block.warn, ids(&["4.2.2"]));
    assert_eq!(block.pass, ids(&["4.2.3"]));
    assert_eq!(block.manual, ids(&["4.2.4"]));
    Ok(())
}

#[test]
fn an_error_is_one_line_keeps_its_end_where_a_log_says_what_stopped_it_and_takes_the_place_of_any_result(
) -> Result<(), String> {
    let block = read(
        &json!({
            "oneuptimeNodeBenchmark": 1,
            "benchmark": "eks-1.8.0",
            "error": format!("{} first line\n\n   second\tline exit status 1", "x".repeat(600)),
            "pass": "3.2.1",
        })
        .to_string(),
    )?;
    let error = block.error.as_deref().ok_or("no error")?;

    assert!(error.ends_with("x first line second line exit status 1"));
    assert_eq!(utf16_len(error), NODE_BENCHMARK_ERROR_MAX_LENGTH);
    assert!(block.pass.is_empty());
    Ok(())
}

#[test]
fn a_time_it_cannot_read_is_left_out() {
    let finished_at = |time: Option<&str>| {
        read_node_benchmark_message(WORKER_CIS_1_12, time)
            .and_then(|block| block.get("finishedAt").cloned())
    };

    assert_eq!(finished_at(Some("yesterday")), None);
    assert_eq!(finished_at(None), None);
}

// --- a stored block, read back ---

#[test]
fn reads_back_as_it_was_stored() -> Result<(), String> {
    let block = read_value(CONTROL_PLANE_CIS_1_12)?;
    let stored: Value = serde_json::from_str(&block.to_string()).map_err(|e| e.to_string())?;

    assert_eq!(to_node_benchmark_block(&stored), Some(block));
    assert_eq!(
        KubernetesNodeBenchmarkBlock::from_stored(&stored),
        Some(read(CONTROL_PLANE_CIS_1_12)?)
    );
    Ok(())
}

#[test]
fn another_version_or_a_block_that_is_not_one_reads_as_none() -> Result<(), String> {
    let block = read_value(WORKER_CIS_1_12)?;
    let mut other_version = block.clone();
    if let Some(map) = other_version.as_object_mut() {
        map.insert("version".into(), json!(2));
    }

    assert_eq!(to_node_benchmark_block(&other_version), None);
    assert_eq!(to_node_benchmark_block(&Value::Null), None);
    assert_eq!(to_node_benchmark_block(&json!("cis-1.12")), None);
    assert_eq!(to_node_benchmark_block(&json!([block])), None);
    Ok(())
}

#[test]
fn a_tampered_list_keeps_only_the_check_numbers_in_it() {
    assert_eq!(
        to_node_benchmark_block(&json!({
            "version": NODE_BENCHMARK_BLOCK_VERSION,
            "benchmark": "cis-1.12",
            "targets": ["node", 4],
            "pass": ["4.2.1", { "id": "4.2.2" }, 7, "4.2.10", "4.2.9"],
            "fail": "not a list",
            "warn": [],
            "manual": [],
        })),
        Some(json!({
            "version": NODE_BENCHMARK_BLOCK_VERSION,
            "benchmark": "cis-1.12",
            "targets": ["node"],
            "pass": ["4.2.1", "4.2.9", "4.2.10"],
            "fail": [],
            "warn": [],
            "manual": [],
        }))
    );
}

// --- telling the chart's kube-bench pods ---

#[test]
fn by_their_component_label_alone() {
    let labels = |value: Value| value.as_object().cloned().unwrap_or_default();

    assert!(is_node_benchmark_pod(&labels(
        json!({ "component": "node-benchmark" })
    )));
    assert!(!is_node_benchmark_pod(&labels(
        json!({ "component": "log-collector" })
    )));
    assert!(!is_node_benchmark_pod(&labels(
        json!({ "app": "kube-bench" })
    )));
    // null and undefined: `(labels || {})`.
    assert!(!is_node_benchmark_pod(&Map::new()));
}

// --- benchmarks, their families, and the requirements their checks are scored under ---

#[test]
fn the_generic_benchmark_and_each_managed_platforms_are_families_the_others_are_not_scored() {
    let families: Vec<(&str, Option<NodeBenchmarkFamily>)> = [
        "cis-1.12",
        "cis-1.11",
        "cis-1.10",
        "eks-1.8.0",
        "gke-1.9.0",
        "aks-1.8",
        "k3s-cis-1.9",
        "rke2-cis-1.9",
        "rh-1.9",
        "ack-1.0",
    ]
    .into_iter()
    .map(|benchmark| (benchmark, get_node_benchmark_family(benchmark)))
    .collect();

    assert_eq!(
        families,
        [
            ("cis-1.12", Some(NodeBenchmarkFamily::Cis)),
            ("cis-1.11", Some(NodeBenchmarkFamily::Cis)),
            ("cis-1.10", Some(NodeBenchmarkFamily::Cis)),
            ("eks-1.8.0", Some(NodeBenchmarkFamily::Eks)),
            ("gke-1.9.0", Some(NodeBenchmarkFamily::Gke)),
            ("aks-1.8", Some(NodeBenchmarkFamily::Aks)),
            ("k3s-cis-1.9", None),
            ("rke2-cis-1.9", None),
            ("rh-1.9", None),
            ("ack-1.0", None),
        ]
    );
}

#[test]
fn a_managed_platforms_check_is_named_with_its_platform_so_3_2_1_is_never_the_generic_benchmarks() {
    assert_eq!(
        get_node_benchmark_requirement(NodeBenchmarkFamily::Cis, "4.2.1"),
        "4.2.1"
    );
    assert_eq!(
        get_node_benchmark_requirement(NodeBenchmarkFamily::Eks, "3.2.1"),
        "EKS 3.2.1"
    );
    assert_eq!(
        get_node_benchmark_requirement(NodeBenchmarkFamily::Gke, "3.1.1"),
        "GKE 3.1.1"
    );
    assert_eq!(
        get_node_benchmark_requirement(NodeBenchmarkFamily::Aks, "3.2.9"),
        "AKS 3.2.9"
    );
}

#[test]
fn a_requirement_names_its_family_and_check_back() {
    assert_eq!(
        read_node_benchmark_requirement("1.2.15"),
        Some((NodeBenchmarkFamily::Cis, "1.2.15".to_string()))
    );
    assert_eq!(
        read_node_benchmark_requirement("2.1"),
        Some((NodeBenchmarkFamily::Cis, "2.1".to_string()))
    );
    assert_eq!(
        read_node_benchmark_requirement("EKS 3.2.1"),
        Some((NodeBenchmarkFamily::Eks, "3.2.1".to_string()))
    );

    // Section 5 is the API's; a platform's own checks are its section 3.
    for requirement in [
        "5.1.1",
        "EKS 4.1.1",
        "GKE 5.1.1",
        "3",
        // A group's number is no check's: etcd's checks have two parts, the rest three.
        "4.1",
        "1.2",
        "2.1.1",
        "EKS 3.2",
        "4.1.1.1",
        "Privileged Containers",
        "",
    ] {
        assert_eq!(
            (requirement, is_node_benchmark_requirement(requirement)),
            (requirement, false)
        );
    }
}

#[test]
fn each_managed_platforms_cluster_is_pointed_at_its_newest_benchmark() {
    assert_eq!(
        NODE_BENCHMARK_FOR_PROVIDER,
        [
            ("EKS", "eks-1.8.0"),
            ("GKE", "gke-1.9.0"),
            ("AKS", "aks-1.8")
        ]
    );
}

#[test]
fn a_benchmarks_name_as_kube_bench_names_its_configuration() {
    assert!(is_node_benchmark_name("cis-1.12"));
    assert!(is_node_benchmark_name("eks-stig-kubernetes-v1r6"));
    assert!(!is_node_benchmark_name("../cfg"));
    assert!(!is_node_benchmark_name("cis 1.12"));
    // 12, a number: no name, so a message naming its benchmark so is refused.
    assert_eq!(
        read_node_benchmark_message(
            r#"{"oneuptimeNodeBenchmark":1,"benchmark":12,"pass":"4.2.1"}"#,
            None
        ),
        None
    );
}

#[test]
fn check_numbers_sort_as_numbers_each_once() {
    assert_eq!(
        sort_check_ids(["1.2.10", "1.2.9", "2.1", "1.10.1", "1.2.9"]),
        ids(&["1.2.9", "1.2.10", "1.10.1", "2.1"])
    );
}

// --- as Node's own module reads them: cases the check against it found ---

/// A message of the chart's version and benchmark, with `extra`'s keys.
fn message_with(extra: Value) -> String {
    let mut message = json!({ "oneuptimeNodeBenchmark": 1, "benchmark": "cis-1.12" });
    if let (Some(map), Some(extra)) = (message.as_object_mut(), extra.as_object()) {
        map.extend(extra.clone());
    }
    message.to_string()
}

fn field(message: &str, finished_at: Option<&str>, key: &str) -> Option<Value> {
    read_node_benchmark_message(message, finished_at).and_then(|block| block.get(key).cloned())
}

#[test]
fn lists_split_on_javascripts_whitespace_u_feff_among_it_and_u_0085_not() {
    assert_eq!(
        field(
            &message_with(json!({ "pass": "4.2.1\u{feff}4.2.2" })),
            None,
            "pass"
        ),
        Some(json!(["4.2.1", "4.2.2"]))
    );
    assert_eq!(
        read_node_benchmark_message(&message_with(json!({ "pass": "4.2.1\u{85}4.2.2" })), None),
        None
    );
    assert_eq!(
        field(
            &message_with(json!({ "pass": "4.2.1\u{85}4.2.2 4.2.3" })),
            None,
            "pass"
        ),
        Some(json!(["4.2.3"]))
    );
    assert_eq!(
        field(
            &message_with(json!({ "targets": "master\u{feff}node\u{85}etcd", "pass": "4.2.1" })),
            None,
            "targets"
        ),
        Some(json!(["master"]))
    );
}

#[test]
fn the_message_is_trimmed_as_javascript_trims() {
    let message = message_with(json!({ "pass": "4.2.1" }));

    assert_eq!(
        field(&format!("\u{feff}{message}"), None, "pass"),
        Some(json!(["4.2.1"]))
    );
    assert_eq!(
        read_node_benchmark_message(&format!("\u{85}{message}"), None),
        None
    );
}

#[test]
fn an_error_keeps_its_last_300_utf16_units_and_javascripts_whitespace_is_what_it_collapses(
) -> Result<(), String> {
    let error = |text: &str| -> Result<String, String> {
        field(&message_with(json!({ "error": text })), None, "error")
            .and_then(|error| error.as_str().map(str::to_string))
            .ok_or_else(|| format!("no error from {text}"))
    };

    assert_eq!(error(&"\u{1f600}".repeat(200))?, "\u{1f600}".repeat(150));
    // Node keeps the low half of the emoji the cut falls in, which no Rust string holds.
    let halved = error(&format!("{}c", "\u{1f600}b".repeat(100)))?;
    assert_eq!(halved, format!("b{}c", "\u{1f600}b".repeat(99)));
    assert_eq!(utf16_len(&halved), NODE_BENCHMARK_ERROR_MAX_LENGTH - 1);
    assert_eq!(error("a\u{85}b\u{feff}c\u{a0} d")?, "a\u{85}b c d");
    Ok(())
}

#[test]
fn a_time_is_read_as_new_date_reads_it_and_written_as_to_iso_string_writes_it() {
    let message = message_with(json!({ "pass": "4.2.1" }));
    for (time, read) in [
        ("2026-11-19T22:41:07", Some("2026-11-19T22:41:07.000Z")),
        ("2026-02-30", Some("2026-03-02T00:00:00.000Z")),
        ("2016-12-31T23:59:60Z", None),
        (" 2026-11-19T22:41:07Z", None),
        (
            "+275760-09-13T00:00:00.000Z",
            Some("+275760-09-13T00:00:00.000Z"),
        ),
        ("2026", Some("2026-01-01T00:00:00.000Z")),
        (
            "Thu, 19 Nov 2026 22:41:07 GMT",
            Some("2026-11-19T22:41:07.000Z"),
        ),
        ("2026-11-19T24:00:00Z", Some("2026-11-20T00:00:00.000Z")),
        (
            "-000001-01-01T00:00:00Z",
            Some("-000001-01-01T00:00:00.000Z"),
        ),
        ("0000-01-01T00:00:00Z", Some("0000-01-01T00:00:00.000Z")),
        (
            "+010000-01-01T00:00:00Z",
            Some("+010000-01-01T00:00:00.000Z"),
        ),
        (
            "2026-11-19T22:41:07.123456Z",
            Some("2026-11-19T22:41:07.123Z"),
        ),
        (
            "2026-11-19T23:41:07+01:00",
            Some("2026-11-19T22:41:07.000Z"),
        ),
    ] {
        assert_eq!(
            field(&message, Some(time), "finishedAt"),
            read.map(|read| json!(read)),
            "{time}"
        );
    }
}

// ---------------------------------------------------------------------------
// A kube-bench pod read into the inventory (`KubernetesNodeBenchmarkPod.test.ts`)
// ---------------------------------------------------------------------------
//
// The fixture is the pod the chart's workers CronJob ran on a kind cluster (`kubectl
// get pod -o json`, its script and managed fields left out), encoded as the collector's
// k8sobjects receiver sends it. The inventory reads its kube-bench container's
// termination message whole into spec.nodeBenchmark: the message every other page shows
// is cut to a kilobyte, and a control plane node's results are near one.

/// `RESULTS`.
const RESULTS: &str = "{\"oneuptimeNodeBenchmark\":1,\"benchmark\":\"cis-1.12\",\"targets\":\"node\",\"pass\":\"4.1.2 4.1.5 4.1.6 4.1.10 4.2.1 4.2.2 4.2.3 4.2.6 4.2.10 4.3.1\",\"fail\":\"4.1.1 4.1.9\",\"warn\":\"\",\"manual\":\"4.1.3 4.1.4 4.1.7 4.1.8 4.2.4 4.2.5 4.2.7 4.2.8 4.2.9 4.2.11 4.2.12 4.2.13 4.2.14\"}\n";

/// `LABELS`.
fn labels() -> Value {
    json!({
        "app.kubernetes.io/instance": "kb-agent",
        "app.kubernetes.io/managed-by": "Helm",
        "app.kubernetes.io/name": "kubernetes-agent",
        "app.kubernetes.io/part-of": "oneuptime",
        "app.kubernetes.io/version": "1.0.0",
        "batch.kubernetes.io/job-name": "kb-agent-kubernetes-agent-kube-bench-workers-now",
        "component": "node-benchmark",
        "helm.sh/chart": "kubernetes-agent-0.7.3",
        "job-name": "kb-agent-kubernetes-agent-kube-bench-workers-now",
        "oneuptime.com/node-group": "workers",
    })
}

/// `kubeBenchPod(overrides)`'s overrides.
#[derive(Default)]
struct PodOverrides {
    labels: Option<Value>,
    container_name: Option<&'static str>,
    state: Option<Value>,
}

/// `kubeBenchPod(overrides)`.
fn kube_bench_pod(overrides: PodOverrides) -> Value {
    let container_name = overrides.container_name.unwrap_or("kube-bench");
    json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": "kb-agent-kubernetes-agent-kube-bench-workers-now-rqx84",
            "namespace": "oneuptime-agent",
            "uid": "8c68e43f-2c02-4340-8a6a-e22d0ca337ab",
            "labels": overrides.labels.unwrap_or_else(labels),
            "ownerReferences": [
                {
                    "apiVersion": "batch/v1",
                    "blockOwnerDeletion": true,
                    "controller": true,
                    "kind": "Job",
                    "name": "kb-agent-kubernetes-agent-kube-bench-workers-now",
                    "uid": "85146adb-028d-498f-ba38-3461c12af272",
                },
            ],
            "creationTimestamp": "2026-11-19T23:06:58Z",
        },
        "spec": {
            "serviceAccountName": "kb-agent-kubernetes-agent-node-benchmark",
            "automountServiceAccountToken": false,
            "enableServiceLinks": false,
            "hostPID": true,
            "restartPolicy": "Never",
            "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
            "nodeName": "kb-9873-worker",
            "nodeSelector": { "kubernetes.io/os": "linux" },
            "volumes": [
                { "emptyDir": { "sizeLimit": "32Mi" }, "name": "tmp" },
                { "hostPath": { "path": "/etc/kubernetes", "type": "" }, "name": "etc-kubernetes" },
                { "hostPath": { "path": "/var/lib/kubelet", "type": "" }, "name": "var-lib-kubelet" },
                { "hostPath": { "path": "/etc/systemd", "type": "" }, "name": "etc-systemd" },
                { "hostPath": { "path": "/lib/systemd", "type": "" }, "name": "lib-systemd" },
            ],
            "containers": [
                {
                    "name": container_name,
                    "image": "docker.io/aquasec/kube-bench:v0.16.0",
                    "imagePullPolicy": "IfNotPresent",
                    "command": ["/bin/sh", "-c"],
                    "args": ["set -u"],
                    "env": [{ "name": "BENCHMARK", "value": "cis-1.12" }],
                    "securityContext": {
                        "allowPrivilegeEscalation": false,
                        "capabilities": { "add": ["DAC_OVERRIDE"], "drop": ["ALL"] },
                        "privileged": false,
                        "readOnlyRootFilesystem": true,
                        "runAsUser": 0,
                    },
                    "resources": {
                        "limits": { "cpu": "500m", "memory": "256Mi" },
                        "requests": { "cpu": "50m", "memory": "64Mi" },
                    },
                    "terminationMessagePath": "/dev/termination-log",
                    "terminationMessagePolicy": "File",
                },
            ],
        },
        "status": {
            "phase": "Succeeded",
            "containerStatuses": [
                {
                    "containerID": "containerd://d653a394d173748ce1d44e49ac4eed11276a3d3c8021b617553680b2239c0cca",
                    "image": "docker.io/aquasec/kube-bench:v0.16.0",
                    "lastState": {},
                    "name": container_name,
                    "ready": false,
                    "restartCount": 0,
                    "started": false,
                    "state": overrides.state.unwrap_or_else(|| json!({
                        "terminated": {
                            "containerID": "containerd://d653a394d173748ce1d44e49ac4eed11276a3d3c8021b617553680b2239c0cca",
                            "exitCode": 0,
                            "finishedAt": "2026-11-19T23:07:02Z",
                            "message": RESULTS,
                            "reason": "Completed",
                            "startedAt": "2026-11-19T23:06:59Z",
                        },
                    })),
                },
            ],
        },
    })
}

/// `toOtlpAnyValue`: a plain value as an OTLP AnyValue, the way the collector's JSON
/// encoder writes it (an int64 is a string in OTLP/JSON).
fn to_otlp_any_value(value: &Value) -> Value {
    match value {
        Value::Null => json!({}),
        Value::Array(items) => {
            json!({ "arrayValue": { "values": items.iter().map(to_otlp_any_value).collect::<Vec<_>>() } })
        }
        Value::Object(entries) => json!({
            "kvlistValue": {
                "values": entries
                    .iter()
                    .map(|(key, value)| json!({ "key": key, "value": to_otlp_any_value(value) }))
                    .collect::<Vec<_>>(),
            },
        }),
        Value::Number(number) => match number.as_f64() {
            Some(float) if float.fract() == 0.0 => json!({ "intValue": number_to_string(float) }),
            _ => json!({ "doubleValue": number }),
        },
        Value::Bool(flag) => json!({ "boolValue": flag }),
        Value::String(text) => json!({ "stringValue": text }),
    }
}

/// `extract(pod)`: the pod's record, seen at 2026-11-19T23:10:00.000Z.
fn extract(pod: &Value) -> Result<ExtractedRecord, String> {
    let last_seen_at = "2026-11-19T23:10:00.000Z"
        .parse()
        .map_err(|error: chrono::ParseError| error.to_string())?;
    extract_inventory_resource(
        "pods",
        &to_otlp_any_value(pod).to_string(),
        last_seen_at,
        None,
    )
    .ok_or_else(|| "The pod was not read".to_string())
}

/// The pod's stored spec field, as Node reads `(record.resource.spec || {})[key]`.
fn spec_field<'a>(record: &'a ExtractedRecord, key: &str) -> Option<&'a Value> {
    record.resource.spec.as_ref().and_then(|spec| spec.get(key))
}

/// `storedBlock(record)`.
fn stored_block(record: &ExtractedRecord) -> Option<Value> {
    spec_field(record, "nodeBenchmark").and_then(to_node_benchmark_block)
}

#[test]
fn keeps_what_kube_bench_found_on_its_node_and_when_on_the_pods_stored_spec() -> Result<(), String>
{
    let record = extract(&kube_bench_pod(PodOverrides::default()))?;

    assert_eq!(record.resource.kind, "Pod");
    assert_eq!(record.resource.phase.as_deref(), Some("Succeeded"));
    assert_eq!(
        spec_field(&record, "nodeName"),
        Some(&json!("kb-9873-worker"))
    );
    assert_eq!(
        stored_block(&record),
        Some(json!({
            "version": 1,
            "benchmark": "cis-1.12",
            "targets": ["node"],
            "pass": [
                "4.1.2", "4.1.5", "4.1.6", "4.1.10", "4.2.1", "4.2.2", "4.2.3", "4.2.6", "4.2.10",
                "4.3.1",
            ],
            "fail": ["4.1.1", "4.1.9"],
            "warn": [],
            "manual": [
                "4.1.3", "4.1.4", "4.1.7", "4.1.8", "4.2.4", "4.2.5", "4.2.7", "4.2.8", "4.2.9",
                "4.2.11", "4.2.12", "4.2.13", "4.2.14",
            ],
            "finishedAt": "2026-11-19T23:07:02.000Z",
        }))
    );
    Ok(())
}

#[test]
fn reads_a_message_longer_than_the_kilobyte_every_page_cuts_a_containers_message_to(
) -> Result<(), String> {
    let pass: Vec<String> = (0..200).map(|index| format!("1.2.{}", index + 1)).collect();
    let message = json!({
        "oneuptimeNodeBenchmark": 1,
        "benchmark": "cis-1.12",
        "targets": "master node",
        "pass": pass.join(" "),
        "fail": "",
        "warn": "",
        "manual": "",
    })
    .to_string();

    assert!(utf16_len(&message) > 1024);

    let block = stored_block(&extract(&kube_bench_pod(PodOverrides {
        state: Some(json!({
            "terminated": {
                "exitCode": 0,
                "finishedAt": "2026-11-19T23:07:02Z",
                "message": message,
                "reason": "Completed",
            },
        })),
        ..PodOverrides::default()
    }))?);

    assert_eq!(
        block
            .as_ref()
            .and_then(|block| block.get("pass"))
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(200)
    );
    Ok(())
}

#[test]
fn keeps_why_a_run_could_not_finish() -> Result<(), String> {
    let block = stored_block(&extract(&kube_bench_pod(PodOverrides {
        state: Some(json!({
            "terminated": {
                "exitCode": 1,
                "finishedAt": "2026-11-19T23:22:40Z",
                "message": "{\"oneuptimeNodeBenchmark\":1,\"benchmark\":\"cis-1.12\",\"error\":\"error looking for file /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: stat /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: permission denied exit status 1\"}\n",
                "reason": "Error",
            },
        })),
        ..PodOverrides::default()
    }))?)
    .ok_or("no block")?;

    assert!(block
        .get("error")
        .and_then(Value::as_str)
        .is_some_and(|error| error.ends_with("permission denied exit status 1")));
    assert_eq!(block.get("pass"), Some(&json!([])));
    Ok(())
}

#[test]
fn keeps_nothing_while_kube_bench_still_runs() -> Result<(), String> {
    assert_eq!(
        stored_block(&extract(&kube_bench_pod(PodOverrides {
            state: Some(json!({ "running": { "startedAt": "2026-11-19T23:06:59Z" } })),
            ..PodOverrides::default()
        }))?),
        None
    );
    Ok(())
}

#[test]
fn reads_only_the_charts_kube_bench_pods_and_only_their_kube_bench_container() -> Result<(), String>
{
    let other_pod = extract(&kube_bench_pod(PodOverrides {
        labels: Some(json!({ "app": "api", "component": "web" })),
        ..PodOverrides::default()
    }))?;
    let other_container = extract(&kube_bench_pod(PodOverrides {
        container_name: Some("sidecar"),
        ..PodOverrides::default()
    }))?;

    assert_eq!(spec_field(&other_pod, "nodeBenchmark"), None);
    assert_eq!(stored_block(&other_container), None);
    Ok(())
}

#[test]
fn a_pod_that_writes_something_else_as_its_message_keeps_nothing() -> Result<(), String> {
    assert_eq!(
        stored_block(&extract(&kube_bench_pod(PodOverrides {
            state: Some(json!({
                "terminated": { "exitCode": 0, "message": "all checks passed", "reason": "Completed" },
            })),
            ..PodOverrides::default()
        }))?),
        None
    );
    Ok(())
}

#[test]
fn its_security_block_says_what_the_pod_security_standards_will_fail_it_on_and_whose_it_is(
) -> Result<(), String> {
    let record = extract(&kube_bench_pod(PodOverrides::default()))?;
    let security = spec_field(&record, "security")
        .and_then(to_pod_security)
        .ok_or("no security block")?;
    let container = security.containers.first().ok_or("no container")?;

    assert_eq!(security.host_pid, Some(true));
    assert_eq!(security.automount_service_account_token, Some(false));
    assert_eq!(
        security
            .volumes
            .iter()
            .filter(|volume| volume.volume_type == "hostPath")
            .map(|volume| volume.host_path.as_deref())
            .collect::<Vec<_>>(),
        [
            Some("/etc/kubernetes"),
            Some("/var/lib/kubelet"),
            Some("/etc/systemd"),
            Some("/lib/systemd"),
        ]
    );
    assert_eq!(container.run_as_user, Some(0));
    assert_eq!(container.capabilities_add, Some(ids(&["DAC_OVERRIDE"])));
    // Its limits are read too (#9875), with the marker a block from before has not.
    assert_eq!(security.resources_read, Some(true));
    assert_eq!(container.limits, Some(ids(&["cpu", "memory"])));
    // The agent's own: kube-bench's pods carry the chart's labels whole (#9929).
    let chart_labels: KubernetesLabels =
        serde_json::from_value(labels()).map_err(|error| error.to_string())?;
    assert_eq!(
        get_one_uptime_agent_component("CronJob", Some(&chart_labels)),
        Some(OneUptimeAgentComponent::NodeBenchmark)
    );
    Ok(())
}
