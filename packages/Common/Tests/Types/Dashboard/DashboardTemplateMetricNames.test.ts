import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import yaml from "js-yaml";
import path from "path";
import {
  OwnInstrument,
  readOwnMetricInstruments,
} from "../../Helpers/OwnMetricInstruments";
import AlertMetricType from "../../../Types/Alerts/AlertMetricType";
import {
  DashboardTemplateType,
  getTemplateConfig,
} from "../../../Types/Dashboard/DashboardTemplates";
import IncidentMetricType from "../../../Types/Incident/IncidentMetricType";
import { getAllCephMetrics } from "../../../Types/Monitor/CephMetricCatalog";
import { getAllDockerSwarmMetrics } from "../../../Types/Monitor/DockerSwarmMetricCatalog";
import { getAllHostMetrics } from "../../../Types/Monitor/HostMetricCatalog";
import { getAllKubernetesMetrics } from "../../../Types/Monitor/KubernetesMetricCatalog";
import MonitorMetricType from "../../../Types/Monitor/MonitorMetricType";
import { getAllOpenStackMetrics } from "../../../Types/Monitor/OpenStackMetricCatalog";
import { getAllProxmoxMetrics } from "../../../Types/Monitor/ProxmoxMetricCatalog";
import { getAllStorageArrayMetrics } from "../../../Types/Monitor/StorageArrayMetricCatalog";
import { getAllVMwareMetrics } from "../../../Types/Monitor/VMwareMetricCatalog";
import { getAllXcpNgMetrics } from "../../../Types/Monitor/XcpNgMetricCatalog";
import {
  HOST_SERVICE_STATES,
  HostServiceKind,
} from "../../../Types/Monitor/HostServiceMonitors";
import {
  WebVitalDefinition,
  WebVitalDefinitions,
} from "../../../Types/Rum/WebVitals";
import SloMetricType from "../../../Types/ServiceLevelObjective/SloMetricType";
import { WINDOWS_DIRECTORY_COUNTERS } from "../../../Utils/HostCollector/HostCollectorDefaultConfig";

/*
 * A widget that asks for a metric by a name nobody sends stays empty, and
 * nothing says why (#20443): the Metrics template asked for two of them. So
 * the metrics of every template are held to the names that what it shows is
 * sent under: OpenTelemetry's own, those of our agents and of the exporters
 * they read, and those OneUptime writes itself.
 */

const KUBERNETES_AGENT_CHART: string = path.resolve(
  __dirname,
  "../../../../../HelmChart/Public/kubernetes-agent",
);

/*
 * OpenTelemetry's semantic conventions, the names a language's agent and the
 * collector's host metrics receiver send (opentelemetry.io/docs/specs/semconv).
 */
const OPENTELEMETRY_METRICS: Array<string> = [
  // http/http-metrics
  "http.server.request.duration",
  "http.server.active_requests",
  "http.server.request.body.size",
  "http.server.response.body.size",
  // runtime/jvm-metrics
  "jvm.gc.duration",
  "jvm.memory.used",
  "jvm.thread.count",
  // system/process-metrics
  "process.cpu.utilization",
  "process.memory.usage",
  // system/system-metrics
  "system.cpu.utilization",
  "system.disk.io",
  "system.filesystem.usage",
  "system.memory.usage",
  "system.network.io",
];

// What a scrape by the collector's Prometheus receiver says of itself.
const SCRAPE_METRICS: Array<string> = ["up", "scrape_duration_seconds"];

function namesOf(metrics: Array<{ metricName: string }>): Array<string> {
  return metrics.map((metric: { metricName: string }): string => {
    return metric.metricName;
  });
}

// The kubelet's metrics that the agent's chart turns on, beside the catalog's.
function kubeletMetrics(): Array<string> {
  const template: string = fs.readFileSync(
    path.join(KUBERNETES_AGENT_CHART, "templates/configmap-daemonset.yaml"),
    "utf8",
  );

  return Array.from(
    template.matchAll(/^ +(k8s\.[a-z_.]+):\n +enabled: true$/gm),
  ).map((match: RegExpMatchArray): string => {
    return match[1] as string;
  });
}

// The prices that the agent's chart takes from OpenCost or Kubecost.
function costMetrics(): Array<string> {
  const values: { cost: { metrics: { metricsAllowlist: Array<string> } } } =
    yaml.load(
      fs.readFileSync(path.join(KUBERNETES_AGENT_CHART, "values.yaml"), "utf8"),
    ) as { cost: { metrics: { metricsAllowlist: Array<string> } } };

  return values.cost.metrics.metricsAllowlist;
}

// The names that what a template shows is sent under.
const SENT_TO: Partial<Record<DashboardTemplateType, () => Array<string>>> = {
  [DashboardTemplateType.Monitor]: () => {
    return Object.values(MonitorMetricType);
  },
  [DashboardTemplateType.Metrics]: () => {
    return OPENTELEMETRY_METRICS;
  },
  [DashboardTemplateType.OneUptime]: () => {
    return readOwnMetricInstruments().map(
      (instrument: OwnInstrument): string => {
        return instrument.name;
      },
    );
  },
  [DashboardTemplateType.Rum]: () => {
    return WebVitalDefinitions.flatMap(
      (vital: WebVitalDefinition): Array<string> => {
        return vital.names;
      },
    );
  },
  [DashboardTemplateType.Slo]: () => {
    return Object.values(SloMetricType);
  },
  [DashboardTemplateType.Incident]: () => {
    return Object.values(IncidentMetricType);
  },
  [DashboardTemplateType.Alert]: () => {
    return Object.values(AlertMetricType);
  },
  [DashboardTemplateType.Kubernetes]: () => {
    return [...namesOf(getAllKubernetesMetrics()), ...kubeletMetrics()];
  },
  [DashboardTemplateType.KubernetesCost]: costMetrics,
  [DashboardTemplateType.Host]: () => {
    return [...namesOf(getAllHostMetrics()), ...OPENTELEMETRY_METRICS];
  },
  // What the default collector config of a Windows host reads there.
  [DashboardTemplateType.ActiveDirectory]: () => {
    return [
      ...WINDOWS_DIRECTORY_COUNTERS.map(
        (counter: { metric: string }): string => {
          return counter.metric;
        },
      ),
      HOST_SERVICE_STATES[HostServiceKind.WindowsService].metricName,
    ];
  },
  [DashboardTemplateType.Proxmox]: () => {
    return namesOf(getAllProxmoxMetrics());
  },
  [DashboardTemplateType.VMware]: () => {
    return namesOf(getAllVMwareMetrics());
  },
  [DashboardTemplateType.XcpNg]: () => {
    return namesOf(getAllXcpNgMetrics());
  },
  [DashboardTemplateType.OpenStack]: () => {
    return [...namesOf(getAllOpenStackMetrics()), ...SCRAPE_METRICS];
  },
  [DashboardTemplateType.Ceph]: () => {
    return namesOf(getAllCephMetrics());
  },
  [DashboardTemplateType.StorageArray]: () => {
    return namesOf(getAllStorageArrayMetrics());
  },
  [DashboardTemplateType.DockerSwarm]: () => {
    return namesOf(getAllDockerSwarmMetrics());
  },
  [DashboardTemplateType.Network]: () => {
    return Object.values(MonitorMetricType);
  },
};

// Every metric that a widget asks for, in any of its queries.
function metricNamesIn(value: unknown): Array<string> {
  if (Array.isArray(value)) {
    return value.flatMap(metricNamesIn);
  }

  if (!value || typeof value !== "object") {
    return [];
  }

  return Object.entries(value).flatMap(
    ([key, entry]: [string, unknown]): Array<string> => {
      return key === "metricName" && typeof entry === "string"
        ? [entry]
        : metricNamesIn(entry);
    },
  );
}

describe("the metrics of the dashboard templates", () => {
  test.each(Object.values(DashboardTemplateType))(
    "the %s template asks only for metrics that something sends",
    (type: DashboardTemplateType) => {
      const asked: Array<string> = metricNamesIn(
        getTemplateConfig(type)?.components,
      );
      const sent: Set<string> = new Set(SENT_TO[type]?.() || []);

      expect(
        asked.filter((name: string): boolean => {
          return !sent.has(name);
        }),
      ).toEqual([]);
      // A template with a list of its own above asks for something.
      expect(asked.length > 0).toBe(Boolean(SENT_TO[type]));
    },
  );
});
