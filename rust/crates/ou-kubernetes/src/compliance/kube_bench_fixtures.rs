//! Node's `KubeBenchFixtures.ts`: what kube-bench v0.16.0 wrote on a real cluster
//! (#9873), each the termination message the kubernetes-agent chart's kube-bench
//! container wrote, on a kind v0.33 cluster of one control plane node and one worker.
//! The control plane node ran the generic benchmark; the worker ran each managed
//! platform's benchmark in turn. Kept as written: each check's number by its result.
//! Shared by the tests of the node benchmark, its scoring, the NSA/CISA guide and the
//! cluster's compliance.

/// `CONTROL_PLANE_CIS_1_12`.
pub const CONTROL_PLANE_CIS_1_12: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.12","targets":"master etcd controlplane node","pass":"1.1.1 1.1.2 1.1.3 1.1.4 1.1.5 1.1.6 1.1.7 1.1.8 1.1.11 1.1.13 1.1.14 1.1.15 1.1.16 1.1.17 1.1.18 1.1.19 1.2.2 1.2.4 1.2.6 1.2.7 1.2.8 1.2.10 1.2.12 1.2.13 1.2.14 1.2.21 1.2.22 1.2.23 1.2.24 1.2.25 1.2.26 1.3.3 1.3.4 1.3.5 1.3.6 1.3.7 1.4.2 2.1 2.2 2.3 2.4 2.5 2.6 4.1.2 4.1.5 4.1.6 4.1.10 4.2.1 4.2.2 4.2.3 4.2.6 4.2.10 4.3.1","fail":"1.1.12 1.2.5 1.2.15 1.2.16 1.2.17 1.2.18 1.2.19 1.2.30 1.3.2 1.4.1 4.1.1 4.1.9","warn":"","manual":"1.1.9 1.1.10 1.1.20 1.1.21 1.2.1 1.2.3 1.2.9 1.2.11 1.2.20 1.2.27 1.2.28 1.2.29 1.3.1 2.7 3.1.1 3.1.2 3.1.3 3.2.1 3.2.2 4.1.3 4.1.4 4.1.7 4.1.8 4.2.4 4.2.5 4.2.7 4.2.8 4.2.9 4.2.11 4.2.12 4.2.13 4.2.14"}"#;

/// `WORKER_CIS_1_12`.
pub const WORKER_CIS_1_12: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.12","targets":"node","pass":"4.1.2 4.1.5 4.1.6 4.1.10 4.2.1 4.2.2 4.2.3 4.2.6 4.2.10 4.3.1","fail":"4.1.1 4.1.9","warn":"","manual":"4.1.3 4.1.4 4.1.7 4.1.8 4.2.4 4.2.5 4.2.7 4.2.8 4.2.9 4.2.11 4.2.12 4.2.13 4.2.14"}"#;

/// `WORKER_EKS_1_8_0`.
pub const WORKER_EKS_1_8_0: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"eks-1.8.0","targets":"node","pass":"3.1.1 3.1.2 3.1.3 3.1.4 3.2.1 3.2.2 3.2.3 3.2.5 3.2.6 3.2.7 3.2.8","fail":"3.2.4 3.2.9","warn":"","manual":""}"#;

/// `WORKER_GKE_1_9_0`.
pub const WORKER_GKE_1_9_0: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"gke-1.9.0","targets":"node","pass":"3.1.3 3.1.4","fail":"3.1.1 3.1.2","warn":"","manual":""}"#;

/// `WORKER_AKS_1_8`.
pub const WORKER_AKS_1_8: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"aks-1.8","targets":"node","pass":"3.1.1 3.1.2 3.1.3 3.1.4 3.2.1 3.2.2 3.2.3 3.2.5 3.2.6 3.2.8","fail":"3.2.4 3.2.7 3.2.9","warn":"","manual":""}"#;

/// `WORKER_K3S_CIS_1_9`.
pub const WORKER_K3S_CIS_1_9: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"k3s-cis-1.9","targets":"node","pass":"4.1.5 4.1.6 4.1.8 4.2.1 4.2.2 4.2.3 4.2.6 4.2.9 4.2.10 4.2.11 4.3.1","fail":"4.1.3 4.1.4 4.1.7 4.2.4","warn":"4.1.1 4.1.2 4.1.9 4.1.10 4.2.7","manual":"4.2.5 4.2.8 4.2.12 4.2.13"}"#;

/// `KUBE_BENCH_COULD_NOT_FINISH`.
pub const KUBE_BENCH_COULD_NOT_FINISH: &str = r#"{"oneuptimeNodeBenchmark":1,"benchmark":"cis-1.12","error":"error looking for file /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: stat /etc/systemd/system/kubelet.service.d/10-kubeadm.conf: permission denied exit status 1"}"#;

/// `getAutomatedChecks`: the generic benchmark's automated checks kube-bench scored,
/// its pass, fail and warn lists in that order.
pub fn get_automated_checks(message: &str) -> Vec<String> {
    let parsed: serde_json::Value = serde_json::from_str(message).unwrap_or_default();
    ["pass", "fail", "warn"]
        .into_iter()
        .flat_map(|key| {
            parsed
                .get(key)
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .split(' ')
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}
