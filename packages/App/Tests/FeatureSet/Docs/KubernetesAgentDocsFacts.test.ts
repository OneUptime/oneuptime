import {
  DocsFence,
  TRANSLATED_LANGUAGES,
  readPage,
  scanMarkdown,
} from "./DocsContentSupport";
import { ONEUPTIME_LABEL_ATTRIBUTE_PREFIX } from "Common/Server/Utils/Telemetry/OneuptimeLabel";
import {
  KUBERNETES_AGENT_HELM_NAMESPACE,
  KUBERNETES_AGENT_HELM_RELEASE,
} from "../../../FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/DocumentationMarkdown";
import { getAllKubernetesAlertTemplates } from "Common/Types/Monitor/KubernetesAlertTemplates";
import {
  OPENSHIFT_STATUS_MIN_SNAPSHOTS,
  getAllOpenShiftAlertTemplates,
} from "Common/Types/Monitor/OpenShiftAlertTemplates";
import ObjectID from "Common/Types/ObjectID";
import { describe, expect, it } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * What the English "Kubernetes Agent (Helm install)" page says about the
 * kubernetes-agent Helm chart, held to the chart: the defaults of every
 * option the page's tables give, the presets and what each one runs, the
 * workloads and their labels, the requirements, and the install, upgrade
 * and troubleshooting commands. Changing a default in values.yaml, a preset
 * helper or a workload fails this until the English page follows;
 * TemplatingAndAgentMonitorDocsTranslations then holds the 16 translations
 * to the English page.
 */

const PAGE: string = "monitor/kubernetes-agent";
const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
const CHART_DIR: string = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "kubernetes-agent",
);

const TABLE_DELIMITER_ROW: RegExp = /^\|\s*:?-/;
const SET_FLAG: RegExp = /--set\s+([\w.]+)=(\S+)/g;
const HELM_RELEASE_COMMAND: RegExp =
  /^helm (install|upgrade) (\S+) oneuptime\/kubernetes-agent/;

/*
 * js-yaml from Common/node_modules, as StorageArrayDocs and QueuesDocs load
 * it: Common declares js-yaml 4, App declares no YAML parser.
 */
interface JsYamlModule {
  load: (text: string) => unknown;
}

/* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
const jsYaml: JsYamlModule = require(
  path.join(REPO_ROOT, "packages", "Common", "node_modules", "js-yaml"),
);
/* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */

const english: string = readPage("en", PAGE);

function chartFile(relative: string): string {
  return fs.readFileSync(path.join(CHART_DIR, relative), "utf8");
}

const values: Record<string, unknown> = jsYaml.load(
  chartFile("values.yaml"),
) as Record<string, unknown>;

// A value of values.yaml by its dotted path.
function valueAt(dotted: string): unknown {
  return dotted.split(".").reduce((current: unknown, key: string): unknown => {
    return (current as Record<string, unknown> | undefined)?.[key];
  }, values);
}

/*
 * Every table body row of the page whose first cell is the backticked
 * `option`. A table's header row, the one above its delimiter row, is not
 * one: the Pod logs table is headed `logs.mode`.
 */
function rowsFor(option: string): Array<Array<string>> {
  const lines: Array<string> = english.split("\n");

  return lines
    .filter((line: string, index: number): boolean => {
      return (
        line.startsWith(`| \`${option}\` |`) &&
        !TABLE_DELIMITER_ROW.test(lines[index + 1] || "")
      );
    })
    .map((line: string): Array<string> => {
      return line
        .slice(1, -1)
        .split("|")
        .map((cell: string): string => {
          return cell.trim();
        });
    });
}

// The body rows of the first table after a heading.
function tableAfter(heading: string): Array<Array<string>> {
  const lines: Array<string> = english.split("\n");
  const start: number = lines.indexOf(heading);

  expect({ heading, found: start >= 0 }).toEqual({ heading, found: true });

  const rows: Array<Array<string>> = [];
  let started: boolean = false;

  for (const line of lines.slice(start + 1)) {
    if (!line.startsWith("|")) {
      if (started) {
        break;
      }
      continue;
    }

    started = true;

    if (TABLE_DELIMITER_ROW.test(line)) {
      continue;
    }

    rows.push(
      line
        .slice(1, -1)
        .split("|")
        .map((cell: string): string => {
          return cell.trim();
        }),
    );
  }

  return rows.slice(1);
}

function bashBlocks(): Array<string> {
  return scanMarkdown(english)
    .fences.filter((fence: DocsFence): boolean => {
      return fence.lang === "bash";
    })
    .map((fence: DocsFence): string => {
      return fence.code;
    });
}

// The --set flags of a command, joined over its continuation lines.
function setFlags(command: string): Record<string, string> {
  const flags: Record<string, string> = {};

  for (const match of command.replace(/\\\n/g, " ").matchAll(SET_FLAG)) {
    flags[match[1] as string] = match[2] as string;
  }

  return flags;
}

/*
 * The page's default for each option, as its tables write it, and the value
 * values.yaml gives it.
 */
const DEFAULTS: Array<{ option: string; page: string; chart: unknown }> = [
  { option: "ebpf.features.httpMetrics", page: "on", chart: true },
  { option: "ebpf.features.spanMetrics", page: "on", chart: true },
  { option: "ebpf.features.serviceGraph", page: "on", chart: true },
  { option: "ebpf.features.networkMetrics", page: "on", chart: true },
  {
    option: "ebpf.features.networkInterZoneMetrics",
    page: "off",
    chart: false,
  },
  { option: "ebpf.features.tcpStats", page: "on", chart: true },
  { option: "ebpf.contextPropagation", page: "on", chart: true },
  {
    option: "ebpf.contextPropagationMode",
    page: "`headers`",
    chart: "headers",
  },
  { option: "ebpf.trackRequestHeaders", page: "on", chart: true },
  { option: "ebpf.logToTraceCorrelation", page: "`false`", chart: false },
  { option: "ebpf.enabled", page: "`false`", chart: false },
  { option: "ebpf.image.tag", page: "`v0.14.0`", chart: "v0.14.0" },
  { option: "ebpf.autoTargetExe", page: "`*`", chart: "*" },
  { option: "ebpf.logLevel", page: "`info`", chart: "info" },
  { option: "ebpf.printTraces", page: "`false`", chart: false },
  { option: "profiling.enabled", page: "`false`", chart: false },
  { option: "profiling.image.tag", page: "`0.152.0`", chart: "0.152.0" },
  { option: "profiling.samplesPerSecond", page: "`19`", chart: 19 },
  { option: "profiling.offCpuThreshold", page: "`0`", chart: 0 },
  { option: "profiling.tracers", page: '`""` (every runtime)', chart: "" },
  { option: "profiling.obiProcessContext", page: "`true`", chart: true },
  // Off by default (#12452): no OneUptime page or monitor template reads them.
  { option: "hostMetrics.enabled", page: "off", chart: false },
  {
    option: "kubeletstats.utilizationMetrics.enabled",
    page: "on",
    chart: true,
  },
  { option: "kubeletstats.volumeMetrics.enabled", page: "on", chart: true },
  { option: "cadvisor.enabled", page: "off", chart: false },
  { option: "auditLogs.enabled", page: "off", chart: false },
  { option: "csi.enabled", page: "off", chart: false },
  { option: "coreDns.enabled", page: "off", chart: false },
  { option: "controlPlane.enabled", page: "off", chart: false },
  // Off by default for a lightweight install; opt in with cost.enabled=auto or profile=full.
  { option: "cost.enabled", page: "`false`", chart: false },
  { option: "preset", page: "(empty: `standard`)", chart: "" },
  { option: "oneuptime.labels", page: "`{}`", chart: {} },
  { option: "filters.logs.minSeverity", page: '`""`', chart: "" },
  { option: "filters.metrics.exclude", page: "`[]`", chart: [] },
  { option: "sampling.traces.percentage", page: "`100`", chart: 100 },
  { option: "logs.enabled", page: "`true`", chart: true },
  { option: "logs.mode", page: "(from `preset`)", chart: "" },
  { option: "logs.windowsPods.enabled", page: "`false`", chart: false },
  { option: "logs.api.replicas", page: "`1`", chart: 1 },
  { option: "aiAgent.enabled", page: "`false`", chart: false },
];

describe("Kubernetes Agent (Helm install), against the chart", () => {
  it("is titled as its nav link", () => {
    expect(english.split("\n")[0]).toBe("# Kubernetes Agent (Helm install)");
  });

  it.each(DEFAULTS)(
    "$option: the page's default is the chart's",
    (entry: { option: string; page: string; chart: unknown }) => {
      const rows: Array<Array<string>> = rowsFor(entry.option);

      expect(rows.length).toBeGreaterThan(0);

      for (const row of rows) {
        expect({ option: entry.option, default: row[1] }).toEqual({
          option: entry.option,
          default: entry.page,
        });
      }

      expect(valueAt(entry.option)).toEqual(entry.chart);
    },
  );

  it("kube-state-metrics: off, bundled by default, or an endpoint of your own", () => {
    expect(
      rowsFor("kubeStateMetrics.enabled").map((row: Array<string>) => {
        return row[1];
      }),
    ).toEqual(["off", "`false`"]);
    expect(valueAt("kubeStateMetrics.enabled")).toBe(false);
    expect(valueAt("kubeStateMetrics.mode")).toBe("bundled");
    expect(english).toContain(
      "`kubeStateMetrics.mode: bundled` (the default) runs a small kube-state-metrics for you; `external` reads one you already run, at `kubeStateMetrics.endpoint`.",
    );
  });

  it("the eBPF resources are the chart's", () => {
    expect(valueAt("ebpf.resources.requests")).toEqual({
      cpu: "100m",
      memory: "512Mi",
    });
    expect(valueAt("ebpf.resources.limits")).toEqual({
      cpu: "2000m",
      memory: "2Gi",
    });
    expect(rowsFor("ebpf.resources.*")[0]![1]).toBe(
      "`100m` CPU and `512Mi` memory requested, `2000m` and `2Gi` limits",
    );
  });

  it("the default eBPF exclusions cover every kind of executable the page names", () => {
    const excluded: Array<string> = (
      valueAt("ebpf.excludeExePaths") as string
    ).split(",");

    expect(rowsFor("ebpf.excludeExePaths")[0]![1]).toBe(
      "Shells, cluster plumbing, service-mesh sidecars, CNI agents, browsers, ClickHouse, collectors and OBI itself",
    );

    for (const entry of [
      "*/sh",
      "*/bash",
      "*/kubelet",
      "*/containerd*",
      "*/runc",
      "*/envoy",
      "*/linkerd2-proxy",
      "*/cilium-agent",
      "*/calico-node",
      "*/chrome",
      "*/firefox",
      "*/clickhouse",
      "*/otelcol*",
      "*/ebpf-instrument",
      "*/obi",
    ]) {
      expect({ entry, excluded: excluded.includes(entry) }).toEqual({
        entry,
        excluded: true,
      });
    }
  });

  it("the default log enricher selector is the chart's", () => {
    expect(valueAt("ebpf.logEnricher.services")).toEqual([
      { service: [{ exe_path: "*" }] },
    ]);
    expect(rowsFor("ebpf.logEnricher.services")[0]![1]).toBe(
      '`[{service: [{exe_path: "*"}]}]`',
    );
  });

  it("namespace filters leave kube-system out of pod logs and eBPF discovery by default", () => {
    expect(valueAt("namespaceFilters.rules")).toEqual([
      {
        action: "exclude",
        namespaces: ["kube-system"],
        scopes: ["podLogs", "ebpfDiscovery"],
      },
    ]);
    expect(rowsFor("namespaceFilters.rules")[0]![1]).toBe(
      "Leaves `kube-system` out of `podLogs` and `ebpfDiscovery`",
    );
  });

  it("cAdvisor sends the three metrics the page names, and nothing else", () => {
    expect(valueAt("cadvisor.metricsAllowlist")).toEqual([
      "container_cpu_cfs_throttled_seconds_total",
      "container_cpu_cfs_periods_total",
      "container_oom_events_total",
    ]);
    expect(rowsFor("cadvisor.enabled")[0]![2]).toContain(
      "`container_cpu_cfs_throttled_seconds_total`, `container_cpu_cfs_periods_total` and `container_oom_events_total`, and nothing else.",
    );
  });

  /*
   * The rows used to promise a "PVC Low Disk Space" monitor and CPU and
   * memory "saturation monitors" that read 0 for a pod without limits.
   * kubeletstats emits no limit or request utilization at all where there is
   * nothing to divide by. The volume metrics are read by the template that
   * exists, PVC Almost Full, and by the claims pages (#9539).
   */
  it("promises only the templates that exist, and no series where kubeletstats emits none", () => {
    const names: Array<string> = getAllKubernetesAlertTemplates().map(
      (template: { name: string }): string => {
        return template.name;
      },
    );

    expect(names).not.toContain("PVC Low Disk Space");
    expect(names).toContain("PVC Almost Full");
    expect(names).toEqual(
      expect.arrayContaining([
        "Pod CPU Saturating Container Limit",
        "Pod Memory Saturating Container Limit",
      ]),
    );
    expect(rowsFor("kubeletstats.utilizationMetrics.enabled")[0]![2]).toContain(
      "which the Pod CPU and Pod Memory Saturating Container Limit templates read. A container with no limit (or request) gets none of these series, and a pod only when every container in it has one.",
    );
    expect(rowsFor("kubeletstats.volumeMetrics.enabled")[0]![2]).toContain(
      "named by its claim: the used, free and capacity on the Persistent Volume Claims pages, and what the PVC Almost Full template reads.",
    );
    expect(english).not.toContain("PVC Low Disk Space monitor");
    expect(english).not.toContain("Always 0");

    const valuesText: string = chartFile("values.yaml");
    for (const promised of [
      "PVC Low Disk Space",
      "OOM Kills, High CPU Throttling",
      "Always 0",
      "`.*` is appended to it",
    ]) {
      expect({ promised, inValues: valuesText.includes(promised) }).toEqual({
        promised,
        inValues: false,
      });
    }
  });

  /*
   * values.yaml said `.*` is appended to each kube-state-metrics allowlist
   * entry, so `kube_pod_status` would keep `kube_pod_status_phase`. The
   * collector keeps a metric only when its whole name matches an entry.
   */
  it("kube-state-metrics' allowlist matches whole metric names, as values.yaml now says", () => {
    expect(chartFile("templates/configmap-deployment.yaml")).toContain(
      'regex: "^({{ join "|" .Values.kubeStateMetrics.metricsAllowlist }})$"',
    );
    expect(chartFile("values.yaml")).toContain(
      "Each entry is a regular expression the WHOLE metric name must match",
    );
  });

  it("audit logs, CoreDNS and CSI read where the page says", () => {
    expect(valueAt("auditLogs.paths")).toContain(
      "/var/log/kubernetes/audit.log",
    );
    expect(valueAt("coreDns.port")).toBe(9153);
    expect(chartFile("values.yaml")).toContain(
      "`app.kubernetes.io/component: csi-driver` or `app: csi-driver`",
    );
    expect(english).toContain("`/var/log/kubernetes/audit.log`");
    expect(english).toContain("`:9153/metrics`");
    expect(english).toContain(
      "pods labelled `app=csi-driver` or `app.kubernetes.io/component=csi-driver`",
    );
  });

  describe("presets", () => {
    const helpers: string = chartFile("templates/_helpers.tpl");

    it("are the chart's five, in the table's order", () => {
      const schema: {
        properties: { preset: { enum: Array<string> } };
      } = JSON.parse(chartFile("values.schema.json"));

      expect(schema.properties.preset.enum).toEqual([
        "",
        "standard",
        "gke-autopilot",
        "eks-fargate",
        "openshift",
        "openshift-restricted",
      ]);
      expect(
        tableAfter("## Pick a preset").map((row: Array<string>): string => {
          return row[0] as string;
        }),
      ).toEqual([
        "`standard` (default)",
        "`gke-autopilot`",
        "`eks-fargate`",
        "`openshift`",
        "`openshift-restricted`",
      ]);
    });

    it("read logs through the API where hostPath is refused: GKE Autopilot, EKS Fargate and openshift-restricted", () => {
      expect(helpers).toContain(
        '{{- if or (eq $preset "gke-autopilot") (eq $preset "eks-fargate") (eq $preset "openshift-restricted") -}}\napi',
      );
      expect(helpers).toContain(
        'define "kubernetes-agent.hostPathAvailable" -}}\n{{- $preset := default "" .Values.preset -}}\n{{- if or (eq $preset "gke-autopilot") (eq $preset "eks-fargate") (eq $preset "openshift-restricted") -}}\nfalse',
      );

      const rows: Array<Array<string>> = tableAfter("## Pick a preset");

      expect(rows[0]![2]).toBe("The node collector reads `/var/log/pods`");
      for (const row of [rows[1]!, rows[2]!, rows[4]!]) {
        expect(row[2]).toBe(
          "The log tailer reads them through the Kubernetes API",
        );
      }
    });

    it("on openshift-restricted read the kubelet without hostPath, as on GKE Autopilot, under restricted-v2 with no SCC of the chart's", () => {
      const rows: Array<Array<string>> = tableAfter("## Pick a preset");

      expect(rows[4]![3]).toBe(
        "Kubelet metrics, and cAdvisor metrics when turned on, without `hostPath`",
      );
      expect(rows[4]![1]).toBe(
        "**OpenShift**, where an admin will not add an SCC",
      );
      expect(helpers).toContain(
        'define "kubernetes-agent.openshiftSccs" -}}\n{{- if eq (default "" .Values.preset) "openshift" -}}\ntrue',
      );
      expect(chartFile("templates/openshift-scc.yaml")).toContain(
        '{{- if eq (include "kubernetes-agent.openshiftSccs" .) "true" }}',
      );
      expect(english).toContain(
        "Where an admin will not add an SCC, install with `--set preset=openshift-restricted` instead. The chart then creates no SCC and every pod runs under `restricted-v2`, so pod logs come through the Kubernetes API, and there are no OS metrics, eBPF traces or profiles.",
      );
    });

    it("on OpenShift keep the node collector, under an SCC the chart creates, and let OpenShift choose every other pod's user", () => {
      // hostPath and privileged pods stay allowed: the chart's SCCs allow them.
      expect(helpers).not.toMatch(
        /define "kubernetes-agent\.(hostPathAvailable|privilegedPodsAllowed|daemonSetSchedulable)" -}}\n[^\n]*\n[^\n]*"openshift"/,
      );
      expect(chartFile("templates/openshift-scc.yaml")).toContain(
        "kind: SecurityContextConstraints",
      );
      expect(helpers).toContain(
        'define "kubernetes-agent.nonRootPodSecurityContext" -}}\nrunAsNonRoot: true\n{{- if ne (include "kubernetes-agent.openshift" .root) "true" }}',
      );

      const rows: Array<Array<string>> = tableAfter("## Pick a preset");

      expect(rows[3]![2]).toBe("The node collector reads `/var/log/pods`");
      expect(rows[3]![3]).toBe(
        "Kubelet metrics, and cAdvisor and OS metrics when turned on",
      );
      expect(english).toContain(
        "On OpenShift, the default security context constraint (SCC), `restricted-v2`, refuses the node collector and the eBPF pods. The `openshift` preset creates an SCC for each, used only by its own service account, and lets OpenShift choose the user ID of every other pod:",
      );
    });

    it("run no DaemonSet on EKS Fargate, and the node collector without hostPath on GKE Autopilot", () => {
      expect(helpers).toContain(
        'define "kubernetes-agent.daemonSetSchedulable" -}}\n{{- if eq (default "" .Values.preset) "eks-fargate" -}}\nfalse',
      );

      const rows: Array<Array<string>> = tableAfter("## Pick a preset");

      expect(rows[0]![3]).toBe(
        "Kubelet metrics, and cAdvisor and OS metrics when turned on",
      );
      expect(rows[1]![3]).toBe(
        "Kubelet metrics, and cAdvisor metrics when turned on, without `hostPath`",
      );
      expect(rows[2]![3]).toBe("Nothing: Fargate runs no DaemonSets");
    });

    it("on GKE Autopilot, EKS Fargate and openshift-restricted leave eBPF and profiling out themselves, because their pods are privileged", () => {
      expect(chartFile("templates/daemonset-ebpf.yaml")).toContain(
        "privileged: true",
      );
      expect(chartFile("templates/daemonset-profiling.yaml")).toContain(
        "privileged: true",
      );

      // The chart decides it from the preset, as it does hostPath.
      expect(helpers).toContain(
        'define "kubernetes-agent.privilegedPodsAllowed" -}}\n{{- $preset := default "" .Values.preset -}}\n{{- if or (eq $preset "gke-autopilot") (eq $preset "eks-fargate") (eq $preset "openshift-restricted") -}}\nfalse',
      );
      expect(helpers).toContain(
        '{{- if and (or ((.Values.ebpf | default dict).enabled) (eq (default "" .Values.profile) "full")) (eq (include "kubernetes-agent.privilegedPodsAllowed" .) "true") -}}',
      );
      expect(helpers).toContain(
        '{{- if and ((.Values.profiling | default dict).enabled) (eq (include "kubernetes-agent.privilegedPodsAllowed" .) "true") -}}',
      );
      expect(chartFile("templates/daemonset-ebpf.yaml")).toMatch(
        /^\{\{- if eq \(include "kubernetes-agent\.ebpfEnabled" \.\) "true" \}\}\n/,
      );
      expect(chartFile("templates/daemonset-profiling.yaml")).toMatch(
        /^\{\{- if eq \(include "kubernetes-agent\.profilingEnabled" \.\) "true" \}\}\n/,
      );

      const lockedDown: Array<string> = bashBlocks().filter(
        (block: string): boolean => {
          const flags: Record<string, string> = setFlags(block);

          return (
            flags["preset"] === "gke-autopilot" ||
            flags["preset"] === "eks-fargate"
          );
        },
      );

      /*
       * The Autopilot and Fargate tabs, the hostPath troubleshooting, and the
       * sharding example: the preset is all they need.
       */
      expect(lockedDown.length).toBe(4);

      for (const block of lockedDown) {
        expect({ block, ebpf: setFlags(block)["ebpf.enabled"] }).toEqual({
          block,
          ebpf: undefined,
        });
      }

      /*
       * Only a chart with the privileged-pod helpers leaves eBPF out by
       * itself, so a block that moves an installed agent onto one of these
       * presets fetches the chart first: `helm upgrade` installs whatever
       * chart the local repo cache last saw.
       */
      const upgradesOntoPreset: Array<string> = lockedDown.filter(
        (block: string): boolean => {
          return block.includes("helm upgrade ");
        },
      );

      expect(upgradesOntoPreset.length).toBe(1);

      for (const block of upgradesOntoPreset) {
        expect({
          block,
          fetchesTheChartFirst: block.startsWith(
            "helm repo update\nhelm upgrade ",
          ),
        }).toEqual({ block, fetchesTheChartFirst: true });
      }

      expect(english).toContain(
        "GKE Autopilot and EKS Fargate also refuse privileged pods, which the eBPF instrumentation and profiling need, so their presets leave both out.",
      );
      expect(english).toContain(
        "- The cluster is **GKE Autopilot** or **EKS Fargate**. Their presets leave eBPF off whatever `ebpf.enabled` says: those platforms refuse privileged pods, and OBI must be privileged to load its programs.",
      );
      expect(english).toContain(
        "it cannot run on GKE Autopilot or EKS Fargate, and their presets leave it off.",
      );
      expect(english).toContain(
        "Switch to a preset that reads logs through the Kubernetes API; it leaves eBPF out too:",
      );
    });
  });

  it("refuses to install without a cluster name", () => {
    expect(chartFile("templates/_helpers.tpl")).toContain(
      '{{- required "clusterName is required',
    );
    expect(english).toContain(
      "**A name for the cluster**, unique in your project. The chart refuses to install without one",
    );
  });

  it("names the ingestion key and the header it is sent in as the chart does", () => {
    const valuesText: string = chartFile("values.yaml");

    expect(valuesText).toContain(
      "Telemetry ingestion key from OneUptime (Project Settings > Telemetry &\n  # APM > Ingestion Keys). Preferred alias for apiKey — the agent sends it as\n  # the x-oneuptime-token",
    );
    expect(english).toContain(
      "Create one in OneUptime under **Project Settings → Telemetry & APM → Ingestion Keys**. The agent sends it as the `x-oneuptime-token` header, so a project API key does not work here.",
    );
  });

  /*
   * The page used to install the release oneuptime-agent in the namespace
   * oneuptime-kubernetes-agent, while the Dashboard (and the telemetry
   * page) install kubernetes-agent in oneuptime-agent: after a Dashboard
   * install, every upgrade, uninstall and troubleshooting command on this
   * page failed ("has no deployed releases"). It now uses the Dashboard's.
   */
  it("every install and upgrade uses the release, namespace and chart the page names", () => {
    const commands: Array<string> = bashBlocks()
      .flatMap((block: string): Array<string> => {
        return block.split("\n");
      })
      .filter((line: string): boolean => {
        return HELM_RELEASE_COMMAND.test(line);
      });

    expect(commands.length).toBeGreaterThan(8);

    for (const command of commands) {
      const release: string = (
        command.match(HELM_RELEASE_COMMAND) as RegExpMatchArray
      )[2]!;

      expect([
        KUBERNETES_AGENT_HELM_RELEASE,
        `${KUBERNETES_AGENT_HELM_RELEASE}-ns-a`,
      ]).toContain(release);
    }
    expect(KUBERNETES_AGENT_HELM_RELEASE).toBe("kubernetes-agent");
    expect(KUBERNETES_AGENT_HELM_NAMESPACE).toBe("oneuptime-agent");

    for (const block of bashBlocks()) {
      if (
        block.includes(`helm install ${KUBERNETES_AGENT_HELM_RELEASE} `) ||
        block.includes(`helm upgrade ${KUBERNETES_AGENT_HELM_RELEASE} `) ||
        block.includes("helm uninstall")
      ) {
        expect({
          block,
          namespace: block.includes(
            `--namespace ${KUBERNETES_AGENT_HELM_NAMESPACE}`,
          ),
        }).toEqual({
          block,
          namespace: true,
        });
      }
    }

    /*
     * No command, on this page or in the chart's README, uses the old names
     * (the README names them once, for whoever installed with them).
     */
    expect(english).not.toContain("oneuptime-kubernetes-agent");
    for (const text of [english, chartFile("README.md")]) {
      expect(text).not.toMatch(/(-n|--namespace) oneuptime-kubernetes-agent/);
      expect(text).not.toMatch(
        /helm (install|upgrade|uninstall|get values) oneuptime-agent /,
      );
    }
    // Every kubectl command of the page looks in that namespace.
    const namespacedKubectl: RegExp = /^kubectl .* -n /;

    for (const line of bashBlocks().flatMap((block: string): Array<string> => {
      return block.split("\n");
    })) {
      if (namespacedKubectl.test(line)) {
        expect(line).toContain(`-n ${KUBERNETES_AGENT_HELM_NAMESPACE}`);
      }
    }

    expect(english).toContain(
      "helm repo add oneuptime https://helm-chart.oneuptime.com",
    );
    expect(chartFile("README.md")).toContain(
      "helm repo add oneuptime https://helm-chart.oneuptime.com",
    );
  });

  it("upgrades as the chart's README does, and says the notes warn about stale defaults", () => {
    const readme: string = chartFile("README.md");

    for (const block of [
      "helm repo update\nhelm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \\\n  --namespace oneuptime-agent \\\n  --reset-then-reuse-values",
      "helm repo update\nhelm get values kubernetes-agent --namespace oneuptime-agent -o yaml > values.yaml && \\\n  helm upgrade kubernetes-agent oneuptime/kubernetes-agent{{KUBERNETES_AGENT_CHART_VERSION_FLAG}} \\\n  --namespace oneuptime-agent -f values.yaml",
    ]) {
      expect(bashBlocks()).toContain(block);
    }

    expect(readme).toContain("--reset-then-reuse-values");
    expect(readme).toContain("Don't upgrade with `--reuse-values`.");
    expect(chartFile("templates/NOTES.txt")).toContain(
      "WARNING: this release did not get this chart's defaults.",
    );
    expect(english).toContain(
      "the notes Helm prints after the install or upgrade end with a warning and the command that fixes it.",
    );
  });

  describe("the workloads the chart runs", () => {
    it("pins every workload to Linux nodes", () => {
      expect(chartFile("templates/_helpers.tpl")).toContain(
        '{{- toYaml (mergeOverwrite (dict "kubernetes.io/os" "linux") (. | default dict)) -}}',
      );
      expect(english).toContain(
        "Every agent image is Linux-only, so every workload is pinned to Linux nodes.",
      );
    });

    it("lists what is on by default as the chart's values set it", () => {
      const rows: Array<Array<string>> = tableAfter(
        "## What the chart installs",
      );
      const onByDefault: Record<string, string> = {};

      for (const row of rows) {
        onByDefault[row[0] as string] = row[3] as string;
      }

      expect(onByDefault).toEqual({
        "Cluster collector": "Yes",
        "Node collector": "Yes",
        "eBPF instrumentation (OBI)": "No",
        "Kubernetes AI agent": "No",
        "Cost engine and poller":
          "No (when turned on, runs except with the `gke-autopilot` and `eks-fargate` presets)",
        "Log tailer":
          "With the `gke-autopilot`, `eks-fargate` and `openshift-restricted` presets",
        "eBPF profiler": "No",
        "kube-state-metrics": "No",
      });
      expect(valueAt("ebpf.enabled")).toBe(false);
      expect(valueAt("aiAgent.enabled")).toBe(false);
      // Off by default; opt in with cost.enabled=auto or profile=full.
      expect(valueAt("cost.enabled")).toBe(false);
      expect(chartFile("templates/_helpers.tpl")).toContain(
        '{{- ternary "false" "true" (or (eq $preset "gke-autopilot") (eq $preset "eks-fargate")) -}}',
      );
      expect(valueAt("profiling.enabled")).toBe(false);
      expect(valueAt("kubeStateMetrics.enabled")).toBe(false);

      // The node collector runs by default, but reads cAdvisor and the node's OS only when turned on (#12452).
      const nodeCollector: Array<string> | undefined = rows.find(
        (row: Array<string>): boolean => {
          return row[0] === "Node collector";
        },
      );
      expect(nodeCollector![2]).toBe(
        "Pod logs from `/var/log/pods`, kubelet metrics, and cAdvisor and the node's OS metrics when you turn them on.",
      );
      expect(valueAt("cadvisor.enabled")).toBe(false);
      expect(valueAt("hostMetrics.enabled")).toBe(false);

      for (const template of [
        "deployment.yaml",
        "daemonset.yaml",
        "daemonset-ebpf.yaml",
        "ai-agent.yaml",
        "deployment-logs-api.yaml",
        "daemonset-profiling.yaml",
        "kube-state-metrics.yaml",
        "deployment-cost-agent.yaml",
        "opencost.yaml",
        "prometheus-cost.yaml",
      ]) {
        expect(fs.existsSync(path.join(CHART_DIR, "templates", template))).toBe(
          true,
        );
      }
    });

    it("labels the pods the troubleshooting commands select", () => {
      expect(chartFile("templates/daemonset-ebpf.yaml")).toContain(
        "component: ebpf-instrument",
      );
      expect(chartFile("templates/_helpers.tpl")).toContain(
        "app.kubernetes.io/part-of: oneuptime",
      );
      expect(english).toContain("-l component=ebpf-instrument");
      expect(english).toContain("-l app.kubernetes.io/part-of=oneuptime");
    });

    it("the log tailer answers /healthz on port 13133", () => {
      const tailer: string = chartFile("templates/deployment-logs-api.yaml");

      expect(tailer).toContain("containerPort: 13133");
      expect(tailer).toContain("path: /healthz");
      expect(english).toContain(
        "the log tailer answers on `/healthz`, port 13133",
      );
    });

    it("the diagnostic script is the chart's, and takes the namespace with -n", () => {
      const script: string = chartFile("troubleshoot.sh");

      expect(script).toContain('-n|--namespace) NS="${2:-}"; shift 2 ;;');
      // With no -n it looks where the Dashboard and the docs install.
      expect(script).toContain(`NS="${KUBERNETES_AGENT_HELM_NAMESPACE}"`);
      expect(english).toContain(
        "curl -fsSL https://oneuptime.com/install/kubernetes-agent/troubleshoot.sh \\\n  | bash -s -- -n oneuptime-agent",
      );
    });
  });

  it("labels become oneuptime.label.<key> resource attributes", () => {
    expect(ONEUPTIME_LABEL_ATTRIBUTE_PREFIX).toBe("oneuptime.label.");
    expect(chartFile("templates/_helpers.tpl")).toContain(
      "- key: oneuptime.label.{{ $key }}",
    );
    expect(english).toContain(
      "Each label is an `oneuptime.label.<key>=<value>` resource attribute, and OneUptime turns every attribute that starts with `oneuptime.label.` into a label.",
    );
  });

  it("states the kernels eBPF instrumentation and profiling need", () => {
    const valuesText: string = chartFile("values.yaml");

    expect(valuesText).toContain("Linux kernel 5.8+ with BTF");
    expect(valuesText).toContain("Linux kernel 5.10+");
    expect(english).toContain(
      "The nodes run a kernel older than **Linux 5.8** without BTF.",
    );
    expect(english).toContain("Profiling needs **Linux 5.10** or later");
  });
});

/*
 * eBPF auto-instrumentation and cost monitoring are opt-in: values.yaml
 * leaves ebpf.enabled and cost.enabled false (#11688). The monitor pages
 * say so in every language and give the value that turns each on (#12577),
 * so nobody waits for traces or costs that a default install never sends.
 * The pages are line-aligned (TemplatingAndAgentMonitorDocsTranslations),
 * so a translation's line is the English line's number.
 */
const EBPF_ON_FLAG: string = "`--set ebpf.enabled=true`";
const COST_ON_FLAG: string = "`--set cost.enabled=true`";
const EBPF_OPT_IN_LINE: string =
  "eBPF is off by default. Turn it on with `--set ebpf.enabled=true`, unless:";
const COST_TEMPLATES_LEAD: string =
  "- For the cost templates (**Cluster Daily Cost Over Budget**,";
const MONITOR_PAGE: string = "monitor/kubernetes-monitor";

function lineIndexOf(markdown: string, start: string): number {
  const index: number = markdown.split("\n").findIndex((line: string) => {
    return line.startsWith(start);
  });

  expect({ start, found: index >= 0 }).toEqual({ start, found: true });

  return index;
}

describe("eBPF and cost monitoring on the monitor pages, against the chart", () => {
  it("are off in values.yaml", () => {
    expect(valueAt("ebpf.enabled")).toBe(false);
    expect(valueAt("cost.enabled")).toBe(false);
  });

  it("in English, the eBPF section says eBPF is off by default and gives the flag that turns it on", () => {
    const lines: Array<string> = english.split("\n");
    const turnOn: number = lines.indexOf("### Turn eBPF on");

    expect(turnOn).toBeGreaterThan(-1);
    expect(lines[turnOn + 2]).toBe(EBPF_OPT_IN_LINE);
    expect(english).not.toContain("eBPF is on by default");
    expect(english).not.toContain("### When to turn eBPF off");
  });

  it("in English, the cost templates' requirement says cost monitoring is off until cost.enabled=true", () => {
    const page: string = readPage("en", MONITOR_PAGE);
    const line: string = page.split("\n")[
      lineIndexOf(page, COST_TEMPLATES_LEAD)
    ] as string;

    expect(line).toContain(
      `the agent's cost monitoring, which is off until you turn it on with ${COST_ON_FLAG}`,
    );
    expect(line).not.toContain("on by default");
  });

  describe.each(TRANSLATED_LANGUAGES)("in %s", (language: string) => {
    it("the eBPF line gives the flag that turns eBPF on, not the one that turns it off", () => {
      const line: string = readPage(language, PAGE).split("\n")[
        lineIndexOf(english, EBPF_OPT_IN_LINE)
      ] as string;

      expect(line).toContain(EBPF_ON_FLAG);
      expect(line).not.toContain("ebpf.enabled=false");
      expect(line).not.toBe(EBPF_OPT_IN_LINE);
    });

    it("the cost templates' line gives the flag that turns cost monitoring on", () => {
      const englishMonitor: string = readPage("en", MONITOR_PAGE);
      const index: number = lineIndexOf(englishMonitor, COST_TEMPLATES_LEAD);
      const line: string = readPage(language, MONITOR_PAGE).split("\n")[
        index
      ] as string;

      expect(line).toContain(COST_ON_FLAG);
      expect(line).toContain("(/docs/telemetry/kubernetes-cost)");
      expect(line).not.toBe(englishMonitor.split("\n")[index]);
    });
  });
});

/*
 * The telemetry "Kubernetes Agent" page has its own hostPath
 * troubleshooting, which moves an installed agent onto the gke-autopilot or
 * eks-fargate preset. Only a chart with the privileged-pod helpers leaves
 * eBPF out by itself, so it fetches the chart first, as this page's does.
 */
const LOCKED_DOWN_PRESET_FLAG: RegExp =
  /--set preset=(gke-autopilot|eks-fargate)/;

describe("the telemetry Kubernetes Agent page's hostPath troubleshooting", () => {
  it("fetches the chart before it moves the agent onto a preset", () => {
    const telemetry: string = readPage("en", "telemetry/kubernetes-agent");
    const blocks: Array<string> = scanMarkdown(telemetry)
      .fences.filter((fence: DocsFence): boolean => {
        return (
          fence.lang === "bash" &&
          fence.code.includes("helm upgrade ") &&
          LOCKED_DOWN_PRESET_FLAG.test(fence.code)
        );
      })
      .map((fence: DocsFence): string => {
        return fence.code;
      });

    expect(blocks.length).toBe(1);

    for (const block of blocks) {
      expect({
        block,
        fetchesTheChartFirst: block.startsWith(
          "helm repo update\nhelm upgrade ",
        ),
      }).toEqual({ block, fetchesTheChartFirst: true });
    }
  });
});

describe("the telemetry Kubernetes Agent page's OpenShift section, against the product", () => {
  const telemetry: string = readPage("en", "telemetry/kubernetes-agent");
  const section: string = telemetry.slice(
    telemetry.indexOf("## OpenShift\n"),
    telemetry.indexOf("## What gets collected"),
  );

  it("names every OpenShift alert as the Recommendations page does", () => {
    for (const template of getAllOpenShiftAlertTemplates()) {
      expect(section).toContain(`**${template.name}**`);
    }
  });

  it("says how many snapshots an alert waits for", () => {
    expect(OPENSHIFT_STATUS_MIN_SNAPSHOTS).toBe(2);
    expect(section).toContain("once two snapshots say so");
  });

  it("says an alert is resolved by a snapshot, never by silence", () => {
    for (const template of getAllOpenShiftAlertTemplates()) {
      const unhealthy: { resolvedByAttributes?: unknown } | undefined =
        template.getMonitorStep({
          clusterIdentifier: "ocp-prod",
          onlineMonitorStatusId: ObjectID.generate(),
          offlineMonitorStatusId: ObjectID.generate(),
          defaultIncidentSeverityId: ObjectID.generate(),
          defaultAlertSeverityId: ObjectID.generate(),
          monitorName: "ocp-prod",
        }).data?.logMonitor;

      expect(unhealthy?.resolvedByAttributes).toBeDefined();
    }

    expect(section).toContain("never because the agent stopped sending");
  });

  it("names the setting the snapshots follow", () => {
    expect(section).toContain("`resourceSpecs.interval`");
  });

  it("says where the new pages live in the cluster's menu", () => {
    const menu: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "FeatureSet",
        "Dashboard",
        "src",
        "Pages",
        "Kubernetes",
        "View",
        "SideMenu.tsx",
      ),
      "utf8",
    );

    for (const label of [
      "Networking",
      "Routes",
      "Services",
      "DeploymentConfigs",
      "Workloads",
    ]) {
      expect(section).toContain(`**${label}**`);
      expect(menu).toContain(`"${label}"`);
    }
  });
});
