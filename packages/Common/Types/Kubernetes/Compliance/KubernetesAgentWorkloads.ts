import { isOneUptimeAgentObject } from "./KubernetesRbac";

/*
 * THE ONEUPTIME AGENT'S OWN WORKLOADS, AS THE COMPLIANCE PAGE SAYS THEM (#9929).
 *
 * The kubernetes-agent chart runs a few workloads that need what the Pod
 * Security Standards and the CIS benchmark fail on purpose: the node
 * collector mounts the node's /var/log/pods, and with host metrics its /proc
 * and /sys (and takes root where those node files belong to root); the eBPF
 * instrumentation and the profiler run privileged in the node's process
 * namespace; kube-bench (#9873) runs as root there with read-only mounts of
 * the node's Kubernetes files. A person reading the Restricted score saw them
 * among the workloads to fix, with nothing to say they are OneUptime's or why.
 *
 * Each is told by its workload's labels: everything the chart makes carries
 * its chart and OneUptime (isOneUptimeAgentObject) and a component label of
 * its own (templates/*.yaml). Its finding says so, why it needs what it asks
 * for, and the value that removes it, and offers to accept the finding with
 * that reason filled in (#9874's acceptance). The agent's other workloads -
 * the metrics collector, the cost agent, the AI agent - need nothing a
 * control fails on, so theirs say only that they are the agent's own.
 *
 * Accepting each workload is what the page offers, not turning the agent's
 * namespace off for the framework, as Pod Security Admission exempts a
 * namespace: that would hide whatever else runs there, the agent's own
 * workloads that need nothing among them.
 */

// The chart's own label on each of its workloads.
export const ONEUPTIME_AGENT_COMPONENT_LABEL: string = "component";

// The agent's workloads the page says why of.
export enum OneUptimeAgentComponent {
  // The DaemonSet that tails pod logs and reads host metrics (component: log-collector).
  NodeCollector = "node-collector",
  // OpenTelemetry eBPF Instrumentation (component: ebpf-instrument).
  Ebpf = "ebpf",
  // The OpenTelemetry eBPF Profiler (component: profiling).
  Profiler = "profiler",
  // kube-bench, for the CIS benchmark's node controls (component: node-benchmark).
  NodeBenchmark = "node-benchmark",
  // Any other workload the chart made.
  Other = "other",
}

/*
 * The agent's component a workload is, by its labels and kind, or null for
 * a workload the chart did not make. The API-mode log tailer is a
 * Deployment labelled log-collector too, and reads no node file.
 */
export function getOneUptimeAgentComponent(workload: {
  kind: string;
  labels?: Record<string, string> | null | undefined;
}): OneUptimeAgentComponent | null {
  const labels: Record<string, string> = workload.labels || {};

  if (!isOneUptimeAgentObject({ name: "", labels })) {
    return null;
  }

  switch (labels[ONEUPTIME_AGENT_COMPONENT_LABEL]) {
    case "log-collector":
      return workload.kind === "DaemonSet"
        ? OneUptimeAgentComponent.NodeCollector
        : OneUptimeAgentComponent.Other;
    case "ebpf-instrument":
      return OneUptimeAgentComponent.Ebpf;
    case "profiling":
      return OneUptimeAgentComponent.Profiler;
    case "node-benchmark":
      return OneUptimeAgentComponent.NodeBenchmark;
    default:
      return OneUptimeAgentComponent.Other;
  }
}

// Marks a string as a key of the Dashboard's locales, as TranslateTemplate's translationKey does.
const translationKey: (text: string) => string = (text: string): string => {
  return text;
};

export interface OneUptimeAgentComponentWords {
  /*
   * Whose it is and why it needs what the controls fail, in a sentence or
   * two, as the page says it and as an acceptance's reason is filled in.
   */
  why: string;
  // The value that removes it, in a sentence with {{setting}} drawn as code.
  turnOff: string;
  setting: string;
  // A second value, for the node collector's host metrics.
  secondTurnOff?: string | undefined;
  secondSetting?: string | undefined;
}

// Said of any workload of the agent's, before what it needs.
export const ONEUPTIME_AGENT_OWN_WORKLOAD: string = translationKey(
  "This workload is the OneUptime Kubernetes agent's own.",
);

/*
 * What the node collector reads from its node (#12522), by the hostPath
 * volumes its pods mount: pod logs from /var/log/pods (logs.mode=daemonset,
 * the default), and host metrics from /proc and /sys, with the node's root
 * (/) for its filesystems (hostMetrics.enabled). The chart has left host
 * metrics off since #12452, so a default install's node collector mounts
 * /var/log/pods alone, and one with logs.mode=api mounts no log directory:
 * the page names only what the pods it scored mount, and offers only the
 * values that remove those.
 */
export enum OneUptimeAgentNodeRead {
  PodLogs = "pod-logs",
  HostMetrics = "host-metrics",
}

const POD_LOG_PATHS: ReadonlyArray<string> = ["/var/log/pods"];
const HOST_METRICS_PATHS: ReadonlyArray<string> = ["/", "/proc", "/sys"];

// A node path as a hostPath volume may spell it: "/proc/" is "/proc".
function toNodePath(path: string): string {
  return path.trim().replace(/(.)\/+$/, "$1");
}

// What the node collector reads from its node, by the paths its pods mount from it.
export function getNodeCollectorReads(
  hostPaths: ReadonlyArray<string | null | undefined>,
): Array<OneUptimeAgentNodeRead> {
  const mounted: Set<string> = new Set<string>(
    hostPaths
      .filter((path: string | null | undefined): path is string => {
        return Boolean(path);
      })
      .map(toNodePath),
  );
  const isMounted: (path: string) => boolean = (path: string): boolean => {
    return mounted.has(path);
  };
  const reads: Array<OneUptimeAgentNodeRead> = [];

  if (POD_LOG_PATHS.some(isMounted)) {
    reads.push(OneUptimeAgentNodeRead.PodLogs);
  }

  if (HOST_METRICS_PATHS.some(isMounted)) {
    reads.push(OneUptimeAgentNodeRead.HostMetrics);
  }

  return reads;
}

// The node collector reading pod logs alone: a default install since #12452.
const NODE_COLLECTOR_POD_LOGS_WORDS: OneUptimeAgentComponentWords = {
  why: translationKey(
    "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods through a read-only hostPath mount, which takes root where those node files belong to root.",
  ),
  turnOff: translationKey(
    "{{setting}} reads pod logs through the Kubernetes API instead.",
  ),
  setting: "--set logs.mode=api",
};

// The node collector reading host metrics alone: logs.mode=api with hostMetrics.enabled.
const NODE_COLLECTOR_HOST_METRICS_WORDS: OneUptimeAgentComponentWords = {
  why: translationKey(
    "The OneUptime Kubernetes agent's node collector reads host metrics from each node's /proc and /sys through read-only hostPath mounts, which takes root where those node files belong to root.",
  ),
  turnOff: translationKey("{{setting}} leaves out /proc and /sys."),
  setting: "--set hostMetrics.enabled=false",
};

export const ONEUPTIME_AGENT_COMPONENT_WORDS: Readonly<
  Partial<Record<OneUptimeAgentComponent, OneUptimeAgentComponentWords>>
> = {
  // The node collector reading both, as getOneUptimeAgentWords picks it.
  [OneUptimeAgentComponent.NodeCollector]: {
    why: translationKey(
      "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods, and host metrics from its /proc and /sys, through read-only hostPath mounts, which takes root where those node files belong to root.",
    ),
    turnOff: NODE_COLLECTOR_POD_LOGS_WORDS.turnOff,
    setting: NODE_COLLECTOR_POD_LOGS_WORDS.setting,
    secondTurnOff: NODE_COLLECTOR_HOST_METRICS_WORDS.turnOff,
    secondSetting: NODE_COLLECTOR_HOST_METRICS_WORDS.setting,
  },
  [OneUptimeAgentComponent.Ebpf]: {
    why: translationKey(
      "The OneUptime Kubernetes agent's eBPF instrumentation loads eBPF programs into each node's kernel to trace your services' requests without code changes, which takes a privileged container in the node's process namespace.",
    ),
    turnOff: translationKey("{{setting}} removes it."),
    setting: "--set ebpf.enabled=false",
  },
  [OneUptimeAgentComponent.Profiler]: {
    why: translationKey(
      "The OneUptime Kubernetes agent's profiler samples the stacks of every process on each node with eBPF, which takes a privileged container in the node's process namespace.",
    ),
    turnOff: translationKey("{{setting}} removes it."),
    setting: "--set profiling.enabled=false",
  },
  [OneUptimeAgentComponent.NodeBenchmark]: {
    why: translationKey(
      "The OneUptime Kubernetes agent's kube-bench reads each node's Kubernetes files and its processes' flags for the CIS benchmark's node controls, which takes root in the node's process namespace and read-only hostPath mounts.",
    ),
    turnOff: translationKey("{{setting}} removes it."),
    setting: "--set compliance.nodeBenchmark.enabled=false",
  },
};

// Whether the page can say why a component needs what the controls fail.
export function hasOneUptimeAgentReason(
  component: OneUptimeAgentComponent | null | undefined,
): boolean {
  return Boolean(component && ONEUPTIME_AGENT_COMPONENT_WORDS[component]);
}

/*
 * What the page says of one of the agent's workloads: its component's words,
 * and for the node collector, the words of what its pods read from the node
 * (#12522). With no word of that, from a server before it, the node
 * collector says both, as it did. One that reads neither needs nothing a
 * control fails for them, so it says only that it is the agent's own.
 */
export function getOneUptimeAgentWords(agent: {
  component?: OneUptimeAgentComponent | null | undefined;
  nodeReads?: ReadonlyArray<OneUptimeAgentNodeRead> | undefined;
}): OneUptimeAgentComponentWords | undefined {
  if (!agent.component) {
    return undefined;
  }

  if (
    agent.component !== OneUptimeAgentComponent.NodeCollector ||
    !agent.nodeReads
  ) {
    return ONEUPTIME_AGENT_COMPONENT_WORDS[agent.component];
  }

  const readsPodLogs: boolean = agent.nodeReads.includes(
    OneUptimeAgentNodeRead.PodLogs,
  );
  const readsHostMetrics: boolean = agent.nodeReads.includes(
    OneUptimeAgentNodeRead.HostMetrics,
  );

  if (readsPodLogs && readsHostMetrics) {
    return ONEUPTIME_AGENT_COMPONENT_WORDS[agent.component];
  }

  if (readsPodLogs) {
    return NODE_COLLECTOR_POD_LOGS_WORDS;
  }

  if (readsHostMetrics) {
    return NODE_COLLECTOR_HOST_METRICS_WORDS;
  }

  return undefined;
}
