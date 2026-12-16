//! Node's `KubernetesAgentWorkloads.test.ts` (#9929): the agent's chart labels
//! everything it makes with its chart, OneUptime and a component of its own, so a
//! finding on one of them says which of the agent's components it is and why it needs
//! what the control fails. (Its cases that score a cluster are the scoring's.)

use super::*;
use crate::compliance::rbac::KubernetesLabels;

/// `chartLabels(component)`: the labels the chart's default install made on kind.
fn chart_labels(component: &str) -> KubernetesLabels {
    [
        ("app.kubernetes.io/instance", "kb-agent"),
        ("app.kubernetes.io/managed-by", "Helm"),
        ("app.kubernetes.io/name", "kubernetes-agent"),
        ("app.kubernetes.io/part-of", "oneuptime"),
        ("app.kubernetes.io/version", "1.0.0"),
        ("helm.sh/chart", "kubernetes-agent-0.7.3"),
        ("component", component),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect()
}

const ALL_COMPONENTS: [OneUptimeAgentComponent; 5] = [
    OneUptimeAgentComponent::NodeCollector,
    OneUptimeAgentComponent::Ebpf,
    OneUptimeAgentComponent::Profiler,
    OneUptimeAgentComponent::NodeBenchmark,
    OneUptimeAgentComponent::Other,
];

// --- telling the agent's own workloads ---

#[test]
fn each_component_by_its_charts_labels_and_its_kind() {
    let components: Vec<Option<OneUptimeAgentComponent>> = [
        ("DaemonSet", "log-collector"),
        ("Deployment", "log-collector"),
        ("DaemonSet", "ebpf-instrument"),
        ("DaemonSet", "profiling"),
        ("CronJob", "node-benchmark"),
        ("Deployment", "metrics-collector"),
        ("Deployment", "ai-agent"),
        ("Deployment", "cost-prometheus"),
    ]
    .iter()
    .map(|(kind, component)| get_one_uptime_agent_component(kind, Some(&chart_labels(component))))
    .collect();
    assert_eq!(
        components,
        [
            Some(OneUptimeAgentComponent::NodeCollector),
            // The API-mode log tailer reads no node file.
            Some(OneUptimeAgentComponent::Other),
            Some(OneUptimeAgentComponent::Ebpf),
            Some(OneUptimeAgentComponent::Profiler),
            Some(OneUptimeAgentComponent::NodeBenchmark),
            Some(OneUptimeAgentComponent::Other),
            Some(OneUptimeAgentComponent::Other),
            Some(OneUptimeAgentComponent::Other),
        ]
    );
}

#[test]
fn a_workload_another_chart_made_is_not_the_agents_whatever_it_calls_its_component() {
    let with = |mut labels: KubernetesLabels, key: &str, value: &str| {
        labels.insert(key.to_string(), value.to_string());
        labels
    };
    for labels in [
        [("component".to_string(), "log-collector".to_string())]
            .into_iter()
            .collect(),
        with(
            chart_labels("log-collector"),
            "helm.sh/chart",
            "fluent-bit-0.47.0",
        ),
        with(
            chart_labels("ebpf-instrument"),
            "app.kubernetes.io/part-of",
            "acme",
        ),
        KubernetesLabels::new(),
    ] {
        assert_eq!(
            get_one_uptime_agent_component("DaemonSet", Some(&labels)),
            None,
            "{labels:?}"
        );
    }
    assert_eq!(get_one_uptime_agent_component("DaemonSet", None), None);
}

#[test]
fn says_why_of_the_components_that_need_what_a_control_fails_and_of_no_other() {
    let with_reason: Vec<OneUptimeAgentComponent> = ALL_COMPONENTS
        .into_iter()
        .filter(|component| has_one_uptime_agent_reason(Some(*component)))
        .collect();
    assert_eq!(
        with_reason,
        [
            OneUptimeAgentComponent::NodeCollector,
            OneUptimeAgentComponent::Ebpf,
            OneUptimeAgentComponent::Profiler,
            OneUptimeAgentComponent::NodeBenchmark,
        ]
    );
    assert!(!has_one_uptime_agent_reason(None));
    for words in ALL_COMPONENTS
        .into_iter()
        .filter_map(one_uptime_agent_component_words)
    {
        // `/^The OneUptime Kubernetes agent's .*\.$/`
        assert!(
            words.why.starts_with("The OneUptime Kubernetes agent's ") && words.why.ends_with('.')
        );
        assert!(words.turn_off.contains("{{setting}}"));
        // `/^--set [a-zA-Z.]+=[a-z]+$/`
        let (key, value) = words
            .setting
            .strip_prefix("--set ")
            .and_then(|setting| setting.split_once('='))
            .unwrap_or(("", ""));
        assert!(
            !key.is_empty() && key.chars().all(|c| c.is_ascii_alphabetic() || c == '.'),
            "{}",
            words.setting
        );
        assert!(
            !value.is_empty() && value.chars().all(|c| c.is_ascii_lowercase()),
            "{}",
            words.setting
        );
    }
}

#[test]
fn each_says_the_value_that_removes_it_as_the_chart_reads_it() {
    let settings: Vec<(OneUptimeAgentComponent, Vec<&str>)> = ALL_COMPONENTS
        .into_iter()
        .filter_map(|component| {
            one_uptime_agent_component_words(component).map(|words| {
                (
                    component,
                    [Some(words.setting), words.second_setting]
                        .into_iter()
                        .flatten()
                        .collect(),
                )
            })
        })
        .collect();
    assert_eq!(
        settings,
        [
            (
                OneUptimeAgentComponent::NodeCollector,
                vec!["--set logs.mode=api", "--set hostMetrics.enabled=false"],
            ),
            (
                OneUptimeAgentComponent::Ebpf,
                vec!["--set ebpf.enabled=false"]
            ),
            (
                OneUptimeAgentComponent::Profiler,
                vec!["--set profiling.enabled=false"]
            ),
            (
                OneUptimeAgentComponent::NodeBenchmark,
                vec!["--set compliance.nodeBenchmark.enabled=false"],
            ),
        ]
    );
}

// --- the node collector says what its pods read from the node (#12522) ---

const POD_LOGS: OneUptimeAgentNodeRead = OneUptimeAgentNodeRead::PodLogs;
const HOST_METRICS: OneUptimeAgentNodeRead = OneUptimeAgentNodeRead::HostMetrics;
const NODE_COLLECTOR: OneUptimeAgentComponent = OneUptimeAgentComponent::NodeCollector;

fn settings_of(words: Option<OneUptimeAgentComponentWords>) -> Vec<&'static str> {
    words
        .map(|words| {
            [Some(words.setting), words.second_setting]
                .into_iter()
                .flatten()
                .collect()
        })
        .unwrap_or_default()
}

fn reads(paths: &[Option<&str>]) -> Vec<OneUptimeAgentNodeRead> {
    get_node_collector_reads(paths.iter().copied())
}

#[test]
fn by_the_paths_its_pods_mount_from_the_node() {
    assert_eq!(reads(&[Some("/var/log/pods")]), [POD_LOGS]);
    assert_eq!(
        reads(&[
            Some("/var/log/pods"),
            Some("/proc"),
            Some("/sys"),
            Some("/")
        ]),
        [POD_LOGS, HOST_METRICS]
    );
    // logs.mode=api with hostMetrics.enabled.
    assert_eq!(
        reads(&[Some("/proc"), Some("/sys"), Some("/")]),
        [HOST_METRICS]
    );
    // Any one of the three is host metrics, however its path is spelled.
    assert_eq!(reads(&[Some("/proc/")]), [HOST_METRICS]);
    assert_eq!(reads(&[Some("/sys")]), [HOST_METRICS]);
    assert_eq!(reads(&[Some("/")]), [HOST_METRICS]);
    // The audit logs' directory, another log directory, or nothing is neither.
    assert!(reads(&[Some("/var/log/kubernetes")]).is_empty());
    assert!(reads(&[Some("/var/log")]).is_empty());
    assert!(reads(&[]).is_empty());
    assert!(reads(&[None, None, Some("")]).is_empty());
    // `/(.)\/+$/`: the slashes ending a path go; a path of slashes keeps one.
    assert_eq!(reads(&[Some("//")]), [HOST_METRICS]);
    assert_eq!(reads(&[Some(" /var/log/pods// ")]), [POD_LOGS]);
}

#[test]
fn a_node_collector_mounting_only_var_log_pods_names_pod_logs_alone_and_offers_only_logs_mode_api()
{
    let words = get_one_uptime_agent_words(Some(NODE_COLLECTOR), Some(&[POD_LOGS]));
    assert_eq!(
        words.map(|words| words.why),
        Some("The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods through a read-only hostPath mount, which takes root where those node files belong to root.")
    );
    assert!(words.is_some_and(|words| !words.why.contains("/proc")
        && !words.why.contains("/sys")
        && !words.why.contains("host metrics")));
    assert_eq!(settings_of(words), ["--set logs.mode=api"]);
    assert_eq!(
        words.map(|words| words.turn_off),
        Some("{{setting}} reads pod logs through the Kubernetes API instead.")
    );
}

#[test]
fn one_with_the_host_root_host_proc_and_host_sys_mounts_reads_as_it_did() {
    let both = one_uptime_agent_component_words(NODE_COLLECTOR);
    assert_eq!(
        get_one_uptime_agent_words(Some(NODE_COLLECTOR), Some(&[POD_LOGS, HOST_METRICS])),
        both
    );
    assert_eq!(
        both.map(|words| words.why),
        Some("The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods, and host metrics from its /proc and /sys, through read-only hostPath mounts, which takes root where those node files belong to root.")
    );
    assert_eq!(
        settings_of(both),
        ["--set logs.mode=api", "--set hostMetrics.enabled=false"]
    );
    // So does one from a server before #12522, which says nothing of what it reads.
    assert_eq!(get_one_uptime_agent_words(Some(NODE_COLLECTOR), None), both);
}

#[test]
fn one_reading_host_metrics_alone_names_them_alone_and_offers_only_host_metrics_enabled_false() {
    let words = get_one_uptime_agent_words(Some(NODE_COLLECTOR), Some(&[HOST_METRICS]));
    assert_eq!(
        words.map(|words| words.why),
        Some("The OneUptime Kubernetes agent's node collector reads host metrics from each node's /proc and /sys through read-only hostPath mounts, which takes root where those node files belong to root.")
    );
    assert_eq!(settings_of(words), ["--set hostMetrics.enabled=false"]);
    assert_eq!(
        words.map(|words| words.turn_off),
        Some("{{setting}} leaves out /proc and /sys.")
    );
}

#[test]
fn one_reading_neither_needs_nothing_a_control_fails_for_it_and_says_only_that_it_is_the_agents_own(
) {
    assert_eq!(
        get_one_uptime_agent_words(Some(NODE_COLLECTOR), Some(&[])),
        None
    );
    assert_eq!(
        ONEUPTIME_AGENT_OWN_WORKLOAD,
        "This workload is the OneUptime Kubernetes agent's own."
    );
}

#[test]
fn the_other_components_words_do_not_depend_on_it() {
    for component in [
        OneUptimeAgentComponent::Ebpf,
        OneUptimeAgentComponent::Profiler,
        OneUptimeAgentComponent::NodeBenchmark,
        OneUptimeAgentComponent::Other,
    ] {
        assert_eq!(
            get_one_uptime_agent_words(Some(component), Some(&[])),
            one_uptime_agent_component_words(component),
            "{component:?}"
        );
    }
    assert_eq!(get_one_uptime_agent_words(None, None), None);
}
