//! What probably went wrong in a Kubernetes cluster, by the metric that a criteria compared
//! (`buildKubernetesRootCauseAnalysis`), and the last lines of a container that keeps restarting.

use super::affected::Affected;
use super::list::{bold, joined, section};
use super::names::metric_name;
use super::Platform;
use crate::criteria_types::compared::ComparedMetric;
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};

/// A line a container printed.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LogLine {
    pub(super) time: String,
    pub(super) severity: String,
    pub(super) body: String,
}

/// What is said of one kind of trouble.
struct Trouble {
    finding: MarkdownText,
    /// The worst resource.
    worst: Vec<MarkdownText>,
    causes: Option<&'static str>,
    actions: Option<MarkdownText>,
}

impl Trouble {
    fn new(
        finding: &str,
        worst: Option<MarkdownText>,
        causes: &'static str,
        actions: MarkdownText,
    ) -> Self {
        Self {
            finding: sentence(&[finding], &[]),
            worst: worst.into_iter().collect(),
            causes: Some(causes),
            actions: Some(actions),
        }
    }

    fn text(self) -> MarkdownText {
        let causes = self.causes.map(|causes| sentence(&[causes], &[]));
        let mut lines = vec![self.finding];
        lines.extend(self.worst);
        lines.extend(causes);
        lines.extend(self.actions);
        joined(&lines, "\n")
    }
}

/// Fixed words around some names and commands.
fn sentence(words: &[&str], parts: &[MarkdownText]) -> MarkdownText {
    let parts: Vec<MarkdownArg<'_>> = parts.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::template(words, &parts)
}

/// The metric to explain: the one compared. A formula is explained by its first one, which is what
/// is in use in every ratio.
pub(super) fn metric_of(compared: &ComparedMetric) -> &str {
    if !compared.is_formula {
        return &compared.name;
    }
    let mut metrics = compared.parts.iter().filter(|part| !part.is_formula);
    metrics.next().map_or("", |part| &part.name)
}

pub(super) fn counts_restarts(compared: &ComparedMetric) -> bool {
    metric_of(compared).contains("restart")
}

/// What probably went wrong with the worst resource. Nothing can be said of one that sent no data,
/// or that is valued by another metric.
pub(super) fn analysis(compared: &ComparedMetric, worst: &Affected) -> Option<MarkdownText> {
    let trouble = worst.is_valued().then(|| trouble_of(compared, worst))?;
    Some(section("Root Cause Analysis", &trouble.text()))
}

fn trouble_of(compared: &ComparedMetric, worst: &Affected) -> Trouble {
    let code = FeedMarkdown::code;
    let part = |name| worst.resource.get(name);
    let (pod, container, node) = (part("pod"), part("container"), part("node"));
    let (workload, workload_kind) = (part("workload"), part("workload_kind"));
    let value = || bold(&worst.text);
    let metric = metric_of(compared);
    let has = |words: &[&str]| words.iter().all(|word| metric.contains(word));
    let is_of_nodes = metric.starts_with("k8s.node.");

    if has(&["restart"]) {
        let of_pod = pod.unwrap_or("<pod-name>");
        let of_container = container.unwrap_or("<container>");
        return Trouble::new(
            "Container restart count is elevated, indicating a potential CrashLoopBackOff condition.",
            container.map(|container| {
                sentence(
                    &["The container ", " in pod ", " has restarted ", " times."],
                    &[code(container), code(pod.unwrap_or("unknown")), value()],
                )
            }),
            "Common causes: application crash on startup, misconfigured environment variables, missing dependencies, OOM (Out of Memory) kills, failed health checks, or missing config maps/secrets.",
            sentence(
                &["Recommended actions: Check container logs with ", " and inspect events with ", "."],
                &[
                    code(&format!("kubectl logs {of_pod} -c {of_container} --previous")),
                    code(&format!("kubectl describe pod {of_pod}")),
                ],
            ),
        );
    }
    if metric == "k8s.pod.phase" {
        let actions = pod.map(|pod| {
            sentence(
                &[
                    "Recommended actions: Check scheduling events with ",
                    " and verify node resources with ",
                    ".",
                ],
                &[
                    code(&format!("kubectl describe pod {pod}")),
                    code("kubectl describe nodes"),
                ],
            )
        });
        return Trouble {
            finding: sentence(&["Pods are stuck in Pending phase and unable to be scheduled."], &[]),
            worst: Vec::new(),
            causes: Some("Common causes: insufficient CPU/memory resources on nodes, node affinity/taint restrictions preventing scheduling, PersistentVolumeClaim pending, or resource quota exceeded."),
            actions,
        };
    }
    if has(&["node", "condition"]) {
        return Trouble::new(
            "One or more nodes have transitioned to a NotReady state.",
            node.map(|node| {
                let value = FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(&worst.text)]);
                sentence(&["Node ", " is reporting NotReady (value: ", ")."], &[code(node), value])
            }),
            "Common causes: kubelet process failure, node resource exhaustion (disk pressure, memory pressure, PID pressure), network connectivity issues, or underlying VM/hardware failure.",
            sentence(
                &["Recommended actions: Check node conditions with ", " and verify kubelet status on the node."],
                &[code(&format!("kubectl describe node {}", node.unwrap_or("<node-name>")))],
            ),
        );
    }
    // Only of nodes: a pod that is near its own limit does not ask for a larger cluster.
    if metric == "k8s.node.cpu.usage" || (is_of_nodes && has(&["cpu", "utilization"])) {
        return Trouble::new(
            "Node CPU utilization has exceeded the configured threshold.",
            node.map(|node| {
                sentence(&["Node ", " is at ", " CPU utilization."], &[code(node), value()])
            }),
            "Common causes: resource-intensive workloads, insufficient resource limits on pods, noisy neighbor pods consuming excessive CPU, or insufficient cluster capacity.",
            sentence(
                &["Recommended actions: Identify top CPU consumers with ", " and consider scaling the cluster or adjusting pod resource limits."],
                &[code("kubectl top pods --all-namespaces --sort-by=cpu")],
            ),
        );
    }
    if metric == "k8s.node.memory.working_set" || (is_of_nodes && has(&["memory", "usage"])) {
        return Trouble::new(
            "Node memory utilization has exceeded the configured threshold.",
            node.map(|node| {
                sentence(&["Node ", " memory usage is at ", "."], &[code(node), value()])
            }),
            "Common causes: memory leaks in applications, insufficient memory limits on pods, too many pods scheduled on the node, or growing dataset sizes.",
            sentence(
                &["Recommended actions: Check memory consumers with ", " and review pod memory limits. Consider scaling the cluster or adding nodes with more memory."],
                &[code("kubectl top pods --all-namespaces --sort-by=memory")],
            ),
        );
    }
    if has(&["unavailable"]) {
        return Trouble::new(
            "Deployment has unavailable replicas, indicating a mismatch between desired and available replicas.",
            workload.map(|workload| {
                let kind = MarkdownArg::Text(workload_kind.unwrap_or("Deployment"));
                let kind = FeedMarkdown::template(&["", ""], &[kind]);
                sentence(
                    &["", " ", " has ", " unavailable replica(s)."],
                    &[kind, code(workload), value()],
                )
            }),
            "Common causes: failed rolling update, image pull errors (wrong image tag or missing registry credentials), pod crash loops, insufficient cluster resources to schedule new pods, or PodDisruptionBudget blocking updates.",
            sentence(
                &["Recommended actions: Check deployment rollout status with ", " and inspect pod events."],
                &[code(&format!(
                    "kubectl rollout status deployment/{}",
                    workload.unwrap_or("<deployment>")
                ))],
            ),
        );
    }
    if has(&["job", "fail"]) {
        return Trouble::new(
            "Kubernetes Job has failed pods.",
            workload.map(|job| {
                sentence(&["Job ", " has ", " failed pod(s)."], &[code(job), value()])
            }),
            "Common causes: application error or non-zero exit code, resource limits exceeded (OOMKilled), misconfigured command or arguments, missing environment variables, or timeout exceeded.",
            sentence(
                &["Recommended actions: Check job status with ", " and review pod logs for the failed pod(s)."],
                &[code(&format!("kubectl describe job {}", workload.unwrap_or("<job-name>")))],
            ),
        );
    }
    if has(&["disk"]) || has(&["filesystem"]) {
        return Trouble::new(
            "Node disk/filesystem usage has exceeded the configured threshold.",
            node.map(|node| {
                sentence(&["Node ", " filesystem usage is at ", "."], &[code(node), value()])
            }),
            "Common causes: container image layers consuming disk space, excessive logging, large emptyDir volumes, or accumulation of unused container images.",
            sentence(
                &["Recommended actions: Clean up unused images with ", " or ", ", check for large log files, and review PersistentVolumeClaim usage."],
                &[code("docker system prune"), code("crictl rmi --prune")],
            ),
        );
    }
    if has(&["daemonset"]) {
        return Trouble::new(
            "DaemonSet has misscheduled or unavailable nodes.",
            workload.map(|workload| {
                sentence(
                    &["DaemonSet ", " has ", " misscheduled node(s)."],
                    &[code(workload), value()],
                )
            }),
            "Common causes: node taints preventing scheduling, incorrect node selectors, or node affinity rules excluding certain nodes.",
            sentence(
                &["Recommended actions: Check DaemonSet status with ", " and verify node labels and taints."],
                &[code(&format!(
                    "kubectl describe daemonset {}",
                    workload.unwrap_or("<daemonset>")
                ))],
            ),
        );
    }
    any_trouble(compared, worst)
}

/// What is said of a metric that nothing more is known of: what was compared, and what is the
/// worst by it.
fn any_trouble(compared: &ComparedMetric, worst: &Affected) -> Trouble {
    let code = FeedMarkdown::code;
    let text = |text: &str| FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(text)]);
    let named = if compared.is_formula {
        let name = compared.title.as_deref().map(text);
        let formula = compared.formula.as_deref();
        let formula = formula.map(|formula| sentence(&[" (", ")"], &[code(formula)]));
        [
            name.unwrap_or_else(|| code(&compared.alias)),
            formula.unwrap_or_default(),
        ]
    } else {
        let metric = compared.name.as_str();
        let name = metric_name(Platform::Kubernetes, metric, None);
        let name = name.map(|name| sentence(&[" (", ")"], &[text(name)]));
        let metric = sentence(&["Kubernetes metric ", ""], &[code(metric)]);
        [metric, name.unwrap_or_default()]
    };
    let part = |name| worst.resource.get(name);
    let most_affected = |what: &str, name: &str, is_valued: bool| {
        let (what, name) = (text(what), code(name));
        let is_at = sentence(&[" (", ")"], &[bold(&worst.text)]);
        let is_at = if is_valued {
            is_at
        } else {
            MarkdownText::default()
        };
        sentence(&["Most affected ", ": ", "", ""], &[what, name, is_at])
    };
    let kind = part("workload_kind").unwrap_or("workload");
    let named_by = part("pod").map(|pod| most_affected("pod", pod, true));
    let of_workload = part("workload").map(|workload| most_affected(kind, workload, true));
    let of_node = part("node").map(|node| most_affected("node", node, !worst.resource.has("pod")));
    Trouble {
        finding: sentence(&["", "", " has breached the configured threshold."], &named),
        worst: named_by
            .or(of_workload)
            .into_iter()
            .chain(of_node)
            .collect(),
        causes: None,
        actions: Some(sentence(
            &[
                "Recommended actions: Investigate the affected resources using ",
                " and ",
                " commands.",
            ],
            &[code("kubectl describe"), code("kubectl logs")],
        )),
    }
}

/// The last lines of the container that restarts the most.
pub(super) fn logs_of(worst: &Affected, lines: &[LogLine]) -> Option<MarkdownText> {
    let part = |name, unknown| worst.resource.get(name).unwrap_or(unknown);
    let of = [
        part("pod", "unknown pod"),
        part("container", "unknown container"),
    ];
    let written: Vec<MarkdownText> = lines
        .iter()
        .map(|line| {
            let (time, body) = (
                FeedMarkdown::code(&line.time),
                FeedMarkdown::code(&line.body),
            );
            sentence(&["", " ", " ", ""], &[time, bold(&line.severity), body])
        })
        .collect();
    let written = joined(&written, "\n\n");
    let [pod, container] = of.map(MarkdownArg::Text);
    (!lines.is_empty()).then(|| {
        FeedMarkdown::template(
            &[
                "\n\n**Recent Container Logs** (",
                " / ",
                ", last 15 minutes)\n\n",
                "",
            ],
            &[pod, container, MarkdownArg::Markdown(&written)],
        )
    })
}
