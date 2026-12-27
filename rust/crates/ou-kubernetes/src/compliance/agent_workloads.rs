//! The OneUptime agent's own workloads, as the Compliance page says them (#9929, Node's
//! `KubernetesAgentWorkloads`).
//!
//! The kubernetes-agent chart runs a few workloads that need what the Pod Security
//! Standards and the CIS benchmark fail on purpose: the node collector mounts the
//! node's /var/log/pods, and with host metrics its /proc and /sys; the eBPF
//! instrumentation and the profiler run privileged in the node's process namespace;
//! kube-bench runs as root there with read-only mounts. Each is told by its workload's
//! labels; its finding says so, why it needs what it asks for, and the value that
//! removes it. The words are keys of the Dashboard's locales, verbatim.

use crate::compliance::rbac::{
    is_one_uptime_agent_object, KubernetesLabels, KubernetesRbacObjectMeta,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// `ONEUPTIME_AGENT_COMPONENT_LABEL`: the chart's own label on each of its workloads.
pub const ONEUPTIME_AGENT_COMPONENT_LABEL: &str = "component";

/// `OneUptimeAgentComponent`: the agent's workloads the page says why of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneUptimeAgentComponent {
    /// "node-collector": the DaemonSet that tails pod logs and reads host metrics.
    #[serde(rename = "node-collector")]
    NodeCollector,
    /// "ebpf": OpenTelemetry eBPF Instrumentation.
    #[serde(rename = "ebpf")]
    Ebpf,
    /// "profiler": the OpenTelemetry eBPF Profiler.
    #[serde(rename = "profiler")]
    Profiler,
    /// "node-benchmark": kube-bench, for the CIS benchmark's node controls.
    #[serde(rename = "node-benchmark")]
    NodeBenchmark,
    /// "other": any other workload the chart made.
    #[serde(rename = "other")]
    Other,
}

impl OneUptimeAgentComponent {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NodeCollector => "node-collector",
            Self::Ebpf => "ebpf",
            Self::Profiler => "profiler",
            Self::NodeBenchmark => "node-benchmark",
            Self::Other => "other",
        }
    }

    /// The component of a name.
    pub fn parse(value: &str) -> Option<Self> {
        [
            Self::NodeCollector,
            Self::Ebpf,
            Self::Profiler,
            Self::NodeBenchmark,
            Self::Other,
        ]
        .into_iter()
        .find(|component| component.as_str() == value)
    }
}

/// `getOneUptimeAgentComponent`: the agent's component a workload is, by its labels and
/// kind, or `None` for a workload the chart did not make. The API-mode log tailer is a
/// Deployment labelled log-collector too, and reads no node file.
pub fn get_one_uptime_agent_component(
    kind: &str,
    labels: Option<&KubernetesLabels>,
) -> Option<OneUptimeAgentComponent> {
    if !is_one_uptime_agent_object(KubernetesRbacObjectMeta { name: "", labels }) {
        return None;
    }
    let component = labels
        .and_then(|labels| labels.get(ONEUPTIME_AGENT_COMPONENT_LABEL))
        .map(String::as_str);
    Some(match component {
        Some("log-collector") if kind == "DaemonSet" => OneUptimeAgentComponent::NodeCollector,
        Some("ebpf-instrument") => OneUptimeAgentComponent::Ebpf,
        Some("profiling") => OneUptimeAgentComponent::Profiler,
        Some("node-benchmark") => OneUptimeAgentComponent::NodeBenchmark,
        _ => OneUptimeAgentComponent::Other,
    })
}

/// `OneUptimeAgentNodeRead`: what the node collector reads from its node (#12522), by
/// the hostPath volumes its pods mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OneUptimeAgentNodeRead {
    /// "pod-logs": from /var/log/pods.
    #[serde(rename = "pod-logs")]
    PodLogs,
    /// "host-metrics": from /proc and /sys, with the node's root for its filesystems.
    #[serde(rename = "host-metrics")]
    HostMetrics,
}

impl OneUptimeAgentNodeRead {
    /// As Node's enum writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PodLogs => "pod-logs",
            Self::HostMetrics => "host-metrics",
        }
    }
}

const POD_LOG_PATHS: [&str; 1] = ["/var/log/pods"];
const HOST_METRICS_PATHS: [&str; 3] = ["/", "/proc", "/sys"];

/// `toNodePath`: a node path as a hostPath volume may spell it, "/proc/" is "/proc" -
/// trimmed, then `/(.)\/+$/` replaced by `$1`: the slashes that end it dropped after
/// the leftmost character that can start the match (any but a line terminator).
fn to_node_path(path: &str) -> String {
    let trimmed = crate::js_builtins::trim(path);
    let without = trimmed.trim_end_matches('/');
    let slashes = trimmed.len() - without.len();
    if slashes == 0 {
        return trimmed.to_string();
    }
    let is_line_terminator = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    match without.chars().last() {
        Some(c) if !is_line_terminator(c) => without.to_string(),
        // All slashes, or a line ends just before them: the first slash is `(.)`.
        _ if slashes >= 2 => format!("{without}/"),
        _ => trimmed.to_string(),
    }
}

/// `getNodeCollectorReads`: what the node collector reads from its node, by the paths
/// its pods mount from it.
pub fn get_node_collector_reads<'a>(
    host_paths: impl IntoIterator<Item = Option<&'a str>>,
) -> Vec<OneUptimeAgentNodeRead> {
    let mounted: BTreeSet<String> = host_paths
        .into_iter()
        .flatten()
        .filter(|path| !path.is_empty())
        .map(to_node_path)
        .collect();
    let is_mounted = |path: &&str| mounted.contains(*path);
    let mut reads = Vec::new();
    if POD_LOG_PATHS.iter().any(is_mounted) {
        reads.push(OneUptimeAgentNodeRead::PodLogs);
    }
    if HOST_METRICS_PATHS.iter().any(is_mounted) {
        reads.push(OneUptimeAgentNodeRead::HostMetrics);
    }
    reads
}

#[cfg(test)]
mod tests;
