/**
 * @timezone UTC
 */
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import MetricAggregateFixture, {
  AggregateRequestShape,
  RawMetricPoint,
} from "./MetricAggregateFixture";

/*
 * #12507: THE KUBERNETES DETAIL PAGES READ WHAT THEY DRAW.
 *
 * The pod, container, node, namespace and workload pages grouped each metric
 * read by every series' whole attribute map, and so did the node network
 * reads. Each now groups by the attributes it reads: a line's pod or
 * container (its getSeries), the node a CPU value is a share of
 * (makeCpuPercentTransform), a counter's node, interface and direction
 * (computeNetworkRate) - or by nothing, where a page draws one object's one
 * line.
 *
 * Each page's queries are drawn here as the chart draws them
 * (MetricCharts.buildQuerySeries), from the same raw datapoints - with the
 * attributes the Kubernetes agent sends - read as the page read them before
 * and as it reads them now (MetricAggregateFixture). Every line is the same,
 * from fewer bytes. And a pod whose map changed - an agent upgrade, both
 * versions reporting in the same minute - is one line, not two drawn as
 * one.
 */

const mockFixture: MetricAggregateFixture = new MetricAggregateFixture();

jest.mock("../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI", () => {
  return {
    __esModule: true,
    default: {
      aggregate: (call: { aggregateBy: AggregateRequestShape }) => {
        return Promise.resolve(mockFixture.answer(call.aggregateBy));
      },
    },
  };
});

jest.mock("../../../UI/Utils/Project", () => {
  return {
    __esModule: true,
    default: {
      getCurrentProjectId: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("10000000-0000-4000-8000-000000012507");
      },
    },
  };
});

import { buildQuerySeries } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import MetricUtil from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import KubernetesCpuUtils, {
  NodeAllocatableCpu,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesCpuUtils";
import {
  CONTAINER_CPU_SERIES_KEYS,
  CONTAINER_SERIES_KEYS,
  NODE_OF_SERIES_KEYS,
  POD_CPU_SERIES_KEYS,
  POD_SERIES_KEYS,
  getContainerSeries,
  getOneSeries,
  getPodSeries,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesMetricSeries";
import {
  NetworkThroughputSeries,
  fetchNetworkThroughput,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesNetworkUtils";
import AggregatedModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData, {
  ChartSeries,
} from "../../../Types/Metrics/MetricQueryConfigData";

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const START: Date = new Date(NOW.getTime() - 30 * 60_000);
const CLUSTER: string = "prod-eu";
const NAMESPACE: string = "shop";
const DEPLOYMENT: string = "checkout";

const PODS: Array<{ name: string; node: string }> = [
  { name: "checkout-7d9f8c6b5-a1", node: "node-a" },
  { name: "checkout-7d9f8c6b5-b2", node: "node-b" },
  { name: "checkout-7d9f8c6b5-c3", node: "node-a" },
];
const CONTAINERS: Array<string> = ["app", "istio-proxy"];

const ALLOCATABLE: NodeAllocatableCpu = {
  perNode: new Map([
    ["node-a", 4],
    ["node-b", 8],
  ]),
  clusterTotalCores: 12,
  avgNodeCores: 6,
  denominatorForNode: (nodeName?: string | undefined): number => {
    return (nodeName && ALLOCATABLE.perNode.get(nodeName)) || 6;
  },
};

// What the Kubernetes agent puts on a pod's series (KubernetesOverviewGroupsByKeys).
function podAttributes(
  pod: { name: string; node: string },
  version: string,
): Record<string, string> {
  return {
    "oneuptime.kubernetes.cluster.id": "0193c0de-7777-4aaa-8bbb-000000012507",
    "oneuptime.kubernetes.cluster.name": CLUSTER,
    "resource.k8s.cluster.name": CLUSTER,
    "resource.service.name": `kubernetes-agent-${CLUSTER}`,
    "resource.oneuptime.agent.version": version,
    "resource.k8s.node.name": pod.node,
    "resource.k8s.namespace.name": NAMESPACE,
    "resource.k8s.pod.name": pod.name,
    "resource.k8s.pod.uid": `6c1f0e2a-4a1b-4c2d-8e3f-${pod.name.slice(-2)}0000000000`,
    "resource.k8s.deployment.name": DEPLOYMENT,
    "resource.k8s.replicaset.name": `${DEPLOYMENT}-7d9f8c6b5`,
    "resource.k8s.pod.label.app": DEPLOYMENT,
    "resource.k8s.pod.label.app.kubernetes.io/name": DEPLOYMENT,
  };
}

function containerAttributes(
  pod: { name: string; node: string },
  container: string,
  version: string,
): Record<string, string> {
  return {
    ...podAttributes(pod, version),
    "resource.k8s.container.name": container,
    "resource.container.id": `containerd://${pod.name}-${container}-3f9a2c`,
    "resource.container.image.name": `registry.example.com/shop/${container}`,
    "resource.container.image.tag": "2026.12.1",
  };
}

/*
 * Thirty minutes of a datapoint every 30 seconds. With `upgradeAtStep`, the
 * first pod's agent sends a new version from that step on, and both send in
 * the minute it lands.
 */
function datapoints(upgradeAtStep?: number | undefined): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];

  for (let step: number = 0; step < 60; step++) {
    const time: Date = new Date(START.getTime() + step * 30_000);

    PODS.forEach((pod: { name: string; node: string }, index: number) => {
      const versions: Array<string> =
        upgradeAtStep === undefined || index !== 0 || step < upgradeAtStep
          ? ["8.4.1"]
          : step < upgradeAtStep + 2
            ? ["8.4.1", "8.5.0"]
            : ["8.5.0"];

      for (const version of versions) {
        const wave: number = Math.sin(step / 7 + index);

        points.push({
          name: "k8s.pod.cpu.utilization",
          time,
          value: 0.4 + index * 0.3 + wave * 0.05,
          attributes: podAttributes(pod, version),
        });
        points.push({
          name: "k8s.pod.memory.usage",
          time,
          value: (300 + index * 120 + wave * 10) * 1024 ** 2,
          attributes: podAttributes(pod, version),
        });

        CONTAINERS.forEach((container: string, containerIndex: number) => {
          points.push({
            name: "container.cpu.utilization",
            time,
            value: 0.1 + index * 0.2 + containerIndex * 0.15 + wave * 0.02,
            attributes: containerAttributes(pod, container, version),
          });
          points.push({
            name: "container.memory.usage",
            time,
            value: (100 + index * 60 + containerIndex * 40) * 1024 ** 2,
            attributes: containerAttributes(pod, container, version),
          });
        });
      }
    });

    for (const node of ["node-a", "node-b"]) {
      const nodeAttributes: Record<string, string> = {
        ...podAttributes({ name: "", node }, "8.4.1"),
      };
      delete nodeAttributes["resource.k8s.pod.name"];

      points.push({
        name: "k8s.node.cpu.utilization",
        time,
        value: node === "node-a" ? 1.5 + step * 0.01 : 3.2,
        attributes: nodeAttributes,
      });
      points.push({
        name: "k8s.node.memory.usage",
        time,
        value: (node === "node-a" ? 6 : 11) * 1024 ** 3,
        attributes: nodeAttributes,
      });

      for (const [networkInterface, direction] of [
        ["eth0", "receive"],
        ["eth0", "transmit"],
        ["cni0", "receive"],
      ] as Array<[string, string]>) {
        points.push({
          name: "k8s.node.network.io",
          time,
          // A cumulative counter, growing steadily.
          value: step * (networkInterface === "eth0" ? 4_000_000 : 1_500_000),
          attributes: {
            ...nodeAttributes,
            interface: networkInterface,
            direction: direction,
          },
        });
      }
    }
  }

  return points;
}

let nonce: number = 0;

// What a chart draws for one query: its lines, by name, each point in time order.
async function drawn(
  config: MetricQueryConfigData,
): Promise<Record<string, Array<[string, number]>>> {
  const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
    metricViewData: {
      queryConfigs: [config],
      formulaConfigs: [],
      startAndEndDate: new InBetween<Date>(START, NOW),
    },
    metricTypes: [],
    refreshNonce: ++nonce,
  });

  const lines: Record<string, Array<[string, number]>> = {};

  for (const series of buildQuerySeries(config, results[0]!)) {
    lines[series.seriesName] = series.data
      .map((point: { x: Date; y: number }): [string, number] => {
        return [point.x.toISOString(), Math.round(point.y * 1000) / 1000];
      })
      .sort((a: [string, number], b: [string, number]): number => {
        return a[0] === b[0] ? a[1] - b[1] : a[0] < b[0] ? -1 : 1;
      });
  }

  return lines;
}

function query(data: {
  metricName: string;
  attributes: Record<string, string>;
  legend: string;
  keys?: Array<string> | undefined;
  getSeries?: ((data: AggregatedModel) => ChartSeries) | undefined;
  transformValue?:
    | ((value: number, dataPoint: AggregatedModel) => number)
    | undefined;
}): MetricQueryConfigData {
  return {
    metricAliasData: {
      metricVariable: data.metricName.replace(/\./g, "_"),
      title: data.metricName,
      description: data.metricName,
      legend: data.legend,
      legendUnit: "",
    },
    metricQueryData: {
      filterData: {
        metricName: data.metricName,
        attributes: data.attributes,
        aggegationType: AggregationType.Avg,
        aggregateBy: {},
      },
      ...(data.keys ? { groupByAttributeKeys: data.keys } : {}),
    },
    getSeries: data.getSeries,
    transformValue: data.transformValue,
  };
}

// The same query as the page read it before: grouped by each series' whole map.
function asBefore(
  config: MetricQueryConfigData,
  getSeries: ((data: AggregatedModel) => ChartSeries) | undefined,
): MetricQueryConfigData {
  const metricQueryData: MetricQueryConfigData["metricQueryData"] = {
    ...config.metricQueryData,
    groupBy: { attributes: true },
  };
  delete metricQueryData.groupByAttributeKeys;

  return { ...config, metricQueryData, getSeries };
}

const cpuPercent: (value: number, dataPoint: AggregatedModel) => number =
  KubernetesCpuUtils.makeCpuPercentTransform(ALLOCATABLE);

const workload: Record<string, string> = {
  "resource.k8s.cluster.name": CLUSTER,
  "resource.k8s.deployment.name": DEPLOYMENT,
  "resource.k8s.namespace.name": NAMESPACE,
};
const pod: Record<string, string> = {
  "resource.k8s.cluster.name": CLUSTER,
  "resource.k8s.pod.name": PODS[0]!.name,
  "resource.k8s.namespace.name": NAMESPACE,
};

// Each query as its page builds it now, and the series function it had before.
const PAGE_QUERIES: Array<{
  page: string;
  now: MetricQueryConfigData;
  getSeriesBefore: ((data: AggregatedModel) => ChartSeries) | undefined;
}> = [
  {
    page: "a workload's or namespace's pod CPU",
    now: query({
      metricName: "k8s.pod.cpu.utilization",
      attributes: workload,
      legend: "CPU",
      keys: POD_CPU_SERIES_KEYS,
      getSeries: getPodSeries,
      transformValue: cpuPercent,
    }),
    getSeriesBefore: getPodSeries,
  },
  {
    page: "a workload's or namespace's pod memory",
    now: query({
      metricName: "k8s.pod.memory.usage",
      attributes: workload,
      legend: "Memory",
      keys: POD_SERIES_KEYS,
      getSeries: getPodSeries,
    }),
    getSeriesBefore: getPodSeries,
  },
  {
    page: "a pod's or container's container CPU",
    now: query({
      metricName: "container.cpu.utilization",
      attributes: pod,
      legend: "CPU",
      keys: CONTAINER_CPU_SERIES_KEYS,
      getSeries: getContainerSeries,
      transformValue: cpuPercent,
    }),
    getSeriesBefore: getContainerSeries,
  },
  {
    page: "a pod's or container's container memory",
    now: query({
      metricName: "container.memory.usage",
      attributes: pod,
      legend: "Memory",
      keys: CONTAINER_SERIES_KEYS,
      getSeries: getContainerSeries,
    }),
    getSeriesBefore: getContainerSeries,
  },
  {
    page: "a pod's own CPU",
    now: query({
      metricName: "k8s.pod.cpu.utilization",
      attributes: pod,
      legend: "CPU",
      keys: NODE_OF_SERIES_KEYS,
      getSeries: getOneSeries("CPU"),
      transformValue: cpuPercent,
    }),
    getSeriesBefore: undefined,
  },
  {
    page: "a pod's own memory",
    now: query({
      metricName: "k8s.pod.memory.usage",
      attributes: pod,
      legend: "Memory",
    }),
    getSeriesBefore: undefined,
  },
  {
    page: "a node's CPU",
    now: query({
      metricName: "k8s.node.cpu.utilization",
      attributes: {
        "resource.k8s.cluster.name": CLUSTER,
        "resource.k8s.node.name": "node-a",
      },
      legend: "CPU",
      transformValue: KubernetesCpuUtils.makeScalarCpuPercentTransform(4),
    }),
    getSeriesBefore: undefined,
  },
  {
    page: "a node's memory",
    now: query({
      metricName: "k8s.node.memory.usage",
      attributes: {
        "resource.k8s.cluster.name": CLUSTER,
        "resource.k8s.node.name": "node-b",
      },
      legend: "Memory",
    }),
    getSeriesBefore: undefined,
  },
];

function bytesOfReads(): number {
  return mockFixture.answered.reduce(
    (total: number, answered: { bytes: number }): number => {
      return total + answered.bytes;
    },
    0,
  );
}

describe("the Kubernetes detail pages' charts, grouped by what they read", () => {
  beforeEach(() => {
    mockFixture.mode = "as-asked";
  });

  test.each(PAGE_QUERIES)(
    "$page: the same lines as grouped by each series' whole map, from fewer bytes",
    async (entry: {
      page: string;
      now: MetricQueryConfigData;
      getSeriesBefore: ((data: AggregatedModel) => ChartSeries) | undefined;
    }) => {
      mockFixture.points = datapoints();

      mockFixture.answered = [];
      const before: Record<string, Array<[string, number]>> = await drawn(
        asBefore(entry.now, entry.getSeriesBefore),
      );
      const bytesBefore: number = bytesOfReads();

      mockFixture.answered = [];
      const now: Record<string, Array<[string, number]>> = await drawn(
        entry.now,
      );
      const bytesNow: number = bytesOfReads();

      expect(Object.keys(now).length).toBeGreaterThan(0);
      expect(now).toEqual(before);
      // A row carries a key or two, not the agent's dozen-odd attributes.
      expect(bytesNow).toBeLessThan(bytesBefore * 0.6);

      process.stdout.write(
        `\n[${entry.page}] ${bytesBefore} bytes grouped by whole maps, ${bytesNow} bytes grouped by keys\n`,
      );
    },
  );

  test("a node's network throughput is the same taken per node, interface and direction, from fewer bytes", async () => {
    mockFixture.points = datapoints();

    const read: () => Promise<NetworkThroughputSeries> =
      (): Promise<NetworkThroughputSeries> => {
        return fetchNetworkThroughput({
          clusterIdentifier: CLUSTER,
          nodeName: "node-a",
          startDate: START,
          endDate: NOW,
        });
      };

    mockFixture.mode = "whole-map";
    mockFixture.answered = [];
    const before: NetworkThroughputSeries = await read();
    const bytesBefore: number = bytesOfReads();

    mockFixture.mode = "as-asked";
    mockFixture.answered = [];
    const now: NetworkThroughputSeries = await read();
    const bytesNow: number = bytesOfReads();

    expect(now.receive.length).toBeGreaterThan(0);
    expect(now.transmit.length).toBeGreaterThan(0);
    expect(now).toEqual(before);
    expect(bytesNow).toBeLessThan(bytesBefore * 0.6);
  });

  /*
   * The regression: each series' whole map made the upgraded pod two series
   * with one name, so its line had two points in the minutes both agent
   * versions reported. Grouped by the pod, it is one.
   */
  test("a pod whose agent was upgraded is one line, with one point a minute", async () => {
    mockFixture.points = datapoints(30);

    const memory: MetricQueryConfigData = PAGE_QUERIES[1]!.now;

    const before: Record<string, Array<[string, number]>> = await drawn(
      asBefore(memory, getPodSeries),
    );
    const now: Record<string, Array<[string, number]>> = await drawn(memory);

    const upgraded: string = PODS[0]!.name;
    const minutesOf: (line: Array<[string, number]>) => number = (
      line: Array<[string, number]>,
    ): number => {
      return new Set(
        line.map((point: [string, number]): string => {
          return point[0];
        }),
      ).size;
    };

    expect(before[upgraded]!.length).toBeGreaterThan(
      minutesOf(before[upgraded]!),
    );
    expect(now[upgraded]!.length).toBe(minutesOf(now[upgraded]!));
    expect(Object.keys(now).sort()).toEqual(
      PODS.map((each: { name: string }): string => {
        return each.name;
      }).sort(),
    );
  });
});

/*
 * And the pages build their queries from these keys and series: no
 * Kubernetes page groups by a whole map but through the cluster charts'
 * counter reads (KubernetesClusterMetricRead, #12713).
 */
describe("the Kubernetes detail pages read through these keys", () => {
  const VIEW: string = path.resolve(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View",
  );
  const WHOLE_MAP: RegExp = /groupBy:\s*\{\s*attributes:\s*true/g;

  function read(page: string): string {
    return fs.readFileSync(path.join(VIEW, `${page}.tsx`), "utf8");
  }

  test.each([
    ["NamespaceDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["DeploymentDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["StatefulSetDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["DaemonSetDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["JobDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["CronJobDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["DeploymentConfigDetail", ["POD_CPU_SERIES_KEYS", "POD_SERIES_KEYS"]],
    ["ContainerDetail", ["CONTAINER_CPU_SERIES_KEYS", "CONTAINER_SERIES_KEYS"]],
    [
      "PodDetail",
      [
        "CONTAINER_CPU_SERIES_KEYS",
        "CONTAINER_SERIES_KEYS",
        "NODE_OF_SERIES_KEYS",
      ],
    ],
    ["NodeDetail", []],
  ])("%s", (page: string, keys: Array<string>) => {
    const source: string = read(page);

    expect(source.match(WHOLE_MAP)).toBeNull();

    for (const key of keys) {
      expect(source).toContain(`groupByAttributeKeys: ${key},`);
    }
  });

  // Each chart reads by the kind of metric it is (KubernetesClusterMetricRead, #12713).
  test.each(["ControlPlane", "ServiceMesh"])(
    "%s reads each chart by the kind of metric it is, never the whole map",
    (page: string) => {
      const source: string = read(page);

      expect(source.match(WHOLE_MAP)).toBeNull();
      expect(source).toContain("...read.grouping,");
      expect(source).toContain("...read.drawing,");
    },
  );

  // Its charts are drawn in KubernetesInsightsDrawsWhatItSays (#12713).
  test("Insights groups each chart by what it draws, never the whole map", () => {
    const source: string = read("Insights");

    expect(source.match(WHOLE_MAP)).toBeNull();
    expect(source).toContain("groupByAttributeKeys: spec.seriesKeys,");
  });
});
