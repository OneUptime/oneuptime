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
 * #12507: THE VMWARE, PROXMOX, IOT, CEPH, OPENSTACK AND NETWORK DEVICE DETAIL
 * PAGES READ WHAT THEY DRAW.
 *
 * Their charts grouped each metric read by every series' whole attribute
 * map. Each now groups by what it reads:
 *
 *   - one object's one line (a VM's CPU, a guest's memory, a device's
 *     battery, a service's state): by nothing - the same line, from a
 *     fraction of the bytes;
 *   - one object's several series (a VM's adapters in each direction, a
 *     cluster's hosts, its VMs by power state): by the keys that tell them
 *     apart, a line each, named by their values. Grouped by the whole map
 *     with no getSeries, the chart drew them as one zig-zag line - the same
 *     points, now drawn as the lines the charts' descriptions promise;
 *   - a chart with its own series names, or a rate taken per series: by the
 *     keys those read - the same lines and rates.
 *
 * Each is drawn here from the same raw datapoints both ways, as the chart
 * draws it (MetricCharts.buildQuerySeries) or as the page reads its rates.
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
import { computeRatePerSeriesKey } from "../../../../App/FeatureSet/Dashboard/src/Pages/Ceph/Utils/CephResourceUtils";
import {
  computeCounterRate,
  makeSeriesKeyFromAttributes,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/CounterRateUtils";
import {
  CONTAINER_NAME_SERIES_KEYS,
  DEVICE_DIRECTION_SERIES_KEYS,
  DEVICE_SERIES_KEYS,
  EFFECTIVE_SERIES_KEYS,
  POWER_STATE_SERIES_KEYS,
  PROXMOX_ID_SERIES_KEYS,
  VCENTER_CLUSTER_SERIES_KEYS,
  VCENTER_HOST_SERIES_KEYS,
  getSeriesNamedBy,
} from "../../../../App/FeatureSet/Dashboard/src/Utils/MetricSeriesKeys";
import AggregatedModel from "../../../Types/BaseDatabase/AggregatedModel";
import AggregatedResult from "../../../Types/BaseDatabase/AggregatedResult";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import InBetween from "../../../Types/BaseDatabase/InBetween";
import MetricQueryConfigData, {
  ChartSeries,
} from "../../../Types/Metrics/MetricQueryConfigData";

const NOW: Date = new Date("2026-12-04T12:00:00.000Z");
const START: Date = new Date(NOW.getTime() - 30 * 60_000);

// What the vCenter receiver and the agent put on a VM's series.
const VM: Record<string, string> = {
  "resource.vmware.vcenter.name": "prod-vcenter",
  "resource.oneuptime.agent.version": "0.165.1",
  "resource.vcenter.datacenter.name": "dc1",
  "resource.vcenter.cluster.name": "cluster-a",
  "resource.vcenter.host.name": "esx-01.example.com",
  "resource.vcenter.vm.name": "app-01",
  "resource.vcenter.vm.id": "4210c7a1-9e3b-4f62-b8d5-1a0e6c9f2d01",
  "resource.vcenter.resource_pool.name": "Resources",
  "resource.vcenter.resource_pool.inventory_path":
    "/dc1/host/cluster-a/Resources",
};
const CLUSTER: Record<string, string> = {
  "resource.vmware.vcenter.name": "prod-vcenter",
  "resource.oneuptime.agent.version": "0.165.1",
  "resource.vcenter.datacenter.name": "dc1",
  "resource.vcenter.cluster.name": "cluster-a",
};
const PROXMOX: Record<string, string> = {
  "resource.proxmox.cluster.name": "pve-prod",
  "resource.oneuptime.agent.version": "0.165.0",
  "resource.server.address": "pve-exporter",
  "resource.server.port": "9221",
  "resource.url.scheme": "http",
};
const DEVICE: Record<string, string> = {
  "resource.iot.fleet.name": "greenhouses",
  "resource.oneuptime.agent.version": "0.165.0",
  "resource.service.name": "iot-gateway",
  id: "sensor-0042",
  "device.model": "TH-200",
  "device.firmware": "4.1.7",
};

function datapoints(): Array<RawMetricPoint> {
  const points: Array<RawMetricPoint> = [];

  for (let step: number = 0; step < 60; step++) {
    const time: Date = new Date(START.getTime() + step * 30_000);
    const wave: number = Math.sin(step / 5);
    const add: (
      name: string,
      attributes: Record<string, string>,
      value: number,
    ) => void = (
      name: string,
      attributes: Record<string, string>,
      value: number,
    ): void => {
      points.push({ name, time, value, attributes });
    };

    add("vcenter.vm.cpu.utilization", VM, 30 + wave * 5);
    add("vcenter.vm.memory.usage", VM, 4096 + step);
    add("vcenter.vm.disk.usage", { ...VM, disk_state: "used" }, 2e10 + step);
    add("vcenter.vm.disk.usage", { ...VM, disk_state: "available" }, 3e10);

    [
      ["4000", "received", 1000],
      ["4000", "transmitted", 400],
      ["4001", "received", 250],
      ["4001", "transmitted", 90],
    ].forEach(([nic, direction, base]: Array<string | number>) => {
      add(
        "vcenter.vm.network.throughput",
        { ...VM, object: nic as string, direction: direction as string },
        (base as number) + wave * 10,
      );
    });
    add("vcenter.vm.disk.latency.max", { ...VM, object: "scsi0:0" }, 4 + wave);
    add("vcenter.vm.disk.latency.max", { ...VM, object: "scsi0:1" }, 9);

    add("vcenter.cluster.host.count", { ...CLUSTER, effective: "true" }, 3);
    add("vcenter.cluster.host.count", { ...CLUSTER, effective: "false" }, 1);
    add("vcenter.cluster.vm.count", { ...CLUSTER, power_state: "on" }, 40);
    add("vcenter.cluster.vm.count", { ...CLUSTER, power_state: "off" }, 6);
    for (const host of ["esx-01", "esx-02", "esx-03"]) {
      add(
        "vcenter.host.cpu.utilization",
        { ...CLUSTER, "resource.vcenter.host.name": host },
        host === "esx-02" ? 70 : 20 + wave * 3,
      );
    }

    add("pve_cpu_usage_ratio", { ...PROXMOX, id: "qemu/100" }, 0.2 + wave / 20);
    add("pve_cpu_usage_ratio", { ...PROXMOX, id: "qemu/101" }, 0.6);
    for (const id of ["qemu/100", "qemu/101"]) {
      add("pve_network_receive_bytes", { ...PROXMOX, id }, step * 5e5);
    }

    add("iot_battery_percent", DEVICE, 90 - step / 10);

    for (const pool of ["1", "2"]) {
      add(
        "ceph_pool_rd",
        { "resource.ceph.cluster.name": "ceph-a", pool_id: pool },
        step * (pool === "1" ? 300 : 40),
      );
    }

    for (const container of ["web", "worker"]) {
      add(
        "container.pids.count",
        {
          "resource.container.name": container,
          "resource.container.id": `${container}-3f9a2c41`,
          "resource.container.image.name": `registry.example.com/${container}`,
          "resource.host.name": "docker-01",
          "resource.oneuptime.agent.version": "0.165.0",
        },
        container === "web" ? 12 : 30,
      );
    }

    for (const interfaceName of ["eth0", "eth1"]) {
      add(
        "network.interface.utilization",
        { networkDeviceId: "dev-1", interfaceName, ifIndex: "7" },
        interfaceName === "eth0" ? 35 : 5,
      );
    }
  }

  return points;
}

let nonce: number = 0;

type Lines = Record<string, Array<[string, number]>>;

// What a chart draws for one query: its lines, by name, each in time order.
async function drawn(config: MetricQueryConfigData): Promise<Lines> {
  const results: Array<AggregatedResult> = await MetricUtil.fetchResults({
    metricViewData: {
      queryConfigs: [config],
      formulaConfigs: [],
      startAndEndDate: new InBetween<Date>(START, NOW),
    },
    metricTypes: [],
    refreshNonce: ++nonce,
  });

  const lines: Lines = {};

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
}): MetricQueryConfigData {
  return {
    metricAliasData: {
      metricVariable: data.metricName.split(".").join("_"),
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
  };
}

// The same query as the page read it before: each series' whole map.
function asBefore(
  config: MetricQueryConfigData,
  getSeries?: ((data: AggregatedModel) => ChartSeries) | undefined,
): MetricQueryConfigData {
  const metricQueryData: MetricQueryConfigData["metricQueryData"] = {
    ...config.metricQueryData,
    groupBy: { attributes: true },
  };
  delete metricQueryData.groupByAttributeKeys;

  return { ...config, metricQueryData, getSeries };
}

function keyed(
  metricName: string,
  attributes: Record<string, string>,
  legend: string,
  keys: Array<string>,
): MetricQueryConfigData {
  return query({
    metricName,
    attributes,
    legend,
    keys,
    getSeries: getSeriesNamedBy(keys, legend),
  });
}

function bytesOfReads(): number {
  return mockFixture.answered.reduce(
    (total: number, answered: { bytes: number }): number => {
      return total + answered.bytes;
    },
    0,
  );
}

async function bothWays(
  now: MetricQueryConfigData,
  getSeriesBefore?: ((data: AggregatedModel) => ChartSeries) | undefined,
): Promise<{
  before: Lines;
  now: Lines;
  bytesBefore: number;
  bytesNow: number;
}> {
  mockFixture.answered = [];
  const before: Lines = await drawn(asBefore(now, getSeriesBefore));
  const bytesBefore: number = bytesOfReads();

  mockFixture.answered = [];
  const drawnNow: Lines = await drawn(now);

  return { before, now: drawnNow, bytesBefore, bytesNow: bytesOfReads() };
}

const vmIdentity: Record<string, string> = {
  "resource.vmware.vcenter.name": "prod-vcenter",
  "resource.vcenter.vm.id": VM["resource.vcenter.vm.id"]!,
};
const clusterIdentity: Record<string, string> = {
  "resource.vmware.vcenter.name": "prod-vcenter",
  "resource.vcenter.cluster.name": "cluster-a",
};

beforeEach(() => {
  mockFixture.points = datapoints();
  mockFixture.mode = "as-asked";
});

describe("one object's one line: by nothing, the same line from fewer bytes", () => {
  test.each([
    ["a VM's CPU", "vcenter.vm.cpu.utilization", vmIdentity],
    ["a VM's memory", "vcenter.vm.memory.usage", vmIdentity],
    [
      "a VM's used disk",
      "vcenter.vm.disk.usage",
      { ...vmIdentity, disk_state: "used" },
    ],
    [
      "a Proxmox guest's CPU",
      "pve_cpu_usage_ratio",
      { "resource.proxmox.cluster.name": "pve-prod", id: "qemu/100" },
    ],
    [
      "an IoT device's battery",
      "iot_battery_percent",
      { "resource.iot.fleet.name": "greenhouses", id: "sensor-0042" },
    ],
  ])(
    "%s",
    async (
      _label: string,
      metricName: string,
      attributes: Record<string, string>,
    ) => {
      const drawnBothWays: {
        before: Lines;
        now: Lines;
        bytesBefore: number;
        bytesNow: number;
      } = await bothWays(query({ metricName, attributes, legend: "Value" }));

      expect(Object.keys(drawnBothWays.now)).toEqual(["Value"]);
      expect(drawnBothWays.now).toEqual(drawnBothWays.before);
      expect(drawnBothWays.bytesNow).toBeLessThan(
        drawnBothWays.bytesBefore * 0.5,
      );
    },
  );
});

describe("one object's several series: a line each, from the same points", () => {
  test.each([
    [
      "a VM's network, each adapter and direction",
      "vcenter.vm.network.throughput",
      vmIdentity,
      DEVICE_DIRECTION_SERIES_KEYS,
      [
        "4000 received",
        "4000 transmitted",
        "4001 received",
        "4001 transmitted",
      ],
    ],
    [
      "a VM's disk latency, each disk",
      "vcenter.vm.disk.latency.max",
      vmIdentity,
      DEVICE_SERIES_KEYS,
      ["scsi0:0", "scsi0:1"],
    ],
    [
      "a cluster's hosts, effective and not",
      "vcenter.cluster.host.count",
      clusterIdentity,
      EFFECTIVE_SERIES_KEYS,
      ["false", "true"],
    ],
    [
      "a cluster's VMs, by power state",
      "vcenter.cluster.vm.count",
      clusterIdentity,
      POWER_STATE_SERIES_KEYS,
      ["off", "on"],
    ],
    [
      "a cluster's hosts' CPU, each host",
      "vcenter.host.cpu.utilization",
      clusterIdentity,
      VCENTER_HOST_SERIES_KEYS,
      ["esx-01", "esx-02", "esx-03"],
    ],
    [
      "VMware Insights: a vCenter's hosts' CPU, each host (#12723)",
      "vcenter.host.cpu.utilization",
      { "resource.vmware.vcenter.name": "prod-vcenter" },
      VCENTER_HOST_SERIES_KEYS,
      ["esx-01", "esx-02", "esx-03"],
    ],
    [
      "Proxmox Insights: a cluster's guests' CPU, each id (#12723)",
      "pve_cpu_usage_ratio",
      { "resource.proxmox.cluster.name": "pve-prod" },
      PROXMOX_ID_SERIES_KEYS,
      ["qemu/100", "qemu/101"],
    ],
    [
      "Docker Swarm Insights: a swarm's containers' processes, each container (#12723)",
      "container.pids.count",
      {},
      CONTAINER_NAME_SERIES_KEYS,
      ["web", "worker"],
    ],
  ])(
    "%s",
    async (
      _label: string,
      metricName: string,
      attributes: Record<string, string>,
      keys: Array<string>,
      lines: Array<string>,
    ) => {
      const drawnBothWays: {
        before: Lines;
        now: Lines;
        bytesBefore: number;
        bytesNow: number;
      } = await bothWays(keyed(metricName, attributes, "Value", keys));

      // Before: every series on one line, several points a minute.
      const zigZag: Array<[string, number]> = drawnBothWays.before["Value"]!;
      expect(Object.keys(drawnBothWays.before)).toEqual(["Value"]);
      expect(zigZag.length).toBe(30 * lines.length);

      // Now: a line each, a point a minute, the same points between them.
      expect(Object.keys(drawnBothWays.now).sort()).toEqual(lines);
      for (const line of lines) {
        expect(drawnBothWays.now[line]!.length).toBe(30);
      }
      expect(
        Object.values(drawnBothWays.now)
          .flat()
          .sort((a: [string, number], b: [string, number]): number => {
            return a[0] === b[0] ? a[1] - b[1] : a[0] < b[0] ? -1 : 1;
          }),
      ).toEqual(zigZag);
      expect(drawnBothWays.bytesNow).toBeLessThan(drawnBothWays.bytesBefore);
    },
  );
});

describe("measured: the heaviest pages' reads, before and after", () => {
  test.each([
    [
      "a VM's page (CPU, memory, used disk, network, disk latency)",
      [
        query({
          metricName: "vcenter.vm.cpu.utilization",
          attributes: vmIdentity,
          legend: "CPU",
        }),
        query({
          metricName: "vcenter.vm.memory.usage",
          attributes: vmIdentity,
          legend: "Memory",
        }),
        query({
          metricName: "vcenter.vm.disk.usage",
          attributes: { ...vmIdentity, disk_state: "used" },
          legend: "Used",
        }),
        keyed(
          "vcenter.vm.network.throughput",
          vmIdentity,
          "Network",
          DEVICE_DIRECTION_SERIES_KEYS,
        ),
        keyed(
          "vcenter.vm.disk.latency.max",
          vmIdentity,
          "Latency",
          DEVICE_SERIES_KEYS,
        ),
      ],
    ],
    [
      "a cluster's page (hosts, VMs, hosts' CPU)",
      [
        keyed(
          "vcenter.cluster.host.count",
          clusterIdentity,
          "Hosts",
          EFFECTIVE_SERIES_KEYS,
        ),
        keyed(
          "vcenter.cluster.vm.count",
          clusterIdentity,
          "VMs",
          POWER_STATE_SERIES_KEYS,
        ),
        keyed(
          "vcenter.host.cpu.utilization",
          clusterIdentity,
          "CPU",
          VCENTER_HOST_SERIES_KEYS,
        ),
      ],
    ],
    [
      "VMware Insights (hosts' CPU, clusters' hosts and VMs) (#12723)",
      [
        keyed(
          "vcenter.host.cpu.utilization",
          { "resource.vmware.vcenter.name": "prod-vcenter" },
          "CPU",
          VCENTER_HOST_SERIES_KEYS,
        ),
        keyed(
          "vcenter.cluster.host.count",
          { "resource.vmware.vcenter.name": "prod-vcenter" },
          "Hosts",
          [...VCENTER_CLUSTER_SERIES_KEYS, "effective"],
        ),
        keyed(
          "vcenter.cluster.vm.count",
          { "resource.vmware.vcenter.name": "prod-vcenter" },
          "VMs",
          [...VCENTER_CLUSTER_SERIES_KEYS, "power_state"],
        ),
      ],
    ],
  ])("%s", async (label: string, configs: Array<MetricQueryConfigData>) => {
    let before: number = 0;
    let now: number = 0;

    for (const config of configs) {
      const drawnBothWays: { bytesBefore: number; bytesNow: number } =
        await bothWays(config);
      before += drawnBothWays.bytesBefore;
      now += drawnBothWays.bytesNow;
    }

    process.stdout.write(
      `\n[${label}] 30 minutes: ${before} bytes grouped by whole maps, ${now} bytes grouped by keys\n`,
    );
    expect(now).toBeLessThan(before * 0.5);
  });
});

describe("a chart that names its own lines, or takes a rate per series: by the keys it reads", () => {
  test("a network device's interfaces: the same lines", async () => {
    const byInterface: (data: AggregatedModel) => ChartSeries = (
      data: AggregatedModel,
    ): ChartSeries => {
      const name: unknown = ((
        data as unknown as Record<string, Record<string, unknown>>
      )["attributes"] || {})["interfaceName"];

      return { title: typeof name === "string" && name ? name : "Interface" };
    };

    const drawnBothWays: {
      before: Lines;
      now: Lines;
      bytesBefore: number;
      bytesNow: number;
    } = await bothWays(
      query({
        metricName: "network.interface.utilization",
        attributes: { networkDeviceId: "dev-1" },
        legend: "Utilization",
        keys: ["interfaceName"],
        getSeries: byInterface,
      }),
      byInterface,
    );

    expect(Object.keys(drawnBothWays.now).sort()).toEqual(["eth0", "eth1"]);
    expect(drawnBothWays.now).toEqual(drawnBothWays.before);
  });

  async function readBothWays(request: AggregateRequestShape): Promise<{
    before: AggregatedResult;
    now: AggregatedResult;
  }> {
    mockFixture.mode = "whole-map";
    const before: AggregatedResult = mockFixture.answer(
      request,
    ) as unknown as AggregatedResult;
    mockFixture.mode = "as-asked";
    const now: AggregatedResult = mockFixture.answer(
      request,
    ) as unknown as AggregatedResult;

    return { before, now };
  }

  test("the Proxmox and Docker Swarm rate charts: the same rates per `id`", async () => {
    const results: { before: AggregatedResult; now: AggregatedResult } =
      await readBothWays({
        query: {
          name: "pve_network_receive_bytes",
          attributes: { "resource.proxmox.cluster.name": "pve-prod" },
        },
        aggregationType: "Max",
        startTimestamp: START,
        endTimestamp: NOW,
        groupByAttributeKeys: ["id"],
      });

    const rates: (result: AggregatedResult) => unknown = (
      result: AggregatedResult,
    ): unknown => {
      return computeCounterRate(result, {
        getSeriesKey: makeSeriesKeyFromAttributes(["id"]),
      });
    };

    expect((rates(results.now) as Array<unknown>).length).toBeGreaterThan(0);
    expect(rates(results.now)).toEqual(rates(results.before));
  });

  test("the Docker and Podman overviews' processes: the same total a minute, summed over a row a container", async () => {
    const results: { before: AggregatedResult; now: AggregatedResult } =
      await readBothWays({
        query: { name: "container.pids.count", attributes: {} },
        aggregationType: "Max",
        startTimestamp: START,
        endTimestamp: NOW,
        groupByAttributeKeys: ["resource.container.name"],
      });

    const totals: (result: AggregatedResult) => Record<string, number> = (
      result: AggregatedResult,
    ): Record<string, number> => {
      const perBucket: Record<string, number> = {};

      for (const row of result.data as Array<Record<string, unknown>>) {
        const bucket: string = String(row["timestamp"]);
        perBucket[bucket] = (perBucket[bucket] || 0) + Number(row["value"]);
      }

      return perBucket;
    };

    expect(Object.values(totals(results.now))).toContain(42);
    expect(totals(results.now)).toEqual(totals(results.before));
  });

  test("a Ceph cluster's pools: the same read rate per `pool_id`", async () => {
    const results: { before: AggregatedResult; now: AggregatedResult } =
      await readBothWays({
        query: {
          name: "ceph_pool_rd",
          attributes: { "resource.ceph.cluster.name": "ceph-a" },
        },
        aggregationType: "Max",
        startTimestamp: START,
        endTimestamp: NOW,
        groupByAttributeKeys: ["pool_id"],
      });

    const now: Map<string, number> = computeRatePerSeriesKey(
      results.now,
      "pool_id",
    );

    expect(Array.from(now.keys()).sort()).toEqual(["1", "2"]);
    expect(now).toEqual(computeRatePerSeriesKey(results.before, "pool_id"));
  });
});

/*
 * And no Dashboard read groups by a whole map but the ones that say why:
 * counters whose series nothing tells apart, a monitor's and a custom
 * metric's own series, and the Kubernetes cluster charts' counter rates,
 * each taken per series (#12713).
 */
describe("what still groups by each series' whole map, and says why", () => {
  const SRC: string = path.resolve(
    __dirname,
    "../../../../App/FeatureSet/Dashboard/src",
  );
  const TYPESCRIPT_FILE: RegExp = /\.tsx?$/;
  const WHOLE_MAP: RegExp =
    /groupBy(:\s*|\s*=\s*)\{\s*attributes:\s*true\s*,?\s*\}/g;

  function sourceFiles(directory: string): Array<string> {
    return fs
      .readdirSync(directory, { withFileTypes: true })
      .flatMap((entry: fs.Dirent): Array<string> => {
        const file: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          return entry.name === "node_modules" ? [] : sourceFiles(file);
        }

        return TYPESCRIPT_FILE.test(entry.name) ? [file] : [];
      });
  }

  const KEPT: Record<string, string> = {
    "Components/MessageQueue/MessageQueueTelemetryQueries.ts": "#12507",
    "Pages/Database/Utils/DatabaseServerTelemetryQueries.ts": "#12507",
    "Components/Monitor/MonitorMetricQueryConfig.ts": "#12507",
    "Components/Monitor/MonitorCustomMetrics.tsx": "#12507",
    /*
     * A cluster's Insights page groups each chart by what it draws now (#12713).
     * A counter's rate is taken per series: the cluster charts' counter reads (#12713).
     */
    "Pages/Kubernetes/Utils/KubernetesClusterMetricRead.ts": "#12713",
  };

  test("only these files, each saying why beside every such read", () => {
    const found: Array<string> = [];

    for (const file of sourceFiles(SRC)) {
      // Comments quote the grouping too: only code counts.
      const code: string = fs
        .readFileSync(file, "utf8")
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .replace(/\/\/[^\n]*/g, "");

      if (WHOLE_MAP.test(code)) {
        found.push(path.relative(SRC, file).split(path.sep).join("/"));
      }
      WHOLE_MAP.lastIndex = 0;
    }

    expect(found.sort()).toEqual(Object.keys(KEPT).sort());

    for (const [file, reason] of Object.entries(KEPT)) {
      expect(fs.readFileSync(path.join(SRC, file), "utf8")).toContain(reason);
    }
  });
});
