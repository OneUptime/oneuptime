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

/// `OneUptimeAgentComponentWords`: what the page says of one of the agent's workloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OneUptimeAgentComponentWords {
    /// `why`: whose it is and why it needs what the controls fail.
    pub why: &'static str,
    /// `turnOff`: the value that removes it, in a sentence with `{{setting}}` drawn as
    /// code.
    pub turn_off: &'static str,
    /// `setting`.
    pub setting: &'static str,
    /// `secondTurnOff`: a second value, for the node collector's host metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_turn_off: Option<&'static str>,
    /// `secondSetting`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second_setting: Option<&'static str>,
}

/// `ONEUPTIME_AGENT_OWN_WORKLOAD`: said of any workload of the agent's, before what it
/// needs.
pub const ONEUPTIME_AGENT_OWN_WORKLOAD: &str =
    "This workload is the OneUptime Kubernetes agent's own.";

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

/// The node collector reading pod logs alone: a default install since #12452.
const NODE_COLLECTOR_POD_LOGS_WORDS: OneUptimeAgentComponentWords = OneUptimeAgentComponentWords {
    why: "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods through a read-only hostPath mount, which takes root where those node files belong to root.",
    turn_off: "{{setting}} reads pod logs through the Kubernetes API instead.",
    setting: "--set logs.mode=api",
    second_turn_off: None,
    second_setting: None,
};

/// The node collector reading host metrics alone: logs.mode=api with
/// hostMetrics.enabled.
const NODE_COLLECTOR_HOST_METRICS_WORDS: OneUptimeAgentComponentWords = OneUptimeAgentComponentWords {
    why: "The OneUptime Kubernetes agent's node collector reads host metrics from each node's /proc and /sys through read-only hostPath mounts, which takes root where those node files belong to root.",
    turn_off: "{{setting}} leaves out /proc and /sys.",
    setting: "--set hostMetrics.enabled=false",
    second_turn_off: None,
    second_setting: None,
};

/// `ONEUPTIME_AGENT_COMPONENT_WORDS`: the words of each component the page says why of;
/// none for `Other`.
pub fn one_uptime_agent_component_words(
    component: OneUptimeAgentComponent,
) -> Option<OneUptimeAgentComponentWords> {
    match component {
        // The node collector reading both, as getOneUptimeAgentWords picks it.
        OneUptimeAgentComponent::NodeCollector => Some(OneUptimeAgentComponentWords {
            why: "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods, and host metrics from its /proc and /sys, through read-only hostPath mounts, which takes root where those node files belong to root.",
            turn_off: NODE_COLLECTOR_POD_LOGS_WORDS.turn_off,
            setting: NODE_COLLECTOR_POD_LOGS_WORDS.setting,
            second_turn_off: Some(NODE_COLLECTOR_HOST_METRICS_WORDS.turn_off),
            second_setting: Some(NODE_COLLECTOR_HOST_METRICS_WORDS.setting),
        }),
        OneUptimeAgentComponent::Ebpf => Some(OneUptimeAgentComponentWords {
            why: "The OneUptime Kubernetes agent's eBPF instrumentation loads eBPF programs into each node's kernel to trace your services' requests without code changes, which takes a privileged container in the node's process namespace.",
            turn_off: "{{setting}} removes it.",
            setting: "--set ebpf.enabled=false",
            second_turn_off: None,
            second_setting: None,
        }),
        OneUptimeAgentComponent::Profiler => Some(OneUptimeAgentComponentWords {
            why: "The OneUptime Kubernetes agent's profiler samples the stacks of every process on each node with eBPF, which takes a privileged container in the node's process namespace.",
            turn_off: "{{setting}} removes it.",
            setting: "--set profiling.enabled=false",
            second_turn_off: None,
            second_setting: None,
        }),
        OneUptimeAgentComponent::NodeBenchmark => Some(OneUptimeAgentComponentWords {
            why: "The OneUptime Kubernetes agent's kube-bench reads each node's Kubernetes files and its processes' flags for the CIS benchmark's node controls, which takes root in the node's process namespace and read-only hostPath mounts.",
            turn_off: "{{setting}} removes it.",
            setting: "--set compliance.nodeBenchmark.enabled=false",
            second_turn_off: None,
            second_setting: None,
        }),
        OneUptimeAgentComponent::Other => None,
    }
}

/// `hasOneUptimeAgentReason`: whether the page can say why a component needs what the
/// controls fail.
pub fn has_one_uptime_agent_reason(component: Option<OneUptimeAgentComponent>) -> bool {
    component
        .and_then(one_uptime_agent_component_words)
        .is_some()
}

/// `getOneUptimeAgentWords`: what the page says of one of the agent's workloads - its
/// component's words, and for the node collector the words of what its pods read from
/// the node (#12522). With no word of that, from a server before it, the node collector
/// says both. One that reads neither says only that it is the agent's own (`None`).
pub fn get_one_uptime_agent_words(
    component: Option<OneUptimeAgentComponent>,
    node_reads: Option<&[OneUptimeAgentNodeRead]>,
) -> Option<OneUptimeAgentComponentWords> {
    let component = component?;
    let Some(node_reads) =
        node_reads.filter(|_| component == OneUptimeAgentComponent::NodeCollector)
    else {
        return one_uptime_agent_component_words(component);
    };
    let reads_pod_logs = node_reads.contains(&OneUptimeAgentNodeRead::PodLogs);
    let reads_host_metrics = node_reads.contains(&OneUptimeAgentNodeRead::HostMetrics);
    match (reads_pod_logs, reads_host_metrics) {
        (true, true) => one_uptime_agent_component_words(component),
        (true, false) => Some(NODE_COLLECTOR_POD_LOGS_WORDS),
        (false, true) => Some(NODE_COLLECTOR_HOST_METRICS_WORDS),
        (false, false) => None,
    }
}

#[cfg(test)]
mod tests;
