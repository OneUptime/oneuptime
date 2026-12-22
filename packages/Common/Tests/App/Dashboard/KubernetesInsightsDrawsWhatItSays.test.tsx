/**
 * @timezone UTC
 */
import { beforeEach, describe, expect, jest, test } from "@jest/globals";
import MetricAggregateFixture, {
  AggregateRequestShape,
  RawMetricPoint,
} from "./MetricAggregateFixture";

/*
 * #12713: A CLUSTER'S INSIGHTS PAGE DRAWS WHAT EACH CHART SAYS.
 *
 * Each of its charts grouped its read by every series' whole attribute map
 * and gave no getSeries: the chart drew every node, or every pod, of the
 * cluster as ONE line, zig-zagging between them each minute. The memory and
 * filesystem charts summed a node's samples in a bucket as well, and at the
 * agent's 30-second interval a minute holds two: a node read twice its
 * memory.
 *
 * The page's own queries (getNodeQueries, getPodQueries) are drawn here as
 * the chart draws them (MetricCharts.buildQuerySeries), from raw datapoints
 * a sample every 30 seconds, read as the server groups them
 * (MetricAggregateFixture):
 *
 *   - two nodes' CPU, memory and filesystem: two lines, one a node, each the
 *     node's own value;
 *   - three pods' CPU, two of them named alike in two namespaces: three
 *     lines, "namespace/pod";
 *   - the pods' memory: one line, the pods' memory added up, each pod once.
 *
 * And the same queries as the page read them before draw one zig-zag line.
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
        return new ObjectIDType("10000000-0000-4000-8000-000000012713");
      },
    },
  };
});

import { buildQuerySeries } from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/MetricCharts";
import MetricUtil, {
  SHOW_ALL_SERIES_TOP_N,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Metrics/Utils/Metrics";
import { NodeAllocatableCpu } from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesCpuUtils";
import {
  getNodeQueries,
  getPodQueries,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/Insights";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const START: Date = new Date(NOW.getTime() - 10 * 60_000);
const CLUSTER: string = "prod-eu";
const GIB: number = 1024 ** 3;
const MIB: number = 1024 ** 2;

const NODES: Array<{
  name: string;
  cores: number;
  cpu: number;
  memory: number;
  filesystem: number;
}> = [
  { name: "node-a", cores: 4, cpu: 1, memory: 6 * GIB, filesystem: 40 * GIB },
  { name: "node-b", cores: 8, cpu: 6, memory: 11 * GIB, filesystem: 70 * GIB },
];

// Two pods named alike, in two namespaces: two pods, not one.
const PODS: Array<{
  namespace: string;
  name: string;
  node: string;
  cpu: number;
  memory: number;
}> = [
  {
    namespace: "shop",
    name: "web-0",
    node: "node-a",
    cpu: 0.4,
    memory: 300 * MIB,
  },
  {
    namespace: "blog",
    name: "web-0",
    node: "node-b",
    cpu: 0.8,
    memory: 500 * MIB,
  },
  {
    namespace: "shop",
    name: "worker-1",
    node: "node-b",
    cpu: 1.6,
    memory: 900 * MIB,
  },
];

const ALLOCATABLE: NodeAllocatableCpu = {
  perNode: new Map(
    NODES.map((node: { name: string; cores: number }): [string, number] => {
      return [node.name, node.cores];
    }),
  ),
  clusterTotalCores: 12,
  avgNodeCores: 6,
  denominatorForNode: (nodeName?: string | undefined): number => {
    return (nodeName && ALLOCATABLE.perNode.get(nodeName)) || 6;
  },
};

// What the Kubernetes agent puts on a node's series.
function nodeAttributes(node: string): Record<string, string> {
  return {
    "oneuptime.kubernetes.cluster.name": CLUSTER,
    "resource.k8s.cluster.name": CLUSTER,
    "resource.service.name": `kubernetes-agent-${CLUSTER}`,
    "resource.oneuptime.agent.version": "8.5.0",
    "resource.k8s.node.name": node,
  };
}

function podAttributes(pod: {
  namespace: string;
  name: string;
  node: string;
}): Record<string, string> {
  return {
    ...nodeAttributes(pod.node),
    "resource.k8s.namespace.name": pod.namespace,
    "resource.k8s.pod.name": pod.name,
    "resource.k8s.pod.uid": `6c1f0e2a-4a1b-4c2d-8e3f-${pod.namespace}${pod.name}`,
  };
}

// Ten minutes of a sample every 30 seconds: two in each minute's bucket.
function datapoints(): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];

  for (let step: number = 0; step < 20; step++) {
    const time: Date = new Date(START.getTime() + step * 30_000);

    for (const node of NODES) {
      const attributes: Record<string, string> = nodeAttributes(node.name);

      points.push(
        { name: "k8s.node.cpu.utilization", time, value: node.cpu, attributes },
        { name: "k8s.node.memory.usage", time, value: node.memory, attributes },
        {
          name: "k8s.node.filesystem.usage",
          time,
          value: node.filesystem,
          attributes,
        },
      );
    }

    for (const pod of PODS) {
      const attributes: Record<string, string> = podAttributes(pod);

      points.push(
        { name: "k8s.pod.cpu.utilization", time, value: pod.cpu, attributes },
        { name: "k8s.pod.memory.usage", time, value: pod.memory, attributes },
      );
    }
  }

  return points;
}

let nonce: number = 0;

// What a chart draws for one query: each line's points, in time order.
async function drawn(
  config: MetricQueryConfigData,
): Promise<Record<string, Array<number>>> {
  const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
    metricViewData: {
      queryConfigs: [config],
      formulaConfigs: [],
      startAndEndDate: new InBetween<Date>(START, NOW),
    },
    metricTypes: [],
    refreshNonce: ++nonce,
    defaultTopN: true,
  });

  const lines: Record<string, Array<number>> = {};

  for (const series of buildQuerySeries(config, results[0]!)) {
    lines[series.seriesName] = series.data
      .slice()
      .sort((a: { x: Date }, b: { x: Date }): number => {
        return a.x.getTime() - b.x.getTime();
      })
      .map((point: { y: number }): number => {
        return Math.round(point.y * 1000) / 1000;
      });
  }

  return lines;
}

// The query as the page read it before: grouped by each series' whole map.
function asBefore(
  config: MetricQueryConfigData,
  aggregation: AggregationType,
): MetricQueryConfigData {
  const metricQueryData: MetricQueryConfigData["metricQueryData"] = {
    ...config.metricQueryData,
    filterData: {
      ...config.metricQueryData.filterData,
      aggegationType: aggregation,
    },
    groupBy: { attributes: true },
  };
  delete metricQueryData.groupByAttributeKeys;

  return {
    ...config,
    metricQueryData,
    getSeries: undefined,
    sumSeries: undefined,
  };
}

function queryOf(
  queries: Array<MetricQueryConfigData>,
  metricName: string,
): MetricQueryConfigData {
  const found: MetricQueryConfigData | undefined = queries.find(
    (query: MetricQueryConfigData): boolean => {
      return query.metricQueryData.filterData.metricName === metricName;
    },
  );

  if (!found) {
    throw new Error(`The page draws no ${metricName}`);
  }

  return found;
}

// Ten one-minute buckets of the same value.
function tenOf(value: number): Array<number> {
  return new Array(10).fill(Math.round(value * 1000) / 1000);
}

const nodeQueries: Array<MetricQueryConfigData> = getNodeQueries(
  CLUSTER,
  ALLOCATABLE,
);
const podQueries: Array<MetricQueryConfigData> = getPodQueries(
  CLUSTER,
  ALLOCATABLE,
);

beforeEach(() => {
  mockFixture.points = datapoints();
  mockFixture.mode = "as-asked";
  mockFixture.answered = [];
});

describe("a cluster's Insights page", () => {
  test("REGRESSION: two nodes' CPU are two lines, one a node, each its share of its own node", async () => {
    expect(
      await drawn(queryOf(nodeQueries, "k8s.node.cpu.utilization")),
    ).toEqual({
      "node-a": tenOf((1 / 4) * 100),
      "node-b": tenOf((6 / 8) * 100),
    });
  });

  test("before, the same two nodes were one line, zig-zagging between them", async () => {
    const lines: Record<string, Array<number>> = await drawn(
      asBefore(
        queryOf(nodeQueries, "k8s.node.cpu.utilization"),
        AggregationType.Avg,
      ),
    );

    expect(Object.keys(lines)).toEqual(["CPU"]);
    // Two points a minute, one a node, drawn as one line.
    expect(lines["CPU"]).toHaveLength(20);
    expect(new Set(lines["CPU"])).toEqual(new Set([25, 75]));
  });

  test.each([
    ["k8s.node.memory.usage", "memory"],
    ["k8s.node.filesystem.usage", "filesystem"],
  ] as Array<[string, "memory" | "filesystem"]>)(
    "REGRESSION: two nodes' %s are two lines, each the node's own value, not twice it",
    async (metricName: string, field: "memory" | "filesystem") => {
      expect(await drawn(queryOf(nodeQueries, metricName))).toEqual({
        "node-a": tenOf(NODES[0]![field]),
        "node-b": tenOf(NODES[1]![field]),
      });

      // Before: one line, each node at twice its value - two samples a minute, summed.
      const before: Record<string, Array<number>> = await drawn(
        asBefore(queryOf(nodeQueries, metricName), AggregationType.Sum),
      );

      expect(new Set(Object.values(before).flat())).toEqual(
        new Set([2 * NODES[0]![field], 2 * NODES[1]![field]]),
      );
    },
  );

  test("REGRESSION: three pods' CPU are three lines, and two pods named alike in two namespaces are two", async () => {
    expect(await drawn(queryOf(podQueries, "k8s.pod.cpu.utilization"))).toEqual(
      {
        "blog/web-0": tenOf((0.8 / 8) * 100),
        "shop/web-0": tenOf((0.4 / 4) * 100),
        "shop/worker-1": tenOf((1.6 / 8) * 100),
      },
    );
  });

  test("REGRESSION: the pods' memory is one line, every pod's added up, each pod once", async () => {
    const total: number = PODS.reduce(
      (sum: number, pod: { memory: number }): number => {
        return sum + pod.memory;
      },
      0,
    );

    expect(await drawn(queryOf(podQueries, "k8s.pod.memory.usage"))).toEqual({
      "Pod Memory": tenOf(total),
    });

    // Before: one line, each pod twice, one after another.
    const before: Record<string, Array<number>> = await drawn(
      asBefore(
        queryOf(podQueries, "k8s.pod.memory.usage"),
        AggregationType.Sum,
      ),
    );

    expect(new Set(before["Pod Memory"])).toEqual(
      new Set(
        PODS.map((pod: { memory: number }): number => {
          return 2 * pod.memory;
        }),
      ),
    );
  });

  test("no chart reads each series' whole map, and each reads the keys it draws", async () => {
    for (const query of [...nodeQueries, ...podQueries]) {
      await drawn(query);
    }

    const requests: Array<Record<string, unknown>> = mockFixture.answered.map(
      (answered: {
        request: AggregateRequestShape;
      }): Record<string, unknown> => {
        return answered.request as unknown as Record<string, unknown>;
      },
    );

    expect(
      requests.map((request: Record<string, unknown>) => {
        return {
          metric: (request["query"] as { name: string }).name,
          aggregation: request["aggregationType"],
          wholeMap: Boolean(
            (request["groupBy"] as { attributes?: boolean } | undefined)
              ?.attributes,
          ),
          keys: request["groupByAttributeKeys"],
          topK: (request["topK"] as { count: number } | undefined)?.count,
        };
      }),
    ).toEqual([
      {
        metric: "k8s.node.cpu.utilization",
        aggregation: "Avg",
        wholeMap: false,
        keys: ["resource.k8s.node.name"],
        topK: 10,
      },
      {
        metric: "k8s.node.memory.usage",
        aggregation: "Avg",
        wholeMap: false,
        keys: ["resource.k8s.node.name"],
        topK: 10,
      },
      {
        metric: "k8s.node.filesystem.usage",
        aggregation: "Avg",
        wholeMap: false,
        keys: ["resource.k8s.node.name"],
        topK: 10,
      },
      {
        metric: "k8s.pod.cpu.utilization",
        aggregation: "Avg",
        wholeMap: false,
        keys: [
          "resource.k8s.namespace.name",
          "resource.k8s.pod.name",
          "resource.k8s.node.name",
        ],
        topK: 10,
      },
      {
        // A total reads every pod: a total of the top ten is no total.
        metric: "k8s.pod.memory.usage",
        aggregation: "Avg",
        wholeMap: false,
        keys: ["resource.k8s.namespace.name", "resource.k8s.pod.name"],
        topK: SHOW_ALL_SERIES_TOP_N,
      },
    ]);
  });
});

describe("sumSeries (MetricCharts.buildQuerySeries)", () => {
  test("adds each group's series up per point in time, after its own rate is taken", () => {
    const config: MetricQueryConfigData = {
      metricAliasData: {
        metricVariable: "requests",
        title: "Requests",
        description: "Requests",
        legend: "Requests",
        legendUnit: "req/s",
      },
      metricQueryData: {
        filterData: {
          metricName: "requests_total",
          aggegationType: AggregationType.Max,
          aggregateBy: {},
        },
        groupByAttributeKeys: ["instance"],
      },
      getSeries: (data: unknown): { title: string } => {
        return {
          title: (data as { attributes: { instance: string } }).attributes
            .instance,
        };
      },
      transformAsRate: true,
      sumSeries: true,
    };

    // Two counters, a minute apart: one at 1/s, one at 3/s, the second far higher.
    const rows: Array<Record<string, unknown>> = [];

    for (let minute: number = 0; minute < 4; minute++) {
      const timestamp: string = new Date(
        START.getTime() + minute * 60_000,
      ).toISOString();

      rows.push(
        {
          timestamp,
          value: 60 * minute,
          attributes: { instance: "a" },
        },
        {
          timestamp,
          value: 1_000_000 + 180 * minute,
          attributes: { instance: "b" },
        },
      );
    }

    const lines: Array<{ seriesName: string; data: Array<{ y: number }> }> =
      buildQuerySeries(config, {
        data: rows,
      } as unknown as AggregatedResult);

    // One line: each counter's rate, added - never one counter's value less another's.
    expect(lines).toHaveLength(1);
    expect(lines[0]!.seriesName).toBe("Requests");
    expect(
      lines[0]!.data.map((point: { y: number }): number => {
        return point.y;
      }),
    ).toEqual([4, 4, 4]);
  });
});
