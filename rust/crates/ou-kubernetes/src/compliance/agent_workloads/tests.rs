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
    for component in [
        OneUptimeAgentComponent::NodeCollector,
        OneUptimeAgentComponent::Ebpf,
        OneUptimeAgentComponent::Profiler,
        OneUptimeAgentComponent::NodeBenchmark,
        OneUptimeAgentComponent::Other,
    ] {
        assert_eq!(
            OneUptimeAgentComponent::parse(component.as_str()),
            Some(component)
        );
    }
    assert_eq!(OneUptimeAgentComponent::parse("unknown"), None);
    assert_eq!(OneUptimeAgentNodeRead::PodLogs.as_str(), "pod-logs");
    assert_eq!(OneUptimeAgentNodeRead::HostMetrics.as_str(), "host-metrics");
}

// --- a finding on the agent's own workload says whose it is ---

mod scored {
    use super::*;
    use crate::compliance::api_types::ComplianceRequirementStatus;
    use crate::compliance::finding::{
        KubernetesComplianceAgentObject, KubernetesComplianceFinding, KubernetesComplianceObject,
    };
    use crate::compliance::framework::KubernetesComplianceFramework;
    use crate::compliance::pod_security_standards::PodSecurityControl;
    use crate::compliance::scoring::{
        score_kubernetes_framework, KubernetesComplianceAcceptance,
        KubernetesComplianceFrameworkResult,
    };
    use crate::compliance::snapshot::{
        KubernetesCompliancePod, KubernetesComplianceSnapshot, KubernetesComplianceTemplate,
    };
    use crate::compliance::version::KubernetesVersion;
    use crate::plain::Plain;
    use crate::pod_security::{read_pod_security, to_pod_security, PodSecurity};
    use serde_json::{json, Map, Value};

    /// `readPodSecurity(spec)`: a spec's block, as the inventory stores it.
    fn read(spec: &Value) -> Option<PodSecurity> {
        to_pod_security(&read_pod_security(&Plain::from_json(spec), &Map::new()))
    }

    /// The node collector's spec with host metrics on, as the chart had it before #12452.
    fn node_collector_spec() -> Value {
        json!({
            "containers": [{ "name": "otel-collector" }],
            "volumes": [
                { "name": "varlogpods", "hostPath": { "path": "/var/log/pods" } },
                { "name": "host-proc", "hostPath": { "path": "/proc" } },
                { "name": "host-sys", "hostPath": { "path": "/sys" } },
                { "name": "host-root", "hostPath": { "path": "/" } },
            ],
        })
    }

    /// The node collector as the chart's defaults run it since #12452.
    fn default_node_collector_spec() -> Value {
        json!({
            "containers": [{ "name": "otel-collector" }],
            "volumes": [{ "name": "varlogpods", "hostPath": { "path": "/var/log/pods" } }],
        })
    }

    fn ebpf_spec() -> Value {
        json!({
            "hostPID": true,
            "containers": [{
                "name": "ebpf-instrument",
                "securityContext": { "privileged": true, "readOnlyRootFilesystem": true, "runAsUser": 0 },
            }],
            "volumes": [
                { "name": "bpffs", "hostPath": { "path": "/sys/fs/bpf" } },
                { "name": "tracing", "hostPath": { "path": "/sys/kernel/tracing" } },
            ],
        })
    }

    fn kube_bench_spec() -> Value {
        json!({
            "hostPID": true,
            "automountServiceAccountToken": false,
            "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
            "containers": [{
                "name": "kube-bench",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "capabilities": { "add": ["DAC_OVERRIDE"], "drop": ["ALL"] },
                    "privileged": false,
                    "readOnlyRootFilesystem": true,
                    "runAsUser": 0,
                },
            }],
            "volumes": [
                { "name": "etc-kubernetes", "hostPath": { "path": "/etc/kubernetes" } },
                { "name": "var-lib-kubelet", "hostPath": { "path": "/var/lib/kubelet" } },
            ],
        })
    }

    fn metrics_collector_spec() -> Value {
        json!({ "containers": [{ "name": "otel-collector" }] })
    }

    const LOGS_DAEMONSET: (&str, &str) = ("DaemonSet", "kb-agent-kubernetes-agent-logs");

    fn object(kind: &str, namespace: &str, name: &str) -> KubernetesComplianceObject {
        KubernetesComplianceObject {
            kind: kind.to_string(),
            namespace: namespace.to_string(),
            name: name.to_string(),
        }
    }

    /// `agentPod(name, workload, spec, agentComponent)`.
    fn agent_pod(
        name: &str,
        (kind, workload): (&str, &str),
        spec: &Value,
        agent_component: Option<OneUptimeAgentComponent>,
    ) -> KubernetesCompliancePod {
        KubernetesCompliancePod {
            namespace: "oneuptime-agent".to_string(),
            name: name.to_string(),
            workload: object(kind, "oneuptime-agent", workload),
            service_account_name: "kb-agent-kubernetes-agent".to_string(),
            security: read(spec),
            images: vec!["otel/opentelemetry-collector-contrib:0.165.0".to_string()],
            agent_component,
        }
    }

    /// `agentCluster()`: the agent's default install, with kube-bench on, beside a
    /// workload of the cluster's own.
    fn agent_cluster() -> KubernetesComplianceSnapshot {
        let fluent_bit = KubernetesCompliancePod {
            namespace: "logging".to_string(),
            workload: object("DaemonSet", "logging", "fluent-bit"),
            ..agent_pod(
                "fluent-bit-x1",
                ("DaemonSet", "fluent-bit"),
                &node_collector_spec(),
                None,
            )
        };
        KubernetesComplianceSnapshot {
            version: KubernetesVersion::one(33),
            provider: None,
            pods: vec![
                agent_pod(
                    "kb-agent-kubernetes-agent-logs-x1",
                    LOGS_DAEMONSET,
                    &node_collector_spec(),
                    Some(OneUptimeAgentComponent::NodeCollector),
                ),
                agent_pod(
                    "kb-agent-kubernetes-agent-ebpf-x1",
                    ("DaemonSet", "kb-agent-kubernetes-agent-ebpf"),
                    &ebpf_spec(),
                    Some(OneUptimeAgentComponent::Ebpf),
                ),
                agent_pod(
                    "kb-agent-kubernetes-agent-7d9f8-abcde",
                    ("Deployment", "kb-agent-kubernetes-agent"),
                    &metrics_collector_spec(),
                    Some(OneUptimeAgentComponent::Other),
                ),
                fluent_bit,
            ],
            templates: Some(vec![KubernetesComplianceTemplate {
                workload: object(
                    "CronJob",
                    "oneuptime-agent",
                    "kb-agent-kubernetes-agent-kube-bench-workers",
                ),
                security: read(&kube_bench_spec()),
                agent_component: Some(OneUptimeAgentComponent::NodeBenchmark),
            }]),
            namespaces: Vec::new(),
            roles: Vec::new(),
            bindings: Vec::new(),
            service_accounts: Vec::new(),
            network_policies: Vec::new(),
            has_policy_objects: false,
            node_benchmarks: None,
        }
    }

    fn score(
        framework: KubernetesComplianceFramework,
        snapshot: &KubernetesComplianceSnapshot,
    ) -> KubernetesComplianceFrameworkResult {
        score_kubernetes_framework(framework, snapshot, &[], &[])
    }

    /// `findingsOf(result, requirement)`.
    fn findings_of<'a>(
        result: &'a KubernetesComplianceFrameworkResult,
        requirement: &str,
    ) -> &'a [KubernetesComplianceFinding] {
        result
            .requirements
            .iter()
            .find(|each| each.requirement == requirement)
            .map(|row| row.findings.as_slice())
            .unwrap_or_default()
    }

    /// `componentsOf(findings)`.
    fn components_of(
        findings: &[KubernetesComplianceFinding],
    ) -> Vec<(&str, Option<OneUptimeAgentComponent>)> {
        findings
            .iter()
            .map(|finding| {
                (
                    finding.object.name.as_str(),
                    finding
                        .one_uptime_agent
                        .as_ref()
                        .and_then(|agent| agent.component),
                )
            })
            .collect()
    }

    /// `nodeCollectorFinding(result)`: the node collector's HostPath Volumes finding.
    fn node_collector_finding(
        result: &KubernetesComplianceFrameworkResult,
    ) -> Option<&KubernetesComplianceFinding> {
        findings_of(result, PodSecurityControl::HostPathVolumes.as_str())
            .iter()
            .find(|finding| finding.object.name == LOGS_DAEMONSET.1)
    }

    fn agent_object(
        component: OneUptimeAgentComponent,
        node_reads: Option<Vec<OneUptimeAgentNodeRead>>,
    ) -> KubernetesComplianceAgentObject {
        KubernetesComplianceAgentObject {
            nodes_proxy_reasons: Vec::new(),
            installed_as: None,
            component: Some(component),
            node_reads,
        }
    }

    #[test]
    fn baselines_host_path_volumes_the_node_collector_and_the_ebpf_instrumentation_are_the_agents_fluent_bit_is_not(
    ) {
        let result = score(KubernetesComplianceFramework::PssBaseline, &agent_cluster());
        assert_eq!(
            components_of(findings_of(
                &result,
                PodSecurityControl::HostPathVolumes.as_str()
            )),
            [
                ("fluent-bit", None),
                // By namespace, then kind: the CronJob before the DaemonSets.
                (
                    "kb-agent-kubernetes-agent-kube-bench-workers",
                    Some(OneUptimeAgentComponent::NodeBenchmark)
                ),
                (
                    "kb-agent-kubernetes-agent-ebpf",
                    Some(OneUptimeAgentComponent::Ebpf)
                ),
                (
                    "kb-agent-kubernetes-agent-logs",
                    Some(OneUptimeAgentComponent::NodeCollector)
                ),
            ]
        );
        assert_eq!(
            components_of(findings_of(
                &result,
                PodSecurityControl::PrivilegedContainers.as_str()
            )),
            [(
                "kb-agent-kubernetes-agent-ebpf",
                Some(OneUptimeAgentComponent::Ebpf)
            )]
        );
    }

    #[test]
    fn a_workload_of_the_agents_read_from_its_template_says_so_too() -> Result<(), String> {
        let result = score(KubernetesComplianceFramework::PssBaseline, &agent_cluster());
        let kube_bench = findings_of(&result, PodSecurityControl::HostNamespaces.as_str())
            .iter()
            .find(|finding| finding.object.kind == "CronJob")
            .ok_or("no kube-bench finding")?;
        assert_eq!(kube_bench.is_from_template, Some(true));
        assert_eq!(
            kube_bench.one_uptime_agent,
            Some(agent_object(OneUptimeAgentComponent::NodeBenchmark, None))
        );
        Ok(())
    }

    #[test]
    fn the_agents_workloads_that_need_nothing_say_they_are_its_own_with_no_reason(
    ) -> Result<(), String> {
        let result = score(
            KubernetesComplianceFramework::PssRestricted,
            &agent_cluster(),
        );
        let metrics = findings_of(&result, PodSecurityControl::RunningAsNonRoot.as_str())
            .iter()
            .find(|finding| finding.object.name == "kb-agent-kubernetes-agent")
            .ok_or("no metrics collector finding")?;
        let component = metrics
            .one_uptime_agent
            .as_ref()
            .and_then(|agent| agent.component);
        assert_eq!(component, Some(OneUptimeAgentComponent::Other));
        assert!(!has_one_uptime_agent_reason(component));
        Ok(())
    }

    #[test]
    fn the_cis_benchmarks_and_the_nsa_cisa_guides_pod_controls_say_so_as_well() {
        for (framework, requirement) in [
            (KubernetesComplianceFramework::CisKubernetes, "5.2.2"),
            (
                KubernetesComplianceFramework::NsaCisaHardening,
                "No privileged containers",
            ),
        ] {
            let result = score(framework, &agent_cluster());
            assert_eq!(
                components_of(findings_of(&result, requirement)),
                [(
                    "kb-agent-kubernetes-agent-ebpf",
                    Some(OneUptimeAgentComponent::Ebpf)
                )],
                "{framework:?}"
            );
        }
    }

    #[test]
    fn accepted_for_the_framework_with_its_reason_the_agents_workload_passes_and_fluent_bit_still_fails(
    ) -> Result<(), String> {
        let acceptances = [KubernetesComplianceAcceptance {
            id: "agent-node-collector".to_string(),
            framework: KubernetesComplianceFramework::PssBaseline,
            requirement: String::new(),
            object: object(
                "DaemonSet",
                "oneuptime-agent",
                "kb-agent-kubernetes-agent-logs",
            ),
        }];
        let result = score_kubernetes_framework(
            KubernetesComplianceFramework::PssBaseline,
            &agent_cluster(),
            &[],
            &acceptances,
        );
        let host_path = result
            .requirements
            .iter()
            .find(|row| row.requirement == PodSecurityControl::HostPathVolumes.as_str())
            .ok_or("no HostPath Volumes")?;
        assert_eq!(host_path.status, ComplianceRequirementStatus::Failing);
        let names: Vec<&str> = host_path
            .findings
            .iter()
            .map(|finding| finding.object.name.as_str())
            .collect();
        assert!(!names.contains(&"kb-agent-kubernetes-agent-logs"));
        let accepted: Vec<(&str, Option<OneUptimeAgentComponent>)> = host_path
            .accepted
            .iter()
            .flatten()
            .map(|accepted| {
                (
                    accepted.finding.object.name.as_str(),
                    accepted
                        .finding
                        .one_uptime_agent
                        .as_ref()
                        .and_then(|agent| agent.component),
                )
            })
            .collect();
        assert_eq!(
            accepted,
            [(
                "kb-agent-kubernetes-agent-logs",
                Some(OneUptimeAgentComponent::NodeCollector)
            )]
        );
        assert!(names.contains(&"fluent-bit"));
        Ok(())
    }

    #[test]
    fn the_hardened_collectors_leave_only_the_node_collectors_explained_findings_under_restricted(
    ) -> Result<(), String> {
        let hardened_container = |cpu: &str, memory: &str| {
            json!({
                "name": "otel-collector",
                "securityContext": {
                    "allowPrivilegeEscalation": false,
                    "readOnlyRootFilesystem": true,
                    "capabilities": { "drop": ["ALL"] },
                },
                "resources": { "limits": { "cpu": cpu, "memory": memory } },
            })
        };
        let hardened_metrics_spec = json!({
            "securityContext": { "runAsNonRoot": true, "seccompProfile": { "type": "RuntimeDefault" } },
            "containers": [hardened_container("1000m", "4Gi")],
        });
        let hardened_node_collector_spec = json!({
            "securityContext": { "seccompProfile": { "type": "RuntimeDefault" } },
            "containers": [hardened_container("200m", "512Mi")],
            "volumes": [
                { "name": "varlogpods", "hostPath": { "path": "/var/log/pods" } },
                { "name": "host-proc", "hostPath": { "path": "/proc" } },
                { "name": "host-sys", "hostPath": { "path": "/sys" } },
                { "name": "host-root", "hostPath": { "path": "/" } },
            ],
        });
        let hardened_no_host_path_node_collector_spec = json!({
            "securityContext": { "runAsNonRoot": true, "seccompProfile": { "type": "RuntimeDefault" } },
            "containers": [hardened_container("200m", "512Mi")],
        });
        let snapshot = KubernetesComplianceSnapshot {
            version: KubernetesVersion::one(33),
            provider: None,
            pods: vec![
                agent_pod(
                    "kb-agent-kubernetes-agent-7d9f8-abcde",
                    ("Deployment", "kb-agent-kubernetes-agent"),
                    &hardened_metrics_spec,
                    Some(OneUptimeAgentComponent::Other),
                ),
                agent_pod(
                    "kb-agent-kubernetes-agent-logs-x1",
                    LOGS_DAEMONSET,
                    &hardened_node_collector_spec,
                    Some(OneUptimeAgentComponent::NodeCollector),
                ),
            ],
            templates: Some(Vec::new()),
            ..KubernetesComplianceSnapshot::default()
        };
        let restricted = score(KubernetesComplianceFramework::PssRestricted, &snapshot);
        let failed_by_object = |name: &str| -> Vec<&str> {
            restricted
                .requirements
                .iter()
                .filter(|row| {
                    row.findings
                        .iter()
                        .any(|finding| finding.object.name == name)
                })
                .map(|row| row.requirement.as_str())
                .collect()
        };
        // The metrics collector passes every Restricted control.
        assert!(failed_by_object("kb-agent-kubernetes-agent").is_empty());
        // The node collector fails only the hostPath and non-root controls it needs.
        assert_eq!(
            failed_by_object("kb-agent-kubernetes-agent-logs"),
            [
                PodSecurityControl::HostPathVolumes.as_str(),
                PodSecurityControl::VolumeTypes.as_str(),
                PodSecurityControl::RunningAsNonRoot.as_str(),
            ]
        );
        // Its reason explains both hostPath mounts and running as root (`/hostPath.*root/`).
        let why = one_uptime_agent_component_words(OneUptimeAgentComponent::NodeCollector)
            .ok_or("no words")?
            .why;
        let host_path_at = why.find("hostPath").ok_or("no hostPath")?;
        assert!(why
            .get(host_path_at..)
            .is_some_and(|rest| rest.contains("root")));
        // Neither collector fails NSA/CISA's read-only root filesystem control.
        let nsa = score(KubernetesComplianceFramework::NsaCisaHardening, &snapshot);
        assert!(findings_of(&nsa, "Immutable container file systems").is_empty());
        // With no hostPath mounts (logs.mode=api and hostMetrics.enabled=false), the node
        // collector passes every Restricted control too.
        let no_host_path = KubernetesComplianceSnapshot {
            pods: vec![agent_pod(
                "kb-agent-kubernetes-agent-logs-x1",
                LOGS_DAEMONSET,
                &hardened_no_host_path_node_collector_spec,
                Some(OneUptimeAgentComponent::NodeCollector),
            )],
            ..snapshot
        };
        let restricted = score(KubernetesComplianceFramework::PssRestricted, &no_host_path);
        assert!(restricted
            .requirements
            .iter()
            .all(|row| row.findings.is_empty()));
        Ok(())
    }

    // --- the node collector says what its pods read from the node (#12522) ---

    #[test]
    fn the_scoring_says_what_a_default_installs_node_collector_mounts_on_its_finding_of_every_control(
    ) {
        let snapshot = KubernetesComplianceSnapshot {
            pods: vec![agent_pod(
                "kb-agent-kubernetes-agent-logs-x1",
                LOGS_DAEMONSET,
                &default_node_collector_spec(),
                Some(NODE_COLLECTOR),
            )],
            templates: Some(Vec::new()),
            ..agent_cluster()
        };
        let result = score(KubernetesComplianceFramework::PssRestricted, &snapshot);
        let findings: Vec<&KubernetesComplianceFinding> = result
            .requirements
            .iter()
            .flat_map(|row| &row.findings)
            .collect();
        // HostPath Volumes, Volume Types, Running as Non-root, and more.
        assert!(findings.len() > 1);
        for finding in findings {
            assert_eq!(
                finding.one_uptime_agent,
                Some(agent_object(NODE_COLLECTOR, Some(vec![POD_LOGS])))
            );
        }
    }

    #[test]
    fn one_collecting_host_metrics_says_both_and_the_agents_other_workloads_say_nothing_of_it() {
        let result = score(KubernetesComplianceFramework::PssBaseline, &agent_cluster());
        assert_eq!(
            node_collector_finding(&result).and_then(|finding| finding
                .one_uptime_agent
                .as_ref()?
                .node_reads
                .clone()),
            Some(vec![POD_LOGS, HOST_METRICS])
        );
        assert_eq!(
            findings_of(&result, PodSecurityControl::HostPathVolumes.as_str())
                .iter()
                .find(|finding| finding.object.name == "kb-agent-kubernetes-agent-ebpf")
                .and_then(|finding| finding.one_uptime_agent.clone()),
            Some(agent_object(OneUptimeAgentComponent::Ebpf, None))
        );
    }

    #[test]
    fn a_node_collector_on_no_node_says_what_its_pod_template_mounts() -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            pods: Vec::new(),
            templates: Some(vec![KubernetesComplianceTemplate {
                workload: object(LOGS_DAEMONSET.0, "oneuptime-agent", LOGS_DAEMONSET.1),
                security: read(&default_node_collector_spec()),
                agent_component: Some(NODE_COLLECTOR),
            }]),
            ..agent_cluster()
        };
        let result = score(KubernetesComplianceFramework::PssBaseline, &snapshot);
        let finding = node_collector_finding(&result).ok_or("no node collector finding")?;
        assert_eq!(finding.is_from_template, Some(true));
        assert_eq!(
            finding
                .one_uptime_agent
                .as_ref()
                .and_then(|agent| agent.node_reads.clone()),
            Some(vec![POD_LOGS])
        );
        Ok(())
    }

    #[test]
    fn a_workload_whose_pods_mount_different_paths_as_during_a_rollout_says_what_any_of_them_reads(
    ) -> Result<(), String> {
        let snapshot = KubernetesComplianceSnapshot {
            pods: vec![
                agent_pod(
                    "kb-agent-kubernetes-agent-logs-old",
                    LOGS_DAEMONSET,
                    &node_collector_spec(),
                    Some(NODE_COLLECTOR),
                ),
                agent_pod(
                    "kb-agent-kubernetes-agent-logs-new",
                    LOGS_DAEMONSET,
                    &default_node_collector_spec(),
                    Some(NODE_COLLECTOR),
                ),
            ],
            ..agent_cluster()
        };
        let result = score(KubernetesComplianceFramework::PssBaseline, &snapshot);
        let finding = node_collector_finding(&result).ok_or("no node collector finding")?;
        assert_eq!(finding.pod_count, Some(2));
        assert_eq!(
            finding
                .one_uptime_agent
                .as_ref()
                .and_then(|agent| agent.node_reads.clone()),
            Some(vec![POD_LOGS, HOST_METRICS])
        );
        Ok(())
    }
}
