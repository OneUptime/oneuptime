import "@testing-library/jest-dom";
import {
  afterEach,
  beforeAll,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { cleanup, render, screen } from "@testing-library/react";
import i18next from "i18next";
import * as React from "react";
import { initReactI18next } from "react-i18next";
import { readDashboardLocale } from "../../Helpers/DashboardLocales";
import MetricAggregateFixture, {
  AggregateRequestShape,
  AnsweredAggregate,
  MetricGroupingMode,
  RawMetricPoint,
} from "./MetricAggregateFixture";
import { tickOnTheInterval } from "./SlowLoadHarness";
import { flush } from "./TimeRangeZoomPageHarness";

/*
 * #12428: THE KUBERNETES CLUSTER OVERVIEW READS WHAT IT DRAWS.
 *
 * Its golden metrics (CPU, memory, filesystem, network) and the allocatable
 * CPU and memory they divide by were read grouped by each series' whole
 * attribute map. Each row repeated every resource attribute of its node:
 * cloud, labels, uid, OS and so on. The page reads only the node, and for
 * the filesystem and network the mount, device, interface and direction.
 * Its Top pods read every pod's CPU and memory for an hour, a row a minute
 * a pod with its whole map, up to 10,000 rows a read, to list ten pods.
 *
 * The overview is drawn here from a cluster's raw datapoints, answered as
 * the server answers (MetricAggregateFixture):
 *
 *   - no read groups by the whole map; each golden metric groups by the
 *     keys it reads, and allocatable is one row a node over the window;
 *   - every chart and every figure on the page is the same when the same
 *     datapoints are answered grouped by each series' whole map (as the
 *     page asked before) and grouped by the keys (as it asks now), and the
 *     answers are a fraction of the size;
 *   - Top pods is two reads of five pod snapshot rows, the most CPU and the
 *     most memory, fresh ones only. On a cluster of 1,000 pods it lists
 *     the same pods the old read of an hour of metrics did, from under
 *     20 KB.
 */

const CLUSTER: string = "production-us-east-1";
const NOW: Date = new Date("2026-12-03T12:00:00.000Z");

const mockFixture: MetricAggregateFixture = new MetricAggregateFixture();

const mockPods: {
  rows: Array<Record<string, unknown>>;
  reads: Array<Record<string, unknown>>;
  answeredBytes: number;
} = { rows: [], reads: [], answeredBytes: 0 };

// What each chart drew, by its series' names.
const mockCharts: Array<{ series: string; data: unknown }> = [];

jest.mock("../../../UI/Utils/Navigation", () => {
  return {
    __esModule: true,
    default: {
      getLastParamAsObjectID: () => {
        const { default: ObjectIDType } = jest.requireActual(
          "../../../Types/ObjectID",
        ) as { default: new (id: string) => unknown };
        return new ObjectIDType("0193c0de-7777-4aaa-8bbb-000000012428");
      },
      navigate: () => {},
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
        return new ObjectIDType("10000000-0000-4000-8000-000000012428");
      },
    },
  };
});

jest.mock("../../../UI/Utils/API/API", () => {
  return {
    __esModule: true,
    default: {
      post: (request: { url?: unknown }) => {
        const url: string = String(request?.url || "");
        if (url.includes("/kubernetes-resource/needs-attention/")) {
          return Promise.resolve({
            data: { findings: [], isTruncated: false },
          });
        }
        if (url.endsWith("/receiving-gaps")) {
          return Promise.resolve({ data: { gaps: [] } });
        }
        if (url.includes("/kubernetes-resource/inventory-summary/")) {
          return Promise.resolve({
            data: {
              nodeCount: 3,
              podCount: 12,
              namespaceCount: 2,
              podPhaseCounts: {
                running: 12,
                pending: 0,
                failed: 0,
                succeeded: 0,
              },
              nodeReadyCounts: { ready: 3, notReady: 0 },
            },
          });
        }
        return Promise.resolve({ data: {} });
      },
      getFriendlyMessage: (error: unknown) => {
        return String((error as Error)?.message || error);
      },
    },
  };
});

/*
 * The pods' snapshot rows, read as the CRUD list read reads them: the
 * query's kind, freshness and not-null filters, its sort and its limit.
 */
jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: () => {
        return Promise.resolve({
          name: "production-us-east",
          clusterIdentifier: "production-us-east-1",
          otelCollectorStatus: "connected",
          lastSeenAt: new Date("2026-12-03T11:59:30.000Z"),
        });
      },
      getList: (args: {
        query: Record<string, unknown>;
        sort: Record<string, string>;
        limit: number;
        select: Record<string, boolean>;
      }) => {
        if (args.query["kind"] !== "Pod") {
          return Promise.resolve({ data: [], count: 0, skip: 0, limit: 0 });
        }

        mockPods.reads.push(args as unknown as Record<string, unknown>);

        const [column, order] = Object.entries(args.sort)[0]!;
        const freshSince: Date = (
          args.query["metricsUpdatedAt"] as { value: Date }
        ).value;

        const rows: Array<Record<string, unknown>> = mockPods.rows
          .filter((row: Record<string, unknown>): boolean => {
            return (
              row[column] !== null &&
              row[column] !== undefined &&
              new Date(row["metricsUpdatedAt"] as Date).getTime() >=
                new Date(freshSince).getTime()
            );
          })
          .sort(
            (
              a: Record<string, unknown>,
              b: Record<string, unknown>,
            ): number => {
              const difference: number = Number(b[column]) - Number(a[column]);
              return order === "DESC" ? difference : -difference;
            },
          )
          .slice(0, args.limit)
          .map((row: Record<string, unknown>): Record<string, unknown> => {
            // Only the columns asked for, as the server answers.
            const picked: Record<string, unknown> = {};
            for (const key of Object.keys(args.select)) {
              picked[key] = row[key];
            }
            return picked;
          });

        mockPods.answeredBytes += JSON.stringify(rows).length;

        const { default: KubernetesResource } = jest.requireActual(
          "../../../Models/DatabaseModels/KubernetesResource",
        ) as { default: new () => Record<string, unknown> };

        return Promise.resolve({
          data: rows.map((row: Record<string, unknown>) => {
            return Object.assign(new KubernetesResource(), row);
          }),
          count: rows.length,
          skip: 0,
          limit: args.limit,
        });
      },
      count: () => {
        return Promise.resolve(0);
      },
      getCommonHeaders: () => {
        return {};
      },
    },
  };
});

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

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesObjectFetcher",
  () => {
    return {
      __esModule: true,
      ...(jest.requireActual(
        "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesObjectFetcher",
      ) as Record<string, unknown>),
      fetchClusterWarningEvents: () => {
        return Promise.resolve([]);
      },
    };
  },
);

function mockStandIn(testId: string): {
  __esModule: boolean;
  default: () => unknown;
} {
  return {
    __esModule: true,
    default: () => {
      return React.createElement("div", { "data-testid": testId });
    },
  };
}

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/ResourceActivity/ResourceActivityCards",
  () => {
    return mockStandIn("activity-cards");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/SecurityConnections/ResourceSecurityCard",
  () => {
    return mockStandIn("security-card");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/KubernetesCostOverviewCard",
  () => {
    return mockStandIn("cost-card");
  },
);
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/OpenStack/Part/OpenStackPlacementOfHost",
  () => {
    return {
      __esModule: true,
      OpenStackPlacementOfKubernetesCluster: () => {
        return null;
      },
    };
  },
);
jest.mock("../../../UI/Components/ModelDetail/CardModelDetail", () => {
  return mockStandIn("details-card");
});
jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Components/TelemetryResource/AutoRefreshControl",
  () => {
    return mockStandIn("auto-refresh");
  },
);
jest.mock(
  "../../../UI/Components/TelemetryViewer/components/TelemetryTimeRangePicker",
  () => {
    return {
      __esModule: true,
      default: () => {
        return null;
      },
    };
  },
);

// Every chart's series, as the page hands them over.
jest.mock("../../../UI/Components/Charts/Line/LineChart", () => {
  return {
    __esModule: true,
    default: (props: { data: Array<{ seriesName: string }> }) => {
      mockCharts.push({
        series: props.data
          .map((series: { seriesName: string }): string => {
            return series.seriesName;
          })
          .join(","),
        data: JSON.parse(JSON.stringify(props.data)),
      });
      return <div data-testid="line-chart" />;
    },
  };
});

import KubernetesClusterOverview from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/Index";
import KubernetesResourceUtils, {
  KubernetesResource,
  KubernetesTopPods,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Kubernetes/Utils/KubernetesResourceUtils";
import PageComponentProps from "../../../../App/FeatureSet/Dashboard/src/Pages/PageComponentProps";
import ObjectID from "../../../Types/ObjectID";

const PAGE_PROPS: PageComponentProps = {} as PageComponentProps;

/*
 * A node's series' attributes, as the Kubernetes agent and the ingest stamp
 * them: kubeletstats' node, the agent's cluster name, service name and
 * version (the chart's resource processor), and the ingest's cluster id and
 * name. A pod's carry its k8sattributes metadata besides.
 */
const CLUSTER_ID: string = "0193c0de-7777-4aaa-8bbb-000000012428";

function agentAttributes(version: string): Record<string, string> {
  return {
    "oneuptime.kubernetes.cluster.id": CLUSTER_ID,
    "oneuptime.kubernetes.cluster.name": CLUSTER,
    "resource.k8s.cluster.name": CLUSTER,
    "resource.service.name": `kubernetes-agent-${CLUSTER}`,
    "resource.oneuptime.agent.version": version,
  };
}

function nodeAttributes(
  node: string,
  version: string = "8.4.1",
): Record<string, string> {
  return {
    ...agentAttributes(version),
    "resource.k8s.node.name": node,
  };
}

const NODES: Array<string> = ["node-a", "node-b", "node-c"];

// A cluster's raw datapoints for the last two hours, one every 30 seconds.
function clusterPoints(): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];
  const add: (
    name: string,
    attributes: Record<string, string>,
    value: (step: number) => number,
  ) => void = (
    name: string,
    attributes: Record<string, string>,
    value: (step: number) => number,
  ): void => {
    for (let step: number = 0; step < 240; step++) {
      points.push({
        name,
        time: new Date(NOW.getTime() - (240 - step) * 30_000 + 5_000),
        value: value(step),
        attributes,
      });
    }
  };

  NODES.forEach((node: string, index: number) => {
    const attributes: Record<string, string> = nodeAttributes(node);

    add("k8s.node.allocatable_cpu", attributes, () => {
      return [4, 8, 16][index]!;
    });
    add("k8s.node.allocatable_memory", attributes, () => {
      return [16, 32, 64][index]! * 1024 ** 3;
    });
    add("k8s.node.cpu.utilization", attributes, (step: number) => {
      return 0.5 + index + ((step * 7 + index * 3) % 11) / 10;
    });
    add("k8s.node.memory.working_set", attributes, (step: number) => {
      return (6 + index * 4) * 1024 ** 3 + ((step * 13) % 17) * 1024 ** 2;
    });

    const mounts: Array<Record<string, string>> = [{}];
    if (index === 2) {
      mounts.push({
        mountpoint: "/var/lib/containerd",
        device: "/dev/nvme1n1",
        type: "xfs",
      });
    }
    for (const extra of mounts) {
      const mount: Record<string, string> = { ...attributes, ...extra };
      add("k8s.node.filesystem.usage", mount, (step: number) => {
        return (20 + index * 5) * 1024 ** 3 + step * 1024 ** 2;
      });
      add("k8s.node.filesystem.available", mount, (step: number) => {
        return (80 - index * 5) * 1024 ** 3 - step * 1024 ** 2;
      });
    }

    for (const networkInterface of ["eth0", "eth1"]) {
      for (const direction of ["receive", "transmit"]) {
        add(
          "k8s.node.network.io",
          { ...attributes, interface: networkInterface, direction },
          (step: number) => {
            return (
              1e9 * (index + 1) +
              step * (direction === "receive" ? 2_500_000 : 900_000) +
              ((step * 31) % 7) * 10_000
            );
          },
        );
      }
    }

    add("oneuptime.host.heartbeat", attributes, () => {
      return 1;
    });
  });

  return points;
}

interface DrawnPage {
  // Each chart as last drawn, by its series' names.
  charts: Record<string, unknown>;
  text: string;
  answered: Array<AnsweredAggregate>;
}

async function draw(mode: MetricGroupingMode): Promise<DrawnPage> {
  cleanup();
  mockCharts.length = 0;
  mockFixture.mode = mode;
  mockFixture.answered = [];

  render(<KubernetesClusterOverview {...PAGE_PROPS} />);
  await flush();
  await screen.findAllByTestId("line-chart");
  await flush();
  await flush();

  const charts: Record<string, unknown> = {};
  for (const chart of mockCharts) {
    if (chart.series) {
      charts[chart.series] = chart.data;
    }
  }

  return {
    charts,
    text: document.body.textContent || "",
    answered: [...mockFixture.answered],
  };
}

const GOLDEN_KEYS: Record<string, Array<string>> = {
  "k8s.node.cpu.utilization": ["resource.k8s.node.name"],
  "k8s.node.memory.working_set": ["resource.k8s.node.name"],
  "k8s.node.filesystem.usage": [
    "resource.k8s.node.name",
    "mountpoint",
    "device",
    "resource.k8s.volume.name",
  ],
  "k8s.node.filesystem.available": [
    "resource.k8s.node.name",
    "mountpoint",
    "device",
    "resource.k8s.volume.name",
  ],
  "k8s.node.network.io": [
    "resource.k8s.node.name",
    "interface",
    "network.interface",
    "direction",
  ],
};

beforeAll(async () => {
  await i18next.use(initReactI18next).init({
    lng: "en",
    fallbackLng: "en",
    resources: { en: { translation: readDashboardLocale("en") } },
    interpolation: { escapeValue: false },
  });
});

beforeEach(() => {
  jest.useFakeTimers();
  jest.setSystemTime(NOW);
  tickOnTheInterval();
  mockFixture.points = clusterPoints();
  mockFixture.answered = [];
  mockFixture.mode = "as-asked";
  mockPods.rows = [];
  mockPods.reads = [];
  mockPods.answeredBytes = 0;
  mockCharts.length = 0;
});

afterEach(() => {
  cleanup();
  jest.useRealTimers();
  jest.restoreAllMocks();
});

describe("the Kubernetes cluster overview's golden metrics", () => {
  test("no read groups by a whole attribute map: each golden metric by the keys it reads, allocatable by node over the window", async () => {
    const drawn: DrawnPage = await draw("as-asked");

    for (const answered of drawn.answered) {
      expect({
        metric: answered.request.query.name,
        groupBy: answered.request.groupBy,
      }).toEqual({ metric: answered.request.query.name, groupBy: undefined });
    }

    for (const [metric, keys] of Object.entries(GOLDEN_KEYS)) {
      const reads: Array<AnsweredAggregate> = drawn.answered.filter(
        (answered: AnsweredAggregate): boolean => {
          return answered.request.query.name === metric;
        },
      );
      expect({ metric, reads: reads.length }).toEqual({ metric, reads: 1 });
      expect(reads[0]!.request.groupByAttributeKeys).toEqual(keys);
    }

    for (const metric of [
      "k8s.node.allocatable_cpu",
      "k8s.node.allocatable_memory",
    ]) {
      const read: AnsweredAggregate = drawn.answered.find(
        (answered: AnsweredAggregate): boolean => {
          return answered.request.query.name === metric;
        },
      )!;
      expect(read.request.groupByAttributeKeys).toEqual([
        "resource.k8s.node.name",
      ]);
      expect(read.request.aggregationInterval).toBe("Total");
      // One row a node.
      expect(read.rows).toHaveLength(NODES.length);
    }
  });

  test("every chart and figure is the same whether the server groups by each series' whole map, as the page asked before, or by the keys it reads, from fewer bytes", async () => {
    const before: DrawnPage = await draw("whole-map");
    const now: DrawnPage = await draw("as-asked");

    // The page drew something to compare: its charts, each with points.
    expect(Object.keys(now.charts).length).toBeGreaterThanOrEqual(4);
    for (const data of Object.values(now.charts)) {
      expect(JSON.stringify(data)).toContain('"y"');
    }

    expect(now.charts).toEqual(before.charts);
    expect(now.text).toEqual(before.text);

    const bytes: (drawn: DrawnPage) => number = (drawn: DrawnPage): number => {
      return drawn.answered.reduce(
        (total: number, answered: AnsweredAggregate): number => {
          return total + answered.bytes;
        },
        0,
      );
    };

    const allocatableBytes: (drawn: DrawnPage) => number = (
      drawn: DrawnPage,
    ): number => {
      return drawn.answered
        .filter((answered: AnsweredAggregate): boolean => {
          return (answered.request.query.name || "").includes("allocatable");
        })
        .reduce((total: number, answered: AnsweredAggregate): number => {
          return total + answered.bytes;
        }, 0);
    };

    process.stdout.write(
      `\n[kubernetes overview] 3 nodes, 30 minutes: golden metrics and allocatable ${bytes(before)} bytes grouped by whole maps a minute, ${bytes(now)} bytes grouped by keys (allocatable ${allocatableBytes(before)} -> ${allocatableBytes(now)})\n`,
    );
    expect(bytes(now)).toBeLessThan(bytes(before) * 0.75);
    expect(allocatableBytes(now)).toBeLessThan(allocatableBytes(before) / 20);
  });

  /*
   * The agent's version is on every series it sends. A DaemonSet's rolling
   * update replaces each node's collector in seconds, so the minute it
   * happens has datapoints of both versions: two series of the node, by
   * their whole maps. The page sums the rows of a minute across nodes, so it
   * counted the node twice there, and the CPU and Memory charts jumped for
   * that minute. Grouped by the node, the minute is one row a node.
   */
  test("an agent upgrade: the minute both versions report counts each node once, where grouping by whole maps counted it twice", async () => {
    const steady: DrawnPage = await draw("as-asked");

    const upgradedAt: number = new Date("2026-12-03T11:50:20.000Z").getTime();
    mockFixture.points = clusterPoints().map(
      (point: RawMetricPoint): RawMetricPoint => {
        if (
          point.time.getTime() < upgradedAt ||
          !point.attributes["resource.oneuptime.agent.version"]
        ) {
          return point;
        }
        return {
          ...point,
          attributes: {
            ...point.attributes,
            "resource.oneuptime.agent.version": "8.5.0",
          },
        };
      },
    );

    const now: DrawnPage = await draw("as-asked");
    const before: DrawnPage = await draw("whole-map");

    expect(now.charts).toEqual(steady.charts);
    expect(now.text).toEqual(steady.text);

    const at: (drawn: DrawnPage, chart: string, time: string) => number = (
      drawn: DrawnPage,
      chart: string,
      time: string,
    ): number => {
      const series: Array<{ data: Array<{ x: string; y: number }> }> = drawn
        .charts[chart] as Array<{ data: Array<{ x: string; y: number }> }>;
      return series[0]!.data.find((point: { x: string }): boolean => {
        return point.x === time;
      })!.y;
    };

    for (const chart of ["CPU %", "Memory"]) {
      const steadyValue: number = at(steady, chart, "2026-12-03T11:50:00.000Z");
      expect(at(now, chart, "2026-12-03T11:50:00.000Z")).toBeCloseTo(
        steadyValue,
        6,
      );
      expect(at(before, chart, "2026-12-03T11:50:00.000Z")).toBeCloseTo(
        steadyValue * 2,
        0,
      );
      // The minutes either side were one series a node either way.
      expect(at(before, chart, "2026-12-03T11:51:00.000Z")).toBeCloseTo(
        at(steady, chart, "2026-12-03T11:51:00.000Z"),
        6,
      );
    }
  });
});

/*
 * 1,000 pods on three nodes of 4, 8 and 16 cores, one CPU and one memory
 * datapoint each every 30 seconds for an hour, and the snapshot rows the
 * ingest keeps from the same datapoints: the latest of each pod, its CPU as
 * a share of its node's allocatable cores.
 */
interface PodFixture {
  points: Array<RawMetricPoint>;
  rows: Array<Record<string, unknown>>;
}

const ALLOCATABLE_CORES: Record<string, number> = {
  "node-a": 4,
  "node-b": 8,
  "node-c": 16,
};

function podFixture(): PodFixture {
  const points: Array<RawMetricPoint> = [];
  const rows: Array<Record<string, unknown>> = [];

  for (let pod: number = 0; pod < 1000; pod++) {
    const node: string = NODES[pod % 3]!;
    const namespace: string = `team-${pod % 7}`;
    const name: string = `service-${pod}-7d9f8c6b5-${(pod * 7919).toString(36)}`;
    const attributes: Record<string, string> = {
      ...nodeAttributes(node),
      "resource.k8s.namespace.name": namespace,
      "resource.k8s.pod.name": name,
      "resource.k8s.pod.uid": `6c1f0e2a-4a1b-4c2d-8e3f-${String(pod).padStart(12, "0")}`,
      "resource.k8s.deployment.name": `service-${pod}`,
      "resource.k8s.replicaset.name": `service-${pod}-7d9f8c6b5`,
      "resource.k8s.pod.label.app": `service-${pod}`,
      "resource.k8s.pod.label.app.kubernetes.io/name": `service-${pod}`,
    };
    // Steady pods, with a few busy ones on each node.
    const baseCores: number = 0.05 + ((pod * 37) % 101) / 400;
    const cores: number = pod % 97 === 0 ? 2 + (pod % 5) : baseCores;
    const memory: number = (64 + ((pod * 53) % 997)) * 1024 ** 2;

    let latestCores: number = 0;
    let latestMemory: number = 0;
    let latestAt: Date = new Date(0);

    for (let step: number = 0; step < 120; step++) {
      const time: Date = new Date(
        NOW.getTime() - (120 - step) * 30_000 + 5_000,
      );
      // A steady load, give or take a little each reading.
      latestCores = cores * (1 + (((step + pod) % 5) - 2) / 100);
      latestMemory = memory + ((step * 11) % 3) * 1024;
      latestAt = time;
      points.push({
        name: "k8s.pod.cpu.utilization",
        time,
        value: latestCores,
        attributes,
      });
      points.push({
        name: "k8s.pod.memory.usage",
        time,
        value: latestMemory,
        attributes,
      });
    }

    rows.push({
      name,
      namespaceKey: namespace,
      kind: "Pod",
      latestCpuPercent: String((latestCores / ALLOCATABLE_CORES[node]!) * 100),
      latestMemoryBytes: String(latestMemory),
      latestMemoryPercent: null,
      metricsUpdatedAt: latestAt,
    });
  }

  return { points, rows };
}

/*
 * The Top pods as the overview listed them before #12428, worked out the
 * same way: each pod's newest minute of the hour (rows newest first, its
 * first row), its CPU over its node's allocatable cores, the five largest;
 * and the five largest memories.
 */
function topPodsAsListedBefore(fixture: MetricAggregateFixture): {
  byCpu: Array<string>;
  byMemory: Array<string>;
  bytes: number;
} {
  const read: (
    metric: string,
  ) => Map<string, { node: string; value: number }> = (
    metric: string,
  ): Map<string, { node: string; value: number }> => {
    const answer: { data: Array<Record<string, unknown>> } = fixture.answer({
      query: {
        name: metric,
        attributes: { "resource.k8s.cluster.name": CLUSTER },
      },
      aggregationType: "Avg",
      startTimestamp: new Date(NOW.getTime() - 60 * 60_000),
      endTimestamp: NOW,
      limit: 10000,
      groupBy: { attributes: true },
    });
    const newest: Map<string, { node: string; value: number }> = new Map();
    for (const row of answer.data) {
      const attributes: Record<string, string> = row["attributes"] as Record<
        string,
        string
      >;
      const key: string = `${attributes["resource.k8s.namespace.name"]}/${attributes["resource.k8s.pod.name"]}`;
      if (!newest.has(key)) {
        newest.set(key, {
          node: attributes["resource.k8s.node.name"]!,
          value: row["value"] as number,
        });
      }
    }
    return newest;
  };

  fixture.mode = "whole-map";
  fixture.answered = [];
  const cpu: Map<string, { node: string; value: number }> = read(
    "k8s.pod.cpu.utilization",
  );
  const memory: Map<string, { node: string; value: number }> = read(
    "k8s.pod.memory.usage",
  );
  const bytes: number = fixture.answered.reduce(
    (total: number, answered: AnsweredAggregate): number => {
      return total + answered.bytes;
    },
    0,
  );

  const top: (entries: Array<[string, number]>) => Array<string> = (
    entries: Array<[string, number]>,
  ): Array<string> => {
    return entries
      .sort((a: [string, number], b: [string, number]): number => {
        return b[1] - a[1];
      })
      .slice(0, 5)
      .map(([key]: [string, number]): string => {
        return key.split("/")[1]!;
      });
  };

  return {
    byCpu: top(
      Array.from(cpu.entries()).map(
        ([key, entry]: [string, { node: string; value: number }]): [
          string,
          number,
        ] => {
          return [key, (entry.value / ALLOCATABLE_CORES[entry.node]!) * 100];
        },
      ),
    ),
    byMemory: top(
      Array.from(memory.entries()).map(
        ([key, entry]: [string, { node: string; value: number }]): [
          string,
          number,
        ] => {
          return [key, entry.value];
        },
      ),
    ),
    bytes,
  };
}

describe("the Kubernetes cluster overview's Top pods", () => {
  test("two reads of five fresh pod snapshot rows: the most CPU, the most memory", async () => {
    mockPods.rows = podFixture().rows;

    const top: KubernetesTopPods = await KubernetesResourceUtils.fetchTopPods({
      kubernetesClusterId: new ObjectID("0193c0de-7777-4aaa-8bbb-000000012428"),
      count: 5,
    });

    expect(mockPods.reads).toHaveLength(2);
    const [cpuRead, memoryRead] = mockPods.reads as Array<{
      query: Record<string, unknown>;
      sort: Record<string, string>;
      limit: number;
      select: Record<string, boolean>;
    }>;

    for (const [read, column] of [
      [cpuRead!, "latestCpuPercent"],
      [memoryRead!, "latestMemoryBytes"],
    ] as Array<
      [
        {
          query: Record<string, unknown>;
          sort: Record<string, string>;
          limit: number;
          select: Record<string, boolean>;
        },
        string,
      ]
    >) {
      expect(read.limit).toBe(5);
      expect(read.sort).toEqual({ [column]: "DESC" });
      expect(read.query["kind"]).toBe("Pod");
      expect(String(read.query["kubernetesClusterId"])).toBe(
        "0193c0de-7777-4aaa-8bbb-000000012428",
      );
      expect(read.query[column]?.constructor.name).toBe("NotNull");
      // Fresh as the Pods list counts it: the last 15 minutes.
      expect(
        new Date(
          (read.query["metricsUpdatedAt"] as { value: Date }).value,
        ).toISOString(),
      ).toBe(new Date(NOW.getTime() - 15 * 60_000).toISOString());
      expect(Object.keys(read.select).sort()).toEqual([
        "latestCpuPercent",
        "latestMemoryBytes",
        "latestMemoryPercent",
        "name",
        "namespaceKey",
      ]);
    }

    // Numbers, from the decimal and bigint columns' text.
    const first: KubernetesResource = top.byCpu[0]!;
    expect(typeof first.cpuUtilization).toBe("number");
    expect(typeof first.memoryUsageBytes).toBe("number");
    expect(first.memoryUtilization).toBeNull();
  });

  test("a stale pod, or one with no reading, is not listed", async () => {
    mockPods.rows = [
      {
        name: "stale",
        namespaceKey: "shop",
        latestCpuPercent: "99",
        latestMemoryBytes: String(64 * 1024 ** 3),
        latestMemoryPercent: "90",
        metricsUpdatedAt: new Date(NOW.getTime() - 16 * 60_000),
      },
      {
        name: "no-cpu",
        namespaceKey: "shop",
        latestCpuPercent: null,
        latestMemoryBytes: String(1024 ** 2),
        latestMemoryPercent: null,
        metricsUpdatedAt: new Date(NOW.getTime() - 60_000),
      },
      {
        name: "api",
        namespaceKey: "shop",
        latestCpuPercent: "12.5",
        latestMemoryBytes: String(512 * 1024 ** 2),
        latestMemoryPercent: "3.25",
        metricsUpdatedAt: new Date(NOW.getTime() - 60_000),
      },
    ];

    const top: KubernetesTopPods = await KubernetesResourceUtils.fetchTopPods({
      kubernetesClusterId: new ObjectID("0193c0de-7777-4aaa-8bbb-000000012428"),
      count: 5,
    });

    expect(
      top.byCpu.map((pod: KubernetesResource): string => {
        return pod.name;
      }),
    ).toEqual(["api"]);
    expect(
      top.byMemory.map((pod: KubernetesResource): string => {
        return pod.name;
      }),
    ).toEqual(["api", "no-cpu"]);
    expect(top.byCpu[0]).toMatchObject({
      name: "api",
      namespace: "shop",
      cpuUtilization: 12.5,
      memoryUsageBytes: 512 * 1024 ** 2,
      memoryUtilization: 3.25,
    });
  });

  test("on a cluster of 1,000 pods it lists the same pods as the hour of metrics did - by CPU as a share of the node, and by memory - from under 20 KB", async () => {
    const fixture: PodFixture = podFixture();
    const metrics: MetricAggregateFixture = new MetricAggregateFixture();
    metrics.points = fixture.points;
    const before: {
      byCpu: Array<string>;
      byMemory: Array<string>;
      bytes: number;
    } = topPodsAsListedBefore(metrics);

    mockPods.rows = fixture.rows;
    const now: KubernetesTopPods = await KubernetesResourceUtils.fetchTopPods({
      kubernetesClusterId: new ObjectID("0193c0de-7777-4aaa-8bbb-000000012428"),
      count: 5,
    });

    // Mixed node sizes: the busiest by share is not the busiest in cores.
    expect(before.byCpu).toHaveLength(5);
    expect(
      now.byCpu.map((pod: KubernetesResource): string => {
        return pod.name;
      }),
    ).toEqual(before.byCpu);
    expect(
      now.byMemory.map((pod: KubernetesResource): string => {
        return pod.name;
      }),
    ).toEqual(before.byMemory);

    process.stdout.write(
      `\n[kubernetes overview] top pods, 1,000 pods: ${before.bytes} bytes from an hour of metrics, ${mockPods.answeredBytes} bytes from the snapshot\n`,
    );
    expect(before.bytes).toBeGreaterThan(1024 * 1024);
    expect(mockPods.answeredBytes).toBeLessThan(20 * 1024);
  });

  test("the overview lists them, the busiest first", async () => {
    const rows: Array<Record<string, unknown>> = podFixture().rows;
    mockPods.rows = rows;

    const busiest: (column: string) => Array<string> = (
      column: string,
    ): Array<string> => {
      return [...rows]
        .sort(
          (a: Record<string, unknown>, b: Record<string, unknown>): number => {
            return Number(b[column]) - Number(a[column]);
          },
        )
        .slice(0, 5)
        .map((row: Record<string, unknown>): string => {
          return row["name"] as string;
        });
    };

    await draw("as-asked");

    // The CPU card first, then the memory card.
    expect(
      screen.getAllByText(/^service-\d+-/).map((element: HTMLElement) => {
        return element.textContent;
      }),
    ).toEqual([
      ...busiest("latestCpuPercent"),
      ...busiest("latestMemoryBytes"),
    ]);
  });
});
