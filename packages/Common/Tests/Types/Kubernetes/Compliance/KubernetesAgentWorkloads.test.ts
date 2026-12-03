import { ComplianceRequirementStatus } from "../../../../Types/DataSecurity/ComplianceRequirementCatalog";
import { JSONObject } from "../../../../Types/JSON";
import { readPodSecurity } from "../../../../Types/Kubernetes/KubernetesPodSecurity";
import {
  ONEUPTIME_AGENT_COMPONENT_WORDS,
  OneUptimeAgentComponent,
  OneUptimeAgentComponentWords,
  OneUptimeAgentNodeRead,
  getNodeCollectorReads,
  getOneUptimeAgentComponent,
  getOneUptimeAgentWords,
  hasOneUptimeAgentReason,
} from "../../../../Types/Kubernetes/Compliance/KubernetesAgentWorkloads";
import { KubernetesComplianceFramework } from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceCatalog";
import {
  KubernetesComplianceAcceptedFinding,
  KubernetesComplianceFinding,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceFinding";
import {
  KubernetesComplianceFrameworkResult,
  KubernetesComplianceRequirementResult,
  scoreKubernetesFramework,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceScoring";
import {
  KubernetesCompliancePod,
  KubernetesComplianceSnapshot,
} from "../../../../Types/Kubernetes/Compliance/KubernetesComplianceSnapshot";
import { PodSecurityControl } from "../../../../Types/Kubernetes/Compliance/PodSecurityStandards";
import { describe, expect, test } from "@jest/globals";

/*
 * THE ONEUPTIME AGENT'S OWN WORKLOADS (#9929).
 *
 * The agent's chart labels everything it makes with its chart, OneUptime and
 * a component of its own. The labels and pod specs here are the ones the
 * chart's default install made on a kind cluster, with kube-bench (#9873)
 * turned on: a finding on one of them says which of the agent's components it
 * is, so the page can say why it needs what the control fails.
 */

function chartLabels(component: string): Record<string, string> {
  return {
    "app.kubernetes.io/instance": "kb-agent",
    "app.kubernetes.io/managed-by": "Helm",
    "app.kubernetes.io/name": "kubernetes-agent",
    "app.kubernetes.io/part-of": "oneuptime",
    "app.kubernetes.io/version": "1.0.0",
    "helm.sh/chart": "kubernetes-agent-0.7.3",
    component,
  };
}

/*
 * The pod specs of the agent's default install, as kind ran them; the node
 * collector's with host metrics on, as the chart had them before #12452.
 */
const NODE_COLLECTOR_SPEC: JSONObject = {
  containers: [{ name: "otel-collector" }],
  volumes: [
    { name: "varlogpods", hostPath: { path: "/var/log/pods" } },
    { name: "host-proc", hostPath: { path: "/proc" } },
    { name: "host-sys", hostPath: { path: "/sys" } },
    { name: "host-root", hostPath: { path: "/" } },
  ],
};

const EBPF_SPEC: JSONObject = {
  hostPID: true,
  containers: [
    {
      name: "ebpf-instrument",
      securityContext: {
        privileged: true,
        readOnlyRootFilesystem: true,
        runAsUser: 0,
      },
    },
  ],
  volumes: [
    { name: "bpffs", hostPath: { path: "/sys/fs/bpf" } },
    { name: "tracing", hostPath: { path: "/sys/kernel/tracing" } },
  ],
};

const KUBE_BENCH_SPEC: JSONObject = {
  hostPID: true,
  automountServiceAccountToken: false,
  securityContext: { seccompProfile: { type: "RuntimeDefault" } },
  containers: [
    {
      name: "kube-bench",
      securityContext: {
        allowPrivilegeEscalation: false,
        capabilities: { add: ["DAC_OVERRIDE"], drop: ["ALL"] },
        privileged: false,
        readOnlyRootFilesystem: true,
        runAsUser: 0,
      },
    },
  ],
  volumes: [
    { name: "etc-kubernetes", hostPath: { path: "/etc/kubernetes" } },
    { name: "var-lib-kubelet", hostPath: { path: "/var/lib/kubelet" } },
  ],
};

const METRICS_COLLECTOR_SPEC: JSONObject = {
  containers: [{ name: "otel-collector" }],
};

describe("telling the agent's own workloads", () => {
  test("each component by its chart's labels and its kind", () => {
    expect(
      [
        ["DaemonSet", "log-collector"],
        ["Deployment", "log-collector"],
        ["DaemonSet", "ebpf-instrument"],
        ["DaemonSet", "profiling"],
        ["CronJob", "node-benchmark"],
        ["Deployment", "metrics-collector"],
        ["Deployment", "ai-agent"],
        ["Deployment", "cost-prometheus"],
      ].map(([kind, component]: Array<string>) => {
        return getOneUptimeAgentComponent({
          kind: kind!,
          labels: chartLabels(component!),
        });
      }),
    ).toEqual([
      OneUptimeAgentComponent.NodeCollector,
      // The API-mode log tailer reads no node file.
      OneUptimeAgentComponent.Other,
      OneUptimeAgentComponent.Ebpf,
      OneUptimeAgentComponent.Profiler,
      OneUptimeAgentComponent.NodeBenchmark,
      OneUptimeAgentComponent.Other,
      OneUptimeAgentComponent.Other,
      OneUptimeAgentComponent.Other,
    ]);
  });

  test("a workload another chart made is not the agent's, whatever it calls its component", () => {
    for (const labels of [
      { component: "log-collector" },
      { ...chartLabels("log-collector"), "helm.sh/chart": "fluent-bit-0.47.0" },
      {
        ...chartLabels("ebpf-instrument"),
        "app.kubernetes.io/part-of": "acme",
      },
      {},
    ]) {
      expect(
        getOneUptimeAgentComponent({ kind: "DaemonSet", labels }),
      ).toBeNull();
    }
    expect(
      getOneUptimeAgentComponent({ kind: "DaemonSet", labels: null }),
    ).toBeNull();
  });

  test("says why of the components that need what a control fails, and of no other", () => {
    expect(
      Object.values(OneUptimeAgentComponent).filter(hasOneUptimeAgentReason),
    ).toEqual([
      OneUptimeAgentComponent.NodeCollector,
      OneUptimeAgentComponent.Ebpf,
      OneUptimeAgentComponent.Profiler,
      OneUptimeAgentComponent.NodeBenchmark,
    ]);
    expect(hasOneUptimeAgentReason(null)).toBe(false);

    for (const words of Object.values(ONEUPTIME_AGENT_COMPONENT_WORDS)) {
      expect(words!.why).toMatch(/^The OneUptime Kubernetes agent's .*\.$/);
      expect(words!.turnOff).toContain("{{setting}}");
      expect(words!.setting).toMatch(/^--set [a-zA-Z.]+=[a-z]+$/);
    }
  });

  test("each says the value that removes it, as the chart reads it", () => {
    expect(
      Object.fromEntries(
        Object.entries(ONEUPTIME_AGENT_COMPONENT_WORDS).map(
          ([component, words]: [
            string,
            OneUptimeAgentComponentWords | undefined,
          ]) => {
            return [
              component,
              [words!.setting, words!.secondSetting].filter(Boolean),
            ];
          },
        ),
      ),
    ).toEqual({
      [OneUptimeAgentComponent.NodeCollector]: [
        "--set logs.mode=api",
        "--set hostMetrics.enabled=false",
      ],
      [OneUptimeAgentComponent.Ebpf]: ["--set ebpf.enabled=false"],
      [OneUptimeAgentComponent.Profiler]: ["--set profiling.enabled=false"],
      [OneUptimeAgentComponent.NodeBenchmark]: [
        "--set compliance.nodeBenchmark.enabled=false",
      ],
    });
  });
});

function agentPod(
  name: string,
  workload: { kind: string; name: string },
  spec: JSONObject,
  agentComponent?: OneUptimeAgentComponent,
): KubernetesCompliancePod {
  return {
    namespace: "oneuptime-agent",
    name,
    workload: { ...workload, namespace: "oneuptime-agent" },
    serviceAccountName: "kb-agent-kubernetes-agent",
    security: readPodSecurity(spec),
    images: ["otel/opentelemetry-collector-contrib:0.165.0"],
    ...(agentComponent ? { agentComponent } : {}),
  };
}

function agentCluster(): KubernetesComplianceSnapshot {
  return {
    version: { major: 1, minor: 33 },
    provider: null,
    pods: [
      agentPod(
        "kb-agent-kubernetes-agent-logs-x1",
        { kind: "DaemonSet", name: "kb-agent-kubernetes-agent-logs" },
        NODE_COLLECTOR_SPEC,
        OneUptimeAgentComponent.NodeCollector,
      ),
      agentPod(
        "kb-agent-kubernetes-agent-ebpf-x1",
        { kind: "DaemonSet", name: "kb-agent-kubernetes-agent-ebpf" },
        EBPF_SPEC,
        OneUptimeAgentComponent.Ebpf,
      ),
      agentPod(
        "kb-agent-kubernetes-agent-7d9f8-abcde",
        { kind: "Deployment", name: "kb-agent-kubernetes-agent" },
        METRICS_COLLECTOR_SPEC,
        OneUptimeAgentComponent.Other,
      ),
      // A workload of the cluster's own, beside the agent's.
      {
        ...agentPod(
          "fluent-bit-x1",
          { kind: "DaemonSet", name: "fluent-bit" },
          NODE_COLLECTOR_SPEC,
        ),
        namespace: "logging",
        workload: {
          kind: "DaemonSet",
          namespace: "logging",
          name: "fluent-bit",
        },
      },
    ],
    templates: [
      {
        workload: {
          kind: "CronJob",
          namespace: "oneuptime-agent",
          name: "kb-agent-kubernetes-agent-kube-bench-workers",
        },
        security: readPodSecurity(KUBE_BENCH_SPEC),
        agentComponent: OneUptimeAgentComponent.NodeBenchmark,
      },
    ],
    namespaces: [],
    roles: [],
    bindings: [],
    serviceAccounts: [],
    networkPolicies: [],
    hasPolicyObjects: false,
  };
}

function findingsOf(
  result: KubernetesComplianceFrameworkResult,
  requirement: string,
): Array<KubernetesComplianceFinding> {
  const row: KubernetesComplianceRequirementResult | undefined =
    result.requirements.find(
      (each: KubernetesComplianceRequirementResult): boolean => {
        return each.requirement === requirement;
      },
    );

  return row?.findings || [];
}

function componentsOf(
  findings: Array<KubernetesComplianceFinding>,
): Array<[string, OneUptimeAgentComponent | undefined]> {
  return findings.map(
    (
      finding: KubernetesComplianceFinding,
    ): [string, OneUptimeAgentComponent | undefined] => {
      return [finding.object.name, finding.oneUptimeAgent?.component];
    },
  );
}

describe("a finding on the agent's own workload says whose it is", () => {
  test("Baseline's HostPath Volumes: the node collector and the eBPF instrumentation are the agent's, fluent-bit is not", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        agentCluster(),
        [],
      );

    expect(
      componentsOf(findingsOf(result, PodSecurityControl.HostPathVolumes)),
    ).toEqual([
      ["fluent-bit", undefined],
      // By namespace, then kind: the CronJob before the DaemonSets.
      [
        "kb-agent-kubernetes-agent-kube-bench-workers",
        OneUptimeAgentComponent.NodeBenchmark,
      ],
      ["kb-agent-kubernetes-agent-ebpf", OneUptimeAgentComponent.Ebpf],
      ["kb-agent-kubernetes-agent-logs", OneUptimeAgentComponent.NodeCollector],
    ]);
    expect(
      componentsOf(findingsOf(result, PodSecurityControl.PrivilegedContainers)),
    ).toEqual([
      ["kb-agent-kubernetes-agent-ebpf", OneUptimeAgentComponent.Ebpf],
    ]);
  });

  test("a workload of the agent's read from its template says so too", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        agentCluster(),
        [],
      );
    const kubeBench: KubernetesComplianceFinding | undefined = findingsOf(
      result,
      PodSecurityControl.HostNamespaces,
    ).find((finding: KubernetesComplianceFinding): boolean => {
      return finding.object.kind === "CronJob";
    });

    expect(kubeBench?.isFromTemplate).toBe(true);
    expect(kubeBench?.oneUptimeAgent).toEqual({
      nodesProxyReasons: [],
      component: OneUptimeAgentComponent.NodeBenchmark,
    });
  });

  test("the agent's workloads that need nothing say they are its own, with no reason", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssRestricted,
        agentCluster(),
        [],
      );
    const metrics: KubernetesComplianceFinding | undefined = findingsOf(
      result,
      PodSecurityControl.RunningAsNonRoot,
    ).find((finding: KubernetesComplianceFinding): boolean => {
      return finding.object.name === "kb-agent-kubernetes-agent";
    });

    expect(metrics?.oneUptimeAgent?.component).toBe(
      OneUptimeAgentComponent.Other,
    );
    expect(hasOneUptimeAgentReason(metrics?.oneUptimeAgent?.component)).toBe(
      false,
    );
  });

  test("the CIS benchmark's and the NSA/CISA guide's pod controls say so as well", () => {
    for (const [framework, requirement] of [
      [KubernetesComplianceFramework.CisKubernetes, "5.2.2"],
      [
        KubernetesComplianceFramework.NsaCisaHardening,
        "No privileged containers",
      ],
    ] as Array<[KubernetesComplianceFramework, string]>) {
      const result: KubernetesComplianceFrameworkResult =
        scoreKubernetesFramework(framework, agentCluster(), []);

      expect([
        framework,
        componentsOf(findingsOf(result, requirement)),
      ]).toEqual([
        framework,
        [["kb-agent-kubernetes-agent-ebpf", OneUptimeAgentComponent.Ebpf]],
      ]);
    }
  });

  test("accepted for the framework with its reason, the agent's workload passes, and fluent-bit still fails", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        agentCluster(),
        [],
        [
          {
            id: "agent-node-collector",
            framework: KubernetesComplianceFramework.PssBaseline,
            requirement: "",
            object: {
              kind: "DaemonSet",
              namespace: "oneuptime-agent",
              name: "kb-agent-kubernetes-agent-logs",
            },
          },
        ],
      );
    const hostPath: KubernetesComplianceRequirementResult | undefined =
      result.requirements.find((row: KubernetesComplianceRequirementResult) => {
        return row.requirement === PodSecurityControl.HostPathVolumes;
      });

    expect(hostPath?.status).toBe(ComplianceRequirementStatus.Failing);
    expect(
      hostPath?.findings.map((finding: KubernetesComplianceFinding) => {
        return finding.object.name;
      }),
    ).not.toContain("kb-agent-kubernetes-agent-logs");
    expect(
      hostPath?.accepted?.map(
        (finding: KubernetesComplianceAcceptedFinding) => {
          return [finding.object.name, finding.oneUptimeAgent?.component];
        },
      ),
    ).toEqual([
      ["kb-agent-kubernetes-agent-logs", OneUptimeAgentComponent.NodeCollector],
    ]);
    expect(
      hostPath?.findings.map((finding: KubernetesComplianceFinding) => {
        return finding.object.name;
      }),
    ).toContain("fluent-bit");
  });

  test("the hardened collectors leave only the node collector's explained findings under Restricted (#10131)", () => {
    const hardenedMetricsSpec: JSONObject = {
      securityContext: {
        runAsNonRoot: true,
        seccompProfile: { type: "RuntimeDefault" },
      },
      containers: [
        {
          name: "otel-collector",
          securityContext: {
            allowPrivilegeEscalation: false,
            readOnlyRootFilesystem: true,
            capabilities: { drop: ["ALL"] },
          },
          resources: {
            limits: { cpu: "1000m", memory: "4Gi" },
          },
        },
      ],
    };

    const hardenedNodeCollectorSpec: JSONObject = {
      securityContext: {
        seccompProfile: { type: "RuntimeDefault" },
      },
      containers: [
        {
          name: "otel-collector",
          securityContext: {
            allowPrivilegeEscalation: false,
            readOnlyRootFilesystem: true,
            capabilities: { drop: ["ALL"] },
          },
          resources: {
            limits: { cpu: "200m", memory: "512Mi" },
          },
        },
      ],
      volumes: [
        { name: "varlogpods", hostPath: { path: "/var/log/pods" } },
        { name: "host-proc", hostPath: { path: "/proc" } },
        { name: "host-sys", hostPath: { path: "/sys" } },
        { name: "host-root", hostPath: { path: "/" } },
      ],
    };

    const hardenedNoHostPathNodeCollectorSpec: JSONObject = {
      securityContext: {
        runAsNonRoot: true,
        seccompProfile: { type: "RuntimeDefault" },
      },
      containers: [
        {
          name: "otel-collector",
          securityContext: {
            allowPrivilegeEscalation: false,
            readOnlyRootFilesystem: true,
            capabilities: { drop: ["ALL"] },
          },
          resources: {
            limits: { cpu: "200m", memory: "512Mi" },
          },
        },
      ],
    };

    const snapshot: KubernetesComplianceSnapshot = {
      version: { major: 1, minor: 33 },
      provider: null,
      pods: [
        agentPod(
          "kb-agent-kubernetes-agent-7d9f8-abcde",
          { kind: "Deployment", name: "kb-agent-kubernetes-agent" },
          hardenedMetricsSpec,
          OneUptimeAgentComponent.Other,
        ),
        agentPod(
          "kb-agent-kubernetes-agent-logs-x1",
          { kind: "DaemonSet", name: "kb-agent-kubernetes-agent-logs" },
          hardenedNodeCollectorSpec,
          OneUptimeAgentComponent.NodeCollector,
        ),
      ],
      templates: [],
      namespaces: [],
      roles: [],
      bindings: [],
      serviceAccounts: [],
      networkPolicies: [],
      hasPolicyObjects: false,
    };

    const restricted: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssRestricted,
        snapshot,
        [],
      );
    const failedByObject: Record<string, Array<string>> = {};

    for (const row of restricted.requirements) {
      for (const finding of row.findings) {
        const list: Array<string> = failedByObject[finding.object.name] || [];

        list.push(row.requirement);
        failedByObject[finding.object.name] = list;
      }
    }

    // The metrics collector passes every Restricted control.
    expect(failedByObject["kb-agent-kubernetes-agent"]).toBeUndefined();
    // The node collector fails only the hostPath and non-root controls it needs.
    expect(failedByObject["kb-agent-kubernetes-agent-logs"]).toEqual([
      PodSecurityControl.HostPathVolumes,
      PodSecurityControl.VolumeTypes,
      PodSecurityControl.RunningAsNonRoot,
    ]);
    // Its reason explains both hostPath mounts and running as root.
    expect(
      ONEUPTIME_AGENT_COMPONENT_WORDS[OneUptimeAgentComponent.NodeCollector]!
        .why,
    ).toMatch(/hostPath.*root/);

    // Neither collector fails NSA/CISA's read-only root filesystem control.
    const nsa: KubernetesComplianceFrameworkResult = scoreKubernetesFramework(
      KubernetesComplianceFramework.NsaCisaHardening,
      snapshot,
      [],
    );

    expect(findingsOf(nsa, "Immutable container file systems")).toEqual([]);

    /*
     * With no hostPath mounts (logs.mode=api and hostMetrics.enabled=false),
     * the node collector passes every Restricted control too.
     */
    const noHostPathRestricted: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssRestricted,
        {
          ...snapshot,
          pods: [
            agentPod(
              "kb-agent-kubernetes-agent-logs-x1",
              { kind: "DaemonSet", name: "kb-agent-kubernetes-agent-logs" },
              hardenedNoHostPathNodeCollectorSpec,
              OneUptimeAgentComponent.NodeCollector,
            ),
          ],
        },
        [],
      );
    const noHostPathFindings: Array<KubernetesComplianceFinding> =
      noHostPathRestricted.requirements.flatMap(
        (row: KubernetesComplianceRequirementResult) => {
          return row.findings;
        },
      );

    expect(noHostPathFindings).toEqual([]);
  });
});

/*
 * WHAT THE NODE COLLECTOR READS FROM ITS NODE (#12522). The chart has left
 * host metrics off since #12452, so a default install's node collector
 * mounts /var/log/pods alone: no /, /proc or /sys. Its finding says what
 * its pods mount, and the page names only that, and offers only the values
 * that remove it.
 */
describe("the node collector says what its pods read from the node", () => {
  const PodLogs: OneUptimeAgentNodeRead = OneUptimeAgentNodeRead.PodLogs;
  const HostMetrics: OneUptimeAgentNodeRead =
    OneUptimeAgentNodeRead.HostMetrics;
  const NodeCollector: OneUptimeAgentComponent =
    OneUptimeAgentComponent.NodeCollector;
  // The node collector as the chart's defaults run it since #12452.
  const DEFAULT_NODE_COLLECTOR_SPEC: JSONObject = {
    containers: [{ name: "otel-collector" }],
    volumes: [{ name: "varlogpods", hostPath: { path: "/var/log/pods" } }],
  };
  const LOGS_DAEMONSET: { kind: string; name: string } = {
    kind: "DaemonSet",
    name: "kb-agent-kubernetes-agent-logs",
  };

  function settingsOf(
    words: OneUptimeAgentComponentWords | undefined,
  ): Array<string | undefined> {
    return [words?.setting, words?.secondSetting].filter(Boolean);
  }

  function nodeCollectorFinding(
    result: KubernetesComplianceFrameworkResult,
  ): KubernetesComplianceFinding | undefined {
    return findingsOf(result, PodSecurityControl.HostPathVolumes).find(
      (finding: KubernetesComplianceFinding): boolean => {
        return finding.object.name === LOGS_DAEMONSET.name;
      },
    );
  }

  test("by the paths its pods mount from the node", () => {
    expect(getNodeCollectorReads(["/var/log/pods"])).toEqual([PodLogs]);
    expect(
      getNodeCollectorReads(["/var/log/pods", "/proc", "/sys", "/"]),
    ).toEqual([PodLogs, HostMetrics]);
    // logs.mode=api with hostMetrics.enabled.
    expect(getNodeCollectorReads(["/proc", "/sys", "/"])).toEqual([
      HostMetrics,
    ]);
    // Any one of the three is host metrics, however its path is spelled.
    expect(getNodeCollectorReads(["/proc/"])).toEqual([HostMetrics]);
    expect(getNodeCollectorReads(["/sys"])).toEqual([HostMetrics]);
    expect(getNodeCollectorReads(["/"])).toEqual([HostMetrics]);
    // The audit logs' directory, another log directory, or nothing is neither.
    expect(getNodeCollectorReads(["/var/log/kubernetes"])).toEqual([]);
    expect(getNodeCollectorReads(["/var/log"])).toEqual([]);
    expect(getNodeCollectorReads([])).toEqual([]);
    expect(getNodeCollectorReads([null, undefined, ""])).toEqual([]);
  });

  test("a node collector mounting only /var/log/pods names pod logs alone, and offers only logs.mode=api", () => {
    const words: OneUptimeAgentComponentWords | undefined =
      getOneUptimeAgentWords({
        component: NodeCollector,
        nodeReads: [PodLogs],
      });

    expect(words?.why).toBe(
      "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods through a read-only hostPath mount, which takes root where those node files belong to root.",
    );
    expect(words?.why).not.toMatch(/\/proc|\/sys|host metrics/);
    expect(settingsOf(words)).toEqual(["--set logs.mode=api"]);
    expect(words?.turnOff).toBe(
      "{{setting}} reads pod logs through the Kubernetes API instead.",
    );
  });

  test("one with the host-root, host-proc and host-sys mounts reads as it did", () => {
    const both: OneUptimeAgentComponentWords | undefined =
      ONEUPTIME_AGENT_COMPONENT_WORDS[NodeCollector];

    expect(
      getOneUptimeAgentWords({
        component: NodeCollector,
        nodeReads: [PodLogs, HostMetrics],
      }),
    ).toEqual(both);
    expect(both?.why).toBe(
      "The OneUptime Kubernetes agent's node collector reads pod logs from each node's /var/log/pods, and host metrics from its /proc and /sys, through read-only hostPath mounts, which takes root where those node files belong to root.",
    );
    expect(settingsOf(both)).toEqual([
      "--set logs.mode=api",
      "--set hostMetrics.enabled=false",
    ]);
    // So does one from a server before #12522, which says nothing of what it reads.
    expect(getOneUptimeAgentWords({ component: NodeCollector })).toEqual(both);
  });

  test("one reading host metrics alone names them alone, and offers only hostMetrics.enabled=false", () => {
    const words: OneUptimeAgentComponentWords | undefined =
      getOneUptimeAgentWords({
        component: NodeCollector,
        nodeReads: [HostMetrics],
      });

    expect(words?.why).toBe(
      "The OneUptime Kubernetes agent's node collector reads host metrics from each node's /proc and /sys through read-only hostPath mounts, which takes root where those node files belong to root.",
    );
    expect(settingsOf(words)).toEqual(["--set hostMetrics.enabled=false"]);
    expect(words?.turnOff).toBe("{{setting}} leaves out /proc and /sys.");
  });

  test("one reading neither needs nothing a control fails for it, and says only that it is the agent's own", () => {
    expect(
      getOneUptimeAgentWords({ component: NodeCollector, nodeReads: [] }),
    ).toBeUndefined();
  });

  test("the other components' words do not depend on it", () => {
    for (const component of [
      OneUptimeAgentComponent.Ebpf,
      OneUptimeAgentComponent.Profiler,
      OneUptimeAgentComponent.NodeBenchmark,
      OneUptimeAgentComponent.Other,
    ]) {
      expect(getOneUptimeAgentWords({ component, nodeReads: [] })).toBe(
        ONEUPTIME_AGENT_COMPONENT_WORDS[component],
      );
    }
    expect(getOneUptimeAgentWords({ component: null })).toBeUndefined();
  });

  test("the scoring says what a default install's node collector mounts, on its finding of every control", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssRestricted,
        {
          ...agentCluster(),
          pods: [
            agentPod(
              "kb-agent-kubernetes-agent-logs-x1",
              LOGS_DAEMONSET,
              DEFAULT_NODE_COLLECTOR_SPEC,
              NodeCollector,
            ),
          ],
          templates: [],
        },
        [],
      );
    const findings: Array<KubernetesComplianceFinding> =
      result.requirements.flatMap(
        (row: KubernetesComplianceRequirementResult) => {
          return row.findings;
        },
      );

    // HostPath Volumes, Volume Types, Running as Non-root, and more.
    expect(findings.length).toBeGreaterThan(1);
    for (const finding of findings) {
      expect(finding.oneUptimeAgent).toEqual({
        nodesProxyReasons: [],
        component: NodeCollector,
        nodeReads: [PodLogs],
      });
    }
  });

  test("one collecting host metrics says both, and the agent's other workloads say nothing of it", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        agentCluster(),
        [],
      );

    expect(nodeCollectorFinding(result)?.oneUptimeAgent?.nodeReads).toEqual([
      PodLogs,
      HostMetrics,
    ]);
    expect(
      findingsOf(result, PodSecurityControl.HostPathVolumes).find(
        (finding: KubernetesComplianceFinding): boolean => {
          return finding.object.name === "kb-agent-kubernetes-agent-ebpf";
        },
      )?.oneUptimeAgent,
    ).toEqual({
      nodesProxyReasons: [],
      component: OneUptimeAgentComponent.Ebpf,
    });
  });

  test("a node collector on no node says what its pod template mounts", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        {
          ...agentCluster(),
          pods: [],
          templates: [
            {
              workload: { ...LOGS_DAEMONSET, namespace: "oneuptime-agent" },
              security: readPodSecurity(DEFAULT_NODE_COLLECTOR_SPEC),
              agentComponent: NodeCollector,
            },
          ],
        },
        [],
      );
    const finding: KubernetesComplianceFinding | undefined =
      nodeCollectorFinding(result);

    expect(finding?.isFromTemplate).toBe(true);
    expect(finding?.oneUptimeAgent?.nodeReads).toEqual([PodLogs]);
  });

  test("a workload whose pods mount different paths, as during a rollout, says what any of them reads", () => {
    const result: KubernetesComplianceFrameworkResult =
      scoreKubernetesFramework(
        KubernetesComplianceFramework.PssBaseline,
        {
          ...agentCluster(),
          pods: [
            agentPod(
              "kb-agent-kubernetes-agent-logs-old",
              LOGS_DAEMONSET,
              NODE_COLLECTOR_SPEC,
              NodeCollector,
            ),
            agentPod(
              "kb-agent-kubernetes-agent-logs-new",
              LOGS_DAEMONSET,
              DEFAULT_NODE_COLLECTOR_SPEC,
              NodeCollector,
            ),
          ],
        },
        [],
      );

    expect(nodeCollectorFinding(result)?.podCount).toBe(2);
    expect(nodeCollectorFinding(result)?.oneUptimeAgent?.nodeReads).toEqual([
      PodLogs,
      HostMetrics,
    ]);
  });
});
